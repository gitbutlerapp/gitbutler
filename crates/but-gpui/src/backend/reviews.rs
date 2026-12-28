//! Pull requests: what the forge cache knows about each branch's, what a new one would
//! say, publishing it, and merging one, and the page of the repository they're on. Calls to
//! the forge go over the network, so these run off the UI thread like the rest.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use but_api::legacy::forge;
use but_ctx::Context;
use but_error::AnyhowContextExt as _;
use but_forge::ForgeName;

use super::intent::Run;
use super::ops::holds;
use super::upstream::{push, sync_failure};
use super::{
    CheckRun, CheckState, Checks, Conversation, DiffLine, Forge, ForgeUser, Intent, Note, OpKind,
    PushState, Reaction, Remark, Review, ReviewLabel, ReviewState, Thread, open, runtime,
    short_ref,
};

/// Which forge hosts the project: the one its target's remote, or a forge account with a
/// matching host, names, or else `overridden`, the one its settings pick.
fn forge_from(ctx: &Context, overridden: Option<ForgeName>) -> Option<ForgeName> {
    let meta = ctx.project_meta().ok()?;
    let repo = ctx.repo.get().ok()?;
    let url = forge::remote_url(&meta, &repo).ok()?;
    Some(but_forge::derive_forge_repo_info(&url, overridden)?.forge)
}

/// [`forge_from`] with the project's settings' pick.
pub(super) fn forge_name(ctx: &Context) -> Option<ForgeName> {
    forge_from(ctx, saved_forge(ctx))
}

/// The page of the repository the project's target is on, as `https://github.com/owner/repo`.
pub fn repository_url(path: &Path) -> Result<String> {
    let ctx = open(path)?;
    let info = forge::forge_info(&ctx)?;
    info.map(|info| info.base_url)
        .ok_or_else(|| anyhow::anyhow!("The target isn't on a forge"))
}

/// The forge the project's settings pick, for when nothing else names one.
fn saved_forge(ctx: &Context) -> Option<ForgeName> {
    (ctx.legacy_project.forge_override.as_deref()).and_then(ForgeName::from_override_str)
}

/// The forge the project's remote or accounts name, and the one its settings pick.
pub(super) fn detected_and_saved_forge(ctx: &Context) -> (Option<Forge>, Option<Forge>) {
    (
        forge_from(ctx, None).map(app_forge),
        saved_forge(ctx).map(app_forge),
    )
}

pub(super) fn app_forge(name: ForgeName) -> Forge {
    match name {
        ForgeName::GitHub => Forge::GitHub,
        ForgeName::GitLab => Forge::GitLab,
        ForgeName::Bitbucket => Forge::Bitbucket,
        ForgeName::Azure => Forge::Azure,
        ForgeName::GitButler => Forge::GitButler,
    }
}

/// The pull requests the forge cache knows about, by number. Reads only the cache;
/// [`refresh_reviews`] is what asks the forge.
pub(super) fn cached_reviews(ctx: &Context) -> HashMap<u64, but_forge::ForgeReview> {
    ctx.db
        .get_cache()
        .ok()
        .and_then(|db| but_forge::list_cached_forge_reviews(&db).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|review| (review.number as u64, review))
        .collect()
}

/// Pull request `number` of the branch `name`, with what `cached` says about it and the CI
/// the cache has for the branch.
pub(super) fn review(
    ctx: &Context,
    cached: &HashMap<u64, but_forge::ForgeReview>,
    number: u64,
    name: &str,
    push: PushState,
) -> Review {
    let cache_only = Some(but_forge::CacheConfig::CacheOnly);
    let checks = forge::list_ci_checks_for_ref(ctx, name, cache_only).unwrap_or_default();
    let mut review = match cached.get(&number) {
        Some(found) => from_cache(found),
        None => Review {
            number,
            ..Review::default()
        },
    };
    // A merged pull request drops out of the open ones the forge lists.
    if push == PushState::Integrated {
        review.state = ReviewState::Merged;
    }
    review.checks = (!checks.is_empty()).then(|| summarize_checks(&checks));
    review.check_runs = check_runs(&checks);
    review
}

/// A pull request as the forge cache has it, without its CI checks.
pub(super) fn from_cache(found: &but_forge::ForgeReview) -> Review {
    Review {
        number: found.number as u64,
        title: found.title.clone(),
        state: review_state(found),
        url: Some(found.html_url.clone()),
        auto_merge: found.auto_merge_enabled,
        checks: None,
        check_runs: Vec::new(),
        labels: (found.labels.iter())
            .map(|label| ReviewLabel {
                name: label.name.clone(),
                // GitHub sends "d73a4a", others may send "#d73a4a".
                color: (label.color.as_deref())
                    .and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()),
            })
            .collect(),
        reviewers: (found.reviewers.iter())
            .filter(|user| !user.is_bot)
            .map(forge_user)
            .collect(),
        author: found.author.as_ref().map(forge_user),
        source_branch: found.source_branch.clone(),
        target_branch: found.target_branch.clone(),
        body: found.body.clone().unwrap_or_default(),
        created_at: timestamp(found.created_at.as_deref()),
        updated_at: timestamp(found.modified_at.as_deref()),
        synced_at: (found
            .last_sync_at
            .and_local_timezone(chrono::Local)
            .single())
        .map(|at| at.timestamp()),
    }
}

fn forge_user(user: &but_forge::ForgeReviewUser) -> ForgeUser {
    ForgeUser {
        login: user.login.clone(),
        avatar_url: user.avatar_url.clone(),
    }
}

/// An RFC 3339 time from the forge, in seconds since the epoch.
fn timestamp(at: Option<&str>) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(at?)
        .ok()
        .map(|at| at.timestamp())
}

