use std::sync::Arc;

use but_core::DiffSpec;
use but_ctx::Context;
use but_rebase::graph_rebase::mutate::InsertSide;
use gix::refs::Category;
use nonempty::NonEmpty;
use ratatui::prelude::Span;

use crate::{
    CliId, CliResultExt,
    command::legacy::{
        r#move::{
            self, MoveChangesRelativeToOperation, MoveChangesToNewBranchOperation,
            MoveCommitsRelativeToOperation, MoveCommitsToNewBranchOperation, MoveOperation,
            MoveOutcome as MoveOperationOutcome, StackBranchOnOperation, UnstackBranchOperation,
        },
        reword2::CommitMessageSource,
        status::{
            output::StatusOutputLineData,
            tui::{
                App, DetailsLayoutMessage, Message, Mode, ReloadCause, SelectAfterReload,
                graph_extension::ExtensionDirection,
                render::{
                    ModeRender, OperationExtension, RenderSingleLineSpans,
                    render_move_operation_target_marker, source_span,
                },
            },
        },
    },
    id::{BranchId, CommitId},
    utils::{
        diff_specs::DiffSpecBuilder,
        targeting::{self, Side},
    },
};

use super::{
    MoveCursorDiration, SquashMarks, SquashSource,
    mark::{CommittedMark, MarksRef, committed_changes_to_act_on},
};

#[derive(Debug, Clone)]
pub struct MoveMode {
    pub source: MoveSource,
    pub insert_side: InsertSide,
}

/// A subset of [`CliId`] that supports being moved
#[derive(Debug, Clone)]
pub enum MoveSource {
    Marks(MoveMarks),
    Commit(CommitId),
    CommittedChange(CommittedMark),
    Branch(BranchId),
}

#[derive(Debug, Clone)]
pub enum MoveMarks {
    Commits(NonEmpty<CommitId>),
    Committed(NonEmpty<CommittedMark>),
}

impl MoveMarks {
    pub fn as_ref(&self) -> MarksRef<'_> {
        match self {
            MoveMarks::Commits(commits) => MarksRef::from_commits(commits),
            MoveMarks::Committed(marks) => MarksRef::from_committed(marks),
        }
    }
}
enum MoveTarget<'a> {
    Branch { name: &'a str },
    Commit(CommitId),
    MergeBase,
}

impl ModeRender for MoveMode {
    fn operation_extension(&self, data: &StatusOutputLineData) -> Option<OperationExtension<'_>> {
        if let StatusOutputLineData::Commit { cli_id: target, .. } = data
            && !self.source.contains(target)
        {
            Some(OperationExtension::Move {
                mode: self,
                direction: self.insert_side.into(),
            })
        } else if let StatusOutputLineData::Branch { cli_id: target, .. } = data
            && !self.source.contains(target)
        {
            let source_is_commit = match &self.source {
                MoveSource::Marks(..)
                | MoveSource::Commit { .. }
                | MoveSource::CommittedChange(..) => true,
                MoveSource::Branch(..) => false,
            };
            Some(OperationExtension::Move {
                mode: self,
                direction: if source_is_commit {
                    ExtensionDirection::Below
                } else {
                    ExtensionDirection::Above
                },
            })
        } else if let StatusOutputLineData::MergeBase = data {
            Some(OperationExtension::Move {
                mode: self,
                direction: ExtensionDirection::Above,
            })
        } else {
            None
        }
    }

    fn render_operation_target_marker(
        &self,
        app: &App,
        data: &StatusOutputLineData,
        line: &mut RenderSingleLineSpans<'_, '_>,
    ) {
        if data
            .cli_id()
            .is_some_and(|target| self.source.contains(target))
        {
            render_move_operation_target_marker(app, data, self, line);
        }
    }

    fn render_operation_source_marker(
        &self,
        app: &App,
        data: &StatusOutputLineData,
        line: &mut RenderSingleLineSpans<'_, '_>,
    ) {
        if let Some(cli_id) = data.cli_id()
            && self.source.contains(cli_id)
        {
            line.extend([source_span(app.theme), Span::raw(" ")]);
        }
    }
}

