//! Resolving conflicts without leaving the workspace, a conflicted commit's or those a merge
//! left in uncommitted files: each keeps one side, the other, or text written for it.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context as _, Result};
use bstr::{BString, ByteSlice as _};
use but_api::resolve::{self, HunkResolution, ResolutionSpec};
use but_core::DryRun;
use but_oplog::legacy::{OperationKind, SnapshotDetails};

use super::intent::{Run, worktree_status_changes};
use super::ops::rewritten;
use super::{Checkout, CommitId, Intent, OpKind, Rewritten, checkout, markers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keep {
    NewBase,
    Commit,
    Text(BString),
}

pub struct Resolved {
    pub resolved: usize,
    /// Conflicts still to resolve, lines and whole files.
    pub remaining: usize,
    /// The resolutions dropped all the commit's changes.
    pub emptied: bool,
    /// The commits above it that its new changes left conflicted, by their new ids.
    pub conflicted: HashSet<CommitId>,
}

/// Resolve conflicts of `commit`, each by its file and its place among the file's conflicts.
/// The rest stay conflicted. The commit is rewritten either way.
pub struct ResolveCommit {
    pub commit: CommitId,
    pub keep: Vec<(String, usize, Keep)>,
}

impl Intent for ResolveCommit {
    type Done = (Rewritten, Resolved);

    fn apply(self, run: &mut Run) -> Result<(Rewritten, Resolved)> {
        run.locked(|ctx, perm| resolve_commit(ctx, perm, self.commit, self.keep))
    }

    fn kind(&self) -> OpKind {
        OpKind::Resolve
    }
}

fn resolve_commit(
    ctx: &mut but_ctx::Context,
    perm: &mut but_ctx::access::RepoExclusive,
    commit: CommitId,
    keep: Vec<(String, usize, Keep)>,
) -> Result<(Rewritten, Resolved)> {
    let specs = (keep.into_iter())
        .map(|(file, index, keep)| {
            let resolution = match keep {
                Keep::NewBase => HunkResolution::Ours,
                Keep::Commit => HunkResolution::Theirs,
                Keep::Text(text) => HunkResolution::Content(
                    String::from_utf8(text.into())
                        .with_context(|| format!("What {file} keeps isn't UTF-8 text"))?,
                ),
            };
            Ok(ResolutionSpec {
                path: file,
                hunk: index + 1,
                resolution,
            })
        })
        .collect::<Result<_>>()?;
    // Rewriting the commit checks the workspace out again, which Git can't do over a file a
    // merge left conflicted, and Git's own words for that name none.
    {
        let repo = ctx.repo.get()?;
        let index = repo.index_or_empty()?;
        if let Some(entry) = (index.entries().iter())
            .find(|entry| entry.stage() != gix::index::entry::Stage::Unconflicted)
        {
            anyhow::bail!(
                but_error::Context::new(format!(
                    "Resolve the conflicts in {} first: applying checks the workspace out again, \
                     which Git can't do over a conflicted file",
                    entry.path(&index)
                ))
                .with_code(but_error::Code::PreconditionFailed)
            );
        }
    }
    let outcome = resolve::resolve_commit_conflict_hunks_with_perm(ctx, commit.0, specs, perm)?;
    let mut rewrites = rewritten(&outcome.workspace);
    rewrites.insert(commit, CommitId(outcome.new_commit));
    let remaining = (outcome.remaining.iter())
        .map(|file| file.hunks)
        .sum::<usize>()
        + outcome.manual.len();
    Ok((
        rewrites,
        Resolved {
            resolved: outcome.resolved,
            remaining,
            emptied: outcome.commit_emptied,
            conflicted: (outcome.workspace.conflicted_commits.iter())
                .map(|(id, _)| CommitId(*id))
                .collect(),
        },
    ))
}

/// Resolve conflicts a merge left in uncommitted files of `checkout`, each by its file and id:
/// what's kept replaces the conflict's markers, and a file with none left is marked resolved.
/// Done says how many files were. Recorded for undo in the main checkout, as discarding is; the
/// oplog can't restore a linked worktree, nor a commit checked out for editing.
pub struct ResolveMarkers {
    pub keep: Vec<(BString, String, Keep)>,
    pub checkout: Checkout,
}

impl Intent for ResolveMarkers {
    type Done = usize;

    fn status_changes(&self) -> Option<(Checkout, gix::notify::Changes)> {
        let paths = self.keep.iter().map(|(path, ..)| path.as_bstr());
        Some((self.checkout.clone(), worktree_status_changes(paths)))
    }

    fn apply(self, run: &mut Run) -> Result<usize> {
        let worktree = self.checkout.linked();
        let unrecorded = worktree.is_some() || super::edit::editing(run.ctx())?.is_some();
        run.locked(|ctx, perm| resolve_markers(ctx, perm, worktree, unrecorded, self.keep))
    }

    fn kind(&self) -> OpKind {
        OpKind::Resolve
    }
}

fn resolve_markers(
    ctx: &but_ctx::Context,
    perm: &mut but_ctx::access::RepoExclusive,
    worktree: Option<&bstr::BStr>,
    unrecorded: bool,
    keep: Vec<(BString, String, Keep)>,
) -> Result<usize> {
    let repo = checkout(ctx, worktree)?;
    let workdir = repo
        .workdir()
        .context("The checkout has no files")?
        .to_owned();
    let mut by_file: BTreeMap<BString, Vec<(String, Keep)>> = BTreeMap::new();
    for (file, id, keep) in keep {
        by_file.entry(file).or_default().push((id, keep));
    }
    // Every file's picks are found before any is written: a file changed since its conflicts
    // were shown stops them all, rather than leave the ones before it half done.
    let mut writes = Vec::new();
    for (file, picks) in by_file {
        let on_disk = workdir.join(gix::path::from_bstr(file.as_bstr())?);
        let text = std::fs::read(&on_disk).with_context(|| format!("Couldn't read {file}"))?;
        let lines = markers::lines(&text);
        let blocks = markers::blocks(&lines);
        let ids = markers::ids(&lines, &blocks);
        let mut kept = HashMap::new();
        for (id, keep) in picks {
            let (ix, block) = (ids.iter().zip(&blocks).enumerate())
                .find_map(|(ix, (shown, block))| (*shown == id).then_some((ix, block)))
                .with_context(|| {
                    format!("{file} changed since its conflicts were shown. Pick again.")
                })?;
            let text = match keep {
                Keep::NewBase => markers::text(&lines, block.ours.clone()),
                Keep::Commit => markers::text(&lines, block.theirs.clone()),
                Keep::Text(text) => text,
            };
            kept.insert(ix, text);
        }
        let whole = kept.len() == blocks.len();
        let text = markers::replace(&lines, &blocks, &kept);
        // JSON, as a notebook is, that keeps both sides of a conflict can stop parsing, which
        // nothing shows until it's opened: refused, while the file parses with one side kept.
        if whole && (file.ends_with(b".json") || file.ends_with(b".ipynb")) {
            let parses = |text: &[u8]| serde_json::from_slice::<serde_json::Value>(text);
            let ours = (blocks.iter().enumerate())
                .map(|(ix, block)| (ix, markers::text(&lines, block.ours.clone())))
                .collect();
            if parses(&markers::replace(&lines, &blocks, &ours)).is_ok()
                && let Err(err) = parses(&text)
            {
                anyhow::bail!(
                    "That leaves {file} not valid JSON ({err}). Keep one side, or edit it."
                );
            }
        }
        writes.push((file, on_disk, text, whole));
    }
    // Prepared once the picks are found, so a refused Apply leaves nothing to undo. One that
    // can't be recorded only logs: the files are still resolved, without an undo step.
    let snapshot = (!unrecorded)
        .then(|| {
            but_oplog::UnmaterializedOplogSnapshot::from_details_with_perm(
                ctx,
                SnapshotDetails::new(OperationKind::ResolveConflicts),
                perm.read_permission(),
                DryRun::No,
            )
        })
        .flatten();
    let resolved = (|| {
        let mut resolved = Vec::new();
        for (file, on_disk, text, whole) in writes {
            std::fs::write(&on_disk, text)?;
            if whole {
                resolved.push(file);
            }
        }
        let count = resolved.len();
        if count > 0 {
            but_workspace::resolve_worktree_conflicts(&repo, resolved)?;
        }
        Ok(count)
    })();
    // Even if it failed, as undo then puts back the files it wrote before that.
    if let Some(Err(err)) = snapshot.map(|snapshot| snapshot.commit(ctx, perm)) {
        tracing::warn!(?err, "couldn't record resolving conflicts for undo");
    }
    resolved
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::{Checkout, Keep, ResolveMarkers, markers};
    use crate::backend::ops::tests::{git, repo_with};

    #[test]
    fn keeping_both_sides_of_a_json_conflict_is_refused_when_it_stops_parsing() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            let write = |side: &str| {
                std::fs::write(path.join("cell.json"), format!("[\n  \"{side}\"\n]\n")).unwrap()
            };
            write("a");
            git(path, &["add", "cell.json"]);
            git(path, &["commit", "-qm", "cell"]);
            git(path, &["checkout", "-qb", "theirs"]);
            write("b");
            git(path, &["commit", "-qam", "b"]);
            git(path, &["checkout", "-q", "main"]);
            write("c");
            git(path, &["commit", "-qam", "c"]);
            let merged = (Command::new("git").current_dir(path))
                .args(["merge", "-q", "theirs"])
                .output()
                .unwrap();
            assert!(!merged.status.success(), "the merge conflicts");

            let text = std::fs::read(path.join("cell.json")).unwrap();
            let lines = markers::lines(&text);
            let blocks = markers::blocks(&lines);
            let id = markers::ids(&lines, &blocks)[0].clone();
            let mut both = markers::text(&lines, blocks[0].ours.clone());
            both.extend_from_slice(&markers::text(&lines, blocks[0].theirs.clone()));
            let resolve = |keep| {
                let keep = vec![("cell.json".into(), id.clone(), keep)];
                let checkout = Checkout::Main;
                crate::backend::apply(path, ResolveMarkers { keep, checkout }).map(|(n, _)| n)
            };
            let err =
                resolve(Keep::Text(both)).expect_err("two array items with no comma between them");
            assert!(err.to_string().contains("not valid JSON"), "{err}");
            assert_eq!(
                std::fs::read(path.join("cell.json")).unwrap(),
                text,
                "nothing is written"
            );
            assert_eq!(
                resolve(Keep::NewBase).unwrap(),
                1,
                "one side parses, and the file is resolved"
            );
        })
    }
}
