use anyhow::Context as _;
use bstr::{BStr, ByteSlice};
use but_ctx::Context;
use but_workspace::ui::Commit;
use gitbutler_project::Project;
use serde::{Deserialize, Serialize};
use tracing::instrument;

use crate::{
    CliError, CliId, CliResult, IdMap, bad_input,
    id::parser::parse_sources,
    legacy::workspace::{HeadInfoBranch, HeadInfoStack},
    theme::{self, Paint, Theme},
    tui::get_text::{self, HTML_COMMENT_END_MARKER, HTML_COMMENT_START_MARKER},
    utils::{CliOutput, CliOutputHuman, Confirm, ConfirmDefault, OutputChannel, WriteWithUtils},
};

const RETRY_REVIEW_ACTION: &str = "If you still need this action after the review state changes, retry the same command; it fetches the latest review data.";

/// Automatically merge the review once all prerequisites are met.
pub async fn enable_auto_merge(
    ctx: &mut Context,
    selector: Option<String>,
    off: bool,
    out: &mut OutputChannel,
) -> CliResult<()> {
    // Fail fast if no forge user is authenticated, before pushing or prompting.
    ensure_forge_authentication(ctx).await?;

    let review_ids = resolve_review_selection(ctx, selector, out)?;

    if review_ids.is_empty() {
        if let Some(out) = out.for_human() {
            writeln!(out, "No reviews selected")?;
        }
        return Ok(());
    }
    let review_count = review_ids.len();

    let action = if off { "disabled" } else { "enabled" };
    let mut skipped_reviews = 0;

    // Iterate over the reviews that need to be mutated. Skip if their in an invalid state.
    for review_id in review_ids {
        let review = but_api::legacy::forge::get_review(ctx, review_id).ok();

        if let Some(review) = review {
            if review.draft {
                if let Some(out) = out.for_human() {
                    writeln!(
                        out,
                        "Skipping review ({}{}) {}. Review is still draft.",
                        review.unit_symbol, review.number, review.title
                    )?;
                }
                skipped_reviews += 1;
                continue;
            }

            if !review.is_open() {
                if let Some(out) = out.for_human() {
                    writeln!(
                        out,
                        "Skipping review ({}{}) {}. Review is not open.",
                        review.unit_symbol, review.number, review.title
                    )?;
                }
                skipped_reviews += 1;
                continue;
            }

            if let Some(out) = out.for_human() {
                writeln!(
                    out,
                    "Auto-merge {} for review ({}{}) {}",
                    action, review.unit_symbol, review.number, review.title
                )?;
            }
        } else if let Some(out) = out.for_human() {
            writeln!(out, "Auto-merge {action} for review {review_id}")?;
        }

        but_api::legacy::forge::set_review_auto_merge(ctx.to_sync(), review_id, !off, None)
            .await
            .map_err(|err| match off {
                true => CliError::from(err),
                false => CliError::from(err).hint(
                    "Fix what the forge reported and retry, or merge the review on the forge without auto-merge",
                ),
            })?;
    }

    if let Some(out) = out.for_human() {
        for line in auto_merge_summary_lines(action, review_count, skipped_reviews) {
            writeln!(out, "{line}")?;
        }
    }

    Ok(())
}

fn auto_merge_summary_lines(
    action: &str,
    review_count: usize,
    skipped_reviews: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    let actual_reviews_modified = review_count - skipped_reviews;

    if actual_reviews_modified > 0 {
        let review_word = if actual_reviews_modified == 1 {
            "review"
        } else {
            "reviews"
        };
        lines.push(format!(
            "Auto-merge {action} for {actual_reviews_modified} {review_word}"
        ));
    }

    if skipped_reviews > 0 {
        let review_word = if skipped_reviews == 1 {
            "review"
        } else {
            "reviews"
        };
        lines.push(format!(
            "Skipped {skipped_reviews} {review_word} because of reasons.\n{RETRY_REVIEW_ACTION}"
        ));
    }

    lines
}

pub async fn set_draftiness(
    ctx: &mut Context,
    selector: Option<String>,
    draft: bool,
    out: &mut OutputChannel,
) -> CliResult<()> {
    // Fail fast if no forge user is authenticated, before pushing or prompting.
    ensure_forge_authentication(ctx).await?;

    let review_ids = resolve_review_selection(ctx, selector, out)?;

    if review_ids.is_empty() {
        if let Some(out) = out.for_human() {
            writeln!(out, "No reviews selected")?;
        }
        return Ok(());
    }
    let review_count = review_ids.len();
    let mut skipped_reviews = 0;

    // Iterate over the reviews and validate the state, before mutating.
    for review_id in review_ids {
        let review = but_api::legacy::forge::get_review(ctx, review_id).ok();

        if let Some(review) = review {
            if !review.is_open() {
                if let Some(out) = out.for_human() {
                    writeln!(
                        out,
                        "Skipping review ({}{}) {}. Review is not open.",
                        review.unit_symbol, review.number, review.title
                    )?;
                }
                skipped_reviews += 1;
                continue;
            }

            if draft && review.draft {
                if let Some(out) = out.for_human() {
                    writeln!(
                        out,
                        "Skipping review ({}{}) {}. Review is already draft.",
                        review.unit_symbol, review.number, review.title
                    )?;
                }
                skipped_reviews += 1;
                continue;
            }

            if !draft && !review.draft {
                if let Some(out) = out.for_human() {
                    writeln!(
                        out,
                        "Skipping review ({}{}) {}. Review is already ready for review.",
                        review.unit_symbol, review.number, review.title
                    )?;
                }
                skipped_reviews += 1;
                continue;
            }

            if let Some(out) = out.for_human() {
                let action = if draft {
                    "Set as draft"
                } else {
                    "Set as ready"
                };
                writeln!(
                    out,
                    "{} review ({}{}) {}",
                    action, review.unit_symbol, review.number, review.title
                )?;
            }
        } else if let Some(out) = out.for_human() {
            let action = if draft {
                "Set as draft"
            } else {
                "Set as ready"
            };
            writeln!(out, "{action} review {review_id}")?;
        }

        but_api::legacy::forge::set_review_draftiness(ctx.to_sync(), review_id, draft).await?;
    }

    if let Some(out) = out.for_human() {
        let action = if draft {
            "set as draft"
        } else {
            "set as ready"
        };
        let actual_reviews_modified = review_count - skipped_reviews;

        if actual_reviews_modified > 0 {
            let review_word = if actual_reviews_modified == 1 {
                "review"
            } else {
                "reviews"
            };
            writeln!(out, "{actual_reviews_modified} {review_word} {action}.")?;
        }

        if skipped_reviews > 0 {
            let review_word = if skipped_reviews == 1 {
                "review"
            } else {
                "reviews"
            };
            writeln!(
                out,
                "Skipped {skipped_reviews} {review_word} because review state is incompatible with this action.\n{RETRY_REVIEW_ACTION}"
            )?;
        }
    }

    Ok(())
}

