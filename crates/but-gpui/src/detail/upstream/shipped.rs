//! The project page's overview of what merged into its target, beside the history until a commit
//! is opened: over the days picked off the activity or the last 30, only what merged the
//! commits of the person picked, and only what changed the area picked. What's under way is
//! on the Branches page.

use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::{AnyElement, Context, MouseButton, Window, div, prelude::*};

use super::{Upstream, noon};
use crate::backend::CommitId;
use crate::backend::upstream::{Merge, Overview};
use crate::detail::Detail;
use crate::detail::panes::{back_to_list, clear_button, grouped, overview_page, overview_sections};
use crate::overlays::has_keys;
use crate::state::ProjectId;
use crate::theme::Theme;
use crate::ui::person::author_avatar;
use crate::ui::relative_time;
use crate::ui::{
    Icon, RankColumn, Text, dp, faint, icon_at, keep_focus_on_press, more_item, rank_bar,
    rank_caption, rank_figure, rank_heading, rank_row, row_divider, v_flex,
};

/// How many of the newest releases are listed, until Show all.
const RELEASES_SHOWN: usize = 3;
/// How many of the areas most merged in are listed, until Show all.
const AREAS_SHOWN: usize = 5;
/// How many of those who merged most are listed, until Show all.
const PEOPLE_SHOWN: usize = 5;

/// A list on the Shipped overview that Show all lists in full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ShippedList {
    People,
    Areas,
    Releases,
}

/// `n` of something, its thousands set apart: "1,127 commits".
fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", grouped(n), if n == 1 { one } else { many })
}

/// How long half of the pull requests took to merge, at most, as the headline says it.
fn half_merged_within(seconds: i64) -> String {
    const HOUR: u64 = 3600;
    const DAY: u64 = 24 * HOUR;
    let seconds = seconds.max(0) as u64;
    let within = match seconds {
        0..HOUR => "an hour".to_owned(),
        HOUR..DAY => counted(seconds.div_ceil(HOUR) as usize, "hour", "hours"),
        DAY.. => counted(seconds.div_ceil(DAY) as usize, "day", "days"),
    };
    format!("Half of them merged within {within}")
}

/// `text` with its first letter a capital, as the comparison when it stands alone.
fn sentence(text: String) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// How `pulls` pull requests merged in the last `days` days compare with `before` in as many
/// days before them, as the Shipped headline says it: "18% more than the 30 days before".
/// Nothing to say with none before, as a share of nothing isn't one.
fn more_than_before(pulls: usize, before: u32, days: usize) -> Option<String> {
    let before = before as f64;
    let change = ((pulls as f64 - before) / before * 100.).round();
    let than = format!("than the {days} days before");
    match change {
        _ if before == 0. => None,
        0. => Some(format!("as many as the {days} days before")),
        more if more > 0. => Some(format!("{more}% more {than}")),
        fewer => Some(format!("{}% fewer {than}", -fewer)),
    }
}
/// How many of the largest merges are listed.
const LARGEST_SHOWN: usize = 5;

/// What of `merges` merged on `days`, or on any of the activity's while none is picked, and
/// merged commits of whoever `theirs` lists the merges of, if someone's picked.
fn merged_then<'a>(
    merges: &'a [Merge],
    days: Option<&BTreeSet<i64>>,
    theirs: Option<&HashSet<CommitId>>,
) -> Vec<&'a Merge> {
    (merges.iter())
        .filter(|l| days.is_none_or(|days| days.contains(&l.day)))
        .filter(|l| theirs.is_none_or(|theirs| theirs.contains(&l.id)))
        .collect()
}

/// How many of `merged` changed each area, most first.
fn area_counts(merged: &[&Merge]) -> Vec<(String, usize)> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for area in merged.iter().flat_map(|l| &l.areas) {
        *counts.entry(area).or_default() += 1;
    }
    let mut counts: Vec<_> = (counts.into_iter())
        .map(|(area, n)| (area.to_owned(), n))
        .collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    counts
}

/// The middle of how long the pull requests of `merged` took to merge, from their first
/// commit being written, in seconds.
fn median_took(merged: &[&Merge]) -> Option<i64> {
    let mut took: Vec<i64> = (merged.iter())
        .filter(|l| l.pull)
        .filter_map(|l| l.took)
        .collect();
    took.sort_unstable();
    took.get(took.len() / 2).copied()
}