impl MoveSource {
    pub fn contains(&self, other: &CliId) -> bool {
        match self {
            MoveSource::Marks(marks) => marks.as_ref().contains_cli_id(other),
            MoveSource::Commit(lhs) => {
                matches!(other, CliId::Commit{ commit: rhs, .. } if lhs == rhs)
            }
            MoveSource::CommittedChange(change) => {
                MarksRef::from_committed_ref(change).contains_cli_id(other)
            }
            MoveSource::Branch(lhs) => {
                matches!(other, CliId::Branch(rhs) if lhs == rhs)
            }
        }
    }

    fn try_from_cli_id(id: &CliId) -> Option<Self> {
        match id {
            CliId::Branch(branch) => Some(Self::Branch(branch.clone())),
            CliId::Commit { commit, .. } => Some(Self::Commit(commit.clone())),
            CliId::CommittedFile { committed_file, .. } => Some(Self::CommittedChange(
                CommittedMark::File(committed_file.clone()),
            )),
            CliId::CommittedHunk(hunk) => {
                Some(Self::CommittedChange(CommittedMark::Hunk(hunk.clone())))
            }
            CliId::AnonymousSegment(..)
            | CliId::UncommittedHunkOrFile(..)
            | CliId::PathPrefix { .. }
            | CliId::UncommittedArea { .. }
            | CliId::Stack { .. } => None,
        }
    }
}

#[derive(Debug)]
pub enum MoveMessage {
    Start,
    StartWith(Arc<CliId>),
    ToggleInsertSide,
    MoveToNewBranch,
    Confirm,
}

impl App {
    pub fn handle_move(
        &mut self,
        move_message: MoveMessage,
        ctx: &mut Context,
        messages: &mut Vec<Message>,
    ) -> anyhow::Result<()> {
        match move_message {
            MoveMessage::Start => self.handle_move_start(messages),
            MoveMessage::StartWith(id) => self.handle_move_start_with(&id),
            MoveMessage::ToggleInsertSide => self.handle_move_toggle_insert_side(),
            MoveMessage::MoveToNewBranch => self.handle_move_to_new_branch(ctx, messages)?,
            MoveMessage::Confirm => self.handle_move_confirm(ctx, messages)?,
        }

        Ok(())
    }

    fn handle_move_start(&mut self, messages: &mut Vec<Message>) {
        match self.mode.marks_ref() {
            MarksRef::Branches { .. } => return,
            MarksRef::Empty
            | MarksRef::Hunks { .. }
            | MarksRef::Commits { .. }
            | MarksRef::Committed { .. } => {}
        }

        let Some(selection) = self
            .cursor
            .selected_line(&self.status_lines)
            .and_then(|selection| selection.data.cli_id())
        else {
            return;
        };

        let move_mode = match &*self.mode {
            Mode::Normal(normal_mode) => match normal_mode.marks.as_ref() {
                MarksRef::Empty => {
                    let Some(source) = MoveSource::try_from_cli_id(selection) else {
                        return;
                    };
                    MoveMode {
                        source,
                        insert_side: InsertSide::Above,
                    }
                }
                MarksRef::Commits { head, tail } => MoveMode {
                    source: MoveSource::Marks(MoveMarks::Commits(NonEmpty {
                        head: head.clone(),
                        tail: tail.to_vec(),
                    })),
                    insert_side: InsertSide::Above,
                },
                MarksRef::Committed { head, tail } => MoveMode {
                    source: MoveSource::Marks(MoveMarks::Committed(NonEmpty {
                        head: head.clone(),
                        tail: tail.to_vec(),
                    })),
                    insert_side: InsertSide::Above,
                },
                MarksRef::Branches { .. } | MarksRef::Hunks { .. } => return,
            },
            Mode::Details(details_mode) => {
                // The targets are in the status, so leave the details to move what's selected.
                let message = match details_mode.return_mode.marks() {
                    MarksRef::Empty => {
                        let Some(selection) = self.details.selected_section_cli_id() else {
                            return;
                        };
                        MoveMessage::StartWith(Arc::clone(selection))
                    }
                    MarksRef::Commits { .. } | MarksRef::Committed { .. } => MoveMessage::Start,
                    MarksRef::Branches { .. } | MarksRef::Hunks { .. } => return,
                };
                if details_mode.full_screen {
                    messages.push(Message::DetailsLayout(DetailsLayoutMessage::SwitchToSplit));
                }
                messages.extend([Message::UnfocusDetails, Message::Move(message)]);
                return;
            }
            Mode::Squash(squash_mode) => match &squash_mode.source {
                SquashSource::Marks(squash_marks) => match squash_marks {
                    SquashMarks::Commits(commits) => MoveMode {
                        source: MoveSource::Marks(MoveMarks::Commits(commits.clone())),
                        insert_side: InsertSide::Above,
                    },
                    SquashMarks::Committed(marks) => MoveMode {
                        source: MoveSource::Marks(MoveMarks::Committed(marks.clone())),
                        insert_side: InsertSide::Above,
                    },
                    SquashMarks::Hunks(..) | SquashMarks::Branches(..) => return,
                },
                SquashSource::Commit(commit) => MoveMode {
                    source: MoveSource::Commit(commit.clone()),
                    insert_side: InsertSide::Above,
                },
                SquashSource::Branch(branch) => MoveMode {
                    source: MoveSource::Branch(branch.clone()),
                    insert_side: InsertSide::Above,
                },

                SquashSource::CommittedChange(change) => MoveMode {
                    source: MoveSource::CommittedChange(change.clone()),
                    insert_side: InsertSide::Above,
                },
                SquashSource::UncommittedHunk(..) | SquashSource::Uncommitted(..) => return,
            },
            _ => return,
        };

        self.move_start_with_mode(move_mode);
    }