/// Each check, those that failed first, then those still running, then the rest, each
/// group in the order the forge lists them.
fn check_runs(checks: &[but_forge::CiCheck]) -> Vec<CheckRun> {
    use but_forge::{CiConclusion as C, CiStatus as S};
    let mut runs: Vec<_> = (checks.iter())
        .map(|check| CheckRun {
            name: check.name.clone(),
            url: match check.html_url.as_str() {
                "" => check.details_url.clone(),
                url => url.to_owned(),
            },
            state: check_state(check),
            note: match &check.status {
                S::Complete { conclusion, .. } => match conclusion {
                    C::Success | C::Failure => None,
                    C::Neutral => Some("neutral"),
                    C::Skipped => Some("skipped"),
                    C::TimedOut => Some("timed out"),
                    C::Cancelled => Some("cancelled"),
                    C::ActionRequired => Some("action required"),
                    C::Unknown => Some("finished"),
                },
                S::InProgress => None,
                S::Queued => Some("queued"),
                S::Unknown => Some("waiting"),
            },
            started_at: check.started_at.map(|at| at.timestamp()),
            completed_at: match &check.status {
                S::Complete { completed_at, .. } => completed_at.map(|at| at.timestamp()),
                S::InProgress | S::Queued | S::Unknown => None,
            },
        })
        .collect();
    // A stable sort, so each state keeps the forge's order.
    runs.sort_by_key(|run| run.state);
    runs
}

pub(super) fn review_state(review: &but_forge::ForgeReview) -> ReviewState {
    match (&review.merged_at, &review.closed_at, review.draft) {
        (Some(_), _, _) => ReviewState::Merged,
        (None, Some(_), _) => ReviewState::Closed,
        (None, None, true) => ReviewState::Draft,
        (None, None, false) => ReviewState::Open,
    }
}

fn summarize_checks(checks: &[but_forge::CiCheck]) -> Checks {
    checks.iter().fold(Checks::default(), |mut sum, check| {
        match check_state(check) {
            CheckState::Passed | CheckState::Skipped => sum.passed += 1,
            CheckState::Failed | CheckState::Cancelled => sum.failed += 1,
            CheckState::Running | CheckState::Queued => sum.running += 1,
        }
        sum
    })
}

fn check_state(check: &but_forge::CiCheck) -> CheckState {
    use but_forge::{CiConclusion as C, CiStatus as S};
    match &check.status {
        // A GitLab job that waits for someone to start it hasn't run, so it has no end. One
        // GitHub reports has ended, and blocks the pull request as a failure does.
        S::Complete {
            conclusion: C::ActionRequired,
            completed_at: None,
        } => CheckState::Queued,
        S::Complete { conclusion, .. } => match conclusion {
            C::Success => CheckState::Passed,
            C::Neutral | C::Skipped => CheckState::Skipped,
            C::Cancelled => CheckState::Cancelled,
            C::Failure | C::TimedOut | C::ActionRequired | C::Unknown => CheckState::Failed,
        },
        S::InProgress => CheckState::Running,
        S::Queued | S::Unknown => CheckState::Queued,
    }
}

pub struct RefreshedReviews {
    /// A fingerprint of the pull requests shown, as the cache now knows them, as
    /// [`Workspace::reviews`](super::Workspace::reviews).
    pub reviews: u64,
    /// When the last pull request the cache has merged, in seconds since the epoch.
    pub last_merged: Option<i64>,
}

/// Ask the forge about the project's pull requests, refreshing the cache that
/// [`load_workspace`](super::load_workspace) reads, and say what it now knows of those
/// `shown` and when the last of them all merged. Fails when the project has no forge or no
/// account for it.
pub fn refresh_reviews(path: &Path, shown: &super::ShownReviews) -> Result<RefreshedReviews> {
    let started = std::time::Instant::now();
    tracing::debug!(path = %path.display(), "refreshing reviews");
    let ctx = open(path)?;
    forge::list_reviews(&ctx, Some(but_forge::CacheConfig::NoCache))?;
    tracing::debug!(elapsed = ?started.elapsed(), path = %path.display(), "refreshed reviews");
    let cached = cached_reviews(&ctx);
    Ok(RefreshedReviews {
        reviews: super::reviews_fingerprint(&ctx, &cached, Some(shown)),
        last_merged: (cached.values())
            .filter_map(|review| timestamp(review.merged_at.as_deref()))
            .max(),
    })
}

/// Whether [`new_review`] failed as the branch isn't in the workspace any more, as when an
/// agent unapplied it, the only precondition it checks.
pub fn branch_left(err: &anyhow::Error) -> bool {
    (err.custom_context()).is_some_and(|said| said.code == but_error::Code::PreconditionFailed)
}

/// Whether a failure to ask the forge may pass by itself, so that asking again is worth it: the
/// forge couldn't be reached, or GitHub failed on its side, as with a 502. Others stay until the
/// user acts, as a missing account or a keychain prompt they turned down, or asking again
/// deepens them, as a rate limit does.
pub fn may_pass(err: &anyhow::Error) -> bool {
    let unreachable =
        (err.custom_context()).is_some_and(|context| context.code == but_error::Code::NetworkError);
    let failed_on_its_side = (err.downcast_ref::<but_github::HttpStatusError>())
        .is_some_and(|err| err.status.is_server_error());
    unreachable || failed_on_its_side
}

/// Ask the forge about the CI of each branch with a pull request, a request per branch, and
/// say what the cache now knows, as [`Workspace::checks`](super::Workspace::checks).
pub fn refresh_checks(path: &Path) -> Result<u64> {
    let started = std::time::Instant::now();
    let ctx = open(path)?;
    forge::warm_ci_checks_cache(&ctx)?;
    tracing::debug!(elapsed = ?started.elapsed(), path = %path.display(), "refreshed checks");
    Ok(checks_fingerprint(&ctx))
}

