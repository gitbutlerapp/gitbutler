//! The actions on the commits, branches and changes with the keys: push, rename, delete and
//! discard, move, squash and split commits, new branches, merge, pull,
//! unstack and unapply. `edit_actions` registers them around the navigator; Push is on the
//! window instead, so the branch page's button reaches it, and so is Discard for the selected
//! row, which `discard_actions` registers.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{
    App, Context, Div, Entity, Focusable, SharedString, Stateful, Window, actions, prelude::*,
};

use crate::app::{AppView, FocusNavigator, FocusTerminals, NewBranchOnTop, Push};
use crate::backend::{
    self, Branch, Checkout, Commit, CommitId, Destination, FullName, Lane, Selected, Undiscarded,
    Workspace, short_ref,
};
use crate::clipboard;
use crate::detail::Detail;
use crate::overlays::run_named;
use crate::state::{BranchAt, Label, Overlay, ProjectId, Rereads, Selection, Store, snack};
use crate::terminal::TerminalId;
use crate::transfer::{Moving, Place, Transfer};
use crate::ui::quoted;

actions!(
    edits,
    [
        AddEmptyCommitAbove,
        AddEmptyCommitBelow,
        CherryPick,
        Revert,
        SquashAll,
        SquashPicked,
        NewBranchBelow,
        NewBranchHere,
        StackOn,
        Unstack,
        UnapplyStack,
        RewrapMessage,
        CopyChangeId,
        CopyMessage,
        MergeBranch,
        PullRemote,
        TakeRemote,
        MoveToNewBranch,
        SquashIntoSelected,
        Reword,
        RenameBranch,
        NameBranch,
        RenameTerminal,
        Uncommit,
        Discard,
    ]
);

/// What a branch is found by in ⌘K besides what Discard says of it.
pub(crate) const BRANCH_ALIASES: &[&str] = &["Remove branch", "Discard branch"];

pub(crate) struct RowDiscard {
    /// What a menu calls it.
    pub phrase: String,
    /// The other names ⌘K finds it by, all for this row, so typing what another row's Discard
    /// is called never lands on it.
    pub aliases: &'static [&'static str],
    pub run: RunDiscard,
}

type RunDiscard = Box<dyn FnOnce(&mut AppView, &mut Window, &mut Context<AppView>)>;

fn discarding(
    phrase: &str,
    aliases: &'static [&'static str],
    run: impl FnOnce(&mut AppView, &mut Window, &mut Context<AppView>) + 'static,
) -> Option<RowDiscard> {
    Some(RowDiscard {
        phrase: phrase.to_owned(),
        aliases,
        run: Box::new(run),
    })
}

/// Body lines longer than this get rewrapped, as `git` and `but reword` expect.
const WRAP_AT: usize = 72;

/// Whether `message` has body lines too long to read in `git log`.
fn needs_rewrap(message: &str) -> bool {
    (crate::backend::subject_and_body(message).1.lines()).any(|line| line.chars().count() > WRAP_AT)
}

/// Throw away `changes` of `project`'s main checkout, though undo can't take it back as
/// GitButler couldn't record it.
fn discard_unrecorded(
    store: &mut Store,
    project: &ProjectId,
    changes: Arc<[Selected]>,
    cx: &mut Context<Store>,
) {
    let overlay = Overlay {
        rereads: Rereads::Files,
        ..Overlay::files(changes.iter())
    };
    let named = project.clone();
    let discard = backend::DiscardChanges {
        changes,
        checkout: Checkout::Main,
        unrecorded: true,
    };
    store.apply(
        project,
        "Discard",
        overlay,
        discard,
        move |store, outcome, cx| match outcome {
            None => store.snack(store.card_title(&named, "Changes discarded".into()), cx),
            Some(Undiscarded::Partway(why) | Undiscarded::Unrecorded(why)) => {
                store.error(store.card_title(&named, "Discard failed".into()), why, cx)
            }
        },
        cx,
    );
}

/// What a confirmation runs: operation `label` on `project`, as [`Store::apply`] runs it.
fn then_run<I: backend::Intent>(
    project: ProjectId,
    label: impl Into<Label>,
    overlay: Overlay,
    intent: I,
    done: impl FnOnce(&mut Store, I::Done, &mut Context<Store>) + 'static,
) -> impl FnOnce(&mut AppView, &mut Context<AppView>) + 'static {
    let label = label.into();
    move |this, cx| {
        (this.store).update(cx, |store, cx| {
            store.apply(&project, label, overlay, intent, done, cx)
        })
    }
}

/// What force pushing the target branch does, asked every time as others' work builds on it:
/// the commits only its remote has that it drops, the newest named, or else that it rewrites
/// commits already there.
fn target_force_detail(target: &backend::Target) -> String {
    let (what, them) = match target.commits_behind {
        0 => {
            return "Others' work builds on the target branch, and this rewrites commits already \
                    on its remote."
                .into();
        }
        1 => ("the commit".to_owned(), "it"),
        n => (format!("the {n} commits"), "them"),
    };
    let titles: Vec<String> = (target.incoming.iter().take(3))
        .map(|commit| format!("\"{}\"", commit.title))
        .collect();
    let named = match target.commits_behind.saturating_sub(titles.len()) {
        _ if titles.is_empty() => String::new(),
        0 => format!(": {}", titles.join(", ")),
        more => format!(": {}, and {more} more", titles.join(", ")),
    };
    format!(
        "Others' work builds on the target branch, and this drops {what} only {} has{named}. \
         Update first to keep {them}.",
        target.name
    )
}

/// Whether `ref_name` can merge into the target, and if so whether with the branches below
/// it: the bottom branch of a stack merges alone, the top one of a taller stack merges the
/// whole stack. What merges needs commits, and none conflicted, which the engine won't merge.
fn merge_scope(workspace: &Workspace, ref_name: &FullName) -> Option<bool> {
    let (stack, at) = workspace.stack_of(Some(ref_name))?;
    let whole = match (at, at + 1 == stack.branches.len()) {
        (_, true) => false,
        (0, false) => true,
        _ => return None,
    };
    let branches = stack.branches.get(at..)?;
    // Not past an open pull request, draft or not: it merges there, where its checks and
    // reviews apply.
    let open = |branch: &Branch| {
        (branch.review.as_ref()).is_some_and(|review| match review.state {
            backend::ReviewState::Open | backend::ReviewState::Draft => true,
            backend::ReviewState::Merged | backend::ReviewState::Closed => false,
        })
    };
    if branches.iter().any(open) {
        return None;
    }
    let merging: Vec<_> = branches.iter().flat_map(|branch| &branch.commits).collect();
    // Not when all of it is in the target already, as a branch merged there is.
    let new = merging
        .iter()
        .any(|c| c.state != crate::backend::CommitState::Integrated);
    (new && !merging.iter().any(|c| c.conflicted)).then_some(whole)
}

/// Which edits of a named branch have something to do, so its menu and the palette offer
/// the same ones.
#[derive(Default)]
pub struct BranchEdits {
    /// It has commits for a new branch below to keep.
    pub new_below: bool,
    /// It has more than one commit to squash into one, and none conflicted, which the
    /// engine won't squash.
    pub squash_all: bool,
    /// It shares its stack and can go in one of its own, which starts from the target.
    pub unstack: bool,
    /// There's a branch of the workspace's it can be stacked on, other than where it is.
    pub stack_on: bool,
    /// It can merge into the target, and whether with the branches below it.
    pub merge: Option<bool>,
    /// The branches unapplying its stack takes away, top first, or none when it stays.
    pub unapply: Vec<FullName>,
}

impl BranchEdits {
    pub fn of(workspace: &Workspace, ref_name: &FullName) -> Self {
        let Some((lane, branch)) = (workspace.lane_of(Some(ref_name)))
            .and_then(|(lane, at)| Some((lane, lane.branches.get(at)?)))
        else {
            return Self::default();
        };
        let commits = branch.commits.len();
        let conflicted = branch.commits.iter().any(|c| c.conflicted);
        // A linked worktree's lane takes new branches, but can't come apart yet.
        let stacked = workspace.stack_of(Some(ref_name)).is_some() && lane.branches.len() > 1;
        Self {
            new_below: commits > 0,
            squash_all: commits > 1 && !conflicted,
            unstack: stacked && workspace.target_branch.is_some(),
            stack_on: !stack_on_targets(workspace, ref_name).is_empty(),
            merge: merge_scope(workspace, ref_name).filter(|_| workspace.target.is_some()),
            unapply: (workspace.stack_of(Some(ref_name)))
                .map(|(stack, _)| unapplied_by(workspace, stack))
                .filter(|leaving| leaving.contains(ref_name))
                .unwrap_or_default(),
        }
    }
}

