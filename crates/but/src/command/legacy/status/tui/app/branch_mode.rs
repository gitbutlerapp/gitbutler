use but_ctx::Context;
use gix::refs::Category;
use ratatui::{style::Style, text::Span};

use crate::{
    CliId,
    command::legacy::{
        branch::{
            self,
            new::{
                NewOperation, NewStackedBranchOperation, NewStackedBranchTarget,
                NewUnstackedBranchOperation,
            },
        },
        merge::messaging,
        status::{
            output::StatusOutputLineData,
            tui::{
                Message, ReloadCause, SelectAfterReload,
                app::{
                    App, Modal,
                    mark::{Marks, MarksRef},
                },
                confirm::Confirm,
                fuzzy_picker::{Col, FuzzyPicker, FuzzyPickerItem, SearchableToken},
                key_bind::fuzzy_picker_key_binds,
                mode::Mode,
                render::{ModeRender, RenderSingleLineSpans, SpanExt as _},
                toast::ToastKind,
            },
        },
        switch::{self, SwitchBranchItem, SwitchOperation, switch_branch_items},
    },
    theme::Theme,
    utils::targeting::Side,
};

use super::MoveCursorDiration;

#[derive(Debug, Clone)]
pub struct BranchMode {
    pub marks: Marks,
    pub side: Side,
}

impl Default for BranchMode {
    fn default() -> Self {
        Self {
            marks: Default::default(),
            side: Side::Above,
        }
    }
}

impl ModeRender for BranchMode {}

impl BranchMode {
    pub fn render_insert_branch_marker(
        &self,
        app: &App,
        data: &StatusOutputLineData,
        is_selected: bool,
        status_line_idx: usize,
        lines_part_of_current_branch: Option<&[bool]>,
        line: &mut RenderSingleLineSpans<'_, '_>,
    ) {
        let Some(lines_part_of_current_branch) = lines_part_of_current_branch else {
            return;
        };

        match data {
            StatusOutputLineData::UncommittedChanges { .. } | StatusOutputLineData::MergeBase => {
                if is_selected {
                    line.extend([
                        Span::raw("<< branch >>").mode_colors(&*app.mode, app.theme),
                        Span::raw(" "),
                    ]);
                }
            }
            _ => match self.side {
                Side::Above => {
                    if is_selected {
                        line.extend([
                            Span::raw("<< branch >>").mode_colors(&*app.mode, app.theme),
                            Span::raw(" "),
                        ]);
                    }
                }
                Side::Below => {
                    if line_part_of_branch(status_line_idx, lines_part_of_current_branch)
                        && !line_part_of_branch(status_line_idx + 1, lines_part_of_current_branch)
                    {
                        line.extend([
                            Span::raw("<< branch below >>").mode_colors(&*app.mode, app.theme),
                            Span::raw(" "),
                        ]);
                    }
                }
            },
        }
    }
}

fn line_part_of_branch(
    line_idx: impl Into<Option<usize>>,
    lines_part_of_current_branch: &[bool],
) -> bool {
    let Some(line_idx) = line_idx.into() else {
        return false;
    };
    lines_part_of_current_branch
        .get(line_idx)
        .copied()
        .unwrap_or(false)
}

#[derive(Debug)]
pub enum BranchMessage {
    Start,
    Switch,
    New { switch: bool },
    PickAndSwitch,
    ToggleInsertSide,
    Land,
}

impl App {
    pub fn handle_branch(
        &mut self,
        branch_message: BranchMessage,
        ctx: &mut Context,
        messages: &mut Vec<Message>,
    ) -> anyhow::Result<()> {
        match branch_message {
            BranchMessage::Start => self.handle_branch_start(messages),
            BranchMessage::Switch => self.handle_branch_switch(ctx, messages)?,
            BranchMessage::New { switch } => self.handle_branch_new(ctx, messages, switch)?,
            BranchMessage::PickAndSwitch => self.handle_branch_pick_and_switch(ctx)?,
            BranchMessage::ToggleInsertSide => self.handle_branch_toggle_insert_side(),
            BranchMessage::Land => self.handle_branch_land(ctx)?,
        }

        Ok(())
    }

    fn handle_branch_start(&mut self, _messages: &mut Vec<Message>) {
        let marks = match self.mode.marks_ref() {
            marks @ (MarksRef::Empty | MarksRef::Branches { .. }) => marks,
            MarksRef::Hunks { .. } | MarksRef::Commits { .. } | MarksRef::Committed { .. } => {
                return;
            }
        };

        let new_mode = Mode::Branch(BranchMode {
            marks: marks.to_owned(),
            side: Side::Above,
        });

        self.mode
            .update_and_push_leave_normal_mode(&mut self.backstack, |mode| {
                *mode = new_mode;
            });

        self.ensure_cursor_is_on_selectable_line(MoveCursorDiration::Up);
    }

