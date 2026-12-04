//! The Branches page's overview, beside the list until a branch is opened: the work under way
//! in the branches the filters keep, over the last activity they pick or the last 30 days,
//! counting only the commits of the person picked, if one is. What merged is on the project's
//! page.

use std::collections::HashSet;

use gpui::{AnyElement, Context, Div, div, prelude::*};

use super::{Branches, Recency, email_of, title};
use crate::backend::ReviewState;
use crate::backend::branches::OtherBranch;
use crate::backend::upstream::{self, ACTIVITY_DAYS};
use crate::detail::Detail;
use crate::detail::panes::{and_more, clear_button, grouped, overview_page, overview_sections};
use crate::detail::upstream::noon;
use crate::state::{BranchStatus, ProjectId, Selection};
use crate::theme::Theme;
use crate::ui::Text;
use crate::ui::person::author_avatar;
use crate::ui::{
    Icon, RankColumn, activity_chart, dp, faint, more_item, plural, rank_bar, rank_caption,
    rank_figure, rank_heading, rank_row, review, row_divider, v_flex,
};

/// How many of the busiest branches are listed as cooking.
const LANES: usize = 5;
/// How many of those who wrote the most are listed, until Show all.
const PEOPLE_SHOWN: usize = 5;
/// How many of the others that went quiet are listed.
const QUIET_SHOWN: usize = 5;
/// How many days without a commit make a branch quiet.
const QUIET_DAYS: i64 = 7;

/// A branch with commits on the days summed up.
struct Lane<'a> {
    branch: &'a OtherBranch,
    /// Its commits on each of the activity's days, oldest first.
    daily: Vec<u32>,
    /// Its commits on the days summed up.
    n: usize,
    /// The day of its newest commit, whenever that was.
    latest: i64,
    /// Whose those commits are, by where they are in its `people`, most first.
    people: Vec<usize>,
}

struct Summary<'a> {
    commits: usize,
    people: usize,
    /// How many of the lanes' branches had their first commit on the days summed up.
    started: usize,
    /// Every branch with commits then, the busiest first.
    lanes: Vec<Lane<'a>>,
}

/// The `kept` branches summed up from day `since` to `today`, counting only `who`'s commits
/// when there's someone; their lanes keep the activity's last 30 days.
fn sum_up<'a>(kept: &[&'a OtherBranch], who: Option<&str>, since: i64, today: i64) -> Summary<'a> {
    let first_day = today - (ACTIVITY_DAYS as i64 - 1);
    let summed = |day: i64| day >= since;
    let mut summary = Summary {
        commits: 0,
        people: 0,
        started: 0,
        lanes: Vec::new(),
    };
    let mut people = HashSet::new();
    for &branch in kept {
        let mut lane = Lane {
            branch,
            daily: vec![0; ACTIVITY_DAYS],
            n: 0,
            latest: i64::MIN,
            people: Vec::new(),
        };
        let mut theirs = vec![0; branch.people.len()];
        for commit in &branch.commits {
            // A clock ahead of this one counts as today.
            let day = commit.day.min(today);
            let Some(person) = branch.people.get(commit.person) else {
                continue;
            };
            if who.is_some_and(|who| person != who) {
                continue;
            }
            lane.latest = lane.latest.max(day);
            if let Some(n) =
                (usize::try_from(day - first_day).ok()).and_then(|at| lane.daily.get_mut(at))
            {
                *n += 1;
            }
            if summed(day) {
                lane.n += 1;
                if let Some(n) = theirs.get_mut(commit.person) {
                    *n += 1;
                }
                people.insert(person);
            }
        }
        if lane.n == 0 {
            continue;
        }
        summary.commits += lane.n;
        let born = (branch.commits.iter())
            .map(|commit| commit.day.min(today))
            .min();
        summary.started += usize::from(born.is_some_and(summed));
        let mut ranked: Vec<_> = (theirs.iter().enumerate())
            .filter(|(_, n)| **n > 0)
            .collect();
        ranked.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        lane.people = ranked.into_iter().map(|(p, _)| p).collect();
        summary.lanes.push(lane);
    }
    summary
        .lanes
        .sort_by(|a, b| b.n.cmp(&a.n).then(b.latest.cmp(&a.latest)));
    summary.people = people.len();
    summary
}

