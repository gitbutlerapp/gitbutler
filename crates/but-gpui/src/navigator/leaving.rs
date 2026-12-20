//! Rows coming and going. Whatever takes rows from the cards or adds some, the user, an agent or
//! an update, those that went close up as a fold does, and those that came open as one, rather
//! than being gone or there at once. Each build of the rows is compared with the last to tell.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::App;

use super::drop::of_a_branch;
use super::rows::{Fold, Moving, Row, RowKey, Rows, Tip, row_keys, span_height};
use super::{Navigator, stepped};
use crate::backend::Workspace;
use crate::state::{ProjectId, Section, Selection};
use crate::ui::fold::{Folds, MOVING_ROWS, curtain};

/// A row that went, as it was last drawn, until it has closed up.
pub(super) struct Left {
    pub(super) row: Row,
    pub(super) key: RowKey,
    pub(super) inset: f32,
    /// How far across its guides run.
    pub(super) guides: Vec<f32>,
    pub(super) tip: Tip,
    /// Whether the rows under it showed.
    pub(super) open: bool,
    pub(super) fold: Fold,
    /// The workspace it was in.
    from: Rc<Workspace>,
}

/// Each is one row, kept from build to build.
impl PartialEq for Left {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

/// The rows of one build.
#[derive(Clone, Copy)]
pub(super) struct Build<'a> {
    pub(super) rows: &'a [Row],
    pub(super) keys: &'a [Option<RowKey>],
    pub(super) moving: &'a [Option<Moving>],
}

impl Build<'_> {
    /// The fold row `ix` moves with.
    fn fold(&self, ix: usize) -> Option<&Fold> {
        Some(&self.moving.get(ix)?.as_ref()?.fold)
    }

    /// How tall each row is drawn, with rows `row` tall: one that `folds` move, as far as it's
    /// open, whatever room the list has for it, which isn't known yet for a new build.
    pub(super) fn heights(&self, folds: &Folds<Fold>, row: f32) -> Vec<f32> {
        let drawn = |(ix, r): (usize, &Row)| {
            let moving = self.moving.get(ix).and_then(Option::as_ref);
            match moving.and_then(|m| Some((m, folds.openness(&m.fold)?))) {
                Some((m, open)) => curtain(open, m.extent, m.top, m.height),
                // Closed up.
                None if matches!(r, Row::Leaving(_)) => 0.,
                None => r.height(row),
            }
        };
        self.rows.iter().enumerate().map(drawn).collect()
    }
}

/// What a build of the rows has that the one before didn't, and the other way round.
#[derive(Debug, PartialEq)]
struct Change {
    /// For each new row, the old one it is or takes the place of. The rest came.
    was: Vec<Option<usize>>,
    went: Vec<Went>,
}

/// An old row that isn't among the new ones.
#[derive(Debug, PartialEq)]
struct Went {
    row: usize,
    /// Where the nearest row above it that stays was.
    above: usize,
    /// The new row it goes from under: that one, or the last of those that came under it.
    under: usize,
}

fn is_caption(row: &Row) -> bool {
    matches!(row, Row::Item(Selection::Stack(..)))
}

/// Whether `new` takes the place of `old`, gone from there, as a branch's row does its own by
/// the name it had. Any of a commit's rows takes another's, as the commit made its stand-in's.
fn takes_place(old: &Row, new: &Row) -> bool {
    let commits = |row: &Row| {
        matches!(
            row,
            Row::Item(Selection::Commit(..) | Selection::Upstream(..) | Selection::Pending(..))
                | Row::Pending(..)
                | Row::More(..)
                | Row::Fewer(..)
        )
    };
    match (old, new) {
        (Row::Item(Selection::Stack(..)), Row::Item(Selection::Stack(..)))
        | (Row::Item(Selection::Branch(..)), Row::Item(Selection::Branch(..)))
        | (Row::Item(Selection::Section(..)), Row::Item(Selection::Section(..)))
        | (Row::RestsOn(..), Row::RestsOn(..)) => true,
        _ => commits(old) && commits(new),
    }
}

