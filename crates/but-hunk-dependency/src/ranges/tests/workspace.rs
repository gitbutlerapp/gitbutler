use but_core::{TreeStatusKind, ref_metadata::StackId};
use gix::bstr::BString;

use crate::{
    InputCommit, InputDiffHunk, InputStack,
    input::InputFile,
    ranges::{
        WorkspaceRanges,
        tests::{id_from_hex_char, input_hunk_from_unified_diff},
    },
    ui::HunkLockTarget,
};

#[test]
fn workspace_simple() -> anyhow::Result<()> {
    let path = BString::from("/test.txt");

    let commit1_id = id_from_hex_char('1');
    let stack1_id = HunkLockTarget::Stack(StackId::generate());

    let commit2_id = id_from_hex_char('1');
    let stack2_id = HunkLockTarget::Stack(StackId::generate());

    let workspace_ranges = WorkspaceRanges::try_from_stacks(vec![
        InputStack {
            target: stack1_id,
            commits_from_base_to_tip: vec![InputCommit {
                commit_id: commit1_id,
                files: vec![InputFile {
                    path: path.clone(),
                    change_type: TreeStatusKind::Modification,
                    hunks: vec![InputDiffHunk {
                        old_start: 2,
                        old_lines: 1,
                        new_start: 2,
                        new_lines: 1,
                    }],
                }],
            }],
        },
        InputStack {
            target: stack2_id,
            commits_from_base_to_tip: vec![InputCommit {
                commit_id: commit2_id,
                files: vec![InputFile {
                    change_type: TreeStatusKind::Modification,
                    path: path.clone(),
                    hunks: vec![
                        input_hunk_from_unified_diff(
                            "@@ -6,8 +6,6 @@

6
7
8
-9
-10
11
12
13
",
                        )?,
                        input_hunk_from_unified_diff(
                            "@@ -14,6 +12,7 @@
14
15
16
+17
18
19
20
",
                        )?,
                    ],
                }],
            }],
        },
    ])?;

    let dependencies_1 = workspace_ranges.intersection(&path, 2, 1).unwrap();
    assert_eq!(dependencies_1.len(), 1);
    assert_eq!(dependencies_1[0].commit_id, commit1_id);
    assert_eq!(dependencies_1[0].target, stack1_id);

    let dependencies_2 = workspace_ranges.intersection(&path, 9, 1).unwrap();
    assert_eq!(dependencies_2.len(), 1);
    assert_eq!(dependencies_2[0].commit_id, commit2_id);
    assert_eq!(dependencies_2[0].target, stack2_id);

    let dependencies_3 = workspace_ranges.intersection(&path, 15, 1).unwrap();
    assert_eq!(dependencies_3.len(), 1);
    assert_eq!(dependencies_3[0].commit_id, commit2_id);
    assert_eq!(dependencies_3[0].target, stack2_id);

    Ok(())
}

#[test]
fn stacks_are_combined_in_the_order_of_the_workspace_lines() -> anyhow::Result<()> {
    let path = BString::from("file.txt");
    let stack = |commit_id, hunks: &[&str]| -> anyhow::Result<InputStack> {
        Ok(InputStack {
            target: HunkLockTarget::Stack(StackId::generate()),
            commits_from_base_to_tip: vec![InputCommit {
                commit_id: id_from_hex_char(commit_id),
                files: vec![InputFile {
                    path: path.clone(),
                    change_type: TreeStatusKind::Modification,
                    hunks: hunks
                        .iter()
                        .map(|hunk| input_hunk_from_unified_diff(hunk))
                        .collect::<anyhow::Result<_>>()?,
                }],
            }],
        })
    };
    // Alone, the first stack's change of line 3 is at line 8, and the second stack's insertion at
    // line 6. Together, the change comes first.
    let ranges = WorkspaceRanges::try_from_stacks(vec![
        stack(
            'a',
            &[
                "@@ -1,0 +1,5 @@\n+1\n+2\n+3\n+4\n+5\n",
                "@@ -3,1 +8,1 @@\n-3\n+c\n",
            ],
        )?,
        stack('b', &["@@ -6,0 +6,3 @@\n+1\n+2\n+3\n"])?,
    ])?;

    let commits_at = |line| -> Vec<gix::ObjectId> {
        (ranges.intersection(&path, line, 1).into_iter().flatten())
            .map(|range| range.commit_id)
            .collect()
    };
    assert_eq!(commits_at(8), [id_from_hex_char('a')]);
    assert_eq!(commits_at(12), [id_from_hex_char('b')]);
    Ok(())
}

