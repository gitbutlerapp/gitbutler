//! What an update takes from the cards: the branches it found merged, and their commits. They
//! close up as a fold does, rather than being gone at once, drawn from the workspace they were in.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::App;

use super::drop::of_a_branch;
use super::rows::{Fold, Row, RowKey, Rows, Tip, row_keys};
use super::{Navigator, stepped};
use crate::backend::Workspace;
use crate::state::{ProjectId, Section, Selection};
use crate::ui::fold::MOVING_ROWS;

/// The rows an update took, while they close up.
pub(super) struct Leaving {
    project: ProjectId,
    /// The workspace they were in.
    before: Rc<Workspace>,
    /// Those next to each other, each with the row they're listed under.
    runs: Vec<(RowKey, Vec<Rc<Left>>)>,
}

/// A row an update took, as it was last drawn.
#[derive(PartialEq)]
pub(super) struct Left {
    pub(super) row: Row,
    pub(super) key: RowKey,
    pub(super) inset: f32,
    /// How far across its guides run.
    pub(super) guides: Vec<f32>,
    pub(super) tip: Tip,
    /// Whether the rows under it showed.
    pub(super) open: bool,
}

/// Rows next to each other that went.
#[derive(Debug, PartialEq)]
struct Run {
    /// Where the nearest row above them that stays was.
    above: usize,
    /// The row that they're listed under now: that one, or the last of those that came under it.
    under: usize,
    rows: Vec<usize>,
}

/// The rows of `old` that are `gone` from `new`. A stack's caption that another, or the stack's
/// one branch, takes the place of isn't one of them.
fn runs(
    (old, old_keys): (&[Row], &[Option<RowKey>]),
    (new, new_keys): (&[Row], &[Option<RowKey>]),
    gone: impl Fn(&Row, &RowKey) -> bool,
) -> Vec<Run> {
    let now: HashMap<&RowKey, usize> = (new_keys.iter().enumerate())
        .filter_map(|(ix, key)| Some((key.as_ref()?, ix)))
        .collect();
    let was: HashSet<&RowKey> = old_keys.iter().flatten().collect();
    let came = |ix: usize| {
        let key = new_keys.get(ix).and_then(Option::as_ref);
        (new.get(ix)).filter(|_| key.is_some_and(|key| !was.contains(key)))
    };
    let caption = |row: &Row| matches!(row, Row::Item(Selection::Stack(..)));
    let mut runs: Vec<Run> = Vec::new();
    // The last row that stays, where it was and where it is.
    let mut stays = None;
    for (ix, (row, key)) in old.iter().zip(old_keys).enumerate() {
        let Some(key) = key else { continue };
        if let Some(is) = now.get(key) {
            stays = Some((ix, *is));
            continue;
        }
        let Some((above, is)) = stays.filter(|_| gone(row, key)) else {
            continue;
        };
        let replaced = || {
            came(is + 1)
                .is_some_and(|row| caption(row) || matches!(row, Row::Item(Selection::Branch(..))))
        };
        if caption(row) && replaced() {
            continue;
        }
        match runs.last_mut().filter(|run| run.above == above) {
            Some(run) => run.rows.push(ix),
            None => {
                let under = (is + 1..new.len())
                    .take_while(|ix| came(*ix).is_some_and(|row| caption(row) || of_a_branch(row)))
                    .last();
                runs.push(Run {
                    above,
                    under: under.unwrap_or(is),
                    rows: Vec::from([ix]),
                })
            }
        }
    }
    runs
}

impl Navigator {
    /// An update landed on the workspace `project` had `before`: set what it took closing up,
    /// where that's on screen, and a stack's branch left alone stepping out from under its
    /// caption. Not while something's moved, when every row slides from where it was, nor where
    /// the rows drawn aren't the cards'.
    pub(super) fn updated(&mut self, project: &ProjectId, before: &Rc<Workspace>, cx: &App) {
        self.folds.stop(&Fold::Leaving);
        self.folds.stop(&Fold::Came);
        self.leaving = None;
        let store = self.store.read(cx);
        let Some(workspace) = store.workspace(project) else {
            return;
        };
        if store.moving.is_some()
            || store.dragging.is_some()
            || self.filtering(cx)
            || self.rows_scope(cx).is_some()
        {
            return;
        }
        let gone = |row: &Row, key: &RowKey| match row {
            // Named by its bottom branch, it goes as that's left alone too.
            Row::Item(Selection::Stack(p, _)) => p == project,
            Row::Item(Selection::Branch(p, name)) | Row::More(p, name, _) | Row::Fewer(p, name) => {
                p == project && workspace.find_branch(name.as_ref()).is_none()
            }
            Row::Item(
                Selection::Upstream(p, name, _) | Selection::Section(p, Section::Upstream(name)),
            ) => p == project && workspace.find_branch(Some(name)).is_none(),
            Row::Item(Selection::Commit(p, _)) => {
                p == project
                    && matches!(key, RowKey::Commit(_, key)
                        if workspace.find_commit_by_key(key).is_none())
            }
            _ => false,
        };
        let new = self.build_rows(cx);
        let keys = row_keys(&new.rows, store);
        let old = &self.built;
        let runs: Vec<_> = runs((&old.rows, &old.row_keys), (&new.rows, &keys), gone)
            .into_iter()
            .filter(|run| self.on_screen(Some(run.above), cx))
            .filter_map(|run| {
                let left = (run.rows.iter().take(MOVING_ROWS))
                    .filter_map(|ix| self.left(*ix).map(Rc::new))
                    .collect();
                Some((keys.get(run.under)?.clone()?, left))
            })
            .collect();
        if runs.is_empty() {
            return;
        }
        let steps = stepped(&old.row_keys, &old.insets, &keys, &new.insets);
        self.steps.start(steps, cx);
        self.folds.start(Fold::Leaving, false, cx);
        self.folds.start(Fold::Came, true, cx);
        self.leaving = Some(Leaving {
            project: project.clone(),
            before: before.clone(),
            runs,
        });
    }

