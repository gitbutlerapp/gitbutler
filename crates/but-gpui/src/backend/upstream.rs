//! The remotes and the target branch: pushing and pulling branches, updating the workspace
//! from the target, fetching and merging; and the target's history, with what came in that
//! the workspace doesn't have yet, the pull request each commit merged, and when the
//! project last fetched.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use bstr::ByteSlice;
use but_core::DryRun;
use but_core::sync::RepoExclusive;

use super::intent::Run;
use super::reviews::{cached_reviews, from_cache};
use super::{
    Agent, CommitId, Intent, OpKind, RemoteCommit, Review, ReviewState, open, present_first_parent,
    runtime, short_ref, title,
};

#[derive(Debug, Clone)]
pub struct TargetCommit {
    pub id: CommitId,
    pub title: String,
    /// The rest of its message, after the title.
    pub body: String,
    /// Seconds since the epoch.
    pub time: i64,
    /// Who it's shown by, as [`super::byline`] picks.
    pub author: String,
    /// Theirs, for their picture.
    pub email: String,
    /// The agent that wrote it, when `author` is the person who committed it.
    pub agent: Option<Agent>,
    /// The pull request it merged, without CI checks.
    pub review: Option<Review>,
    /// The workspace doesn't have it yet.
    pub incoming: bool,
    /// It has more than one parent, bringing in the commits of the others.
    pub merge: bool,
}

/// Up to `limit` commits of the current checkout, newest first, after `after` or from its
/// tip, and whether there are older ones. A managed workspace shows the target instead.
pub fn overview_commits(
    path: &Path,
    after: Option<CommitId>,
    limit: u32,
) -> Result<(Vec<TargetCommit>, bool)> {
    let ctx = open(path)?;
    let cached = cached_reviews(&ctx);
    let (mut commits, mut more) = overview_page(&ctx, &cached, after, limit)?;
    // The API reads a thousand at most at a time.
    while after.is_some()
        && more
        && let Some(last) = commits.last().map(|c| c.id)
        && let Some(left) = limit
            .checked_sub(commits.len() as u32)
            .filter(|left| *left > 0)
    {
        let (older, older_more) = overview_page(&ctx, &cached, Some(last), left)?;
        if older.is_empty() {
            break;
        }
        more = older_more;
        commits.extend(older);
    }
    Ok((commits, more))
}

/// The paths [`overview_commits_changing`] looks for.
#[derive(Debug, Clone)]
pub enum PathQuery {
    /// The file or folder at this path, from the top of the repository.
    Whole(bstr::BString),
    /// Any path with these letters in a row, in any case.
    Letters(String),
}

impl PathQuery {
    fn names(&self, path: &bstr::BStr) -> bool {
        match self {
            Self::Whole(whole) => (path.strip_prefix(whole.as_slice()))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/")),
            Self::Letters(letters) => {
                (path.to_str_lossy().to_lowercase()).contains(&letters.to_lowercase())
            }
        }
    }
}

/// Up to `limit` of the commits [`overview_commits`] lists that changed a path `query` names,
/// after `after` or from the tip; and whether there are more. Each is compared with its first
/// parent, so a merge counts for all it brought in. Renames aren't followed.
pub fn overview_commits_changing(
    path: &Path,
    query: &PathQuery,
    after: Option<CommitId>,
    limit: u32,
) -> Result<(Vec<TargetCommit>, bool)> {
    /// How many commits to read at a time, which measured faster than the API's most of 1000.
    const READ: u32 = 200;
    let ctx = open(path)?;
    let cached = cached_reviews(&ctx);
    let (mut found, mut cursor) = (Vec::new(), after);
    loop {
        let (page, more) = overview_page(&ctx, &cached, cursor, READ)?;
        cursor = page.last().map(|commit| commit.id);
        let repo = ctx.repo.get()?;
        let mut diffs = repo.diff_resource_cache_for_tree_diff()?;
        for target in page {
            let commit = repo.find_commit(target.id.0)?;
            let old = match present_first_parent(&commit) {
                Some(parent) => repo.find_commit(parent)?.tree().ok(),
                // A shallow clone's oldest commit, whose parent is missing, didn't add all it has.
                None if commit.parent_ids().next().is_some() => None,
                None => Some(repo.empty_tree()),
            };
            // A tree this clone doesn't have, as a treeless one, says nothing of what changed.
            let (Some(old), Ok(new)) = (old, commit.tree()) else {
                continue;
            };
            if changes_path(&old, &new, &mut diffs, query)? {
                if found.len() == limit as usize {
                    return Ok((found, true));
                }
                found.push(target);
            }
        }
        if !more || cursor.is_none() {
            return Ok((found, false));
        }
    }
}

/// Whether trees `old` and `new` differ at a path `query` names.
fn changes_path(
    old: &gix::Tree<'_>,
    new: &gix::Tree<'_>,
    diffs: &mut gix::diff::blob::Platform,
    query: &PathQuery,
) -> Result<bool> {
    let mut changed = false;
    (old.changes()?)
        .options(|options| {
            options.track_path().track_rewrites(None);
        })
        .for_each_to_obtain_tree_with_cache(new, diffs, |change| {
            changed = changed || query.names(change.location());
            Ok(std::ops::ControlFlow::Continue(()))
        })?;
    Ok(changed)
}

/// The newest `limit` of the target's commits the workspace doesn't have yet, each named by
/// the pull request it merged, as the project's page names them, with the pull requests the
/// forge cache has, `cached`.
pub(super) fn incoming(
    ctx: &but_ctx::Context,
    cached: &HashMap<u64, but_forge::ForgeReview>,
    limit: usize,
) -> Result<Vec<RemoteCommit>> {
    let (commits, _) = target_page(ctx, cached, None, limit as u32)?;
    Ok((commits.into_iter())
        .filter(|commit| commit.incoming)
        .map(|commit| RemoteCommit {
            id: commit.id,
            key: String::new(),
            authored: String::new(),
            title: (commit.review.as_ref())
                .map(|review| review.title.clone())
                .filter(|title| !title.is_empty())
                .unwrap_or(commit.title),
            body: commit.body,
            author: commit.author,
            email: commit.email,
            agent: commit.agent,
            time: commit.time,
            merge: commit.merge,
            review: commit.review,
        })
        .collect())
}

/// The actual checkout, including an unborn or detached HEAD. GitButler's integration ref
/// represents several branches, so its overview keeps showing the target's history.
fn overview_head(repo: &gix::Repository) -> Result<Option<gix::Head<'_>>> {
    let head = repo.head()?;
    let managed = head
        .referent_name()
        .is_some_and(|name| name.as_bstr() == but_core::WORKSPACE_REF_NAME);
    Ok((!managed).then_some(head))
}

fn overview_page(
    ctx: &but_ctx::Context,
    cached: &HashMap<u64, but_forge::ForgeReview>,
    after: Option<CommitId>,
    limit: u32,
) -> Result<(Vec<TargetCommit>, bool)> {
    let repo = ctx.repo.get()?;
    let Some(head) = overview_head(&repo)? else {
        drop(repo);
        return target_page(ctx, cached, after, limit);
    };
    let Some(tip) = head.id() else {
        return Ok((Vec::new(), false));
    };
    let (mut commits, more) = local_page(&repo, tip.detach(), None, after, limit)?;
    // Keep merged reviews on the local history too, including squash merges whose message
    // doesn't name the review. Enrichment reads only the cache and repository configuration.
    let mut by_commit = HashMap::new();
    for review in cached.values().filter(|review| review.is_merged()) {
        let head = gix::ObjectId::from_hex(review.sha.as_bytes()).ok();
        for id in review
            .integration_commit_shas
            .iter()
            .filter_map(|sha| gix::ObjectId::from_hex(sha.as_bytes()).ok())
        {
            // Two reviews can share an integration commit. Prefer the one it merged.
            if !by_commit.contains_key(&id)
                || head.is_some_and(|head| {
                    repo.find_commit(id)
                        .is_ok_and(|commit| commit.parent_ids().any(|parent| parent == head))
                })
            {
                by_commit.insert(id, review);
            }
        }
    }
    let forge = but_api::legacy::forge::forge_info(ctx).ok().flatten();
    for commit in &mut commits {
        commit.review = by_commit
            .get(&commit.id.0)
            .map(|review| from_cache(review))
            .or_else(|| {
                let forge = forge.as_ref()?;
                let message = format!("{}\n\n{}", commit.title, commit.body);
                let merged = but_forge::merged_review_from_message(&forge.name, &message)?;
                let number = u64::try_from(merged.number).ok()?;
                let mut review = cached
                    .get(&number)
                    .map(from_cache)
                    .unwrap_or_else(|| Review {
                        number,
                        title: merged.title.to_owned(),
                        url: Some(format!(
                            "{}{}{}",
                            forge.base_url, forge.pr_url_path, merged.number
                        )),
                        ..Review::default()
                    });
                review.state = ReviewState::Merged;
                Some(review)
            });
    }
    Ok((commits, more))
}

fn target_page(
    ctx: &but_ctx::Context,
    cached: &HashMap<u64, but_forge::ForgeReview>,
    after: Option<CommitId>,
    limit: u32,
) -> Result<(Vec<TargetCommit>, bool)> {
    let repo = ctx.repo.get()?;
    let meta = ctx.project_meta()?;
    let source = super::target_source(&repo, &meta);
    let tip = (source.as_ref()).and_then(|name| super::ref_tip(&repo, name.as_ref()));
    // What's checked out has some already when the target was merged into its branch, as
    // the count of new commits leaves them out too.
    let new = (tip.map(|tip| super::new_commits(&repo, &meta, tip))).unwrap_or_default();
    if let Some(tip) = tip.filter(|_| {
        (source.as_ref())
            .is_some_and(|name| name.category() == Some(gix::refs::Category::LocalBranch))
    }) {
        return local_page(&repo, tip, Some(&new), after, limit);
    }
    // An upstream that isn't there, before a first push or after the remote deleted it, has
    // no history to list; the project's page says which.
    if source.is_some() && tip.is_none() {
        return Ok((Vec::new(), false));
    }
    drop(repo);
    let page = but_api::target_commits::workspace_target_commits(
        ctx,
        after.map(|id| but_api::json::HexHash(id.0)),
        Some(limit),
    )?;
    let repo = ctx.repo.get()?;
    let mailmap = repo.open_mailmap();
    let commits = (page.commits.into_iter())
        .map(|target| {
            let review = target.review.map(|review| {
                let mut found = match cached.get(&(review.number as u64)) {
                    Some(found) => from_cache(found),
                    // Named by the merge commit's message, which the cache has no record of.
                    None => Review {
                        number: review.number as u64,
                        title: review.title,
                        url: Some(review.html_url),
                        ..Review::default()
                    },
                };
                // It merged, whatever the cache saw last.
                found.state = ReviewState::Merged;
                found
            });
            Ok(TargetCommit {
                review,
                incoming: !target.in_workspace && new.contains(&target.commit.id),
                ..target_commit(&mailmap, &repo.find_commit(target.commit.id)?)?
            })
        })
        .collect::<Result<Vec<TargetCommit>>>()?;
    // The first page stops where the workspace forked off, with older commits below that
    // unless it's where the history starts.
    let forked_above_root = after.is_none()
        && (commits.last()).is_some_and(|last| {
            (repo.find_commit(last.id.0)).is_ok_and(|c| present_first_parent(&c).is_some())
        });
    Ok((commits, page.has_more || forked_above_root))
}