fn compare(old: Build, new: Build) -> Change {
    // The new rows with each key, the first last. Rows that share one, as a commit on two
    // branches does, pair up with the old ones in order, or those left over would come every time.
    let mut now: HashMap<&RowKey, Vec<usize>> = HashMap::new();
    for (ix, key) in new.keys.iter().enumerate().rev() {
        if let Some(key) = key {
            now.entry(key).or_default().push(ix);
        }
    }
    // Where each old row is now, and where each new one was.
    let mut is: Vec<Option<usize>> = (old.keys.iter())
        .map(|key| now.get_mut(key.as_ref()?)?.pop())
        .collect();
    let mut was = vec![None; new.rows.len()];
    for (ix, is) in is.iter().enumerate() {
        if let Some(was) = is.and_then(|is| was.get_mut(is)) {
            *was = Some(ix);
        }
    }
    // The rows that came, by the row above them that stays. One a fold opening brings has no
    // row's place.
    let mut came: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut stays = None;
    for (ix, was) in was.iter().enumerate() {
        match (was, stays) {
            (Some(_), _) => stays = Some(ix),
            (None, Some(stays)) if new.fold(ix).is_none() => {
                came.entry(stays).or_default().push(ix)
            }
            (None, _) => {}
        }
    }
    let mut stays = None;
    for (ix, (is, row)) in is.iter_mut().zip(old.rows).enumerate() {
        if is.is_some() {
            stays = *is;
            continue;
        }
        let Some(came) = stays.and_then(|stays| came.get_mut(&stays)) else {
            continue;
        };
        let place = |ix: &usize| new.rows.get(*ix).is_some_and(|new| takes_place(row, new));
        if let Some(at) = came.iter().position(place) {
            let at = came.remove(at);
            *is = Some(at);
            if let Some(was) = was.get_mut(at) {
                *was = Some(ix);
            }
        }
    }
    let mut went = Vec::new();
    let mut stays = None;
    for (row, is) in is.iter().enumerate() {
        let Some((above, is)) = (match is {
            Some(is) => {
                stays = Some((row, *is));
                continue;
            }
            None => stays,
        }) else {
            continue;
        };
        let under = (new.rows.iter().zip(&was).enumerate().skip(is + 1))
            .take_while(|(_, (row, was))| was.is_none() && (is_caption(row) || of_a_branch(row)))
            .last();
        went.push(Went {
            row,
            above,
            under: under.map_or(is, |(ix, _)| ix),
        });
    }
    Change { was, went }
}

/// Whether `row` closes up and opens: one of a card's own, not its heading, nor what parts its
/// rows or shows only while something's moved. Nor what isn't in the workspace, as the one it
/// went from can't say how to draw it.
fn folds(row: &Row) -> bool {
    match row {
        Row::Item(item) => !matches!(
            item,
            Selection::Project(_)
                | Selection::Mesh(..)
                | Selection::Section(_, Section::Inactive | Section::Mesh)
        ),
        Row::More(..) | Row::Fewer(..) | Row::Pending(..) | Row::RestsOn(..) | Row::Empty(..) => {
            true
        }
        _ => false,
    }
}

/// The project whose card each of `rows` is in.
fn cards(rows: &[Row]) -> Vec<Option<&ProjectId>> {
    (rows.iter())
        .scan(None, |card, row| {
            if let Row::Item(Selection::Project(id)) = row {
                *card = Some(id);
            }
            Some(*card)
        })
        .collect()
}

impl Navigator {
    /// The workspaces the rows built now are from, by project, whose rows close up and open as
    /// they go and come. None while something's moved, when every row slides from where it was,
    /// nor where the rows aren't the cards'.
    fn built_from(&self, cx: &App) -> HashMap<ProjectId, Rc<Workspace>> {
        let store = self.store.read(cx);
        if store.moving.is_some()
            || store.landing().is_some()
            || store.dragging.is_some()
            || self.filtering(cx)
            || self.rows_scope(cx).is_some()
        {
            return HashMap::new();
        }
        (store.projects.iter().filter(|entry| entry.expanded))
            .filter_map(|entry| Some((entry.id.clone(), entry.workspace.clone()?)))
            .collect()
    }

