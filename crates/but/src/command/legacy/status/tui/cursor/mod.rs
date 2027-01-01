use std::sync::Arc;

use bstr::BStr;

use crate::{
    ChangeSourceId, CliId, CliResult,
    args::atoms::ResolvedCliIdArg,
    bad_input,
    command::legacy::status::{
        FilesStatusFlag, StatusOutputLine,
        output::StatusOutputLineData,
        tui::{
            Mode, NormalMode, PickChangesMode, SelectAfterReload,
            app::{
                CommitSource, SquashMode,
                mark::{CommittedMark, MarkableRef, Marks, hunk_is_child_of},
            },
            mode::ModeRef,
            render::{
                branch_operation_display, cherry_pick_operation_display, commit_operation_display,
                move_operation_display, reorder_operation_display, stack_operation_display,
                worktree_operation_display,
            },
        },
    },
    id::{CommitId, CommittedFileId, LaneId},
};

#[cfg(test)]
mod tests;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[must_use]
pub struct Cursor(usize);

impl Cursor {
    pub fn new(lines: &[StatusOutputLine]) -> Self {
        Self(
            lines
                .iter()
                .position(|line| line.is_selectable())
                .unwrap_or(0),
        )
    }

    /// Select an exact row, respecting the same restrictions as keyboard navigation.
    pub fn select_at_index(
        index: usize,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Cursor> {
        is_cursor_selectable_at_index(index, lines, mode, show_files).then_some(Cursor(index))
    }

    pub fn index(self) -> usize {
        self.0
    }

    pub fn scroll_top_for_viewport(
        self,
        current_top: usize,
        total_rows: usize,
        viewport_height: usize,
        context_rows: usize,
    ) -> usize {
        let max_scroll_top = total_rows.saturating_sub(viewport_height);
        let current_top = current_top.min(max_scroll_top);
        if viewport_height == 0 {
            return current_top;
        }

        let context_rows = context_rows.min(viewport_height.saturating_sub(1) / 2);
        let visible_start_with_context = current_top.saturating_add(context_rows);
        if self.0 < visible_start_with_context {
            return self.0.saturating_sub(context_rows).min(max_scroll_top);
        }

        let visible_end = current_top.saturating_add(viewport_height);
        let visible_end_with_context = visible_end.saturating_sub(context_rows);
        if self.0 >= visible_end_with_context {
            return self
                .0
                .saturating_add(context_rows)
                .saturating_add(1)
                .saturating_sub(viewport_height)
                .min(max_scroll_top);
        }

        current_top
    }

    pub fn select_resolved_target(
        target: ResolvedCliIdArg,
        lines: &[StatusOutputLine],
    ) -> CliResult<Option<Self>> {
        let hint = "`TARGET` can be a commit, branch, committed file, uncommitted file, or uncommitted hunk";
        match &target {
            ResolvedCliIdArg::AnonymousSegment(..)
            | ResolvedCliIdArg::Commit(..)
            | ResolvedCliIdArg::Branch(..)
            | ResolvedCliIdArg::Uncommitted(..)
            | ResolvedCliIdArg::UncommittedHunkOrFile(..)
            | ResolvedCliIdArg::CommittedFile(..) => {}
            ResolvedCliIdArg::CommittedHunk(..) => {
                return Err(bad_input("Selecting committed hunks is not supported")
                    .hint(hint)
                    .into());
            }
            ResolvedCliIdArg::PathPrefix { .. } => {
                return Err(bad_input("Selecting path prefixes is not supported")
                    .hint(hint)
                    .into());
            }
            ResolvedCliIdArg::Stack { .. } => {
                return Err(bad_input("Selecting stacks is not supported")
                    .hint(hint)
                    .into());
            }
        }

        let Some(idx) = lines.iter().position(|line| {
            line.data.cli_id().is_some_and(|cli_id| match &target {
                ResolvedCliIdArg::UncommittedHunkOrFile(hunk) if !hunk.is_entire_file() => {
                    match &**cli_id {
                        CliId::UncommittedHunkOrFile(file) => hunk_is_child_of(file, hunk),
                        CliId::AnonymousSegment(..)
                        | CliId::PathPrefix { .. }
                        | CliId::CommittedFile { .. }
                        | CliId::CommittedHunk { .. }
                        | CliId::Branch(..)
                        | CliId::Commit { .. }
                        | CliId::UncommittedArea { .. }
                        | CliId::Stack { .. } => false,
                    }
                }
                ResolvedCliIdArg::AnonymousSegment(..)
                | ResolvedCliIdArg::Commit(..)
                | ResolvedCliIdArg::Branch(..)
                | ResolvedCliIdArg::UncommittedHunkOrFile(..)
                | ResolvedCliIdArg::CommittedFile(..)
                | ResolvedCliIdArg::Uncommitted(..)
                | ResolvedCliIdArg::PathPrefix { .. }
                | ResolvedCliIdArg::Stack { .. }
                | ResolvedCliIdArg::CommittedHunk(..) => target == **cli_id,
            })
        }) else {
            return Ok(None);
        };
        if !lines[idx].is_selectable() {
            return Err(bad_input("`TARGET` is not selectable").hint(hint).into());
        }
        Ok(Some(Self(idx)))
    }

    pub fn restore(selected_cli_id: &CliId, lines: &[StatusOutputLine]) -> Option<Self> {
        let idx = lines.iter().position(|line| {
            line.data
                .cli_id()
                .is_some_and(|cli_id| same_entity_for_reload(selected_cli_id, cli_id))
        })?;
        Some(Self(idx))
    }

    pub fn select_closest_commit_source(
        self,
        lines: &[StatusOutputLine],
        source: &CommitSource,
    ) -> Option<Self> {
        lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.data
                    .cli_id()
                    .is_some_and(|cli_id| source.contains(cli_id))
            })
            .min_by_key(|(idx, _)| idx.abs_diff(self.0))
            .map(|(idx, _)| Self(idx))
    }

    pub fn select_commit(object_id: gix::ObjectId, lines: &[StatusOutputLine]) -> Option<Self> {
        let idx = lines.iter().position(|line| {
            if let Some(CliId::Commit {
                commit: CommitId { commit_id, .. },
                id: _,
            }) = line.data.cli_id().map(|id| &**id)
                && *commit_id == object_id
            {
                true
            } else {
                false
            }
        })?;
        Some(Self(idx))
    }

    pub fn select_after_discarded_commit(
        self,
        lines: &[StatusOutputLine],
    ) -> Option<SelectAfterReload> {
        if let Some(CliId::Commit {
            commit: CommitId { commit_id, .. },
            id: _,
        }) = lines
            .get(self.0)
            .and_then(|line| line.data.cli_id())
            .map(|id| &**id)
        {
            self.select_after_discarded_commits(lines, &[*commit_id])
        } else {
            self.select_after_discarded_commits(lines, &[])
        }
    }

    pub fn select_after_discarded_marks(
        self,
        lines: &[StatusOutputLine],
        discarded_marks: &Marks,
    ) -> Option<SelectAfterReload> {
        if self.0 >= lines.len() {
            return None;
        }

        if let Some(cli_id) = lines[self.0].data.cli_id() {
            let selected_is_discarded = discarded_marks.contains_cli_id(cli_id);

            if !selected_is_discarded {
                return Some(select_after_reload_for_cli_id(cli_id));
            }
        }

        for line in lines.iter().skip(self.0 + 1) {
            if is_discard_commit_boundary(line) {
                break;
            }

            let Some(cli_id) = line.data.cli_id() else {
                continue;
            };
            if !line.is_selectable() {
                continue;
            }
            if discarded_marks.contains_cli_id(cli_id) {
                continue;
            }

            return Some(select_after_reload_for_cli_id(cli_id));
        }

        for line in lines.iter().take(self.0).rev() {
            if is_discard_commit_boundary(line) {
                break;
            }

            let Some(cli_id) = line.data.cli_id() else {
                continue;
            };
            if !line.is_selectable() {
                continue;
            }
            if discarded_marks.contains_cli_id(cli_id) {
                continue;
            }

            return Some(select_after_reload_for_cli_id(cli_id));
        }

        for line in lines.iter().take(self.0 + 1).rev() {
            if let Some(cli_id) = line.data.cli_id()
                && is_discard_commit_boundary(line)
            {
                return Some(select_after_reload_for_cli_id(cli_id));
            }
        }

        if Self::select_uncommitted(lines).is_some() {
            return Some(SelectAfterReload::Uncommitted);
        }

        None
    }

    pub fn select_after_discarded_commits(
        self,
        lines: &[StatusOutputLine],
        discarded_commits: &[gix::ObjectId],
    ) -> Option<SelectAfterReload> {
        if self.0 >= lines.len() {
            return None;
        }

        if let Some(CliId::Commit {
            commit: CommitId { commit_id, .. },
            id: _,
        }) = lines[self.0].data.cli_id().map(|id| &**id)
            && !discarded_commits.contains(commit_id)
        {
            return Some(SelectAfterReload::Commit(*commit_id));
        }

        for line in lines.iter().skip(self.0 + 1) {
            if is_discard_commit_boundary(line) {
                break;
            }

            if let Some(CliId::Commit {
                commit: CommitId { commit_id, .. },
                id: _,
            }) = line.data.cli_id().map(|id| &**id)
                && !discarded_commits.contains(commit_id)
            {
                return Some(SelectAfterReload::Commit(*commit_id));
            }
        }

        for line in lines.iter().take(self.0).rev() {
            if is_discard_commit_boundary(line) {
                break;
            }

            if let Some(CliId::Commit {
                commit: CommitId { commit_id, .. },
                id: _,
            }) = line.data.cli_id().map(|id| &**id)
                && !discarded_commits.contains(commit_id)
            {
                return Some(SelectAfterReload::Commit(*commit_id));
            }
        }

        for line in lines.iter().take(self.0 + 1).rev() {
            if let StatusOutputLineData::Branch { cli_id, .. } = &line.data {
                return Some(SelectAfterReload::CliId(Box::new((**cli_id).clone())));
            }

            if is_discard_commit_boundary(line) {
                break;
            }
        }

        None
    }

    pub fn select_after_discarded_branch(
        self,
        lines: &[StatusOutputLine],
    ) -> Option<SelectAfterReload> {
        if self.0 >= lines.len() {
            return None;
        }

        let Some(StatusOutputLineData::Branch { .. }) = lines.get(self.0).map(|line| &line.data)
        else {
            return None;
        };

        for line in lines.iter().skip(self.0 + 1) {
            if let Some(CliId::Branch(branch)) = line.data.cli_id().map(|id| &**id) {
                return Some(SelectAfterReload::Branch(branch.name.clone()));
            }
        }

        for line in lines.iter().take(self.0).rev() {
            if let Some(CliId::Branch(branch)) = line.data.cli_id().map(|id| &**id) {
                return Some(SelectAfterReload::Branch(branch.name.clone()));
            }
        }

        if Self::select_uncommitted(lines).is_some() {
            return Some(SelectAfterReload::Uncommitted);
        }

        None
    }

    pub fn select_first_file_in_commit(
        object_id: gix::ObjectId,
        lines: &[StatusOutputLine],
    ) -> Option<Self> {
        let idx = lines.iter().position(|line| {
            if let Some(CliId::CommittedFile {
                committed_file: CommittedFileId { commit_id, .. },
                id: _,
            }) = line.data.cli_id().map(|id| &**id)
                && *commit_id == object_id
            {
                true
            } else {
                false
            }
        })?;
        Some(Self(idx))
    }

    pub fn select_committed_file(
        object_id: gix::ObjectId,
        path: &BStr,
        lines: &[StatusOutputLine],
    ) -> Option<Self> {
        let idx = lines.iter().position(|line| {
            matches!(
                line.data.cli_id().map(|id| &**id),
                Some(CliId::CommittedFile {
                    committed_file: CommittedFileId { commit_id, path: file_path, .. },
                    id: _,
                }) if *commit_id == object_id && file_path == path
            )
        })?;
        Some(Self(idx))
    }

    /// The name of the branch the cursor is on, or that owns the commit or committed file it
    /// is on.
    ///
    /// A commit belongs to the nearest branch above it in the same lane, which skips the
    /// branches of worktree lanes drawn between a branch and its commits.
    pub fn owning_branch_name(self, lines: &[StatusOutputLine]) -> Option<String> {
        // Upstream commits' files carry their commit's ID, so both kinds count as committed.
        fn is_committed_file(cli_id: &CliId) -> bool {
            matches!(cli_id, CliId::CommittedFile { .. } | CliId::Commit { .. })
        }
        // Rows like the merge base have no owner, and walking up from them would find one.
        let starts_on_owned_row = match &lines.get(self.0)?.data {
            StatusOutputLineData::Branch { .. } | StatusOutputLineData::Commit { .. } => true,
            StatusOutputLineData::File { cli_id } => is_committed_file(cli_id),
            _ => false,
        };
        if !starts_on_owned_row {
            return None;
        }
        let mut commit_lane: Option<&LaneId> = None;
        for line in lines.get(..=self.0)?.iter().rev() {
            match (&line.data, commit_lane) {
                (StatusOutputLineData::Branch { cli_id, .. }, lane)
                    if lane.is_none() || cli_id.lane() == lane =>
                {
                    // Anonymous stacks can share a lane ID. Their header still ends the search.
                    return match &**cli_id {
                        CliId::Branch(branch) => Some(branch.name.clone()),
                        _ => None,
                    };
                }
                (StatusOutputLineData::Commit { lane, .. }, None) => {
                    commit_lane = Some(lane);
                }
                (StatusOutputLineData::File { cli_id }, None) if is_committed_file(cli_id) => {}
                (data, None) if data.cli_id().is_some() => return None,
                (_, _) => {}
            }
        }
        None
    }
    /// Select the first line that points to the given branch name.
    pub fn select_branch(branch_name: &str, lines: &[StatusOutputLine]) -> Option<Self> {
        let idx = lines.iter().position(|line| {
            if let Some(CliId::Branch(branch)) = line.data.cli_id().map(|id| &**id)
                && branch.name == branch_name
            {
                true
            } else {
                false
            }
        })?;
        Some(Self(idx))
    }

    /// Select the first line that points to the given worktree.
    pub fn select_worktree(worktree_name: &BStr, lines: &[StatusOutputLine]) -> Option<Self> {
        let idx = lines.iter().position(|line| {
            matches!(
                line.data,
                StatusOutputLineData::Branch { .. }
                    if line
                        .data
                        .cli_id()
                        .and_then(|id| id.lane())
                        .and_then(LaneId::worktree_name)
                        == Some(worktree_name)
            )
        })?;
        Some(Self(idx))
    }

    /// Select the first line that points to the uncommitted section.
    pub fn select_uncommitted(lines: &[StatusOutputLine]) -> Option<Self> {
        let idx = lines.iter().position(|line| {
            matches!(
                line.data.cli_id().map(|id| &**id),
                Some(CliId::UncommittedArea {
                    source: ChangeSourceId::Head,
                    ..
                })
            )
        })?;
        Some(Self(idx))
    }

    pub fn select_merge_base(lines: &[StatusOutputLine]) -> Option<Self> {
        let idx = lines
            .iter()
            .position(|line| matches!(line.data, StatusOutputLineData::MergeBase))?;
        Some(Self(idx))
    }

    pub fn selected_line(self, lines: &[StatusOutputLine]) -> Option<&StatusOutputLine> {
        lines.get(self.0)
    }

    /// Selects the previous selectable row and returns it as a reload target.
    ///
    /// Falls back to selecting the uncommitted section if there is no previous
    /// selectable row.
    pub fn select_previous_cli_id_or_uncommitted(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> SelectAfterReload {
        self.move_up(lines, mode, show_files)
            .and_then(|cursor| cursor.selected_line(lines))
            .and_then(|line| line.data.cli_id().cloned())
            .map(|cli_id| SelectAfterReload::CliId(Box::new((*cli_id).clone())))
            .unwrap_or(SelectAfterReload::Uncommitted)
    }

    pub fn selection_cli_id_for_reload(
        self,
        lines: &[StatusOutputLine],
        show_files: FilesStatusFlag,
    ) -> Option<&Arc<CliId>> {
        let selected_line = self.selected_line(lines)?;

        if matches!(selected_line.data, StatusOutputLineData::File { .. }) {
            let file_is_visible = match selected_line.data.cli_id().map(|id| &**id) {
                Some(CliId::CommittedFile {
                    committed_file: CommittedFileId { commit_id, .. },
                    id: _,
                }) => show_files.show_files_for(*commit_id),
                Some(CliId::AnonymousSegment(..))
                | Some(CliId::UncommittedHunkOrFile(..))
                | Some(CliId::PathPrefix { .. })
                | Some(CliId::Branch(..))
                | Some(CliId::Commit { .. })
                | Some(CliId::UncommittedArea { .. })
                | Some(CliId::Stack { .. }) => matches!(show_files, FilesStatusFlag::All),
                Some(CliId::CommittedHunk(..)) | None => false,
            };

            if !file_is_visible {
                return self.parent_cli_id_of_selected_file(lines);
            }
        }

        selected_line.data.cli_id()
    }

    /// The selected line of `lines` found again in `new_lines` after a reload, or `None` if it's
    /// gone.
    pub fn restore_after_reload(
        self,
        lines: &[StatusOutputLine],
        new_lines: &[StatusOutputLine],
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        // The merge base has no CLI ID to find it by.
        if self
            .selected_line(lines)
            .is_some_and(|line| matches!(line.data, StatusOutputLineData::MergeBase))
        {
            return Cursor::select_merge_base(new_lines);
        }

        self.selection_cli_id_for_reload(lines, show_files)
            .and_then(|cli_id| Cursor::restore(cli_id, new_lines))
    }

    fn parent_cli_id_of_selected_file(self, lines: &[StatusOutputLine]) -> Option<&Arc<CliId>> {
        lines
            .iter()
            .take(self.0)
            .rev()
            .find_map(|line| match line.data {
                StatusOutputLineData::Commit { .. }
                | StatusOutputLineData::Branch { .. }
                | StatusOutputLineData::StagedChanges { .. }
                | StatusOutputLineData::WorktreeUncommitted { .. }
                | StatusOutputLineData::UncommittedChanges { .. } => line.data.cli_id(),
                StatusOutputLineData::UpdateNotice
                | StatusOutputLineData::Connector
                | StatusOutputLineData::LaneJoin
                | StatusOutputLineData::BetweenStacks
                | StatusOutputLineData::StagedFile { .. }
                | StatusOutputLineData::UncommittedFile { .. }
                | StatusOutputLineData::CommitMessage
                | StatusOutputLineData::EmptyCommitMessage
                | StatusOutputLineData::File { .. }
                | StatusOutputLineData::MergeBase
                | StatusOutputLineData::UpstreamChanges
                | StatusOutputLineData::Warning
                | StatusOutputLineData::Hint
                | StatusOutputLineData::NoAssignmentsUnstaged => None,
            })
    }

    /// Select the first row allowed by the current mode and file scope.
    pub fn select_first(
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Cursor> {
        (0..lines.len())
            .find(|idx| is_cursor_selectable_at_index(*idx, lines, mode, show_files))
            .map(Cursor)
    }

    /// Select the last row allowed by the current mode and file scope.
    pub fn select_last(
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Cursor> {
        (0..lines.len())
            .rev()
            .find(|idx| is_cursor_selectable_at_index(*idx, lines, mode, show_files))
            .map(Cursor)
    }

    #[must_use]
    pub fn move_up(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        if self.0 >= lines.len() {
            return None;
        }

        let (idx, _) = lines
            .iter()
            .enumerate()
            .rev()
            .skip(lines.len() - self.0)
            .find(|(idx, _)| is_cursor_selectable_at_index(*idx, lines, mode, show_files))?;
        Some(Self(idx))
    }

    #[must_use]
    pub fn move_down(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        if self.0 >= lines.len() {
            return None;
        }

        let (idx, _) = lines
            .iter()
            .enumerate()
            .skip(self.0 + 1)
            .find(|(idx, _)| is_cursor_selectable_at_index(*idx, lines, mode, show_files))?;
        Some(self.stack_before_worktrees_above_it(idx, lines, mode, show_files))
    }

    /// Where to go when moving down to `idx` from another stack or the uncommitted changes.
    ///
    /// Worktrees on the tip of a stack are drawn above it. While picking a target, the stack's own
    /// branch still comes before them, as undo refuses to take back what lands on a branch that
    /// another worktree has checked out. Moving up from the stack reaches them.
    fn stack_before_worktrees_above_it(
        self,
        idx: usize,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Self {
        let is_separator =
            |line: &StatusOutputLine| matches!(line.data, StatusOutputLineData::BetweenStacks);
        let stack_start = lines[..idx]
            .iter()
            .rposition(is_separator)
            .map_or(0, |separator| separator + 1);
        if matches!(mode, Mode::Normal(..)) || self.0 >= stack_start {
            return Self(idx);
        }

        let first_branch = lines[stack_start..]
            .iter()
            .take_while(|line| !is_separator(line))
            .position(|line| {
                matches!(&line.data, StatusOutputLineData::Branch { cli_id, .. }
                    if matches!(cli_id.lane(), Some(LaneId::Stack(_))))
            })
            .map(|offset| stack_start + offset);
        match first_branch {
            Some(branch)
                if branch > idx
                    && is_cursor_selectable_at_index(branch, lines, mode, show_files) =>
            {
                Self(branch)
            }
            _ => Self(idx),
        }
    }

    #[must_use]
    pub fn move_up_within_section(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        if self.0 >= lines.len() {
            return None;
        }

        let section_start = find_section_start_at_or_before(lines, mode, self.0)?;
        let (idx, _) = lines
            .iter()
            .enumerate()
            .take(self.0)
            .skip(section_start)
            .rev()
            .find(|(idx, _)| is_cursor_selectable_at_index(*idx, lines, mode, show_files))?;
        Some(Self(idx))
    }

    #[must_use]
    pub fn move_down_within_section(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        if self.0 >= lines.len() {
            return None;
        }

        find_section_start_at_or_before(lines, mode, self.0)?;
        let next_section_start =
            find_next_section_start(lines, mode, self.0).unwrap_or(lines.len());

        let (idx, _) = lines
            .iter()
            .enumerate()
            .skip(self.0 + 1)
            .take(next_section_start.saturating_sub(self.0 + 1))
            .find(|(idx, _)| is_cursor_selectable_at_index(*idx, lines, mode, show_files))?;
        Some(Self(idx))
    }

    #[must_use]
    pub fn move_after_mark(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        let mark_state = |cursor: Self| {
            cursor
                .selected_line(lines)
                .and_then(|line| line.data.cli_id())
                .and_then(|id| {
                    MarkableRef::try_from_cli_id(id).map(|_| mode.marks_ref().contains_cli_id(id))
                })
        };
        let current_markable = self
            .selected_line(lines)
            .and_then(|line| line.data.cli_id())
            .and_then(|id| MarkableRef::try_from_cli_id(id))?;
        let current_is_marked = mark_state(self)?;
        let is_opposite = |cursor| mark_state(cursor) == Some(!current_is_marked);

        let (next, previous) = match current_markable {
            MarkableRef::Branch(..) => (
                self.move_down(lines, mode, show_files),
                self.move_up(lines, mode, show_files),
            ),
            MarkableRef::Uncommitted(..)
            | MarkableRef::Commit(..)
            | MarkableRef::CommittedFile(..)
            | MarkableRef::CommittedHunk(..) => (
                self.move_down_within_section(lines, mode, show_files),
                self.move_up_within_section(lines, mode, show_files),
            ),
        };

        next.filter(|next| is_opposite(*next))
            .or_else(|| previous.filter(|previous| is_opposite(*previous)))
    }

    /// Moves the cursor to the first selectable row in the next section.
    #[must_use]
    pub fn move_next_section(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        if self.0 >= lines.len() {
            return None;
        }

        let mut next_section_start = find_next_section_start(lines, mode, self.0)?;
        loop {
            if let Some(idx) =
                first_selectable_in_section(lines, mode, show_files, next_section_start)
            {
                return Some(self.stack_before_worktrees_above_it(idx, lines, mode, show_files));
            }

            next_section_start = find_next_section_start(lines, mode, next_section_start)?;
        }
    }

    /// Moves the cursor to the first selectable row in the previous section.
    ///
    /// If the cursor is inside a section, this jumps to that section's first selectable row first.
    /// If the cursor is already on that row, this jumps to the previous section's first selectable
    /// row.
    #[must_use]
    pub fn move_previous_section(
        self,
        lines: &[StatusOutputLine],
        mode: &Mode,
        show_files: FilesStatusFlag,
    ) -> Option<Self> {
        if self.0 >= lines.len() {
            return None;
        }

        let current_section_start = find_section_start_at_or_before(lines, mode, self.0)?;

        if let Some(current_section_first_selectable) =
            first_selectable_in_section(lines, mode, show_files, current_section_start)
            && self.0 != current_section_first_selectable
        {
            return Some(Self(current_section_first_selectable));
        }

        let mut search_end = current_section_start;
        while let Some(previous_section_start) =
            find_previous_section_start(lines, mode, search_end)
        {
            if let Some(idx) =
                first_selectable_in_section(lines, mode, show_files, previous_section_start)
            {
                return Some(Self(idx));
            }

            search_end = previous_section_start;
        }

        None
    }

    // TODO(david): ideally the data we get from status would contain enough information that we
    // didn't have to essentially parse the lines.
    pub fn lines_part_of_current_branch<'a>(
        self,
        mode: &Mode,
        lines: impl IntoIterator<Item = &'a StatusOutputLineData>,
    ) -> Option<Vec<bool>> {
        if !matches!(mode, Mode::Branch(_)) {
            return None;
        }

        let mut out = Vec::new();
        let mut connectors_before_section_end = 0;
        let mut inside_current_branch = false;

        let mut iter = itertools::peek_nth(lines.into_iter().enumerate());
        while let Some((idx, line)) = iter.next() {
            if idx == self.0 && matches!(line, StatusOutputLineData::Branch { .. }) {
                inside_current_branch = true;
            }

            out.push(inside_current_branch);

            if matches!(line, StatusOutputLineData::UpstreamChanges) {
                // at the end of an upstream commits section is a connector that shouldn't break
                // the section:
                //
                //     ┊╭┄ br [branch]
                //     ┊┊
                //     ┊╭┄┄ (upstream: on origin/branch)
                //     ┊●   ceed3a00ee (no commit message)
                //     ┊│     M a/b/c/d.rs
                //     ┊-
                //     ┊◐   abc (no commit message)
                //     ├╯
                connectors_before_section_end += 1;
            } else if matches!(line, StatusOutputLineData::WorktreeUncommitted { .. })
                && inside_current_branch
            {
                // A worktree lane opens on its uncommitted area and closes on `├╯`, so every lane
                // nested in the selected branch adds exactly one connector to cross before the
                // branch's own closing connector is reached:
                //
                //     ┊╭┄ br [branch]
                //     ┊┊
                //     ┊┊╭┄ wt:@ {worktree uncommitted}
                //     ┊┊●   abc (no commit message)
                //     ┊├╯
                //     ┊●   abc (no commit message)
                //     ├╯
                connectors_before_section_end += 1;
            }

            if let Some((_, next)) = iter.peek_nth(0) {
                match next {
                    StatusOutputLineData::Connector | StatusOutputLineData::BetweenStacks => {
                        if let Some((_, next2)) = iter.peek_nth(1)
                            && matches!(
                                next2,
                                StatusOutputLineData::UpstreamChanges
                                    | StatusOutputLineData::WorktreeUncommitted { .. }
                            )
                        {
                            // a connector that opens a nested section rather than closing this one
                        } else if connectors_before_section_end > 0 {
                            // Nested sections can have separators before their own closing
                            // connector. Consume only the connector currently being crossed.
                            connectors_before_section_end -= 1;
                        } else {
                            inside_current_branch = false;
                        }
                    }

                    // Always closes a lane, though the heading of a worktree follows it.
                    StatusOutputLineData::LaneJoin => {
                        if connectors_before_section_end > 0 {
                            connectors_before_section_end -= 1;
                        } else {
                            inside_current_branch = false;
                        }
                    }

                    StatusOutputLineData::MergeBase | StatusOutputLineData::Branch { .. } => {
                        inside_current_branch = false;
                    }

                    StatusOutputLineData::Commit { .. }
                    | StatusOutputLineData::UpdateNotice
                    | StatusOutputLineData::StagedChanges { .. }
                    | StatusOutputLineData::StagedFile { .. }
                    | StatusOutputLineData::UncommittedChanges { .. }
                    | StatusOutputLineData::WorktreeUncommitted { .. }
                    | StatusOutputLineData::UncommittedFile { .. }
                    | StatusOutputLineData::CommitMessage
                    | StatusOutputLineData::EmptyCommitMessage
                    | StatusOutputLineData::File { .. }
                    | StatusOutputLineData::UpstreamChanges
                    | StatusOutputLineData::Warning
                    | StatusOutputLineData::Hint
                    | StatusOutputLineData::NoAssignmentsUnstaged => {}
                }
            }
        }

        Some(out)
    }
}

fn find_section_start_at_or_before(
    lines: &[StatusOutputLine],
    mode: &Mode,
    idx: usize,
) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .take(idx + 1)
        .rev()
        .find(|(_, line)| is_section_header(line, mode))
        .map(|(idx, _)| idx)
}

fn find_next_section_start(lines: &[StatusOutputLine], mode: &Mode, idx: usize) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .skip(idx + 1)
        .find(|(_, line)| is_section_header(line, mode))
        .map(|(idx, _)| idx)
}