/// Local history from `tip` along first parents. With `new`, this is the target's history:
/// those commits are incoming and the first page stops where the workspace is. Without it,
/// this is the checkout's own history, paged all the way to its root.
fn local_page(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    new: Option<&HashSet<gix::ObjectId>>,
    after: Option<CommitId>,
    limit: u32,
) -> Result<(Vec<TargetCommit>, bool)> {
    let mut cursor = match after {
        Some(after) => present_first_parent(&repo.find_commit(after.0)?),
        None => Some(tip),
    };
    let mut incoming = true;
    let mut commits = Vec::new();
    let mailmap = repo.open_mailmap();
    while commits.len() < limit as usize
        && let Some(id) = cursor
    {
        // Once one is in the workspace's history, so is every commit below it.
        incoming = incoming && new.is_some_and(|new| new.contains(&id));
        let commit = repo.find_commit(id)?;
        cursor = present_first_parent(&commit);
        commits.push(TargetCommit {
            incoming,
            ..target_commit(&mailmap, &commit)?
        });
        if new.is_some() && after.is_none() && !incoming {
            break;
        }
    }
    Ok((commits, cursor.is_some()))
}

/// `commit` as a target's history lists it. Whether it's incoming, and the pull request it
/// merged, are for the caller to set.
pub(super) fn target_commit(
    mailmap: &gix::mailmap::Snapshot,
    commit: &gix::Commit<'_>,
) -> Result<TargetCommit> {
    let (title, body) = super::subject_and_body(&commit.message_raw_sloppy().to_str_lossy());
    let ((author, email), agent) = super::commit_byline(mailmap, commit)?;
    Ok(TargetCommit {
        id: CommitId(commit.id),
        title,
        body,
        time: commit.time()?.seconds,
        author,
        email,
        agent,
        review: None,
        incoming: false,
        merge: commit.parent_ids().count() > 1,
    })
}

/// How many days back the project's page counts the target's activity.
pub const ACTIVITY_DAYS: usize = 30;

const DAY: i64 = 24 * 60 * 60;

/// The day `seconds` (since the epoch) falls on here, numbered from the epoch's, so a day
/// picked stays that day as the clock moves on.
pub fn day_of(seconds: i64) -> i64 {
    (seconds + offset_at(seconds)).div_euclid(DAY)
}

/// When day `day`, as [`day_of`] numbers it, starts here, in seconds since the epoch.
pub fn day_start(day: i64) -> i64 {
    // Midnight in UTC, moved by the offset here at about midnight here. Read at midnight in
    // UTC, the offset would be an hour out when the clocks change between the two.
    let midnight = day * DAY;
    midnight - offset_at(midnight - offset_at(midnight))
}

/// How far the clock here is ahead of UTC at `seconds` (since the epoch), in seconds: the
/// summer offset for a summer moment, whatever the season now.
fn offset_at(seconds: i64) -> i64 {
    use chrono::TimeZone as _;
    (chrono::Local.timestamp_opt(seconds, 0).single())
        .map_or(0, |at| at.offset().local_minus_utc().into())
}

/// The target as the project's page sums it up: what merged into it, and who's been committing
/// to it.
#[derive(Debug, Clone, Default)]
pub struct Overview {
    /// How many commits merged into the target's own line, as its history lists them, each of
    /// the last [`ACTIVITY_DAYS`] days here, oldest first.
    pub daily: Vec<u32>,
    /// Whose commits merged into it in those days, merge commits left out, the most merges
    /// first.
    pub people: Vec<Person>,
    /// The commits of its own line in those days, newest first.
    pub merges: Vec<Merge>,
    /// The tags on its own line in those days, newest first.
    pub releases: Vec<Release>,
    /// The day the first of `daily` counts, as [`day_of`] numbers days.
    pub first_day: i64,
}

/// A commit merged into the target's own line: one of its own, or a merge bringing others
/// in.
#[derive(Debug, Clone, PartialEq)]
pub struct Merge {
    pub id: CommitId,
    /// What it's called: its pull request's title when it merged one, else its own.
    pub title: String,
    /// The day it merged, as [`day_of`] numbers days.
    pub day: i64,
    /// It merged a pull request: a merge, or a commit whose message names the one it merged.
    pub pull: bool,
    /// How many commits it brought in, merges left out.
    pub commits: u32,
    /// For a merge, seconds from the first commit it brought being written to it merging. A
    /// squashed pull request's commit was written as it merged, so it has none.
    pub took: Option<i64>,
    /// Who wrote the newest commit it brought in, by email as [`Person`]s are keyed: a pull
    /// request's author, most likely.
    pub by: Option<String>,
    /// The parts of the repository it changed, as [`areas`] names them, each once.
    pub areas: Vec<String>,
}

/// A tag on the target's own line.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub name: String,
    pub id: CommitId,
    pub day: i64,
}

/// Someone whose commits merged into the target lately, by [`super::byline`].
#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub name: String,
    pub email: String,
    /// How many times theirs merged each day, as [`Overview::daily`] counts them: a merge of
    /// many of their commits counts once, as hundreds merging in one pull request isn't
    /// hundreds of changes to the target.
    pub daily: Vec<u32>,
    /// The commits of the target's own line that merged theirs: one of theirs, or a merge
    /// bringing theirs in.
    pub merged: HashSet<CommitId>,
}

/// The checkout summed up as of `now`, in seconds since the epoch, or the target for a
/// managed workspace. A commit that can't be read is left out rather than failing the rest.
pub fn overview(path: &Path, now: i64) -> Result<Option<Overview>> {
    let ctx = open(path)?;
    let repo = ctx.repo.get()?;
    let tip = match overview_head(&repo)? {
        Some(head) => head.id().map(|id| id.detach()),
        None => super::target_source(&repo, &ctx.project_meta()?)
            .and_then(|name| super::ref_tip(&repo, name.as_ref())),
    };
    let Some(tip) = tip else {
        return Ok(None);
    };
    let tip = repo.find_commit(tip)?;
    let first_day = day_of(now) - (ACTIVITY_DAYS as i64 - 1);
    let since = day_start(first_day);
    let mut daily = vec![0; ACTIVITY_DAYS];
    let mut people: Vec<Person> = Vec::new();
    let mut merges = Vec::new();
    // People go by the names and emails `.mailmap` gives them, as one with a work and a
    // personal email is one person.
    let mailmap = repo.open_mailmap();
    // A walk of first parents only ignores a time cutoff, so it stops itself rather than
    // reading the whole history. One commit from before the window doesn't stop it, as a
    // test's fixed clock can date one wrong with the window going on past it, but a run of
    // `OLD_RUN` does. One with a commit from the window after it stays in the line, so a later
    // merge doesn't take what it brought.
    const OLD_RUN: usize = 64;
    let mut line = Vec::new();
    let mut old = 0;
    for commit in (repo.rev_walk([tip.id]).first_parent_only().all()?)
        .filter_map(|info| info.ok()?.object().ok())
    {
        match commit.time().is_ok_and(|time| time.seconds >= since) {
            true => old = 0,
            false if old + 1 == OLD_RUN => break,
            false => old += 1,
        }
        line.push(commit);
    }
    line.truncate(line.len() - old);
    let mut brought = brought_in(&repo, tip.id, &line)?;
    // One dated before the window, or with no date to read, counts on the day the commit
    // after it merged, as it was on the line by then.
    let mut later = ACTIVITY_DAYS - 1;
    for merged in &line {
        let day = (merged.time().ok())
            .and_then(|time| usize::try_from(day_of(time.seconds) - first_day).ok())
            // A clock ahead of this one counts as today.
            .map_or(later, |day| day.min(ACTIVITY_DAYS - 1));
        later = day;
        if let Some(count) = daily.get_mut(day) {
            *count += 1;
        }
        // Theirs merge on the day it did: the commit itself, or what a merge brought in.
        let first = present_first_parent(merged);
        let brought = match first.is_some() && merged.parent_ids().count() > 1 {
            true => brought.remove(&merged.id).unwrap_or_default(),
            false => vec![merged.clone()],
        };
        for commit in brought.iter().filter(|c| c.parent_ids().count() < 2) {
            let Ok(((name, email), _)) = super::commit_byline(&mailmap, commit) else {
                continue;
            };
            let email = email.to_lowercase();
            let at = match people.iter().position(|person| person.email == email) {
                Some(at) => at,
                None => {
                    let daily = vec![0; ACTIVITY_DAYS];
                    let merged = HashSet::new();
                    people.push(Person {
                        name,
                        email,
                        daily,
                        merged,
                    });
                    people.len() - 1
                }
            };
            let Some(person) = people.get_mut(at) else {
                continue;
            };
            if person.merged.insert(CommitId(merged.id))
                && let Some(count) = person.daily.get_mut(day)
            {
                *count += 1;
            }
        }
        merges.push(merge_of(
            &repo,
            &mailmap,
            merged,
            first,
            &brought,
            first_day + day as i64,
        ));
    }
    let releases = releases(&repo, &merges);
    people.sort_by_key(|person| std::cmp::Reverse(person.daily.iter().sum::<u32>()));
    Ok(Some(Overview {
        daily,
        people,
        merges,
        releases,
        first_day,
    }))
}

/// What each merge of `line`, the target's own commits from `tip` back, newest first, brought
/// in: what its other parents reach that its first doesn't, the tip of its branch first.
///
/// One walk reads everything the line took in. A merge's first parent reaches all that the
/// merges before it brought, so going oldest first, each merge takes what it reaches that no
/// older one took, which is the same answer as one walk for each merge.
fn brought_in<'repo>(
    repo: &'repo gix::Repository,
    tip: gix::ObjectId,
    line: &[gix::Commit<'repo>],
) -> Result<HashMap<gix::ObjectId, Vec<gix::Commit<'repo>>>> {
    let Some(oldest) = line.last() else {
        return Ok(HashMap::new());
    };
    let before = present_first_parent(oldest);
    let window: HashMap<gix::ObjectId, gix::Commit<'repo>> = (repo.rev_walk([tip]))
        .with_hidden(before)
        .all()?
        .filter_map(|info| info.ok()?.object().ok())
        .map(|commit| (commit.id, commit))
        .collect();
    let mut taken: HashSet<gix::ObjectId> = line.iter().map(|c| c.id).collect();
    let mut brought = HashMap::new();
    for merged in line.iter().rev() {
        let mut next: Vec<gix::ObjectId> = (merged.parent_ids().skip(1))
            .map(|id| id.detach())
            .collect();
        let mut theirs = Vec::new();
        while let Some(id) = next.pop() {
            let Some(commit) = window.get(&id).filter(|_| taken.insert(id)) else {
                continue;
            };
            // Its first parent next, to follow its own branch first.
            let parents: Vec<_> = commit.parent_ids().map(|id| id.detach()).collect();
            next.extend(parents.into_iter().rev());
            theirs.push(commit.clone());
        }
        brought.insert(merged.id, theirs);
    }
    Ok(brought)
}

/// The parts of the repository where trees `old` and `new` differ, sorted: the first two
/// folders of a file that changed, as `crates/but`, or its folder when it's only one deep, or
/// the top level for a file there. So it reads only two folders deep.
fn areas(
    repo: &gix::Repository,
    old: Option<gix::ObjectId>,
    new: Option<gix::ObjectId>,
) -> Vec<String> {
    let mut areas = BTreeSet::new();
    for (name, file, [old, new]) in differing(repo, old, new) {
        if file {
            areas.insert("Top level".to_owned());
        }
        for (inner, file, folders) in differing(repo, old, new) {
            if file {
                areas.insert(name.to_str_lossy().into_owned());
            }
            if folders.iter().any(Option::is_some) {
                areas.insert(format!("{}/{}", name.to_str_lossy(), inner.to_str_lossy()));
            }
        }
    }
    areas.into_iter().collect()
}