    /// Row `ix` as it was last drawn.
    fn left(&self, ix: usize) -> Option<Left> {
        let built = &self.built;
        Some(Left {
            row: built.rows.get(ix)?.clone(),
            key: built.row_keys.get(ix)?.clone()?,
            inset: *built.insets.get(ix)?,
            guides: built.guides.get(ix)?.iter().map(|guide| guide.at).collect(),
            tip: *built.tips.get(ix)?,
            open: self.section_open(ix),
        })
    }

    /// List in `rows` what an update took, until it has closed up, and open what came in its
    /// place: a worktree's next branch, or the line saying the card has nothing left.
    pub(super) fn list_left(&mut self, rows: &mut Rows, cx: &App) {
        if !self.folds.closing(&Fold::Leaving) {
            self.leaving = None;
        }
        let Some(leaving) = &self.leaving else {
            return;
        };
        let came = |row: &Row| match row {
            Row::Empty(project, _) => *project == leaving.project,
            Row::Item(Selection::Branch(project, name)) => {
                *project == leaving.project && leaving.before.find_branch(name.as_ref()).is_none()
            }
            _ => false,
        };
        if self.folds.openness(&Fold::Came).is_some() {
            for ix in 0..rows.rows.len() {
                if rows.rows.get(ix).is_some_and(came) {
                    rows.move_with(&Fold::Came, ix..ix + 1, ix.checked_sub(1));
                }
            }
        }
        let keys = row_keys(&rows.rows, self.store.read(cx));
        let mut places: Vec<_> = (leaving.runs.iter())
            .filter_map(|(under, left)| {
                let at = keys.iter().position(|key| key.as_ref() == Some(under))?;
                Some((at, left))
            })
            .collect();
        places.sort_by_key(|(at, _)| *at);
        // From the last on, so the places found hold.
        for (at, left) in places.into_iter().rev() {
            rows.insert_left(at, left);
        }
    }

    /// The workspace `item` was in, while its row closes up after an update.
    pub(super) fn left_from(&self, item: &Selection) -> Option<&Workspace> {
        let leaving = self.leaving.as_ref()?;
        (leaving.runs.iter().flat_map(|(_, left)| left))
            .any(|left| matches!(&left.row, Row::Item(other) if other == item))
            .then_some(&*leaving.before)
    }
}

#[cfg(test)]
mod tests {
    use super::{Run, runs};
    use crate::backend::model::build::{full, id};
    use crate::navigator::rows::{Row, RowKey};
    use crate::state::{ProjectId, Selection};

    fn project() -> ProjectId {
        ProjectId::from("p")
    }

    fn heading() -> Row {
        Row::Item(Selection::Project(project()))
    }

    fn branch(name: &str) -> Row {
        Row::Item(Selection::Branch(
            project(),
            Some(full(&format!("refs/heads/{name}"))),
        ))
    }

    fn stack(bottom: &str) -> Row {
        Row::Item(Selection::Stack(
            project(),
            Some(full(&format!("refs/heads/{bottom}"))),
        ))
    }

    fn commit(n: u8) -> Row {
        Row::Item(Selection::Commit(project(), id(n)))
    }

    /// The runs that leave as `old` becomes `new`, every row that isn't in `new` gone.
    fn left(old: &[Row], new: &[Row]) -> Vec<Run> {
        let keys = |rows: &[Row]| -> Vec<Option<RowKey>> {
            (rows.iter())
                .map(|row| match row {
                    Row::Item(item) => Some(RowKey::Item(item.clone())),
                    _ => None,
                })
                .collect()
        };
        runs((old, &keys(old)), (new, &keys(new)), |_, _| true)
    }

    #[test]
    fn a_merged_branch_leaves_with_its_commits_from_under_the_row_above() {
        let old = [heading(), branch("a"), branch("b"), commit(1), branch("c")];
        assert_eq!(
            left(&old, &[heading(), branch("a"), branch("c")]),
            [Run {
                above: 1,
                under: 1,
                rows: vec![2, 3]
            }],
            "the branch and its commit were next to each other, so they close up as one"
        );
    }

    #[test]
    fn it_leaves_from_under_the_commits_that_open_above_it() {
        let old = [heading(), branch("a"), branch("b")];
        assert_eq!(
            left(&old, &[heading(), branch("a"), commit(1)]),
            [Run {
                above: 1,
                under: 2,
                rows: vec![2]
            }],
            "the branch above opens as it's selected instead, and keeps its commits under it"
        );
    }

    #[test]
    fn a_caption_leaves_once_one_branch_of_its_stack_is_left() {
        let old = [heading(), stack("b"), branch("a"), branch("b")];
        let rows: Vec<_> = (left(&old, &[heading(), branch("a")]).into_iter())
            .map(|run| run.rows)
            .collect();
        assert_eq!(
            rows,
            [vec![1], vec![3]],
            "the caption closes up over the branch left, and the merged one under it"
        );
    }

    #[test]
    fn a_caption_another_takes_the_place_of_does_not_leave() {
        let old = [heading(), stack("c"), branch("a"), branch("b"), branch("c")];
        let new = [heading(), stack("b"), branch("a"), branch("b")];
        assert_eq!(
            left(&old, &new),
            [Run {
                above: 3,
                under: 3,
                rows: vec![4]
            }],
            "the stack still has its caption, named by the branch at its bottom now"
        );
    }
}