fn find_previous_section_start(
    lines: &[StatusOutputLine],
    mode: &Mode,
    search_end: usize,
) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .take(search_end)
        .rev()
        .find(|(_, line)| is_section_header(line, mode))
        .map(|(idx, _)| idx)
}

fn first_selectable_in_section(
    lines: &[StatusOutputLine],
    mode: &Mode,
    show_files: FilesStatusFlag,
    section_start: usize,
) -> Option<usize> {
    let next_section_start =
        find_next_section_start(lines, mode, section_start).unwrap_or(lines.len());

    lines
        .iter()
        .enumerate()
        .skip(section_start)
        .take(next_section_start.saturating_sub(section_start))
        .find(|(idx, _)| is_cursor_selectable_at_index(*idx, lines, mode, show_files))
        .map(|(idx, _)| idx)
}

/// Short IDs are recomputed on reload, so compare the underlying entity instead.
pub(super) fn same_entity_for_reload(previous: &CliId, current: &CliId) -> bool {
    match previous {
        CliId::UncommittedHunkOrFile(previous) => {
            if let CliId::UncommittedHunkOrFile(current) = current {
                if previous.is_entire_file() != current.is_entire_file() {
                    return false;
                }
                if previous.is_entire_file() {
                    previous.source() == current.source() && previous.path() == current.path()
                } else {
                    previous == current
                }
            } else {
                false
            }
        }
        CliId::PathPrefix {
            files: previous, ..
        } => {
            if let CliId::PathPrefix { files: current, .. } = current {
                previous == current
            } else {
                false
            }
        }
        CliId::CommittedFile {
            committed_file:
                CommittedFileId {
                    commit_id: previous_commit_id,
                    path: previous_path,
                    change_id: previous_change_id,
                },
            id: _,
        } => {
            if let CliId::CommittedFile {
                committed_file:
                    CommittedFileId {
                        commit_id: current_commit_id,
                        path: current_path,
                        change_id: current_change_id,
                    },
                id: _,
            } = current
            {
                previous_path == current_path
                    && match (previous_change_id, current_change_id) {
                        (Some(previous), Some(current)) => previous == current,
                        (Some(_), None) | (None, Some(_)) | (None, None) => {
                            previous_commit_id == current_commit_id
                        }
                    }
            } else {
                false
            }
        }
        CliId::CommittedHunk(..) => false,
        CliId::AnonymousSegment(previous) => {
            matches!(current, CliId::AnonymousSegment(current) if previous == current)
        }
        CliId::Branch(previous) => {
            if let CliId::Branch(current) = current {
                previous == current
            } else {
                false
            }
        }
        CliId::Commit {
            commit:
                CommitId {
                    commit_id: previous_commit_id,
                    change_id: previous_change_id,
                    ..
                },
            id: _,
        } => {
            if let CliId::Commit {
                commit:
                    CommitId {
                        commit_id: current_commit_id,
                        change_id: current_change_id,
                        ..
                    },
                id: _,
            } = current
            {
                match (previous_change_id, current_change_id) {
                    (Some(previous), Some(current)) => previous == current,
                    (Some(_), None) | (None, Some(_)) | (None, None) => {
                        previous_commit_id == current_commit_id
                    }
                }
            } else {
                false
            }
        }
        CliId::UncommittedArea {
            id: _,
            source: previous,
        } => {
            if let CliId::UncommittedArea {
                id: _,
                source: current,
            } = current
            {
                previous == current
            } else {
                false
            }
        }
        CliId::Stack {
            stack_id: previous, ..
        } => {
            if let CliId::Stack {
                stack_id: current, ..
            } = current
            {
                previous == current
            } else {
                false
            }
        }
    }
}