/// A hash of the CI checks the forge cache knows, reading only the cache.
pub(super) fn checks_fingerprint(ctx: &Context) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut refs = (ctx.db.get_cache().ok())
        .and_then(|db| db.ci_checks().list_all_references().ok())
        .unwrap_or_default();
    refs.sort();
    let checks: Vec<_> = (refs.iter())
        .map(|name| {
            let cache_only = Some(but_forge::CacheConfig::CacheOnly);
            let mut checks =
                forge::list_ci_checks_for_ref(ctx, name, cache_only).unwrap_or_default();
            checks.sort_by_key(|check| check.id);
            (name, checks)
        })
        .collect();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // Serializing a check leaves out when it was last synced.
    serde_json::to_string(&checks)
        .unwrap_or_default()
        .hash(&mut hasher);
    hasher.finish()
}

/// What a new pull request for `branch` starts with: the branch it would merge into, and a
/// description from the repository's template if it has one.
pub struct NewReview {
    pub target: String,
    pub template: Option<String>,
}

pub fn new_review(path: &Path, branch: &super::FullName) -> Result<NewReview> {
    let ctx = open(path)?;
    let target = forge::new_review_target(&ctx, branch.to_string())?;
    let template = match forge::review_template(&ctx).ok().flatten() {
        Some(template) => Some(template.content),
        None => forge::list_available_review_templates(&ctx)
            .ok()
            .and_then(|paths| paths.into_iter().next())
            .and_then(|path| forge::pr_template(&ctx, path.into(), forge_name(&ctx)?).ok()),
    };
    // A configured template that's gone comes back empty.
    let template = template.filter(|t| !t.trim().is_empty());
    Ok(NewReview { target, template })
}

/// A pull request just opened, why updating the other pull requests of its stack failed, if it
/// did, and why turning its auto-merge on failed, if it was asked for and did.
pub struct Published {
    pub number: u64,
    pub sync_failed: Option<String>,
    pub auto_merge_failed: Option<anyhow::Error>,
}

/// Push `ref_name` and the branches below it, those that have anything to push, then open a
/// pull request for it, with `auto_merge` turning its auto-merge on, merging by `merge_method`
/// as [`SetAutoMerge`] does. `run_hooks` runs the pre-push hook first. Done says why it failed,
/// a refused push included, so the card can offer to try again.
pub struct Publish {
    pub ref_name: super::FullName,
    pub title: String,
    pub body: String,
    pub draft: bool,
    pub auto_merge: bool,
    pub merge_method: Option<MergeMethod>,
    pub run_hooks: bool,
}

impl Intent for Publish {
    type Done = Result<Published>;

    fn apply(self, run: &mut Run) -> Result<Result<Published>> {
        Ok(self.publish(run.path()))
    }

    fn kind(&self) -> OpKind {
        OpKind::Push(self.ref_name.clone())
    }
}

impl Publish {
    fn publish(self, path: &Path) -> Result<Published> {
        let Self {
            ref_name,
            title,
            body,
            draft,
            auto_merge,
            merge_method,
            run_hooks,
        } = self;
        // The pull request's head is the branch as the remote names it: what a push reports,
        // or for a branch pushed before, the remote branch it tracks.
        let (pushed, push_sync_failed) = push(path, &ref_name, true, Some(&[]), run_hooks)?;
        let short = short_ref(&ref_name).into_owned();
        let ctx = open(path)?;
        let pushed = match pushed {
            Some(name) => Some(name),
            None => tracked_name(&ctx, &ref_name)?,
        };
        let outcome = runtime().handle().block_on(forge::publish_review(
            ctx.to_sync(),
            forge::PublishReviewInput {
                title,
                body,
                source_branch: pushed.unwrap_or_else(|| short.clone()),
                local_branch: short,
                draft,
            },
        ))?;
        let number = outcome.review.number as u64;
        // It's open by now, so a failure here only says so, as trying again would open another.
        let auto_merge_failed = match auto_merge {
            true => set_auto_merge(&ctx, number, true, merge_method).err(),
            false => None,
        };
        Ok(Published {
            number,
            sync_failed: sync_failure(outcome.review_sync).or(push_sync_failed),
            auto_merge_failed,
        })
    }
}

/// The name of the remote branch `branch` (a full ref) tracks, without its remote.
fn tracked_name(ctx: &Context, branch: &super::FullName) -> Result<Option<String>> {
    let info = but_api::legacy::workspace::head_info(ctx)?;
    let tracked = (info.lanes())
        .flat_map(|lane| lane.segments)
        .find(|segment| holds(segment, branch))
        .and_then(|segment| segment.remote_tracking_ref_name.as_ref())
        .and_then(|name| {
            // The longest remote name that fits, as remote names can hold slashes too.
            let remotes = ctx.repo.get().ok()?.remote_names();
            let (_remote, branch) =
                but_core::extract_remote_name_and_short_name(name.as_ref(), &remotes)?;
            Some(branch.to_string())
        });
    Ok(tracked)
}

pub use but_forge::ReviewMergeMethod as MergeMethod;

/// Merge pull request `number`, then fetch so the target has the merge and the workspace can
/// update from it. Asking for the request again records it merged in the cache, so the
/// reload after shows it merged without waiting for the next listing.
pub struct Merge {
    pub number: u64,
    pub method: MergeMethod,
}

/// How a [`Merge`] went.
pub enum MergeOutcome {
    Merged,
    /// In GitHub's merge queue, where it can put a stacked one instead.
    Queued,
    /// The forge won't merge it yet, as while its required checks are still running.
    /// Auto-merge can wait for it.
    NotYet,
}

impl Intent for Merge {
    type Done = MergeOutcome;