/// The branches unapplying `stack` takes away, top first. The engine unapplies a stack by its
/// top branch, refuses an unnamed one and leaves a stack topped by the target's branch alone.
/// Outside the workspace it checks out the target's branch, so that one and those below it
/// stay.
fn unapplied_by(workspace: &Workspace, stack: &Lane) -> Vec<FullName> {
    match stack.branches.first() {
        Some(top) if top.ref_name.is_some() && !is_target(workspace, top) => {
            (stack.branches.iter())
                .take_while(|branch| workspace.managed || !is_target(workspace, branch))
                .filter_map(|branch| branch.ref_name.clone())
                .collect()
        }
        Some(_) | None => Vec::new(),
    }
}

fn is_target(workspace: &Workspace, branch: &Branch) -> bool {
    (workspace.target_branch.as_ref()).is_some_and(|t| branch.ref_name.as_ref() == Some(t))
}

/// The branches of `workspace`'s stacks that `branch` can be stacked on, right above them, in
/// the order they're listed: any but itself, the one it's right above already and the target.
pub fn stack_on_targets(workspace: &Workspace, branch: &FullName) -> Vec<FullName> {
    let under = (workspace.lane_of(Some(branch)))
        .and_then(|(lane, at)| lane.branches.get(at + 1)?.ref_name.clone());
    (workspace.lanes_in(&Checkout::Main))
        .flat_map(|lane| lane.branches.iter())
        .filter_map(|b| b.ref_name.clone())
        .filter(|name| {
            name != branch
                && Some(name) != under.as_ref()
                && Some(name) != workspace.target_branch.as_ref()
        })
        .collect()
}

/// Which edits of a commit have something to do, so its menu and the palette offer the
/// same ones.
#[derive(Default)]
pub struct CommitEdits {
    /// It's below the top of a named branch, so a new branch can end at it.
    pub new_branch_here: bool,
    pub rewrap: bool,
    pub change_id: bool,
}

impl CommitEdits {
    pub fn of(branch: &Branch, commit: &Commit) -> Self {
        Self {
            new_branch_here: branch.ref_name.is_some()
                && branch.commits.first().map(|c| c.id) != Some(commit.id),
            rewrap: needs_rewrap(&commit.message),
            change_id: commit.has_change_id(),
        }
    }
}

impl AppView {
    /// Register the edits on the element around the navigator and the detail. New branch above
    /// is there in any project; the rest only where the row with the keys lets them do something,
    /// which is also what the palette offers. Where one key does what fits the row, as r rewords a
    /// commit and renames a branch, it's bound to each, and runs the one registered here.
    pub fn edit_actions(&self, el: Div, window: &Window, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let row = self.row_with_keys(window, cx);
        let in_project = row.as_ref().is_none_or(|row| row.project().is_some());
        let el = el.when(in_project, |el| {
            el.on_action(cx.listener(Self::new_branch_on_top))
        });
        match &row {
            Some(Selection::Commit(project, id)) => {
                let edits = (store.find_commit(project, *id))
                    .map_or_else(CommitEdits::default, |(branch, commit)| {
                        CommitEdits::of(branch, commit)
                    });
                let picked = store.among_picks(project, *id);
                // Commits list newest first.
                let oldest_picked = (store.with_picks(project, *id).last()) == Some(id);
                // Conflicted commits are resolved, not uncommitted, as their files are one side's:
                // this one, or any picked with it.
                let conflicted = (store.with_picks(project, *id).iter()).any(|id| {
                    (store.find_commit(project, *id)).is_some_and(|(_, commit)| commit.conflicted)
                });
                el.on_action(cx.listener(Self::reword))
                    .when(!conflicted, |el| el.on_action(cx.listener(Self::uncommit)))
                    .on_action(cx.listener(|this, _: &AddEmptyCommitAbove, window, cx| {
                        this.add_empty_commit(true, window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &AddEmptyCommitBelow, window, cx| {
                        this.add_empty_commit(false, window, cx)
                    }))
                    .on_action(cx.listener(Self::start_cherry_pick))
                    .on_action(cx.listener(|this, _: &MoveToNewBranch, window, cx| {
                        let Some((project, commit)) = this.commit_with_keys(window, cx) else {
                            return;
                        };
                        let id = commit.id;
                        this.store.update(cx, |store, cx| {
                            // With the commits picked with it, as dropping them on New branch does.
                            let ids = store.with_picks(&project, id);
                            let keys = ids.iter().filter_map(|id| store.key_of(&project, *id));
                            let overlay = Overlay::commits(keys.collect::<Vec<_>>());
                            store.move_to_new_branch(&project, ids, None, None, overlay, cx)
                        });
                    }))
                    .when(picked, |el| el.on_action(cx.listener(Self::squash_picked)))
                    // The other way round: the rest go into the one selected, in its place, when
                    // it isn't the oldest of them, which Squash picked commits goes into.
                    .when(picked && !oldest_picked, |el| {
                        let into = *id;
                        el.on_action(cx.listener(
                            move |this, _: &SquashIntoSelected, window, cx| {
                                this.squash_picks(Some(into), window, cx)
                            },
                        ))
                    })
                    .when(edits.new_branch_here, |el| {
                        el.on_action(cx.listener(Self::new_branch_here))
                    })
                    .when(edits.rewrap, |el| {
                        el.on_action(cx.listener(Self::rewrap_message))
                    })
                    .when(edits.change_id, |el| {
                        el.on_action(cx.listener(|this, _: &CopyChangeId, window, cx| {
                            this.copy_commit(true, window, cx)
                        }))
                    })
                    .on_action(cx.listener(|this, _: &CopyMessage, window, cx| {
                        this.copy_commit(false, window, cx)
                    }))
            }
            // A remote's commit, into a branch here.
            Some(Selection::Upstream(..)) => el.on_action(cx.listener(Self::start_cherry_pick)),
            Some(Selection::Branch(project, ref_name)) => {
                let Some(workspace) = store.workspace(project) else {
                    return el;
                };
                let can_pull = (ref_name.as_ref()).is_some_and(|r| workspace.can_pull(r));
                let el = el.when(can_pull, |el| {
                    el.on_action(cx.listener(|this, _: &PullRemote, window, cx| {
                        this.pull_remote(false, window, cx)
                    }))
                    .on_action(cx.listener(
                        |this, _: &TakeRemote, window, cx| this.pull_remote(true, window, cx),
                    ))
                });
                // The rest work on a named branch only, as its menu says. An unnamed one with
                // commits gets a name at its newest.
                let Some(ref_name) = ref_name.as_ref() else {
                    let commits =
                        (workspace.find_branch(None)).is_some_and(|b| !b.commits.is_empty());
                    return el.when(commits, |el| el.on_action(cx.listener(Self::name_branch)));
                };
                let edits = BranchEdits::of(workspace, ref_name);
                el.on_action(cx.listener(Self::rename_branch))
                    .on_action(cx.listener(|this, _: &AddEmptyCommitAbove, window, cx| {
                        this.add_empty_commit(true, window, cx)
                    }))
                    .when(edits.squash_all, |el| {
                        el.on_action(cx.listener(Self::squash_all))
                    })
                    .when(edits.new_below, |el| {
                        el.on_action(cx.listener(Self::new_branch_below))
                    })
                    .when(edits.stack_on, |el| {
                        el.on_action(cx.listener(Self::stack_on))
                    })
                    .when(edits.unstack, |el| el.on_action(cx.listener(Self::unstack)))
                    .when(!edits.unapply.is_empty(), |el| {
                        el.on_action(cx.listener(Self::unapply_stack))
                    })
                    .when(edits.merge.is_some(), |el| {
                        el.on_action(cx.listener(Self::merge_branch))
                    })
            }
            // Through its top branch: merging it merges the whole stack, and unapplying any
            // branch takes the whole stack out.
            Some(Selection::Stack(project, bottom)) => {
                let Some(workspace) = store.workspace(project) else {
                    return el;
                };
                let top = (workspace.lane(bottom.as_ref()))
                    .and_then(|lane| lane.branches.first())
                    .and_then(|top| top.ref_name.as_ref());
                let edits =
                    top.map_or_else(BranchEdits::default, |top| BranchEdits::of(workspace, top));
                el.when(edits.merge == Some(true), |el| {
                    el.on_action(cx.listener(Self::merge_branch))
                })
                .when(!edits.unapply.is_empty(), |el| {
                    el.on_action(cx.listener(Self::unapply_stack))
                })
            }
            // Its name, in place of what its shell titles it.
            Some(Selection::Terminal(..)) => el.on_action(cx.listener(Self::rename_terminal)),
            _ => el,
        }
    }

    /// Bring the commits only the remote of the branch with the keys has into it, the local ones
    /// rebased on top; with `theirs`, after asking, swap the branch for the remote's.
    pub fn pull_remote(&mut self, theirs: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, ref_name)) = self.named_branch_with_keys(window, cx) else {
            return;
        };
        if !(self.store.read(cx).workspace(&project)).is_some_and(|ws| ws.can_pull(&ref_name)) {
            return;
        }
        if !theirs {
            return self.store.update(cx, |store, cx| {
                store.pull_remote(&project, ref_name, None, cx)
            });
        }
        let name = short_ref(&ref_name).into_owned();
        self.confirm_then(
            Some(Selection::Branch(project.clone(), Some(ref_name.clone()))),
            format!("Replace {name} with the remote's version?"),
            &crate::ui::keys_text(
                "This drops its commits the remote doesn't have. You can undo this with ⌘Z.",
            ),
            "Replace",
            window,
            cx,
            then_run(
                project,
                "Replace with the remote's version",
                Overlay::default(),
                backend::upstream::Replace { branch: ref_name },
                move |store, (), cx| {
                    store.snack_undoable(format!("{name} now matches the remote"), cx)
                },
            ),
        );
    }

