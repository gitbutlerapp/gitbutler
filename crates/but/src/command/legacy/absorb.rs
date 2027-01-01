use std::time::Duration;

use crate::{
    id::{CommitId, CommitIdRef},
    theme::{self, Paint, Theme},
};
use bstr::{BStr, ByteSlice as _};
use but_core::{DiffSpec, SingleHunk};
use but_ctx::Context;
use but_hunk_assignment::{
    AbsorptionTarget, CommitAbsorption, JsonAbsorbOutput, JsonCommitAbsorption, JsonFileAbsorption,
};
use gitbutler_oplog::{
    OplogExt,
    entry::{OperationKind, SnapshotDetails},
};
use itertools::Itertools;

use crate::{
    CliId, CliResult, IdMap, bad_input,
    command::legacy::commit,
    error::BadInput,
    id::parser::parse_sources,
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils,
        change_source::{ChangeSourceId, InvokedFrom},
        diff_specs::DiffSpecBuilder,
        merged_upstream::MergedUpstream,
        rejection::{self, RejectedChanges},
    },
};

fn worktree_changes_cannot_be_absorbed(name: &BStr) -> BadInput {
    bad_input(format!(
        "Cannot absorb uncommitted changes in worktree {name} yet"
    ))
}

/// Whether `change` selects `hunk`, or its file as a whole.
fn selects(change: &DiffSpec, hunk: &SingleHunk) -> bool {
    change.path == hunk.path
        && (change.hunk_headers.is_empty()
            || (hunk.hunk_header).is_some_and(|header| change.hunk_headers.contains(&header)))
}