    /// List in `rows`, just built, those that went since the last build until they've closed up,
    /// and have those that came open. Only what starts on screen moves, and nothing above the
    /// row that's to hold `still` under the pointer.
    pub(super) fn follow_rows(&mut self, rows: &mut Rows, still: Option<usize>, cx: &App) {
        rows.from = self.built_from(cx);
        let built = &self.built;
        let under_way = |m: &Moving| matches!(m.fold, Fold::Left(_) | Fold::Came(_));
        if built.from.is_empty()
            || rows.from.is_empty()
            || (rows.rows == built.rows && !built.moving.iter().flatten().any(under_way))
        {
            return;
        }
        let keys = row_keys(&rows.rows, self.store.read(cx));
        let old = built.last();
        let new = Build {
            rows: &rows.rows,
            keys: &keys,
            moving: &rows.moving,
        };
        let change = compare(old, new);
        let n = self.changes + 1;
        let moves = |above: usize| {
            still.is_none_or(|still| above >= still) && self.on_screen(Some(above), cx)
        };
        let loaded = |card: &Option<&ProjectId>| {
            (card.as_ref())
                .is_some_and(|id| built.from.contains_key(*id) && rows.from.contains_key(*id))
        };

        let was_in = cards(old.rows);
        let mut left: Vec<(usize, Rc<Left>)> = (change.went.iter())
            .filter_map(|went| {
                let left = match old.rows.get(went.row)? {
                    Row::Leaving(left) => left.clone(),
                    row => {
                        let card = was_in.get(went.row).filter(|card| loaded(card))?;
                        let goes = folds(row) && old.fold(went.row).is_none() && moves(went.above);
                        let from = built.from.get((*card)?).filter(|_| goes)?;
                        Rc::new(self.left(went.row, Fold::Left(n), from)?)
                    }
                };
                Some((went.under, left))
            })
            .take(MOVING_ROWS)
            .collect();
        left.sort_by_key(|(under, _)| *under);
        // Those that start to go above the row to scroll to go at once unless it's in view, as the
        // list scrolls to it by how tall they are before they close.
        let selection = (self.store.read(cx).selection.as_ref()).filter(|_| self.reveal_selection);
        let revealed = (new.rows.iter())
            .position(|row| matches!(row, Row::Item(item) if Some(item) == selection));
        let in_view = |to: usize| {
            let view = self.list.viewport_bounds();
            (change.was.get(to).copied().flatten())
                .and_then(|was| self.list.bounds_for_item(was))
                .is_some_and(|row| row.top() >= view.top() && row.bottom() <= view.bottom())
        };
        if let Some(to) = revealed.filter(|to| !in_view(*to)) {
            left.retain(|(under, left)| *under >= to || left.fold != Fold::Left(n));
        }

        let is_in = cards(new.rows);
        let mut opening: Vec<(Fold, Range<usize>)> = Vec::new();
        let mut above = None;
        for (ix, (row, was)) in new.rows.iter().zip(&change.was).enumerate() {
            above = was.or(above);
            let fold = match was {
                Some(was) => (old.fold(*was).cloned()).filter(|f| matches!(f, Fold::Came(_))),
                None => {
                    (is_in.get(ix).is_some_and(loaded) && folds(row) && above.is_some_and(moves))
                        .then_some(Fold::Came(n))
                }
            };
            let Some(fold) = fold.filter(|_| new.fold(ix).is_none()) else {
                continue;
            };
            match opening.last_mut() {
                Some((last, span)) if *last == fold && span.end == ix => span.end += 1,
                _ => opening.push((fold, ix..ix + 1)),
            }
        }
        // Many rows come at once, as the list would draw every one while they open. So do those
        // that would push the row to scroll to out of view, or hold it there, as the list scrolls
        // by how tall the rows are before they open.
        let few = opening.iter().map(|(_, span)| span.len()).sum::<usize>() <= MOVING_ROWS;
        opening.retain(|(_, span)| {
            let shows = |to: usize| {
                let above = (change.was.get(..span.start)?.iter().rev()).find_map(|was| *was)?;
                let tall = span_height(new.rows, span.start..to + 1, self.row);
                Some(tall <= self.room_under(above, cx)?)
            };
            let opens =
                few && revealed.is_none_or(|to| to < span.start || shows(to) != Some(false));
            if !opens {
                // Those already opening are measured again, as tall as they are.
                for was in change.was.get(span.clone()).into_iter().flatten().flatten() {
                    self.list.splice(*was..*was + 1, 1);
                }
            }
            opens
        });

        let starts = left.iter().any(|(_, left)| left.fold == Fold::Left(n))
            || opening.iter().any(|(fold, _)| *fold == Fold::Came(n));
        if starts {
            let mut steps = stepped(&built.row_keys, &built.insets, &keys, &rows.insets);
            // What's between two rows goes by the one above it, so one that takes another's
            // place isn't the same.
            steps.retain(|key, _| !matches!(key, RowKey::After(_)));
            self.changes = n;
            self.steps.start(steps, cx);
            self.folds.start(Fold::Left(n), false, cx);
            self.folds.start(Fold::Came(n), true, cx);
        }
        for (fold, span) in opening {
            if self.folds.openness(&fold).is_some() {
                let above = span.start.checked_sub(1);
                rows.move_with(&fold, span, above);
            }
        }
        left.retain(|(_, left)| self.folds.closing(&left.fold));
        // From the last on, so the places found hold.
        let runs = left.chunk_by(|(a, one), (b, next)| a == b && one.fold == next.fold);
        for run in runs.rev() {
            rows.insert_left(run);
        }
    }

