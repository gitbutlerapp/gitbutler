use anyhow::anyhow;
use but_core::{HunkHeader, TreeStatusKind};
use gix::{
    bstr::BString,
    diff::blob::{self, platform::prepare_diff::Operation},
};
use itertools::Itertools as _;

use crate::ui::HunkLockTarget;

#[derive(Debug, Clone)]
pub struct InputStack {
    pub target: HunkLockTarget,
    /// TODO: Why base to tip? This is inconsistent with the rest of the codebase.
    pub commits_from_base_to_tip: Vec<InputCommit>,
}

#[derive(Debug, Clone)]
pub struct InputCommit {
    pub commit_id: gix::ObjectId,
    pub files: Vec<InputFile>,
}

#[derive(Debug, Clone)]
pub struct InputFile {
    /// The worktree-relative path to the file.
    pub path: BString,
    pub hunks: Vec<InputDiffHunk>,
    pub change_type: TreeStatusKind,
}

#[derive(Debug, Clone, Copy)]
pub struct InputDiffHunk {
    /// The 1-based line number at which the previous version of the file started.
    pub old_start: u32,
    /// The non-zero amount of lines included in the previous version of the file.
    pub old_lines: u32,
    /// The 1-based line number at which the new version of the file started.
    pub new_start: u32,
    /// The non-zero amount of lines included in the new version of the file.
    pub new_lines: u32,
}

impl InputDiffHunk {
    pub fn net_lines(&self) -> anyhow::Result<i32> {
        // TODO: use `checked_signed_diff` instead when stable.
        (self.new_lines as i64)
            .checked_sub(self.old_lines as i64)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or(anyhow!("u32 -> i32 conversion overflow"))
    }
}

impl From<HunkHeader> for InputDiffHunk {
    fn from(hunk: HunkHeader) -> Self {
        InputDiffHunk {
            old_start: hunk.old_start,
            old_lines: hunk.old_lines,
            new_start: hunk.new_start,
            new_lines: hunk.new_lines,
        }
    }
}

/// The hunks of the diff that `filter` was last used for, as merging sees them. With `reverse`, it's
/// the diff that takes the change back.
pub(crate) fn merged_hunks(
    filter: &mut blob::Platform,
    reverse: bool,
) -> anyhow::Result<Vec<HunkHeader>> {
    let Operation::InternalDiff { algorithm, change } = filter.prepare_diff()?.operation else {
        return Ok(Vec::new());
    };
    let mut input = change.patch_input();
    if reverse {
        std::mem::swap(&mut input.before, &mut input.after);
    }
    let mut diff = blob::Diff::compute(algorithm, &input);
    diff.postprocess_no_heuristic(&input);
    Ok(diff
        .hunks()
        .map(|hunk| {
            let header = HunkHeader {
                old_start: hunk.before.start + 1,
                old_lines: hunk.before.len() as u32,
                new_start: hunk.after.start + 1,
                new_lines: hunk.after.len() as u32,
            };
            if reverse { header.reverse() } else { header }
        })
        .collect())
}

/// Combine the hunks of two diffs of the same change, so that only the lines that both leave alone
/// are between them.
pub(crate) fn combine_hunks(a: Vec<HunkHeader>, b: Vec<HunkHeader>) -> Vec<HunkHeader> {
    let mut hunks = Vec::<HunkHeader>::new();
    // How far apart the two put the lines after the hunks so far.
    let mut apart = 0;
    let a = a.into_iter().map(|hunk| (hunk, 1));
    let b = b.into_iter().map(|hunk| (hunk, -1));
    for (hunk, sign) in a.chain(b).sorted_by_key(|(hunk, _)| hunk.old_start) {
        match hunks.last_mut() {
            Some(last) if apart != 0 || hunk.old_start <= last.old_start + last.old_lines => {
                let old_end =
                    (hunk.old_start + hunk.old_lines).max(last.old_start + last.old_lines);
                let new_end =
                    (hunk.new_start + hunk.new_lines).max(last.new_start + last.new_lines);
                last.old_lines = old_end - last.old_start;
                last.new_lines = new_end - last.new_start;
            }
            _ => hunks.push(hunk),
        }
        apart += sign * (i64::from(hunk.new_lines) - i64::from(hunk.old_lines));
    }
    hunks
}