/// Amends changes into the appropriate commits where they belong.
///
/// The semantic for finding "the appropriate commit" is as follows
/// - Changes are amended into the topmost commit of the leftmost (first) lane (branch)
/// - If a change is assigned to a particular lane (branch), it will be amended into a commit there
///     - If there are no commits in this branch, a new commit is created
/// - If a change has a dependency to a particular commit, it will be amended into that particular commit
///
/// Optionally an identifier to an Uncommitted File or a Branch (stack) may be provided.
///
/// If an Uncommitted File id is provided, absorb will be performed for just that file
/// If a Branch (stack) id is provided, absorb will be performed for all changes assigned to that stack
/// If no source is provided, absorb is performed for all uncommitted changes
pub(crate) fn handle(
    ctx: &mut Context,
    out: IntermediateChannel<'_>,
    source: Option<&str>,
    dry_run: bool,
    allow_merged: crate::args::atoms::AllowMergedArg,
    run_hooks: bool,
    invoked_from: &InvokedFrom,
) -> CliResult<AbsorbOutcome> {
    let mut guard = ctx.exclusive_worktree_access();
    let id_map = IdMap::new_from_context(ctx, guard.read_permission(), Some(invoked_from))?;
    let source: Option<CliId> = source
        .map(|s| -> CliResult<CliId> {
            // Uncommitted selectors resolve in the uncommitted namespace first
            // so later commits cannot shadow them; branch selectors resolve in
            // the full namespace. A selector that names neither is an error —
            // silently falling back to absorbing everything is never intended.
            let resolved =
                match crate::id::parser::resolve_uncommitted_part(ctx, &id_map, s) {
                    Ok(ids) if !ids.is_empty() => ids,
                    _ => parse_sources(ctx, &id_map, s)?,
                };
            let mut acceptable = resolved.into_iter().filter(|id| {
                matches!(id, CliId::UncommittedHunkOrFile { .. })
                    || matches!(id, CliId::Branch(..))
            });
            let first = acceptable.next().ok_or_else(|| {
                bad_input(format!(
                    "'{s}' does not name an uncommitted change or branch; refusing to absorb everything"
                ))
            })?;
            if acceptable.next().is_some() {
                return Err(bad_input(format!(
                    "'{s}' is ambiguous - it matches more than one uncommitted change. Use more characters to disambiguate."
                ))
                .into());
            }
            Ok(first)
        })
        .transpose()?;

    let mut target = if let Some(source) = source {
        match source {
            CliId::UncommittedHunkOrFile(uncommitted) => {
                if let ChangeSourceId::Worktree(name) = uncommitted.source() {
                    return Err(worktree_changes_cannot_be_absorbed(name.as_ref()).into());
                }
                AbsorptionTarget::Hunks {
                    hunks: uncommitted.hunks().map(|hunk| hunk.hunk.clone()).into(),
                }
            }
            CliId::Branch(branch) => AbsorptionTarget::Branch {
                branch_name: branch.name,
            },
            _ => {
                return Err(anyhow::anyhow!(
                    "Invalid source: expected an uncommitted file or branch"
                )
                .into());
            }
        }
    } else {
        if let ChangeSourceId::Worktree(name) = invoked_from.managed_source(&id_map)? {
            return Err(worktree_changes_cannot_be_absorbed(name.as_ref()).into());
        }
        Default::default()
    };

    let run_hooks = run_hooks && !dry_run;
    let mut checked = None;
    if run_hooks && gitbutler_repo::hooks::has_pre_commit(ctx)? {
        let hunks =
            but_api::legacy::absorb::hunks_to_absorb(ctx, target.clone(), guard.read_permission())?;
        if !hunks.is_empty() {
            let repo = ctx.repo.get()?;
            let mut builder = DiffSpecBuilder::new(&repo, ctx.settings.context_lines);
            builder.push_hunks_with_changes(hunks, &[]);
            let changes =
                commit::specs_after_pre_commit_hook(Some(ctx), builder, &mut Duration::default())?;
            if let AbsorptionTarget::Hunks { hunks } = &mut target {
                // As they are now, because their lines tell which commit they belong to. The plan
                // leaves out those that weren't selected.
                *hunks = but_api::legacy::absorb::hunks_to_absorb(
                    ctx,
                    AbsorptionTarget::All,
                    guard.read_permission(),
                )?;
            }
            checked = Some(changes);
        }
    }

    // TODO: Ideally, there's a simpler way of getting the worktree changes without passing the context to it.
    // At this time, the context is passed pretty deep into the function.
    let absorption_plan = but_api::legacy::absorb::absorption_plan_with_perm(
        ctx,
        target,
        // Files that the hook made, or someone else while it ran, aren't what it checked.
        |hunk| {
            (checked.as_ref())
                .is_none_or(|checked| checked.iter().any(|change| selects(change, hunk)))
        },
        guard.write_permission(),
    )?;

    // Absorbing into a landed commit entangles the new change with an entire
    // already-merged commit, which conflicts on the next `but pull`. Drop such
    // plan entries and tell the user, instead of silently amending them.
    let merged = MergedUpstream::from_ctx(ctx, allow_merged)?;
    let (skipped, absorption_plan): (Vec<_>, Vec<_>) = absorption_plan
        .into_iter()
        .partition(|absorption| merged.contains_commit(absorption.commit_id));
    let skipped: Vec<SkippedAbsorption> = skipped
        .into_iter()
        .map(|absorption| SkippedAbsorption {
            commit_id: absorption.commit_id,
            commit_summary: absorption.commit_summary,
        })
        .collect();
    if !skipped.is_empty() && out.format().is_json() {
        // JSON output is parsed, so the warning goes to stderr.
        let ids = skipped
            .iter()
            .map(|skipped| skipped.commit_id.to_hex_with_len(7).to_string())
            .join(", ");
        eprintln!(
            "warning: skipped absorbing into {} merged-upstream commit(s): {ids}. Run `but pull` to update the workspace, or pass --allow-merged to absorb anyway.",
            skipped.len()
        );
    }
    if !skipped.is_empty() && absorption_plan.is_empty() {
        return Ok(AbsorbOutcome {
            skipped,
            result: AbsorbResult::NothingLeft,
        });
    }

    let plan = AbsorptionPlan::new(&absorption_plan, &id_map);

    if dry_run {
        return Ok(AbsorbOutcome {
            skipped,
            result: AbsorbResult::DryRun { plan },
        });
    }

    let snapshot = ctx.prepare_snapshot(guard.read_permission()).ok(); // Ignore errors for snapshot creation
    let outcome =
        but_api::legacy::absorb::absorb_with_perm(ctx, absorption_plan, guard.write_permission());
    if let Some(snapshot) = snapshot {
        let details = SnapshotDetails::new(OperationKind::Absorb);
        ctx.commit_snapshot(snapshot, details, guard.write_permission())
            .ok();
    }
    let outcome = outcome?;
    let post_commit_hook_failure = (run_hooks && !outcome.absorbed.is_empty())
        .then(|| commit::post_commit_hook(ctx, &mut Duration::default()))
        .flatten();

    let rejected = RejectedChanges(outcome.rejected);
    let total_rejected = rejected.0.len();
    Ok(AbsorbOutcome {
        skipped,
        result: AbsorbResult::Absorbed {
            plan,
            absorbed: AbsorptionPlan::new(&outcome.absorbed, &id_map),
            total_rejected,
            refusal: (total_rejected > 0)
                .then(|| rejection::explain_not_absorbed(ctx, guard.read_permission(), &rejected)),
            post_commit_hook_failure,
        },
    })
}