    /// The commit whose row has the keys, as [`Self::row_with_keys`].
    fn commit_with_keys<'a>(
        &self,
        window: &Window,
        cx: &'a App,
    ) -> Option<(ProjectId, &'a Commit)> {
        let Selection::Commit(project, id) = self.row_with_keys(window, cx)? else {
            return None;
        };
        let (_, commit) = self.store.read(cx).find_commit(&project, id)?;
        Some((project, commit))
    }

    /// The branch whose row has the keys, or such a stack's top one, when it has a name.
    fn named_branch_with_keys(&self, window: &Window, cx: &App) -> Option<(ProjectId, FullName)> {
        match self.row_with_keys(window, cx)? {
            Selection::Branch(..) | Selection::Stack(..) => (self.branch_with_keys(window, cx))
                .and_then(|(project, ref_name)| Some((project, ref_name?))),
            _ => None,
        }
    }

    /// The branch whose row has the keys, or the branch holding such a commit, named or not. A
    /// stack acts through its top branch, which takes the ones below it along.
    pub(crate) fn branch_with_keys(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(ProjectId, Option<FullName>)> {
        let selection = self.row_with_keys(window, cx)?;
        let store = self.store.read(cx);
        let branch = match &selection {
            Selection::Stack(project, bottom) => store
                .workspace(project)?
                .lane(bottom.as_ref())?
                .branches
                .first()?,
            _ => store.branch_for(&selection)?,
        };
        Some((selection.project()?.clone(), branch.ref_name.clone()))
    }

    /// Push the branch with the keys, or from the uncommitted changes the branch they commit to.
    pub fn push_with_keys(&mut self, _: &Push, window: &mut Window, cx: &mut Context<Self>) {
        let detail = (self.detail_with_keys(window, cx).unwrap_or(&self.detail)).read(cx);
        let branch = match self.row_with_keys(window, cx) {
            // A message starts with a capital letter, which typed where the keys act, as after
            // clicking the diff, would push the branch it's for.
            Some(Selection::Uncommitted(_, Checkout::Main)) if detail.composing() => {
                return snack(
                    &self.store,
                    "Not while writing a commit: push from its branch",
                    cx,
                );
            }
            Some(
                Selection::Uncommitted(project, Checkout::Main)
                | Selection::Checkout(project, Checkout::Main),
            ) => {
                let Some(target) = detail.effective_target(&project, cx) else {
                    return snack(&self.store, "Select a branch to push", cx);
                };
                Some((project, Some(target)))
            }
            _ => self.branch_with_keys(window, cx),
        };
        let Some((project, ref_name)) = branch else {
            return;
        };
        self.push_branch(project, ref_name, window, cx)
    }

    /// Push `ref_name`, asking first if that forces away commits or the target branch.
    pub fn push_branch(
        &mut self,
        project: ProjectId,
        ref_name: Option<FullName>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.store.read(cx).workspace(&project) else {
            return;
        };
        if let Some(refused) = ws.push_blocked(ref_name.as_ref()) {
            return snack(&self.store, refused, cx);
        }
        let Some(ref_name) = ref_name else {
            return;
        };
        let drops = ws.push_drops(&ref_name);
        let detail = match ws.forced_target(&ref_name) {
            // Others' work builds on it, so forcing it always asks.
            Some(target) => target_force_detail(target),
            None => {
                let (what, them) = match drops.len() {
                    0 => {
                        return self.store.update(cx, |store, cx| {
                            store.push(&project, ref_name, true, Some(drops), cx)
                        });
                    }
                    1 => ("the commit".to_owned(), "it"),
                    n => (format!("the {n} commits"), "them"),
                };
                // A branch it takes along whose commits only its remote has can't be pulled
                // first when others are stacked on it or a linked worktree rests on it, nor
                // here when a linked worktree has it.
                let stuck = (ws.pushed_with(&ref_name)).find(|b| {
                    !b.incoming.is_empty() && !(b.ref_name.as_ref()).is_some_and(|r| ws.can_pull(r))
                });
                let linked = (stuck.and_then(|b| ws.lane_of(b.ref_name.as_ref())))
                    .is_some_and(|(lane, _)| lane.checkout.is_linked());
                match stuck {
                    None => {
                        format!("It drops {what} only the remote has. Pull first to keep {them}.")
                    }
                    Some(stuck) if linked => format!(
                        "It drops {what} only the remote has. To keep {name}'s, pull it in its \
                         worktree first.",
                        name = stuck.name
                    ),
                    Some(stuck) if (stuck.ref_name.as_ref()).is_some_and(|r| ws.rested_on(r)) => {
                        format!(
                            "It drops {what} only the remote has. {name}'s can't be pulled first \
                         while a worktree rests on it.",
                            name = stuck.name
                        )
                    }
                    Some(stuck) => format!(
                        "It drops {what} only the remote has. To keep {name}'s, unstack the \
                         branches on it and pull it first.",
                        name = stuck.name
                    ),
                }
            }
        };
        // Asked here, as the project's own protection is off unless turned on.
        self.confirm_then(
            Some(Selection::Branch(project.clone(), Some(ref_name.clone()))),
            format!("Force push {}?", short_ref(&ref_name)),
            &detail,
            "Force push",
            window,
            cx,
            move |this, cx| {
                this.store.update(cx, |store, cx| {
                    store.push(&project, ref_name, false, Some(drops), cx)
                })
            },
        );
    }

    /// Register Discard's key for the selected row, only while the rows have the keys: the diff
    /// and the file list say what it takes there, and where they take nothing, as on the box
    /// above a hunk, it mustn't go on from them to everything selected.
    pub fn discard_actions(
        &self,
        el: Stateful<Div>,
        window: &Window,
        cx: &Context<AppView>,
    ) -> Stateful<Div> {
        let selected = self
            .selection(cx)
            .filter(|_| self.rows_have_keys(window, cx));
        el.when(
            selected.is_some_and(|row| self.row_discard(&row, cx).is_some()),
            |el| {
                el.on_action(cx.listener(|this, _: &Discard, window, cx| {
                    let discard = (this.selection(cx)).and_then(|row| this.row_discard(&row, cx));
                    if let Some(discard) = discard {
                        (discard.run)(this, window, cx)
                    }
                }))
            },
        )
    }

    fn rows_have_keys(&self, window: &Window, cx: &App) -> bool {
        self.navigator.focus_handle(cx).contains_focused(window, cx)
            || self.strip_has_keys(window, cx)
    }

    /// Whether Discard's key takes the row `target` from where the keys are.
    pub(crate) fn keys_discard(&self, target: &Selection, window: &Window, cx: &App) -> bool {
        self.rows_have_keys(window, cx) && self.selection(cx).as_ref() == Some(target)
    }

    /// What Discard does to the row `target`, where there's something to throw away: a commit
    /// with those picked with it, a branch, a checkout's changes the composer has checked or all
    /// of them, a terminal or a linked worktree. A branch, a terminal and a worktree go by the
    /// words they're known by.
    pub(crate) fn row_discard(&self, target: &Selection, cx: &App) -> Option<RowDiscard> {
        let store = self.store.read(cx);
        match target.clone() {
            Selection::Commit(project, id) => {
                let ids = store.with_picks(&project, id);
                let phrase = match ids.len() {
                    0 | 1 => "Discard commit".to_owned(),
                    n => format!("Discard {n} commits"),
                };
                let aliases = &["Remove commit", "Delete commit"];
                discarding(&phrase, aliases, move |this, window, cx| {
                    this.discard_commits(project, ids, window, cx)
                })
            }
            Selection::Branch(project, Some(ref_name)) => {
                store.workspace(&project)?;
                discarding("Delete branch", BRANCH_ALIASES, move |this, window, cx| {
                    this.remove_branch(project, ref_name, window, cx)
                })
            }
            Selection::Uncommitted(project, checkout) => {
                let files = store.workspace(&project)?.uncommitted_in(&checkout)?;
                if files.is_empty() {
                    return None;
                }
                let composing = self.detail.read(cx).composing_in(&project, &checkout);
                let phrase = match composing {
                    true => "Discard checked changes",
                    false => "Discard all changes",
                };
                discarding(phrase, &[], move |this, window, cx| {
                    // The target's own, as a pinned page's ⋯ isn't the selected row's.
                    let changes = match composing {
                        true => this.detail.read(cx).selected_changes(cx),
                        false => (this.store.read(cx).workspace(&project))
                            .and_then(|ws| ws.uncommitted_in(&checkout))
                            .unwrap_or_default()
                            .iter()
                            .map(Selected::whole)
                            .collect(),
                    };
                    this.discard(project, checkout, changes, window, cx);
                })
            }
            Selection::Terminal(_, id) => {
                let aliases = &["Remove terminal", "Delete terminal", "Discard terminal"];
                discarding("Close terminal", aliases, move |this, window, cx| {
                    this.close_terminal(id, window, cx)
                })
            }
            Selection::Checkout(project, Checkout::Linked(name)) => {
                store.workspace(&project)?.find_worktree(name.as_ref())?;
                let aliases = &["Remove worktree", "Discard worktree"];
                discarding("Delete worktree", aliases, move |this, window, cx| {
                    this.delete_worktree(&project, &name, window, cx)
                })
            }
            Selection::Project(..)
            | Selection::Section(..)
            | Selection::Checkout(_, Checkout::Main)
            | Selection::Branch(_, None)
            | Selection::Stack(..)
            | Selection::Upstream(..)
            | Selection::Pending(..)
            | Selection::Mesh(..) => None,
        }
    }

    /// Close terminal `id`, however the user closes it, after asking if Settings says to, as
    /// what's running in it goes with it.
    pub(crate) fn close_terminal(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<AppView>,
    ) {
        let store = self.store.read(cx);
        if !store.prefs.confirm_terminal_close {
            return (self.store).update(cx, |store, cx| store.close_terminal(id, cx));
        }
        let Some(title) = store.terminals.title(id) else {
            return;
        };
        let message = format!("Close terminal {}?", quoted(title));
        self.confirm_then(
            store.terminals.selection(id),
            message,
            "Its shell stops, and whatever is running in it.",
            "Close",
            window,
            cx,
            move |this, cx| (this.store).update(cx, |store, cx| store.close_terminal(id, cx)),
        );
    }

    /// Edit the title of the commit with the keys in its row, as a branch's name is, or its whole
    /// message in its header, where it's edited already, on a pinned page or with the navigator
    /// out of sight.
    fn reword(&mut self, _: &Reword, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Selection::Commit(project, id)) = self.row_with_keys(window, cx) else {
            return;
        };
        let page = self.page_to_edit_in(window, cx);
        if page == self.detail
            && self.rows_in_sight()
            && page.read(cx).rewording_selected(cx).is_none()
        {
            (self.navigator).update(cx, |navigator, cx| {
                navigator.reword(project, id, window, cx)
            })
        } else {
            page.update(cx, |detail, cx| detail.start_reword(window, cx))
        }
    }

    /// The page whose header a name or a message is edited in: the pinned one with the keys, as
    /// the navigator edits only the selected row, else the home tile's.
    fn page_to_edit_in(&self, window: &Window, cx: &App) -> Entity<Detail> {
        (self.detail_with_keys(window, cx).unwrap_or(&self.detail)).clone()
    }

    /// Edit the selected terminal's name in its row.
    fn rename_terminal(&mut self, _: &RenameTerminal, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Selection::Terminal(project, id)) = self.selection(cx) else {
            return;
        };
        // Only the terminal overview lists one in a folder.
        let Some(project) = project else {
            self.focus_terminals(&FocusTerminals, window, cx);
            // It has the keys a draw later, and across the top is drawn only once it has them.
            return Self::once_drawn(window, cx, move |_, window, cx| {
                Self::once_drawn(window, cx, move |this, window, cx| {
                    (this.terminals.clone()).update(cx, |this, cx| this.rename(id, window, cx))
                })
            });
        };
        if !self.rows_in_sight() {
            self.set_navigator(true, window, cx);
        }
        (self.navigator).update(cx, |navigator, cx| {
            navigator.rename_terminal(project, id, window, cx)
        })
    }

    fn rename_branch(&mut self, _: &RenameBranch, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Selection::Branch(project, Some(ref_name))) = self.row_with_keys(window, cx) {
            self.edit_branch_name(project, Some(ref_name), window, cx)
        }
    }

    /// Name the unnamed branch at its newest commit.
    fn name_branch(&mut self, _: &NameBranch, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Selection::Branch(project, None)) = self.row_with_keys(window, cx) {
            self.edit_branch_name(project, None, window, cx)
        }
    }

    /// Edit the name of `project`'s branch `ref_name` in its row, or in its header on a pinned
    /// page, or give the unnamed branch one when it's `None`.
    fn edit_branch_name(
        &mut self,
        project: ProjectId,
        ref_name: Option<FullName>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = self.page_to_edit_in(window, cx);
        if page != self.detail {
            return self.rename_branch_in_header(page, project, ref_name, window, cx);
        }
        let submit = self.submit_branch_name(&project, ref_name.clone(), cx);
        // The name is edited in its row there, out over the detail too.
        if !self.rows_in_sight() {
            self.set_navigator(true, window, cx);
        }
        (self.navigator).update(cx, |navigator, cx| {
            navigator.rename(project, ref_name, window, cx, submit)
        })
    }

    /// Edit the name of `project`'s branch `ref_name` in the header of its `page`, or give the
    /// unnamed branch one when it's `None`.
    pub(crate) fn rename_branch_in_header(
        &mut self,
        page: Entity<Detail>,
        project: ProjectId,
        ref_name: Option<FullName>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let submit = self.submit_branch_name(&project, ref_name.clone(), cx);
        page.update(cx, |detail, cx| {
            detail.rename_branch(project, ref_name, window, cx, submit)
        })
    }

    /// What saving a name typed for `project`'s branch `ref_name` does: rename it, or with
    /// `None` name the unnamed branch at its newest commit.
    fn submit_branch_name(
        &self,
        project: &ProjectId,
        ref_name: Option<FullName>,
        cx: &App,
    ) -> impl FnOnce(String, &mut App) + 'static + use<> {
        let store = self.store.read(cx);
        let branch = Selection::Branch(project.clone(), ref_name.clone());
        let undoable = store.undoable(project, store.checkout_of(&branch));
        // Renamed on a pinned page, what's selected stays selected.
        let select = store.selection.as_ref() == Some(&branch);
        let workspace = store.workspace(project);
        // An unnamed branch has no ref to rename, so it gets one at its newest commit.
        let unnamed_top = (workspace.filter(|_| ref_name.is_none()))
            .and_then(|ws| Some(ws.find_branch(None)?.commits.first()?.id));
        // As the desktop app says: a rename doesn't reach the remote.
        let pushed = (workspace.and_then(|ws| ws.find_branch(ref_name.as_ref())))
            .is_some_and(|branch| branch.push != backend::PushState::NeverPushed);
        let (store, detail) = (self.store.clone(), self.detail.downgrade());
        let (at, selected, from) = (project.clone(), project.clone(), ref_name);
        move |name: String, cx: &mut App| {
            let renamed = from.clone();
            let done = move |store: &mut Store, to: FullName, cx: &mut Context<Store>| {
                (detail.update(cx, |detail, cx| {
                    detail.branch_renamed(&selected, from.as_ref(), &to, cx)
                }))
                .ok();
                store.retile_branch(&selected, from.as_ref(), &to, cx);
                if !undoable {
                    store.keep_last_snapshot(cx);
                }
                if pushed {
                    let message = format!(
                        "Renamed to {}. The remote keeps the old name, and pushing again makes a \
                         new remote branch, apart from any pull request of the old one",
                        short_ref(&to)
                    );
                    store.snack_after(undoable, message, cx);
                }
                if select {
                    store.select(Some(Selection::Branch(selected, Some(to))), cx)
                }
            };
            store.update(cx, |store, cx| match (renamed, unnamed_top) {
                (Some(branch), _) => {
                    let renaming = Some(branch.clone());
                    let op = |name| backend::RenameBranch { branch, name };
                    run_named(store, &at, renaming, name, op, done, cx)
                }
                (None, Some(top)) => {
                    let op = |name| backend::NameBranch { top, name };
                    run_named(store, &at, None, name, op, done, cx)
                }
                (None, None) => store.snack("The branch has no commit to name it at", cx),
            })
        }
    }

    fn new_branch_on_top(
        &mut self,
        _: &NewBranchOnTop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((project, below)) = self
            .branch_with_keys(window, cx)
            .and_then(|(project, ref_name)| Some((project, ref_name?)))
        else {
            return;
        };
        // A linked worktree's branch isn't one the composer here picks. On top of the one it
        // has checked out, the worktree checks the new one out and commits there, so the title
        // says so.
        let store = self.store.read(cx);
        let worktree = (self.row_with_keys(window, cx)).and_then(|s| store.worktree_for(&s));
        let checked_out_in = (store.workspace(&project))
            .and_then(|ws| ws.checked_out_in(&below))
            .map(|w| w.name.clone());
        let (here, at) = (worktree.is_none(), BranchAt::Above(below.clone()));
        let create = backend::CreateDependentBranch { below };
        self.new_branch_at(project, here, checked_out_in, at, window, cx, create);
    }

    /// Make a branch with a made-up name with `op` and select it, for r to rename, as the other
    /// apps do. One made on top (`on_top`) is what the next commit goes to; one splitting a
    /// stack isn't. `checked_out_in` names the linked worktree that checks it out. It shows
    /// `at` its place and is selected at once, by the name it'll likely get.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn new_branch_at(
        &mut self,
        project: ProjectId,
        on_top: bool,
        checked_out_in: Option<bstr::BString>,
        at: BranchAt,
        window: &mut Window,
        cx: &mut Context<Self>,
        op: impl backend::Intent<Done = FullName>,
    ) {
        let (selected, detail) = (project.clone(), self.detail.downgrade());
        let store = self.store.read(cx);
        // The checkout whose lane it's made in, none for a stack of its own.
        let checkout = match &at {
            BranchAt::Stack => None,
            BranchAt::Above(next) | BranchAt::Below(next) => {
                store.checkout_of(&Selection::Branch(project.clone(), Some(next.clone())))
            }
            BranchAt::EndingAt(id) => store.checkout_of(&Selection::Commit(project.clone(), *id)),
        };
        let undoable = store.undoable(&project, checkout);
        let overlay = Overlay {
            selects_made: true,
            ..Overlay::new_branch(store.workspace(&project), at)
        };
        let done = move |store: &mut Store, branch: FullName, cx: &mut Context<Store>| {
            // Gone elsewhere meanwhile, as to commit there, the composer stays where it's put.
            if on_top && !store.staying {
                (detail.update(cx, |detail, cx| {
                    detail.branch_created(&selected, branch.clone(), cx)
                }))
                .ok();
            }
            let message = match checked_out_in {
                Some(worktree) => {
                    format!("Created {}, checked out in {worktree}", short_ref(&branch))
                }
                None => format!("Created {}", short_ref(&branch)),
            };
            store.select(Some(Selection::Branch(selected, Some(branch))), cx);
            store.snack_after(undoable, message, cx)
        };
        // The navigator, where it's selected, takes the keys, as r to rename it.
        self.focus_navigator(&FocusNavigator, window, cx);
        self.store.update(cx, |store, cx| {
            store.apply(&project, "Create branch", overlay, op, done, cx)
        });
    }

    /// Take the commit with the keys, with the commits picked with it, out of its branch and into
    /// uncommitted changes.
    fn uncommit(&mut self, _: &Uncommit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Selection::Commit(project, id)) = self.row_with_keys(window, cx) {
            self.store.update(cx, |store, cx| {
                let ids = store.with_picks(&project, id);
                store.uncommit(&project, ids, None, cx)
            })
        }
    }

    fn remove_branch(
        &mut self,
        project: ProjectId,
        ref_name: FullName,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = short_ref(&ref_name).into_owned();
        let store = self.store.read(cx);
        let Some((lane, _)) =
            (store.workspace(&project)).and_then(|ws| ws.lane_of(Some(&ref_name)))
        else {
            return;
        };
        // The lane as the deletes already asked for leave it, which this one follows.
        let lane = store.after_deletes(&project, &lane.branches);
        let Some(at) = lane
            .iter()
            .position(|branch| branch.ref_name.as_ref() == Some(&ref_name))
        else {
            return;
        };
        let selection = Selection::Branch(project.clone(), Some(ref_name.clone()));
        let named = |b: &&Branch| b.ref_name.is_some();
        let only_named = lane.iter().filter(named).count() < 2;
        if only_named && store.in_linked(&selection) {
            let message = format!("{name} is its worktree's last branch, which keeps it");
            return snack(&self.store, message, cx);
        }
        // Unnamed commits in its stack aren't its own to take along.
        let commits = lane.get(at).map_or(&[][..], |b| &b.commits);
        let lane_commits: usize = lane.iter().map(|b| b.commits.len()).sum();
        if only_named && commits.len() < lane_commits {
            let message = format!(
                "To delete {name} and its commits, unapply it, then delete it from Branches"
            );
            return snack(&self.store, message, cx);
        }
        // Dropping them would rewrite a linked worktree resting on them too, which undo can't
        // bring back.
        let ids: Vec<CommitId> = commits.iter().map(|c| c.id).collect();
        let moved = store.moved_by(&project, &ids);
        if let Some(worktree) = moved.iter().find_map(Checkout::linked) {
            let message = format!("The {worktree} worktree rests on {name}, which keeps it");
            return snack(&self.store, message, cx);
        }
        // The oplog doesn't keep a linked worktree's branches, so it can't bring one back.
        let undoable = store.undoable(&project, store.checkout_of(&selection));
        let (detail, deleted) = match commits.len() {
            0 => (
                "This can't be undone.".to_owned(),
                format!("Deleted {name}"),
            ),
            1 => (
                "Its commit goes too. This can't be undone.".to_owned(),
                format!("Deleted {name} and its commit"),
            ),
            n => (
                format!("Its {n} commits go too. This can't be undone."),
                format!("Deleted {name} and its {n} commits"),
            ),
        };
        let overlay = match only_named {
            true => Overlay {
                branches: HashSet::from([ref_name.clone()]),
                ..Overlay::rewriting_main()
            },
            false => Overlay {
                commits: commits.iter().map(|c| c.key.clone()).collect(),
                deleted_branches: HashSet::from([ref_name.clone()]),
                ..Overlay::rewriting_main()
            },
        };
        // What the user saw on top, so new commits made meanwhile aren't dropped unseen.
        let delete = backend::DeleteBranchAndCommits {
            branch: ref_name,
            tip: commits.first().map(|c| c.id),
        };
        let run = move |this: &mut AppView, cx: &mut Context<AppView>| {
            let done = move |store: &mut Store, (), cx: &mut Context<Store>| {
                store.snack_after(undoable, deleted, cx)
            };
            this.store.update(cx, |store, cx| {
                store.apply(&project, "Delete branch", overlay, delete, done, cx)
            })
        };
        if undoable {
            return run(self, cx);
        }
        let message = format!("Delete branch {name}?");
        self.confirm_then(Some(selection), message, &detail, "Delete", window, cx, run);
    }

    /// Drop commits `ids` of `project` and what they changed, the newest listed first.
    fn discard_commits(
        &mut self,
        project: ProjectId,
        ids: Arc<[CommitId]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(&newest) = ids.first() else {
            return;
        };
        let store = self.store.read(cx);
        let moved = store.moved_by(&project, &ids);
        let in_worktree = moved.iter().any(Checkout::is_linked);
        let undoable = store.undoable(&project, moved);
        let overlay = Overlay::commits(ids.iter().filter_map(|id| store.key_of(&project, *id)));
        let (message, done) = match ids.len() {
            1 => (
                format!(
                    "Discard commit {}?",
                    store.short_reference(&project, newest)
                ),
                "Commit discarded".to_owned(),
            ),
            n => (
                format!("Discard {n} commits?"),
                format!("{n} commits discarded"),
            ),
        };
        let detail = match in_worktree {
            false => "Their changes are dropped. This can't be undone.",
            true => "Their changes are dropped from the worktree too. This can't be undone.",
        };
        let at = Selection::Commit(project.clone(), newest);
        let run = then_run(
            project,
            "Discard commit",
            overlay,
            backend::DiscardCommits { commits: ids },
            move |store, (), cx| store.snack_after(undoable, done, cx),
        );
        if undoable {
            return run(self, cx);
        }
        self.confirm_then(Some(at), message, detail, "Discard", window, cx, run);
    }

    /// Throw away uncommitted changes of `worktree`.
    /// The main checkout's go at once, with Undo on the snackbar as in Zed's review. A linked
    /// worktree's always ask, as the oplog can't bring them back, and so do the main
    /// checkout's while it can't record them.
    pub fn discard(
        &mut self,
        project: ProjectId,
        worktree: Checkout,
        changes: Vec<Selected>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.read(cx);
        let lasting = match &worktree {
            Checkout::Linked(_) => Some("Changes discarded in a linked worktree can't be undone."),
            Checkout::Main if (store.workspace(&project)).is_some_and(|ws| ws.unrecorded) => Some(
                "With no commits yet, no branch checked out or no target, discarded changes can't \
                 be undone.",
            ),
            Checkout::Main => None,
        };
        // A submodule's own work goes with it too, which the oplog doesn't record.
        let why = (changes.iter())
            .find(|change| change.file.submodule().is_some())
            .map(|sub| match sub.file.kind {
                backend::ChangeKind::Added => format!(
                    "{} is a repository of its own. Discarding deletes it and everything in it, \
                     and undo can't bring it back.",
                    sub.file.path
                ),
                _ => format!(
                    "Discarding resets {} to the commit recorded for it. Uncommitted changes in it \
                     are deleted, and undo can't bring them back.",
                    sub.file.path
                ),
            })
            .or(lasting.map(str::to_owned));
        let ask = match (why, &changes[..]) {
            (_, []) => return,
            (None, _) => None,
            (Some(why), picked) => {
                let what = match picked {
                    [one] if one.hunks.is_some() => format!("part of {}", one.file.path),
                    [one] => format!("changes to {}", one.file.path),
                    _ => format!("changes to {} files", picked.len()),
                };
                Some((format!("Discard {what}?"), why))
            }
        };
        let undoable = lasting.is_none();
        let at = Selection::Uncommitted(project.clone(), worktree.clone());
        let overlay = Overlay {
            rereads: Rereads::Files,
            files_in: worktree.clone(),
            ..Overlay::files(&changes)
        };
        // Asked already when undo can't take it back; else, when GitButler can't record it
        // after all, nothing goes, and the card asks.
        let changes: Arc<[Selected]> = changes.into();
        let (asked, again) = (project.clone(), changes.clone());
        let discard = backend::DiscardChanges {
            changes,
            checkout: worktree,
            unrecorded: !undoable,
        };
        let run = then_run(
            project,
            "Discard",
            overlay,
            discard,
            move |store, outcome, cx| match outcome {
                None => store.snack_after(undoable, "Changes discarded", cx),
                Some(Undiscarded::Unrecorded(why)) => store.error_with_retry(
                    store.card_title(&asked, "Changes weren't discarded".into()),
                    format!("GitButler couldn't record them to undo: {why}"),
                    "Discard anyway",
                    move |store, cx| discard_unrecorded(store, &asked, again.clone(), cx),
                    cx,
                ),
                Some(Undiscarded::Partway(why)) => store.error(
                    store.card_title(&asked, "Discard failed".into()),
                    format!("{why}\nUndo puts back anything it threw away before that."),
                    cx,
                ),
            },
        );
        match ask {
            None => run(self, cx),
            Some((message, detail)) => {
                self.confirm_then(Some(at), message, &detail, "Discard", window, cx, run)
            }
        }
    }

    /// An empty commit above or below the commit with the keys, or on top of such a branch,
    /// selected, as the TUI selects it: its stand-in at once, and it once it's there.
    fn add_empty_commit(&mut self, above: bool, window: &Window, cx: &mut Context<Self>) {
        let at = match self.row_with_keys(window, cx) {
            Some(Selection::Commit(project, id)) if above => {
                (project, Destination::AboveCommit(id))
            }
            Some(Selection::Commit(project, id)) => (project, Destination::BelowCommit(id)),
            Some(Selection::Branch(project, Some(ref_name))) => {
                (project, Destination::Branch(ref_name))
            }
            _ => return,
        };
        let (project, to) = at;
        let selected = project.clone();
        self.store.update(cx, |store, cx| {
            // It shows where it goes right away, dimmed until it's there.
            let at = store.new_at(&project, &to);
            let overlay = Overlay {
                new_commit: at.map(|at| (at, SharedString::default())),
                selects_made: true,
                ..Overlay::default()
            };
            store.apply(
                &project,
                "Add empty commit",
                overlay,
                backend::InsertEmptyCommit { at: to },
                move |store, made, cx| {
                    store.select(Some(Selection::Commit(selected, made)), cx);
                    store.snack_undoable("Empty commit added", cx)
                },
                cx,
            )
        });
    }

    /// Start cherry-picking the commit with the keys, and those picked with it, or a remote's, in
    /// the navigator, which steps through where copies of them can go.
    fn start_cherry_pick(&mut self, _: &CherryPick, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.row_with_keys(window, cx);
        (self.navigator).update(cx, |navigator, cx| {
            navigator.start_cherry_pick(row, window, cx)
        });
    }

    /// Squash every commit of the branch with the keys into its oldest, keeping all messages.
    fn squash_all(&mut self, _: &SquashAll, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, ref_name)) = self.named_branch_with_keys(window, cx) else {
            return;
        };
        let store = self.store.read(cx);
        let Some(branch) = store
            .workspace(&project)
            .and_then(|ws| ws.find_branch(Some(&ref_name)))
        else {
            return;
        };
        let Some((oldest, rest)) = branch.commits.split_last() else {
            return;
        };
        if rest.is_empty() {
            return;
        }
        let squash = backend::Squash {
            commits: rest.iter().map(|c| c.id).collect(),
            into: oldest.id,
            keep: backend::Messages::Both,
            emptied: None,
        };
        self.store
            .update(cx, |store, cx| store.squash(&project, squash, cx));
    }

    /// Squash the picked commits into the oldest of them.
    fn squash_picked(&mut self, _: &SquashPicked, window: &mut Window, cx: &mut Context<Self>) {
        self.squash_picks(None, window, cx)
    }

    /// Squash the picked commits into one, in the place of `into` when it's one of them, or
    /// of the oldest. Their messages are kept, one after another.
    pub fn squash_picks(
        &mut self,
        into: Option<CommitId>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Selection::Commit(project, _)) = self.row_with_keys(window, cx) else {
            return;
        };
        let store = self.store.read(cx);
        let Some(workspace) = store.workspace(&project) else {
            return;
        };
        // The workspace lists commits newest first.
        let picked: Vec<_> = (workspace.commits())
            .map(|c| c.id)
            .filter(|id| store.picked.contains(id))
            .collect();
        let oldest = picked.last().copied();
        let Some(into) = into.filter(|id| store.picked.contains(id)).or(oldest) else {
            return;
        };
        let rest: Arc<[_]> = picked.into_iter().filter(|id| *id != into).collect();
        if rest.is_empty() {
            return;
        }
        // The engine refuses these too, without saying what to do about it.
        if (workspace.commits()).any(|c| c.conflicted && store.picked.contains(&c.id)) {
            return snack(
                &self.store,
                "Resolve the conflicted commits first, then squash",
                cx,
            );
        }
        let squash = backend::Squash {
            commits: rest,
            into,
            keep: backend::Messages::Both,
            emptied: None,
        };
        self.store.update(cx, |store, cx| {
            store.picked.clear();
            store.squash(&project, squash, cx)
        });
    }

    /// A new branch under the one with the keys, which keeps its commits.
    fn new_branch_below(
        &mut self,
        _: &NewBranchBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((project, ref_name)) = self.named_branch_with_keys(window, cx) else {
            return;
        };
        let oldest = self
            .store
            .read(cx)
            .workspace(&project)
            .and_then(|ws| ws.find_branch(Some(&ref_name)))
            .and_then(|branch| branch.commits.last())
            .map(|commit| commit.id);
        let Some(oldest) = oldest else {
            return;
        };
        let create = backend::CreateBranchAtCommit {
            commit: oldest,
            below: true,
        };
        let at = BranchAt::Below(ref_name);
        self.new_branch_at(project, false, None, at, window, cx, create);
    }

    /// Split the branch of the commit with the keys at it.
    fn new_branch_here(&mut self, _: &NewBranchHere, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((project, commit)) = self.commit_with_keys(window, cx) {
            let id = commit.id;
            self.new_branch_ending_at(project, id, window, cx)
        }
    }

    /// Split commit `id`'s branch: a new branch ending at it takes it and the commits below it.
    pub(crate) fn new_branch_ending_at(
        &mut self,
        project: ProjectId,
        id: CommitId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let create = backend::CreateBranchAtCommit {
            commit: id,
            below: false,
        };
        let at = BranchAt::EndingAt(id);
        self.new_branch_at(project, false, None, at, window, cx, create);
    }

    /// Offer the branches the one with the keys can be stacked on, to put it right above the one
    /// picked, as dropping it on that branch does.
    fn stack_on(&mut self, _: &StackOn, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, ref_name)) = self.named_branch_with_keys(window, cx) else {
            return;
        };
        let store = self.store.read(cx);
        let Some(workspace) = store.workspace(&project) else {
            return;
        };
        let what = Moving::Branch(ref_name.clone());
        let choices = (stack_on_targets(workspace, &ref_name).into_iter())
            .map(|target| Selection::Branch(project.clone(), Some(target)))
            .filter(|target| Transfer::resolve(&what, target, Place::Into, store).is_some())
            .map(|target| {
                let label = match &target {
                    Selection::Branch(_, Some(name)) => short_ref(name).into_owned(),
                    _ => String::new(),
                };
                let what = what.clone();
                crate::palette::Choice::new(label, move |this, window, cx| {
                    this.land(&what, &target, Place::Into, None, window, cx)
                })
            })
            .collect();
        let place = store.place(&Selection::Branch(project, Some(ref_name)));
        self.open_picker(
            Some(place),
            "Search branches",
            "Stack on",
            choices,
            window,
            cx,
        );
    }

    fn unstack(&mut self, _: &Unstack, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, ref_name)) = self.named_branch_with_keys(window, cx) else {
            return;
        };
        self.store.update(cx, |store, cx| {
            store.unstack(&project, ref_name, None, None, cx)
        });
    }

    fn unapply_stack(&mut self, _: &UnapplyStack, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, ref_name)) = self.named_branch_with_keys(window, cx) else {
            return;
        };
        // The stack goes at once, and the snackbar counts the other branches leaving with it.
        let Some(leaving): Option<HashSet<FullName>> = (self.store.read(cx).workspace(&project))
            .map(|ws| BranchEdits::of(ws, &ref_name).unapply.into_iter().collect())
            .filter(|leaving: &HashSet<FullName>| !leaving.is_empty())
        else {
            return;
        };
        let name = match leaving.len() {
            0 | 1 => short_ref(&ref_name).into_owned(),
            2 => format!("{} and the other branch in its stack", short_ref(&ref_name)),
            n => format!(
                "{} and the {} other branches in its stack",
                short_ref(&ref_name),
                n - 1
            ),
        };
        self.store.update(cx, |store, cx| {
            store.apply(
                &project,
                "Unapply",
                Overlay {
                    branches: leaving,
                    ..Overlay::rewriting_main()
                },
                backend::UnapplyStack { branch: ref_name },
                move |store, (), cx| store.snack_undoable(format!("Unapplied {name}"), cx),
                cx,
            )
        });
    }

    /// Put the branch with the keys onto the target and push it there, after asking: the push
    /// can't be undone. A target with no upstream just moves, which can be. The bottom branch
    /// of a stack merges alone; the top one with the branches below it.
    fn merge_branch(&mut self, _: &MergeBranch, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, ref_name)) = self.named_branch_with_keys(window, cx) else {
            return;
        };
        let store = self.store.read(cx);
        let Some(workspace) = store.workspace(&project) else {
            return;
        };
        let Some((target, behind, local)) =
            (workspace.target.as_ref()).map(|t| (t.name.clone(), t.workspace_behind, t.local))
        else {
            return;
        };
        let Some(whole_stack) = merge_scope(workspace, &ref_name) else {
            return;
        };
        // What merges leaves at once: the whole stack, each branch of it listed so a selection
        // on any, or on its caption, moves off; or the bottom branch and its commits.
        let overlay = match whole_stack {
            true => Overlay {
                branches: (workspace.stack_of(Some(&ref_name)).into_iter())
                    .flat_map(|(stack, _)| stack.branches.iter().filter_map(|b| b.ref_name.clone()))
                    .collect(),
                ..Overlay::default()
            },
            false => Overlay {
                commits: (workspace.find_branch(Some(&ref_name)).into_iter())
                    .flat_map(|branch| branch.commits.iter().map(|c| c.key.clone()))
                    .collect(),
                deleted_branches: HashSet::from([ref_name.clone()]),
                ..Overlay::default()
            },
        };
        // The branch and those below it, where its ref is even when it has no commits of its
        // own.
        let merging: Vec<&Branch> = (workspace.stack_of(Some(&ref_name)).into_iter())
            .flat_map(|(stack, at)| stack.branches.get(at..).unwrap_or_default())
            .collect();
        // What the question shows, to merge only that: the newest commit among them.
        let Some(tip) = merging.iter().flat_map(|branch| &branch.commits).next() else {
            return;
        };
        let tip = tip.id;
        // Commits only the merging branches' remotes have, as a teammate's not pulled yet.
        let remote_only: usize = merging.iter().map(|branch| branch.incoming.len()).sum();
        let (name, merged) = (short_ref(&ref_name).into_owned(), project.clone());
        let (what, whose, remotes) = match whole_stack {
            true => (
                match merging.len() {
                    2 => format!("{name} and the branch below it"),
                    _ => format!("{name} and the branches below it"),
                },
                "Their",
                "their remotes",
            ),
            false => (name.clone(), "Its", "its remote"),
        };
        let left_behind = match remote_only {
            0 => String::new(),
            1 => format!(" 1 commit on {remotes} isn't pulled yet, so it won't be merged."),
            n => format!(" {n} commits on {remotes} aren't pulled yet, so they won't be merged."),
        };
        // Merging brings the target's new commits into the workspace, as Update does.
        let update = match behind {
            true => format!(
                " Your other branches and changes then update onto {target}, which can leave \
                 conflicts."
            ),
            false => String::new(),
        };
        self.confirm_then(
            Some(Selection::Branch(project.clone(), Some(ref_name.clone()))),
            format!("Merge {what} into {target}?"),
            &match local {
                true => format!("{whose} commits go straight onto {target}.{left_behind}{update}"),
                false => format!(
                    "{whose} commits go straight onto {target} and get pushed, skipping \
                     review. A push can't be undone.{left_behind}{update}"
                ),
            },
            "Merge",
            window,
            cx,
            then_run(
                project,
                Label::new("Merge", format!("Merge {name}")),
                overlay,
                backend::upstream::MergeIntoTarget {
                    branch: ref_name.clone(),
                    tip,
                    whole_stack,
                },
                move |store, left, cx| {
                    // Undo would bring the branch back here while the target keeps it.
                    store.drop_last_step();
                    // What the update after it left conflicted, as Update says.
                    let mut said =
                        vec![format!("Merged into {target}{}", store.in_project(&merged))];
                    said.extend(crate::state::conflicted_parts(&left.conflicted));
                    said.extend(crate::state::marked_parts(&left.marked));
                    if left.update_needed {
                        said.push("the other branches need an Update".to_owned());
                    }
                    store.snack(said.join(", "), cx)
                },
            ),
        );
    }

    fn rewrap_message(&mut self, _: &RewrapMessage, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, commit)) = self.commit_with_keys(window, cx) else {
            return;
        };
        let message = backend::wrapped_message(&commit.message);
        let overlay = Overlay {
            reworded: Some((commit.key.clone(), message.clone())),
            ..Overlay::default()
        };
        let reword = backend::Reword {
            commit: commit.id,
            message,
        };
        self.store.update(cx, |store, cx| {
            store.apply(
                &project,
                "Rewrap message",
                overlay,
                reword,
                move |store, rewritten, cx| {
                    store.follow(&rewritten, cx);
                    store.snack_undoable("Message rewrapped", cx)
                },
                cx,
            )
        });
    }

    /// Copy the change ID of the commit with the keys, or its whole message.
    fn copy_commit(&mut self, change_id: bool, window: &Window, cx: &mut Context<Self>) {
        let Some((_, commit)) = self.commit_with_keys(window, cx) else {
            return;
        };
        let text = if change_id {
            commit.key.clone()
        } else {
            commit.message.clone()
        };
        if text.trim().is_empty() {
            return clipboard::copy_saying(&self.store, text, "Copied an empty message", cx);
        }
        clipboard::copy(&self.store, text, cx);
    }

    /// Move `files` out of `commit` into a new commit right above it, and select that one.
    pub fn split_off(
        &mut self,
        project: ProjectId,
        commit: CommitId,
        files: Arc<[Selected]>,
        cx: &mut Context<Self>,
    ) {
        let selected = project.clone();
        self.store.update(cx, |store, cx| {
            store.apply(
                &project,
                "Split commit",
                Overlay::commit_files(store.key_of(&project, commit), files.iter()),
                backend::SplitOff { commit, files },
                move |store, (_, new), cx| {
                    store.select(Some(Selection::Commit(selected, new)), cx);
                    store.snack_undoable("Split into a new commit", cx)
                },
                cx,
            )
        });
    }

    /// Take `files` out of `commit` as if it had never made them, asking first when that
    /// can't be undone.
    pub fn discard_from_commit(
        &mut self,
        project: ProjectId,
        commit: CommitId,
        files: Arc<[Selected]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let what = match &*files {
            [file] if file.hunks.is_some() => format!("part of {}", file.file.path),
            [file] => file.file.path.clone(),
            files => format!("{} files", files.len()),
        };
        let store = self.store.read(cx);
        // The oplog can't bring back a linked worktree's files.
        let moved = store.moved_by(&project, &[commit]);
        let undoable = store.undoable(&project, moved);
        let overlay = Overlay::commit_files(store.key_of(&project, commit), files.iter());
        // A branch's diff takes a file out of every commit that made it.
        let several = files.iter().any(|file| file.made_by.len() > 1);
        let whose = if files.len() == 1 { "its" } else { "their" };
        let (question, done) = match several {
            true => (
                format!("Discard {what} from {whose} commits?"),
                "Discarded from every commit",
            ),
            false => (
                format!(
                    "Discard {what} from commit {}?",
                    store.short_reference(&project, commit)
                ),
                "Discarded from the commit",
            ),
        };
        let at = Selection::Commit(project.clone(), commit);
        let run = then_run(
            project,
            "Discard from commit",
            overlay,
            backend::DiscardFromCommit { commit, files },
            move |store, rewritten, cx| {
                store.follow(&rewritten, cx);
                store.snack_after(undoable, done, cx)
            },
        );
        if undoable {
            return run(self, cx);
        }
        self.confirm_then(
            Some(at),
            question,
            "The commit, and the ones after it, lose the change. This can't be undone.",
            "Discard",
            window,
            cx,
            run,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::merge_scope;
    use crate::backend::model::build::{branch, full, workspace};
    use crate::backend::{Branch, Review, ReviewState, Workspace, short_ref};

    fn reviewed(name: &str, commits: &[u8], state: ReviewState) -> Branch {
        Branch {
            review: Some(Review {
                state,
                ..Review::default()
            }),
            ..branch(name, commits)
        }
    }

    fn scope(stack: Vec<Branch>, name: &str) -> Option<bool> {
        merge_scope(
            &workspace(vec![stack], Vec::new()),
            &full(&format!("refs/heads/{name}")),
        )
    }

    /// The branches unapplying `name` takes away.
    fn unapplies(ws: &Workspace, name: &str) -> Vec<String> {
        (super::BranchEdits::of(ws, &full(&format!("refs/heads/{name}"))).unapply)
            .iter()
            .map(|name| short_ref(name).into_owned())
            .collect()
    }

    fn checked_out_by_itself(stack: Vec<Branch>) -> Workspace {
        Workspace {
            managed: false,
            target_branch: Some(full("refs/heads/main")),
            ..workspace(vec![stack], Vec::new())
        }
    }

    #[test]
    fn a_branch_checked_out_by_itself_unapplies() {
        let ws = checked_out_by_itself(vec![branch("feature", &[1])]);
        assert_eq!(unapplies(&ws, "feature"), ["feature"]);
    }

    #[test]
    fn the_targets_branch_checked_out_by_itself_does_not_unapply() {
        let ws = checked_out_by_itself(vec![branch("main", &[1])]);
        assert!(
            unapplies(&ws, "main").is_empty(),
            "it would check out itself"
        );
    }

    #[test]
    fn outside_the_workspace_the_targets_branch_and_those_below_it_stay() {
        let ws = checked_out_by_itself(vec![
            branch("feature", &[3]),
            branch("main", &[2]),
            branch("wip", &[1]),
        ]);
        assert_eq!(
            unapplies(&ws, "feature"),
            ["feature"],
            "main is checked out in its place"
        );
        assert!(unapplies(&ws, "main").is_empty());
        assert!(unapplies(&ws, "wip").is_empty(), "it's still below main");
    }

    #[test]
    fn a_stack_with_an_unnamed_top_does_not_unapply() {
        let ws = checked_out_by_itself(vec![branch("", &[2]), branch("feature", &[1])]);
        assert!(
            unapplies(&ws, "feature").is_empty(),
            "the engine unapplies a stack by its top's name"
        );
    }

    #[test]
    fn in_the_workspace_the_whole_stack_unapplies_with_the_targets_branch() {
        let ws = Workspace {
            managed: true,
            ..checked_out_by_itself(vec![branch("feature", &[2]), branch("main", &[1])])
        };
        assert_eq!(unapplies(&ws, "main"), ["feature", "main"]);
    }

    #[test]
    fn in_the_workspace_a_stack_topped_by_the_targets_branch_does_not_unapply() {
        let ws = Workspace {
            managed: true,
            ..checked_out_by_itself(vec![branch("main", &[1])])
        };
        assert!(
            unapplies(&ws, "main").is_empty(),
            "the engine leaves the target's branch alone"
        );
    }

    #[test]
    fn a_branch_stacks_on_any_other_but_the_one_it_is_on_and_the_target() {
        let ws = Workspace {
            target_branch: Some(full("refs/heads/main")),
            ..workspace(
                vec![
                    vec![branch("ui", &[3]), branch("api", &[2])],
                    vec![branch("typo", &[4])],
                ],
                vec![],
            )
        };
        let names = |branch: &str| -> Vec<String> {
            super::stack_on_targets(&ws, &full(&format!("refs/heads/{branch}")))
                .iter()
                .map(|name| short_ref(name).into_owned())
                .collect()
        };
        assert_eq!(names("ui"), ["typo"], "it's on api already");
        assert_eq!(
            names("api"),
            ["ui", "typo"],
            "above ui would move it up its own stack"
        );
        assert_eq!(
            names("typo"),
            ["ui", "api"],
            "any branch of the other stack"
        );
    }

    #[test]
    fn merges_locally_only_without_an_open_pull_request() {
        assert_eq!(scope(vec![branch("a", &[1])], "a"), Some(false));
        assert_eq!(
            scope(vec![reviewed("a", &[1], ReviewState::Closed)], "a"),
            Some(false),
            "a closed one leaves merging here as the way in"
        );
        for state in [ReviewState::Open, ReviewState::Draft] {
            assert_eq!(
                scope(vec![reviewed("a", &[1], state)], "a"),
                None,
                "{state:?}: it merges through its pull request"
            );
        }
    }

    #[test]
    fn a_stack_merges_locally_only_when_none_of_it_has_one() {
        let top = || branch("top", &[2]);
        assert_eq!(
            scope(vec![top(), branch("bottom", &[1])], "top"),
            Some(true)
        );
        assert_eq!(
            scope(
                vec![top(), reviewed("bottom", &[1], ReviewState::Open)],
                "top"
            ),
            None,
            "the bottom one goes along, so its pull request counts too"
        );
    }
}