impl Detail {
    /// Beside the list until a branch is opened, as the project's Shipped page has it: how much
    /// moved, and how busy it's been, then who wrote it beside the branches by their pull
    /// request, those still cooking, with a commit in the last week, the busiest first, and
    /// those that went quiet since. Clicking a person or a kind of pull request filters the
    /// list; clicking a branch opens it.
    pub(in crate::detail) fn render_branches_overview(
        &self,
        project: &ProjectId,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(branches) = self.branches_for(project) else {
            return div().flex_1().into_any_element();
        };
        let today = upstream::day_of(crate::ui::now());
        // The applied ones too, as the filters keep them, as they're under way as much.
        let shown = self.kept_in(branches, &branches.list, None, cx).into_iter();
        let applied = (self.kept_in(branches, &branches.applied, None, cx)).into_iter();
        let kept: Vec<&OtherBranch> = (shown.filter_map(|ix| branches.list.get(ix)))
            .chain(applied.filter_map(|ix| branches.applied.get(ix)))
            .collect();
        let since = branches.recency.since(today);
        let summary = sum_up(&kept, branches.who.as_deref(), since, today);
        // Each branch that moved is still cooking, with a commit in the last week, or has
        // gone quiet since; one whose pull request merged or closed is done, not quiet.
        let (cooking, quiet): (Vec<&Lane>, Vec<&Lane>) =
            (summary.lanes.iter()).partition(|lane| today - lane.latest < QUIET_DAYS);
        let quiet: Vec<&Lane> = (quiet.into_iter())
            .filter(|lane| {
                let review = lane.branch.review.as_ref();
                review.is_none_or(|r| matches!(r.state, ReviewState::Open | ReviewState::Draft))
            })
            .collect();
        let narrowed = self.menu_narrows(branches, cx)
            || !self.branch_filter.read(cx).text().trim().is_empty();
        let nothing = match (kept.is_empty() && narrowed, summary.lanes.is_empty()) {
            (true, _) => "The filters hide every branch".to_owned(),
            (false, true) => match branches.recency.days() {
                1 => "No commits today".to_owned(),
                days => format!("No commits in the last {days} days"),
            },
            (false, false) => "No commits in the last week".to_owned(),
        };
        let sections = [
            self.cooking(branches, &cooking, today, theme, cx),
            self.gone_quiet(branches, &quiet, today, theme, cx),
        ];
        overview_page(
            "branches-overview",
            // One column, its blocks a gap apart, as Shipped's.
            v_flex()
                .w_full()
                .p(dp(24.))
                .gap(dp(10.))
                .when(!summary.lanes.is_empty(), |el| {
                    el.child(headline(&summary, branches, theme))
                })
                .child(self.branch_activity(branches, &summary, today, theme, cx))
                .when(summary.lanes.is_empty(), |el| {
                    el.child(faint(nothing.clone(), theme).py(dp(8.)))
                })
                .child(row_divider(theme))
                .child(
                    overview_sections([
                        (self.branch_people_ranked(branches, theme, cx), 300.),
                        (self.pull_requests(&summary, theme, cx), 300.),
                    ])
                    .gap_x(dp(24.))
                    .gap_y(dp(10.)),
                )
                .children(
                    sections
                        .into_iter()
                        .flatten()
                        .flat_map(|section| [row_divider(theme).into_any_element(), section]),
                ),
        )
        .into_any_element()
    }

    /// How busy the branches the filters keep have been, a bar a day; the days the list keeps,
    /// when it keeps only today's or the last week's, picked, with Clear to keep any.
    fn branch_activity(
        &self,
        branches: &Branches,
        summary: &Summary,
        today: i64,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut daily = vec![0u32; ACTIVITY_DAYS];
        for lane in &summary.lanes {
            for (day, n) in daily.iter_mut().zip(&lane.daily) {
                *day += n;
            }
        }
        let first_day = today - (ACTIVITY_DAYS as i64 - 1);
        let week: u32 = daily.iter().rev().take(7).sum();
        let picked = match branches.recency {
            Recency::Today | Recency::Week => branches.recency.days() as usize,
            Recency::Any | Recency::Month => 0,
        };
        let caption = match branches.recency {
            Recency::Today => plural(daily.last().copied().unwrap_or(0) as usize, "commit"),
            _ => format!("{week} in the last 7 days"),
        };
        let label = |ix: usize| {
            let said = match daily.get(ix).copied().unwrap_or(0) {
                0 => "quiet".to_owned(),
                n => plural(n as usize, "commit"),
            };
            let day = crate::ui::local_weekday(noon(first_day + ix as i64));
            format!("{day} · {said}")
        };
        activity_chart(daily.clone(), caption)
            .day_label(label)
            .picked((ACTIVITY_DAYS - picked)..ACTIVITY_DAYS)
            .on_clear(cx.listener(|this, _, _, cx| this.filter_recency(Recency::Any, cx)))
            .build(theme)
            .into_any_element()
    }