/// A plan entry that was dropped because its commit is merged upstream.
struct SkippedAbsorption {
    commit_id: gix::ObjectId,
    commit_summary: String,
}

/// The absorption plan as JSON, with the display of each target commit.
struct AbsorptionPlan {
    json: JsonAbsorbOutput,
    /// The rendered commit of each entry in `json.commits`.
    commit_displays: Vec<String>,
}

impl AbsorptionPlan {
    fn new(commit_absorptions: &[CommitAbsorption], id_map: &IdMap) -> Self {
        let total_files: usize = commit_absorptions
            .iter()
            .flat_map(|c| c.hunks.iter().map(|h| &h.path))
            .unique()
            .count();
        if total_files == 0 {
            return AbsorptionPlan {
                json: JsonAbsorbOutput {
                    total_files: 0,
                    commits: vec![],
                },
                commit_displays: Vec::new(),
            };
        }

        let commits = commit_absorptions
            .iter()
            .map(|absorption| {
                let files: Vec<JsonFileAbsorption> = absorption
                    .hunks
                    .iter()
                    .map(|hunk| JsonFileAbsorption {
                        path: hunk.path.to_str_lossy().into_owned(),
                        hunks: get_hunk_ranges(hunk),
                    })
                    .collect();

                JsonCommitAbsorption {
                    commit_id: absorption.commit_id.to_hex().to_string(),
                    commit_summary: absorption.commit_summary.clone(),
                    reason: absorption.reason.clone(),
                    reason_description: absorption.reason.description().to_string(),
                    files,
                }
            })
            .collect();
        let commit_displays = commit_absorptions
            .iter()
            .map(|absorption| {
                theme::Commit(CommitIdRef {
                    commit_id: absorption.commit_id,
                    change_id: id_map
                        .change_id_ref(absorption.commit_id)
                        .map(|change_id| &change_id.change_id),
                })
                .to_string()
            })
            .collect();

        AbsorptionPlan {
            json: JsonAbsorbOutput {
                total_files,
                commits,
            },
            commit_displays,
        }
    }

    fn write_human(&self, out: &mut dyn WriteWithUtils, t: &Theme) -> std::fmt::Result {
        let total_files = self.json.total_files;
        if total_files == 0 {
            return writeln!(out, "No files to absorb");
        }
        writeln!(
            out,
            "Found {} changed file{} to absorb:",
            total_files,
            if total_files == 1 { "" } else { "s" }
        )?;
        writeln!(out)?;

        for (absorption, commit) in self.json.commits.iter().zip(&self.commit_displays) {
            writeln!(
                out,
                "Absorbed to commit: {} {}",
                commit, absorption.commit_summary
            )?;
            writeln!(out, "  ({})", t.hint.paint(&absorption.reason_description))?;

            for file in &absorption.files {
                let hunk_display = file.hunks.join(", ");
                writeln!(out, "    {} {}", file.path, t.hint.paint(&hunk_display))?;
            }
            writeln!(out)?;
        }
        Ok(())
    }
}

#[must_use]
pub(crate) struct AbsorbOutcome {
    skipped: Vec<SkippedAbsorption>,
    result: AbsorbResult,
}

enum AbsorbResult {
    /// Every plan entry targeted a commit that is merged upstream.
    NothingLeft,
    DryRun {
        plan: AbsorptionPlan,
    },
    Absorbed {
        plan: AbsorptionPlan,
        /// The part of `plan` that went through.
        absorbed: AbsorptionPlan,
        /// The number of files that could not be absorbed.
        total_rejected: usize,
        /// Why they could not be, if there are any.
        refusal: Option<String>,
        /// What the `post-commit` hook printed when it failed.
        post_commit_hook_failure: Option<String>,
    },
}