    /// Row `ix` of the last build, to close up with `fold`.
    fn left(&self, ix: usize, fold: Fold, from: &Rc<Workspace>) -> Option<Left> {
        let built = &self.built;
        Some(Left {
            row: built.rows.get(ix)?.clone(),
            key: built.row_keys.get(ix)?.clone()?,
            inset: *built.insets.get(ix)?,
            guides: built.guides.get(ix)?.iter().map(|guide| guide.at).collect(),
            tip: *built.tips.get(ix)?,
            open: self.section_open(ix),
            fold,
            from: from.clone(),
        })
    }

    /// The workspace the row being drawn was in, if it's closing up.
    pub(super) fn left_from(&self) -> Option<&Workspace> {
        match self.built.rows.get(self.drawing_left.get()?)? {
            Row::Leaving(left) => Some(&left.from),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{Build, Change, Went, compare};
    use crate::backend::model::build::{full, id};
    use crate::navigator::rows::{Fold, Moving, Row, RowKey};
    use crate::state::{NewAt, ProjectId, Selection};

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

    fn more(name: &str) -> Row {
        Row::More(project(), Some(full(&format!("refs/heads/{name}"))), 1)
    }

    /// What changes as `old` becomes `new`, with the rows `unfolding` brings in a moving fold.
    fn change(old: &[Row], new: &[Row], unfolding: &[usize]) -> Change {
        let keys = |rows: &[Row]| -> Vec<Option<RowKey>> {
            (rows.iter())
                .scan(None, |above: &mut Option<RowKey>, row| {
                    let key = match row {
                        Row::Item(item) => Some(RowKey::Item(item.clone())),
                        Row::More(p, name, _) => Some(RowKey::Fold(p.clone(), name.clone())),
                        Row::Gap => Some(RowKey::Gap(Box::new(above.clone()?))),
                        _ => Some(RowKey::After(Box::new(above.clone()?))),
                    };
                    above.clone_from(&key);
                    Some(key)
                })
                .collect()
        };
        let moving = |ix: usize| {
            unfolding.contains(&ix).then_some(Moving {
                fold: Fold::Drawer,
                top: 0.,
                height: 0.,
                extent: 0.,
                room: 0.,
                above: None,
            })
        };
        let build = |rows, keys, moving| Build { rows, keys, moving };
        compare(
            build(old, &keys(old), &[]),
            build(
                new,
                &keys(new),
                &(0..new.len()).map(moving).collect::<Vec<_>>(),
            ),
        )
    }

    fn came(change: &Change) -> Vec<usize> {
        (change.was.iter().enumerate())
            .filter_map(|(ix, was)| was.is_none().then_some(ix))
            .collect()
    }

    fn went(change: &Change) -> HashSet<usize> {
        change.went.iter().map(|went| went.row).collect()
    }

    #[test]
    fn a_branch_goes_with_its_commits_from_under_the_row_above() {
        let old = [heading(), branch("a"), branch("b"), commit(1), branch("c")];
        let at = |row| Went {
            row,
            above: 1,
            under: 1,
        };
        assert_eq!(
            change(&old, &[heading(), branch("a"), branch("c")], &[]).went,
            [at(2), at(3)],
            "the branch and its commit were next to each other, so they close up as one"
        );
    }

    #[test]
    fn the_last_branch_of_a_card_goes_from_inside_it() {
        let next = Row::Item(Selection::Project(ProjectId::from("q")));
        let between = Row::Between(project());
        let old = [
            heading(),
            branch("a"),
            between,
            branch("b"),
            commit(1),
            Row::Gap,
            next.clone(),
        ];
        let change = change(&old, &[heading(), branch("a"), Row::Gap, next], &[]);
        let under = |row| (change.went.iter().find(|went| went.row == row)).map(|went| went.under);
        assert_eq!(
            (under(3), under(4)),
            (Some(1), Some(1)),
            "the gap after the card is now under the branch above, and what goes stays above it"
        );
    }

    #[test]
    fn it_goes_from_under_the_commits_that_open_above_it() {
        let old = [heading(), branch("a"), branch("b"), commit(2)];
        let new = [heading(), branch("a"), commit(1)];
        let at = |row| Went {
            row,
            above: 1,
            under: 2,
        };
        assert_eq!(
            change(&old, &new, &[2]).went,
            [at(2), at(3)],
            "the branch above opens as it's selected instead, and keeps its commits under it, \
             none of which takes the place of one that goes"
        );
    }

    #[test]
    fn a_caption_goes_once_one_branch_of_its_stack_is_left() {
        let old = [heading(), stack("b"), branch("a"), branch("b")];
        let change = change(&old, &[heading(), branch("a")], &[]);
        let under: Vec<_> = (change.went.iter())
            .map(|went| (went.row, went.under))
            .collect();
        assert_eq!(
            under,
            [(1, 0), (3, 1)],
            "the caption closes up over the branch left, and the other one under it"
        );
    }

    #[test]
    fn a_caption_another_takes_the_place_of_stays() {
        let old = [heading(), stack("c"), branch("a"), branch("b"), branch("c")];
        let new = [heading(), stack("b"), branch("a"), branch("b")];
        let change = change(&old, &new, &[]);
        assert_eq!(went(&change), HashSet::from([4]), "only the branch goes");
        assert!(
            came(&change).is_empty(),
            "the stack still has its caption, named by the branch at its bottom now"
        );
    }

    #[test]
    fn a_branch_opens_where_it_came() {
        let old = [heading(), branch("a"), branch("c")];
        let new = [heading(), branch("a"), branch("b"), commit(1), branch("c")];
        let change = change(&old, &new, &[]);
        assert_eq!(came(&change), [2, 3], "with its commit");
        assert!(change.went.is_empty(), "nothing goes");
    }

    #[test]
    fn a_commit_takes_the_place_of_its_stand_in() {
        let stand_in = Row::Item(Selection::Pending(
            project(),
            0,
            NewAt::Top(full("refs/heads/a")),
        ));
        let old = [heading(), branch("a"), stand_in, commit(2)];
        let new = [heading(), branch("a"), commit(3), commit(2)];
        assert_eq!(
            change(&old, &new, &[]),
            Change {
                was: vec![Some(0), Some(1), Some(2), Some(3)],
                went: Vec::new()
            },
            "with nothing to open or close up"
        );
    }

    #[test]
    fn rows_that_share_a_key_stay() {
        let old = [
            heading(),
            branch("a"),
            commit(1),
            branch("b"),
            commit(1),
            commit(2),
        ];
        let change = change(&old, &old[..5], &[]);
        assert!(
            came(&change).is_empty(),
            "a commit on two branches is still on both"
        );
        assert_eq!(went(&change), HashSet::from([5]), "only the last goes");
    }

    #[test]
    fn what_goes_is_placed_by_the_row_above_it_in_each_build() {
        let old = [
            heading(),
            branch("a"),
            commit(1),
            branch("b"),
            commit(2),
            branch("c"),
        ];
        let change = change(&old, &[heading(), branch("b"), branch("c")], &[]);
        let placed: Vec<_> = (change.went.iter())
            .map(|went| (went.row, went.above, went.under))
            .collect();
        assert_eq!(
            placed,
            [(1, 0, 0), (2, 0, 0), (4, 3, 1)],
            "under b, the fourth row before and the second now"
        );
    }

    #[test]
    fn a_renamed_branch_keeps_its_rows() {
        let rests_on = |name: &str| match branch(name) {
            Row::Item(item) => Row::RestsOn(item, None),
            row => row,
        };
        let card = |name: &str| [heading(), branch("a"), branch(name), rests_on(name)];
        assert_eq!(
            change(&card("new"), &card("cart"), &[]),
            Change {
                was: vec![Some(0), Some(1), Some(2), Some(3)],
                went: Vec::new()
            },
            "with no commits to follow it by either, so it's renamed in place"
        );
    }

    #[test]
    fn the_next_commit_takes_the_place_of_the_fold_after_one_went() {
        let old = [heading(), branch("a"), commit(1), commit(2), more("a")];
        let new = [heading(), branch("a"), commit(2), commit(3)];
        let change = change(&old, &new, &[]);
        assert_eq!(went(&change), HashSet::from([2]), "only the first goes");
        assert!(
            came(&change).is_empty(),
            "the last one folded away shows where the fold was"
        );
    }
}