    fn apply(self, run: &mut Run) -> Result<MergeOutcome> {
        let Self { number, method } = self;
        let ctx = run.ctx();
        let merging = (runtime().handle()).block_on(forge::merge_review(
            ctx.to_sync(),
            number as usize,
            Some(method),
        ));
        match merging {
            Err(err)
                if (err.custom_context())
                    .is_some_and(|said| said.code == but_error::Code::PreconditionFailed) =>
            {
                tracing::info!(?err, "the forge won't merge it yet");
                return Ok(MergeOutcome::NotYet);
            }
            merging => merging?,
        }
        Ok(match read_back_merged(run, &[number]) {
            true => MergeOutcome::Merged,
            false => MergeOutcome::Queued,
        })
    }

    fn kind(&self) -> OpKind {
        OpKind::Forge
    }
}

/// Merge a whole stack's pull requests at once, `numbers` from the bottom up, then read back
/// as [`Merge`] does. It merges exactly these or refuses. Whether they merged by now, or else
/// wait in GitHub's merge queue.
pub struct MergeStack {
    pub numbers: Vec<u64>,
    pub method: MergeMethod,
}

impl Intent for MergeStack {
    type Done = bool;

    fn apply(self, run: &mut Run) -> Result<bool> {
        let Self { numbers, method } = self;
        (runtime().handle()).block_on(forge::merge_review_stack(
            run.ctx().to_sync(),
            numbers.iter().map(|number| *number as i64).collect(),
            Some(method),
        ))?;
        Ok(read_back_merged(run, &numbers))
    }

    fn kind(&self) -> OpKind {
        OpKind::Forge
    }
}

/// Ask for pull requests `numbers` again, once the forge took their merge, and fetch. Whether
/// all of them merged, rather than joining the merge queue.
fn read_back_merged(run: &mut Run, numbers: &[u64]) -> bool {
    let mut merged = true;
    for number in numbers {
        match forge::get_review(run.ctx(), *number as usize) {
            Ok(review) => merged &= review.merged_at.is_some(),
            Err(err) => {
                tracing::warn!(?err, "merged, but couldn't read the pull request back");
            }
        }
    }
    if let Err(err) = super::fetch(run.path(), "auto") {
        tracing::warn!(?err, "merged, but couldn't fetch");
    }
    merged
}

pub use but_forge::ReviewMergeStatus as MergeStatus;

/// Ask the forge whether pull request `number` can merge now. GitHub works it out when asked,
/// so it can answer that it doesn't know yet.
pub fn merge_status(path: &Path, number: u64) -> Result<MergeStatus> {
    let ctx = open(path)?.into_sync();
    (runtime().handle()).block_on(forge::get_review_merge_status(ctx, number as usize))
}

/// Turn auto-merge of pull request `number` on or off, merging by `method` once it can, or with
/// `None` the way the forge offers first.
pub struct SetAutoMerge {
    pub number: u64,
    pub on: bool,
    pub method: Option<MergeMethod>,
}

impl Intent for SetAutoMerge {
    type Done = ();

    fn apply(self, run: &mut Run) -> Result<()> {
        set_auto_merge(run.ctx(), self.number, self.on, self.method)
    }

    fn kind(&self) -> OpKind {
        OpKind::Forge
    }
}

/// Turn auto-merge of pull request `number` on or off, merging by `method`, or with `None` the
/// way the forge offers first. Asking for the request again records that in the cache, so the
/// reload after shows it.
fn set_auto_merge(ctx: &Context, number: u64, on: bool, method: Option<MergeMethod>) -> Result<()> {
    (runtime().handle()).block_on(forge::set_review_auto_merge(
        ctx.to_sync(),
        number as usize,
        on,
        method,
    ))?;
    if let Err(err) = forge::get_review(ctx, number as usize) {
        tracing::warn!(
            ?err,
            "set auto-merge, but couldn't read the pull request back"
        );
    }
    Ok(())
}

/// Make pull request `number` a draft, or ready for review. Asking for the request again
/// records that in the cache, so the reload after shows it.
pub struct SetDraft {
    pub number: u64,
    pub draft: bool,
}

impl Intent for SetDraft {
    type Done = ();

    fn apply(self, run: &mut Run) -> Result<()> {
        let SetDraft { number, draft } = self;
        let ctx = run.ctx();
        (runtime().handle()).block_on(forge::set_review_draftiness(
            ctx.to_sync(),
            number as usize,
            draft,
        ))?;
        if let Err(err) = forge::get_review(ctx, number as usize) {
            tracing::warn!(
                ?err,
                "set whether it's a draft, but couldn't read the pull request back"
            );
        }
        Ok(())
    }

    fn kind(&self) -> OpKind {
        OpKind::Forge
    }
}

/// Give pull request `number` a new title or description, leaving each that's `None` as the
/// forge has it, so an edit made there meanwhile stays. Asking for the request again records
/// it in the cache, so the reload after shows it.
pub struct EditReview {
    pub number: u64,
    pub title: Option<String>,
    pub body: Option<String>,
}

impl Intent for EditReview {
    type Done = ();

    fn apply(self, run: &mut Run) -> Result<()> {
        let Self {
            number,
            title,
            body,
        } = self;
        let ctx = run.ctx();
        (runtime().handle()).block_on(forge::update_review(
            ctx.to_sync(),
            number as usize,
            title,
            body,
            None,
            None,
        ))?;
        if let Err(err) = forge::get_review(ctx, number as usize) {
            tracing::warn!(?err, "edited, but couldn't read the pull request back");
        }
        Ok(())
    }

    fn kind(&self) -> OpKind {
        OpKind::Forge
    }
}

pub use but_forge::ForgeReviewSubmissionState as Verdict;

/// How many of the diff's lines a thread quotes at least, as GitHub does.
const EXCERPT_LINES: usize = 4;