    fn handle_move_start_with(&mut self, source: &CliId) {
        let Some(source) = MoveSource::try_from_cli_id(source) else {
            return;
        };
        self.move_start_with_mode(MoveMode {
            source,
            insert_side: InsertSide::Above,
        });
    }

    fn move_start_with_mode(&mut self, move_mode: MoveMode) {
        self.mode
            .update_and_push_leave_normal_mode(&mut self.backstack, |mode| {
                *mode = Mode::Move(move_mode);
            });

        self.ensure_cursor_is_on_selectable_line(MoveCursorDiration::Down);
    }

    fn handle_move_toggle_insert_side(&mut self) {
        let Mode::Move(move_mode) = self
            .mode
            .get_mut_and_i_promise_not_to_switch_to_a_different_state()
        else {
            return;
        };
        move_mode.insert_side = match move_mode.insert_side {
            InsertSide::Above => InsertSide::Below,
            InsertSide::Below => InsertSide::Above,
        };
    }

    fn handle_move_to_new_branch(
        &mut self,
        ctx: &mut Context,
        messages: &mut Vec<Message>,
    ) -> anyhow::Result<()> {
        let Mode::Move(MoveMode {
            source,
            insert_side: _,
        }) = &*self.mode
        else {
            return Ok(());
        };

        let Some(selection) = self.cursor.selected_line(&self.status_lines) else {
            return Ok(());
        };

        if selection
            .data
            .cli_id()
            .is_some_and(|target| source.contains(target))
        {
            messages.push(Message::EnterNormalModeAfterConfirmingOperation);
            return Ok(());
        }

        let target_branch = match &selection.data {
            StatusOutputLineData::Branch { cli_id, .. } => {
                if let CliId::Branch(branch) = &**cli_id {
                    branch
                } else {
                    return Ok(());
                }
            }
            StatusOutputLineData::WorktreeUncommitted { .. }
            | StatusOutputLineData::MergeBase
            | StatusOutputLineData::Commit { .. }
            | StatusOutputLineData::UpdateNotice
            | StatusOutputLineData::UncommittedChanges { .. }
            | StatusOutputLineData::Connector
            | StatusOutputLineData::LaneJoin
            | StatusOutputLineData::BetweenStacks
            | StatusOutputLineData::StagedChanges { .. }
            | StatusOutputLineData::StagedFile { .. }
            | StatusOutputLineData::UncommittedFile { .. }
            | StatusOutputLineData::CommitMessage
            | StatusOutputLineData::EmptyCommitMessage
            | StatusOutputLineData::File { .. }
            | StatusOutputLineData::UpstreamChanges
            | StatusOutputLineData::Warning
            | StatusOutputLineData::Hint
            | StatusOutputLineData::NoAssignmentsUnstaged => {
                return Ok(());
            }
        };

        let target_branch = Category::LocalBranch.to_full_name(target_branch.name.as_str())?;
        let target = crate::command::legacy::r#move::MoveTarget::BranchBucket {
            name: target_branch,
            side: Side::Above,
            new_branch_name: None,
        };

