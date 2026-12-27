//! The history's rows as a fetch or an Update changes them: those that came open as a fold does,
//! and the labels and Update that went close up, as the navigator's rows do. Commits a force push
//! took off the target go at once.

use std::collections::HashMap;

use gpui::Context;

use super::{PageFold, Row, Upstream, row_height};
use crate::backend::CommitId;
use crate::detail::Detail;
use crate::detail::panes::rows_under;
use crate::state::{ProjectId, ProjectTab};
use crate::theme::Theme;
use crate::ui::fold::Place;

/// The rows, those closing among them, and where each that moves is in its fold.
pub(super) type Moving = (Vec<Row>, Vec<Option<Place<PageFold>>>);

/// The labels and Update right over each commit listed.
type Over = HashMap<CommitId, Vec<Row>>;

pub(super) fn is_label(row: &Row) -> bool {
    matches!(row, Row::Heading(..) | Row::Incoming)
}

impl Upstream {
    fn id_at(&self, ix: usize) -> Option<CommitId> {
        self.commits.get(ix).map(|commit| commit.id)
    }
}

fn over_commits(rows: Vec<Row>, id: impl Fn(usize) -> Option<CommitId>) -> Over {
    let (mut listed, mut over) = (Over::new(), Vec::new());
    for row in rows {
        match row {
            Row::Commit(ix) => {
                let over = std::mem::take(&mut over);
                listed.extend(id(ix).map(|id| (id, over)));
            }
            row if is_label(&row) || row == Row::Update => over.push(row),
            _ => {}
        }
    }
    listed
}

/// `rows` with those that went since `was` put back where they were, each with the fold that moves
/// it, if one does. Those past the last commit listed then don't move, as they were only read
/// further back.
fn changed(
    was: &Over,
    rows: Vec<Row>,
    id: impl Fn(usize) -> Option<CommitId>,
    project: &ProjectId,
) -> Vec<(Row, Option<PageFold>)> {
    let mut changed: Vec<(Row, Option<PageFold>)> = Vec::with_capacity(rows.len());
    // Where the rows since the last commit listed then start.
    let mut from = 0;
    for row in rows {
        let over = match row {
            Row::Commit(ix) => id(ix).and_then(|id| was.get(&id)),
            _ => None,
        };
        let Some(over) = over else {
            let comes = is_label(&row) || matches!(row, Row::Update | Row::Commit(_));
            changed.push((row, comes.then(|| PageFold::Came(project.clone()))));
            continue;
        };
        let mut at = changed.len();
        for old in over.iter().rev() {
            // A label goes by the first one there now: a fetch puts Not in your workspace yet
            // where Today was, and an Update puts Today back.
            let stays = (changed.iter().take(at).skip(from))
                .position(|(new, _)| new == old || is_label(old) && is_label(new));
            match stays {
                Some(ix) => {
                    at = from + ix;
                    if let Some((_, fold)) = changed.get_mut(at) {
                        *fold = None;
                    }
                }
                None => changed.insert(at, (old.clone(), Some(PageFold::Went(project.clone())))),
            }
        }
        changed.push((row, None));
        from = changed.len();
    }
    for (_, fold) in changed.iter_mut().skip(from) {
        *fold = None;
    }
    changed
}

impl Detail {
    /// What `project`'s history lists, for [`Self::follow_reload`] to go by, if it shows. A list
    /// that's scrolled changes at once.
    pub(super) fn listed(&self, project: &ProjectId, cx: &Context<Self>) -> Over {
        let shows = self.on_tab(ProjectTab::Overview).as_ref() == Some(project)
            && self.upstream_scroll.logical_scroll_top().item_ix == 0;
        (self.upstream_for(project).filter(|_| shows))
            .map(|u| over_commits(self.upstream_rows(u, "", cx), |ix| u.id_at(ix)))
            .unwrap_or_default()
    }