/// What's been said on pull request `number`. Only GitHub's is read; other forges' reads as
/// nothing.
pub fn conversation(path: &Path, number: u64) -> Result<Conversation> {
    let started = std::time::Instant::now();
    let ctx = open(path)?.into_sync();
    let (reactions, comments, reviews, threads) = runtime().handle().block_on(async {
        futures::try_join!(
            forge::list_review_reactions(ctx.clone(), number as usize),
            forge::list_review_comments(ctx.clone(), number as usize),
            forge::list_review_submissions(ctx.clone(), number as usize),
            forge::list_review_threads(ctx, number as usize),
        )
    })?;
    tracing::debug!(elapsed = ?started.elapsed(), number, "read the conversation");
    Ok(Conversation {
        reactions: grouped(reactions),
        remarks: remarks(comments, reviews, threads),
    })
}

/// `reactions` by kind, in the order each kind was first left.
fn grouped(reactions: Vec<but_forge::ForgeReviewReaction>) -> Vec<Reaction> {
    let mut grouped: Vec<Reaction> = Vec::new();
    for reaction in reactions {
        let emoji = emoji(&reaction.kind).map_or(reaction.kind, str::to_owned);
        let person = reaction.user.as_ref().map(person);
        match grouped.iter_mut().find(|group| group.emoji == emoji) {
            Some(group) => {
                group.count += 1;
                group.people.extend(person);
            }
            None => grouped.push(Reaction {
                emoji,
                count: 1,
                people: person.into_iter().collect(),
            }),
        }
    }
    grouped
}

/// The emoji GitHub draws for a reaction it names `kind`.
fn emoji(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "+1" => "👍",
        "-1" => "👎",
        "laugh" => "😄",
        "confused" => "😕",
        "heart" => "❤️",
        "hooray" => "🎉",
        "rocket" => "🚀",
        "eyes" => "👀",
        _ => return None,
    })
}

/// `comments`, `reviews` and `threads` as the conversation shows them, newest first,
/// those without a time last: each review followed by the threads it started, each a remark of
/// its own so a long review draws only what's on screen, and nothing that says nothing, as a
/// comment of only HTML comments, or the empty review GitHub makes of an answer in a thread,
/// which shows in the thread.
fn remarks(
    comments: Vec<but_forge::ForgeReviewComment>,
    reviews: Vec<but_forge::ForgeReviewSubmission>,
    threads: Vec<but_forge::ForgeReviewThread>,
) -> Vec<Remark> {
    let listed: HashSet<i64> = reviews.iter().map(|review| review.id).collect();
    let mut started: HashMap<i64, Vec<Thread>> = HashMap::new();
    // Each remark with those that follow it, by when it was written.
    let mut dated: Vec<(Option<i64>, Vec<Remark>)> = Vec::new();
    for thread in threads {
        let first = thread.comments.first();
        let at = first.and_then(|comment| timestamp(comment.created_at.as_deref()));
        let review = (first.and_then(|comment| comment.review_id)).filter(|id| listed.contains(id));
        match review {
            Some(id) => started.entry(id).or_default().push(thread_of(thread)),
            None => dated.push((
                at,
                vec![Remark::Thread {
                    thread: thread_of(thread),
                    in_review: false,
                }],
            )),
        }
    }
    for comment in comments {
        let note = note(
            comment.author.as_ref(),
            &comment.body,
            comment.created_at.as_deref(),
            comment.modified_at.as_deref(),
            comment.html_url,
        );
        if !note.body.is_empty() {
            dated.push((note.at, vec![Remark::Comment(note)]));
        }
    }
    for review in reviews {
        let threads = started.remove(&review.id).unwrap_or_default();
        let body = review.body.as_deref().unwrap_or_default();
        let note = note(
            review.author.as_ref(),
            body,
            review.submitted_at.as_deref(),
            None,
            review.html_url,
        );
        if review.state == Verdict::Commented && note.body.is_empty() && threads.is_empty() {
            continue;
        }
        let (at, verdict) = (note.at, review.state);
        let followed = (threads.into_iter()).map(|thread| Remark::Thread {
            thread,
            in_review: true,
        });
        dated.push((
            at,
            std::iter::once(Remark::Review { verdict, note })
                .chain(followed)
                .collect(),
        ));
    }
    dated.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    dated.into_iter().flat_map(|(_, remarks)| remarks).collect()
}

fn note(
    author: Option<&but_forge::ForgeReviewUser>,
    body: &str,
    at: Option<&str>,
    edited_at: Option<&str>,
    url: String,
) -> Note {
    let at = timestamp(at);
    // GitHub's REST names a bot "name[bot]", its GraphQL "name"; the tag says it either way.
    let bot = author.is_some_and(|user| user.is_bot || user.login.ends_with("[bot]"));
    Note {
        author: author.map(person),
        bot,
        body: crate::ui::markdown::parse(body),
        at,
        edited: (timestamp(edited_at).zip(at)).is_some_and(|(edited, at)| edited > at),
        url,
    }
}

/// `user` by their login without the "[bot]" GitHub's REST gives a bot.
fn person(user: &but_forge::ForgeReviewUser) -> ForgeUser {
    ForgeUser {
        login: (user.login.strip_suffix("[bot]"))
            .unwrap_or(&user.login)
            .to_owned(),
        avatar_url: user.avatar_url.clone(),
    }
}

fn thread_of(thread: but_forge::ForgeReviewThread) -> Thread {
    // Where it was left, as the excerpt numbers it: the forge's current lines move with later
    // pushes, and an outdated thread has none.
    let span = (thread.line.zip(thread.start_line)).map_or(0, |(end, start)| (end - start).max(0));
    let lines = (thread.original_line.or(thread.line)).map(|end| ((end - span).max(1), end));
    let quoted = lines.map_or(1, |(start, end)| (end - start + 1) as usize);
    let excerpt = (thread.comments.first())
        .and_then(|comment| comment.diff_hunk.as_deref())
        .map(|hunk| excerpt(&thread.path, hunk, quoted))
        .unwrap_or_default();
    Thread {
        id: thread.id,
        lines,
        resolved: thread.is_resolved,
        outdated: thread.is_outdated,
        excerpt,
        comments: (thread.comments.into_iter())
            .map(|comment| {
                note(
                    comment.author.as_ref(),
                    &comment.body,
                    comment.created_at.as_deref(),
                    comment.modified_at.as_deref(),
                    comment.html_url,
                )
            })
            .collect(),
        path: thread.path,
    }
}