/// How many pull requests of `kept` each release of `releases` carried: those merged since
/// the release before it, on `merges`' order, newest first; and whether that release is
/// among `merges`, or the count stops where they do, short of it.
fn carried(
    releases: &[CommitId],
    merges: &[Merge],
    kept: &HashSet<CommitId>,
) -> Vec<(usize, bool)> {
    let at: HashMap<CommitId, usize> = (merges.iter().enumerate())
        .map(|(ix, l)| (l.id, ix))
        .collect();
    let starts: Vec<usize> = releases
        .iter()
        .filter_map(|id| at.get(id).copied())
        .collect();
    (starts.iter().enumerate())
        .map(|(ix, &start)| {
            // Tags on one commit carried the same, back to the release before them all.
            let end = (starts.iter().skip(ix + 1)).find(|&&next| next != start);
            let count = (merges.iter().take(end.map_or(merges.len(), |end| *end)))
                .skip(start)
                .filter(|l| l.pull && kept.contains(&l.id))
                .count();
            (count, end.is_some())
        })
        .collect()
}

/// How long something took, said short: hours under a day, else days to one place.
fn took_said(seconds: i64) -> String {
    match seconds {
        ..3600 => "<1h".to_owned(),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{:.1}d", seconds as f64 / 86_400.),
    }
}