/// The entries where trees `old` and `new` differ, by name: whether a file is among what
/// differs there, and the folder each side has there.
fn differing(
    repo: &gix::Repository,
    old: Option<gix::ObjectId>,
    new: Option<gix::ObjectId>,
) -> Vec<(bstr::BString, bool, [Option<gix::ObjectId>; 2])> {
    let entries = |tree: Option<gix::ObjectId>| -> Option<HashMap<bstr::BString, _>> {
        let Some(tree) = tree else {
            return Some(HashMap::new());
        };
        let tree = repo.find_tree(tree).ok()?;
        Some(
            (tree.iter())
                .filter_map(|entry| {
                    let entry = entry.ok()?;
                    Some((
                        entry.filename().to_owned(),
                        (entry.mode(), entry.object_id()),
                    ))
                })
                .collect(),
        )
    };
    // A tree this clone doesn't have, as a treeless one, says nothing of what differs.
    let (Some(old), Some(new)) = (entries(old), entries(new)) else {
        return Vec::new();
    };
    let names: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    (names.into_iter())
        .filter_map(|name| {
            let sides = [old.get(name), new.get(name)];
            (sides[0] != sides[1]).then(|| {
                let file = sides.iter().flatten().any(|(mode, _)| !mode.is_tree());
                let folders =
                    sides.map(|side| side.filter(|(mode, _)| mode.is_tree()).map(|(_, id)| *id));
                (name.clone(), file, folders)
            })
        })
        .collect()
}

/// `merged` summed up as it merged on `day`: from its `first` parent, `brought` in.
fn merge_of(
    repo: &gix::Repository,
    mailmap: &gix::mailmap::Snapshot,
    merged: &gix::Commit<'_>,
    first: Option<gix::ObjectId>,
    brought: &[gix::Commit<'_>],
    day: i64,
) -> Merge {
    let message = (merged.message_raw().ok()).map_or(String::new(), |m| m.to_str_lossy().into());
    let merge = merged.parent_ids().count() > 1;
    let review = but_forge::merged_review_from_message(&but_forge::ForgeName::GitHub, &message);
    let own = brought.iter().filter(|c| c.parent_ids().count() < 2);
    let written = (own.clone())
        .filter_map(|c| Some(c.author().ok()?.time().ok()?.seconds))
        .min();
    // None for a merge a wrong clock dated before what it brought.
    let took = (merged.time().ok())
        .zip(written)
        .filter(|_| merge)
        .map(|(t, w)| t.seconds - w)
        .filter(|took| *took >= 0);
    let by = (own.clone().next())
        .and_then(|c| super::commit_byline(mailmap, c).ok())
        .map(|((_, email), _)| email.to_lowercase());
    // What it changed from where the line was, which for a merge is all it brought; nothing
    // for a commit whose parent this clone doesn't have, as a shallow one's oldest, which
    // didn't add everything it has.
    let tree = |id: gix::ObjectId| Some(repo.find_commit(id).ok()?.tree_id().ok()?.detach());
    let areas = match first.is_none() && merged.parent_ids().next().is_some() {
        true => Vec::new(),
        false => areas(
            repo,
            first.and_then(tree),
            merged.tree_id().ok().map(|id| id.detach()),
        ),
    };
    Merge {
        id: CommitId(merged.id),
        title: (review.as_ref())
            .map(|r| r.title)
            .filter(|t| !t.is_empty())
            .map_or_else(|| title(message.as_bytes()), str::to_owned),
        day,
        pull: merge || review.is_some(),
        commits: own.count() as u32,
        took,
        by,
        areas,
    }
}

/// The tags on the commits of `merges`, newest first.
fn releases(repo: &gix::Repository, merges: &[Merge]) -> Vec<Release> {
    let at: HashMap<CommitId, (usize, i64)> = (merges.iter().enumerate())
        .map(|(ix, l)| (l.id, (ix, l.day)))
        .collect();
    let Ok(references) = repo.references() else {
        return Vec::new();
    };
    let Ok(tags) = references.tags() else {
        return Vec::new();
    };
    let mut releases: Vec<(usize, Release)> = tags
        .filter_map(|tag| {
            let mut tag = tag.ok()?;
            let id = CommitId(tag.peel_to_id().ok()?.detach());
            let &(ix, day) = at.get(&id)?;
            let name = tag.name().shorten().to_string();
            Some((ix, Release { name, id, day }))
        })
        .collect();
    releases.sort_by(|(a, x), (b, y)| a.cmp(b).then_with(|| x.name.cmp(&y.name)));
    releases.into_iter().map(|(_, release)| release).collect()
}

/// The commits `merge` brought in: those its other parents have that its first doesn't,
/// newest first, up to `limit`; and whether there are more. A shallow clone may not have
/// them.
pub fn merged_commits(
    path: &Path,
    merge: CommitId,
    limit: usize,
) -> Result<(Vec<TargetCommit>, bool)> {
    use gix::revision::walk::Sorting;
    use gix::traverse::commit::simple::CommitTimeOrder;
    let ctx = open(path)?;
    let repo = ctx.repo.get()?;
    let commit = repo.find_commit(merge.0)?;
    let mut parents = commit.parent_ids().map(|id| id.detach());
    let Some(first) = parents.next() else {
        return Ok((Vec::new(), false));
    };
    let others: Vec<_> = parents.filter(|id| repo.has_object(id)).collect();
    anyhow::ensure!(
        !others.is_empty(),
        "this clone doesn't have the commits it merged"
    );
    let mailmap = repo.open_mailmap();
    let walk = (repo.rev_walk(others))
        .with_hidden([first])
        .sorting(Sorting::ByCommitTime(CommitTimeOrder::NewestFirst))
        .all()?;
    let mut commits = (walk.take(limit + 1))
        .map(|info| target_commit(&mailmap, &info?.object()?))
        .collect::<Result<Vec<_>>>()?;
    let more = commits.len() > limit;
    commits.truncate(limit);
    Ok((commits, more))
}

/// When the project last fetched, in seconds since the epoch, and why the last attempt
/// failed if it did. `None` when it has no remote to fetch from.
pub fn fetch_status(path: &Path) -> Result<Option<(Option<i64>, Option<String>)>> {
    let ctx = open(path)?;
    if ctx.repo.get()?.remote_names().is_empty() {
        return Ok(None);
    }
    let status = but_api::workspace::workspace_fetch_status(&ctx)?;
    // A fetch in a terminal counts too: Git notes every fetch in FETCH_HEAD, one for each
    // worktree, as an agent fetching in its own leaves one there. One that failed leaves it
    // empty, which doesn't count.
    let fetch_head = super::last_written(ctx.repo.get()?.common_dir(), &["FETCH_HEAD"]);
    let fetched = status.last_successful_ms.map(|ms| (ms / 1000) as i64);
    // Not a failure: an error from before a later fetch elsewhere, or from a remote the
    // workspace doesn't need, which leaves the fetch counted a success.
    let attempted = status.last_attempted_ms.map(|ms| (ms / 1000) as i64);
    let succeeded = fetched.is_some() && fetched == attempted;
    let error = status
        .last_error
        .filter(|_| !succeeded && fetch_head <= attempted);
    Ok(Some((fetched.max(fetch_head), error)))
}

/// Push `ref_name` and the branches below it, forced when one of them was rewritten since it
/// was pushed, and with `run_hooks` after the repository's pre-push hook passes. Returns the
/// name it has on its remote, which needn't be its local one, and why updating the stack's
/// pull requests afterwards failed, if it did.
pub(super) fn push(
    path: &Path,
    ref_name: &super::FullName,
    protect: bool,
    drops: Option<&[CommitId]>,
    run_hooks: bool,
) -> Result<(Option<String>, Option<String>)> {
    let branch = ref_name.as_ref();
    let mut ctx = open(path)?;
    // Decided when it runs, from the branch as it is then.
    let mut info = but_api::legacy::workspace::head_info(&ctx)?;
    // Forced, as decided when it runs, the push goes past the lease, which would refuse to
    // drop even the commits only the remote has that were shown. Unless pushing anyway, it
    // fetches again first and stops if the remote moved, as a teammate's amend still matches
    // the commit rewritten here, or has commits that weren't shown.
    if let Some(shown) = drops.filter(|_| needs_force(&info, branch)) {
        let tips = remote_tips(&ctx, &info, branch)?;
        fetch(path)?;
        // Opened again after the fetch, so the remote's tips are read as it left them.
        ctx = open(path)?;
        info = but_api::legacy::workspace::head_info(&ctx)?;
        let now = remote_tips(&ctx, &info, branch)?;
        // A lane pushes the branches below it too: the refusal names the one it's about.
        let name = |segment: Option<&but_workspace::ref_info::Segment>| {
            (segment.and_then(|segment| segment.ref_name())).map_or_else(
                || short_ref(ref_name).into_owned(),
                |n| n.shorten().to_string(),
            )
        };
        if now != tips {
            let moved = name(
                (pushed_with(&info, branch).zip(tips.iter().zip(&now)))
                    .find(|(_, (before, after))| before != after)
                    .map(|(segment, _)| segment),
            );
            but_error::bail_precondition!(
                "Someone pushed to {moved} since the last fetch, and forcing would replace \
                 it. Check what's there before pushing again."
            );
        }
        if let Some(unseen) = pushed_with(&info, branch).find(|segment| {
            (segment.commits_on_remote.iter()).any(|c| !shown.contains(&CommitId(c.id)))
        }) {
            but_error::bail_precondition!(
                "The remote has commits on {} that weren't shown, and forcing would drop \
                 them. Push again to see them.",
                name(Some(unseen))
            );
        }
    }
    // As in the desktop app, a conflicted commit stays here until it's resolved.
    if pushed_with(&info, branch).any(|segment| segment.commits.iter().any(|c| c.has_conflicts)) {
        but_error::bail_precondition!(
            "Resolve the conflicted commits first, so they aren't pushed"
        );
    }
    let force = needs_force(&info, branch);
    let outcome = runtime()
        .handle()
        .block_on(
            but_api::legacy::workspace::workspace_branch_and_ancestors_push(
                ctx.into_sync(),
                force,
                !protect,
                ref_name.to_string(),
                run_hooks,
                Vec::new(),
            ),
        )
        .map_err(|err| {
            let root = err.root_cause().to_string();
            if let Some(output) = root.strip_prefix("pre-push hook failed: ") {
                let output = super::ops::hook_output(output);
                return anyhow::anyhow!("The pre-push hook refused the push:\n{output}")
                    .context(but_error::Code::PreconditionFailed);
            }
            if err.downcast_ref::<but_error::Code>() != Some(&but_error::Code::GitNonFastForward) {
                return remote_failure(err);
            }
            tracing::warn!(?err, "push rejected");
            anyhow::anyhow!(match force {
                // Forced, it's the remote that won't rewrite it.
                true => "The remote refused the force push, as it does for a protected branch.",
                false => "The remote has commits this branch doesn't. Fetch, then pull them in.",
            })
            .context(but_error::Code::PreconditionFailed)
        })?;
    let (short, full) = (short_ref(ref_name), ref_name.to_string());
    let remote = (outcome.push.branch_to_remote.into_iter())
        .find(|(branch, _, _)| *branch == short || *branch == full)
        .map(|(_, _, remote)| remote);
    Ok((remote, sync_failure(outcome.review_sync)))
}

/// Push `ref_name` as [`push()`] does. Done is why updating the stack's pull requests failed,
/// if it did, or what [`push_refusal()`] makes of a refused push.
pub struct Push {
    pub ref_name: super::FullName,
    pub protect: bool,
    pub drops: Option<Vec<CommitId>>,
    pub run_hooks: bool,
}

impl Intent for Push {
    type Done = Result<Option<String>, String>;

    fn apply(self, run: &mut Run) -> Result<Result<Option<String>, String>> {
        let Self {
            ref_name,
            protect,
            drops,
            run_hooks,
        } = self;
        match push(run.path(), &ref_name, protect, drops.as_deref(), run_hooks) {
            Ok((_, sync_failed)) => Ok(Ok(sync_failed)),
            Err(err) => push_refusal(&err).map(Err).ok_or(err),
        }
    }

    fn kind(&self) -> OpKind {
        OpKind::Push(self.ref_name.clone())
    }
}

/// Why updating the stack's pull requests failed, if it did.
pub(super) fn sync_failure(outcome: but_forge::ReviewSyncOutcome) -> Option<String> {
    match outcome {
        but_forge::ReviewSyncOutcome::Failed { message } => {
            tracing::warn!(%message, "the stack's pull requests weren't updated");
            Some(message)
        }
        _ => None,
    }
}

/// Whether pushing `branch` has to force: a segment [`pushed_with()`] yields was rewritten since
/// it was pushed.
fn needs_force(info: &but_workspace::RefInfo, branch: &gix::refs::FullNameRef) -> bool {
    use but_core::ui::PushStatus;
    pushed_with(info, branch)
        .any(|segment| segment.push_status == PushStatus::UnpushedCommitsRequiringForce)
}

/// Where the remote-tracking branches of what pushing `branch` pushes point.
fn remote_tips(
    ctx: &but_ctx::Context,
    info: &but_workspace::RefInfo,
    branch: &gix::refs::FullNameRef,
) -> Result<Vec<Option<gix::ObjectId>>> {
    let repo = ctx.repo.get()?;
    Ok(pushed_with(info, branch)
        .map(|segment| {
            (segment.remote_tracking_ref_name.as_ref())
                .and_then(|name| super::ref_tip(&repo, name.as_ref()))
        })
        .collect())
}

/// `branch`'s segment and the ones below it, down the lanes it rests on, which pushing it
/// pushes too.
fn pushed_with<'a>(
    info: &'a but_workspace::RefInfo,
    branch: &gix::refs::FullNameRef,
) -> impl Iterator<Item = &'a but_workspace::ref_info::Segment> {
    but_workspace::legacy::push::branch_and_ancestor_segments(info, branch).into_values()
}

