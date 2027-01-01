//! The commit composer: which changes go in, the message, and the branch they land on.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};

use gpui::{
    AnyElement, AnyWindowHandle, App, Context, Entity, Focusable as _, Toggled, WeakEntity, Window,
    canvas, prelude::*,
};

use super::lines::{changed, changed_between};
use super::{ChecksChanged, Detail, DiffKey, page};
use crate::backend::{
    self, Branch, Checkout, CommitId, CommitTo, DiffBody, DiffSource, FileChange, FileDiff,
    FullName, Hunk, HunkKey, LineKind, PushState, Selected, ai, short_ref,
};
use crate::palette::Choice;
use crate::state::{NewAt, Overlay, ProjectId, Selection, Store, snack};
use crate::theme::Theme;
use crate::transfer::{Changes, Move, Moving, Op, Stop};
use crate::ui::message_editor::{COMMIT_PLACEHOLDERS, MessageEditor, MessageSize};
use crate::ui::text_input::InputEvent;
use crate::ui::{
    ButtonStyle, Icon, Tooltip, button, commit_box, commit_title, icon_button, plural, select_led,
    select_led_disabled,
};

/// The message box's text while a commit's being amended.
pub(super) struct AmendMessage {
    /// The change ID of the commit it came from, `None` at a row that's no commit to amend.
    into: Option<String>,
    /// As the box showed it, to tell whether it was rewritten.
    loaded: String,
}

/// What the next commit leaves out of the uncommitted changes; the rest goes in.
#[derive(Default)]
pub(super) struct Checks {
    /// Uncommitted paths left out of the next commit.
    unchecked: HashSet<String>,
    /// Hunks left out of the next commit, in files that are otherwise in.
    unchecked_hunks: HashSet<(String, HunkKey)>,
    /// Hunks only some of whose changed lines go in the next commit: those lines by their
    /// index in the hunk, and the [`fingerprint`] of the lines they index.
    line_picks: HashMap<(String, HunkKey), (BTreeSet<usize>, u64)>,
    /// The uncommitted paths listed since the composer opened. A file that turns up after, as
    /// an agent writes one, starts out: nobody picked it. `None` while it's closed, but where
    /// it starts unchecked, leaving it for another checkout keeps them until it opens again,
    /// to tell what was checked from what's new.
    known: Option<HashSet<String>>,
    /// What pressing the lines' numbers last checked or unchecked, until anything else does.
    pub(super) run: Option<LineRun>,
}

/// The lines of one file from the one whose number was clicked last to the one ⇧-click or
/// dragging went on to, which go in the next commit or out of it as the first did.
pub(super) struct LineRun {
    /// The file, by path, and its patch's fingerprint: the lines go by their place in it.
    path: String,
    fingerprint: u64,
    from: (HunkKey, usize),
    to: (HunkKey, usize),
    /// The file's lines that were in once the first was clicked, which the others go back to
    /// when the run no longer reaches them.
    clicked: HashSet<(HunkKey, usize)>,
}

/// How a line's number is pressed to check or uncheck it.
pub(super) enum LinePress {
    /// The line alone.
    Click,
    /// The lines from the one clicked last to it, or it alone if that's in another file.
    ShiftClick,
    /// The pointer dragged on to it from a press, which takes the lines between.
    Drag,
}

impl Checks {
    pub(super) fn file_check(&self, path: &str) -> Toggled {
        if self.unchecked.contains(path) || self.is_new(path) {
            Toggled::False
        } else if (self.unchecked_hunks.iter()).any(|(p, _)| p == path)
            || self.line_picks.keys().any(|(p, _)| p == path)
        {
            Toggled::Mixed
        } else {
            Toggled::True
        }
    }

    pub(super) fn hunk_check(&self, path: &str, key: HunkKey) -> Toggled {
        let entry = (path.to_owned(), key);
        if self.unchecked.contains(path) || self.unchecked_hunks.contains(&entry) {
            Toggled::False
        } else if self.line_picks.contains_key(&entry) {
            Toggled::Mixed
        } else {
            Toggled::True
        }
    }

    /// How much of `paths` goes in the next commit, if there are any.
    pub(super) fn all_check(&self, paths: &[impl AsRef<str>]) -> Option<Toggled> {
        let mut checks = paths.iter().map(|path| self.file_check(path.as_ref()));
        let first = checks.next()?;
        Some(match checks.all(|check| check == first) {
            true => first,
            false => Toggled::Mixed,
        })
    }

    /// Whether any of a hunk goes in the next commit.
    pub(super) fn hunk_checked(&self, path: &str, key: HunkKey) -> bool {
        self.hunk_check(path, key) != Toggled::False
    }

    /// Whether the line at index `line` of a hunk goes in the next commit.
    pub(super) fn line_checked(&self, path: &str, key: HunkKey, line: usize) -> bool {
        match self.hunk_check(path, key) {
            Toggled::Mixed => (self.line_picks.get(&(path.to_owned(), key)))
                .is_some_and(|(lines, _)| lines.contains(&line)),
            check => check == Toggled::True,
        }
    }

    /// Whether `path` turned up since the composer opened, and isn't in the next commit yet.
    fn is_new(&self, path: &str) -> bool {
        (self.known.as_ref()).is_some_and(|known| !known.contains(path))
    }

    fn is_empty(&self) -> bool {
        self.known.is_none()
            && self.unchecked.is_empty()
            && self.unchecked_hunks.is_empty()
            && self.line_picks.is_empty()
    }

    /// Leave out each of `files` that isn't known, which is all of them unless the composer
    /// was left open for another checkout: what was checked there stays checked.
    fn start_unchecked(&mut self, files: &[FileChange]) {
        let known = self.known.take().unwrap_or_default();
        let unknown = (files.iter()).filter(|file| !known.contains(&file.path));
        self.unchecked.extend(unknown.map(|file| file.path.clone()));
    }

    /// Put everything back in.
    fn clear(&mut self) {
        self.unchecked.clear();
        self.unchecked_hunks.clear();
        self.line_picks.clear();
        self.known = None;
    }

    /// Put changed line `line` of `file`, by its hunk and index in it, in the next commit or
    /// take it out, with the others `press` takes. Whether that did anything.
    fn press_line(&mut self, file: &FileDiff, line: (HunkKey, usize), press: LinePress) -> bool {
        let path = &file.file.path;
        match (press, self.run.as_mut().filter(|run| run.path == *path)) {
            (LinePress::Drag, None) => return false,
            (LinePress::Drag, Some(run)) if run.to == line => return false,
            (LinePress::Drag | LinePress::ShiftClick, Some(run)) => run.to = line,
            _ => {
                let mut clicked: HashSet<_> = changed(file)
                    .filter(|(key, ix)| self.line_checked(path, *key, *ix))
                    .collect();
                if !clicked.remove(&line) {
                    clicked.insert(line);
                }
                self.run = Some(LineRun {
                    path: path.clone(),
                    fingerprint: file.fingerprint,
                    from: line,
                    to: line,
                    clicked,
                });
            }
        }
        let Some(run) = &self.run else {
            return false;
        };
        let mut lines = run.clicked.clone();
        for line in changed_between(file, run.from, run.to) {
            match run.clicked.contains(&run.from) {
                true => lines.insert(line),
                false => lines.remove(&line),
            };
        }
        self.set_lines(file, &lines);
        true
    }

    /// Have `lines` of `file` in the next commit, and no others of it.
    fn set_lines(&mut self, file: &FileDiff, lines: &HashSet<(HunkKey, usize)>) {
        let path = &file.file.path;
        self.unchecked.remove(path);
        for hunk in file.hunks() {
            let entry = (path.clone(), hunk.key);
            self.unchecked_hunks.remove(&entry);
            self.line_picks.remove(&entry);
            let (picked, out): (BTreeSet<usize>, BTreeSet<usize>) = (hunk.lines.iter().enumerate())
                .filter(|(_, line)| line.kind != LineKind::Context)
                .map(|(ix, _)| ix)
                .partition(|ix| lines.contains(&(hunk.key, *ix)));
            if picked.is_empty() {
                self.unchecked_hunks.insert(entry);
            } else if !out.is_empty() {
                self.line_picks.insert(entry, (picked, fingerprint(hunk)));
            }
        }
        self.settle(path, file.hunks());
    }

    /// Carry what's left out over to a reload of the worktree diff, `files`.
    pub(super) fn reconcile(&mut self, files: &[FileDiff]) {
        // A run ends once its file changes, even if it changes back: other lines of it may be in
        // the commit by then.
        self.run.take_if(|run| {
            let file = files.iter().find(|f| f.file.path == run.path);
            file.is_none_or(|file| file.fingerprint != run.fingerprint)
        });
        // A file left out stays out while it's gone, as an agent's `git stash` and `git stash
        // pop` take it away and bring it back.
        let present: HashSet<&str> = files.iter().map(|f| f.file.path.as_str()).collect();
        if let Some(known) = &mut self.known {
            for path in &present {
                if known.insert((*path).to_owned()) {
                    self.unchecked.insert((*path).to_owned());
                }
            }
        }
        let find_hunk =
            |path: &str, key: HunkKey| file_hunks(files, path).iter().find(|h| h.key == key);
        // A hunk left out stays out when an edit renumbers it: what's out now is every
        // hunk over the same committed lines.
        let renumbered = |path: &str, key: HunkKey| {
            (file_hunks(files, path).iter())
                .map(|hunk| hunk.key)
                .filter(move |now| covers_same_lines(*now, key))
        };
        self.unchecked_hunks = (self.unchecked_hunks.iter())
            .flat_map(|(path, key)| match find_hunk(path, *key) {
                Some(_) => vec![(path.clone(), *key)],
                None => renumbered(path, *key)
                    .map(|now| (path.clone(), now))
                    .collect(),
            })
            .collect();
        // Picked lines hold only while their hunk's lines stay the same. A hunk whose lines
        // changed is left out rather than taken whole: committing lines that weren't
        // picked is the worse mistake.
        let current = |path: &str, key: HunkKey| find_hunk(path, key).map(fingerprint);
        let stale: Vec<(String, HunkKey)> = (self.line_picks.iter())
            .filter(|((path, key), (_, print))| current(path, *key) != Some(*print))
            .map(|(entry, _)| entry.clone())
            .collect();
        for (path, key) in stale {
            self.line_picks.remove(&(path.clone(), key));
            let out: Vec<_> = renumbered(&path, key)
                .map(|now| (path.clone(), now))
                .collect();
            self.unchecked_hunks.extend(out);
        }
        let partly: HashSet<String> = (self.unchecked_hunks.iter())
            .map(|(path, _)| path.clone())
            .filter(|path| present.contains(path.as_str()))
            .collect();
        for path in partly {
            self.settle(&path, file_hunks(files, &path));
        }
    }