pub fn set_review_template(
    ctx: &mut Context,
    template_path: Option<String>,
    out: &mut OutputChannel,
) -> anyhow::Result<()> {
    if let Some(path) = template_path {
        let message = format!("Set review template path to: {path}");
        but_api::legacy::forge::set_review_template(ctx, Some(path))?;
        if let Some(out) = out.for_human() {
            writeln!(out, "{message}")?;
        }
    } else {
        let current_template = but_api::legacy::forge::review_template(ctx)?;
        let available_templates = but_api::legacy::forge::list_available_review_templates(ctx)?;
        let template_options = available_templates
            .into_iter()
            .map(|template| {
                let label = if let Some(current) = &current_template {
                    if template == current.path {
                        format!("{template} (current)")
                    } else {
                        template.clone()
                    }
                } else {
                    template.clone()
                };
                (label, template)
            })
            .collect::<Vec<_>>();
        let template_options = nonempty::NonEmpty::from_vec(template_options)
            .context("No review templates available")?;
        let selected_template = {
            let mut input = out
                .prepare_for_terminal_input()
                .context("Human input required - run this in a terminal")?;
            input
                .prompt_select(
                    "Select a review template (and press Enter)",
                    &template_options,
                )?
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("Could not determine selected review template"))?
        };
        let message = format!("Set review template path to: {selected_template}");
        but_api::legacy::forge::set_review_template(ctx, Some(selected_template))?;
        if let Some(out) = out.for_human() {
            writeln!(out, "{message}")?;
        }
    }

    Ok(())
}

/// Open the review URL(s) in the default web browser.
/// If no selector is given, prompts the user to choose from reviews in the workspace.
pub async fn open_review(
    ctx: &mut Context,
    selector: Option<String>,
    out: &mut OutputChannel,
) -> anyhow::Result<()> {
    let review_ids = resolve_review_selection(ctx, selector, out)?;

    if review_ids.is_empty() {
        if let Some(out) = out.for_human() {
            writeln!(out, "No reviews selected")?;
        }
        if let Some(out) = out.for_json() {
            out.write_value(serde_json::json!([]))?;
        }
        return Ok(());
    }

    open_reviews(
        &review_ids,
        |review_id| but_api::legacy::forge::get_review(ctx, review_id),
        |url| Ok(open::that(url)?),
        out,
    )
}

/// Look up each review, open its URL with `launch`, and report every opened review.
/// The JSON output is one array, so a multi-review selection is still a single JSON document.
fn open_reviews(
    review_ids: &[usize],
    mut get_review: impl FnMut(usize) -> anyhow::Result<but_forge::ForgeReview>,
    mut launch: impl FnMut(&str) -> anyhow::Result<()>,
    out: &mut OutputChannel,
) -> anyhow::Result<()> {
    let mut opened = Vec::with_capacity(review_ids.len());
    for &review_id in review_ids {
        let review =
            get_review(review_id).with_context(|| format!("Failed to get review {review_id}"))?;
        launch(&review.html_url)
            .with_context(|| format!("Failed to open URL: {}", review.html_url))?;
        if let Some(out) = out.for_human() {
            let t = theme::get();
            writeln!(
                out,
                "{} {}{}",
                t.success.paint("Opened"),
                t.pr_number.paint(&review.unit_symbol),
                t.pr_number.paint(review.number.to_string())
            )?;
            writeln!(
                out,
                "  {} {}",
                t.hint.paint("URL:"),
                t.link.paint(&review.html_url)
            )?;
        }
        opened.push(serde_json::json!({
            "url": review.html_url,
            "number": review.number,
        }));
    }
    if let Some(out) = out.for_json() {
        out.write_value(serde_json::Value::Array(opened))?;
    }

    Ok(())
}

/// If no branch is specified, prompts the user to select one.
/// If there is only one branch without a review, asks for confirmation.
#[expect(clippy::too_many_arguments)]
pub async fn create_review(
    ctx: &mut Context,
    current_dir: &std::path::Path,
    branch: Option<String>,
    skip_force_push_protection: bool,
    with_force: bool,
    run_hooks: bool,
    default: bool,
    draft: bool,
    message: Option<ForgeReviewMessage>,
    out: &mut OutputChannel,
) -> CliResult<CreateReviewOutcome> {
    // Fail fast if no forge user is authenticated, before pushing or prompting.
    ensure_forge_authentication(ctx).await?;

    // Publishing reviews is a write path, so use fresh forge state. A stale cache can
    // make stacked publication try to recreate a dependency review that already exists.
    let review_map = get_review_map_strict(ctx, Some(but_forge::CacheConfig::NoCache))?;
    let lanes = crate::legacy::workspace::applied_lanes(ctx)?;

    let maybe_branch_names = if let Some(branch_id) = branch {
        Some(get_branch_names(&ctx.legacy_project, &branch_id)?)
    } else {
        let branches_without_prs = get_branches_without_prs(&review_map, &lanes)?;

        if branches_without_prs.is_empty() {
            return Ok(CreateReviewOutcome::AllBranchesHaveReviews);
        } else if branches_without_prs.len() == 1 {
            let branch_name = &branches_without_prs[0];
            let mut inout = out
                .prepare_for_terminal_input()
                .context("Terminal input not available. Please specify a branch using command line arguments.")?;
            let draftiness = if draft { "draft " } else { "" };
            if inout.confirm(
                format!("Do you want to open a new {draftiness}review on branch '{branch_name}'?"),
                ConfirmDefault::Yes,
            )? == Confirm::Yes
            {
                Some(vec![branch_name.clone()])
            } else {
                return Ok(CreateReviewOutcome::Declined);
            }
        } else {
            None
        }
    };

    handle_multiple_branches_in_workspace(
        ctx,
        current_dir,
        &review_map,
        &lanes,
        skip_force_push_protection,
        with_force,
        run_hooks,
        default,
        draft,
        message.as_ref(),
        out,
        maybe_branch_names,
    )
    .await
}

#[must_use]
pub enum CreateReviewOutcome {
    AllBranchesHaveReviews,
    /// The user declined to open a review on the only branch without one.
    Declined,
    NoBranchesSelected,
    Published {
        outcome: PublishReviewsOutcome,
        /// Where `but` runs, which tells agent output which PR this session opened.
        current_dir: std::path::PathBuf,
    },
}

impl CliOutputHuman for CreateReviewOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        agent: bool,
        _theme: &'static Theme,
    ) -> anyhow::Result<()> {
        match self {
            CreateReviewOutcome::AllBranchesHaveReviews => {
                writeln!(out, "All branches already have reviews.")?;
            }
            CreateReviewOutcome::Declined => {}
            CreateReviewOutcome::NoBranchesSelected => {
                writeln!(
                    out,
                    "No branches selected for review publication. Aborting."
                )?;
            }
            CreateReviewOutcome::Published {
                outcome,
                current_dir,
            } => {
                let pr_created_tag = agent
                    .then(|| pr_created_tag_for(&current_dir, &outcome.published))
                    .flatten();
                display_review_publication_summary(outcome, out)?;
                if let Some(tag) = pr_created_tag {
                    writeln!(
                        out,
                        "\nClaude desktop counts this PR as opened by this session, which Auto-fix needs, when your reply contains:\n{tag}"
                    )?;
                }
            }
        }
        Ok(())
    }
}

impl CliOutput for CreateReviewOutcome {
    /// Null when no review was published.
    type Json = Option<PublishReviewsOutcome>;

    fn on_json(self) -> Option<PublishReviewsOutcome> {
        match self {
            CreateReviewOutcome::Published { outcome, .. } => Some(outcome),
            CreateReviewOutcome::AllBranchesHaveReviews
            | CreateReviewOutcome::Declined
            | CreateReviewOutcome::NoBranchesSelected => None,
        }
    }
}