/// When `err` is force push protection stopping a push, what the remote itself said, if
/// anything: Git counts any refused force push as that, a protected branch's too.
pub fn push_refusal(err: &anyhow::Error) -> Option<String> {
    if err.downcast_ref::<but_error::Code>() != Some(&but_error::Code::GitForcePushProtection) {
        return None;
    }
    tracing::warn!(?err, "push refused");
    let text = format!("{err:#}");
    let said: Vec<&str> = (text.lines().map(str::trim))
        .filter_map(|line| line.strip_prefix("remote:").map(str::trim))
        .filter(|line| !line.is_empty())
        .collect();
    Some(said.join("\n"))
}

/// `err` marked as not a fault here when Git couldn't reach the remote or the remote turned it
/// down, as when the network is out, the repository moved or a server's hook refused, or when
/// the user can fix what stopped it, which it then says how. One that already says what it is
/// keeps that.
pub(super) fn remote_failure(err: anyhow::Error) -> anyhow::Error {
    use but_error::AnyhowContextExt as _;
    if (err.custom_context()).is_some_and(|said| said.code != but_error::Code::Unknown) {
        return err;
    }
    let text = format!("{err:#}");
    let fix = if text.contains("already exists and is not an empty directory") {
        Some(
            "There's a folder with that name there already. Pick another place, or add the \
             repository in it with Add project.",
        )
    } else if text.contains("requires authorization credentials but none were provided") {
        Some(
            "The remote asked for a username and password, which GitButler can't ask you for \
             yet. Use an SSH URL, or set up a Git credential helper.",
        )
    } else if text.contains("failed to execute git command") {
        Some("GitButler couldn't run Git. Install Git, then try again.")
    } else {
        None
    };
    if let Some(fix) = fix {
        return err.context(but_error::Context::new_static(
            but_error::Code::PreconditionFailed,
            fix,
        ));
    }
    let remote = (text.lines().map(str::trim))
        .any(|line| line.starts_with("remote:") || line.starts_with("! [remote rejected]"))
        || text.contains("Could not read from remote repository")
        || text.contains("unable to access '");
    match remote {
        true => err.context(but_error::Code::PreconditionFailed),
        false => err,
    }
}

/// Bring in the commits only `branch`'s remote has: the local commits rebased on top of
/// them, leaving out the remote's older versions of commits rewritten here. A dry run goes
/// first, and when it would leave commits conflicted that aren't now, it stops there with
/// them, unless they're what was `accepted`: a fetch since can bring more.
pub struct Pull {
    pub branch: super::FullName,
    pub accepted: Option<Vec<(Option<super::FullName>, usize)>>,
}

impl Intent for Pull {
    type Done = Option<Vec<(Option<super::FullName>, usize)>>;

    fn kind(&self) -> OpKind {
        OpKind::Pull(self.branch.clone())
    }

    fn apply(self, run: &mut Run) -> Result<Self::Done> {
        let Self { branch, accepted } = self;
        run.locked(|ctx, perm| {
            let found = pull_conflicts(ctx, perm, &branch)?;
            if !found.is_empty() && accepted.as_ref() != Some(&found) {
                return Ok(Some(found));
            }
            integrate_remote(ctx, perm, &branch, false, DryRun::No)?;
            Ok(None)
        })
    }
}

/// Replace `branch` with its remote's version.
pub struct Replace {
    pub branch: super::FullName,
}

impl Intent for Replace {
    type Done = ();

    fn apply(self, run: &mut Run) -> Result<()> {
        run.locked(|ctx, perm| {
            integrate_remote(ctx, perm, &self.branch, true, DryRun::No)?;
            Ok(())
        })
    }
}

/// A dry run of pulling into `branch`: the branches (full refs) it would leave with
/// conflicted commits they don't have now, each with how many.
fn pull_conflicts(
    ctx: &mut but_ctx::Context,
    perm: &mut RepoExclusive,
    branch: &super::FullName,
) -> Result<Vec<(Option<super::FullName>, usize)>> {
    let info = but_api::legacy::workspace::head_info(ctx)?;
    let (preview, incoming) = integrate_remote(ctx, perm, branch, false, DryRun::Yes)?;
    let conflicted = &preview.workspace.conflicted_commits;
    let mut found = newly_conflicted(&info, conflicted);
    // The remote's own commits can land conflicted too, rebased onto the branch's, and they
    // aren't the workspace's yet.
    let incoming = (conflicted.iter())
        .filter(|(_, change)| incoming.contains(&change.to_string()))
        .count();
    if incoming > 0 {
        let name = Some(branch.clone());
        match found.iter_mut().find(|(ref_name, _)| *ref_name == name) {
            Some((_, count)) => *count += incoming,
            None => found.push((name, incoming)),
        }
    }
    Ok(found)
}

fn integrate_remote(
    ctx: &mut but_ctx::Context,
    perm: &mut RepoExclusive,
    branch: &super::FullName,
    theirs: bool,
    dry_run: DryRun,
) -> Result<(but_api::branch::IntegrateBranchResult, Vec<String>)> {
    use but_workspace::branch::BranchIntegrationStrategy as Strategy;
    let strategy = if theirs {
        Strategy::PickRemote
    } else {
        Strategy::PullRebase
    };
    let mut plan = but_api::branch::get_initial_branch_integration_with_perm(
        ctx,
        branch.as_ref(),
        strategy,
        perm.read_permission(),
    )?;
    // Rebasing would bring back the remote's versions of commits rewritten here, beside
    // their new ones, so they're left out. A version is the
    // same change ID on both sides, one made without counting as the one the engine gives it
    // from its sha when it first rebases it; or with neither having one, as after plain Git,
    // the same subject by the same author. The remote's new commits were made on those versions, so they go
    // after the newest of them as it is here, keeping the remote's order, rather than under
    // every commit of the branch, and of the branches it's stacked on.
    // The change IDs of the remote's commits a rebase brings in.
    let mut incoming = Vec::new();
    if !theirs {
        use but_workspace::branch::IntegrationDivergenceCommit as Version;
        use but_workspace::branch::integrate_branch_upstream::InteractiveIntegrationStep as Step;
        let key = |c: &Version| {
            (c.change_id.clone()).unwrap_or_else(|| {
                but_core::commit::Headers::synthetic_change_id_from_commit_id(c.id).to_string()
            })
        };
        let same = |a: &Version, b: &Version| {
            key(a) == key(b)
                || (a.change_id.is_none()
                    && b.change_id.is_none()
                    && a.subject == b.subject
                    && a.author == b.author)
        };
        let divergence = &plan.divergence;
        let (remote, local) = (&divergence.upstream_only, &divergence.local_only);
        let versions = |of: &[Version], among: &[Version]| -> Vec<gix::ObjectId> {
            (of.iter())
                .filter(|c| among.iter().any(|other| same(c, other)))
                .map(|c| c.id)
                .collect()
        };
        let (older, rewritten) = (versions(remote, local), versions(local, remote));
        let upstream: Vec<gix::ObjectId> = remote.iter().map(|c| c.id).collect();
        incoming = (remote.iter())
            .filter(|c| !older.contains(&c.id))
            .map(key)
            .collect();
        let picked = |step: &Step, among: &[gix::ObjectId]| matches!(step, Step::Pick { commit_id } if among.contains(commit_id));
        let steps = std::mem::take(&mut plan.integration.steps);
        let (incoming, mut ours): (Vec<_>, Vec<_>) = (steps.into_iter())
            .filter(|step| !picked(step, &older))
            .partition(|step| picked(step, &upstream));
        let at = (ours.iter())
            .rposition(|step| picked(step, &rewritten))
            .map_or(0, |at| at + 1);
        ours.splice(at..at, incoming);
        plan.integration.steps = ours;
    }
    let result = but_api::branch::apply_branch_integration_with_perm(
        ctx,
        branch.as_ref(),
        plan.integration,
        dry_run,
        perm,
    )?;
    Ok((result, incoming))
}

#[derive(Debug)]
pub enum UpdateOutcome {
    /// Nothing it picks is behind the target, so nothing changed.
    UpToDate,
    /// It would have left these conflicted that aren't now, so nothing changed.
    WouldConflict(UpdateConflicts),
    Updated {
        /// Branches (full refs) left with conflicted commits they didn't have, each with
        /// how many.
        conflicted: Vec<(Option<super::FullName>, usize)>,
        /// Branches (full refs) that merged into the target, which the update removed.
        merged: Vec<super::FullName>,
        /// Checkouts whose uncommitted changes got conflict markers.
        marked: Vec<super::Checkout>,
        /// The linked worktrees whose own work it found merged, with nothing uncommitted: see
        /// [`super::worktrees::Heads::merged_with_own_work`].
        merged_worktrees: Vec<bstr::BString>,
    },
}

/// What an [`Update`] rebases, as `but pull --update` picks it.
pub use but_api::workspace::UpdateScope;

/// Rebase what `scope` picks onto the target as it is now. Doesn't fetch first; see
/// [`Fetch`]. Nothing behind, it does nothing, as `but pull` doesn't. A dry run goes first,
/// and when the rebase would leave anything conflicted that isn't now, it stops there, unless
/// that's what was `accepted`: a fetch since can bring more.
pub struct Update {
    pub scope: UpdateScope,
    pub accepted: Option<UpdateConflicts>,
}