        let move_op = match source {
            MoveSource::Commit(commit) => {
                MoveOperation::CommitsRelativeTo(MoveCommitsRelativeToOperation {
                    sources: NonEmpty::new(commit.clone()),
                    target,
                })
            }
            MoveSource::Marks(marks) => match marks {
                MoveMarks::Commits(commits) => {
                    MoveOperation::CommitsRelativeTo(MoveCommitsRelativeToOperation {
                        sources: commits.clone(),
                        target,
                    })
                }
                MoveMarks::Committed(marks) => {
                    let changes = committed_changes_to_act_on(marks);
                    MoveOperation::ChangesRelativeTo(MoveChangesRelativeToOperation {
                        source_commit: changes.head.committed_file().to_commit_id(),
                        changes: changes_in_committed(ctx, changes)?,
                        target,
                        reword: CommitMessageSource::Keep,
                    })
                }
            },
            MoveSource::CommittedChange(change) => {
                MoveOperation::ChangesRelativeTo(MoveChangesRelativeToOperation {
                    source_commit: change.committed_file().to_commit_id(),
                    changes: changes_in_committed(ctx, [change])?,
                    target,
                    reword: CommitMessageSource::Keep,
                })
            }
            MoveSource::Branch(..) => return Ok(()),
        };

        let selection_after_reload = move_with(ctx, move_op)?;

        messages.extend([
            Message::CloseCommitFileListAfterConfirmingOperation,
            Message::EnterNormalModeAfterConfirmingOperation,
            Message::Reload(selection_after_reload, ReloadCause::Mutation),
        ]);

        Ok(())
    }

    fn handle_move_confirm(
        &mut self,
        ctx: &mut Context,
        messages: &mut Vec<Message>,
    ) -> anyhow::Result<()> {
        let Mode::Move(MoveMode {
            source,
            insert_side,
        }) = &*self.mode
        else {
            return Ok(());
        };

        let Some(selection) = self.cursor.selected_line(&self.status_lines) else {
            return Ok(());
        };

        if selection
            .data
            .cli_id()
            .is_some_and(|target| source.contains(target))
        {
            messages.push(Message::EnterNormalModeAfterConfirmingOperation);
            return Ok(());
        }

        let target = match &selection.data {
            StatusOutputLineData::Branch { cli_id, .. } => {
                if let CliId::Branch(branch) = &**cli_id {
                    MoveTarget::Branch { name: &branch.name }
                } else {
                    return Ok(());
                }
            }
            StatusOutputLineData::Commit { cli_id, .. } => {
                if let CliId::Commit { commit, id: _ } = &**cli_id {
                    MoveTarget::Commit(commit.clone())
                } else {
                    return Ok(());
                }
            }
            StatusOutputLineData::WorktreeUncommitted { .. } => return Ok(()),
            StatusOutputLineData::MergeBase => MoveTarget::MergeBase,
            StatusOutputLineData::UpdateNotice
            | StatusOutputLineData::UncommittedChanges { .. }
            | StatusOutputLineData::Connector
            | StatusOutputLineData::LaneJoin
            | StatusOutputLineData::BetweenStacks
            | StatusOutputLineData::StagedChanges { .. }
            | StatusOutputLineData::StagedFile { .. }
            | StatusOutputLineData::UncommittedFile { .. }
            | StatusOutputLineData::CommitMessage
            | StatusOutputLineData::EmptyCommitMessage
            | StatusOutputLineData::File { .. }
            | StatusOutputLineData::UpstreamChanges
            | StatusOutputLineData::Warning
            | StatusOutputLineData::Hint
            | StatusOutputLineData::NoAssignmentsUnstaged => {
                return Ok(());
            }
        };

        let move_op = match source {
            MoveSource::Commit(commit) => {
                move_commits_operation(NonEmpty::new(commit.clone()), target, *insert_side)?
            }
            MoveSource::Marks(marks) => match marks {
                MoveMarks::Commits(commits) => {
                    move_commits_operation(commits.clone(), target, *insert_side)?
                }
                MoveMarks::Committed(marks) => move_committed_changes_operation(
                    ctx,
                    committed_changes_to_act_on(marks),
                    target,
                    *insert_side,
                )?,
            },
            MoveSource::Branch(source) => {
                let source_branch = Category::LocalBranch.to_full_name(source.name.as_str())?;
                match target {
                    MoveTarget::Branch {
                        name: target_branch_name,
                    } => MoveOperation::StackBranch(StackBranchOnOperation {
                        source_branch,
                        target_branch: Category::LocalBranch.to_full_name(target_branch_name)?,
                    }),
                    MoveTarget::MergeBase => {
                        MoveOperation::UnstackBranch(UnstackBranchOperation { source_branch })
                    }
                    MoveTarget::Commit { .. } => return Ok(()),
                }
            }
            MoveSource::CommittedChange(change) => {
                move_committed_changes_operation(ctx, NonEmpty::new(change), target, *insert_side)?
            }
        };

        let selection_after_reload = move_with(ctx, move_op)?;

        messages.extend([
            Message::CloseCommitFileListAfterConfirmingOperation,
            Message::EnterNormalModeAfterConfirmingOperation,
            Message::Reload(selection_after_reload, ReloadCause::Mutation),
        ]);

        Ok(())
    }
}