    /// A file with every one of its `hunks` left out is left out whole, as unchecking it does.
    /// No hunks say nothing, as while another checkout's diff is still shown.
    fn settle(&mut self, path: &str, hunks: &[Hunk]) {
        if hunks.is_empty() {
            return;
        }
        let out =
            (hunks.iter()).all(|hunk| self.unchecked_hunks.contains(&(path.to_owned(), hunk.key)));
        if out {
            self.unchecked_hunks
                .retain(|(hunk_path, _)| hunk_path != path);
            self.unchecked.insert(path.to_owned());
        }
    }
}

fn file_hunks<'a>(files: &'a [FileDiff], path: &str) -> &'a [Hunk] {
    (files.iter().find(|f| f.file.path == path)).map_or(&[], FileDiff::hunks)
}

/// Once an operation the composer started lands: `f` on the pane in `window`, unless it has
/// moved on from `project` by then.
fn after_landing(
    detail: &WeakEntity<Detail>,
    window: AnyWindowHandle,
    project: &ProjectId,
    cx: &mut App,
    f: impl FnOnce(&mut Detail, &mut Window, &mut Context<Detail>),
) {
    window
        .update(cx, |_, window, cx| {
            detail.update(cx, |detail, cx| {
                if detail.checks_project.as_ref() == Some(project) {
                    f(detail, window, cx)
                }
            })
        })
        .ok();
}

/// Once what the composer committed from `project`'s checkout `worktree` landed, with the
/// pane moved on to another checkout, the checks kept for coming back to it go. The one
/// shown has none kept.
fn forget_checks_left(
    detail: &WeakEntity<Detail>,
    project: &ProjectId,
    worktree: &Checkout,
    cx: &mut App,
) {
    (detail.update(cx, |detail, _| {
        (detail.other_checks).remove(&(Some(project.clone()), worktree.clone()))
    }))
    .ok();
}

/// The commit whose message is being edited: its project, its change ID, and what a plain
/// Git amend keeps of it when it gives it a new ID, as the selection follows it by.
pub(super) type Reworded = (ProjectId, String, String);

/// Whether `commit` of `project` is the one being reworded: by its change ID, or by what an
/// amend keeps of it once no commit has that ID, as the selection follows it, and not a
/// cherry-picked copy, which keeps that too.
pub(super) fn rewords(
    reworded: &Reworded,
    project: &ProjectId,
    commit: &backend::Commit,
    store: &Store,
) -> bool {
    let (of, key, authored) = reworded;
    let gone = || (store.workspace(project)).is_some_and(|ws| ws.commits().all(|c| c.key != *key));
    of == project && (*key == commit.key || (*authored == commit.authored && gone()))
}

/// A hunk's lines, as kinds and text, hashed: what line picks index into.
fn fingerprint(hunk: &Hunk) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    for line in &hunk.lines {
        (line.kind, &*line.text).hash(&mut hasher);
    }
    hasher.finish()
}

/// Whether two hunks touch any of the same lines of the committed side, or lines next to
/// them: leaning toward yes keeps what was left out of a commit out of it.
fn covers_same_lines(a: HunkKey, b: HunkKey) -> bool {
    let lines = |key: HunkKey| {
        let start = key.0.old_start;
        start.saturating_sub(1)..start + key.0.old_lines.max(1) + 1
    };
    let (a, b) = (lines(a), lines(b));
    a.start < b.end && b.start < a.end
}

impl Detail {
    /// Close the composer for `project`'s checkout `worktree` to show next. The checks of the
    /// one left wait for coming back, as looking elsewhere shouldn't put back in what was
    /// left out of the next commit.
    pub(super) fn switch_checkout(
        &mut self,
        project: Option<ProjectId>,
        worktree: Checkout,
        cx: &mut Context<Self>,
    ) {
        self.stop_committing(cx);
        self.amend_message = None;
        let left = (self.checks_project.take(), self.checks_worktree.clone());
        let next = (self.other_checks)
            .remove(&(project.clone(), worktree.clone()))
            .unwrap_or_default();
        let mut checks = std::mem::replace(&mut self.checks, next);
        // Opened again, the composer starts from what's there then.
        if !self.store.read(cx).prefs.composer_starts_unchecked {
            checks.known = None;
        }
        if !checks.is_empty() {
            self.other_checks.insert(left.clone(), checks);
        }
        // A message the AI was still writing goes back to what was written by hand.
        if let (Some((_, notes)), (Some(project), worktree)) = (self.writing.take(), left) {
            (self.store).update(cx, |store, _| {
                store.drafts.insert((project, worktree), notes)
            });
        }
        (self.checks_project, self.checks_worktree) = (project, worktree);
        // The message being written there, as checks are.
        let key = (self.checks_project.clone()).map(|p| (p, self.checks_worktree.clone()));
        let drafts = &self.store.read(cx).drafts;
        let draft = key
            .and_then(|key| drafts.get(&key).cloned())
            .unwrap_or_default();
        self.message.update(cx, |input, cx| input.load(draft, cx));
        self.composing = false;
        self.checks_changed(cx);
    }