impl Intent for Update {
    type Done = UpdateOutcome;

    fn apply(self, run: &mut Run) -> Result<UpdateOutcome> {
        let outcome = self.rebase(run)?;
        if let UpdateOutcome::Updated { .. } = outcome
            && let Err(err) = open(run.path()).and_then(|mut ctx| {
                but_api::workspace::workspace_prune_remotes(&mut ctx, Some("update".into()))
            })
        {
            tracing::warn!(
                ?err,
                "could not prune remote-tracking branches after updating"
            );
        }
        Ok(outcome)
    }

    fn kind(&self) -> OpKind {
        OpKind::Update
    }
}

impl Update {
    fn rebase(self, run: &mut Run) -> Result<UpdateOutcome> {
        run.locked(|ctx, perm| {
            // The engine updates nothing without HEAD's commit.
            super::ops::refuse_unborn(ctx)?;
            let info = but_api::legacy::workspace::head_info(ctx)?;
            let (behind, tip, base) = {
                let repo = ctx.repo.get()?;
                let meta = ctx.project_meta()?;
                // The engine reads the same ref, so without it the update could only fail.
                let Some(tip) = super::target_source(&repo, &meta)
                    .and_then(|source| super::ref_tip(&repo, source.as_ref()))
                else {
                    but_error::bail_precondition!(
                        "There's no target branch to update from: the project's page says what to do"
                    );
                };
                let base = meta.resolve_target_commit(&repo)?;
                let behind =
                    but_api::workspace::is_behind_target(&repo, &info, self.scope, tip, base)?;
                (behind, tip, base)
            };
            if !behind {
                return Ok(UpdateOutcome::UpToDate);
            }
            // The engine updates nothing while the main checkout is on no branch, and the
            // workspace's rebase would go on past what Git is partway through there.
            {
                let repo = ctx.repo.get()?;
                if self.scope.workspace() || repo.head()?.is_detached() {
                    super::ops::refuse_unfinished(&repo, true)?;
                }
            }
            // What the update measures merged branches from: the target's own commits since
            // where the workspace stood, and that one; and where each worktree was.
            let (main_line, heads) = {
                let repo = ctx.repo.get()?;
                let past = super::commits_past(&repo, tip, base);
                let mut main_line = super::first_parent_line(&repo, tip, &past);
                main_line.insert(super::CommitId(base));
                (main_line, super::worktrees::heads(&repo))
            };
            let preview = but_api::workspace::workspace_integrate_upstream_scoped_with_perm(
                ctx,
                &info,
                self.scope,
                DryRun::Yes,
                perm,
            )?;
            let found = UpdateConflicts {
                branches: newly_conflicted(&info, &preview.workspace_state.conflicted_commits),
                files: (preview.worktree_conflicts.iter())
                    .map(|path| path.to_str_lossy().into_owned())
                    .collect(),
            };
            if (!found.branches.is_empty() || !found.files.is_empty())
                && self.accepted.as_ref() != Some(&found)
            {
                return Ok(UpdateOutcome::WouldConflict(found));
            }
            let updated = but_api::workspace::workspace_integrate_upstream_scoped_with_perm(
                ctx,
                &info,
                self.scope,
                DryRun::No,
                perm,
            )?;
            let after = but_api::legacy::workspace::head_info(ctx)?;
            let names = |info: &but_workspace::RefInfo| -> Vec<super::FullName> {
                (info.lanes())
                    .flat_map(|lane| lane.segments)
                    .filter_map(|segment| Some(segment.ref_name()?.to_owned()))
                    .collect()
            };
            let remaining = names(&after);
            let merged: Vec<_> = (names(&info).into_iter())
                .filter(|name| !remaining.contains(name))
                .collect();
            Ok(UpdateOutcome::Updated {
                conflicted: newly_conflicted(&info, &updated.workspace_state.conflicted_commits),
                merged_worktrees: heads.merged_with_own_work(ctx, &merged, &main_line),
                merged,
                marked: marked(&updated.workspace_state.conflicted_checkouts),
            })
        })
    }
}

/// What [`Update`] would leave conflicted that isn't now.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateConflicts {
    /// Branches (full refs), each with how many of its commits.
    pub branches: Vec<(Option<super::FullName>, usize)>,
    /// Uncommitted files the target changed too, which get conflict markers.
    pub files: Vec<String>,
}

/// The branches (full refs, `None` for an unnamed one) in `info` with commits among
/// `conflicted` that aren't conflicted yet, each with how many.
pub(super) fn newly_conflicted(
    info: &but_workspace::RefInfo,
    conflicted: &[(gix::ObjectId, but_core::ChangeId)],
) -> Vec<(Option<super::FullName>, usize)> {
    // A commit made without a change ID gets one from its commit ID, as the rebase does.
    let newly = |commit: &&but_workspace::ref_info::LocalCommit| {
        let id = commit.inner.change_id();
        !commit.inner.has_conflicts && conflicted.iter().any(|(_, change)| *change == *id)
    };
    (info.lanes())
        .flat_map(|lane| lane.segments)
        .filter_map(|segment| {
            let count = segment.commits.iter().filter(newly).count();
            let name = segment.ref_name().map(ToOwned::to_owned);
            (count > 0).then_some((name, count))
        })
        .collect()
}

/// Fetch from the project's remotes. `false` when it has none to fetch from.
pub fn fetch(path: &Path) -> Result<bool> {
    let mut ctx = open(path)?;
    if ctx.repo.get()?.remote_names().is_empty() {
        return Ok(false);
    }
    but_api::workspace::workspace_fetch_from_remotes(&mut ctx, Some("fetch".into()))
        .map_err(remote_failure)?;
    Ok(true)
}

/// Fetch from the project's remotes as [`fetch()`] does. Done is its result, a failure
/// included, so the project page notes it as it does a background fetch's.
pub struct Fetch;

impl Intent for Fetch {
    type Done = Result<bool>;

    fn apply(self, run: &mut Run) -> Result<Result<bool>> {
        Ok(fetch(run.path()))
    }

    fn kind(&self) -> OpKind {
        OpKind::Fetch
    }
}

/// Put `branch`, or with `whole_stack` it and every branch below it, straight onto the target
/// and push the target, or with no upstream, just move it. Done is what that left for the
/// other branches.
pub struct MergeIntoTarget {
    pub branch: super::FullName,
    pub tip: CommitId,
    pub whole_stack: bool,
}

impl Intent for MergeIntoTarget {
    type Done = MergedIntoTarget;

    fn apply(self, run: &mut Run) -> Result<MergedIntoTarget> {
        // `branch_land` takes GitButler's lock itself, around its fetch and push, so it's
        // watched rather than locked.
        run.watched(|ctx| {
            let info = but_api::legacy::workspace::head_info(ctx)?;
            // A merge commit when the branch has diverged, as `but land` makes one without its
            // flags. Only at `tip`, the one the user was asked about: a push can't be undone,
            // so not of commits an agent added since.
            let merged = but_api::land::branch_land(
                ctx,
                self.branch.shorten().to_string(),
                false,
                false,
                self.whole_stack,
                Some(self.tip.0),
            )?;
            Ok(MergedIntoTarget {
                update_needed: merged.reconcile_skipped,
                conflicted: newly_conflicted(&info, &merged.workspace.conflicted_commits),
                marked: marked(&merged.workspace.conflicted_checkouts),
            })
        })
    }
}

/// What [`MergeIntoTarget`] left for the other branches.
pub struct MergedIntoTarget {
    /// They still need an update to sit on the moved target.
    pub update_needed: bool,
    /// Branches (full refs) the update after it left with conflicted commits they didn't
    /// have, each with how many.
    pub conflicted: Vec<(Option<super::FullName>, usize)>,
    /// Checkouts whose uncommitted changes the update gave conflict markers.
    pub marked: Vec<super::Checkout>,
}