fn move_commits_operation(
    sources: NonEmpty<CommitId>,
    target: MoveTarget<'_>,
    insert_side: InsertSide,
) -> anyhow::Result<MoveOperation> {
    let target = match target {
        MoveTarget::Branch { name } => r#move::MoveTarget::BranchTip {
            name: Category::LocalBranch.to_full_name(name)?,
        },
        MoveTarget::Commit(commit) => r#move::MoveTarget::Commit {
            commit,
            side: targeting::Side::from(insert_side),
        },
        MoveTarget::MergeBase => {
            return Ok(MoveOperation::CommitsToNewBranch(
                MoveCommitsToNewBranchOperation {
                    sources,
                    branch_name: None,
                },
            ));
        }
    };

    Ok(MoveOperation::CommitsRelativeTo(
        MoveCommitsRelativeToOperation { sources, target },
    ))
}

/// Moves `changes`, which all come from one commit.
fn move_committed_changes_operation(
    ctx: &Context,
    changes: NonEmpty<&CommittedMark>,
    target: MoveTarget<'_>,
    insert_side: InsertSide,
) -> anyhow::Result<MoveOperation> {
    let source_commit = changes.head.committed_file().to_commit_id();
    let changes = changes_in_committed(ctx, changes)?;
    let target = match target {
        MoveTarget::Commit(commit) => r#move::MoveTarget::Commit {
            commit,
            side: insert_side.into(),
        },
        MoveTarget::Branch { name } => r#move::MoveTarget::BranchTip {
            name: Category::LocalBranch.to_full_name(name)?,
        },
        MoveTarget::MergeBase => {
            return Ok(MoveOperation::ChangesToNewBranch(
                MoveChangesToNewBranchOperation {
                    source_commit,
                    changes,
                    branch_name: None,
                    reword: CommitMessageSource::Keep,
                },
            ));
        }
    };

    Ok(MoveOperation::ChangesRelativeTo(
        MoveChangesRelativeToOperation {
            source_commit,
            changes,
            target,
            reword: CommitMessageSource::Keep,
        },
    ))
}

fn changes_in_committed<'a>(
    ctx: &Context,
    changes: impl IntoIterator<Item = &'a CommittedMark>,
) -> anyhow::Result<NonEmpty<DiffSpec>> {
    let repo = ctx.repo.get()?;
    let mut builder = DiffSpecBuilder::new(&repo, ctx.settings.context_lines);
    for change in changes {
        match change {
            CommittedMark::File(file) => {
                builder.push_changes_from_committed_file(file.commit_id, file.path.as_ref())?
            }
            CommittedMark::Hunk(hunk) => builder.push_changes_from_committed_hunk(hunk)?,
        }
    }
    let changes = NonEmpty::from_vec(builder.into_diff_specs())
        .expect("BUG: Cannot possibly not have any changes here");
    Ok(changes)
}

fn move_with(
    ctx: &mut Context,
    move_op: MoveOperation,
) -> anyhow::Result<Option<SelectAfterReload>> {
    let mut guard = ctx.exclusive_worktree_access();
    let (outcome, _ws) =
        r#move::run(ctx, guard.write_permission(), move_op, false).into_internal_error()?;

    Ok(match outcome {
        MoveOperationOutcome::Commits { moved_commits, .. } => {
            Some(SelectAfterReload::Commit(moved_commits.head.commit_id))
        }
        MoveOperationOutcome::Changes { new_commit, .. } => {
            Some(SelectAfterReload::Commit(new_commit.commit_id))
        }
        MoveOperationOutcome::StackBranch { source_branch, .. }
        | MoveOperationOutcome::UnstackBranch { source_branch } => Some(SelectAfterReload::Branch(
            source_branch.shorten().to_string(),
        )),
    })
}