#[test]
fn lines_added_above_a_line_that_another_stack_changed_come_first() -> anyhow::Result<()> {
    let path = BString::from("file.txt");
    let stack = |commit_id, hunk: InputDiffHunk| InputStack {
        target: HunkLockTarget::Stack(StackId::generate()),
        commits_from_base_to_tip: vec![InputCommit {
            commit_id: id_from_hex_char(commit_id),
            files: vec![InputFile {
                path: path.clone(),
                change_type: TreeStatusKind::Modification,
                hunks: vec![hunk],
            }],
        }],
    };
    let hunk = |old_lines, new_lines| InputDiffHunk {
        old_start: 4,
        old_lines,
        new_start: 4,
        new_lines,
    };
    let ranges =
        WorkspaceRanges::try_from_stacks(vec![stack('a', hunk(2, 1)), stack('b', hunk(0, 3))])?;

    let ranges = (ranges.ranges_by_path_map()[&path].iter())
        .map(|range| (range.commit_id, range.start, range.lines))
        .collect::<Vec<_>>();
    assert_eq!(
        ranges,
        [(id_from_hex_char('b'), 4, 3), (id_from_hex_char('a'), 7, 1)]
    );
    Ok(())
}

#[test]
fn overlapping_commits_in_a_stack() -> anyhow::Result<()> {
    let path = BString::from("/test.txt");

    let commit1_id = id_from_hex_char('1');
    let commit2_id = id_from_hex_char('2');
    let stack1_id = HunkLockTarget::Stack(StackId::generate());

    let commit3_id = id_from_hex_char('3');
    let stack2_id = HunkLockTarget::Stack(StackId::generate());

    let workspace_ranges = WorkspaceRanges::try_from_stacks(vec![
        InputStack {
            target: stack1_id,
            commits_from_base_to_tip: vec![
                InputCommit {
                    commit_id: commit1_id,
                    files: vec![InputFile {
                        path: path.clone(),
                        change_type: TreeStatusKind::Modification,
                        hunks: vec![input_hunk_from_unified_diff(
                            "@@ -1,4 +1,9 @@
1
+P1
+P2
+P3
+P4
+P5
2
3
4
",
                        )?],
                    }],
                },
                InputCommit {
                    commit_id: commit2_id,
                    files: vec![InputFile {
                        path: path.clone(),
                        change_type: TreeStatusKind::Modification,
                        hunks: vec![input_hunk_from_unified_diff(
                            "@@ -1,6 +1,7 @@
1
P1
P2
+Q1
P3
P4
P5
",
                        )?],
                    }],
                },
            ],
        },
        InputStack {
            target: stack2_id,
            commits_from_base_to_tip: vec![InputCommit {
                commit_id: commit3_id,
                files: vec![InputFile {
                    change_type: TreeStatusKind::Modification,
                    path: path.clone(),
                    hunks: vec![input_hunk_from_unified_diff(
                        "@@ -3,6 +3,7 @@
3
4
5
+R1
6
7
8
",
                    )?],
                }],
            }],
        },
    ])?;

    {
        // According to stack2, R1 is on line 6. Then, stack1 added 6 lines
        // before that, so R1 should now be on line 12.
        let dependencies = workspace_ranges.intersection(&path, 12, 1).unwrap();
        assert_eq!(dependencies.len(), 1);
        assert_eq!(dependencies[0].commit_id, commit3_id);
        assert_eq!(dependencies[0].target, stack2_id);
    }

    Ok(())
}

#[test]
fn intersection_with_addition_change_type() -> anyhow::Result<()> {
    let path = BString::from("/test.txt");

    let commit1_id = id_from_hex_char('1');
    let stack1_id = HunkLockTarget::Stack(StackId::generate());

    let workspace_ranges = WorkspaceRanges::try_from_stacks(vec![InputStack {
        target: stack1_id,
        commits_from_base_to_tip: vec![InputCommit {
            commit_id: commit1_id,
            files: vec![InputFile {
                path: path.clone(),
                change_type: TreeStatusKind::Addition,
                hunks: vec![InputDiffHunk {
                    old_start: 0,
                    old_lines: 0,
                    new_start: 1,
                    new_lines: 5,
                }],
            }],
        }],
    }])?;

    // For additions, any intersection query should return the hunk
    let dependencies = workspace_ranges.intersection(&path, 1, 1).unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].commit_id, commit1_id);
    assert_eq!(dependencies[0].change_type, TreeStatusKind::Addition);

    // Query outside the hunk range should still return it for additions
    let dependencies = workspace_ranges.intersection(&path, 10, 1).unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].commit_id, commit1_id);
    assert_eq!(dependencies[0].change_type, TreeStatusKind::Addition);

    Ok(())
}

#[test]
fn intersection_with_deletion_change_type() -> anyhow::Result<()> {
    let path = BString::from("/test.txt");

    let commit1_id = id_from_hex_char('1');
    let stack1_id = HunkLockTarget::Stack(StackId::generate());

    let workspace_ranges = WorkspaceRanges::try_from_stacks(vec![InputStack {
        target: stack1_id,
        commits_from_base_to_tip: vec![InputCommit {
            commit_id: commit1_id,
            files: vec![InputFile {
                path: path.clone(),
                change_type: TreeStatusKind::Deletion,
                hunks: vec![InputDiffHunk {
                    old_start: 1,
                    old_lines: 5,
                    new_start: 0,
                    new_lines: 0,
                }],
            }],
        }],
    }])?;

    // For deletions, any intersection query should return the hunk
    let dependencies = workspace_ranges.intersection(&path, 1, 1).unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].commit_id, commit1_id);
    assert_eq!(dependencies[0].change_type, TreeStatusKind::Deletion);

    // Query outside the hunk range should still return it for deletions
    let dependencies = workspace_ranges.intersection(&path, 100, 1).unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].commit_id, commit1_id);
    assert_eq!(dependencies[0].change_type, TreeStatusKind::Deletion);

    Ok(())
}