fn select_after_reload_for_cli_id(cli_id: &Arc<CliId>) -> SelectAfterReload {
    match &**cli_id {
        CliId::Commit {
            commit: CommitId { commit_id, .. },
            id: _,
        } => SelectAfterReload::Commit(*commit_id),
        CliId::CommittedFile {
            committed_file: CommittedFileId { commit_id, .. },
            id: _,
        } => SelectAfterReload::FirstFileInCommit(*commit_id),
        CliId::AnonymousSegment(..)
        | CliId::CommittedHunk(..)
        | CliId::UncommittedArea { .. }
        | CliId::UncommittedHunkOrFile(..)
        | CliId::PathPrefix { .. }
        | CliId::Branch(..)
        | CliId::Stack { .. } => SelectAfterReload::CliId(Box::new((**cli_id).clone())),
    }
}

/// Returns true if a line marks the boundary of a commit list within a branch section.
fn is_discard_commit_boundary(line: &StatusOutputLine) -> bool {
    match &line.data {
        StatusOutputLineData::Branch { .. }
        | StatusOutputLineData::StagedChanges { .. }
        | StatusOutputLineData::UncommittedChanges { .. }
        | StatusOutputLineData::WorktreeUncommitted { .. }
        | StatusOutputLineData::MergeBase => true,
        StatusOutputLineData::UpdateNotice
        | StatusOutputLineData::Connector
        | StatusOutputLineData::LaneJoin
        | StatusOutputLineData::BetweenStacks
        | StatusOutputLineData::StagedFile { .. }
        | StatusOutputLineData::UncommittedFile { .. }
        | StatusOutputLineData::Commit { .. }
        | StatusOutputLineData::CommitMessage
        | StatusOutputLineData::EmptyCommitMessage
        | StatusOutputLineData::File { .. }
        | StatusOutputLineData::UpstreamChanges
        | StatusOutputLineData::Warning
        | StatusOutputLineData::Hint
        | StatusOutputLineData::NoAssignmentsUnstaged => false,
    }
}