impl Detail {
    /// Open commit `id` of what merged lately in the history, which takes the focus, as the
    /// list it's picked in would.
    fn open_merged(
        &mut self,
        project: &ProjectId,
        id: CommitId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.side_focus, cx);
        self.pick_merged(project, id, cx);
    }

    /// Beside the history until a commit is opened: how much merged and how
    /// fast; the releases that carried it; the areas it changed, each a filter of its own;
    /// and the largest pull requests. Clicking a release or one of those opens it.
    pub(in crate::detail) fn render_shipped(
        &self,
        project: &ProjectId,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = Theme::get(cx);
        let Some((upstream, summary)) =
            (self.upstream_for(project)).and_then(|u| Some((u, u.summary.as_ref()?)))
        else {
            return div().flex_1().into_any_element();
        };
        let days = upstream.picked_days();
        let (who, area) = (upstream.view.person.as_ref(), upstream.view.area.as_ref());
        let person = upstream.picked_person();
        // A person picked who's no longer among those who merged anything matches nothing.
        let nobody = HashSet::new();
        let theirs = who.map(|_| person.map_or(&nobody, |p| &p.merged));
        let by_who = merged_then(&summary.merges, days, theirs);
        let kept: Vec<&Merge> = (by_who.iter().copied())
            .filter(|l| area.is_none_or(|area| l.areas.contains(area)))
            .collect();
        let kept_ids: HashSet<CommitId> = kept.iter().map(|l| l.id).collect();
        let pulls = kept.iter().filter(|l| l.pull).count();
        let commits = kept.iter().map(|l| l.commits as usize).sum();
        let filtered = days.is_some() || who.is_some() || area.is_some();
        // How fast, and against as long before, unless filtered, which that has no count of.
        let compared = (summary.before)
            .filter(|_| !filtered)
            .and_then(|before| more_than_before(pulls, before, summary.daily.len()));
        let said = [median_took(&kept).map(half_merged_within), compared]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        // What merged, in a sentence, and how fast under it.
        let headline = v_flex()
            .gap(dp(2.))
            .child(div().text_15().semibold().child(format!(
                "{}, {} brought in",
                counted(pulls, "pull request", "pull requests"),
                counted(commits, "commit", "commits"),
            )))
            .when(!said.is_empty(), |el| {
                el.child(
                    div()
                        .text_13()
                        .text_color(theme.muted_foreground)
                        .child(sentence(said.join(" · "))),
                )
            });
        let solid = has_keys(&self.shipped_focus, window, cx);
        overview_page(
            "shipped",
            // No title: the headline says what the page is.
            // One column, its blocks a gap apart, as the frame has them.
            v_flex()
                .w_full()
                .p(dp(24.))
                .gap(dp(10.))
                .when(!kept.is_empty(), |el| el.child(headline))
                .children(self.render_activity(project, upstream, theme, cx))
                .when(kept.is_empty(), |el| {
                    el.child(
                        faint(
                            match filtered {
                                true => "Nothing merged that the filters keep".to_owned(),
                                false => {
                                    let days = summary.daily.len();
                                    format!("Nothing merged in the last {days} days")
                                }
                            },
                            theme,
                        )
                        .py(dp(8.)),
                    )
                })
                // Who and where side by side, as one filters the other, under a line, as the
                // rest are.
                .child(row_divider(theme))
                .child(
                    overview_sections([
                        (self.people(project, upstream, solid, cx), 300.),
                        (
                            self.areas(project, upstream, &by_who, area, solid, cx),
                            300.,
                        ),
                    ])
                    .gap_x(dp(24.))
                    .gap_y(dp(10.)),
                )
                .children(
                    [
                        self.largest(project, summary, &kept, theme, cx),
                        self.releases(project, upstream, &kept_ids, theme, cx),
                    ]
                    .into_iter()
                    .flatten()
                    .flat_map(|section| [row_divider(theme).into_any_element(), section]),
                ),
        )
        .track_focus(&self.shipped_focus)
        .on_mouse_down_out(back_to_list(&self.shipped_focus, cx))
        .into_any_element()
    }

    /// Under a list of `total` cut short, Show all, which lists the rest in place; or, once it
    /// has, Show fewer. Nothing when there's nothing more to show.
    fn show_all(
        &self,
        project: &ProjectId,
        list: ShippedList,
        (shown, total): (usize, usize),
        open: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let theme = Theme::get(cx);
        if !open && total <= shown {
            return None;
        }
        let label = match open {
            true => "Show fewer".to_owned(),
            false => format!("Show all {}", grouped(total)),
        };
        let project = project.clone();
        Some(
            more_item(("show-all", list as usize), label, open, theme)
                .build(theme)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_list(&project, list, cx)))
                .into_any_element(),
        )
    }

    /// Whose commits merged, the most merges first, each with a bar of how many. Clicking one
    /// filters the history and the rest of this to theirs, shown as a selection, solid while
    /// this has the focus; Clear lets go of them.
    fn people(
        &self,
        project: &ProjectId,
        upstream: &Upstream,
        solid: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let theme = Theme::get(cx);
        let people = Self::people_counts(upstream);
        let who = upstream.view.person.as_ref();
        if people.is_empty() && who.is_none() {
            return None;
        }
        let open = upstream.view.open_lists.contains(&ShippedList::People);
        let (most, total) = (
            people.first().map_or(1, |(.., n)| (*n).max(1)),
            people.len(),
        );
        // The one picked stays listed, however few they merged.
        let listed = |ix: usize, email: &String| open || ix < PEOPLE_SHOWN || who == Some(email);
        let rows = (people.into_iter().enumerate())
            .filter(|(ix, (email, ..))| listed(*ix, email))
            .map(|(ix, (email, name, n))| {
                let project = project.clone();
                let on = who == Some(&email);
                let turned = on && solid;
                rank_row(("person", ix), name.clone())
                    .lead(author_avatar(&name, &email, 16., theme))
                    .selected(on, solid)
                    .end(rank_bar(n as f32 / most as f32 * 100., turned, theme))
                    .end(rank_figure(n.to_string(), RankColumn::Count, turned, theme))
                    .build(theme)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter_merged(&project, Some(email.clone()), cx)
                    }))
            });
        let detail = match who {
            Some(_) => {
                let project = project.clone();
                clear_button("people-clear")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.filter_merged(&project, None, cx)),
                    )
                    .into_any_element()
            }
            None => rank_caption("merges", RankColumn::Count, theme).into_any_element(),
        };
        let more = self.show_all(
            project,
            ShippedList::People,
            (PEOPLE_SHOWN, total),
            open,
            cx,
        );
        Some(
            v_flex()
                .child(rank_heading("People", [detail], theme))
                .children(rows)
                .children(more)
                .into_any_element(),
        )
    }

    /// The newest releases of those in the days picked, each with how many pull requests it
    /// carried, and Show all for the rest.
    fn releases(
        &self,
        project: &ProjectId,
        upstream: &Upstream,
        kept: &HashSet<CommitId>,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (summary, days) = (upstream.summary.as_ref()?, upstream.picked_days());
        let ids: Vec<CommitId> = summary.releases.iter().map(|r| r.id).collect();
        let counts = carried(&ids, &summary.merges, kept);
        let releases: Vec<_> = (summary.releases.iter().zip(counts))
            .filter(|(r, _)| days.is_none_or(|days| days.contains(&r.day)))
            .collect();
        let first = releases.first()?.0.id;
        let open = upstream.view.open_lists.contains(&ShippedList::Releases);
        let shown = match open {
            true => releases.len(),
            false => RELEASES_SHOWN,
        };
        let more = self.show_all(
            project,
            ShippedList::Releases,
            (RELEASES_SHOWN, releases.len()),
            open,
            cx,
        );
        let rows = (releases.iter().take(shown).enumerate()).map(|(ix, (release, n))| {
            let (project, id) = (project.clone(), release.id);
            let row = rank_row(("release", ix), release.name.clone());
            match release.id == first {
                true => row.lead(icon_at(Icon::Tag, 16.).text_color(theme.primary_text)),
                false => row.icon(Icon::Tag),
            }
            // At least, when the release before it merged before the days read.
            .end(rank_figure(
                match n {
                    (n, true) => n.to_string(),
                    (n, false) => format!("{n}+"),
                },
                RankColumn::Count,
                false,
                theme,
            ))
            .end(rank_figure(
                relative_time(noon(release.day)),
                RankColumn::Time,
                false,
                theme,
            ))
            .build(theme)
            .on_mouse_down(MouseButton::Left, keep_focus_on_press)
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_merged(&project, id, window, cx)),
            )
        });
        Some(
            v_flex()
                .child(rank_heading(
                    "Releases",
                    [
                        rank_caption("pull requests", RankColumn::Count, theme).into_any_element(),
                        rank_caption("released", RankColumn::Time, theme).into_any_element(),
                    ],
                    theme,
                ))
                .children(rows)
                .children(more)
                .into_any_element(),
        )
    }

    /// The parts of the repository what merged changed, most first, each with a bar of how
    /// much merged there. Clicking one filters the history and the rest of this to it,
    /// shown as a selection, solid while this has the focus; Clear lets go of it.
    fn areas(
        &self,
        project: &ProjectId,
        upstream: &Upstream,
        merged: &[&Merge],
        picked: Option<&String>,
        solid: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let theme = Theme::get(cx);
        let counts = area_counts(merged);
        // While one's picked, its Clear stays, whatever's left to count.
        if counts.is_empty() && picked.is_none() {
            return None;
        }
        let most = counts.first().map_or(1, |(_, n)| (*n).max(1));
        let open = upstream.view.open_lists.contains(&ShippedList::Areas);
        // The one picked stays listed, however little merged there.
        let listed = |ix: usize, area: &String| open || ix < AREAS_SHOWN || picked == Some(area);
        let more = self.show_all(
            project,
            ShippedList::Areas,
            (AREAS_SHOWN, counts.len()),
            open,
            cx,
        );
        let rows = (counts.into_iter().enumerate())
            .filter(|(ix, (area, _))| listed(*ix, area))
            .map(|(ix, (area, n))| {
                let project = project.clone();
                let on = picked == Some(&area);
                let turned = on && solid;
                rank_row(("area", ix), area.clone())
                    .icon(Icon::Folder)
                    .selected(on, solid)
                    .end(rank_bar(n as f32 / most as f32 * 100., turned, theme))
                    .end(rank_figure(n.to_string(), RankColumn::Count, turned, theme))
                    .build(theme)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter_area(&project, Some(area.clone()), cx)
                    }))
            });
        let detail = match picked {
            Some(_) => {
                let project = project.clone();
                clear_button("area-clear")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.filter_area(&project, None, cx)),
                    )
                    .into_any_element()
            }
            None => rank_caption("merges", RankColumn::Count, theme).into_any_element(),
        };
        Some(
            v_flex()
                .child(rank_heading("Where it merged", [detail], theme))
                .children(rows)
                .children(more)
                .into_any_element(),
        )
    }

    /// The pull requests of `kept` that brought in the most commits, each with who and how
    /// long it took to merge.
    fn largest(
        &self,
        project: &ProjectId,
        summary: &Overview,
        kept: &[&Merge],
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let mut largest: Vec<&Merge> = kept.iter().copied().filter(|l| l.pull).collect();
        largest.sort_by(|a, b| b.commits.cmp(&a.commits).then(b.day.cmp(&a.day)));
        largest.first()?;
        let rows = (largest.into_iter().take(LARGEST_SHOWN).enumerate()).map(|(ix, merge)| {
            let by = (merge.by.as_ref())
                .and_then(|email| summary.people.iter().find(|p| p.email == *email));
            let (project, id) = (project.clone(), merge.id);
            rank_row(("largest", ix), merge.title.clone())
                .icon(Icon::Pr)
                .when_some(by, |row, p| {
                    row.end(author_avatar(&p.name, &p.email, 16., theme))
                })
                .end(rank_figure(
                    merge.commits.to_string(),
                    RankColumn::Count,
                    false,
                    theme,
                ))
                .end(rank_figure(
                    merge.took.map_or(String::new(), took_said),
                    RankColumn::Time,
                    false,
                    theme,
                ))
                .build(theme)
                .on_mouse_down(MouseButton::Left, keep_focus_on_press)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_merged(&project, id, window, cx)
                }))
        });
        Some(
            v_flex()
                .child(rank_heading(
                    "Largest",
                    [
                        rank_caption("commits", RankColumn::Count, theme).into_any_element(),
                        rank_caption("to merge", RankColumn::Time, theme).into_any_element(),
                    ],
                    theme,
                ))
                .children(rows)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashSet};

    use super::{
        area_counts, carried, half_merged_within, median_took, merged_then, more_than_before,
    };
    use crate::backend::CommitId;
    use crate::backend::upstream::Merge;

    fn id(n: u8) -> CommitId {
        CommitId(gix::ObjectId::from_bytes_or_panic(&[n; 20]))
    }

    /// Merge `n` on `day`, a pull request when `pull`, taking `took` hours, changing `areas`.
    fn merge(n: u8, day: i64, pull: bool, took: i64, areas: &[&str]) -> Merge {
        Merge {
            id: id(n),
            title: format!("merge {n}"),
            day,
            pull,
            commits: n as u32,
            took: Some(took * 3600),
            by: None,
            areas: areas.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn sums_up_what_merged_on_the_days_and_by_the_person_picked() {
        // Newest first, as the target's line has them.
        let merges = [
            merge(1, 10, true, 2, &["crates/but", "apps/desktop"]),
            merge(2, 9, true, 30, &["crates/but"]),
            merge(3, 9, false, 100, &["Top level"]),
            merge(4, 5, true, 50, &["apps/desktop"]),
        ];
        let all = merged_then(&merges, None, None);
        assert_eq!(all.len(), 4, "nothing picked keeps everything");
        assert_eq!(
            area_counts(&all),
            [
                ("apps/desktop".to_owned(), 2),
                ("crates/but".to_owned(), 2),
                ("Top level".to_owned(), 1)
            ],
            "merges per area, most first, then by name"
        );
        assert_eq!(
            median_took(&all),
            Some(30 * 3600),
            "the middle of the pull requests' times, the direct commit left out"
        );

        let days: BTreeSet<i64> = [9, 10].into();
        let theirs: HashSet<CommitId> = [id(2), id(3), id(4)].into();
        let picked = merged_then(&merges, Some(&days), Some(&theirs));
        let ids: Vec<_> = picked.iter().map(|l| l.id).collect();
        assert_eq!(ids, [id(2), id(3)], "on the days picked, and theirs");

        // Releases at merges 1 and 3: the newer carries 1 and 2, the older 3 and 4.
        let kept: HashSet<CommitId> = merges.iter().map(|l| l.id).collect();
        assert_eq!(
            carried(&[id(1), id(3)], &merges, &kept),
            [(2, true), (1, false)],
            "pull requests since the release before, the direct commit left out, and the \
             oldest's only back to where the merges read stop"
        );
        assert_eq!(
            carried(&[id(1), id(1), id(3)], &merges, &kept),
            [(2, true), (2, true), (1, false)],
            "two tags on one commit carried the same"
        );
        let crates: HashSet<CommitId> = [id(2)].into();
        assert_eq!(
            carried(&[id(1), id(3)], &merges, &crates),
            [(1, true), (0, false)],
            "only those the filters keep"
        );
    }

    #[test]
    fn the_headline_rounds_how_fast_half_merged_up() {
        let said: Vec<String> = [0, 3599, 3600, 3601, 86_400, 86_401]
            .into_iter()
            .map(half_merged_within)
            .collect();
        assert_eq!(
            said,
            [
                "Half of them merged within an hour",
                "Half of them merged within an hour",
                "Half of them merged within 1 hour",
                "Half of them merged within 2 hours",
                "Half of them merged within 1 day",
                "Half of them merged within 2 days",
            ],
            "within means at most, so a part of an hour or a day counts as a whole one"
        );
    }

    #[test]
    fn the_headline_compares_with_as_long_before() {
        assert_eq!(
            more_than_before(118, 100, 30).as_deref(),
            Some("18% more than the 30 days before"),
            "a rise, rounded to a whole share"
        );
        assert_eq!(
            more_than_before(5, 10, 7).as_deref(),
            Some("50% fewer than the 7 days before"),
            "a fall says fewer, not a negative share"
        );
        assert_eq!(
            more_than_before(10, 10, 90).as_deref(),
            Some("as many as the 90 days before"),
            "no change says so"
        );
        assert_eq!(
            more_than_before(3, 0, 30),
            None,
            "nothing merged before, so there's no share of it to say"
        );
    }
}