    /// Take up the message a pinned tile's detail was editing, once this detail shows it.
    pub(super) fn restore_reword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reworded = (self.page.files_mut()).and_then(|files| files.reworded.take());
        if reworded.is_some() {
            self.open_reword(reworded, window, cx);
        }
    }

    /// Hand `page` the message a pinned tile's detail is editing, as it goes, for
    /// [`Detail::restore_reword`].
    pub(super) fn reword_left(&mut self, page: &mut page::PageState, cx: &App) {
        if let (Some(files), Some((_, input, _))) = (page.files_mut(), self.rewording.take()) {
            files.reworded = Some(input.read(cx).text(cx));
        }
    }

    pub(super) fn close_composer(&mut self, cx: &mut Context<Self>) {
        self.stop_committing(cx);
        self.new_branch_name = None;
        self.composing = false;
        // A message still being written would land in whatever the box shows next.
        if let Some((_, notes)) = self.writing.take() {
            self.message
                .update(cx, |input, cx| input.set_text(notes, cx));
        }
        self.checks.clear();
        self.checks_changed(cx);
    }

    /// The checks changed other than by pressing a line's number, so ⇧-click has no line to
    /// run from: going on from the one clicked before would undo that change.
    fn checks_changed(&mut self, cx: &mut Context<Self>) {
        self.checks.run = None;
        cx.emit(ChecksChanged);
        cx.notify();
    }

    /// The checked uncommitted changes: checked files, narrowed to their checked hunks and
    /// lines. All of them while the composer is closed.
    pub fn selected_changes(&self, cx: &App) -> Vec<Selected> {
        let Some((project, worktree)) = self.selected_checkout() else {
            return Vec::new();
        };
        let store = self.store.read(cx);
        let files = (store.workspace(&project))
            .and_then(|ws| ws.uncommitted_in(&worktree))
            .unwrap_or_default();
        // Only the open composer checks files; the checks of one left, as on coming back from
        // another checkout, wait for it.
        if !self.composing {
            return files.iter().map(Selected::whole).collect();
        }
        // By path: finding each file in the diff in turn takes time squared in the files, as
        // after an `npm install` with nothing ignored.
        let loaded: HashMap<&str, &FileDiff> = (self.checks_diff().into_iter())
            .flat_map(|diff| diff.files.iter())
            .map(|f| (f.file.path.as_str(), f))
            .collect();
        (files.iter())
            .filter_map(|file| self.selected_change(file, loaded.get(file.path.as_str()).copied()))
            .collect()
    }

    /// What of uncommitted `file`, as `loaded` in the diff, is checked: the file narrowed to
    /// its checked hunks and lines, unless none of it is.
    pub(super) fn selected_change(
        &self,
        file: &FileChange,
        loaded: Option<&FileDiff>,
    ) -> Option<Selected> {
        let hunks = loaded.map_or(&[][..], FileDiff::hunks);
        if self.checks.unchecked.contains(&file.path) || self.checks.is_new(&file.path) {
            return None;
        }
        let partial = self.checks.file_check(&file.path) == Toggled::Mixed;
        // Hunks left out but not loaded to tell which: leave the file alone rather than take
        // all of it.
        if hunks.is_empty() && partial {
            return None;
        }
        let picked: Vec<HunkKey> = (hunks.iter())
            .flat_map(|hunk| match self.checks.hunk_check(&file.path, hunk.key) {
                Toggled::True => vec![hunk.key],
                Toggled::Mixed => (self.checks.line_picks.get(&(file.path.clone(), hunk.key)))
                    .map(|(lines, _)| hunk.picked(lines))
                    .unwrap_or_default(),
                Toggled::False => Vec::new(),
            })
            .collect();
        if picked.is_empty() && !hunks.is_empty() {
            return None;
        }
        Some(Selected {
            // Picked hunks go with the file as the diff read it, whose lines place them, so a
            // write since is refused rather than taking whatever lies there now.
            file: (loaded.filter(|_| partial))
                .map_or(file, |loaded| &loaded.file)
                .clone(),
            hunks: partial.then_some(picked),
            made_by: Vec::new(),
        })
    }

    /// `path` as the diff of the composer's checkout loaded it.
    pub(super) fn loaded_file(&self, path: &str) -> Option<&FileDiff> {
        (self.checks_diff()?.files.iter()).find(|f| f.file.path == path)
    }

    /// The loaded diff when it's of the checkout the checks are about: another's stays on
    /// screen until this one's loads, and shares its paths.
    fn checks_diff(&self) -> Option<&super::LoadedDiff> {
        self.worktree_diff().filter(|diff| {
            self.checks_project.as_ref() == Some(&diff.key.project)
                && diff.key.checkout().as_ref() == Some(&self.checks_worktree)
        })
    }

    /// Whether the open composer's checks own the diff shown: not while another checkout's
    /// is still on screen.
    pub(super) fn composes(&self) -> bool {
        self.composing && self.checks_diff().is_some()
    }

    /// Check or uncheck, as a click on its checkbox does, the current file in the file list, or
    /// in the diff the hunk under the cursor, else the current file, and go on to the next one,
    /// so holding the key checks or unchecks them all. Not files picked together, which go
    /// at once.
    pub(super) fn toggle_cursor_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_list = self.files_focus.is_focused(window);
        let hunk = (self.cursor.at.near()).filter(|_| !in_list);
        let at = match hunk {
            Some(_) => self.cursor.in_file(),
            None => self.current_file(),
        };
        let Some(file) = (self.checks_diff()).and_then(|diff| diff.files.get(at?)) else {
            return;
        };
        let path = file.file.path.clone();
        let hunk = hunk.and_then(|hunk| Some(file.hunks().get(hunk)?.key));
        match hunk {
            Some(key) => self.toggle_hunk(&path, key, cx),
            // The files selected with it go as it goes.
            None if (self.page.files()).is_some_and(|files| files.file_picks.contains(&path)) => {
                let check = self.checks.file_check(&path) == Toggled::False;
                let picks = (self.page.files()).map_or_else(Vec::new, |f| f.file_picks.to_vec());
                return self.set_checked(picks, check, cx);
            }
            None => self.toggle_checked(&path, cx),
        }
        match in_list {
            true => self.move_file(1, false, cx),
            false => self.move_past(cx),
        }
    }

    pub(super) fn toggle_hunk(&mut self, path: &str, key: HunkKey, cx: &mut Context<Self>) {
        let hunks = self
            .loaded_file(path)
            .map_or(&[][..], FileDiff::hunks)
            .to_vec();
        let entry = (path.to_owned(), key);
        let checks = &mut self.checks;
        if checks.line_picks.remove(&entry).is_some() {
            // Partly in: all of it now.
        } else if checks.unchecked.remove(path) {
            // The file was out as a whole: only this hunk of it comes in.
            let others = hunks.iter().filter(|hunk| hunk.key != key);
            (checks.unchecked_hunks).extend(others.map(|hunk| (path.to_owned(), hunk.key)));
        } else if !checks.unchecked_hunks.remove(&entry) {
            checks.unchecked_hunks.insert(entry);
        }
        checks.settle(path, &hunks);
        self.checks_changed(cx);
    }

    /// Check or uncheck a changed line of the file at `path`, as [`Checks::press_line`] does.
    pub(super) fn check_line(
        &mut self,
        path: &str,
        line: (HunkKey, usize),
        press: LinePress,
        cx: &mut Context<Self>,
    ) -> bool {
        let files = self.checks_diff().map(|diff| diff.files.clone());
        let file = (files.iter().flat_map(|files| files.iter())).find(|f| f.file.path == path);
        let done = file.is_some_and(|file| self.checks.press_line(file, line, press));
        if done {
            cx.emit(ChecksChanged);
            cx.notify();
        }
        done
    }

    pub fn focus_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compose(true, true, window, cx)
    }

    /// Open the composer, leaving the keys where they are, as the navigator places the commit,
    /// saying whether it opened: not while a commit is being edited, say.
    pub fn open_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.compose(true, false, window, cx);
        self.composing
    }

    /// The commit the navigator is placing, with the keys, for the checkout the composer's on,
    /// while one is. Files dragged are no business of the composer's till they land.
    pub(super) fn committing(&self, cx: &App) -> Option<Move> {
        let (project, worktree) = (self.checks_project.as_ref(), &self.checks_worktree);
        let store = self.store.read(cx);
        (store.moving.clone())
            .filter(|moving| !moving.dragged(store) && places(moving, project, worktree))
    }

    /// The amend the navigator is placing, with the keys, for the checkout the composer's open
    /// on, while one is.
    pub(super) fn amending(&self, cx: &App) -> Option<Move> {
        let (project, worktree) = (self.checks_project.as_ref(), &self.checks_worktree);
        let store = self.store.read(cx);
        (store.moving.clone()).filter(|moving| {
            self.composing && !moving.dragged(store) && amends(moving, project, worktree)
        })
    }

    /// Change the commit the navigator is placing for the checkout the composer's on, if it's
    /// placing one, once the update under way ends, as the composer closes as one lands.
    fn change_committing(&self, change: impl FnOnce(&mut Store) + 'static, cx: &mut App) {
        self.change_placing(places, change, cx);
    }

    /// Change what the navigator is placing for the checkout the composer's on, if `placing`
    /// says it's that, once the update under way ends.
    fn change_placing(
        &self,
        placing: fn(&Move, Option<&ProjectId>, &Checkout) -> bool,
        change: impl FnOnce(&mut Store) + 'static,
        cx: &mut App,
    ) {
        let (store, project) = (self.store.clone(), self.checks_project.clone());
        let worktree = self.checks_worktree.clone();
        cx.defer(move |cx| {
            store.update(cx, |store, cx| {
                if (store.moving.as_ref()).is_some_and(|m| placing(m, project.as_ref(), &worktree))
                {
                    change(store);
                    cx.notify();
                }
            })
        });
    }

    /// Stop placing the commit, or the amend, as the composer it's made from closes.
    fn stop_committing(&self, cx: &mut App) {
        self.change_placing(
            |moving, project, worktree| {
                places(moving, project, worktree) || amends(moving, project, worktree)
            },
            |store| store.moving = None,
            cx,
        );
    }

    /// Show the message of the commit being amended in the box, which holds it till the amend
    /// moves on to another, whose message takes its place, edited or not. Once it's over, the
    /// next commit's message comes back.
    pub(super) fn show_amended_message(&mut self, cx: &mut Context<Self>) {
        let amending = self.amending(cx);
        let Some(moving) = amending else {
            if self.amend_message.take().is_some() {
                let key = (self.checks_project.clone()).map(|p| (p, self.checks_worktree.clone()));
                let draft = (key.and_then(|key| self.store.read(cx).drafts.get(&key).cloned()))
                    .unwrap_or_default();
                self.writing = None;
                self.message.update(cx, |input, cx| input.load(draft, cx));
                cx.notify();
            }
            return;
        };
        let store = self.store.read(cx);
        let commit = (moving.amended(store))
            .and_then(|id| store.find_commit(&moving.project, id))
            .map(|(_, commit)| (commit.key.clone(), commit.message.clone()));
        let (into, message) = commit.unzip();
        match &self.amend_message {
            Some(shown) if shown.into == into => return,
            Some(_) => self.writing = None,
            // A message being written for the next commit goes back to what was written by hand.
            None => {
                if let (Some((_, notes)), Some(project)) =
                    (self.writing.take(), self.checks_project.clone())
                {
                    let key = (project, self.checks_worktree.clone());
                    (self.store).update(cx, |store, _| store.drafts.insert(key, notes));
                }
            }
        }
        // First, so the box's change isn't taken for the next commit's message.
        self.amend_message = Some(AmendMessage {
            into,
            loaded: String::new(),
        });
        (self.message).update(cx, |input, cx| input.load(message.unwrap_or_default(), cx));
        let loaded = self.message.read(cx).text(cx);
        if let Some(shown) = &mut self.amend_message {
            shown.loaded = loaded;
        }
        cx.notify();
    }

    /// Commit where the navigator's placing the commit, once its message is written; till then,
    /// write it. As Return does there.
    pub fn commit_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.message.read(cx).text(cx).trim().is_empty() {
            true => self.focus_message(window, cx),
            false => self.commit(window, cx),
        }
    }

    /// Commit all of `moving`'s checkout's uncommitted changes where it's placed, without a
    /// message, as Return does while it's placed without the composer, as where the navigator
    /// came out for it: what's shown stays as it is. Not conflicted files, nor a repository
    /// cloned inside, which the composer leaves out too.
    pub fn commit_now(&mut self, moving: Move, cx: &mut Context<Self>) {
        let Moving::Files(Changes { worktree, .. }) = &moving.what else {
            return;
        };
        let (project, worktree) = (moving.project.clone(), worktree.clone());
        let store = self.store.read(cx);
        let Some(to) = moving.commit_to(store) else {
            return snack(&self.store, "Nothing can be committed there", cx);
        };
        let uncommitted = (store.workspace(&project))
            .and_then(|ws| ws.uncommitted_in(&worktree))
            .unwrap_or_default();
        let files: Vec<Selected> = (uncommitted.iter())
            .filter(|file| !file.conflicted && !file.nested_repository())
            .map(Selected::whole)
            .collect();
        let run_hooks = store.runs_hooks(&project);
        // As it was placed, till the reload shows it made.
        let overlay = Overlay {
            lands: Some(moving),
            files_in: worktree.clone(),
            ..Overlay::files(&files)
        };
        self.store.update(cx, |store, cx| {
            store.set_moving(None, cx);
            let commit = backend::CommitChanges {
                to,
                changes: files.into(),
                checkout: worktree,
                message: String::new(),
                run_hooks,
                leave_out: false,
                conflicts: backend::Conflicts::Reject,
                restack: None,
            };
            store.commit(
                &project,
                "Commit",
                overlay,
                commit,
                |store, committed, cx| {
                    let done = format!("Committed to {}", short_ref(&committed.branch));
                    store.report_left_out(&done, &committed.left_out, cx);
                    if let Some(output) = committed.hook_failed {
                        store.error("Committed, but the post-commit hook failed", output, cx);
                    }
                },
                cx,
            )
        });
    }

    /// Let go of the commit being placed: with the composer it's made from, if that's open.
    pub fn cancel_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.composing {
            true => self.leave_composer(window, cx),
            false => self.stop_committing(cx),
        }
    }

    /// Back to placing the commit, the composer left open, as Escape in its message does while
    /// the navigator places one.
    pub(super) fn back_to_placing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = (self.composer_back.clone()).unwrap_or_else(|| self.focus.clone());
        window.focus(&back, cx);
    }

    /// Place the commit the navigator's placing in a new branch of its own, after the other
    /// stacks, named `name` if one's given, as picking New branch does while it places one: the
    /// commit makes the branch, rather than its being made first. Whether it placed it there.
    fn place_in_new_branch(&mut self, name: Option<String>, cx: &mut Context<Self>) -> bool {
        let Some(moving) = self.committing(cx) else {
            return false;
        };
        let at = Stop::NewStack { before: None };
        let placed = Move {
            at: at.clone(),
            ..moving
        };
        if placed.commit_to(self.store.read(cx)).is_none() {
            return false;
        }
        self.new_branch_name = name;
        self.change_committing(
            |store| {
                if let Some(moving) = &mut store.moving {
                    moving.at = at;
                }
            },
            cx,
        );
        true
    }

    /// Place the commit the navigator's placing on top of `branch`, as picking it does.
    pub(super) fn place_on(&self, branch: &FullName, cx: &mut App) {
        let at = Stop::In(crate::backend::Destination::Branch(branch.clone()));
        self.change_committing(
            |store| {
                if let Some(moving) = &mut store.moving {
                    moving.at = at;
                }
            },
            cx,
        );
    }

    /// Open the composer. With `picks`, files and lines picked, or the files a filter shows,
    /// are what it commits; without, as after a drop on a branch, the checks are already set.
    /// With `focus`, the keys go to its message.
    fn compose(&mut self, picks: bool, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A commit being edited isn't committed but finished, and a linked worktree with no
        // branch has nowhere to commit. With no changes, the commit is an empty one.
        if let Some((project, worktree)) = self.selected_checkout()
            && let Some(workspace) = self.store.read(cx).workspace(&project)
        {
            let refused = if !worktree.is_linked() && workspace.editing.is_some() {
                Some("Finish or cancel editing the commit first")
            } else if worktree.is_linked() && self.effective_target(&project, cx).is_none() {
                Some("Check out a branch of its own in the worktree to commit")
            } else {
                None
            };
            if let Some(refused) = refused {
                snack(&self.store, refused, cx);
                return;
            }
        }
        if !self.composing {
            // Not what's dropped or picked, which goes in as it would otherwise.
            let mut starts_unchecked = picks && self.store.read(cx).prefs.composer_starts_unchecked;
            // Its checks take over the line numbers, and lines or files picked in its
            // checkout's diff are what it commits, as dropped on a branch they would be.
            let picks = if !picks {
                None
            } else if self.page.line_picks().is_some() {
                self.line_picks_changes(cx)
            } else if self.page.has_file_picks() {
                self.owned_changes(self.picked_changes(), cx)
            } else if !self.filter_terms(cx).is_empty() {
                // A filter narrowing the list commits what it shows, as picking those would.
                self.owned_changes(self.shown_changes(), cx)
            } else {
                None
            };
            if let Some((
                project,
                Changes {
                    from: None,
                    worktree,
                    files,
                },
            )) = picks
                && (Some(&project), &worktree)
                    == (self.checks_project.as_ref(), &self.checks_worktree)
            {
                self.check_only(Some(project), worktree, &files, cx);
                starts_unchecked = false;
                if let Some(files) = self.page.files_mut() {
                    files.file_picks.clear();
                }
            }
            // A file a merge left conflicted can't be committed until it's marked resolved,
            // and a repository cloned inside this one isn't a submodule yet, so they start out
            // of the commit.
            let files = (self.checks_project.as_ref())
                .and_then(|project| self.store.read(cx).workspace(project))
                .and_then(|ws| ws.uncommitted_in(&self.checks_worktree))
                .unwrap_or_default();
            if starts_unchecked {
                self.checks.start_unchecked(files);
            }
            let left_out = (files.iter())
                .filter(|file| file.conflicted || file.nested_repository())
                .map(|file| file.path.clone());
            self.checks.unchecked.extend(left_out.collect::<Vec<_>>());
            self.checks.known = Some(files.iter().map(|file| file.path.clone()).collect());
            self.composing_target = (self.checks_project.clone())
                .and_then(|project| self.effective_target(&project, cx));
        }
        let message = self.message.focus_handle(cx);
        if !self.composing {
            self.composer_back = window.focused(cx).filter(|focused| *focused != message);
        }
        self.composing = true;
        if let Some(files) = self.page.files_mut() {
            files.line_picks = None;
        }
        // The composer sits under the file list, so a hidden list comes back with it.
        self.hide_files(false, false, cx);
        if focus {
            window.focus(&message, cx);
        }
        cx.notify();
    }

    /// Close the composer, giving the focus back to where writing the message started:
    /// the navigator, say, so its keys go on working after a commit.
    pub(crate) fn leave_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_composer(cx);
        let back = self
            .composer_back
            .take()
            .unwrap_or_else(|| self.focus.clone());
        window.focus(&back, cx);
    }

    /// Get `files` ready to commit to `branch`, after they were dropped on it.
    pub fn stage(
        &mut self,
        branch: FullName,
        files: &[Selected],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_target = Some(branch);
        let project = self.selected_project();
        self.check_only(project, Checkout::Main, files, cx);
        // What was dropped is what goes in, not what's picked.
        if let Some(state) = self.page.files_mut() {
            state.file_picks.clear();
            state.line_picks = None;
        }
        self.compose(false, true, window, cx);
    }

    /// Check just `files` of `project`'s `checkout`, down to the hunks and lines they name.
    fn check_only(
        &mut self,
        project: Option<ProjectId>,
        checkout: Checkout,
        files: &[Selected],
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = project
            && let Some(workspace) = self.store.read(cx).workspace(&project)
            && let Some(uncommitted) = workspace.uncommitted_in(&checkout)
        {
            let keep: HashMap<&str, Option<&[HunkKey]>> = files
                .iter()
                .map(|f| (f.file.path.as_str(), f.hunks.as_deref()))
                .collect();
            self.checks.unchecked = uncommitted
                .iter()
                .filter(|f| !keep.contains_key(f.path.as_str()))
                .map(|f| f.path.clone())
                .collect();
            // Of a file staged in part, just its picked hunks go in, and of a hunk it has
            // picked lines of, just those lines; the rest stay out. Every other hunk and line
            // choice goes.
            let left_out = |path: &str, key: &HunkKey| {
                keep.get(path)
                    .is_some_and(|picked| picked.is_some_and(|picked| !picked.contains(key)))
            };
            // The worktree's diff as last loaded: a drop or paste comes from another page,
            // whose diff stays on screen while this one's loads again.
            let worktree = DiffKey {
                project,
                source: match checkout {
                    Checkout::Main => DiffSource::Worktree,
                    Checkout::Linked(name) => DiffSource::Linked(name),
                },
            };
            if let Some(files) = self.recent_files(&worktree) {
                let mut out = HashSet::new();
                let mut lines = HashMap::new();
                for (path, picked) in keep.iter().filter_map(|(p, picked)| Some((*p, (*picked)?))) {
                    for hunk in file_hunks(&files, path) {
                        if picked.contains(&hunk.key) {
                            continue;
                        }
                        // Of a hunk only some of whose lines were taken, as lines dragged from
                        // the diff, those lines.
                        let taken: BTreeSet<usize> = (hunk.lines.iter().enumerate())
                            .filter(|(_, line)| picked.iter().any(|key| key.takes(hunk, line)))
                            .map(|(ix, _)| ix)
                            .collect();
                        let entry = (path.to_owned(), hunk.key);
                        if taken.is_empty() {
                            out.insert(entry);
                        } else {
                            lines.insert(entry, (taken, fingerprint(hunk)));
                        }
                    }
                }
                self.checks.unchecked_hunks = out;
                self.checks.line_picks = lines;
            } else {
                // Hunks unknown until the diff loads: a file only some of which was dropped
                // is left out rather than taken whole, and the rest keep what they had.
                let checks = &mut self.checks;
                (checks.unchecked_hunks).retain(|(path, key)| left_out(path, key));
                (checks.line_picks).retain(|(path, key), _| left_out(path, key));
                let partly = (keep.iter()).filter(|(_, picked)| picked.is_some());
                checks
                    .unchecked
                    .extend(partly.map(|(path, _)| path.to_string()));
            }
        }
        self.checks_changed(cx);
    }

    pub fn start_reword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_reword(None, window, cx);
    }

    /// Edit the selected commit's message. With `written`, what was written of it before its
    /// detail went, which takes it up again where it was, leaving the keys where they are.
    fn open_reword(
        &mut self,
        written: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Selection::Commit(project, id)) = self.selection() else {
            return;
        };
        let store = self.store.read(cx);
        // A rewording still running is where the next one starts.
        let Some((_, commit)) = store.find_commit(&project, id) else {
            return;
        };
        if let Some((editing, input, _)) = &self.rewording {
            // Already open, as after a click elsewhere: back to what's written there.
            if rewords(editing, &project, commit, store) {
                return window.focus(&input.focus_handle(cx), cx);
            }
            // Open on another commit with changes, which this one would throw away unsaved.
            let other = (store.workspace(&editing.0).into_iter())
                .flat_map(|ws| ws.commits())
                .find(|c| rewords(editing, &editing.0, c, store));
            if let Some(other) = other
                && !input
                    .read(cx)
                    .holds(store.message_of(&editing.0, other).1, cx)
            {
                let why = format!(
                    "Save or cancel the new message for \"{}\" first",
                    other.title
                );
                return snack(&self.store, why, cx);
            }
        }
        let message = store.message_of(&project, commit).1.to_owned();
        let key = (project.clone(), commit.key.clone(), commit.authored.clone());
        let opened = message.clone();
        let input = cx.new(|cx| {
            let mut input = MessageEditor::new(MessageSize::Large, COMMIT_PLACEHOLDERS, cx);
            input.set_text(written.as_deref().unwrap_or(&message), cx);
            input
        });
        // Back where editing started, like the navigator, when it's done.
        let back = window.focused(cx).unwrap_or(self.focus.clone());
        let editing = key.clone();
        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this, input, event, window, cx| match event {
                InputEvent::Submit => {
                    // Unchanged, rewording would only give it and the commits above it new ids.
                    if input.read(cx).holds(&opened, cx) {
                        this.rewording = None;
                        window.focus(&back, cx);
                        return cx.notify();
                    }
                    let message = input.read(cx).text(cx).trim().to_owned();
                    // The commit as it is now, should an agent have rewritten it meanwhile.
                    let id = match this.selection() {
                        Some(Selection::Commit(_, now)) => now,
                        _ => id,
                    };
                    let (detail, editing) = (cx.entity().downgrade(), editing.clone());
                    let submitted = message.clone();
                    this.store.update(cx, |store, cx| {
                        // Open until it lands, so a reword that fails keeps what was written,
                        // and so does one written on meanwhile.
                        store.reword(
                            &project,
                            id,
                            message,
                            move |_, cx| {
                                (detail.update(cx, |detail, cx| {
                                    if (detail.rewording.as_ref()).is_some_and(|(k, input, _)| {
                                        *k == editing && input.read(cx).text(cx).trim() == submitted
                                    }) {
                                        detail.rewording = None;
                                        cx.notify();
                                    }
                                }))
                                .ok();
                            },
                            cx,
                        )
                    });
                    window.focus(&back, cx);
                }
                InputEvent::Cancel => {
                    this.rewording = None;
                    window.focus(&back, cx);
                    cx.notify();
                }
                InputEvent::Changed => {}
            },
        );
        if written.is_none() {
            window.focus(&input.focus_handle(cx), cx);
        }
        self.rewording = Some((key, input, subscription));
        // Where the diff lists the message, it's edited there, so that's what the diff shows.
        if self.message_listed(cx) {
            self.scroll_to_message(false, cx);
        }
        cx.notify();
    }

    /// Edit the selected commit's message with `title`, typed for it in its row, in place of
    /// its own, the keys in its body. False when another commit's new message is unsaved, as
    /// the snackbar then says.
    pub fn reword_in_full(
        &mut self,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.start_reword(window, cx);
        let Some(input) = self.rewording_selected(cx) else {
            return false;
        };
        input.update(cx, |input, cx| {
            input.set_title(title, cx);
            input.focus_body(window, cx)
        });
        true
    }

    pub fn rewording_selected(&self, cx: &App) -> Option<Entity<MessageEditor>> {
        let Some(Selection::Commit(project, id)) = self.selection() else {
            return None;
        };
        let store = self.store.read(cx);
        let (_, commit) = store.find_commit(&project, id)?;
        let (_, input, _) = (self.rewording.as_ref())
            .filter(|(editing, ..)| rewords(editing, &project, commit, store))?;
        Some(input.clone())
    }

    /// The branch a commit started from the changes' own row goes on first: the topmost one of
    /// `checkout` that takes commits, as the navigator places it.
    pub(super) fn start_target(
        &self,
        project: &ProjectId,
        checkout: &Checkout,
        cx: &App,
    ) -> Option<FullName> {
        let store = self.store.read(cx);
        (store.workspace(project)?.branches_in(checkout))
            .find(|branch| takes_commits(store, project, branch))
            .and_then(|branch| branch.ref_name.clone())
    }

    /// The branch the composer commits to. A linked worktree's changes go on the branch it
    /// has checked out.
    pub fn effective_target(&self, project: &ProjectId, cx: &App) -> Option<FullName> {
        let store = self.store.read(cx);
        let workspace = store.workspace(project)?;
        if let Some(name) = self.checks_worktree.linked() {
            let branch = workspace.find_worktree(name)?.branch.clone()?;
            // Not the default branch, which a worktree can have checked out.
            return (workspace.target_branch.as_ref() != Some(&branch)).then_some(branch);
        }
        // The branch picked, its own or a linked worktree's.
        if let Some(target) = &self.commit_target
            && workspace.all_branches().any(|branch| {
                branch.ref_name.as_ref() == Some(target) && takes_commits(store, project, branch)
            })
        {
            return Some(target.clone());
        }
        (workspace.lanes_in(&Checkout::Main))
            .filter_map(|stack| stack.branches.first())
            .find(|branch| takes_commits(store, project, branch))
            .and_then(|branch| branch.ref_name.clone())
    }

    pub(super) fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, worktree)) = self.selected_checkout() else {
            return;
        };
        if self.writing.is_some() {
            snack(
                &self.store,
                "The message is still being written: the sparkle keeps what's written so far",
                cx,
            );
            return;
        }
        let message = self.message.read(cx).text(cx).trim().to_owned();
        if self.choices_loading(&project, cx) {
            return;
        }
        // With nothing checked, or nothing to check, it's an empty commit.
        let files = self.selected_changes(cx);
        // Where the navigator places it, while it does, else on the branch picked.
        let committing = self.committing(cx);
        let target = match &committing {
            Some(_) => None,
            None => self.effective_target(&project, cx),
        };
        let to = match &committing {
            Some(moving) => match moving.commit_to(self.store.read(cx)) {
                // In a new branch named as typed when it was picked.
                Some(CommitTo::NewBranchAt { beside, before, .. }) => CommitTo::NewBranchAt {
                    beside,
                    before,
                    name: self.new_branch_name.take(),
                },
                Some(to) => to,
                None => return snack(&self.store, "Nothing can be committed there", cx),
            },
            None if self.target_went(&project, &target, cx) => return,
            None => target.clone().map_or(
                CommitTo::NewBranchAt {
                    beside: None,
                    before: None,
                    name: None,
                },
                CommitTo::Branch,
            ),
        };
        // A linked worktree's commit goes on its own branch, so the next one in the main
        // checkout still goes where it would have.
        let picked = (!worktree.is_linked()).then(|| self.commit_target.clone());
        let detail = cx.entity().downgrade();
        let window = window.window_handle();
        let (finished, written, from) = (project.clone(), message.clone(), worktree.clone());
        // The files leave the list and the commit shows on its branch right away, or, placed
        // with the keys, where it was placed, as that showed it, till the reload shows it made.
        let overlay = match committing {
            Some(moving) => Overlay {
                lands: Some(moving),
                files_in: worktree.clone(),
                ..Overlay::files(&files)
            },
            None => Overlay {
                new_commit: target.map(|branch| {
                    let title = crate::backend::subject_and_body(&message).0;
                    (NewAt::Top(branch), title.into())
                }),
                files_in: worktree.clone(),
                ..Overlay::files(&files)
            },
        };
        let placed = overlay.lands.is_some();
        self.store.update(cx, |store, cx| {
            if placed {
                store.set_moving(None, cx);
            }
            let commit = backend::CommitChanges {
                to,
                changes: files.into(),
                checkout: worktree,
                message,
                run_hooks: store.runs_hooks(&project),
                leave_out: false,
                conflicts: backend::Conflicts::Reject,
                restack: None,
            };
            store.commit(
                &project,
                "Commit",
                overlay,
                commit,
                move |store, committed, cx| {
                    // Placed with the keys, it's selected, as the TUI goes on to it.
                    if placed {
                        let made = Selection::Commit(finished.clone(), committed.made.id);
                        store.select(Some(made), cx);
                    }
                    // The message is done with, even kept for a checkout left meanwhile.
                    let key = (finished.clone(), from.clone());
                    if (store.drafts.get(&key)).is_some_and(|d| d.trim() == written) {
                        store.drafts.remove(&key);
                    }
                    // The box may hold the next commit's message by now, or another
                    // checkout's.
                    let target = committed.branch.clone();
                    after_landing(&detail, window, &finished, cx, |detail, window, cx| {
                        // The next commit goes where this one did, not to whichever stack is
                        // first now, as one an agent just made, unless another was picked
                        // meanwhile.
                        if picked.as_ref() == Some(&detail.commit_target) {
                            detail.commit_target = Some(target);
                        }
                        if detail.message.read(cx).text(cx).trim() == written {
                            (detail.message).update(cx, |input, cx| input.set_text("", cx));
                            detail.finish_composing(&from, window, cx);
                        }
                    });
                    forget_checks_left(&detail, &finished, &from, cx);
                    store.report_left_out(
                        &format!("Committed to {}", short_ref(&committed.branch)),
                        &committed.left_out,
                        cx,
                    );
                    if let Some(output) = committed.hook_failed {
                        store.error("Committed, but the post-commit hook failed", output, cx);
                    }
                },
                cx,
            )
        });
    }

    /// Close the composer once what it committed from the checkout `worktree` landed, unless
    /// it's moved on to another. Focus stays in the pane if it was in the message box, which
    /// goes away.
    fn finish_composing(
        &mut self,
        worktree: &Checkout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.checks_worktree != *worktree {
            return;
        }
        match self.message.read(cx).contains_focus(window, cx) {
            true => self.leave_composer(window, cx),
            false => self.close_composer(cx),
        }
    }

    /// Whether the branch the composer showed went, as an agent can unapply or rename it, so
    /// `target` is elsewhere than picked: says where, once, rather than go there unseen.
    fn target_went(
        &mut self,
        project: &ProjectId,
        target: &Option<FullName>,
        cx: &mut Context<Self>,
    ) -> bool {
        let shown = std::mem::replace(&mut self.composing_target, target.clone());
        let Some(gone) = shown.filter(|shown| {
            Some(shown) != target.as_ref()
                && self.commit_target != *target
                && (self.store.read(cx).workspace(project))
                    .is_none_or(|ws| ws.find_branch(Some(shown)).is_none())
        }) else {
            return false;
        };
        let to = target.as_ref().map_or("a new branch".into(), short_ref);
        let why = format!(
            "{} was renamed or left the workspace meanwhile. Try again for {to}",
            short_ref(&gone)
        );
        snack(&self.store, why, cx);
        true
    }

    /// Whether hunk or line choices can't be told apart yet, as `project`'s worktree diff
    /// is loading or older than its files; says so when they can't. Choices index into the
    /// diff as loaded, so committing them from another would take other lines.
    fn choices_loading(&self, project: &ProjectId, cx: &mut Context<Self>) -> bool {
        let checks = &self.checks;
        if checks.unchecked_hunks.is_empty() && checks.line_picks.is_empty() {
            return false;
        }
        let current = self.loading.is_none()
            && (self.checks_diff()).is_some_and(|diff| diff.key.project == *project)
            && (self.store.read(cx).workspace(project))
                .and_then(|ws| ws.uncommitted_in(&self.checks_worktree))
                .is_some_and(|files| self.shows_worktree(files));
        if !current {
            let why = "Still loading the diff, try again in a moment";
            snack(&self.store, why, cx);
        }
        !current
    }

    /// Amend the commit the navigator's at from the message box; from anywhere else, go there
    /// first, to keep or rewrite its message. As Return does there.
    pub fn amend_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at_commit =
            (self.amending(cx)).is_some_and(|moving| moving.amended(self.store.read(cx)).is_some());
        match at_commit && !self.message.read(cx).contains_focus(window, cx) {
            true => self.focus_message(window, cx),
            false => self.amend(window, cx),
        }
    }

    /// Add the checked changes to the commit the navigator's at, with the message in the box
    /// if that was rewritten. With nothing checked, only its message can change, so it has to.
    pub(super) fn amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(moving) = self.amending(cx) else {
            return;
        };
        let Some((project, worktree)) = self.selected_checkout() else {
            return;
        };
        if self.writing.is_some() {
            let why = "The message is still being written: the sparkle keeps what's written so far";
            return snack(&self.store, why, cx);
        }
        let Some(into) = moving.amended(self.store.read(cx)) else {
            return snack(&self.store, "Pick a commit to amend", cx);
        };
        if self.choices_loading(&project, cx) {
            return;
        }
        let files = self.selected_changes(cx);
        let rewritten = self.amend_message_rewritten(cx);
        // Unchanged, amending would only give it and the commits above it new ids.
        if files.is_empty() && !rewritten {
            return snack(
                &self.store,
                "Nothing checked, and the message is unchanged",
                cx,
            );
        }
        let message = rewritten.then(|| self.message.read(cx).text(cx).trim().to_owned());
        let detail = cx.entity().downgrade();
        let window = window.window_handle();
        let (finished, from) = (project.clone(), worktree.clone());
        // The composer and the move stay until it lands, so a failed amend keeps the choices
        // and the message. It's selected, as a commit placed with the keys is.
        let landed = move |store: &mut Store, made: CommitId, cx: &mut Context<Store>| {
            store.select(Some(Selection::Commit(finished.clone(), made)), cx);
            after_landing(&detail, window, &finished, cx, |detail, window, cx| {
                detail.finish_composing(&from, window, cx)
            });
            forget_checks_left(&detail, &finished, &from, cx);
        };
        (self.store).update(cx, |store, cx| {
            let amend = backend::Amend {
                into,
                changes: files.into(),
                checkout: worktree,
                message,
                run_hooks: store.runs_hooks(&project),
                leave_out: false,
                conflicts: backend::Conflicts::Reject,
                restack: None,
            };
            store.amend(&project, amend, landed, cx)
        });
    }

    fn amend_message_rewritten(&self, cx: &App) -> bool {
        let written = self.message.read(cx).text(cx);
        (self.amend_message.as_ref()).is_some_and(|shown| shown.loaded != written)
    }

    /// The checked changes as a unified diff, for the AI to read.
    fn checked_diff_text(&self) -> String {
        let Some(diff) = self.checks_diff() else {
            return String::new();
        };
        let mut text = String::new();
        for file in diff.files.iter() {
            let path = &file.file.path;
            if self.checks.file_check(path) == Toggled::False {
                continue;
            }
            text.push_str(&format!("File: {path} ({})\n", file.file.kind.word()));
            let DiffBody::Hunks { hunks, .. } = &file.body else {
                text.push_str("Binary or too large to show.\n");
                continue;
            };
            for hunk in hunks
                .iter()
                .filter(|h| self.checks.hunk_checked(path, h.key))
            {
                text.push_str(&hunk.header);
                text.push('\n');
                for (ix, line) in hunk.lines.iter().enumerate() {
                    // A line left out reads as it stays: a removal kept, an addition absent.
                    let picked = self.checks.line_checked(path, hunk.key, ix);
                    text.push(match line.kind {
                        LineKind::Added if picked => '+',
                        LineKind::Added => continue,
                        LineKind::Removed if picked => '-',
                        LineKind::Removed | LineKind::Context => ' ',
                    });
                    text.push_str(&line.text);
                    text.push('\n');
                }
            }
            text.push('\n');
        }
        text
    }

    /// Write the commit message with AI, streaming it into the box. What was in the box
    /// guides it.
    pub(super) fn write_message(&mut self, cx: &mut Context<Self>) {
        let diff = self.checked_diff_text();
        if diff.trim().is_empty() || self.writing.is_some() {
            return;
        }
        let notes = self.message.read(cx).text(cx);
        let prompt = ai::commit_prompt(&notes, &diff);
        let kept = notes.clone();
        let input = self.message.clone();
        input.update(cx, |input, cx| input.break_undo_run(cx));
        let task = cx.spawn(async move |this, cx| {
            // Without a code fence around it, as a model can put one.
            let written = ai::write(ai::COMMIT_SYSTEM, prompt, |text| {
                let shown = ai::strip_fence(text).trim_start().to_owned();
                input.update(cx, |input, cx| input.set_text(shown, cx));
            })
            .await;
            this.update(cx, |this, cx| {
                this.writing = None;
                match written {
                    Ok(message) => {
                        let message = backend::wrapped_message(ai::strip_fence(&message).trim());
                        this.message
                            .update(cx, |input, cx| input.set_text(message, cx));
                    }
                    Err(err) => {
                        this.message
                            .update(cx, |input, cx| input.set_text(notes, cx));
                        this.store.update(cx, |store, cx| {
                            store.ai_failed("Couldn't write the message", &err, cx)
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.writing = Some((task, kept));
        cx.notify();
    }

    pub(super) fn toggle_checked(&mut self, path: &str, cx: &mut Context<Self>) {
        let check = self.checks.file_check(path) == Toggled::False;
        self.set_checked(vec![path.to_owned()], check, cx);
    }

    /// Put the whole of each of `paths` in the next commit, or with `check` false, leave it out.
    fn set_checked(&mut self, paths: Vec<String>, check: bool, cx: &mut Context<Self>) {
        let checks = &mut self.checks;
        for path in paths {
            checks
                .unchecked_hunks
                .retain(|(hunk_path, _)| *hunk_path != path);
            checks
                .line_picks
                .retain(|(hunk_path, _), _| *hunk_path != path);
            if let Some(known) = &mut checks.known {
                known.insert(path.clone());
            }
            match check {
                true => checks.unchecked.remove(&path),
                false => checks.unchecked.insert(path),
            };
        }
        self.checks_changed(cx);
    }

    /// Put every file the list shows in the next commit, or with `check` false, leave them all
    /// out. Not one that starts out of it, which only its own checkbox brings in.
    pub(super) fn set_all_checked(&mut self, check: bool, cx: &mut Context<Self>) {
        self.set_checked(self.paths_to_check(check, None, cx), check, cx);
    }

    /// As [`Self::set_all_checked`], for the files under the folder `dir` only.
    pub(super) fn set_folder_checked(&mut self, dir: &str, check: bool, cx: &mut Context<Self>) {
        self.set_checked(self.paths_to_check(check, Some(dir), cx), check, cx);
    }

    /// The files checking all the list shows, or only those under the folder `dir`, puts in the
    /// next commit, or with `check` false, unchecking them leaves out.
    fn paths_to_check(&self, check: bool, dir: Option<&str>, cx: &App) -> Vec<String> {
        let paths = match check {
            true => self.checkable_paths(dir, cx),
            false => self.held_paths(dir, cx),
        };
        paths.into_iter().map(str::to_owned).collect()
    }

    /// How much of the folder `dir`'s files goes in the next commit, if it has any it can take.
    pub(super) fn folder_check(&self, dir: &str, cx: &App) -> Option<Toggled> {
        self.checks.all_check(&self.checkable_paths(Some(dir), cx))
    }

    /// The files [`Self::held_paths`] has, but those that start out of the commit.
    pub(super) fn checkable_paths(&self, dir: Option<&str>, cx: &App) -> Vec<&str> {
        let files = (self.checks_project.as_ref())
            .and_then(|project| self.store.read(cx).workspace(project))
            .and_then(|ws| ws.uncommitted_in(&self.checks_worktree))
            .unwrap_or_default();
        let left_out: HashSet<&str> = (files.iter())
            .filter(|file| file.conflicted || file.nested_repository())
            .map(|file| file.path.as_str())
            .collect();
        let mut paths = self.held_paths(dir, cx);
        paths.retain(|path| !left_out.contains(path));
        paths
    }

    /// The commit box under the uncommitted `files` of `project`'s checkout.
    pub(super) fn render_composer(
        &self,
        project: &ProjectId,
        files: &[FileChange],
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (checked, whole) = (files.iter())
            .map(|f| self.checks.file_check(&f.path))
            .fold((0, true), |(checked, whole), check| {
                (
                    checked + usize::from(check != Toggled::False),
                    whole && check == Toggled::True,
                )
            });
        let amending = self.amending(cx);
        // What's amended, while it's at a commit.
        let amended = amending.as_ref().and_then(|moving| {
            let store = self.store.read(cx);
            let id = moving.amended(store)?;
            Some(commit_title(&store.find_commit(&moving.project, id)?.1.title).to_string())
        });
        // Where the navigator places the commit, while it does: a new branch by where it goes,
        // as it has no name yet.
        let target = match self.committing(cx) {
            _ if amending.is_some() => match &amended {
                Some(title) => format!("Amend \"{title}\""),
                None => "No commit to amend".to_owned(),
            },
            Some(moving) => match moving.commit_to(self.store.read(cx)) {
                Some(CommitTo::Branch(branch) | CommitTo::BelowCommit { branch, .. }) => {
                    short_ref(&branch).into_owned()
                }
                Some(CommitTo::NewBranchAt {
                    beside: Some((beside, below)),
                    ..
                }) => {
                    let side = if below { "below" } else { "above" };
                    format!("New branch {side} {}", short_ref(&beside))
                }
                Some(CommitTo::NewBranchAt { beside: None, .. }) | None => {
                    (self.new_branch_name.as_ref())
                        .map_or(NEW_STACK.into(), |name| format!("New branch \"{name}\""))
                }
            },
            None => (self.effective_target(project, cx))
                .map_or(NEW_STACK.into(), |branch| short_ref(&branch).into_owned()),
        };
        let conflicted = (amending.clone().or_else(|| self.committing(cx)))
            .is_some_and(|moving| moving.conflicts(self.store.read(cx)));
        let target = self.render_target(target, amending.is_some(), conflicted, theme, cx);
        let writing = self.writing.is_some();
        let write = icon_button(
            match writing {
                true => "writing-message",
                false => "write-message",
            },
            Icon::AiText,
        )
        .disabled_because((!writing && checked == 0).then_some("Check some changes to write about"))
        .tooltip(match writing {
            true => "Writing… Click to keep what's written so far",
            false => "Write the message with AI, guided by what's in the box",
        })
        // A slow model, as a local one can be, would otherwise hold the commit until it's done.
        .on_click(cx.listener(|this, _, _, cx| match this.writing.take() {
            // Before it wrote anything, what guided it comes back.
            Some((_, notes)) if this.message.read(cx).text(cx).is_empty() => {
                (this.message).update(cx, |input, cx| input.set_text(notes, cx))
            }
            Some(_) => cx.notify(),
            None => this.write_message(cx),
        }));
        let cancel = button("close-composer", "Cancel")
            .tooltip_with_key(
                match amending {
                    Some(_) => "Close without amending",
                    None => "Close without committing",
                },
                Some("Esc".into()),
            )
            .on_click(cx.listener(|this, _, window, cx| this.leave_composer(window, cx)));
        let commit = match amending {
            Some(_) => button("amend", "Amend")
                .disabled_because(match &amended {
                    None => Some("Pick a commit to amend"),
                    Some(_) => (checked == 0 && !self.amend_message_rewritten(cx))
                        .then_some("Check some changes or change the message"),
                })
                .tooltip_for(
                    if checked == 0 {
                        "Change only this commit's message"
                    } else {
                        "Add the checked changes to this commit"
                    },
                    &crate::app::StartAmend,
                )
                .on_click(cx.listener(|this, _, window, cx| this.amend(window, cx))),
            None => button("commit", "Commit changes")
                .tooltip_with_key(
                    match files.len() {
                        _ if checked == 0 => "Make an empty commit".to_owned(),
                        total if whole && total > 1 => {
                            format!("Commit all {}", plural(total, "file"))
                        }
                        total if whole => format!("Commit {}", plural(total, "file")),
                        total => format!("Commit from {checked} of {}", plural(total, "file")),
                    },
                    Some("⌘↩".into()),
                )
                .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx))),
        };
        commit_box(
            target,
            self.message.clone(),
            write,
            // Said, as an answer can take a while to start.
            writing.then(|| "Writing…".into()),
            [cancel, commit.icon(Icon::Commit).style(ButtonStyle::Pop)],
            theme,
        )
        .into_any_element()
    }

    /// Where the commit goes, said as `label`, which picks another branch in the main checkout:
    /// a linked worktree's commits go on its own. When `amending`, the commit amended, which the
    /// navigator picks. Marked as a conflicted commit is when it leaves the commit `conflicted`.
    fn render_target(
        &self,
        label: String,
        amending: bool,
        conflicted: bool,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (glyph, ink) = match (amending, conflicted) {
            (_, true) => (Icon::Warning, theme.warning_text),
            (true, false) => (Icon::Commit, theme.muted_foreground),
            (false, false) => (Icon::Branch, theme.muted_foreground),
        };
        let fixed = if amending {
            Some("Pick what to amend in the navigator")
        } else {
            (self.checks_worktree.is_linked()).then_some("A worktree commits to its own branch")
        };
        match fixed {
            Some(why) => select_led_disabled("commit-target", glyph, ink, label, why, theme)
                .into_any_element(),
            None => {
                let (field, open) = (self.target_field.clone(), self.target_field.is_open());
                select_led("commit-target", glyph, ink, label, open, theme)
                    .relative()
                    .child(
                        canvas(move |bounds, _, _| field.place(bounds), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .tooltip(Tooltip::text("Pick the branch to commit to"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.pick_commit_target(window, cx)),
                    )
                    .into_any_element()
            }
        }
    }

    /// Pick the branch the next commit goes to, or make a new one for it, typing to filter.
    fn pick_commit_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Selection::Uncommitted(project, Checkout::Main)) = self.selection() else {
            return;
        };
        // The navigator picks what's amended.
        if self.amending(cx).is_some() {
            return;
        }
        // As the field says: where the navigator places the commit, while it does.
        let (current, in_new) = match self.committing(cx) {
            Some(moving) => match moving.commit_to(self.store.read(cx)) {
                Some(CommitTo::Branch(branch) | CommitTo::BelowCommit { branch, .. }) => {
                    (Some(branch), false)
                }
                Some(CommitTo::NewBranchAt { beside, .. }) => (None, beside.is_none()),
                None => (None, true),
            },
            None => {
                let target = self.effective_target(&project, cx);
                let in_new = target.is_none();
                (target, in_new)
            }
        };
        let detail = cx.entity().downgrade();
        let Some(workspace) = self.store.read(cx).workspace(&project) else {
            return;
        };
        let store = self.store.read(cx);
        let mut choices: Vec<Choice> = (workspace.all_branches())
            // The one it's on too, as a merged one can be stepped to.
            .filter(|branch| {
                takes_commits(store, &project, branch)
                    || (current.is_some() && branch.ref_name == current)
            })
            .filter_map(|branch| {
                let (detail, ref_name) = (detail.clone(), branch.ref_name.clone()?);
                let (picked, name) = (project.clone(), branch.name.clone());
                let choice = Choice::new(branch.name.clone(), move |_, _, cx| {
                    (detail.update(cx, |detail, cx| {
                        // Gone since the picker opened, as an agent renamed it, the commit
                        // would go to another branch.
                        let store = detail.store.read(cx);
                        if (store.workspace(&picked))
                            .is_none_or(|ws| ws.find_branch(Some(&ref_name)).is_none())
                        {
                            let gone =
                                format!("{name} was renamed or left the workspace meanwhile");
                            return snack(&detail.store, gone, cx);
                        }
                        detail.place_on(&ref_name, cx);
                        detail.commit_target = Some(ref_name);
                        cx.notify();
                    }))
                    .ok();
                });
                // A linked worktree's branch by the worktree it's in.
                let linked = (workspace.lane_of(branch.ref_name.as_ref()))
                    .and_then(|(lane, _)| lane.checkout.linked().map(|name| name.to_string()));
                let choice = (choice.icon(Icon::Branch)).current(current == branch.ref_name);
                Some(match linked {
                    Some(worktree) => choice.detail(worktree),
                    None => choice,
                })
            })
            .collect();
        let new_branch = Choice::naming("New branch", move |this, name, _, cx| {
            let (targeted, detail) = (project.clone(), detail.clone());
            let name = (!name.is_empty()).then(|| name.to_owned());
            // While the navigator places the commit, there, made with it.
            let named = name.clone();
            let placed = detail.update(cx, |detail, cx| detail.place_in_new_branch(named, cx));
            if placed.unwrap_or(false) {
                return;
            }
            // The new branch becomes the target, rather than the page shown.
            let done = move |store: &mut Store, branch: FullName, cx: &mut Context<Store>| {
                let message = format!("Created {}", short_ref(&branch));
                (detail.update(cx, |detail, cx| {
                    detail.branch_created(&targeted, branch, cx)
                }))
                .ok();
                store.snack_undoable(message, cx)
            };
            this.store.update(cx, |store, cx| {
                let create = backend::CreateBranch { name };
                store.apply(
                    &project,
                    "Create branch",
                    Overlay::default(),
                    create,
                    done,
                    cx,
                )
            });
        });
        choices.push(new_branch.icon(Icon::Plus).current(in_new));
        let field = self.target_field.clone();
        self.app.update_later(window, cx, move |app, window, cx| {
            app.open_combobox(field, "Find or name a branch", choices, window, cx)
        });
    }
}

/// What a commit's new branch in a stack of its own is called before it has a name.
pub(super) const NEW_STACK: &str = "New independent branch";

/// Whether `moving` places a commit of `project`'s checkout `worktree`'s changes.
fn places(moving: &Move, project: Option<&ProjectId>, worktree: &Checkout) -> bool {
    moving.op == Op::Commit && changes_of(moving, project, worktree)
}

/// Whether `moving` amends a commit with `project`'s checkout `worktree`'s changes.
fn amends(moving: &Move, project: Option<&ProjectId>, worktree: &Checkout) -> bool {
    moving.amending() && changes_of(moving, project, worktree)
}

fn changes_of(moving: &Move, project: Option<&ProjectId>, worktree: &Checkout) -> bool {
    Some(&moving.project) == project
        && matches!(&moving.what, Moving::Files(Changes { worktree: of, .. }) if of == worktree)
}

/// Whether the composer commits to `branch`. Not to the default branch, as new work goes on a
/// branch of its own, as `but commit` does; nor to one merged upstream, even before an update
/// takes it out, or being unapplied.
pub(crate) fn takes_commits(store: &Store, project: &ProjectId, branch: &Branch) -> bool {
    let Some(ref_name) = &branch.ref_name else {
        return false;
    };
    branch.push != PushState::Integrated
        && !store.hides_branch(project, ref_name)
        && (store.workspace(project)).is_none_or(|ws| ws.target_branch.as_ref() != Some(ref_name))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use gpui::Toggled;

    use super::{Checks, LinePress, changed, covers_same_lines, fingerprint};
    use crate::backend::{DiffBody, DiffLine, FileChange, FileDiff, Hunk, HunkKey, LineKind};

    fn key(old_start: u32, old_lines: u32) -> HunkKey {
        HunkKey(but_core::HunkHeader {
            old_start,
            old_lines,
            new_start: old_start,
            new_lines: old_lines,
        })
    }

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn starting_unchecked_leaves_every_file_out() {
        let mut checks = Checks::default();

        checks.start_unchecked(&[FileChange::bare("a"), FileChange::bare("b")]);

        assert_eq!(
            checks.all_check(&paths(&["a", "b"])),
            Some(Toggled::False),
            "nothing goes in until it's checked"
        );
    }

    #[test]
    fn starting_unchecked_keeps_what_was_checked_before_leaving_the_checkout() {
        let mut checks = Checks {
            unchecked: ["b"].map(str::to_owned).into(),
            known: Some(["a", "b"].map(str::to_owned).into()),
            ..Checks::default()
        };

        checks.start_unchecked(&[
            FileChange::bare("a"),
            FileChange::bare("b"),
            FileChange::bare("c"),
        ]);

        assert_eq!(
            checks.file_check("a"),
            Toggled::True,
            "what was checked stays in"
        );
        assert_eq!(
            checks.file_check("b"),
            Toggled::False,
            "what wasn't stays out"
        );
        assert_eq!(
            checks.file_check("c"),
            Toggled::False,
            "and so does a file that turned up meanwhile, as nobody picked it"
        );
    }

    #[test]
    fn checks_with_every_file_in_are_kept_while_they_know_their_files() {
        let checks = Checks {
            known: Some(["a"].map(str::to_owned).into()),
            ..Checks::default()
        };

        assert!(
            !checks.is_empty(),
            "starting unchecked, everything being in is something to come back to"
        );
    }

    #[test]
    fn no_files_have_no_check_for_them_all() {
        assert_eq!(
            Checks::default().all_check(&paths(&[])),
            None,
            "with nothing to check, there's nothing to say about it"
        );
    }

    #[test]
    fn files_all_in_check_as_all() {
        assert_eq!(
            Checks::default().all_check(&paths(&["a", "b"])),
            Some(Toggled::True),
            "files start in the commit"
        );
    }

    #[test]
    fn files_all_out_check_as_none() {
        let checks = Checks {
            unchecked: ["a", "b"].map(str::to_owned).into(),
            ..Checks::default()
        };
        assert_eq!(
            checks.all_check(&paths(&["a", "b"])),
            Some(Toggled::False),
            "both are left out"
        );
    }

    #[test]
    fn files_in_and_out_check_as_some() {
        let checks = Checks {
            unchecked: ["b"].map(str::to_owned).into(),
            ..Checks::default()
        };
        assert_eq!(
            checks.all_check(&paths(&["a", "b"])),
            Some(Toggled::Mixed),
            "one's in and the other's out"
        );
    }

    #[test]
    fn a_file_partly_in_checks_as_some() {
        let checks = Checks {
            unchecked_hunks: [("a".to_owned(), key(1, 1))].into(),
            ..Checks::default()
        };
        assert_eq!(
            checks.all_check(&paths(&["a"])),
            Some(Toggled::Mixed),
            "a hunk of it is left out"
        );
    }

    #[test]
    fn renumbered_hunks_cover_the_same_committed_lines() {
        assert!(
            covers_same_lines(key(10, 7), key(12, 3)),
            "a hunk grown around the old one covers its lines"
        );
        assert!(
            covers_same_lines(key(5, 0), key(6, 1)),
            "an insertion after line 5 touches line 6 next to it"
        );
        assert!(
            !covers_same_lines(key(1, 7), key(40, 7)),
            "hunks far apart don't"
        );
    }

    fn hunk_of(key: HunkKey, lines: &[(LineKind, &str)]) -> Hunk {
        Hunk {
            key,
            header: String::new(),
            patch: "".into(),
            lines: (lines.iter())
                .map(|(kind, text)| DiffLine::new(*kind, Some(10), Some(10), text))
                .collect(),
            scope: Vec::new(),
            lead: Vec::new(),
            tail: Vec::new(),
        }
    }

    fn file_of(path: &str, hunks: Vec<Hunk>) -> FileDiff {
        FileDiff {
            file: FileChange::bare(path),
            body: DiffBody::Hunks {
                hunks,
                added: 1,
                removed: 1,
                widest: [0, 0],
                conflicts: Vec::new(),
            },
            fingerprint: 0,
            annotated: true,
            scope_lines: None,
            drawing: None,
            made_by: Vec::new(),
        }
    }

    /// A file of two hunks, the first of four added lines around an unchanged one, at index 2,
    /// and the second of two.
    fn two_hunks(path: &str) -> FileDiff {
        use LineKind::{Added, Context};
        let first = [
            (Added, "a"),
            (Added, "b"),
            (Context, "c"),
            (Added, "d"),
            (Added, "e"),
        ];
        let second = [(Added, "f"), (Added, "g")];
        file_of(
            path,
            vec![hunk_of(key(1, 1), &first), hunk_of(key(40, 1), &second)],
        )
    }

    /// The lines of `file` in the next commit, by their text.
    fn lines_in(checks: &Checks, file: &FileDiff) -> String {
        let path = &file.file.path;
        let hunk = |key| file.hunks().iter().find(|hunk| hunk.key == key).unwrap();
        (changed(file).filter(|(key, ix)| checks.line_checked(path, *key, *ix)))
            .map(|(key, ix)| hunk(key).lines[ix].text.to_string())
            .collect()
    }

    #[test]
    fn a_line_clicked_in_a_file_left_out_comes_in_alone() {
        let file = two_hunks("a.rs");
        let mut checks = Checks {
            unchecked: ["a.rs".to_owned()].into(),
            ..Checks::default()
        };

        checks.press_line(&file, (key(1, 1), 1), LinePress::Click);
        assert_eq!(
            lines_in(&checks, &file),
            "b",
            "only the line clicked comes in"
        );
        checks.press_line(&file, (key(1, 1), 1), LinePress::Click);
        assert_eq!(
            checks.file_check("a.rs"),
            Toggled::False,
            "with that line out again, so is the file"
        );
    }

    #[test]
    fn shift_click_takes_the_lines_between_as_the_first_one_is() {
        let file = two_hunks("a.rs");
        let (first, second) = (key(1, 1), key(40, 1));
        let mut checks = Checks::default();

        checks.press_line(&file, (first, 1), LinePress::Click);
        assert_eq!(lines_in(&checks, &file), "adefg", "a click flips one line");
        checks.press_line(&file, (second, 0), LinePress::ShiftClick);
        assert_eq!(
            lines_in(&checks, &file),
            "ag",
            "the lines to the next hunk go out with the one clicked first"
        );
        checks.press_line(&file, (first, 3), LinePress::ShiftClick);
        assert_eq!(
            lines_in(&checks, &file),
            "aefg",
            "⇧-clicking short of that brings those beyond back in"
        );
        checks.press_line(&file, (first, 3), LinePress::Click);
        checks.press_line(&file, (first, 0), LinePress::ShiftClick);
        assert_eq!(
            checks.file_check("a.rs"),
            Toggled::True,
            "from one clicked in, those above it come in, and the file is whole again"
        );
    }

    #[test]
    fn dragging_back_over_the_numbers_leaves_lines_as_they_were() {
        let file = two_hunks("a.rs");
        let first = key(1, 1);
        let mut checks = Checks::default();
        checks.press_line(&file, (first, 3), LinePress::Click);

        checks.press_line(&file, (first, 0), LinePress::Click);
        checks.press_line(&file, (first, 4), LinePress::Drag);
        assert_eq!(
            lines_in(&checks, &file),
            "fg",
            "dragging down the first hunk takes all of it out"
        );
        checks.press_line(&file, (first, 1), LinePress::Drag);
        assert_eq!(
            lines_in(&checks, &file),
            "efg",
            "the line dragged back off is in again, and the one out before stays out"
        );
    }

    #[test]
    fn lines_run_only_within_the_file_as_it_was_clicked() {
        let (file, other) = (two_hunks("a.rs"), two_hunks("b.rs"));
        let (first, last) = ((key(1, 1), 0), (key(1, 1), 4));
        let mut checks = Checks::default();

        checks.press_line(&file, first, LinePress::Click);
        checks.press_line(&other, last, LinePress::Drag);
        assert_eq!(
            lines_in(&checks, &other),
            "abdefg",
            "dragging on into another file does nothing there"
        );
        checks.press_line(&other, last, LinePress::ShiftClick);
        assert_eq!(
            lines_in(&checks, &other),
            "abdfg",
            "and ⇧-click there flips the one line"
        );

        checks.press_line(&file, first, LinePress::Click);
        let edited = FileDiff {
            fingerprint: 1,
            ..two_hunks("a.rs")
        };
        checks.reconcile(&[edited]);
        checks.reconcile(&[two_hunks("a.rs")]);
        checks.press_line(&file, last, LinePress::ShiftClick);
        assert_eq!(
            lines_in(&checks, &file),
            "abdfg",
            "nor does it run from a line clicked before an edit, even one undone"
        );
    }

    #[test]
    fn line_picks_last_only_while_their_hunk_is_unchanged() {
        let hunk = |key, added: &str| {
            let lines = [
                (LineKind::Context, "fn main() {"),
                (LineKind::Removed, "    old();"),
                (LineKind::Added, added),
            ];
            hunk_of(key, &lines)
        };
        let file = |hunk| file_of("a.rs", vec![hunk]);
        let mut checks = Checks::default();
        let picked = hunk(key(10, 2), "    new();");
        checks.line_picks.insert(
            ("a.rs".into(), picked.key),
            (BTreeSet::from([2]), fingerprint(&picked)),
        );

        checks.reconcile(&[file(picked.clone())]);
        assert_eq!(
            checks.hunk_check("a.rs", key(10, 2)),
            Toggled::Mixed,
            "a reload that leaves the hunk as it was keeps its picks"
        );

        checks.reconcile(&[file(hunk(key(10, 2), "    newer();"))]);
        assert_eq!(
            checks.hunk_check("a.rs", key(10, 2)),
            Toggled::False,
            "a hunk whose lines changed under its picks is left out, not taken whole"
        );
        assert_eq!(
            checks.file_check("a.rs"),
            Toggled::False,
            "with its only hunk out, the file is out, not counted as partly in"
        );

        checks.unchecked.clear();
        checks.unchecked_hunks.clear();
        checks.line_picks.insert(
            ("a.rs".into(), picked.key),
            (BTreeSet::from([2]), fingerprint(&picked)),
        );
        checks.reconcile(&[file(hunk(key(11, 2), "    new();"))]);
        assert_eq!(
            checks.hunk_check("a.rs", key(11, 2)),
            Toggled::False,
            "a hunk an edit above moved is left out under its new header too"
        );
    }

    #[test]
    fn a_file_that_turns_up_while_committing_starts_out() {
        let file = |path| file_of(path, Vec::new());
        let mut checks = Checks {
            known: Some(["picked.rs".to_owned()].into()),
            ..Checks::default()
        };
        assert_eq!(
            checks.file_check("agent.md"),
            Toggled::False,
            "a file the composer didn't list when it opened isn't in, even before the diff has it"
        );
        checks.reconcile(&[file("picked.rs"), file("agent.md")]);
        assert_eq!(checks.file_check("picked.rs"), Toggled::True);
        assert_eq!(
            checks.file_check("agent.md"),
            Toggled::False,
            "an agent's new file stays out of a commit it wasn't picked for"
        );
        checks.clear();
        checks.reconcile(&[file("picked.rs"), file("agent.md")]);
        assert_eq!(
            checks.file_check("agent.md"),
            Toggled::True,
            "with the composer closed, everything goes in again"
        );
    }

    #[test]
    fn settling_without_hunks_leaves_the_file_as_it_was() {
        let mut checks = Checks::default();
        checks.unchecked_hunks.insert(("a.rs".into(), key(10, 2)));
        checks.settle("a.rs", &[]);
        assert_eq!(
            checks.file_check("a.rs"),
            Toggled::Mixed,
            "no hunks to go by, as while another checkout's diff is shown, takes nothing out"
        );
    }
}