    /// Who wrote the branches the filters keep, most first, each with a bar of how many.
    /// Clicking one lists only theirs, shown as a selection; Clear lets go of them.
    fn branch_people_ranked(
        &self,
        branches: &Branches,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let people = self.branch_people(branches, cx);
        let who = branches.who.as_ref();
        if people.is_empty() && who.is_none() {
            return None;
        }
        let open = branches.people_open;
        let (most, total) = (people.first().map_or(1, |p| p.2.max(1)), people.len());
        // The one picked stays listed, however few they have.
        let listed = |ix: usize, name: &String| open || ix < PEOPLE_SHOWN || who == Some(name);
        let rows =
            (people.into_iter().enumerate())
                .filter(|(ix, (name, ..))| listed(*ix, name))
                .map(|(ix, (name, email, n))| {
                    let on = who == Some(&name);
                    rank_row(("branch-person", ix), name.clone())
                        .lead(author_avatar(&name, &email, 16., theme))
                        .selected(on, false)
                        .end(rank_bar(n as f32 / most as f32 * 100., false, theme))
                        .end(rank_figure(n.to_string(), RankColumn::Count, false, theme))
                        .build(theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter_person(Some(name.clone()), cx)
                        }))
                });
        let detail = match who {
            Some(_) => clear_button("branch-people-clear")
                .on_click(cx.listener(|this, _, _, cx| this.filter_person(None, cx)))
                .into_any_element(),
            None => rank_caption("branches", RankColumn::Count, theme).into_any_element(),
        };
        let more = (total > PEOPLE_SHOWN || open).then(|| {
            let label = match open {
                true => "Show fewer".to_owned(),
                false => format!("Show all {}", grouped(total)),
            };
            more_item("branch-people-more", label, open, theme)
                .build(theme)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(branches) = this.page_branches_mut() {
                        branches.people_open = !branches.people_open;
                    }
                    cx.notify();
                }))
        });
        Some(
            v_flex()
                .child(rank_heading("People", [detail], theme))
                .children(rows)
                .children(more)
                .into_any_element(),
        )
    }

    /// The branches that moved by their pull request, each kind with a bar of its share.
    /// Clicking one lists only those; Clear goes back to all in progress.
    fn pull_requests(
        &self,
        summary: &Summary,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let status = self.store.read(cx).prefs.branches_status;
        let kinds = [
            (Some(ReviewState::Open), BranchStatus::Open),
            (Some(ReviewState::Draft), BranchStatus::Draft),
            (None, BranchStatus::NoPullRequest),
            (Some(ReviewState::Closed), BranchStatus::Closed),
        ];
        let counts: Vec<_> = (kinds.into_iter())
            .map(|(kind, status)| {
                let n = (summary.lanes.iter())
                    .filter(|lane| lane.branch.review.as_ref().map(|r| r.state) == kind)
                    .count();
                (kind, status, n)
            })
            .filter(|(.., n)| *n > 0)
            .collect();
        if counts.is_empty() {
            return None;
        }
        let most = counts.iter().map(|(.., n)| *n).max().unwrap_or(1).max(1);
        let rows = (counts.into_iter().enumerate()).map(|(ix, (kind, picks, n))| {
            let (glyph, color, said) = match kind {
                Some(state) => {
                    let (glyph, color) = review::state_glyph(state, theme);
                    (glyph, color, review::state_label(state).to_owned())
                }
                None => (
                    Icon::Branch,
                    theme.muted_foreground,
                    "No pull request".to_owned(),
                ),
            };
            rank_row(("branch-kind", ix), said)
                .icon_ink(glyph, color)
                .selected(status == picks, false)
                .end(rank_bar(n as f32 / most as f32 * 100., false, theme))
                .end(rank_figure(n.to_string(), RankColumn::Count, false, theme))
                .build(theme)
                .on_click(cx.listener(move |this, _, _, cx| this.filter_status(picks, cx)))
        });
        let detail = match status {
            BranchStatus::NotMerged => {
                rank_caption("branches", RankColumn::Count, theme).into_any_element()
            }
            _ => clear_button("branch-kinds-clear")
                .on_click(
                    cx.listener(|this, _, _, cx| this.filter_status(BranchStatus::NotMerged, cx)),
                )
                .into_any_element(),
        };
        Some(
            v_flex()
                .child(rank_heading("Pull requests", [detail], theme))
                .children(rows)
                .into_any_element(),
        )
    }

    /// The busiest of the branches with a commit in the last week: who wrote them, how many
    /// commits, and how long since the last.
    fn cooking(
        &self,
        branches: &Branches,
        lanes: &[&Lane],
        today: i64,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        lanes.first()?;
        let rows = (lanes.iter().take(LANES).enumerate()).map(|(ix, lane)| {
            branch_rank_row(("cooking", ix), lane, branches, lane.n, today, theme, cx)
        });
        Some(
            v_flex()
                .child(rank_heading(
                    "Cooking",
                    [
                        rank_caption("commits", RankColumn::Count, theme).into_any_element(),
                        rank_caption("last", RankColumn::Time, theme).into_any_element(),
                    ],
                    theme,
                ))
                .children(rows)
                .into_any_element(),
        )
    }

    /// The branches with no commit for a week whose pull request is still open, or that have
    /// none: how many commits, and how long they've been quiet.
    fn gone_quiet(
        &self,
        branches: &Branches,
        lanes: &[&Lane],
        today: i64,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        lanes.first()?;
        let rows = (lanes.iter().take(QUIET_SHOWN).enumerate()).map(|(ix, lane)| {
            branch_rank_row(("quiet", ix), lane, branches, lane.n, today, theme, cx)
        });
        Some(
            v_flex()
                .child(rank_heading(
                    "Gone quiet",
                    [
                        rank_caption("commits", RankColumn::Count, theme).into_any_element(),
                        rank_caption("quiet for", RankColumn::Time, theme).into_any_element(),
                    ],
                    theme,
                ))
                .children(rows)
                .children(and_more(lanes.len().saturating_sub(QUIET_SHOWN), theme))
                .into_any_element(),
        )
    }
}