#[test]
fn intersection_with_modification_respects_range() -> anyhow::Result<()> {
    let path = BString::from("/test.txt");

    let commit1_id = id_from_hex_char('1');
    let stack1_id = HunkLockTarget::Stack(StackId::generate());

    let workspace_ranges = WorkspaceRanges::try_from_stacks(vec![InputStack {
        target: stack1_id,
        commits_from_base_to_tip: vec![InputCommit {
            commit_id: commit1_id,
            files: vec![InputFile {
                path: path.clone(),
                change_type: TreeStatusKind::Modification,
                hunks: vec![InputDiffHunk {
                    old_start: 5,
                    old_lines: 3,
                    new_start: 5,
                    new_lines: 3,
                }],
            }],
        }],
    }])?;

    // Query inside the modification range should return it
    let dependencies = workspace_ranges.intersection(&path, 5, 2).unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].commit_id, commit1_id);

    // Query outside the modification range should return None
    let dependencies = workspace_ranges.intersection(&path, 1, 1);
    assert!(dependencies.is_none());

    let dependencies = workspace_ranges.intersection(&path, 10, 1);
    assert!(dependencies.is_none());

    Ok(())
}

#[test]
fn intersection_mixed_change_types() -> anyhow::Result<()> {
    let path = BString::from("/test.txt");

    let commit1_id = id_from_hex_char('1');
    let stack1_id = HunkLockTarget::Stack(StackId::generate());

    let commit2_id = id_from_hex_char('2');
    let stack2_id = HunkLockTarget::Stack(StackId::generate());

    let workspace_ranges = WorkspaceRanges::try_from_stacks(vec![
        InputStack {
            target: stack1_id,
            commits_from_base_to_tip: vec![InputCommit {
                commit_id: commit1_id,
                files: vec![InputFile {
                    path: path.clone(),
                    change_type: TreeStatusKind::Modification,
                    hunks: vec![InputDiffHunk {
                        old_start: 5,
                        old_lines: 2,
                        new_start: 5,
                        new_lines: 2,
                    }],
                }],
            }],
        },
        InputStack {
            target: stack2_id,
            commits_from_base_to_tip: vec![InputCommit {
                commit_id: commit2_id,
                files: vec![InputFile {
                    path: path.clone(),
                    change_type: TreeStatusKind::Addition,
                    hunks: vec![InputDiffHunk {
                        old_start: 0,
                        old_lines: 0,
                        new_start: 1,
                        new_lines: 10,
                    }],
                }],
            }],
        },
    ])?;

    // Query at any line should return the addition (since additions always intersect)
    let dependencies = workspace_ranges.intersection(&path, 1, 1).unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].commit_id, commit2_id);
    assert_eq!(dependencies[0].change_type, TreeStatusKind::Addition);

    // Query at a different line should still return the addition
    let dependencies = workspace_ranges.intersection(&path, 100, 1).unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].commit_id, commit2_id);
    assert_eq!(dependencies[0].change_type, TreeStatusKind::Addition);

    Ok(())
}

/// Merging conflicts on changes that no unchanged line separates, so that line is what leaves a
/// hunk free to go below a commit.
#[test]
fn only_an_unchanged_line_in_between_keeps_a_hunk_unlocked() -> anyhow::Result<()> {
    let path = BString::from("file.txt");
    let ranges = WorkspaceRanges::try_from_stacks(vec![InputStack {
        target: HunkLockTarget::Unidentified,
        commits_from_base_to_tip: vec![InputCommit {
            commit_id: id_from_hex_char('a'),
            files: vec![InputFile {
                path: path.clone(),
                change_type: TreeStatusKind::Modification,
                hunks: vec![
                    input_hunk_from_unified_diff("@@ -10,3 +10,3 @@\n-1\n-2\n-3\n+a\n+b\n+c\n")?,
                    input_hunk_from_unified_diff("@@ -20,1 +20,0 @@\n-1\n")?,
                ],
            }],
        }],
    }])?;
    let locked = |lines| -> Vec<u32> {
        (1..30)
            .filter(|start| ranges.intersection(&path, *start, lines).is_some())
            .collect()
    };

    assert_eq!(
        locked(1),
        [9, 10, 11, 12, 13, 19, 20],
        "changed lines, by their number"
    );
    assert_eq!(
        locked(0),
        [10, 11, 12, 13, 20],
        "added lines, by the line they come before"
    );
    Ok(())
}