/// Make sure that the account that is about to be used in this repository's forge is correctly authenticated.
async fn ensure_forge_authentication(ctx: &mut Context) -> CliResult<()> {
    let (storage, forge_repo_info, preferred_forge_user) = {
        let remote_url = ctx
            .project_meta()?
            .target_remote_url(&*ctx.repo.get()?)
            .map_err(|err| {
                bad_input(format!("{err:#}")).hint(
                    "Run `but config push-remote <name>`, first adding the remote with `git remote add <name> <url>` if it is missing, then retry",
                )
            })?;
        let forge_repo_info = but_forge::derive_forge_repo_info(
            &remote_url,
            ctx.legacy_project
                .forge_override
                .as_deref()
                .and_then(but_forge::ForgeName::from_override_str),
        );
        (
            but_forge_storage::Controller::from_path(but_path::app_data_dir()?),
            forge_repo_info,
            ctx.legacy_project.preferred_forge_user.clone(),
        )
    };

    let forge_repo_info = forge_repo_info.ok_or_else(|| {
        bad_input(
            "Unable to determine the forge for this project. Is target branch associated with a supported forge?",
        )
        .hint(
            "If this is a self-hosted GitHub or GitLab, run `but config forge auth` in a terminal (an agent has to ask the user to run it). Otherwise, run `but push <branch>` and open the review on the forge's website",
        )
    })?;

    let forge_display_name = match forge_repo_info.forge {
        but_forge::ForgeName::Azure => {
            return Err(bad_input("Azure is unsupported at the minute. Sorry 😞.")
                .hint("Run `but push <branch>` and open the review on the Azure DevOps website")
                .into());
        }
        but_forge::ForgeName::GitButler => {
            return Err(
                bad_input("GitButler Code doesn't support pull requests from `but` yet")
                    .hint("Run `but push <branch>` and open the pull request on GitButler Code's website")
                    .into(),
            );
        }
        but_forge::ForgeName::GitHub => "GitHub",
        but_forge::ForgeName::GitLab => "GitLab",
        but_forge::ForgeName::Bitbucket => "Bitbucket",
    };

    let account_validity =
        but_forge::check_forge_account_is_valid(preferred_forge_user, &forge_repo_info, &storage)
            .await?;

    let refusal = match account_validity {
        // An unreachable forge reports `Invalid` too, as the credentials check can't tell them apart.
        but_forge::ForgeAccountValidity::Invalid => {
            "Known account is not correctly authenticated, or the forge can't be reached."
        }
        but_forge::ForgeAccountValidity::NoCredentials => "No authenticated forge users found.",
        but_forge::ForgeAccountValidity::Valid => return Ok(()),
    };
    let mut hint = format!(
        "Run `but config forge auth` in a terminal to authenticate with {forge_display_name}, then retry. It prompts for input, so an agent has to ask the user to run it"
    );
    // The token login only adds github.com accounts, and an account stored earlier is used first.
    if matches!(
        account_validity,
        but_forge::ForgeAccountValidity::NoCredentials
    ) && forge_repo_info.forge == but_forge::ForgeName::GitHub
        && forge_repo_info.is_public_host()
    {
        hint.push_str(
            ". If the user allows it, an agent can log in with a GitHub token instead: `echo \"$GH_TOKEN\" | but config forge auth --with-token`",
        );
    }
    Err(bad_input(refusal).hint(hint).into())
}

fn get_branches_without_prs(
    review_map: &std::collections::HashMap<String, Vec<but_forge::ForgeReview>>,
    lanes: &[HeadInfoStack],
) -> anyhow::Result<Vec<String>> {
    let mut branches_without_prs = Vec::new();
    for lane in lanes {
        for branch in &lane.branches {
            let branch_name = &branch.name;
            if !review_map.contains_key(branch_name)
                || review_map
                    .get(branch_name)
                    .map(|v| v.is_empty())
                    .unwrap_or(true)
            {
                // This means that there are no associated reviews that are open, but that doesn't mean that there are
                // no associated reviews.
                if branch.review_id.is_none() {
                    branches_without_prs.push(branch_name.to_owned());
                }
            }
        }
    }
    Ok(branches_without_prs)
}