/// How much moved, said as the Shipped page says what merged: the branches and their commits
/// over the days the list keeps, and under it how many started then and who wrote them.
fn headline(summary: &Summary, branches: &Branches, theme: &Theme) -> Div {
    let when = match branches.recency {
        Recency::Today => "today".to_owned(),
        recency => format!("in the last {} days", recency.days()),
    };
    let lanes = summary.lanes.len();
    let started = match summary.started {
        0 => None,
        n if n == lanes => Some("All of them started then".to_owned()),
        n => Some(format!("{} of them started then", grouped(n))),
    };
    let wrote = match &branches.who {
        Some(who) => Some(format!("Only {who}'s commits")),
        None => Some(format!(
            "{} wrote them",
            counted(summary.people, "person", "people")
        )),
    };
    let said: Vec<String> = [started, wrote].into_iter().flatten().collect();
    v_flex()
        .gap(dp(2.))
        .child(div().text_15().semibold().child(format!(
            "{} with {} {when}",
            counted(lanes, "branch", "branches"),
            counted(summary.commits, "commit", "commits"),
        )))
        .when(!said.is_empty(), |el| {
            el.child(
                div()
                    .text_13()
                    .text_color(theme.muted_foreground)
                    .child(said.join(" · ")),
            )
        })
}

/// `n` of something, its thousands set apart: "1,127 commits".
fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", grouped(n), if n == 1 { one } else { many })
}

/// How long ago a day was, short, as a figure: "today", "3d", "2w".
fn days_ago(days: i64) -> String {
    match days.max(0) {
        0 => "today".to_owned(),
        days if days < 14 => format!("{days}d"),
        days => format!("{}w", days / 7),
    }
}