/// The last `count` lines of `hunk`, a hunk of `path` as GitHub quotes one up to where a
/// thread was left, and at least [`EXCERPT_LINES`] of them, numbered and highlighted.
fn excerpt(path: &str, hunk: &str, count: usize) -> Vec<DiffLine> {
    let Some((old_start, new_start)) = hunk.lines().next().and_then(hunk_starts) else {
        return Vec::new();
    };
    let mut lines = super::diff::parse_hunk(&but_core::unified_diff::DiffHunk {
        old_start,
        old_lines: 0,
        new_start,
        new_lines: 0,
        diff: hunk.into(),
    })
    .lines;
    super::diff::highlight_lines(path, lines.iter_mut());
    lines.split_off(lines.len().saturating_sub(count.max(EXCERPT_LINES)))
}

/// Where a hunk header, as "@@ -12,5 +12,6 @@", starts on the old side and the new.
fn hunk_starts(header: &str) -> Option<(u32, u32)> {
    let (old, new) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let start = |range: &str| range.split([',', ' ']).next()?.parse().ok();
    Some((start(old)?, start(new)?))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use but_forge::{
        ForgeReviewComment, ForgeReviewReaction, ForgeReviewSubmission, ForgeReviewThread,
        ForgeReviewThreadComment, ForgeReviewThreadSide, ForgeReviewUser,
    };

    use super::{
        Remark, Verdict, cached_reviews, excerpt, grouped, may_pass, remarks, repository_url,
        summarize_checks,
    };
    use crate::backend::ops::tests::{git, repo_with, target_origin_main};
    use crate::backend::{LineKind, Note, Workspace, load_workspace, open, reviews_fingerprint};

    #[test]
    fn the_minute_poll_asks_again_only_after_a_failure_that_may_pass() {
        use but_error::{Code, Context};
        let coded =
            |code, message| anyhow::anyhow!("what").context(Context::new_static(code, message));
        let server_error = but_github::HttpStatusError {
            status: reqwest::StatusCode::BAD_GATEWAY,
        };
        for (err, passes, what) in [
            (
                coded(Code::NetworkError, "Unable to connect to GitHub."),
                true,
                "the forge couldn't be reached, as just after the Mac wakes",
            ),
            (server_error.into(), true, "GitHub failed on its side"),
            (
                coded(Code::ForgeNotAuthenticated, "Not authenticated."),
                false,
                "there's no account to ask with",
            ),
            (
                coded(Code::Unknown, "System keychain access failed"),
                false,
                "the user turned down the keychain's prompt, which asking again would repeat",
            ),
            (
                coded(Code::GitHubRateLimited, "Rate limit exceeded."),
                false,
                "asking before the limit resets deepens it",
            ),
            (
                anyhow::anyhow!("failed to determine remote for branch refs/heads/main"),
                false,
                "a project with no remote fails the same way every time",
            ),
        ] {
            let err = err.context("Failed to list open pull requests");
            assert_eq!(may_pass(&err), passes, "{what}");
        }
    }

    #[test]
    fn a_job_nobody_started_is_not_a_failure() {
        let gitlab: but_gitlab::GitLabPipelineJob = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "deploy", "status": "manual", "pipeline": { "id": 1 },
        }))
        .unwrap();
        let checks = summarize_checks(&[gitlab.into()]);
        assert_eq!(
            (checks.failed, checks.running),
            (0, 1),
            "GitLab's waits for someone to start it"
        );

        let github: but_github::CheckRun = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "DCO", "status": "completed", "conclusion": "action_required",
            "completed_at": "2026-12-01T12:00:00Z",
        }))
        .unwrap();
        let checks = summarize_checks(&[github.into()]);
        assert_eq!(
            (checks.failed, checks.running),
            (1, 0),
            "GitHub's ran and blocks the pull request"
        );
    }

    #[test]
    fn the_repository_opens_on_its_forges_web_page() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            target_origin_main(path);
            assert_eq!(
                repository_url(path).unwrap_err().to_string(),
                "The target isn't on a forge",
                "example.com is no forge, so there's no page to open"
            );
            git(
                path,
                &["remote", "set-url", "origin", "git@github.com:o/r.git"],
            );
            assert_eq!(
                repository_url(path).unwrap(),
                "https://github.com/o/r",
                "an SSH remote opens its page over HTTPS"
            );
        });
    }

    #[test]
    fn a_workspace_read_tells_a_check_moving_on_from_a_sync_that_changed_nothing() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            target_origin_main(path);
            let origin = "https://github.com/o/r.git";
            git(path, &["remote", "set-url", "origin", origin]);
            let read = || load_workspace(path, Default::default()).unwrap().checks;
            // A context of its own, as another process has.
            let write = |status: &str, synced: &str| {
                let check = serde_json::from_value(serde_json::json!({
                    "id": 1, "name": "test", "reference": "feature", "status_type": status,
                    "status_conclusion": null, "status_completed_at": null, "started_at": null,
                    "output_summary": "", "output_text": "", "output_title": "", "head_sha": "",
                    "url": "", "html_url": "", "details_url": "", "pull_requests": "[]",
                    "last_sync_at": synced, "struct_version": but_forge::CiCheck::struct_version(),
                }))
                .unwrap();
                let ctx = open(path).unwrap();
                let mut db = ctx.db.get_cache_mut().unwrap();
                let table = db.ci_checks_mut().unwrap();
                table.set_for_reference("feature", vec![check]).unwrap();
            };
            write("Queued", "2026-11-03T10:00:00");
            let synced = read();

            write("Queued", "2026-11-03T10:01:00");
            assert_eq!(
                read(),
                synced,
                "every refresh stamps each row, which mustn't reload the project every minute"
            );

            write("InProgress", "2026-11-03T10:02:00");
            assert_ne!(read(), synced, "a check moving on shows, whoever wrote it");
        })
    }

    /// A repository with `alice/feature` checked out, a commit ahead of its target `origin/main`,
    /// so the workspace shows it, and pushed to GitHub's `team/r` through a remote whose name
    /// holds a slash, as one's can.
    fn repo_on_feature() -> tempfile::TempDir {
        let dir = repo_with("one\n");
        let path = dir.path();
        target_origin_main(path);
        git(path, &["checkout", "-q", "-b", "alice/feature"]);
        git(path, &["commit", "-q", "--allow-empty", "-m", "feature"]);
        let team = "https://github.com/team/r.git";
        git(path, &["remote", "add", "team/origin", team]);
        let pushed = "refs/remotes/team/origin/alice/feature";
        git(path, &["update-ref", pushed, "HEAD"]);
        git(
            path,
            &["branch", "--set-upstream-to=team/origin/alice/feature"],
        );
        dir
    }

    /// Write `review` to `path`'s forge cache from a context of its own, as another process does.
    fn cache(path: &Path, review: &but_forge::ForgeReview) {
        let ctx = open(path).unwrap();
        but_forge::cache_review(&mut ctx.db.get_cache_mut().unwrap(), review).unwrap();
    }

    /// Open pull request `number` from `branch` into `main`.
    fn forge_review(number: i64, branch: &str) -> but_forge::ForgeReview {
        but_forge::ForgeReview {
            html_url: String::new(),
            number,
            title: "Title".into(),
            body: Some("Body".into()),
            author: None,
            labels: Vec::new(),
            draft: false,
            source_branch: branch.into(),
            target_branch: "main".into(),
            sha: String::new(),
            integration_commit_shas: Vec::new(),
            created_at: None,
            modified_at: Some("2026-11-03T10:00:00Z".into()),
            merged_at: None,
            closed_at: None,
            repository_ssh_url: None,
            repository_https_url: None,
            repo_owner: None,
            head_repo_is_fork: false,
            reviewers: Vec::new(),
            auto_merge_enabled: false,
            unit_symbol: "#".into(),
            last_sync_at: Default::default(),
        }
    }

    #[test]
    fn a_workspace_read_follows_only_the_pull_requests_it_shows() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_on_feature();
            let path = dir.path();
            let read = || load_workspace(path, Default::default()).unwrap();
            // What the minute's poll compares a load with: what the cache knows now of the pull
            // requests the load showed.
            let polled = |loaded: &Workspace| {
                let ctx = open(path).unwrap();
                let shown = loaded.shown_reviews();
                reviews_fingerprint(&ctx, &cached_reviews(&ctx), Some(&shown))
            };
            // Someone else's fork's `alice/feature`, which the branch shown doesn't track.
            let mut elsewhere = forge_review(2, "alice/feature");
            elsewhere.head_repo_is_fork = true;
            elsewhere.repository_https_url = Some("https://github.com/someone/r.git".into());
            cache(path, &elsewhere);
            let loaded = read();

            elsewhere.modified_at = Some("2026-11-03T10:01:00Z".into());
            cache(path, &elsewhere);
            assert_eq!(
                polled(&loaded),
                loaded.reviews,
                "a busy repository's other pull requests change every minute, which mustn't reload it"
            );
            assert_ne!(
                read().refs,
                loaded.refs,
                "the Branches page lists every branch's pull request, so the next load tells it"
            );

            cache(path, &forge_review(1, "alice/feature"));
            assert_ne!(
                polled(&loaded),
                loaded.reviews,
                "a pull request just opened for a branch shown reloads it"
            );
            let shown = (read().lanes.iter().flat_map(|lane| &lane.branches))
                .find_map(|branch| branch.review.as_ref().map(|review| review.number));
            assert_eq!(shown, Some(1), "and the reload shows it");
        })
    }

    #[test]
    fn a_workspace_read_tells_an_edit_from_a_sync_that_changed_nothing() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_on_feature();
            let path = dir.path();
            let read = || load_workspace(path, Default::default()).unwrap().reviews;
            let write = |review: &but_forge::ForgeReview| cache(path, review);
            let mut review = forge_review(1, "alice/feature");
            write(&review);
            let synced = read();

            review.last_sync_at = chrono::Local::now().naive_local();
            write(&review);
            assert_eq!(
                read(),
                synced,
                "every refresh stamps each row, which mustn't reload the project every minute"
            );

            review.body = Some("Edited".into());
            review.modified_at = Some("2026-11-03T10:01:00Z".into());
            write(&review);
            assert_ne!(
                read(),
                synced,
                "an edit shows, whoever wrote it to the cache"
            );
        })
    }

    fn user(login: &str, is_bot: bool) -> Option<ForgeReviewUser> {
        Some(ForgeReviewUser {
            id: 1,
            login: login.into(),
            name: None,
            email: None,
            avatar_url: None,
            is_bot,
        })
    }

    fn at(minute: u32) -> Option<String> {
        Some(format!("2026-10-27T10:{minute:02}:00Z"))
    }

    fn comment(id: i64, login: &str, body: &str, minute: Option<u32>) -> ForgeReviewComment {
        ForgeReviewComment {
            id,
            body: body.into(),
            author: user(login, false),
            created_at: minute.and_then(at),
            modified_at: minute.and_then(at),
            html_url: format!("https://github.com/o/r/pull/1#issuecomment-{id}"),
            reactions: Vec::new(),
        }
    }

    fn review(
        id: i64,
        login: &str,
        state: Verdict,
        body: &str,
        minute: u32,
    ) -> ForgeReviewSubmission {
        ForgeReviewSubmission {
            id,
            author: user(login, login.ends_with("[bot]")),
            state,
            body: (!body.is_empty()).then(|| body.into()),
            submitted_at: at(minute),
            html_url: format!("https://github.com/o/r/pull/1#pullrequestreview-{id}"),
            reactions: Vec::new(),
        }
    }

    /// A thread on `path`, its comments each by a login, in the review given, at a minute.
    fn thread(path: &str, comments: &[(&str, i64, u32)]) -> ForgeReviewThread {
        ForgeReviewThread {
            id: format!("thread-{path}"),
            path: path.into(),
            line: Some(3),
            start_line: Some(3),
            original_line: Some(3),
            side: ForgeReviewThreadSide::New,
            is_resolved: false,
            is_outdated: false,
            comments: (comments.iter())
                .map(|(login, review, minute)| ForgeReviewThreadComment {
                    id: i64::from(*minute),
                    body: format!("{login} on {path}"),
                    author: user(login, false),
                    created_at: at(*minute),
                    modified_at: at(*minute),
                    html_url: format!("https://github.com/o/r/pull/1#discussion_r{minute}"),
                    diff_hunk: None,
                    review_id: Some(*review),
                })
                .collect(),
        }
    }

    fn describe(remarks: &[Remark]) -> String {
        let note = |note: &Note| {
            let who = note.author.as_ref().map_or("?", |author| &author.login);
            let tag = if note.bot { " (bot)" } else { "" };
            let words: Vec<_> = note.body.iter().map(|block| block.text.as_str()).collect();
            format!("{who}{tag}: {:?}", words.join(" / "))
        };
        let thread = |thread: &super::Thread| {
            let said: Vec<_> = thread.comments.iter().map(note).collect();
            format!("  thread {} [{}]", thread.path, said.join(", "))
        };
        let mut out = Vec::new();
        for remark in remarks {
            match remark {
                Remark::Comment(said) => out.push(format!("comment {}", note(said))),
                Remark::Review {
                    verdict,
                    note: said,
                } => out.push(format!("review {verdict:?} {}", note(said))),
                Remark::Thread {
                    thread: said,
                    in_review,
                } => out.push(match in_review {
                    true => thread(said),
                    false => thread(said).trim_start().into(),
                }),
            }
        }
        out.join("\n")
    }

    #[test]
    fn a_conversation_files_threads_under_their_review_newest_first() {
        let comments = vec![
            comment(1, "alice", "First!", Some(1)),
            comment(2, "linear[bot]", "<!-- linear-linkback -->", Some(2)),
            comment(3, "bob", "Undated", None),
            comment(4, "carol", "Latest", Some(9)),
        ];
        let reviews = vec![
            review(10, "codex[bot]", Verdict::Commented, "Some suggestions", 3),
            // GitHub's review for alice's answer in the thread, which says nothing itself.
            review(11, "alice", Verdict::Commented, "", 5),
            review(12, "dave", Verdict::Approved, "", 7),
        ];
        let threads = vec![
            thread("src/a.rs", &[("codex", 10, 3), ("alice", 11, 5)]),
            // Its review isn't listed, so it stands on its own.
            thread("src/b.rs", &[("erin", 99, 4)]),
        ];
        // Threads sit under the review that started them, and an answer's empty review and
        // a comment of only HTML comments are left out. Undated, bob's comes last.
        snapbox::assert_data_eq!(
            describe(&remarks(comments, reviews, threads)),
            snapbox::str![[r#"
comment carol: "Latest"
review Approved dave: ""
thread src/b.rs [erin: "erin on src/b.rs"]
review Commented codex (bot): "Some suggestions"
  thread src/a.rs [codex: "codex on src/a.rs", alice: "alice on src/a.rs"]
comment alice: "First!"
comment bob: "Undated"
"#]]
        );
    }

    #[test]
    fn reactions_group_by_kind_in_the_order_each_was_first_left() {
        let reaction = |kind: &str, login: &str| ForgeReviewReaction {
            id: 1,
            kind: kind.into(),
            user: user(login, login.ends_with("[bot]")),
        };
        let grouped = grouped(vec![
            reaction("eyes", "chatgpt-codex-connector[bot]"),
            reaction("+1", "alice"),
            reaction("eyes", "bob"),
            reaction("party", "carol"),
            ForgeReviewReaction {
                id: 2,
                kind: "+1".into(),
                user: None,
            },
        ]);
        let shown: Vec<_> = (grouped.iter())
            .map(|reaction| {
                let who: Vec<_> = reaction.people.iter().map(|p| p.login.as_str()).collect();
                format!("{} {} {}", reaction.emoji, reaction.count, who.join(","))
            })
            .collect();
        assert_eq!(
            shown,
            [
                "👀 2 chatgpt-codex-connector,bob",
                "👍 2 alice",
                "party 1 carol"
            ],
            "a bot's login loses its [bot], a kind GitHub hasn't named shows as it's named, \
             and a reaction without a user still counts"
        );
    }

    #[test]
    fn an_excerpt_is_the_hunk_s_last_lines_numbered_from_its_header() {
        let hunk = "@@ -10,6 +10,7 @@ fn main() {\n a\n b\n-c\n+C\n+D\n d\n e";
        let lines: Vec<_> = (excerpt("main.rs", hunk, 1).iter())
            .map(|line| (line.kind, line.old, line.new, line.text.to_string()))
            .collect();
        assert_eq!(
            lines,
            [
                (LineKind::Added, None, Some(12), "C".into()),
                (LineKind::Added, None, Some(13), "D".into()),
                (LineKind::Context, Some(13), Some(14), "d".into()),
                (LineKind::Context, Some(14), Some(15), "e".into()),
            ],
            "a one-line thread quotes four lines, numbered on from the header's starts"
        );
    }
}