fn get_branch_names(project: &Project, branch_id: &str) -> anyhow::Result<Vec<String>> {
    let ctx = Context::new_from_legacy_project(project.clone())?;
    let id_map = IdMap::legacy_new_from_context(&ctx)?;
    let branch_ids = id_map
        .parse_using_context(branch_id, &ctx)?
        .iter()
        .filter_map(|clid| match clid {
            CliId::Branch(branch) => Some(branch.name.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();

    if branch_ids.is_empty() {
        anyhow::bail!("No branch found for ID: {branch_id}");
    }

    Ok(branch_ids)
}

#[expect(clippy::too_many_arguments)]
pub async fn handle_multiple_branches_in_workspace(
    ctx: &mut Context,
    current_dir: &std::path::Path,
    review_map: &std::collections::HashMap<String, Vec<but_forge::ForgeReview>>,
    lanes: &[HeadInfoStack],
    skip_force_push_protection: bool,
    with_force: bool,
    run_hooks: bool,
    default_message: bool,
    draft: bool,
    message: Option<&ForgeReviewMessage>,
    out: &mut OutputChannel,
    selected_branches: Option<Vec<String>>,
) -> CliResult<CreateReviewOutcome> {
    let mut overall_outcome = PublishReviewsOutcome {
        published: vec![],
        already_existing: vec![],
        review_sync: vec![],
    };

    let selected_branches = if let Some(branches) = selected_branches {
        branches
    } else {
        prompt_for_branch_selection(ctx, review_map, lanes, out)?
    };

    if selected_branches.is_empty() {
        return Ok(CreateReviewOutcome::NoBranchesSelected);
    }
    if let Some(outside) = selected_branches
        .iter()
        .find(|name| !lanes.iter().any(|lane| lane.contains_branch(name)))
    {
        return Err(anyhow::anyhow!(
            "Branch '{outside}' is neither in the workspace nor in a linked worktree"
        )
        .into());
    }

    // Lanes resting on other lanes share the branches beneath them, which must be published once.
    let mut handled = std::collections::HashSet::new();
    for lane in lanes {
        let Some(top_most_selected_head) = lane
            .branches
            .iter()
            .find(|branch| selected_branches.contains(&branch.name))
        else {
            continue;
        };

        let outcome = publish_reviews_for_branch_and_dependents(
            ctx,
            &top_most_selected_head.name,
            review_map,
            &mut handled,
            skip_force_push_protection,
            with_force,
            run_hooks,
            default_message,
            draft,
            message,
            out,
        )
        .await?;

        overall_outcome.published.extend(outcome.published);
        overall_outcome
            .already_existing
            .extend(outcome.already_existing);
        overall_outcome.review_sync.extend(outcome.review_sync);
    }

    Ok(CreateReviewOutcome::Published {
        outcome: overall_outcome,
        current_dir: current_dir.to_owned(),
    })
}

/// Claude desktop lets a session turn on Auto-fix only for a PR it saw the session open:
/// one made with `gh pr create`, or one whose URL the agent's reply puts in this tag.
/// The app accepts the tag only for the branch checked out in the session's folder, so this
/// reads `HEAD` where `but` was invoked, not in the main worktree that `ctx` opens.
fn pr_created_tag_for(
    current_dir: &std::path::Path,
    published: &[but_forge::ForgeReview],
) -> Option<String> {
    let head = gix::discover(current_dir).ok()?.head_name().ok()??;
    let review = published
        .iter()
        .find(|review| head.shorten() == review.source_branch.as_bytes())?;
    Some(format!("<pr-created>{}</pr-created>", review.html_url))
}

fn prompt_for_branch_selection(
    ctx: &Context,
    review_map: &std::collections::HashMap<String, Vec<but_forge::ForgeReview>>,
    lanes: &[HeadInfoStack],
    out: &mut OutputChannel,
) -> anyhow::Result<Vec<String>> {
    let project_meta = ctx.project_meta()?;
    let repo = &*ctx.repo.get()?;
    let base_branch_id = repo
        .find_reference(project_meta.target_ref_or_err()?)?
        .id()
        .detach();

    let mut branch_options = Vec::new();
    for lane in lanes {
        for branch in &lane.branches {
            let mut branch_ref = repo.find_reference(branch.reference.as_ref())?;
            let branch_id = branch_ref.peel_to_id()?;
            let commits = but_workspace::local_commits_for_branch(branch_id, base_branch_id)?;
            let reviews = review_map
                .get(&branch.name)
                .map(|reviews| {
                    reviews
                        .iter()
                        .map(|r| format!("{}{}", r.unit_symbol, r.number))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let review_str = if reviews.is_empty() {
                String::new()
            } else {
                format!(" ({})", reviews.join(", "))
            };
            branch_options.push((
                format!(
                    "{branch} - {num_commits} commit{plural}{review}",
                    branch = branch.name,
                    num_commits = commits.len(),
                    plural = if commits.len() == 1 { "" } else { "s" },
                    review = review_str,
                ),
                branch.name.clone(),
            ));
        }
    }

    let Some(branch_options) = nonempty::NonEmpty::from_vec(branch_options) else {
        if let Some(out) = out.for_human() {
            writeln!(out, "No branches available to publish.")?;
        }
        return Ok(vec![]);
    };

    let mut input = out
        .prepare_for_terminal_input()
        .context("Terminal input not available. Please specify branches to publish using command line arguments.")?;
    let selected_branches = input
        .prompt_multi_select("Select branches to publish", &branch_options)?
        .ok_or_else(|| anyhow::anyhow!("No branches selected. Aborting."))?
        .into_iter()
        .cloned()
        .collect();

    Ok(selected_branches)
}

#[expect(clippy::too_many_arguments)]
async fn publish_reviews_for_branch_and_dependents(
    ctx: &mut Context,
    branch_name: &str,
    review_map: &std::collections::HashMap<String, Vec<but_forge::ForgeReview>>,
    handled: &mut std::collections::HashSet<String>,
    skip_force_push_protection: bool,
    with_force: bool,
    run_hooks: bool,
    default_message: bool,
    draft: bool,
    message: Option<&ForgeReviewMessage>,
    out: &mut OutputChannel,
) -> CliResult<PublishReviewsOutcome> {
    let t = theme::get();
    let branch = gix::refs::Category::LocalBranch.to_full_name(branch_name)?;
    let chain = crate::legacy::workspace::review_chain(ctx, branch.as_ref())?
        .with_context(|| format!("Branch '{branch_name}' is in no lane"))?;
    let dependencies = chain.len() - 1;

    if let Some(out) = out.for_human() {
        if dependencies > 0 {
            writeln!(
                out,
                "Pushing {} with {} dependent branch(es)...",
                t.local_branch.paint(branch_name),
                dependencies
            )?;
        } else {
            writeln!(out, "Pushing {}...", t.local_branch.paint(branch_name))?;
        }
    }

    let result = but_api::legacy::workspace::workspace_branch_and_ancestors_push_only(
        ctx,
        with_force,
        skip_force_push_protection,
        branch.as_ref(),
        run_hooks,
        vec![],
    )
    .map_err(|err| crate::command::legacy::push::explain_refused_target(ctx, branch_name, err))?;

    if let Some(out) = out.for_human() {
        // Show the remote the subject branch actually landed on, which may differ from the
        // push default when the branch tracks another remote.
        let remote_names = ctx.repo.get()?.remote_names();
        let pushed_to = result
            .branch_to_remote
            .iter()
            .find(|(pushed_branch, _, _)| pushed_branch == branch_name)
            .and_then(|(_, remote_ref, _)| {
                but_core::extract_remote_name_and_short_name(remote_ref.as_ref(), &remote_names)
            })
            .map(|(remote, _)| remote)
            .unwrap_or_else(|| result.remote.clone());
        writeln!(
            out,
            "  {} Pushed to {}",
            t.sym().success,
            t.remote_branch.paint(&pushed_to)
        )?;
    }

    let mut newly_published = Vec::new();
    let mut already_existing = Vec::new();
    for branch in &chain {
        if !handled.insert(branch.name.clone()) {
            continue;
        }
        let message_plan =
            review_message_plan_for_branch(&branch.name, branch_name, default_message, message);
        let published_review = publish_review_for_branch(
            ctx,
            branch,
            review_map,
            message_plan.default_message,
            draft,
            message_plan.message,
            out,
        )
        .await?;
        match published_review {
            PublishReviewResult::Published(review) => {
                newly_published.push(*review);
            }
            PublishReviewResult::AlreadyExists(reviews) => {
                already_existing.extend(reviews);
            }
        }
    }

    // Batch creation uses the create-only primitive above and synchronizes the complete
    // workspace review stack once all review associations are cached.
    let review_sync =
        but_api::legacy::forge::sync_review_stack_after_review_creation(ctx.to_sync(), branch)
            .await;

    let outcome = PublishReviewsOutcome {
        published: newly_published,
        already_existing,
        review_sync: vec![review_sync],
    };

    Ok(outcome)
}

/// Display a summary of published and already existing reviews for humans.
///
/// Already-existing reviews (usually the selected branch's dependencies) print
/// before newly created ones so the summary ends on the command's actual
/// outcome — readers and tools that only look at the last lines see the
/// created review, not a dependency that already had one.
fn display_review_publication_summary(
    outcome: PublishReviewsOutcome,
    out: &mut dyn std::fmt::Write,
) -> std::fmt::Result {
    if !outcome.already_existing.is_empty() {
        writeln!(out)?;
        for review in &outcome.already_existing {
            print_existing_pr_info(review, out)?;
        }
    }

    if !outcome.published.is_empty() {
        writeln!(out)?;
        for review in &outcome.published {
            print_new_pr_info(review, out)?;
        }
    }

    for sync in &outcome.review_sync {
        if let but_forge::ReviewSyncOutcome::Failed { message } = sync {
            writeln!(
                out,
                "\n{} Reviews were created, but stack synchronization failed: {message}",
                theme::get().sym().warning
            )?;
        }
    }

    Ok(())
}

fn print_new_pr_info(
    review: &but_forge::ForgeReview,
    out: &mut dyn std::fmt::Write,
) -> std::fmt::Result {
    let t = theme::get();
    writeln!(
        out,
        "{} {} {}{}",
        t.sym().success,
        t.success.paint("Created review"),
        t.pr_number.paint(&review.unit_symbol),
        t.pr_number.paint(review.number.to_string())
    )?;
    writeln!(out, "  {} {}", t.hint.paint("Title:"), review.title)?;
    writeln!(
        out,
        "  {} {}",
        t.hint.paint("Branch:"),
        t.remote_branch.paint(&review.source_branch)
    )?;
    writeln!(
        out,
        "  {} {}",
        t.hint.paint("URL:"),
        t.link.paint(&review.html_url)
    )?;
    if review.draft {
        writeln!(out, "  {}", t.hint.paint("Draft only"))?;
    }

    Ok(())
}

fn print_existing_pr_info(
    review: &but_forge::ForgeReview,
    out: &mut dyn std::fmt::Write,
) -> std::fmt::Result {
    let t = theme::get();
    writeln!(
        out,
        "{} {} {}{}",
        t.attention.paint("PR already exists for"),
        t.remote_branch.paint(&review.source_branch),
        t.pr_number.paint(&review.unit_symbol),
        t.pr_number.paint(review.number.to_string())
    )?;
    writeln!(
        out,
        "  {} {}",
        t.hint.paint("URL:"),
        t.link.paint(&review.html_url)
    )?;

    Ok(())
}

/// The output of `but pr new --json` when it published reviews.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublishReviewsOutcome {
    /// The reviews this run opened.
    published: Vec<but_forge::ForgeReview>,
    /// The reviews that were open already for the selected branches.
    already_existing: Vec<but_forge::ForgeReview>,
    /// The result of updating the descriptions and target branches of the reviews in each
    /// stack this run pushed.
    review_sync: Vec<but_forge::ReviewSyncOutcome>,
}

enum PublishReviewResult {
    Published(Box<but_forge::ForgeReview>),
    AlreadyExists(Vec<but_forge::ForgeReview>),
}

struct ReviewMessagePlan<'a> {
    default_message: bool,
    message: Option<&'a ForgeReviewMessage>,
}

fn review_message_plan_for_branch<'a>(
    branch_name: &str,
    selected_branch_name: &str,
    default_message: bool,
    selected_branch_message: Option<&'a ForgeReviewMessage>,
) -> ReviewMessagePlan<'a> {
    let is_selected_branch = branch_name == selected_branch_name;
    ReviewMessagePlan {
        default_message: default_message
            || (!is_selected_branch && selected_branch_message.is_some()),
        message: is_selected_branch
            .then_some(selected_branch_message)
            .flatten(),
    }
}

#[derive(Clone, Debug)]
pub struct ForgeReviewMessage {
    pub title: String,
    pub body: String,
}

/// Join the `-m` values and the content of `-F` with blank lines, the file last.
///
/// Returns `None` if there are neither.
pub fn join_review_message(mut message: Vec<String>, file: Option<String>) -> Option<String> {
    if let Some(file) = file {
        // A file that starts with the title from `-m` is the whole message already.
        let mut lines = file.trim_start().lines().map(str::trim);
        if let [title] = &message[..]
            && lines.next() == Some(title.trim())
            && lines.next().unwrap_or_default().is_empty()
        {
            message.clear();
        }
        message.push(file);
    }
    (!message.is_empty()).then(|| message.join("\n\n"))
}

/// Split `content` into a title, its first line, and a body. Return `None` if the first line is blank,
/// which is how the review editor's user aborts.
pub fn parse_review_message(content: &str) -> Option<ForgeReviewMessage> {
    let mut lines = content.lines();
    let title = lines.next()?.trim().to_string();
    if title.is_empty() {
        return None;
    }

    let body = lines
        .skip_while(|l| l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    Some(ForgeReviewMessage { title, body })
}

async fn publish_review_for_branch(
    ctx: &mut Context,
    branch: &HeadInfoBranch,
    review_map: &std::collections::HashMap<String, Vec<but_forge::ForgeReview>>,
    default_message: bool,
    draft: bool,
    message: Option<&ForgeReviewMessage>,
    out: &mut OutputChannel,
) -> CliResult<PublishReviewResult> {
    let branch_name = branch.name.as_str();
    let existing_reviews = review_map.get(branch_name);
    if let Some(reviews) = existing_reviews
        && !reviews.is_empty()
    {
        return Ok(PublishReviewResult::AlreadyExists(reviews.clone()));
    }
    if let Some(review_id) = branch.review_id
        && let Ok(review) = but_api::legacy::forge::get_review(ctx, review_id)
        && review.is_open()
        && review_source_branch_matches(&review, branch_name)
    {
        return Ok(PublishReviewResult::AlreadyExists(vec![review]));
    }

    let target_branch =
        but_api::legacy::forge::review_creation_target(ctx, branch.reference.as_ref())?;
    if let Some(out) = out.for_human() {
        let t = theme::get();
        let draftiness = if draft { "draft " } else { "" };
        writeln!(
            out,
            "Creating {}review for {} {} {}...",
            draftiness,
            t.local_branch.paint(branch_name),
            t.sym().arrow.info(),
            t.remote_branch.paint(&target_branch)
        )?;
    }

    let commit = default_commit(ctx, branch_name)?;
    let (title, body) = if let Some(message) = message {
        (message.title.clone(), message.body.clone())
    } else if default_message {
        let title = extract_commit_title(commit.as_ref())
            .map(|t| t.to_string())
            .unwrap_or(branch_name.to_string());
        let body = extract_commit_description(commit.as_ref())
            .map(|b| b.join("\n"))
            .unwrap_or_default();
        (title, body)
    } else {
        get_pr_title_and_body_from_editor(ctx, commit.as_ref(), branch_name)?
    };

    let review = but_api::legacy::forge::publish_review_only(
        ctx.to_sync(),
        branch.reference.clone(),
        but_forge::CreateForgeReviewParams {
            title,
            body,
            source_branch: branch_name.to_string(),
            target_branch,
            draft,
        },
    )
    .await
    .map_err(|err| match CliError::from(err) {
        CliError::BadInput(refusal) if !refusal.has_hint() => refusal
            .hint("The branch is pushed already. Fix that, then retry")
            .into(),
        err => err,
    })?;
    Ok(PublishReviewResult::Published(Box::new(review)))
}

/// Get the default commit for the branch, if it has exactly one commit.
fn default_commit(ctx: &Context, branch_name: &str) -> Result<Option<Commit>, anyhow::Error> {
    let commits = branch_commits(ctx, branch_name)?;
    let commit = if commits.len() == 1 {
        commits.into_iter().next()
    } else {
        None
    };

    Ok(commit)
}

fn branch_commits(ctx: &Context, branch_name: &str) -> anyhow::Result<Vec<Commit>> {
    let lanes = crate::legacy::workspace::applied_lanes_with_expensive_commit_info(ctx)?;
    Ok(lanes
        .iter()
        .find_map(|lane| lane.branch(branch_name))
        .map(|branch| branch.commits.clone())
        .unwrap_or_default())
}

/// Prompt the user to enter the PR title and description using their default editor.
/// Opens a single file where the first line is the title and the rest is the description.
/// Pre-fills with commit message if available and includes commit list with files.
fn get_pr_title_and_body_from_editor(
    ctx: &Context,
    commit: Option<&Commit>,
    branch_name: &str,
) -> anyhow::Result<(String, String)> {
    let mut template = String::new();

    let commit_title =
        extract_commit_title(commit).map(|s| s.replace(HTML_COMMENT_START_MARKER, "<\\!--"));
    if let Some(commit_title) = commit_title {
        template.push_str(&commit_title);
    } else {
        template.push_str(branch_name);
    }
    template.push('\n');

    template.push('\n');

    let commit_description = extract_commit_description(commit);
    if let Some(commit_description) = commit_description {
        for line in commit_description {
            template.push_str(line);
            template.push('\n');
        }
    } else if let Some(review_template) = but_api::legacy::forge::review_template(ctx)? {
        template.push_str(&review_template.content);
        template.push('\n');
    }

    let mut instructions = format!(
        "
# Creating PR for branch: {branch_name}

Save and exit this file to create a PR for branch {branch_name} with the commits detailed below.

The FIRST LINE becomes the title. Leaving it empty ABORTS the operation.
EVERYTHING ELSE becomes the description.
HTML comments are stripped before submit.
"
    );

    if let Ok(commits) = branch_commits(ctx, branch_name)
        && !commits.is_empty()
    {
        instructions.push_str("\n# Commits in this PR:\n\n");

        let repo = ctx.repo.get()?;
        for (idx, commit) in commits.iter().enumerate() {
            let commit_title = commit
                .message
                .lines()
                .next()
                .and_then(|l| l.to_str().ok())
                .unwrap_or("")
                // Note: Must strip away any comment end markers to prevent prematurely closing the
                // instructions comment
                .replace(HTML_COMMENT_END_MARKER, "--\\>");
            instructions.push_str(&format!(
                "{}. {} ({})\n",
                idx + 1,
                commit_title,
                commit.id.to_hex_with_len(7)
            ));

            let parent = commit.parent_ids.first().copied();
            if let Ok(changes) = but_core::diff::TreeChanges::from_trees(&repo, parent, commit.id) {
                let mut changes: Vec<String> = changes
                    .0
                    .iter()
                    .map(|change| {
                        let tree_change: but_core::TreeChange = change.clone().into();
                        let status = match tree_change.status.kind() {
                            but_core::TreeStatusKind::Addition => "A",
                            but_core::TreeStatusKind::Deletion => "D",
                            but_core::TreeStatusKind::Modification => "M",
                            but_core::TreeStatusKind::Rename => "R",
                        };
                        format!("{status} {}", tree_change.path)
                    })
                    .collect();
                changes.sort();

                if !changes.is_empty() {
                    for change in changes.iter().take(10) {
                        instructions.push_str(&format!("    - {change}\n"));
                    }
                    if changes.len() > 10 {
                        instructions
                            .push_str(&format!("    ... and {} more files\n", changes.len() - 10));
                    }
                }
            }
        }
    }

    template.push_str(&format!("<!-- GITBUTLER INSTRUCTIONS{instructions}-->"));

    let content = get_text::from_editor("pr_message", &template, ".md")?.to_string();
    let content_without_comments = get_text::strip_html_comments(&content);
    let message = parse_review_message(&content_without_comments)
        .context("Aborting due to empty PR title")?;
    Ok((message.title, message.body))
}

fn extract_commit_description(commit: Option<&Commit>) -> Option<Vec<&str>> {
    commit.and_then(|c| {
        let desc_lines: Vec<&str> = c
            .message
            .lines()
            .skip(1)
            .skip_while(|l| l.trim().is_empty())
            .map(|l| l.to_str().ok())
            .collect::<Option<Vec<&str>>>()?;
        if desc_lines.is_empty() {
            None
        } else {
            Some(desc_lines)
        }
    })
}

fn extract_commit_title(commit: Option<&Commit>) -> Option<&str> {
    commit.and_then(|c| c.message.lines().next().and_then(|l| l.to_str().ok()))
}

#[instrument(skip(ctx))]
pub fn get_review_map(
    ctx: &Context,
    cache_config: Option<but_forge::CacheConfig>,
) -> anyhow::Result<std::collections::HashMap<String, Vec<but_forge::ForgeReview>>> {
    let reviews = but_api::legacy::forge::list_reviews(ctx, cache_config).unwrap_or_default();
    Ok(review_map_from_reviews(but_forge::without_unrelated_forks(
        reviews,
        &*ctx.repo.get()?,
    )))
}

fn get_review_map_strict(
    ctx: &Context,
    cache_config: Option<but_forge::CacheConfig>,
) -> anyhow::Result<std::collections::HashMap<String, Vec<but_forge::ForgeReview>>> {
    let reviews = but_api::legacy::forge::list_reviews(ctx, cache_config)?;
    Ok(review_map_from_reviews(but_forge::without_unrelated_forks(
        reviews,
        &*ctx.repo.get()?,
    )))
}

fn review_map_from_reviews(
    reviews: Vec<but_forge::ForgeReview>,
) -> std::collections::HashMap<String, Vec<but_forge::ForgeReview>> {
    reviews
        .into_iter()
        .fold(std::collections::HashMap::new(), |mut acc, r| {
            let clean_branch_name = clean_review_source_branch(&r).to_string();
            acc.entry(clean_branch_name)
                .or_insert_with(Vec::new)
                .push(r);
            acc
        })
}

fn clean_review_source_branch(review: &but_forge::ForgeReview) -> &str {
    // GitHub can report forked PR heads as `owner:branch`.
    review
        .source_branch
        .split(':')
        .next_back()
        .unwrap_or(&review.source_branch)
}

fn review_source_branch_matches(review: &but_forge::ForgeReview, branch_name: &str) -> bool {
    clean_review_source_branch(review) == branch_name
}

pub(crate) fn from_branch_details(
    review_map: &std::collections::HashMap<String, Vec<but_forge::ForgeReview>>,
    branch_name: &BStr,
) -> Option<but_forge::ForgeReview> {
    review_map
        .get(&branch_name.to_string())
        .and_then(|reviews| but_forge::preferred_review(reviews))
        .cloned()
}

/// Given a string selector, resolve the selection of review IDs to manipulate.
///
/// This function accepts one or a combination of:
/// - Review IDs (like PR or MR number), as long as they are associated with branches in the workspace.
/// - CLI IDs, as long as they are for branches or stacks.
fn resolve_review_selection(
    ctx: &mut Context,
    selector: Option<String>,
    out: &mut OutputChannel,
) -> anyhow::Result<Vec<usize>> {
    let id_map = IdMap::legacy_new_from_context(ctx)?;
    let lanes = crate::legacy::workspace::applied_lanes(ctx)?;
    let target_review_ids = if let Some(selector) = selector {
        let review_ids = lanes
            .iter()
            .flat_map(review_ids_for_stack)
            .collect::<Vec<_>>();
        let mut unique_review_ids = parse_review_ids(&selector, &review_ids);
        unique_review_ids.extend(resolve_cli_ids_to_review_ids(
            ctx, &selector, &lanes, &id_map,
        ));
        unique_review_ids.sort();
        unique_review_ids.dedup();
        unique_review_ids
    } else {
        interactive_review_id_selection(&lanes, out)?
    };
    Ok(target_review_ids)
}

fn interactive_review_id_selection(
    lanes: &[HeadInfoStack],
    out: &mut OutputChannel,
) -> anyhow::Result<Vec<usize>> {
    let branch_reviews = lanes
        .iter()
        .flat_map(|stack| {
            stack.branches.iter().filter_map(|branch| {
                let review_id = branch.review_id?;
                Some((format!("{} ({})", branch.name, review_id), review_id))
            })
        })
        .collect::<Vec<_>>();
    let branch_reviews =
        nonempty::NonEmpty::from_vec(branch_reviews).context("No reviews available to select")?;
    let mut input = out
        .prepare_for_terminal_input()
        .context("Human input required - run this in a terminal")?;

    let selected_reviews = input
        .prompt_multi_select(
            "Please select the reviews you want to target.",
            &branch_reviews,
        )?
        .ok_or_else(|| anyhow::anyhow!("Unable to determine which reviews to target"))?
        .into_iter()
        .copied()
        .collect::<Vec<_>>();

    Ok(selected_reviews)
}

fn resolve_cli_ids_to_review_ids(
    ctx: &mut Context,
    selector: &str,
    lanes: &[HeadInfoStack],
    id_map: &IdMap,
) -> Vec<usize> {
    parse_sources(ctx, id_map, selector)
        .ok()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|cli_id| match cli_id {
            CliId::Branch(branch) => lanes
                .iter()
                .find_map(|lane| lane.branch(&branch.name)?.review_id)
                .map(|r| vec![r]),
            CliId::Stack { stack_id, .. } => lanes.iter().find_map(|stack| {
                if stack.id == Some(stack_id) {
                    Some(review_ids_for_stack(stack).collect())
                } else {
                    None
                }
            }),
            // Other selectors simply don't make sense here. I'm truly sorry.
            // No, but seriously: Only selecting branches or whole stacks make sense, for now.
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>()
}

fn review_ids_for_stack(stack: &HeadInfoStack) -> impl Iterator<Item = usize> + '_ {
    stack.branches.iter().filter_map(|branch| branch.review_id)
}

fn parse_review_ids(selector: &str, review_ids: &[usize]) -> Vec<usize> {
    let valid_review_id_selectors = extract_valid_ids(selector);

    review_ids
        .iter()
        .cloned()
        .filter(|review_id| valid_review_id_selectors.contains(review_id))
        .collect::<Vec<_>>()
}

fn extract_valid_ids(selector: &str) -> Vec<usize> {
    selector
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_reviews_are_selectable_by_branch_and_number() -> anyhow::Result<()> {
        let (mut ctx, _tmp) =
            crate::legacy::workspace::tests::context_with_worktree_on_reviewed_stack()?;
        let mut out = OutputChannel::new(crate::args::OutputFormat::Human { agent: true });
        let mut select =
            |selector: &str| resolve_review_selection(&mut ctx, Some(selector.into()), &mut out);

        assert_eq!(select("W")?, [3], "a worktree branch names its review");
        assert_eq!(
            select("3")?,
            [3],
            "a worktree review is selectable by number"
        );
        assert_eq!(select("B,W")?, [2, 3], "stack and worktree branches mix");
        Ok(())
    }

    #[test]
    fn pr_created_tag_follows_the_invoking_worktree_head() -> anyhow::Result<()> {
        let (_ctx, tmp) =
            crate::legacy::workspace::tests::context_with_worktree_on_reviewed_stack()?;
        let published = [forge_review("W")];

        assert_eq!(
            pr_created_tag_for(&tmp.path().join("worktrees").join("W"), &published).as_deref(),
            Some("<pr-created>https://example.com/review/1</pr-created>"),
            "the linked worktree has W checked out, so its new PR gets the tag"
        );
        assert_eq!(
            pr_created_tag_for(tmp.path(), &published),
            None,
            "the main worktree has another branch checked out"
        );
        Ok(())
    }

    #[test]
    fn skipped_review_recovery_retries_the_fresh_action_without_fetch_alias() {
        assert!(RETRY_REVIEW_ACTION.contains("retry the same command"));
        assert!(RETRY_REVIEW_ACTION.contains("fetches the latest review data"));
        assert!(!RETRY_REVIEW_ACTION.contains("but fetch"));
    }

    #[test]
    fn auto_merge_summary_reports_mixed_result_counts() {
        assert_eq!(
            auto_merge_summary_lines("enabled", 2, 1),
            vec![
                "Auto-merge enabled for 1 review".to_string(),
                format!("Skipped 1 review because of reasons.\n{RETRY_REVIEW_ACTION}"),
            ]
        );
    }

    #[test]
    fn auto_merge_summary_reports_all_skipped() {
        assert_eq!(
            auto_merge_summary_lines("disabled", 2, 2),
            [format!(
                "Skipped 2 reviews because of reasons.\n{RETRY_REVIEW_ACTION}"
            )]
        );
    }

    fn review_numbered(number: usize) -> but_forge::ForgeReview {
        but_forge::ForgeReview {
            html_url: format!("https://example.com/review/{number}"),
            number: number as i64,
            ..forge_review("B")
        }
    }

    fn json_out() -> OutputChannel {
        let mut out = OutputChannel::new(crate::args::OutputFormat::Json);
        out.start_json_buffering();
        out
    }

    #[test]
    fn open_reviews_opens_each_url_and_emits_one_json_array() -> anyhow::Result<()> {
        let mut out = json_out();
        let mut launched = Vec::new();
        open_reviews(
            &[2, 3],
            |id| Ok(review_numbered(id)),
            |url| {
                launched.push(url.to_owned());
                Ok(())
            },
            &mut out,
        )?;

        assert_eq!(
            launched,
            [
                "https://example.com/review/2",
                "https://example.com/review/3"
            ]
        );
        assert_eq!(
            out.take_json_buffer(),
            Some(serde_json::json!([
                {"url": "https://example.com/review/2", "number": 2},
                {"url": "https://example.com/review/3", "number": 3},
            ])),
            "a multi-review selection is a single JSON array"
        );
        Ok(())
    }

    #[test]
    fn open_reviews_propagates_lookup_failure_without_reporting() {
        let mut out = json_out();
        let mut launched = 0;
        let err = open_reviews(
            &[2],
            |_| anyhow::bail!("forge unavailable"),
            |_| {
                launched += 1;
                Ok(())
            },
            &mut out,
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "Failed to get review 2");
        assert_eq!(launched, 0, "nothing is opened when the lookup fails");
        assert_eq!(
            out.take_json_buffer(),
            Some(serde_json::Value::Null),
            "no success is reported"
        );
    }

    #[test]
    fn open_reviews_propagates_launch_failure_without_reporting() {
        let mut out = json_out();
        let err = open_reviews(
            &[2, 3],
            |id| Ok(review_numbered(id)),
            |_| anyhow::bail!("no browser"),
            &mut out,
        )
        .unwrap_err();

        assert_eq!(
            err.to_string(),
            "Failed to open URL: https://example.com/review/2"
        );
        assert_eq!(
            out.take_json_buffer(),
            Some(serde_json::Value::Null),
            "no success is reported"
        );
    }

    fn review_message() -> ForgeReviewMessage {
        ForgeReviewMessage {
            title: "Top branch title".to_string(),
            body: "Top branch body".to_string(),
        }
    }

    fn forge_review(source_branch: &str) -> but_forge::ForgeReview {
        but_forge::ForgeReview {
            html_url: "https://example.com/review/1".to_string(),
            number: 1,
            title: "Review".to_string(),
            body: None,
            author: None,
            labels: vec![],
            draft: false,
            source_branch: source_branch.to_string(),
            target_branch: "main".to_string(),
            sha: "abc123".to_string(),
            integration_commit_shas: vec![],
            created_at: None,
            modified_at: None,
            merged_at: None,
            closed_at: None,
            repository_ssh_url: None,
            repository_https_url: None,
            repo_owner: None,
            head_repo_is_fork: false,
            auto_merge_enabled: false,
            reviewers: vec![],
            unit_symbol: "#".to_string(),
            last_sync_at: chrono::Local::now().naive_local(),
        }
    }

    #[test]
    fn clean_review_source_branch_strips_fork_owner_prefix() {
        let review = forge_review("contributor:feature");

        assert_eq!(clean_review_source_branch(&review), "feature");
    }

    #[test]
    fn review_source_branch_matches_normalized_branch_name() {
        let review = forge_review("contributor:feature");

        assert!(review_source_branch_matches(&review, "feature"));
        assert!(!review_source_branch_matches(&review, "other"));
    }

    #[test]
    fn review_map_from_reviews_keys_by_normalized_source_branch() {
        let reviews = review_map_from_reviews(vec![forge_review("contributor:feature")]);

        assert!(reviews.contains_key("feature"));
        assert!(!reviews.contains_key("contributor:feature"));
    }

    #[test]
    fn branch_details_prefers_the_cache_association_winner() {
        let mut merged = forge_review("feature");
        merged.number = 9;
        merged.merged_at = Some("2026-01-01T00:00:00Z".to_string());
        let mut open = forge_review("feature");
        open.number = 2;
        let reviews = review_map_from_reviews(vec![merged, open]);

        assert_eq!(
            from_branch_details(&reviews, b"feature".as_bstr()).map(|review| review.number),
            Some(2)
        );
    }

    #[test]
    fn publication_summary_ends_with_the_created_review() {
        let mut created = forge_review("top-branch");
        created.number = 2;
        let existing = forge_review("dependency-branch");
        let outcome = PublishReviewsOutcome {
            published: vec![created],
            already_existing: vec![existing],
            review_sync: vec![],
        };

        let mut rendered = String::new();
        display_review_publication_summary(outcome, &mut rendered).unwrap();

        let existing_at = rendered
            .find("PR already exists for")
            .expect("summary mentions the dependency's existing review");
        let created_at = rendered
            .find("Created review")
            .expect("summary mentions the created review");
        assert!(
            existing_at < created_at,
            "the created review is the command's outcome, so it must come last \
             where truncated/tailed output still shows it"
        );
    }

    #[test]
    fn review_message_plan_uses_explicit_message_for_selected_branch() {
        let message = review_message();

        let plan = review_message_plan_for_branch("top", "top", false, Some(&message));

        assert!(!plan.default_message);
        assert_eq!(plan.message.unwrap().title, "Top branch title");
    }

    #[test]
    fn review_message_plan_defaults_dependencies_when_selected_branch_has_message() {
        let message = review_message();

        let plan = review_message_plan_for_branch("dependency", "top", false, Some(&message));

        assert!(plan.default_message);
        assert!(plan.message.is_none());
    }

    #[test]
    fn review_message_plan_keeps_interactive_dependency_behavior_without_message_or_default() {
        let plan = review_message_plan_for_branch("dependency", "top", false, None);

        assert!(!plan.default_message);
        assert!(plan.message.is_none());
    }

    #[test]
    fn review_message_plan_applies_default_flag_to_selected_branch() {
        let plan = review_message_plan_for_branch("top", "top", true, None);

        assert!(plan.default_message);
        assert!(plan.message.is_none());
    }

    #[test]
    fn parse_pr_message_title_only() {
        let msg = parse_review_message("My PR Title").unwrap();
        assert_eq!(msg.title, "My PR Title");
        assert_eq!(msg.body, "");
    }

    #[test]
    fn parse_pr_message_title_and_body() {
        let msg = parse_review_message("My PR Title\n\nThis is the body.").unwrap();
        assert_eq!(msg.title, "My PR Title");
        assert_eq!(msg.body, "This is the body.");
    }

    #[test]
    fn parse_pr_message_multiline_body() {
        let msg = parse_review_message("Title\n\nLine 1\nLine 2\nLine 3").unwrap();
        assert_eq!(msg.title, "Title");
        assert_eq!(msg.body, "Line 1\nLine 2\nLine 3");
    }

    #[test]
    fn parse_pr_message_skips_blank_lines_between_title_and_body() {
        let msg = parse_review_message("Title\n\n\n\nBody starts here").unwrap();
        assert_eq!(msg.title, "Title");
        assert_eq!(msg.body, "Body starts here");
    }

    #[test]
    fn joined_review_message_appends_the_file() {
        let join = |message: &[&str], file: Option<&str>| {
            join_review_message(
                message.iter().map(ToString::to_string).collect(),
                file.map(Into::into),
            )
        };
        assert_eq!(
            join(&[], None),
            None,
            "there is no message without -m or -F"
        );
        assert_eq!(
            join(&["Title", "One"], Some("Two")).as_deref(),
            Some("Title\n\nOne\n\nTwo"),
            "the file comes after every -m"
        );
        assert_eq!(
            join(&["Title"], Some("\nTitle\n\nBody")).as_deref(),
            Some("\nTitle\n\nBody"),
            "the file already has the title"
        );
        assert_eq!(
            join(&["Title"], Some("Title\n-----\nBody")).as_deref(),
            Some("Title\n\nTitle\n-----\nBody"),
            "a heading that repeats the title belongs to the description"
        );
    }

    #[test]
    fn parse_pr_message_trims_whitespace() {
        let msg = parse_review_message("  Title with spaces  \n\n  Body with spaces  ").unwrap();
        assert_eq!(msg.title, "Title with spaces");
        assert_eq!(msg.body, "Body with spaces");
    }

    #[test]
    fn parse_pr_message_empty_string_has_no_title() {
        assert!(parse_review_message("").is_none());
    }

    #[test]
    fn parse_pr_message_whitespace_only_has_no_title() {
        assert!(parse_review_message("   \n\n   ").is_none());
    }

    #[test]
    fn parse_pr_message_blank_first_line_has_no_title() {
        assert!(parse_review_message("\nActual title on second line").is_none());
    }

    #[test]
    fn extract_valid_ids_parses_comma_separated_numbers() {
        let ids = extract_valid_ids("1,2,3");
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn extract_valid_ids_trims_whitespace() {
        let ids = extract_valid_ids(" 1,  2 ,   3 ");
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn extract_valid_ids_ignores_invalid_entries() {
        let ids = extract_valid_ids("1,abc,3,-5,4.2,,0");
        assert_eq!(ids, vec![1, 3, 0]);
    }

    #[test]
    fn extract_valid_ids_empty_input_returns_empty_vec() {
        let ids = extract_valid_ids("");
        assert!(ids.is_empty());
    }

    #[test]
    fn parse_review_ids_returns_matching_ids_in_review_order() {
        let review_ids = vec![42, 7, 13, 99];

        let parsed = parse_review_ids("7,99", &review_ids);

        assert_eq!(parsed, vec![7, 99]);
    }

    #[test]
    fn parse_review_ids_ignores_non_matching_and_invalid_selector_values() {
        let review_ids = vec![1, 2, 3, 4];

        let parsed = parse_review_ids("2,abc,999,-1,4.2", &review_ids);

        assert_eq!(parsed, vec![2]);
    }

    #[test]
    fn parse_review_ids_handles_whitespace_and_duplicate_selector_ids() {
        let review_ids = vec![10, 20, 30];

        let parsed = parse_review_ids(" 20, 20 , 30 ", &review_ids);

        assert_eq!(parsed, vec![20, 30]);
    }

    #[test]
    fn parse_review_ids_empty_selector_returns_empty_vec() {
        let review_ids = vec![1, 2, 3];

        let parsed = parse_review_ids("", &review_ids);

        assert!(parsed.is_empty());
    }
}