    fn handle_branch_switch(
        &mut self,
        ctx: &mut Context,
        messages: &mut Vec<Message>,
    ) -> anyhow::Result<()> {
        let Some(selection) = self
            .cursor
            .selected_line(&self.status_lines)
            .and_then(|line| line.data.cli_id())
        else {
            return Ok(());
        };

        let CliId::Branch(branch_id) = &**selection else {
            return Ok(());
        };

        let branch = Category::LocalBranch.to_full_name(&*branch_id.name)?;

        let mut guard = ctx.exclusive_worktree_access();
        let _outcome = switch::run(
            ctx,
            guard.write_permission(),
            SwitchOperation::Branch { branch },
        )?;

        messages.extend([
            Message::EnterNormalModeAfterConfirmingOperation,
            Message::Reload(
                Some(SelectAfterReload::Branch(branch_id.name.clone())),
                ReloadCause::Mutation,
            ),
        ]);

        Ok(())
    }

    /// Land the marked branches — or the branch under the cursor when none are marked — directly
    /// onto the target with a single update, after a confirmation that discloses everything being
    /// published. A marked branch with segments below it lands them along with it; segments above
    /// it stay applied.
    fn handle_branch_land(&mut self, ctx: &mut Context) -> anyhow::Result<()> {
        let Mode::Branch(branch_mode) = &*self.mode else {
            return Ok(());
        };
        let branch_names: Vec<String> = match &branch_mode.marks {
            Marks::Branches(branches) => branches.iter().map(|b| b.name.clone()).collect(),
            Marks::Empty => {
                let Some(selection) = self
                    .cursor
                    .selected_line(&self.status_lines)
                    .and_then(|line| line.data.cli_id())
                else {
                    return Ok(());
                };
                let CliId::Branch(branch) = &**selection else {
                    return Ok(());
                };
                vec![branch.name.clone()]
            }
            Marks::Commits(_) | Marks::Hunks(_) | Marks::Committed(_) => return Ok(()),
        };

        {
            let guard = ctx.exclusive_worktree_access();
            let (_, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
            but_api::land::ensure_landable_checkout(&ws)?;
        }
        // One preparation at a time: repeated presses would race to replace the modal.
        if self.land_preparation.is_some() {
            return Ok(());
        }
        // Preparing the disclosure may fetch a missing tracking ref, which must not stall the
        // TUI. The confirmation opens once it's ready, as a confirmed operation reports back.
        let theme = self.theme;
        let prepare = move |ctx: &mut Context| -> anyhow::Result<Confirm> {
            let expected_target = but_api::land::landing_target(ctx)?;
            let target_display = expected_target.display_name();
            let selected_tips = {
                let _guard = ctx.exclusive_worktree_access();
                let repo = ctx.repo.get()?;
                branch_names
                    .iter()
                    .map(|name| {
                        let reference = repo.find_reference(&format!("refs/heads/{name}"))?;
                        anyhow::Ok((name.clone(), reference.into_fully_peeled_id()?.detach()))
                    })
                    .collect::<anyhow::Result<std::collections::HashMap<_, _>>>()?
            };
            let landings = messaging::landings(ctx, &branch_names, true)?;
            expected_target.verify_disclosure(ctx)?;
            let warning = messaging::direct_target_update_warning(ctx, &landings, &target_display)?;

            let selection = landing_roots(&landings);
            let body = format!(
                "{warning}\n\nLand {} onto {target_display}?",
                branch_names.join(", ")
            );

            let confirm = Confirm::new_wrapped(body, theme, move |ctx, messages| {
                let result = but_api::land::land_selection(
                    ctx,
                    &selection,
                    &expected_target,
                    &selected_tips,
                )?;
                let text = match result.landed {
                    but_api::land::BranchLandKind::AlreadyIntegrated => {
                        format!("Already on {target_display}: {}", branch_names.join(", "))
                    }
                    but_api::land::BranchLandKind::Updated { .. } => {
                        let landed: Vec<&str> = branch_names
                            .iter()
                            .filter(|name| !result.already_integrated.contains(name))
                            .map(String::as_str)
                            .collect();
                        format!("Landed {} onto {target_display}", landed.join(", "))
                    }
                };
                messages.push(Message::ShowToast {
                    kind: ToastKind::Info,
                    text: text.into(),
                });
                if !result.deleted_remote_branches.is_empty() {
                    messages.push(Message::ShowToast {
                        kind: ToastKind::Info,
                        text: format!(
                            "Deleted the remote copies of {}",
                            result.deleted_remote_branches.join(", ")
                        )
                        .into(),
                    });
                }
                if result.reconcile_skipped {
                    messages.push(Message::ShowToast {
                        kind: ToastKind::Error,
                        text: "The remaining branches were not updated onto the new target. Run \
                               `but pull` to finish."
                            .into(),
                    });
                }
                messages.extend([
                    Message::ClearMarks,
                    Message::EnterNormalModeAfterConfirmingOperation,
                    Message::Reload(None, ReloadCause::Mutation),
                ]);
                Ok(())
            });
            Ok(confirm)
        };
        if cfg!(test) {
            let confirm = prepare(ctx)?;
            self.modal = Some(Modal::Confirm { confirm });
        } else {
            self.land_requests += 1;
            let request = self.land_requests;
            self.land_preparation = Some(request);
            let sync_ctx = ctx.to_sync();
            let (tx, rx) = std::sync::mpsc::channel::<Message>();
            self.incoming_out_of_band_messages.push(rx);
            std::thread::spawn(move || {
                let mut ctx = sync_ctx.into_thread_local();
                _ = tx.send(Message::LandPrepared {
                    request,
                    confirm: prepare(&mut ctx).map(Box::new),
                });
            });
        }

        Ok(())
    }

    /// Open the landing confirmation prepared for `request`, unless a newer one was asked for,
    /// branch mode was left, or another modal has opened meanwhile: it must not replace one the
    /// user is about to answer.
    pub(super) fn handle_land_prepared(
        &mut self,
        request: u64,
        confirm: anyhow::Result<Box<Confirm>>,
        messages: &mut Vec<Message>,
    ) {
        if self.land_preparation != Some(request) {
            return;
        }
        self.land_preparation = None;
        match confirm {
            Ok(confirm) => {
                if self.modal.is_none() && matches!(&*self.mode, Mode::Branch(_)) {
                    self.modal = Some(Modal::Confirm { confirm: *confirm });
                }
            }
            Err(err) => messages.push(Message::ShowError(err)),
        }
    }

    fn handle_branch_toggle_insert_side(&mut self) {
        let Mode::Branch(branch_mode) = self
            .mode
            .get_mut_and_i_promise_not_to_switch_to_a_different_state()
        else {
            return;
        };
        branch_mode.side = branch_mode.side.toggle();
    }

    fn handle_branch_pick_and_switch(&mut self, ctx: &mut Context) -> anyhow::Result<()> {
        let selected_branch = self
            .cursor
            .selected_line(&self.status_lines)
            .and_then(|line| line.data.cli_id())
            .and_then(|id| {
                if let CliId::Branch(branch) = &**id {
                    Some(branch.name.as_str())
                } else {
                    None
                }
            });

        let items = {
            let guard = ctx.shared_worktree_access();
            switch_branch_items(ctx, guard.read_permission(), selected_branch, true)?
        };
        let Some(items) = items else {
            return Ok(());
        };

        let picker = FuzzyPicker::new(items, self.theme, |item, ctx, messages| {
            let what_to_select = match item {
                SwitchBranchItem::Branch { name, .. } => {
                    let branch = Category::LocalBranch.to_full_name(&*name)?;

                    let mut guard = ctx.exclusive_worktree_access();
                    _ = switch::run(
                        ctx,
                        guard.write_permission(),
                        SwitchOperation::Branch { branch },
                    )?;

                    SelectAfterReload::Branch(name)
                }
                SwitchBranchItem::Workspace => {
                    let mut guard = ctx.exclusive_worktree_access();
                    _ = switch::run(ctx, guard.write_permission(), SwitchOperation::Workspace)?;

                    SelectAfterReload::Uncommitted
                }
            };

            messages.extend([
                Message::EnterNormalModeAfterConfirmingOperation,
                Message::Reload(Some(what_to_select), ReloadCause::Mutation),
            ]);

            Ok(())
        });

        self.modal = Some(Modal::SwitchBranchPicker {
            picker: Box::new(picker),
            key_binds: fuzzy_picker_key_binds(),
        });

        Ok(())
    }

    fn handle_branch_new(
        &mut self,
        ctx: &mut Context,
        messages: &mut Vec<Message>,
        switch: bool,
    ) -> anyhow::Result<()> {
        let Some(selection) = self.cursor.selected_line(&self.status_lines) else {
            return Ok(());
        };

        let side = if let Mode::Branch(branch_mode) = &*self.mode {
            branch_mode.side
        } else {
            Side::Above
        };

        let new_name = match &selection.data {
            StatusOutputLineData::Branch { cli_id, .. } => {
                let CliId::Branch(branch) = &**cli_id else {
                    return Ok(());
                };

                let mut guard = ctx.exclusive_worktree_access();

                let outcome = branch::new::run(
                    ctx,
                    guard.write_permission(),
                    NewOperation::NewStackedBranch(NewStackedBranchOperation {
                        name: None,
                        target: NewStackedBranchTarget::Branch(
                            Category::LocalBranch.to_full_name(&*branch.name)?,
                        ),
                        side,
                        switch,
                    }),
                )?;

                outcome.name.shorten().to_string()
            }
            StatusOutputLineData::UncommittedChanges { .. }
            | StatusOutputLineData::WorktreeUncommitted { .. }
            | StatusOutputLineData::MergeBase
            | StatusOutputLineData::UncommittedFile { .. } => {
                let mut guard = ctx.exclusive_worktree_access();

                let outcome = branch::new::run(
                    ctx,
                    guard.write_permission(),
                    NewOperation::NewUnstackedBranch(NewUnstackedBranchOperation {
                        name: None,
                        switch,
                    }),
                )?;

                outcome.name.shorten().to_string()
            }
            StatusOutputLineData::UpdateNotice
            | StatusOutputLineData::Connector
            | StatusOutputLineData::LaneJoin
            | StatusOutputLineData::BetweenStacks
            | StatusOutputLineData::StagedChanges { .. }
            | StatusOutputLineData::StagedFile { .. }
            | StatusOutputLineData::Commit { .. }
            | StatusOutputLineData::CommitMessage
            | StatusOutputLineData::EmptyCommitMessage
            | StatusOutputLineData::File { .. }
            | StatusOutputLineData::UpstreamChanges
            | StatusOutputLineData::Warning
            | StatusOutputLineData::Hint
            | StatusOutputLineData::NoAssignmentsUnstaged => return Ok(()),
        };

        messages.extend([
            Message::EnterNormalModeAfterConfirmingOperation,
            Message::Reload(
                Some(SelectAfterReload::Branch(new_name)),
                ReloadCause::Mutation,
            ),
        ]);

        Ok(())
    }
}

impl FuzzyPickerItem for SwitchBranchItem {
    fn columns(&self, searchable: SearchableToken) -> impl IntoIterator<Item = Col<'_>> {
        match self {
            SwitchBranchItem::Branch {
                name,
                updated_at_display,
                updated_at: _,
            } => [
                Col {
                    text: name.as_str().into(),
                    searchable: Some(searchable),
                },
                Col {
                    text: updated_at_display.as_str().into(),
                    searchable: None,
                },
            ],
            SwitchBranchItem::Workspace => [
                Col {
                    text: "workspace".into(),
                    searchable: Some(searchable),
                },
                Col {
                    text: "".into(),
                    searchable: None,
                },
            ],
        }
    }