fn is_section_header(line: &StatusOutputLine, mode: &Mode) -> bool {
    match mode {
        Mode::Normal(..)
        | Mode::PickChanges(..)
        | Mode::InlineReword(..)
        | Mode::Command(..)
        | Mode::Commit(..)
        | Mode::Move(..)
        | Mode::Stack(..)
        | Mode::MoveStack(..)
        | Mode::Jump(..)
        | Mode::Squash(..)
        | Mode::CherryPick(..)
        | Mode::Branch(..)
        | Mode::Worktree(..)
        | Mode::Details(..) => {
            matches!(
                line.data,
                StatusOutputLineData::Branch { .. }
                    | StatusOutputLineData::UncommittedChanges { .. }
                    | StatusOutputLineData::WorktreeUncommitted { .. }
                    | StatusOutputLineData::MergeBase
            )
        }
    }
}

fn is_cursor_selectable_at_index(
    idx: usize,
    lines: &[StatusOutputLine],
    mode: &Mode,
    show_files_flag: FilesStatusFlag,
) -> bool {
    let Some(line) = lines.get(idx) else {
        return false;
    };

    is_selectable_in_mode(line, mode.as_ref(), show_files_flag)
        && !is_noop_move_stack_target(idx, lines, mode)
}

fn is_noop_move_stack_target(idx: usize, lines: &[StatusOutputLine], mode: &Mode) -> bool {
    let Mode::MoveStack(move_mode) = mode else {
        return false;
    };

    let Some(line) = lines.get(idx) else {
        return false;
    };
    if !matches!(line.data, StatusOutputLineData::BetweenStacks) {
        return false;
    }

    let Some(source_stack_id) = move_mode.source.branch.lane.stack_id() else {
        return false;
    };
    let current_stack_order = super::app::stack_ids_in_display_order(lines);
    let Some(source_index) = current_stack_order
        .iter()
        .position(|stack| *stack == source_stack_id)
    else {
        return false;
    };

    let target_index = super::app::stack_ids_in_display_order(&lines[..idx]).len();
    target_index == source_index || target_index == source_index + 1
}