    /// A reload changed `project`'s history from what `was` listed: move the rows that came and
    /// went.
    pub(super) fn follow_reload(&mut self, project: &ProjectId, was: &Over, cx: &Context<Self>) {
        let Some(upstream) = self.upstream_for(project) else {
            return;
        };
        let rows = self.upstream_rows(upstream, "", cx);
        let rows = changed(was, rows, |ix| upstream.id_at(ix), project);
        // One that changes nothing leaves those still moving to it.
        if rows.iter().all(|(_, fold)| fold.is_none()) {
            return;
        }
        let theme = Theme::get(cx);
        let room = rows_under(&self.upstream_scroll, 0, theme);
        let (mut drawn, mut places) = Moving::default();
        for run in rows.chunk_by(|(_, a), (_, b)| a == b) {
            // Those past what the list has room for join once the rest are there, as a fold's do.
            let of = run.len().min(room);
            for (at, (row, fold)) in run.iter().enumerate() {
                if fold.is_some() && at >= of {
                    break;
                }
                let tall = Some(row_height(row, theme));
                places.push(fold.clone().map(|fold| Place { fold, at, of, tall }));
                drawn.push(row.clone());
            }
        }
        if let Some(upstream) = self.upstream.get_mut(project) {
            upstream.view.moving = (drawn, places);
        }
        (self.page_folds).start(PageFold::Came(project.clone()), true, cx);
        (self.page_folds).start(PageFold::Went(project.clone()), false, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::model::build::id;

    /// Rows as the page lists them: `Incoming`, `Update`, a commit by its number, or a day, with a
    /// gap over it once it isn't first.
    fn rows(names: &str) -> Vec<Row> {
        let row = |(ix, name): (usize, &str)| match (name, name.parse()) {
            (_, Ok(n)) => Row::Commit(n),
            ("Incoming", _) => Row::Incoming,
            ("Update", _) => Row::Update,
            (day, _) => Row::Heading(day.to_owned(), ix > 0),
        };
        names.split(' ').enumerate().map(row).collect()
    }

    /// The rows drawn as the history goes from `old` to `new`, `+` those that come and `-` those
    /// that go.
    fn moves(old: &str, new: &str) -> String {
        let by_number = |ix: usize| Some(id(ix as u8));
        let was = over_commits(rows(old), by_number);
        let drawn = |(row, fold): (Row, Option<PageFold>)| {
            let sign = match fold {
                Some(PageFold::Came(_)) => "+",
                Some(_) => "-",
                None => "",
            };
            let name = match row {
                Row::Commit(n) => n.to_string(),
                Row::Incoming => "Incoming".into(),
                Row::Update => "Update".into(),
                Row::Heading(day, _) => day,
                _ => "?".into(),
            };
            format!("{sign}{name}")
        };
        let changed = changed(&was, rows(new), by_number, &ProjectId::from("p"));
        changed.into_iter().map(drawn).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_reload_moves_only_the_rows_that_came_and_went() {
        for (old, new, drawn, why) in [
            (
                "Today 3 Yesterday 2",
                "Incoming 5 4 Update Today 3 Yesterday 2",
                "Incoming +5 +4 +Update +Today 3 Yesterday 2",
                "a first fetch opens under the label at the top",
            ),
            (
                "Incoming 4 Update Today 3",
                "Incoming 5 4 Update Today 3",
                "Incoming +5 4 Update Today 3",
                "another opens only what it brought",
            ),
            (
                "Incoming 5 4 Update Today 3 Yesterday 2",
                "Today 5 4 3 Yesterday 2",
                "Today 5 4 -Update -Today 3 Yesterday 2",
                "an Update closes its button and the label under it",
            ),
            (
                "Incoming 5 4 Update Yesterday 3",
                "Today 5 Yesterday 4 3",
                "Today 5 +Yesterday 4 -Update -Yesterday 3",
                "one that brings in days gives each its label",
            ),
            (
                "Incoming 4 Update Yesterday 3",
                "Today 4 Yesterday 3",
                "Today 4 -Update Yesterday 3",
                "a day still listed stays",
            ),
            (
                "Today 3",
                "Today 3 Yesterday 2",
                "Today 3 Yesterday 2",
                "what was read further back comes at once",
            ),
        ] {
            assert_eq!(moves(old, new), drawn, "{why}");
        }
    }
}