    fn style(&self, theme: &Theme) -> Style {
        match self {
            SwitchBranchItem::Branch { .. } => theme.local_branch,
            SwitchBranchItem::Workspace => theme.info,
        }
    }

    fn secondary_style(&self, theme: &Theme) -> Style {
        theme.hint
    }
}

fn landing_roots(landings: &[messaging::Landing]) -> Vec<(String, but_api::land::LowerStack)> {
    // A covering whole-stack root already includes its marked lower branches.
    // Unmarked ancestors are disclosed, but never submitted as extra roots.
    landings
        .iter()
        .filter(|candidate| {
            // Branches at the same tip can cover each other: both stay roots then.
            !landings.iter().any(|landing| {
                landing.lower.other_commit_count > 0
                    && landing.lower.segments.contains(&candidate.branch)
                    && !candidate.lower.segments.contains(&landing.branch)
            })
        })
        .map(|landing| (landing.branch.clone(), landing.lower.clone()))
        .collect()
}

#[test]
fn landing_roots_keep_whole_stack_consent_local_to_the_covering_top() {
    let landing = |branch: &str, lower: &[&str], unnamed_commits| messaging::Landing {
        branch: branch.into(),
        lower: but_api::land::LowerStack {
            segments: lower.iter().map(|name| name.to_string()).collect(),
            other_commit_count: unnamed_commits,
            ..Default::default()
        },
    };
    let roots = landing_roots(&[
        landing("bottom", &[], 0),
        landing("top", &["bottom"], 1),
        landing("middle", &["base"], 0),
    ]);
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0].0, "top");
    assert_eq!(roots[0].1.other_commit_count, 1);
    assert_eq!(roots[1].0, "middle");
    assert_eq!(roots[1].1.segments, ["base"]);
    assert_eq!(roots[1].1.other_commit_count, 0);

    let roots = landing_roots(&[
        landing("left", &["right"], 1),
        landing("right", &["left"], 1),
    ]);
    assert_eq!(
        roots
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["left", "right"],
        "branches covering each other both land"
    );
}