pub fn is_selectable_in_mode(
    line: &StatusOutputLine,
    mode: ModeRef<'_>,
    show_files_flag: FilesStatusFlag,
) -> bool {
    if !line.is_selectable() {
        if let ModeRef::MoveStack(..) = mode
            && let StatusOutputLineData::BetweenStacks = line.data
        {
            // `BetweenStacks` lines are selectable in reorder mode
        } else {
            return false;
        }
    }

    // selecting the source line should always be possible
    match mode {
        ModeRef::Squash(squash_mode) => {
            if let Some(cli_id) = line.data.cli_id()
                && squash_mode.source.contains(cli_id)
            {
                return true;
            }
        }
        ModeRef::Commit(commit_mode) => {
            if let Some(cli_id) = line.data.cli_id()
                && commit_mode.source.contains(cli_id)
            {
                return true;
            }
        }
        ModeRef::Move(move_mode) => {
            if let Some(cli_id) = line.data.cli_id()
                && move_mode.source.contains(cli_id)
            {
                return true;
            }
        }
        ModeRef::MoveStack(move_mode) => {
            if let Some(cli_id) = line.data.cli_id()
                && move_mode.source.matches(cli_id)
            {
                return true;
            }
        }
        ModeRef::CherryPick(cherry_pick_mode) => {
            if let Some(cli_id) = line.data.cli_id()
                && cherry_pick_mode.source.contains(cli_id)
            {
                return true;
            }
        }
        ModeRef::Command(..)
        | ModeRef::Branch(..)
        | ModeRef::Worktree(..)
        | ModeRef::InlineReword(..)
        | ModeRef::Normal(..)
        | ModeRef::PickChanges(..)
        | ModeRef::Details(..)
        | ModeRef::Jump(..)
        | ModeRef::Stack(..) => {}
    }

    // don't allow mixing marks
    match mode {
        ModeRef::Normal(NormalMode { marks }) => match marks {
            Marks::Empty => {}
            Marks::Hunks(..) => {
                if !matches!(
                    &line.data,
                    StatusOutputLineData::UncommittedChanges { .. }
                        | StatusOutputLineData::WorktreeUncommitted { .. }
                        | StatusOutputLineData::UncommittedFile { .. },
                ) {
                    return false;
                }
            }
            Marks::Commits(..) => {
                if !matches!(&line.data, StatusOutputLineData::Commit { .. }) {
                    return false;
                }
            }
            Marks::Committed(marks) => {
                let marked_commit_id = marks.head.committed_file().commit_id;
                let has_hunks = marks
                    .iter()
                    .any(|mark| matches!(mark, CommittedMark::Hunk(..)));
                // Hunks are marked in the detail view of their commit, so that commit stays
                // selectable.
                let is_commit_of_marked_hunks = has_hunks
                    && matches!(
                        line.data.cli_id().map(|id| &**id),
                        Some(CliId::Commit {
                            commit: CommitId { commit_id, .. },
                            id: _,
                        }) if *commit_id == marked_commit_id
                    );
                if !is_commit_of_marked_hunks {
                    if !matches!(&line.data, StatusOutputLineData::File { .. }) {
                        return false;
                    }
                    if let FilesStatusFlag::All = show_files_flag {
                        let Some(id) = line.data.cli_id() else {
                            return false;
                        };
                        let CliId::CommittedFile {
                            committed_file: CommittedFileId { commit_id, .. },
                            id: _,
                        } = &**id
                        else {
                            return false;
                        };
                        if *commit_id != marked_commit_id {
                            return false;
                        }
                    }
                }
            }
            Marks::Branches(..) => {
                if !matches!(&line.data, StatusOutputLineData::Branch { .. }) {
                    return false;
                }
            }
        },
        ModeRef::PickChanges(PickChangesMode { marks }) => {
            if !marks.is_empty()
                && !matches!(
                    &line.data,
                    StatusOutputLineData::UncommittedChanges { .. }
                        | StatusOutputLineData::UncommittedFile { .. },
                )
            {
                return false;
            }
        }
        ModeRef::Branch(..) => {
            // the cursor can only select branch lines in branch mode which makes it impossible to
            // mix marks
        }
        ModeRef::Squash(..)
        | ModeRef::InlineReword(..)
        | ModeRef::Command(..)
        | ModeRef::Commit(..)
        | ModeRef::Move(..)
        | ModeRef::Details(..)
        | ModeRef::MoveStack(..)
        | ModeRef::Jump(..)
        | ModeRef::CherryPick(..)
        | ModeRef::Worktree(..)
        | ModeRef::Stack(..) => {}
    }

    match mode {
        ModeRef::Normal(..) => match show_files_flag {
            FilesStatusFlag::None | FilesStatusFlag::All => true,
            FilesStatusFlag::Commit(object_id) => {
                if let Some(cli_id) = line.data.cli_id()
                    && let CliId::CommittedFile {
                        committed_file: CommittedFileId { commit_id, .. },
                        id: _,
                    } = &**cli_id
                {
                    object_id == *commit_id
                } else {
                    false
                }
            }
        },
        ModeRef::Details(details_mode) => {
            is_selectable_in_mode(line, details_mode.return_mode.as_ref(), show_files_flag)
        }
        ModeRef::Squash(SquashMode {
            source,
            reword: _,
            uncommitted_area,
        }) => line
            .data
            .cli_id()
            .is_some_and(|target| source.can_target(target, uncommitted_area.as_ref())),
        ModeRef::Commit(commit_mode) => commit_operation_display(&line.data, commit_mode).is_some(),
        ModeRef::Move(move_mode) => move_operation_display(&line.data, move_mode).is_some(),
        ModeRef::MoveStack(move_mode) => reorder_operation_display(&line.data, move_mode).is_some(),
        ModeRef::Stack(stack_mode) => stack_operation_display(&line.data, stack_mode).is_some(),
        ModeRef::CherryPick(cherry_pick_mode) => {
            cherry_pick_operation_display(&line.data, cherry_pick_mode).is_some()
        }
        ModeRef::Branch(branch_mode) => branch_operation_display(&line.data, branch_mode).is_some(),
        ModeRef::Worktree(worktree_mode) => {
            worktree_operation_display(&line.data, worktree_mode).is_some()
        }
        ModeRef::PickChanges(..) => {
            if let Some(cli_id) = line.data.cli_id() {
                match &**cli_id {
                    CliId::UncommittedHunkOrFile(..)
                    | CliId::UncommittedArea {
                        source: ChangeSourceId::Head,
                        ..
                    } => true,
                    CliId::AnonymousSegment(..)
                    | CliId::PathPrefix { .. }
                    | CliId::CommittedFile { .. }
                    | CliId::CommittedHunk { .. }
                    | CliId::Branch(..)
                    | CliId::Commit { .. }
                    | CliId::UncommittedArea {
                        source: ChangeSourceId::Worktree(_),
                        ..
                    }
                    | CliId::Stack { .. } => false,
                }
            } else {
                false
            }
        }
        ModeRef::Command(command_mode) => {
            is_selectable_in_mode(line, command_mode.return_mode.as_ref(), show_files_flag)
        }
        ModeRef::InlineReword(..) => true,
        ModeRef::Jump(jump_mode) => jump_mode.match_line(line, show_files_flag).is_some(),
    }
}