fn marked(checkouts: &[but_rebase::graph_rebase::ConflictedCheckout]) -> Vec<super::Checkout> {
    (checkouts.iter())
        .map(|checkout| match checkout {
            but_rebase::graph_rebase::ConflictedCheckout::Head => super::Checkout::Main,
            but_rebase::graph_rebase::ConflictedCheckout::Worktree { name, .. } => {
                super::Checkout::Linked(name.clone())
            }
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::{
        ACTIVITY_DAYS, DAY, Update, UpdateOutcome, UpdateScope, day_of, day_start, overview,
        push_refusal, pushed_with, remote_failure,
    };
    use crate::backend::branches::ApplyBranch;
    use crate::backend::model::build::full;
    use crate::backend::ops::tests::{git, repo_with, target_origin_main};

    /// A commit on `origin/main` as a fetch brings it.
    fn new_on_target(path: &std::path::Path, message: &str) {
        let tip = git(
            path,
            &[
                "commit-tree",
                "origin/main^{tree}",
                "-p",
                "origin/main",
                "-m",
                message,
            ],
        );
        git(
            path,
            &["update-ref", "refs/remotes/origin/main", tip.trim()],
        );
    }

    /// An `agent` worktree started from `from` with a commit of its own, in a directory
    /// dropping the guard deletes.
    fn agent_worktree(path: &std::path::Path, from: &str) -> tempfile::TempDir {
        let outside = tempfile::tempdir().unwrap();
        let agent = outside.path().join("agent");
        let agent_dir = agent.to_str().unwrap();
        git(
            path,
            &["worktree", "add", "-q", "-b", "agent", agent_dir, from],
        );
        git(
            &agent,
            &["commit", "-q", "--allow-empty", "-m", "agent work"],
        );
        outside
    }

    fn update(path: &std::path::Path, scope: UpdateScope) -> UpdateOutcome {
        without_askpass();
        let update = Update {
            scope,
            accepted: None,
        };
        crate::backend::apply(path, update).unwrap().0
    }

    #[test]
    fn an_update_that_would_conflict_a_worktree_branch_names_it() {
        crate::backend::lane_tests::linked_workspace(|path| {
            let workspace = crate::backend::load_workspace(path, Default::default()).unwrap();
            let wt = &(workspace.worktrees.iter())
                .find(|wt| wt.name == "wt")
                .unwrap()
                .path;
            git(wt, &["checkout", "-q", "--detach", "main"]);
            std::fs::write(wt.join("file"), "target\n").unwrap();
            git(wt, &["commit", "-q", "-am", "target edit"]);
            git(wt, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
            git(wt, &["checkout", "-q", "wt"]);
            std::fs::write(wt.join("file"), "wt\n").unwrap();
            git(wt, &["commit", "-q", "-am", "wt edit"]);

            let outcome = update(path, UpdateScope::All);
            let UpdateOutcome::WouldConflict(found) = outcome else {
                panic!("{outcome:?}");
            };
            assert_eq!(
                found.branches,
                [(Some(full("refs/heads/wt")), 1)],
                "the update rebases wt with middle, and its edit of `file` meets the target's"
            );
        })
    }

    /// The update drops a merged worktree branch even when another worktree is on the target's
    /// commit with no commits of its own, which leaves the main checkout's branch there without
    /// a commit. Rebasing the merged branch with that branch would pick its first commit again
    /// onto the target, which has both commits' edits of `file`, and conflict.
    #[test]
    fn a_merged_worktree_branch_goes_without_conflicts_beside_a_worktree_on_the_target() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            target_origin_main(path);
            let ctx = crate::backend::open(path).unwrap();
            (ctx.db.get_cache_mut().unwrap())
                .worktree_meta_mut()
                .mark_adopted()
                .unwrap();
            drop(ctx);
            let outside = tempfile::tempdir().unwrap();
            let feature = outside.path().join("feature");
            let feature_dir = feature.to_str().unwrap();
            git(
                path,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feature",
                    feature_dir,
                    "main",
                ],
            );
            std::fs::write(feature.join("file"), "two\n").unwrap();
            git(&feature, &["commit", "-q", "-am", "two"]);
            std::fs::write(feature.join("file"), "three\n").unwrap();
            git(&feature, &["commit", "-q", "-am", "three"]);
            let idle = outside.path().join("idle");
            let idle_dir = idle.to_str().unwrap();
            git(
                path,
                &["worktree", "add", "-q", "-b", "idle", idle_dir, "main"],
            );
            new_on_target(path, "other");
            let merge = git(
                path,
                &[
                    "commit-tree",
                    "feature^{tree}",
                    "-p",
                    "origin/main",
                    "-p",
                    "feature",
                    "-m",
                    "merge feature",
                ],
            );
            git(
                path,
                &["update-ref", "refs/remotes/origin/main", merge.trim()],
            );

            let outcome = update(path, UpdateScope::All);
            let UpdateOutcome::Updated {
                conflicted, merged, ..
            } = outcome
            else {
                panic!("feature is merged, so nothing is left to conflict: {outcome:?}");
            };
            assert_eq!(conflicted, [], "the update left nothing conflicted");
            assert_eq!(
                merged,
                [full("refs/heads/feature")],
                "the update dropped feature as merged"
            );
        })
    }

    #[test]
    fn an_update_rebases_a_worktree_on_the_target_too() {
        crate::backend::lane_tests::linked_workspace(|path| {
            new_on_target(path, "new on target");
            update(path, UpdateScope::All);
            // As an agent starts one from the target as it was, the workspace up to date.
            let _agent = agent_worktree(path, "origin/main~");

            let workspace = crate::backend::load_workspace(path, Default::default()).unwrap();
            assert!(
                workspace.target.as_ref().is_some_and(|t| t.needs_update()),
                "only agent lacks the target's newest commit, which is still something to update"
            );
            update(path, UpdateScope::All);
            assert_eq!(
                git(path, &["rev-parse", "agent~"]),
                git(path, &["rev-parse", "origin/main"]),
                "agent's work now sits on the target's newest commit"
            );
        })
    }

    #[test]
    fn integrating_the_last_stack_checks_out_the_target() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            target_origin_main(path);
            for name in ["first", "second"] {
                git(path, &["checkout", "-q", "-b", name, "main"]);
                std::fs::write(path.join(name), "work\n").unwrap();
                git(path, &["add", name]);
                git(path, &["commit", "-q", "-m", name]);
            }
            git(path, &["checkout", "-q", "main"]);
            for name in ["first", "second"] {
                let apply = ApplyBranch {
                    branch: full(&format!("refs/heads/{name}")),
                    freeing: None,
                };
                crate::backend::apply(path, apply).unwrap();
            }
            let integrate = |branch: &str| {
                let merge = git(
                    path,
                    &[
                        "commit-tree",
                        "origin/main^{tree}",
                        "-p",
                        "origin/main",
                        "-p",
                        branch,
                        "-m",
                        "merge",
                    ],
                );
                git(
                    path,
                    &["update-ref", "refs/remotes/origin/main", merge.trim()],
                );
                update(path, UpdateScope::All);
                git(path, &["symbolic-ref", "HEAD"]).trim().to_owned()
            };

            assert_eq!(
                integrate("first"),
                "refs/heads/second",
                "second is checked out on its own once it's the only stack"
            );
            assert_eq!(
                integrate("second"),
                "refs/heads/main",
                "with nothing left in it, the workspace goes"
            );
        })
    }

    #[test]
    fn the_workspace_and_the_worktrees_update_on_their_own() {
        crate::backend::lane_tests::linked_workspace(|path| {
            let _agent = agent_worktree(path, "origin/main");
            let old = git(path, &["rev-parse", "origin/main"]);
            new_on_target(path, "new on target");
            let new = git(path, &["rev-parse", "origin/main"]);
            let behind = || {
                let workspace = crate::backend::load_workspace(path, Default::default()).unwrap();
                let target = workspace.target.expect("main is the target");
                (target.workspace_behind, target.worktrees_behind)
            };
            // `bottom` has one commit, on the target's commit it started from.
            let bases = || {
                let base = |branch: &str| git(path, &["rev-parse", &format!("{branch}~")]);
                (base("bottom"), base("agent"))
            };
            assert_eq!(behind(), (true, true), "both lack the new commit");

            update(path, UpdateScope::Worktrees);
            assert_eq!(
                bases(),
                (old, new.clone()),
                "only agent went onto the new commit"
            );
            assert_eq!(behind(), (true, false), "the workspace is left to update");

            update(path, UpdateScope::Workspace);
            assert_eq!(
                bases(),
                (new.clone(), new),
                "the stacks followed, agent where it was"
            );
            assert_eq!(behind(), (false, false), "nothing is left to update");
        })
    }

    #[test]
    fn updating_the_worktrees_leaves_a_checked_out_target_branch_alone() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = crate::backend::ops::tests::repo_with("one\n");
            let path = dir.path();
            crate::backend::ops::tests::target_origin_main(path);
            let ctx = crate::backend::open(path).unwrap();
            (ctx.db.get_cache_mut().unwrap())
                .worktree_meta_mut()
                .mark_adopted()
                .unwrap();
            drop(ctx);
            let _agent = agent_worktree(path, "main");
            let old = git(path, &["rev-parse", "main"]);
            new_on_target(path, "new on target");
            let new = git(path, &["rev-parse", "origin/main"]);

            update(path, UpdateScope::Worktrees);
            assert_eq!(
                git(path, &["rev-parse", "agent~"]),
                new,
                "agent's work went onto the new commit"
            );
            assert_eq!(
                git(path, &["rev-parse", "HEAD"]),
                old,
                "main, checked out here, is the workspace's to update"
            );
        })
    }

    fn needs_update(path: &std::path::Path) -> bool {
        let workspace = crate::backend::load_workspace(path, Default::default()).unwrap();
        workspace.target.expect("main is the target").needs_update()
    }

    #[test]
    fn an_update_with_nothing_behind_records_nothing() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = crate::backend::ops::tests::repo_with("one\n");
            let path = dir.path();
            crate::backend::ops::tests::target_origin_main(path);
            crate::backend::apply(path, crate::backend::ops::tests::branch_named("feature"))
                .unwrap();
            assert!(!needs_update(path), "nothing new on the target");

            let update = Update {
                scope: UpdateScope::All,
                accepted: None,
            };
            let (outcome, ran) = crate::backend::apply(path, update).unwrap();
            assert!(matches!(outcome, UpdateOutcome::UpToDate), "{outcome:?}");
            assert!(
                ran.recorded.is_none(),
                "no undo step for an update that did nothing"
            );
        })
    }

    #[test]
    fn an_update_on_a_detached_head_is_refused() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = crate::backend::ops::tests::repo_with("one\n");
            let path = dir.path();
            crate::backend::ops::tests::target_origin_main(path);
            new_on_target(path, "new on target");
            git(path, &["checkout", "-q", "--detach"]);

            let update = Update {
                scope: UpdateScope::All,
                accepted: None,
            };
            let refused = crate::backend::apply(path, update).unwrap_err();
            assert!(
                format!("{refused:#}").contains("No branch is checked out"),
                "says what to check out, not the engine's own words: {refused:#}"
            );
            assert_eq!(
                (refused.downcast_ref::<but_error::Context>()).map(|said| said.code),
                Some(but_error::Code::PreconditionFailed),
                "the user is the one to check out a branch, so it isn't reported as a bug"
            );
        })
    }

    #[test]
    fn an_update_without_a_commit_or_a_target_to_read_is_refused() {
        but_testsupport::isolated_app_data_dir(|| {
            let lost = repo_with("one\n");
            target_origin_main(lost.path());
            git(
                lost.path(),
                &["update-ref", "-d", "refs/remotes/origin/main"],
            );
            let orphan = repo_with("one\n");
            target_origin_main(orphan.path());
            new_on_target(orphan.path(), "new on target");
            git(orphan.path(), &["switch", "-q", "--orphan", "fresh"]);
            let unborn = tempfile::tempdir().unwrap();
            git(unborn.path(), &["init", "-q", "-b", "main"]);
            let untargeted = repo_with("one\n");
            for (path, says) in [
                (lost.path(), "no target branch"),
                (orphan.path(), "no commits yet"),
                (unborn.path(), "no commits yet"),
                (untargeted.path(), "no target branch"),
            ] {
                let update = Update {
                    scope: UpdateScope::All,
                    accepted: None,
                };
                let refused = crate::backend::apply(path, update).unwrap_err();
                assert!(
                    format!("{refused:#}").contains(says),
                    "says what's missing, not the engine's own words: {refused:#}"
                );
                assert_eq!(
                    (refused.downcast_ref::<but_error::Context>()).map(|said| said.code),
                    Some(but_error::Code::PreconditionFailed),
                    "the menu's Fetch and update reaches it, and it isn't a bug"
                );
            }
        })
    }

    #[test]
    fn a_local_target_behind_its_upstream_needs_an_update() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = crate::backend::ops::tests::repo_with("one\n");
            let path = dir.path();
            crate::backend::ops::tests::target_origin_main(path);
            crate::backend::apply(path, crate::backend::ops::tests::branch_named("feature"))
                .unwrap();
            let old = git(path, &["rev-parse", "main"]);
            new_on_target(path, "new on target");
            update(path, UpdateScope::All);
            assert!(!needs_update(path), "the workspace is on the new commit");

            git(path, &["update-ref", "refs/heads/main", old.trim()]);
            assert!(needs_update(path), "main can fast-forward to origin/main");

            update(path, UpdateScope::All);
            assert_eq!(
                git(path, &["rev-parse", "main"]),
                git(path, &["rev-parse", "origin/main"]),
                "the update fast-forwarded main"
            );
            assert!(!needs_update(path), "nothing is left to update");
        })
    }

    /// Pushes and the prune after an update go without the app's askpass broker, which a
    /// process can turn off only once.
    pub(in crate::backend) fn without_askpass() {
        static ASKPASS: std::sync::Once = std::sync::Once::new();
        ASKPASS.call_once(but_askpass::disable);
    }

    #[test]
    fn a_worktree_branch_pushes_the_stack_branches_it_rests_on() {
        without_askpass();
        crate::backend::lane_tests::linked_workspace(|path| {
            let remote = tempfile::tempdir().unwrap();
            git(remote.path(), &["init", "-q", "--bare"]);
            let url = remote.path().to_str().unwrap();
            git(path, &["remote", "set-url", "origin", url]);
            let info = but_api::legacy::workspace::head_info(&super::open(path).unwrap()).unwrap();
            let branch = gix::refs::FullName::try_from("refs/heads/wt").unwrap();
            let mut guarded: Vec<_> = pushed_with(&info, branch.as_ref())
                .filter_map(|segment| Some(format!("{}\n", segment.ref_name()?)))
                .collect();
            guarded.sort();

            super::push(path, &full("refs/heads/wt"), false, None, false).unwrap();

            let arrived = git(remote.path(), &["for-each-ref", "--format=%(refname)"]);
            assert_eq!(
                guarded.concat(),
                arrived,
                "the guards cover what the push sends"
            );
            // wt rests on middle, so the push takes middle and bottom along.
            snapbox::assert_data_eq!(
                arrived,
                snapbox::str![[r#"
refs/heads/bottom
refs/heads/middle
refs/heads/wt

"#]]
            );
        })
    }

    #[test]
    fn a_push_git_cant_deliver_is_the_users_to_sort_out() {
        without_askpass();
        crate::backend::lane_tests::linked_workspace(|path| {
            let nowhere = tempfile::tempdir().unwrap();
            let url = nowhere.path().join("moved.git");
            git(
                path,
                &["remote", "set-url", "origin", url.to_str().unwrap()],
            );

            let err = super::push(path, &full("refs/heads/wt"), false, None, false)
                .expect_err("there's no repository there");
            assert_eq!(
                err.downcast_ref::<but_error::Code>(),
                Some(&but_error::Code::PreconditionFailed),
                "Git couldn't reach the remote, which isn't a fault here: {err:#}"
            );
        })
    }

    #[test]
    fn a_worktree_started_on_the_workspace_commit_isnt_pushed() {
        without_askpass();
        crate::backend::lane_tests::linked_workspace(|path| {
            let remote = tempfile::tempdir().unwrap();
            git(remote.path(), &["init", "-q", "--bare"]);
            let url = remote.path().to_str().unwrap();
            git(path, &["remote", "set-url", "origin", url]);
            // As an agent makes one from the main checkout, on its `HEAD`, and one on that.
            let outside = tempfile::tempdir().unwrap();
            let at = |name: &str| outside.path().join(name);
            let on_head = at("on-head");
            let on_head_dir = on_head.to_str().unwrap();
            git(
                path,
                &["worktree", "add", "-q", "-b", "on-head", on_head_dir],
            );
            git(
                &on_head,
                &["commit", "-q", "--allow-empty", "-m", "on HEAD"],
            );
            let on_it = at("on-it");
            let on_it_dir = on_it.to_str().unwrap();
            git(
                path,
                &["worktree", "add", "-q", "-b", "on-it", on_it_dir, "on-head"],
            );
            git(&on_it, &["commit", "-q", "--allow-empty", "-m", "on it"]);

            let loaded = crate::backend::load_workspace(path, Default::default()).unwrap();
            for branch in ["refs/heads/on-head", "refs/heads/on-it"].map(full) {
                assert!(
                    (loaded.push_refused(&branch)).is_some_and(|why| why.contains("workspace")),
                    "{branch} isn't offered a push, as it would publish every applied branch"
                );
                let err = super::push(path, &branch, false, None, false)
                    .expect_err("nor does the push go ahead");
                assert!(
                    err.to_string().contains("GitButler's workspace commit"),
                    "{branch}: {err:#}"
                );
            }
            assert_eq!(
                git(remote.path(), &["for-each-ref"]),
                "",
                "nothing reached the remote"
            );
        })
    }

    #[test]
    fn a_day_goes_by_the_clock_here_on_that_day_not_today() {
        use chrono::TimeZone as _;
        // Half past every hour of 2026, both changes of clocks included where the clocks
        // change. Where they don't, as in UTC, it can't tell.
        let year = 1_767_225_600;
        let epoch = chrono::NaiveDate::default();
        for at in (0..365 * 24).map(|hour| year + hour * 3600 + 1800) {
            let here = chrono::Local.timestamp_opt(at, 0).unwrap().date_naive();
            assert_eq!(
                day_of(at),
                (here - epoch).num_days(),
                "{at} falls on {here} here, by that day's offset from UTC"
            );
        }
    }

    #[test]
    fn overview_follows_the_checkout_instead_of_the_remote_target() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("base\n");
            let path = dir.path();
            target_origin_main(path);
            new_on_target(path, "remote only");
            git(path, &["switch", "-q", "-c", "feature"]);
            std::fs::write(path.join("file"), "feature\n").unwrap();
            git(path, &["commit", "-qam", "local feature"]);

            let (commits, more) = super::overview_commits(path, None, 1).unwrap();
            assert_eq!(
                commits[0].title, "local feature",
                "the checkout is the overview's tip"
            );
            assert!(
                !commits[0].incoming,
                "a checked-out commit is already local"
            );
            assert!(more, "the base commit is on the next page");
            let (older, more) = super::overview_commits(path, Some(commits[0].id), 10).unwrap();
            assert_eq!(older[0].title, "first", "paging follows the local branch");
            assert!(!more, "the root ends the history");

            let query = super::PathQuery::Whole("file".into());
            let (changed, _) = super::overview_commits_changing(path, &query, None, 10).unwrap();
            assert_eq!(
                changed[0].id, commits[0].id,
                "path filtering uses the same branch"
            );
            let now = commits[0].time;
            let summed = overview(path, now)
                .unwrap()
                .expect("the checkout has commits");
            assert_eq!(
                summed.merges[0].id, commits[0].id,
                "activity follows the checkout too"
            );
            assert_eq!(
                summed.daily.iter().sum::<u32>(),
                2,
                "remote-only activity is excluded"
            );

            let feature = crate::backend::load_workspace(path, Default::default()).unwrap();
            git(path, &["switch", "-q", "-c", "same-tip"]);
            let renamed = crate::backend::load_workspace(path, Default::default()).unwrap();
            assert_eq!(
                feature.head_id, renamed.head_id,
                "switching needn't move the commit"
            );
            assert_ne!(
                feature.head, renamed.head,
                "the overview's reload key still changes"
            );
            assert_eq!(
                renamed.overview_name().as_deref(),
                Some("same-tip"),
                "the label follows HEAD"
            );

            // Switching to another branch, or detaching HEAD, reads its own history.
            git(path, &["switch", "-q", "main"]);
            let (main, _) = super::overview_commits(path, None, 10).unwrap();
            assert_eq!(
                main.len(),
                1,
                "main hasn't fetched the remote-only commit into itself"
            );
            assert_eq!(main[0].title, "first", "the local target's tip is shown");
            git(path, &["checkout", "-q", "--detach", "feature"]);
            let (detached, _) = super::overview_commits(path, None, 10).unwrap();
            assert_eq!(
                detached[0].id, commits[0].id,
                "detached HEAD keeps its local history"
            );
            let workspace = crate::backend::load_workspace(path, Default::default()).unwrap();
            assert_eq!(workspace.head, None, "detached HEAD has no branch name");
            assert_eq!(
                workspace.head_id,
                Some(commits[0].id),
                "its tip still invalidates the overview"
            );
            assert_eq!(
                workspace.overview_name().as_deref(),
                Some(format!("HEAD ({})", commits[0].id.short()).as_str()),
                "detached history is named by its commit"
            );

            // Incoming updates still belong to the configured integration target.
            let ctx = crate::backend::open(path).unwrap();
            let incoming = super::incoming(&ctx, &Default::default(), 10).unwrap();
            assert_eq!(
                incoming[0].title, "remote only",
                "overview doesn't change pull's source"
            );
        });
    }

    #[test]
    fn overview_reads_a_checkout_without_a_target_or_remote() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("local\n");
            let path = dir.path();
            let (commits, more) = super::overview_commits(path, None, 10).unwrap();
            assert_eq!(
                commits.len(),
                1,
                "local history needs no target configuration"
            );
            assert!(!more, "the only commit is the root");
            assert!(
                overview(path, commits[0].time).unwrap().is_some(),
                "local activity is available"
            );

            git(path, &["switch", "-q", "--orphan", "empty"]);
            let (commits, more) = super::overview_commits(path, None, 10).unwrap();
            assert!(
                commits.is_empty() && !more,
                "an unborn branch has no history"
            );
            assert!(
                overview(path, 2_000_000_000).unwrap().is_none(),
                "an unborn branch has no activity"
            );
        });
    }

    #[test]
    fn overview_keeps_the_target_for_a_managed_workspace() {
        crate::backend::lane_tests::linked_workspace(|path| {
            new_on_target(path, "remote update");
            let workspace = crate::backend::load_workspace(path, Default::default()).unwrap();
            assert!(
                workspace.managed,
                "several applied branches use the integration ref"
            );
            assert_eq!(
                workspace.overview_name().as_deref(),
                Some("origin/main"),
                "the integration ref isn't a business branch"
            );
            let (commits, _) = super::overview_commits(path, None, 10).unwrap();
            assert_eq!(
                commits[0].title, "remote update",
                "managed mode retains the target overview"
            );
            assert!(commits[0].incoming, "the update isn't applied yet");
            let summed = overview(path, commits[0].time)
                .unwrap()
                .expect("the target exists");
            assert_eq!(
                summed.merges[0].id, commits[0].id,
                "managed activity uses the same target"
            );
        });
    }

    #[test]
    fn overview_keeps_merged_review_details_on_local_commits() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("base\n");
            let path = dir.path();
            target_origin_main(path);
            git(
                path,
                &[
                    "remote",
                    "set-url",
                    "origin",
                    "https://github.com/example/repo.git",
                ],
            );
            git(
                path,
                &["commit", "-q", "--allow-empty", "-m", "Local work (#42)"],
            );
            let (commits, _) = super::overview_commits(path, None, 10).unwrap();
            let review = commits[0]
                .review
                .as_ref()
                .expect("the local message names a merged review");
            assert_eq!(review.number, 42, "the review is retained on local history");
            assert_eq!(
                review.title, "Local work",
                "the list keeps the review's title"
            );
            assert_eq!(
                review.url.as_deref(),
                Some("https://github.com/example/repo/pull/42"),
                "the review link remains available"
            );
            assert_eq!(
                review.state,
                crate::backend::ReviewState::Merged,
                "the commit has already landed"
            );
        });
    }

    #[test]
    fn a_commit_dated_before_the_window_does_not_end_it() {
        but_testsupport::isolated_app_data_dir(|| {
            use std::process::Command;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            let git = |args: &[&str], at: i64| {
                let date = format!("@{at} +0000");
                let out = Command::new("git")
                    .current_dir(path)
                    .args(["-c", "commit.gpgsign=false", "-c", "user.name=Ann"])
                    .args(["-c", "user.email=ann@example.com"])
                    .args(args)
                    .env("GIT_AUTHOR_DATE", &date)
                    .env("GIT_COMMITTER_DATE", &date)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "git {args:?}: {out:?}");
            };
            let now = 2_000_000_000;
            let commit = |at: i64| git(&["commit", "-q", "--allow-empty", "-m", "c"], at);
            git(&["init", "-q", "-b", "main"], now);
            commit(now - 40 * DAY);
            commit(now - 20 * DAY);
            git(&["checkout", "-q", "-b", "side"], now - 10 * DAY);
            commit(now - 10 * DAY);
            git(&["checkout", "-q", "main"], now - 10 * DAY);
            // Merged by a test's fixed clock, after the one 20 days ago.
            git(&["merge", "-q", "--no-ff", "-m", "merge side", "side"], 100);
            commit(now - 5 * DAY);

            crate::backend::settings::set_target(path, &full("refs/heads/main")).unwrap();
            let summed = overview(path, now).unwrap().expect("a target");
            let counted: Vec<(usize, u32)> = (summed.daily.iter().copied().enumerate())
                .filter(|(_, n)| *n > 0)
                .collect();
            assert_eq!(
                counted,
                [(ACTIVITY_DAYS - 21, 1), (ACTIVITY_DAYS - 6, 2)],
                "the walk goes on past the merge dated 1970, which counts on the day the one \
                 after it merged, and stops before the commit from before the window"
            );
            let merge = &summed.merges[1];
            assert_eq!(
                (merge.title.as_str(), merge.commits, merge.took),
                ("merge side", 1, None),
                "the merge dated 1970 keeps what it brought, and took no time it can say"
            );
        })
    }

    #[test]
    fn sums_up_the_target_by_day_and_author() {
        but_testsupport::isolated_app_data_dir(|| {
            use std::process::Command;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            let git = |args: &[&str], at: i64| {
                let date = format!("@{at} +0000");
                let out = Command::new("git")
                    .current_dir(path)
                    .args(["-c", "commit.gpgsign=false"])
                    .args(args)
                    .env("GIT_AUTHOR_DATE", &date)
                    .env("GIT_COMMITTER_DATE", &date)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "git {args:?}: {out:?}");
            };
            // Three in the morning here, so the merges of the hours before fall on the day
            // before, wherever the clock is set.
            let now = day_start(day_of(2_000_000_000)) + 3 * 60 * 60;
            git(&["init", "-q", "-b", "main"], now);
            let commit = |who: &str, at: i64| {
                let author = format!("{who} <{}@example.com>", who.to_lowercase());
                let message = format!("by {who}");
                git(&["config", "user.name", who], at);
                git(
                    &[
                        "config",
                        "user.email",
                        &format!("{}@example.com", who.to_lowercase()),
                    ],
                    at,
                );
                git(
                    &[
                        "commit",
                        "-q",
                        "--allow-empty",
                        "--author",
                        &author,
                        "-m",
                        &message,
                    ],
                    at,
                );
            };
            commit("Old", now - 40 * DAY);
            std::fs::write(path.join("notes.txt"), "not it").unwrap();
            std::fs::write(path.join("README.md"), "# Hello\n").unwrap();
            git(&["add", "."], now - 3 * DAY);
            commit("Ann", now - 3 * DAY);
            commit("Bob", now - 2 * DAY);
            git(&["checkout", "-q", "-b", "side"], now - DAY);
            commit("Cat", now - DAY);
            git(&["checkout", "-q", "main"], now - DAY / 2);
            git(
                &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
                now - DAY / 2,
            );
            // Built on the branch merged before, so it holds Cat's commit too.
            git(&["checkout", "-q", "-b", "later", "side"], now - DAY / 3);
            std::fs::create_dir_all(path.join("crates/but/src")).unwrap();
            std::fs::create_dir_all(path.join("docs")).unwrap();
            std::fs::write(path.join("crates/but/src/lib.rs"), "").unwrap();
            std::fs::write(path.join("docs/guide.md"), "").unwrap();
            git(&["add", "."], now - DAY / 3);
            commit("Dan", now - DAY / 3);
            commit("Dan", now - DAY / 3);
            git(&["checkout", "-q", "main"], now - DAY / 4);
            git(
                &["merge", "-q", "--no-ff", "-m", "merge later", "later"],
                now - DAY / 4,
            );
            commit("Ann", now - 60);

            crate::backend::settings::set_target(path, &full("refs/heads/main")).unwrap();
            let summed = overview(path, now).unwrap().expect("a target");
            assert_eq!(summed.daily.len(), ACTIVITY_DAYS, "a bar a day");
            assert_eq!(
                summed.daily.iter().sum::<u32>(),
                5,
                "the target's own line, as its history lists it: each merge once, not the commits \
                 they brought, and not the commit from before the window"
            );
            assert_eq!(summed.daily[ACTIVITY_DAYS - 1], 1, "the last day is today");
            let people: Vec<(&str, &str, u32)> = (summed.people.iter())
                .map(|p| (p.name.as_str(), p.email.as_str(), p.daily.iter().sum()))
                .collect();
            assert_eq!(
                people,
                [
                    ("Ann", "ann@example.com", 2),
                    ("Dan", "dan@example.com", 1),
                    ("Cat", "cat@example.com", 1),
                    ("Bob", "bob@example.com", 1),
                ],
                "most merges first, the merged branches' authors too and the merge commits left \
                 out; Dan's two commits merged in one merge commit, once"
            );
            let repo = gix::open(path).unwrap();
            let merged_by = |name: &str| {
                let person = summed.people.iter().find(|p| p.name == name).unwrap();
                person.merged.clone()
            };
            let main = |back: usize| {
                let at = repo.rev_parse_single(format!("main~{back}").as_str());
                [super::CommitId(at.unwrap().detach())].into()
            };
            assert_eq!(
                merged_by("Cat"),
                main(2),
                "the first merge merged Cat's commit, which the target's own line lists in its \
                 place, and the later merge, whose branch holds it too, didn't merge it again"
            );
            assert_eq!(merged_by("Dan"), main(1), "the later merge merged Dan's");
            let merges: Vec<(&str, u32, Vec<&str>)> = (summed.merges.iter())
                .map(|l| {
                    (
                        l.title.as_str(),
                        l.commits,
                        l.areas.iter().map(String::as_str).collect(),
                    )
                })
                .collect();
            assert_eq!(
                merges,
                [
                    ("by Ann", 1, vec![]),
                    ("merge later", 2, vec!["crates/but", "docs"]),
                    ("merge side", 1, vec![]),
                    ("by Bob", 1, vec![]),
                    ("by Ann", 1, vec!["Top level"]),
                ],
                "newest first, each with the commits it brought and where it changed things: the \
                 first two folders of a file, its folder when one deep, the top level for one there"
            );
        })
    }

    #[test]
    fn people_are_named_as_the_mailmap_has_them() {
        but_testsupport::isolated_app_data_dir(|| {
            use crate::backend::ops::tests::{git, repo_with};
            let dir = repo_with("one\n");
            let path = dir.path();
            for (email, message) in [("ama@gmail.com", "home"), ("ama@acme.io", "work")] {
                let author = format!("--author=Ama Silva <{email}>");
                git(path, &["commit", "--allow-empty", &author, "-qm", message]);
            }
            std::fs::write(path.join(".mailmap"), "<ama@acme.io> <ama@gmail.com>\n").unwrap();

            crate::backend::settings::set_target(path, &full("refs/heads/main")).unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let summed = overview(path, now).unwrap().expect("a target");
            let people: Vec<(&str, u32)> = (summed.people.iter())
                .map(|p| (p.email.as_str(), p.daily.iter().sum()))
                .collect();
            assert_eq!(
                people,
                [("ama@acme.io", 2), ("t@example.com", 1)],
                "one person with a work and a personal email counts once, as `git shortlog` does"
            );
        })
    }

    #[test]
    fn what_the_user_fixes_is_a_refusal_that_says_how() {
        use but_error::{AnyhowContextExt as _, Code};
        let git_said = |stderr: &str| {
            anyhow::anyhow!("git command exited with non-zero exit code 128:\n\nSTDERR:\n{stderr}")
        };
        for (err, says) in [
            (
                git_said(
                    "fatal: destination path 'repo' already exists and is not an empty directory.",
                ),
                "There's a folder with that name there already",
            ),
            (
                anyhow::anyhow!(
                    "git requires authorization credentials but none were provided: prompt was \
                     \"Username for 'https://github.com': \""
                ),
                "The remote asked for a username and password",
            ),
            (
                anyhow::anyhow!("failed to execute git command: No such file or directory")
                    .context("backend error"),
                "GitButler couldn't run Git",
            ),
        ] {
            let err = remote_failure(err);
            assert_eq!(
                err.custom_context().map(|said| said.code),
                Some(Code::PreconditionFailed),
                "not a fault to report: {err:#}"
            );
            let shown = crate::backend::failure_detail(&err);
            assert!(shown.starts_with(says), "the card says what to do: {shown}");
        }
        let own = remote_failure(git_said(
            "error: cannot lock ref 'refs/remotes/origin/main'",
        ));
        assert_eq!(
            own.custom_context().map(|said| said.code),
            None,
            "a failure nothing here explains stays one to report"
        );
    }

    #[test]
    fn a_refused_push_keeps_only_what_the_remote_said() {
        use but_error::Code;
        let refused = |stderr: &str| {
            anyhow::anyhow!("git command exited with non-zero exit code 1:\n\nSTDERR:\n{stderr}")
                .context(Code::GitForcePushProtection)
        };
        let protected = refused(
            "remote: error: GH006: Protected branch update failed for refs/heads/main.\n\
             remote: \n ! [remote rejected] main -> main (protected branch hook declined)",
        );
        assert_eq!(
            push_refusal(&protected).as_deref(),
            Some("error: GH006: Protected branch update failed for refs/heads/main."),
            "the remote's own words, blank lines dropped"
        );
        assert_eq!(
            push_refusal(&remote_failure(protected)).as_deref(),
            Some("error: GH006: Protected branch update failed for refs/heads/main."),
            "a refusal that says what it is keeps that past the remote's other failures"
        );
        let stale = refused(" ! [rejected] main -> main (stale info)");
        assert_eq!(
            push_refusal(&stale).as_deref(),
            Some(""),
            "nothing from the remote: someone pushed since the last fetch"
        );
        let other = anyhow::anyhow!("failed to connect");
        assert_eq!(push_refusal(&other), None, "not protection at all");
    }

    #[test]
    fn the_commits_that_changed_a_path_are_found_by_whole_path_or_letters() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            git(path, &["init", "-q", "-b", "main"]);
            git(path, &["config", "user.name", "Ann"]);
            git(path, &["config", "user.email", "ann@example.com"]);
            git(path, &["config", "commit.gpgsign", "false"]);
            let commit = |file: &str, message: &str| {
                let file = path.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, message).unwrap();
                git(path, &["add", "."]);
                git(path, &["commit", "-q", "-m", message]);
            };
            commit("src/app.rs", "add app");
            commit("README.md", "add readme");
            commit("src/app.rs", "change app");
            commit("docs/README.md", "add docs");
            git(path, &["checkout", "-q", "-b", "side"]);
            commit("src/app.rs", "change app on side");
            git(path, &["checkout", "-q", "main"]);
            git(
                path,
                &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
            );
            git(path, &["rm", "-q", "src/app.rs"]);
            git(path, &["commit", "-q", "-m", "delete app"]);
            commit("README.md", "change readme");
            crate::backend::settings::set_target(path, &full("refs/heads/main")).unwrap();

            let titles = |commits: &[super::TargetCommit]| -> Vec<String> {
                commits.iter().map(|c| c.title.clone()).collect()
            };
            let whole = |path: &str| super::PathQuery::Whole(path.into());
            for (query, expected, why) in [
                (
                    whole("src/app.rs"),
                    &["delete app", "merge side", "change app", "add app"][..],
                    "a file gone from the tip still has its history, and a merge stands for what \
                     it brought in along the target's own line",
                ),
                (
                    whole("README.md"),
                    &["change readme", "add readme"][..],
                    "a whole path leaves out a file of that name in a folder",
                ),
                (
                    whole("docs"),
                    &["add docs"][..],
                    "a folder, by its whole path",
                ),
                (
                    super::PathQuery::Letters("ReadMe".to_owned()),
                    &["change readme", "add docs", "add readme"][..],
                    "letters find it anywhere, in any case",
                ),
                (
                    whole("app"),
                    &[][..],
                    "a whole path doesn't match part of a name",
                ),
            ] {
                let (commits, more) =
                    super::overview_commits_changing(path, &query, None, 10).unwrap();
                assert_eq!(titles(&commits), expected, "{query:?}: {why}");
                assert!(!more, "{query:?}: ten is more than it finds");
            }

            let app = whole("src/app.rs");
            let (first, more) = super::overview_commits_changing(path, &app, None, 2).unwrap();
            assert_eq!(titles(&first), ["delete app", "merge side"]);
            assert!(more, "older commits changed it too");
            let after = first.last().map(|c| c.id);
            let (rest, more) = super::overview_commits_changing(path, &app, after, 2).unwrap();
            assert_eq!(
                titles(&rest),
                ["change app", "add app"],
                "the next page goes on below the last one found"
            );
            assert!(!more, "those were the last that changed it");

            let invalid = bstr::BStr::new(b"src/\xff.rs");
            assert!(
                !whole("src/\u{fffd}.rs").names(invalid),
                "a name that only reads the same once decoded is another file"
            );
        });
    }
}