/// A branch that moved, as a [`rank_row`]: its pull request's glyph in its state's colour, its
/// title, who wrote its commits then, how many, and how long since its last. Clicking it opens
/// it, an applied one in the navigator.
fn branch_rank_row(
    id: (&'static str, usize),
    lane: &Lane,
    branches: &Branches,
    n: usize,
    today: i64,
    theme: &Theme,
    cx: &Context<Detail>,
) -> AnyElement {
    let branch = lane.branch;
    let (glyph, color) = match &branch.review {
        Some(review) => review::state_glyph(review.state, theme),
        None => (Icon::Branch, theme.muted_foreground),
    };
    let names = (lane.people.iter()).filter_map(|person| branch.people.get(*person));
    let people = names
        .map(|name| (name.clone(), email_of(branches, name)))
        .collect::<Vec<_>>();
    let authors = crate::navigator::authors_stack(
        people
            .iter()
            .map(|(name, email)| (name.as_str(), email.as_str())),
        theme,
    );
    let ref_name = branch.ref_name.clone();
    let applied = (branch.applied)
        .then(|| Selection::Branch(branches.project.clone(), Some(ref_name.clone())));
    rank_row(id, title(branch).into_owned())
        .icon_ink(glyph, color)
        .when_some(authors, |row, authors| row.end(authors))
        .end(rank_figure(grouped(n), RankColumn::Count, false, theme))
        .end(rank_figure(
            days_ago(today - lane.latest),
            RankColumn::Time,
            false,
            theme,
        ))
        .build(theme)
        .on_click(
            cx.listener(move |this, _, window, cx| match applied.clone() {
                Some(selection) => this.app.update_later(window, cx, move |app, window, cx| {
                    app.select(selection, window, cx)
                }),
                None => this.select_other_branch(Some(ref_name.clone()), cx),
            }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::sum_up;
    use crate::backend::CommitId;
    use crate::backend::branches::{OtherBranch, OwnCommit};
    use crate::detail::upstream::noon;

    const TODAY: i64 = 20_000;

    /// A branch with `people`, whose own commits are `(days ago, person)`, newest first.
    fn branch(name: &str, people: &[&str], commits: &[(i64, usize)]) -> OtherBranch {
        let commits: Vec<_> = (commits.iter())
            .map(|&(ago, person)| OwnCommit {
                day: TODAY - ago,
                person,
            })
            .collect();
        OtherBranch {
            ref_name: crate::backend::model::build::full(&format!("refs/heads/{name}")),
            name: name.to_owned(),
            local: true,
            applied: false,
            author: None,
            people: people.iter().map(|p| p.to_string()).collect(),
            email: None,
            agent: None,
            time: commits.first().map(|c| noon(c.day)),
            ahead: None,
            own_commits: Some(commits.len()),
            commits,
            stack: 0,
            tip: CommitId(gix::ObjectId::null(gix::hash::Kind::Sha1)),
            review: None,
            description: None,
        }
    }

    #[test]
    fn sums_up_only_the_days_and_the_person_picked() {
        let list = [
            branch("a", &["Ann", "Bob"], &[(0, 0), (1, 0), (3, 1), (40, 0)]),
            branch("b", &["Bob"], &[(10, 0), (12, 0)]),
            branch("c", &["Cat"], &[(50, 0)]),
        ];
        let kept: Vec<&OtherBranch> = list.iter().collect();
        let lanes = |summary: &super::Summary| -> Vec<(String, usize)> {
            (summary.lanes.iter())
                .map(|l| (l.branch.name.clone(), l.n))
                .collect()
        };

        let all = sum_up(&kept, None, TODAY - 29, TODAY);
        assert_eq!(
            lanes(&all),
            [("a".into(), 3), ("b".into(), 2)],
            "the last 30 days' commits, the busiest first, and none of c's from before"
        );
        assert_eq!(
            (all.commits, all.people, all.started),
            (5, 2, 1),
            "Ann and Bob, and not Cat; a started before the window, b in it"
        );
        assert_eq!(
            all.lanes[0].daily[26..],
            [1, 0, 1, 1],
            "a's lane has a cell for each day"
        );
        assert_eq!(
            all.lanes[0].people,
            [0, 1],
            "Ann's two commits, then Bob's one"
        );

        let bob = sum_up(&kept, Some("Bob"), TODAY - 29, TODAY);
        assert_eq!(
            lanes(&bob),
            [("b".into(), 2), ("a".into(), 1)],
            "only Bob's commits count"
        );
        assert_eq!(bob.lanes[1].latest, TODAY - 3, "his last on a, not Ann's");

        let picked = sum_up(&kept, None, TODAY - 1, TODAY);
        assert_eq!(
            lanes(&picked),
            [("a".into(), 2)],
            "b had nothing on those two days"
        );
        assert_eq!(
            picked.lanes[0].daily.iter().sum::<u32>(),
            3,
            "a's lane keeps Bob's commit of three days ago, on a day not picked"
        );
    }
}