impl CliOutputHuman for AbsorbOutcome {
    fn is_rejection(&self) -> bool {
        matches!(
            self.result,
            AbsorbResult::Absorbed {
                refusal: Some(_),
                ..
            }
        )
    }

    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        let Self { skipped, result } = self;
        if !skipped.is_empty() {
            for skipped in &skipped {
                writeln!(
                    out,
                    "{}: not absorbing into {} {}: commit is merged upstream",
                    t.attention.paint("Skipped"),
                    theme::Commit(CommitId {
                        commit_id: skipped.commit_id,
                        change_id: None
                    }),
                    skipped.commit_summary,
                )?;
            }
            writeln!(
                out,
                "{}: most likely you want `but pull`, which removes landed work; in rare cases pass --allow-merged to absorb anyway",
                t.info.paint("Hint")
            )?;
        }

        match result {
            AbsorbResult::NothingLeft => {
                writeln!(out, "Nothing left to absorb")?;
            }
            AbsorbResult::DryRun { plan } => {
                plan.write_human(out, t)?;
                let message = t.success.paint("Dry run complete. No changes were made.");
                writeln!(out, "{message}")?;
            }
            AbsorbResult::Absorbed {
                absorbed,
                refusal,
                post_commit_hook_failure,
                ..
            } => {
                let anything_absorbed = !absorbed.json.commits.is_empty();
                if anything_absorbed || refusal.is_none() {
                    absorbed.write_human(out, t)?;
                    writeln!(out)?;
                }
                if anything_absorbed {
                    writeln!(
                        out,
                        "{}: you can run `but undo` to undo these changes",
                        t.info.paint("Hint")
                    )?;
                    if refusal.is_some() {
                        writeln!(out)?;
                    }
                }
                if let Some(refusal) = refusal {
                    writeln!(out, "{}: {refusal}", t.error.paint("Error"))?;
                    writeln!(
                        out,
                        "{}: run `but amend <file> -t <commit>` to try another commit from `but status`",
                        t.info.paint("Hint")
                    )?;
                }
                commit::write_post_commit_hook_failure(
                    out,
                    t,
                    post_commit_hook_failure.as_deref(),
                )?;
            }
        }
        Ok(())
    }
}

/// The output of `but absorb --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub(crate) enum AbsorbJson {
    /// Every change targeted a commit that is merged upstream, so nothing was absorbed.
    NothingLeft {
        /// Always false.
        ok: bool,
        /// The full hashes of the merged-upstream commits that were skipped.
        skipped_merged_upstream: Vec<String>,
    },
    /// The plan of a `--dry-run`. Nothing was absorbed.
    DryRun(JsonAbsorbOutput),
    /// The changes were absorbed.
    Absorbed {
        /// Whether every file was absorbed.
        ok: bool,
        /// The number of files that could not be absorbed.
        rejected: usize,
        plan: JsonAbsorbOutput,
        /// The full hashes of the merged-upstream commits that were skipped, absent when none were.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        skipped_merged_upstream: Vec<String>,
    },
}

impl CliOutput for AbsorbOutcome {
    type Json = AbsorbJson;

    fn on_json(self) -> AbsorbJson {
        let AbsorbOutcome { skipped, result } = self;
        let skipped_merged_upstream: Vec<String> = skipped
            .iter()
            .map(|skipped| skipped.commit_id.to_string())
            .collect();
        match result {
            AbsorbResult::NothingLeft => AbsorbJson::NothingLeft {
                ok: false,
                skipped_merged_upstream,
            },
            AbsorbResult::DryRun { plan } => AbsorbJson::DryRun(plan.json),
            AbsorbResult::Absorbed {
                plan,
                total_rejected,
                ..
            } => AbsorbJson::Absorbed {
                ok: total_rejected == 0,
                rejected: total_rejected,
                plan: plan.json,
                skipped_merged_upstream,
            },
        }
    }
}

fn format_hunk_range(hunk_header: &but_core::HunkHeader) -> String {
    if hunk_header.old_lines == 0 {
        // New file or added lines only
        format!("+{},{}", hunk_header.new_start, hunk_header.new_lines)
    } else if hunk_header.new_lines == 0 {
        // Deleted lines only
        format!("-{},{}", hunk_header.old_start, hunk_header.old_lines)
    } else {
        // Modified lines
        format!(
            "@{},{} +{},{}",
            hunk_header.old_start,
            hunk_header.old_lines,
            hunk_header.new_start,
            hunk_header.new_lines
        )
    }
}

fn get_hunk_ranges(hunk: &but_core::SingleHunk) -> Vec<String> {
    if let Some(hunk_header) = &hunk.hunk_header {
        vec![format_hunk_range(hunk_header)]
    } else {
        // Binary file or file too large - no hunk information
        vec!["(binary or large file)".to_string()]
    }
}
