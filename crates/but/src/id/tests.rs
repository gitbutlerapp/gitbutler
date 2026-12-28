//! Explicit low-level tests for the IdMap.
//!
//! Some more complex state is very laborious and error prone to setup, such as for resolving
//! committed and uncommitted hunks. This is sparsely tested here. There are complimentary
//! `but`-level tests in `crates/but/tests/but/command/expand.rs` that validate this functionality
//! more closely.

use std::sync::{Arc, Mutex};

use anyhow::bail;
use bstr::BString;
use but_core::{ChangeId, ref_metadata::StackId};
use but_graph::workspace::Stack;
use but_testsupport::{hex_to_id, hunk_header};
use nonempty::NonEmpty;
use snapbox::{assert_data_eq, prelude::*};

use crate::{
    CliId, IdMap,
    args::atoms::CliIdArg,
    id::{
        BranchId, ChangesInCommit, CommitId, LaneId, OLD_UNCOMMITTED, UNCOMMITTED, id_usage::UintId,
    },
    utils::change_source::{ChangeSourceId, SourceChanges},
};

struct TestChanges<T>(T);

impl<T> ChangesInCommit for TestChanges<T>
where
    T: Fn(gix::ObjectId, Option<gix::ObjectId>) -> anyhow::Result<Vec<but_core::TreeChange>>,
{
    fn tree_changes(
        &self,
        commit_id: gix::ObjectId,
        parent_id: Option<gix::ObjectId>,
    ) -> anyhow::Result<Vec<but_core::TreeChange>> {
        self.0(commit_id, parent_id)
    }

    fn patch_for_tree_change(
        &self,
        _tree_change: &but_core::TreeChange,
        _context_lines: u32,
    ) -> anyhow::Result<Option<but_core::UnifiedPatch>> {
        unimplemented!("Test patch resolution not implemented!")
    }
}

#[test]
fn committed_hunk_equality() {
    let committed_hunk = |commit_id| super::CommittedHunk {
        committed_file: super::CommittedFileId {
            commit_id,
            path: BString::from("file.txt"),
            change_id: None,
        },
        id: "ignored by equality".into(),
        hunk: hunk("file.txt"),
        tree_status: but_core::TreeStatusKind::Modification,
    };

    assert_eq!(
        committed_hunk(id(1)),
        committed_hunk(id(1)),
        "same hunk in same commit is equal to itself"
    );

    assert_ne!(
        committed_hunk(id(1)),
        committed_hunk(id(2)),
        "identical hunks in different commits are not equal"
    );
}

#[test]
fn uint_id_from_short_id() {
    assert_eq!(UintId::from_name(b"a".as_slice()), None);
    assert_eq!(UintId::from_name(b"a0".as_slice()), None);
    assert_eq!(UintId::from_name(b"--".as_slice()), None);
    assert_eq!(UintId::from_name(b"g0".as_slice()), Some(UintId(0)));
    assert_eq!(UintId::from_name(b"z0".as_slice()), Some(UintId(19)));
    assert_eq!(UintId::from_name(b"gz".as_slice()), Some(UintId(700)));
    assert_eq!(UintId::from_name(b"zz".as_slice()), Some(UintId(719)));
    assert_eq!(UintId::from_name(b"g00".as_slice()), Some(UintId(720)));
    assert_eq!(UintId::from_name(b"gz0".as_slice()), Some(UintId(1420)));
    assert_eq!(UintId::from_name(b"zzz".as_slice()), Some(UintId(26639)));
    assert_eq!(UintId::from_name(b"g000".as_slice()), None);
}

#[test]
fn uint_id_to_short_id() {
    assert_eq!(UintId(0).to_short_id(), "g0");
    assert_eq!(UintId(19).to_short_id(), "z0");
    assert_eq!(UintId(700).to_short_id(), "gz");
    assert_eq!(UintId(719).to_short_id(), "zz");
    assert_eq!(UintId(720).to_short_id(), "g00");
    assert_eq!(UintId(1420).to_short_id(), "gz0");
    assert_eq!(UintId(26639).to_short_id(), "zzz");
    assert_eq!(
        UintId(26640).to_short_id(),
        "00",
        "too big always yields this"
    );
    assert_eq!(
        UintId(26641).to_short_id(),
        "00",
        "too big always yields this"
    );
}

#[test]
fn commit_id_works_with_two_or_more_characters() -> anyhow::Result<()> {
    let id1 = id(1);
    let stacks = vec![stack([segment("not-important", [id1], None, [])])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 1
branches: [ no ]


"#]]
    );
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let expected = [CliId::Commit {
        commit: CommitId {
            commit_id: id1,
            change_id: None,
        },
        id: "0".to_string(),
    }];
    assert_eq!(
        id_map.parse("0", &TestChanges(changed_paths_fn))?,
        expected,
        "one character is sufficient to parse a commit ID"
    );
    assert_eq!(
        id_map.parse("01", &TestChanges(changed_paths_fn))?,
        expected,
        "two characters work too"
    );
    Ok(())
}

#[test]
fn commit_id_appearing_multiple_times() -> anyhow::Result<()> {
    let id1 = id(1);
    let stacks = vec![
        stack([segment("branch1", [id(2), id1], None, [])]),
        stack([segment("branch2", [id(3), id1], None, [])]),
    ];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    // The commit should only appear once with a short ID.
    snapbox::assert_data_eq!(
        id_map
            .parse("01", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0101010101010101010101010101010101010101),
            change_id: None,
        },
        id: "01",
    },
]

"#]]
    );
    Ok(())
}

#[test]
fn commit_ids_become_longer_if_ambiguous() -> anyhow::Result<()> {
    let id1 = hex_to_id("21aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let id2 = hex_to_id("21bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let id3 = hex_to_id("21bccccccccccccccccccccccccccccccccccccc");
    let stacks = vec![stack([segment("not-important", [id1, id2, id3], None, [])])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 3
branches: [ no ]


"#]]
    );
    snapbox::assert_data_eq!(
        id_map.all_ids().to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(21aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa),
            change_id: None,
        },
        id: "21a",
    },
    Commit {
        commit: CommitId {
            commit_id: Sha1(21bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb),
            change_id: None,
        },
        id: "21bb",
    },
    Commit {
        commit: CommitId {
            commit_id: Sha1(21bccccccccccccccccccccccccccccccccccccc),
            change_id: None,
        },
        id: "21bc",
    },
    Branch(
        BranchId {
            name: "not-important",
            id: "no",
            lane: Stack(
                None,
            ),
        },
    ),
]

"#]]
    );
    let ids_as_shown_by_consumers = id_map
        .all_ids()
        .iter()
        .map(|id| id.to_short_string())
        .collect::<Vec<_>>();
    snapbox::assert_data_eq!(
        ids_as_shown_by_consumers.to_debug(),
        snapbox::str![[r#"
[
    "21a",
    "21bb",
    "21bc",
    "no",
]

"#]]
    );
    Ok(())
}

#[test]
fn exact_branch_short_id_takes_priority() {
    let commit_id = id(1);
    let id_map = IdMap::new(
        vec![stack([segment("tp-branch", [commit_id], None, [])])],
        vec![],
        [(commit_id, ChangeId::from(BString::from("tpm")))]
            .into_iter()
            .collect(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )
    .unwrap();

    assert_eq!(
        id_map
            .parse("tp", &TestChanges(|_, _| unreachable!()))
            .unwrap(),
        [CliId::Branch(BranchId {
            name: "tp-branch".into(),
            id: "tp".into(),
            lane: LaneId::Stack(None),
        })],
        "exact branch short ID wins over change ID prefix"
    );
}

#[test]
fn branches_work_with_single_character() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("f", [id(1)], None, [])])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 1
branches: [ g0 ]


"#]]
    );

    let expected = [CliId::Branch(BranchId {
        name: "f".into(),
        id: "g0".into(),
        lane: LaneId::Stack(None),
    })];
    assert_eq!(
        id_map.parse("f", &TestChanges(changed_paths_fn))?,
        expected,
        "it's OK to have a CliID that is longer, but it would be up to the UI to not show them"
    );
    assert_eq!(
        id_map.parse("g0", &TestChanges(changed_paths_fn))?,
        expected,
        "the ID also works"
    );
    Ok(())
}

#[test]
fn parsing_retired_uncommitted_area_errors() {
    let id_map = IdMap::new(
        Vec::new(),
        Vec::new(),
        Default::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )
    .unwrap();
    let parse_error = id_map
        .parse(
            OLD_UNCOMMITTED,
            &TestChanges(|_, _| bail!("shouldn't be used")),
        )
        .unwrap_err();

    assert_eq!(
        parse_error.to_string(),
        "The uncommitted area has been renamed from 'zz' to '@'. Repeat the command with '@' instead to proceed."
    )
}

#[test]
fn branches_avoid_retired_uncommitted_area_id() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("zza", [id(1)], None, [])])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 1
branches: [ za ]


"#]]
    );

    let expected = [CliId::Branch(BranchId {
        name: "zza".into(),
        id: "za".into(),
        lane: LaneId::Stack(None),
    })];
    assert_eq!(
        id_map.parse("za", &TestChanges(changed_paths_fn))?,
        expected,
        "avoids retired uncommitted area ID (zz)"
    );
    Ok(())
}

#[test]
fn uncommitted_files_avoid_retired_uncommitted_area_id() -> anyhow::Result<()> {
    // SHA-1("file-1594") starts with 0x00, which maps to reverse-hex `zz`.
    let id_map = IdMap::new(
        Vec::new(),
        vec![source_changes(
            ChangeSourceId::Head,
            vec![hunk("file-1594")],
        )],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 0
uncommitted_files: [ zzs ]
uncommitted_hunks: [ zzs:e ]


"#]]
    );
    Ok(())
}

#[test]
fn branches_avoid_invalid_ids() -> anyhow::Result<()> {
    let stacks = vec![stack([
        segment("x-yz_/hi", [id(1)], None, []),
        segment("0ax", [id(2)], None, []),
    ])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 2
branches: [ ax, yz ]


"#]]
    );
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let expected = [CliId::Branch(BranchId {
        name: "x-yz_/hi".into(),
        id: "yz".into(),
        lane: LaneId::Stack(None),
    })];
    assert_eq!(
        id_map.parse("yz", &TestChanges(changed_paths_fn))?,
        expected,
        "avoids non-alphanumeric, taking first alphanumeric pair"
    );
    let expected = [CliId::Branch(BranchId {
        name: "0ax".into(),
        id: "ax".into(),
        lane: LaneId::Stack(None),
    })];
    assert_eq!(
        id_map.parse("ax", &TestChanges(changed_paths_fn))?,
        expected,
        "avoids hexdigit pair which can be confused with a commit ID"
    );
    Ok(())
}

#[test]
fn branches_avoid_uncommitted_filenames() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("ghij", [id(1)], None, [])])];
    let hunks = vec![hunk("gh"), hunk("hi")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 1
branches: [ ij ]
uncommitted_files: [ nx, yz ]
uncommitted_hunks: [ nx:e, yz:e ]


"#]]
    );

    let expected = [CliId::Branch(BranchId {
        name: "ghij".into(),
        id: "ij".into(),
        lane: LaneId::Stack(None),
    })];
    assert_eq!(
        id_map.parse("ghij", &TestChanges(changed_paths_fn))?,
        expected,
        "avoids 'gh' and 'hi', which conflict with filenames"
    );
    Ok(())
}

#[test]
fn many_uncommitted_files_do_not_exhaust_generated_ids() -> anyhow::Result<()> {
    const FILE_COUNT: usize = 26_641;
    let stacks = vec![
        Stack {
            id: Some(StackId::from_number_for_testing(1)),
            ..stack([segment("0", [id(1)], None, [])])
        },
        Stack {
            id: Some(StackId::from_number_for_testing(2)),
            ..stack([segment("1", [id(2)], None, [])])
        },
    ];
    let hunks = (0..FILE_COUNT)
        .map(|index| hunk(&format!("untracked-{index}")))
        .collect();

    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    assert_eq!(
        id_map.uncommitted_files.len(),
        FILE_COUNT,
        "all uncommitted files should receive path-derived IDs"
    );
    let file_id = id_map
        .uncommitted_files
        .values()
        .next()
        .expect("at least one uncommitted file")
        .short_id
        .clone();
    let resolved_file = id_map.parse(&file_id, &TestChanges(|_, _| unreachable!()))?;
    assert!(matches!(
        resolved_file.as_slice(),
        [CliId::UncommittedHunkOrFile(_)]
    ));
    assert_eq!(resolved_file[0].to_short_string(), file_id);

    let real_ids: Vec<_> = id_map
        .branch_ids()
        .into_iter()
        .chain(id_map.stack_short_ids())
        .collect();
    assert_eq!(real_ids.len(), 4);
    for (index, real_id) in real_ids.iter().enumerate() {
        assert!(
            !real_ids[..index].contains(real_id),
            "real IDs should be unique"
        );
        let resolved = id_map.parse(real_id, &TestChanges(|_, _| unreachable!()))?;
        assert!(
            matches!(
                resolved.as_slice(),
                [CliId::Branch(_) | CliId::Stack { .. }]
            ),
            "real IDs should resolve after synthetic fallback"
        );
        assert_eq!(resolved[0].to_short_string(), *real_id);
    }
    Ok(())
}

#[test]
fn branch_that_is_substring_of_other_substring_still_gets_id() -> anyhow::Result<()> {
    let stacks = vec![
        stack([segment("substring", [id(1)], None, [])]),
        stack([segment("supersubstring", [id(2)], None, [])]),
    ];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 2
branches: [ su, up ]


"#]]
    );

    let expected = [CliId::Branch(BranchId {
        name: "substring".into(),
        id: "su".into(),
        lane: LaneId::Stack(None),
    })];
    assert_eq!(
        id_map.parse("su", &TestChanges(changed_paths_fn))?,
        expected,
    );
    let expected = [CliId::Branch(BranchId {
        name: "supersubstring".into(),
        id: "up".into(),
        lane: LaneId::Stack(None),
    })];
    assert_eq!(
        id_map.parse("supersubstring", &TestChanges(changed_paths_fn))?,
        expected,
        "'su' would collide with substring, so 'up' is chosen"
    );
    Ok(())
}

#[test]
fn non_commit_ids_do_not_collide() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("h0", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,2", "+1,2")),
            ..hunk("uncommitted1.txt")
        },
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-3,2", "+3,2")),
            ..hunk("uncommitted1.txt")
        },
        hunk("uncommitted2.txt"),
    ];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 1
branches: [ h0 ]
uncommitted_files: [ kv, ro ]
uncommitted_hunks: [ kv:e, ro:e#0-2, ro:e#1-2 ]
stacks: [ g0 ]


"#]]
    );
    snapbox::assert_data_eq!(
        id_map.all_ids().to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0202020202020202020202020202020202020202),
            change_id: None,
        },
        id: "0",
    },
    Stack {
        id: "g0",
        stack_id: 00000000-0000-0000-0000-000000000001,
    },
    Branch(
        BranchId {
            name: "h0",
            id: "h0",
            lane: Stack(
                Some(
                    00000000-0000-0000-0000-000000000001,
                ),
            ),
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kv",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kv:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "uncommitted2.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kv:e",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kv:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "uncommitted2.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:e#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,2", "+1,2"),
                        ),
                        path: "uncommitted1.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [
                    IdAndHunk {
                        id: "ro:e#1-2",
                        hunk: SingleHunk {
                            hunk_header: Some(
                                HunkHeader("-3,2", "+3,2"),
                            ),
                            path: "uncommitted1.txt",
                            diff: None,
                        },
                        tree_status: Addition,
                    },
                ],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:e#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:e#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,2", "+1,2"),
                        ),
                        path: "uncommitted1.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:e#1-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:e#1-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-3,2", "+3,2"),
                        ),
                        path: "uncommitted1.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn hunk_ids_include_their_file_id() -> anyhow::Result<()> {
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,2", "+1,2")),
            ..hunk("uncommitted.txt")
        },
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-3,2", "+3,2")),
            ..hunk("uncommitted.txt")
        },
    ];
    let id_map = IdMap::new(
        Vec::new(),
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let uncommitted_file = id_map
        .uncommitted_files
        .values()
        .next()
        .expect("the map contains the uncommitted file");
    let hunk_ids = uncommitted_file.hunks().map(|hunk| hunk.id.as_str());
    assert_eq!(
        Vec::from(hunk_ids),
        ["ln:e#0-2", "ln:e#1-2"],
        "hunk IDs include their file ID"
    );
    Ok(())
}

#[test]
fn only_the_named_uncommitted_files_are_diffed() -> anyhow::Result<()> {
    let paths = ["dir/a.txt", "dir/b.txt", "other.txt"];
    let diffed = Arc::new(Mutex::new(Vec::new()));
    let id_map = IdMap::new(
        Vec::new(),
        vec![SourceChanges {
            source: ChangeSourceId::Head,
            changes: paths.map(tree_change_addition).into(),
            diff_hunks: {
                let diffed = diffed.clone();
                Arc::new(move |change| {
                    (diffed.lock().expect("no test panicked")).push(change.path.to_string());
                    NonEmpty::new(hunk(&change.path.to_string()))
                })
            },
        }],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    let no_commits = TestChanges(|_, _| bail!("no commit is read"));
    let diffed_by = |name: &str| -> anyhow::Result<_> {
        let ids = id_map.parse(name, &no_commits)?;
        assert_eq!(ids.len(), 1, "{name} names one selection");
        Ok(std::mem::take(
            &mut *diffed.lock().expect("no test panicked"),
        ))
    };
    assert_eq!(diffed_by("@")?, [""; 0], "the area is no particular file");
    assert_eq!(diffed_by("dir/b.txt")?, ["dir/b.txt"], "one file is named");
    assert_eq!(
        diffed_by("dir/")?,
        ["dir/a.txt"],
        "the other file in there was diffed already"
    );

    id_map.diff_uncommitted_files();
    assert_eq!(
        Arc::strong_count(&diffed),
        1,
        "what diffs the files is dropped with the last one, which ends its filter processes"
    );
    Ok(())
}

#[test]
fn ids_are_case_sensitive() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("h0", [id(10)], Some(id(9)), [])])];
    let hunks = vec![hunk("uncommitted.txt")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(10) && parent_id == Some(id(9)) {
            vec![tree_change_addition("committed.txt")]
        } else {
            bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 1
branches: [ h0 ]
uncommitted_files: [ ln ]
uncommitted_hunks: [ ln:e ]


"#]]
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("0a", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a),
            change_id: None,
        },
        id: "0",
    },
]

"#]]
    );
    assert_eq!(
        id_map.parse("0A", &TestChanges(changed_paths_fn))?,
        [],
        "the case matters for commits"
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("h0", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    Branch(
        BranchId {
            name: "h0",
            id: "h0",
            lane: Stack(
                None,
            ),
        },
    ),
]

"#]]
    );
    assert_eq!(
        id_map.parse("H0", &TestChanges(changed_paths_fn))?,
        [],
        "the case matters for branches"
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("ln", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ln",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ln:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "uncommitted.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );
    assert_eq!(
        id_map.parse("LN", &TestChanges(changed_paths_fn))?,
        [],
        "the case matters for uncommitted files"
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("0a:zt", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    CommittedFile {
        committed_file: CommittedFileId {
            commit_id: Sha1(0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a),
            path: "committed.txt",
            change_id: None,
        },
        id: "0:z",
    },
]

"#]]
    );
    assert_eq!(
        id_map.parse("0a:ZT", &TestChanges(changed_paths_fn))?,
        [],
        "the case matters for committed files"
    );

    Ok(())
}

#[test]
fn uncommitted_files_disambiguate_between_themselves() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("foo", [id(1)], None, [])])];
    let hunks = vec![hunk("foo23"), hunk("foo242")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(1) && parent_id.is_none() {
            vec![]
        } else {
            bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };

    // Ambiguous ID returns every possible match
    snapbox::assert_data_eq!(
        id_map
            .parse("kp", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kpo",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kpo:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "foo242",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kpr",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kpr:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "foo23",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("kpo", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kpo",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kpo:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "foo242",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );
    snapbox::assert_data_eq!(
        id_map
            .parse("kpr", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kpr",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kpr:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "foo23",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

/// The same path dirty in several checkouts gets one distinct ID per checkout,
/// formatted exactly like any other uncommitted file ID.
///
/// This is what the source mixed into [`super::create_reverse_hex_id`] buys: without
/// it all three would hash alike and two of them would be unreachable.
#[test]
fn same_path_in_several_sources_gets_distinct_ids() -> anyhow::Result<()> {
    let id_map = IdMap::new(
        Vec::new(),
        vec![
            source_changes(ChangeSourceId::Head, vec![hunk("file")]),
            source_changes(ChangeSourceId::Worktree("wt-a".into()), vec![hunk("file")]),
            source_changes(ChangeSourceId::Worktree("wt-b".into()), vec![hunk("file")]),
        ],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    let ids: Vec<_> = id_map
        .uncommitted_files
        .values()
        .map(|file| (file.short_id.clone(), file.source.clone()))
        .collect();

    // Three IDs, none of them carrying a collision index: the source separates
    // them by hash, so no `#N` disambiguation is needed.
    snapbox::assert_data_eq!(
        ids.to_debug(),
        snapbox::str![[r#"
[
    (
        "pw",
        Worktree(
            "wt-b",
        ),
    ),
    (
        "qs",
        Head,
    ),
    (
        "rp",
        Worktree(
            "wt-a",
        ),
    ),
]

"#]]
    );

    Ok(())
}

/// A linked worktree's name resolves to the top segment of its lane, which scopes a
/// filename to its own checkout the way `@` does for the main worktree.
#[test]
fn worktree_container_id() -> anyhow::Result<()> {
    let id_map = IdMap::new(
        Vec::new(),
        vec![
            source_changes(ChangeSourceId::Head, vec![hunk("file")]),
            source_changes(ChangeSourceId::Worktree("wt-a".into()), vec![hunk("file")]),
            // A worktree without changes still gets a lane, so it can be listed.
            source_changes(ChangeSourceId::Worktree("wt-b".into()), Vec::new()),
        ],
        gix::hashtable::HashMap::default(),
        vec![
            worktree("wt-a", [segment("wt-a", [], None, [])]),
            worktree("wt-b", [segment("wt-b", [], None, [])]),
        ],
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let by_name = id_map.parse("wt-a", &TestChanges(changed_paths_fn))?;
    snapbox::assert_data_eq!(
        by_name.to_debug(),
        snapbox::str![[r#"
[
    Branch(
        BranchId {
            name: "wt-a",
            id: "wt",
            lane: Worktree(
                "wt-a",
            ),
        },
    ),
]

"#]]
    );

    // The short ID resolves to the same worktree.
    let short_id = by_name[0].to_short_string();
    let by_id = id_map.parse(&short_id, &TestChanges(changed_paths_fn))?;
    assert_eq!(by_id, by_name, "name and short ID name the same worktree");

    let one_char_prefix = short_id
        .chars()
        .next()
        .expect("worktree short IDs are non-empty")
        .to_string();
    assert!(
        id_map
            .parse(&one_char_prefix, &TestChanges(changed_paths_fn))?
            .is_empty(),
        "worktree short IDs require an exact match"
    );

    // `<worktree>:<path>` disambiguates a path that is dirty in several checkouts.
    let scoped = id_map.parse("wt-a:file", &TestChanges(changed_paths_fn))?;
    assert_eq!(scoped.len(), 1, "scoped to one checkout");
    let CliId::UncommittedHunkOrFile(scoped) = &scoped[0] else {
        bail!("expected an uncommitted file, got {scoped:?}");
    };
    assert_eq!(
        *scoped.source(),
        ChangeSourceId::Worktree("wt-a".into()),
        "the scoped match comes from the named checkout"
    );

    // The container expands to every file in that checkout, which is what
    // `but commit <worktree>` commits.
    let expanded = id_map.uncommitted_files_in(&ChangeSourceId::Worktree("wt-a".into()));
    assert_eq!(expanded.len(), 1, "only the one dirty file lives in wt-a");
    assert_eq!(
        expanded[0].path(),
        "file",
        "expansion yields that checkout's own file"
    );
    assert!(
        id_map
            .uncommitted_files_in(&ChangeSourceId::Worktree("wt-b".into()))
            .is_empty(),
        "a clean worktree expands to nothing"
    );

    Ok(())
}

/// `<worktree>:@` names that worktree's uncommitted area, the way `@` names the
/// main worktree's, and is distinct from the worktree's top branch itself.
#[test]
fn worktree_uncommitted_area_id() -> anyhow::Result<()> {
    let id_map = IdMap::new(
        Vec::new(),
        vec![
            source_changes(ChangeSourceId::Head, vec![hunk("file")]),
            source_changes(ChangeSourceId::Worktree("wt-a".into()), vec![hunk("file")]),
        ],
        gix::hashtable::HashMap::default(),
        vec![worktree("wt-a", [segment("wt-a", [], None, [])])],
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let by_short_id = id_map.parse("wt:@", &TestChanges(changed_paths_fn))?;
    snapbox::assert_data_eq!(
        by_short_id.to_debug(),
        snapbox::str![[r#"
[
    UncommittedArea {
        id: "wt:@",
        source: Worktree(
            "wt-a",
        ),
    },
]

"#]]
    );

    // The full name reaches the same area, so a printed `<name>:@` hint resolves.
    let by_name = id_map.parse("wt-a:@", &TestChanges(changed_paths_fn))?;
    assert_eq!(by_name, by_short_id, "name and short ID name the same area");

    // The rendered ID round-trips, which is what makes it copy-pasteable from `but status`.
    let round_tripped = id_map.parse(
        &by_short_id[0].to_short_string(),
        &TestChanges(changed_paths_fn),
    )?;
    assert_eq!(round_tripped, by_short_id, "the printed ID resolves back");

    // The top branch and its area are different entities, not two spellings of one.
    let reference = id_map.parse("wt", &TestChanges(changed_paths_fn))?;
    assert_ne!(
        reference, by_short_id,
        "the lane and its uncommitted area are distinct IDs"
    );
    assert_eq!(
        by_short_id[0].uncommitted_area(),
        Some(ChangeSourceId::Worktree("wt-a".into())),
        "the area names its own worktree"
    );
    assert_eq!(
        reference[0].uncommitted_area(),
        None,
        "the top branch holds no changes"
    );

    // `@` alone stays the main worktree's area and never reaches into a linked one.
    let main = id_map.parse(UNCOMMITTED, &TestChanges(changed_paths_fn))?;
    assert_eq!(
        main[0].uncommitted_area(),
        Some(ChangeSourceId::Head),
        "the bare sentinel is still the main worktree"
    );

    Ok(())
}

/// Stack branches and worktree branches draw from the same name-derived short-ID namespace.
#[test]
fn branch_and_worktree_short_ids_do_not_collide() -> anyhow::Result<()> {
    let id_map = IdMap::new(
        vec![stack([segment("work-branch", [], None, [])])],
        vec![source_changes(
            ChangeSourceId::Worktree("worktree-01".into()),
            Vec::new(),
        )],
        gix::hashtable::HashMap::default(),
        vec![worktree(
            "worktree-01",
            [segment("worktree-01", [], None, [])],
        )],
        3,
        Some(ChangeSourceId::Head),
    )?;

    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 0
branches: [ or, wo ]
worktrees: [ or worktree-01 ]


"#]]
    );

    Ok(())
}

/// Generated IDs for named and anonymous segments remain reserved when worktree branch IDs are
/// allocated later, while retaining their distinct CLI ID kinds.
#[test]
fn generated_segment_ids_do_not_collide_with_worktree_names() -> anyhow::Result<()> {
    let mut anonymous_segment = segment("unused", [], None, []);
    anonymous_segment.ref_info = None;
    let id_map = IdMap::new(
        vec![stack([segment("ab", [], None, []), anonymous_segment])],
        vec![
            source_changes(ChangeSourceId::Worktree("g0-worktree".into()), Vec::new()),
            source_changes(ChangeSourceId::Worktree("h0-worktree".into()), Vec::new()),
        ],
        gix::hashtable::HashMap::default(),
        vec![
            worktree("g0-worktree", [segment("g0-worktree", [], None, [])]),
            worktree(
                "h0-worktree",
                [
                    segment("h0-worktree", [], None, []),
                    segment("lower", [], None, []),
                ],
            ),
        ],
        3,
        Some(ChangeSourceId::Head),
    )?;

    let branch_ids: Vec<_> = id_map
        .stacks()
        .iter()
        .flat_map(|stack| &stack.segments)
        .map(|segment| segment.short_id.clone())
        .collect();
    assert_eq!(
        branch_ids,
        ["g0", "h0"],
        "the named fallback and anonymous segment use generated IDs"
    );
    let worktree_ids: Vec<_> = id_map
        .worktree_lanes()
        .flat_map(|lane| &lane.segments)
        .map(|segment| segment.short_id.as_str())
        .collect();
    assert_eq!(
        worktree_ids.len(),
        3,
        "every worktree segment has an ID: two tops and one lower segment"
    );
    for branch_id in &branch_ids {
        assert!(
            !worktree_ids.contains(&branch_id.as_str()),
            "generated branch ID {branch_id} remains reserved"
        );
    }

    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    let segment_ids = branch_ids
        .iter()
        .map(|id| id_map.parse(id, &TestChanges(changed_paths_fn)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    assert_eq!(
        segment_ids
            .iter()
            .flatten()
            .filter(|id| matches!(id, CliId::Branch(_)))
            .count(),
        1,
        "named segment resolves as branch"
    );
    assert_eq!(
        segment_ids
            .iter()
            .flatten()
            .filter(|id| matches!(id, CliId::AnonymousSegment(_)))
            .count(),
        1,
        "anonymous segment resolves as its own CLI ID kind"
    );

    for lane in id_map.worktree_lanes() {
        for segment in &lane.segments {
            assert_eq!(
                id_map.parse(&segment.short_id, &TestChanges(changed_paths_fn))?,
                [CliId::Branch(BranchId {
                    name: segment.branch_name().expect("named").to_string(),
                    id: segment.short_id.clone(),
                    lane: lane.lane.clone(),
                })],
                "each displayed worktree segment ID resolves to a branch on its worktree's lane"
            );
        }
        let area = id_map.parse(
            &format!("{}:{UNCOMMITTED}", lane.segments[0].short_id),
            &TestChanges(changed_paths_fn),
        )?;
        assert_eq!(
            area,
            [lane.uncommitted_id().expect("a worktree lane")],
            "each worktree's `<top>:@` resolves to its uncommitted area"
        );
    }
    let lower = id_map.parse("lower", &TestChanges(changed_paths_fn))?;
    assert_eq!(
        lower,
        [CliId::Branch(BranchId {
            name: "lower".to_string(),
            id: lower[0].to_short_string(),
            lane: LaneId::Worktree("h0-worktree".into()),
        })],
        "a lower worktree segment is a branch on that worktree's lane"
    );

    Ok(())
}

/// `@` names the main worktree, so `@:<path>` must not reach into a linked
/// worktree that happens to have the same path dirty.
#[test]
fn at_scopes_filenames_to_the_main_worktree() -> anyhow::Result<()> {
    let id_map = IdMap::new(
        Vec::new(),
        vec![
            source_changes(ChangeSourceId::Head, vec![hunk("file")]),
            source_changes(ChangeSourceId::Worktree("wt-a".into()), vec![hunk("file")]),
        ],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    assert_eq!(
        id_map.parse("@", &TestChanges(changed_paths_fn))?,
        [CliId::UncommittedArea {
            id: "@".into(),
            source: ChangeSourceId::Head,
        }],
        "bare @ names the main worktree's whole uncommitted area"
    );

    let scoped = id_map.parse("@:file", &TestChanges(changed_paths_fn))?;
    assert_eq!(scoped.len(), 1, "`@` only ever matches the main worktree");
    let CliId::UncommittedHunkOrFile(scoped) = &scoped[0] else {
        bail!("expected an uncommitted file, got {scoped:?}");
    };
    assert_eq!(
        *scoped.source(),
        ChangeSourceId::Head,
        "`@` scoping keeps the main worktree's copy"
    );

    assert_eq!(
        id_map.parse("file", &TestChanges(changed_paths_fn))?,
        id_map.parse("@:file", &TestChanges(changed_paths_fn))?,
        "a bare path names the file in the checkout the map was built for"
    );

    Ok(())
}

/// Branch names and short IDs can be prefixes of the reverse hex IDs of file paths for uncommitted
/// files.
///
/// The current solution to this is to only match against uncommitted file short IDs if there are no
/// other matches. So even on overlapping prefixes, we can still match out a branch short ID.
///
/// This needs to be extended further or reconsidered once commits can be matched via change ID, as
/// change IDs do not provide the convenience of being hexadecimal.
#[test]
fn uncommitted_files_disambiguate_with_branch() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("qsy", [id(1)], None, [])])];
    let hunks = vec![hunk("file")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(1) && parent_id.is_none() {
            vec![]
        } else {
            bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };

    // Only the branch is returned when querying by short ID
    snapbox::assert_data_eq!(
        id_map
            .parse("qs", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    Branch(
        BranchId {
            name: "qsy",
            id: "qs",
            lane: Stack(
                None,
            ),
        },
    ),
]

"#]]
    );

    // Still only the branch when querying by full name
    snapbox::assert_data_eq!(
        id_map
            .parse("qsy", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    Branch(
        BranchId {
            name: "qsy",
            id: "qs",
            lane: Stack(
                None,
            ),
        },
    ),
]

"#]]
    );

    // More characters must be specified to get the file
    snapbox::assert_data_eq!(
        id_map
            .parse("qsyn", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "qsy",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "qsy:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "file",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn longer_id_is_ok() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("foo", [id(1)], None, [])])];
    let hunks = vec![hunk("foo23")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(1) && parent_id.is_none() {
            vec![]
        } else {
            bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };

    // "kp" would be sufficient (see the "id" field in the output), but "kpr" works too
    snapbox::assert_data_eq!(
        id_map
            .parse("kpr", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kp",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kp:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "foo23",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn reverse_hex_filename_is_its_own_id() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("foo", [id(1)], None, [])])];
    let hunks = vec![hunk("klmxyz")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(1) && parent_id.is_none() {
            vec![]
        } else {
            bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };

    // "klmxyz" does not have an autogenerated ID
    snapbox::assert_data_eq!(
        id_map
            .parse("kl", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "kl",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "kl:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "klmxyz",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn branch_and_file_by_name() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("foo", [id(1)], None, [])])];
    let hunks = vec![hunk("foo")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(1) && parent_id.is_none() {
            vec![]
        } else {
            bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };

    // Both branches and uncommitted, uncommitted files match by name, and none
    // have priority over the other (i.e. if there is both a branch and a file
    // that matches, the result is ambiguous).
    snapbox::assert_data_eq!(
        id_map
            .parse("foo", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    Branch(
        BranchId {
            name: "foo",
            id: "fo",
            lane: Stack(
                None,
            ),
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "zo",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "zo:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "foo",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn colon_uncommitted_filename() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("gggg", [id(2)], None, [])])
    }];
    let hunks = vec![hunk("uncommitted"), hunk("assigned")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    // Short branch works
    snapbox::assert_data_eq!(
        id_map
            .parse("gg@{stack}:assigned", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "nv",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "nv:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "assigned",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    // Long branch works
    snapbox::assert_data_eq!(
        id_map
            .parse("gggg@{stack}:assigned", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "nv",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "nv:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "assigned",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    // Uncommitted works
    snapbox::assert_data_eq!(
        id_map
            .parse("@:uncommitted", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "pv",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "pv:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "uncommitted",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn uncommitted_path() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("foo", [id(1)], None, [])])];
    let hunks = vec![hunk("prefixx"), hunk("prefix/a"), hunk("prefix/b")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    // Returns one ID with all hunk assignments
    snapbox::assert_data_eq!(
        id_map
            .parse("prefix/", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    PathPrefix {
        id: "prefix/",
        files: NonEmpty {
            head: UncommittedHunkOrFile {
                id: "yz",
                hunks: NonEmpty {
                    head: IdAndHunk {
                        id: "yz:e",
                        hunk: SingleHunk {
                            hunk_header: None,
                            path: "prefix/a",
                            diff: None,
                        },
                        tree_status: Addition,
                    },
                    tail: [],
                },
                is_entire_file: true,
                source: Head,
            },
            tail: [
                UncommittedHunkOrFile {
                    id: "uo",
                    hunks: NonEmpty {
                        head: IdAndHunk {
                            id: "uo:e",
                            hunk: SingleHunk {
                                hunk_header: None,
                                path: "prefix/b",
                                diff: None,
                            },
                            tree_status: Addition,
                        },
                        tail: [],
                    },
                    is_entire_file: true,
                    source: Head,
                },
            ],
        },
        source: Head,
    },
]

"#]]
    );

    // If nothing matches, returns no ID
    snapbox::assert_data_eq!(
        id_map
            .parse("doesnotmatch/", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[]

"#]]
    );

    Ok(())
}

/// This test represents a bad state: This shouldn't really happened, but if it does we don't want
/// to just lose changes.
///
/// See [super::FileInfo::changes] for details on this situation.
#[test]
fn duplicate_tree_changes_for_committed_files_are_coalesced_for_short_id_assignment()
-> anyhow::Result<()> {
    let first = tree_change_addition("file.txt");
    let second = but_core::TreeChange {
        path: BString::from("file.txt"),
        status: but_core::TreeStatus::Deletion {
            previous_state: first.status.state().unwrap(),
        },
    };

    let changes = super::short_ids_from_tree_changes(vec![first, second])?;

    assert_eq!(
        changes.len(),
        1,
        "duplicate path/commit tree change goes into single bucket"
    );

    assert_eq!(
        changes[0].0.len(),
        2,
        "both tree changes are individually represented"
    );
    assert!(
        matches!(
            changes[0].0[0].status,
            but_core::TreeStatus::Addition { .. }
        ),
        "first tree change is retained"
    );
    assert!(
        matches!(
            changes[0].0[1].status,
            but_core::TreeStatus::Deletion { .. }
        ),
        "second tree change is retained"
    );
    Ok(())
}

#[test]
fn committed_files_are_deduplicated_by_commit_oid_path() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("branch", [id(2)], Some(id(1)), [])])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    // Simulate a changed_paths function that returns the same file twice
    // (which could happen due to a bug in the caller or data source)
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(2) && parent_id == Some(id(1)) {
            vec![
                tree_change_addition("file.txt"),
                tree_change_addition("file.txt"), // Duplicate!
                tree_change_addition("other.txt"),
            ]
        } else {
            anyhow::bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };

    // Verify we can look up both files both by ID and filename
    assert!(id_map.parse("02:uv", &TestChanges(changed_paths_fn))?.len() == 1);
    assert!(id_map.parse("02:xw", &TestChanges(changed_paths_fn))?.len() == 1);
    assert!(
        id_map
            .parse("02:file.txt", &TestChanges(changed_paths_fn))?
            .len()
            == 1
    );
    assert!(
        id_map
            .parse("02:other.txt", &TestChanges(changed_paths_fn))?
            .len()
            == 1
    );

    Ok(())
}

#[test]
fn committed_file_can_be_referenced_by_either_change_id_or_commit_id() {
    let id = id(1);
    let stacks = vec![stack([segment("branch", [id], None, [])])];
    let commit_id_to_change_id: gix::hashtable::HashMap<gix::ObjectId, ChangeId> = [
        (id, ChangeId::from_bytes("sv".as_bytes())), // swstzzzz...
    ]
    .into_iter()
    .collect();
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        commit_id_to_change_id,
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )
    .unwrap();

    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        if commit_id == id {
            Ok(vec![
                tree_change_addition("file.txt"),
                tree_change_addition("other_file.txt"),
            ])
        } else {
            anyhow::bail!("unexpected IDs {commit_id} {parent_id:?}");
        }
    };

    assert_data_eq!(
        id_map
            .parse("0:u", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    CommittedFile {
        committed_file: CommittedFileId {
            commit_id: Sha1(0101010101010101010101010101010101010101),
            path: "file.txt",
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "s:u",
    },
]

"#]]
    );
    assert_data_eq!(
        id_map
            .parse("s:u", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    CommittedFile {
        committed_file: CommittedFileId {
            commit_id: Sha1(0101010101010101010101010101010101010101),
            path: "file.txt",
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "s:u",
    },
]

"#]]
    );
}

#[test]
fn short_uncommitted_files_are_properly_reverse_hexed() -> anyhow::Result<()> {
    let stacks = vec![stack([segment("foo", [id(1)], None, [])])];
    let hunks = vec![hunk("k"), hunk("kl"), hunk("klm")];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        Ok(if commit_id == id(1) && parent_id.is_none() {
            vec![]
        } else {
            bail!("unexpected IDs {commit_id} {parent_id:?}");
        })
    };

    snapbox::assert_data_eq!(
        id_map
            .parse("k", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ky",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ky:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "k",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("kl", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "klx",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "klx:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "kl",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("klm", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "klml",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "klml:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "klm",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: true,
            source: Head,
        },
    ),
]

"#]]
    );
    Ok(())
}

#[test]
fn uncommitted_hunks_by_numeric_index() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("foo", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,2", "+1,2")),
            ..hunk("uncommitted1.txt")
        },
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-3,2", "+3,2")),
            ..hunk("uncommitted1.txt")
        },
        hunk("uncommitted2.txt"),
    ];
    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    snapbox::assert_data_eq!(
        id_map
            .parse("uncommitted1.txt:#0", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:e#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:e#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,2", "+1,2"),
                        ),
                        path: "uncommitted1.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
    );
    // Short IDs for the filename part also work; should return exactly the same as above
    snapbox::assert_data_eq!(
        id_map
            .parse("ro:#0", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:e#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:e#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,2", "+1,2"),
                        ),
                        path: "uncommitted1.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
    );
    // Files can also be accessed through @.
    snapbox::assert_data_eq!(
        id_map
            .parse("@:uncommitted1.txt:#0", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:e#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:e#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,2", "+1,2"),
                        ),
                        path: "uncommitted1.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn uncommitted_hunks_by_id() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("foo", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,6", "+1,7")),
            diff: Some(BString::new(
                "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        // Same context lines as first hunk, but different diff
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-23,6", "+24,7")),
            diff: Some(BString::new(
                "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+there\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        // Same diff as first hunk, but different context lines
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-60,6", "+62,7")),
            diff: Some(BString::new(
                "@@ -60,6 +62,7 @@\n 46\n 47\n 48\n+hello\n 49\n 50\n 51\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        hunk("hunk_without_diff.txt"),
    ];

    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:3", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:3",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:3",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,6", "+1,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:f", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:f",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:f",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-23,6", "+24,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+there\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:1", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:1",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:1",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-60,6", "+62,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -60,6 +62,7 @@\n 46\n 47\n 48\n+hello\n 49\n 50\n 51\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    // Hunk without diff gets an identifier from the empty-content prefix.
    snapbox::assert_data_eq!(
        id_map
            .parse("hunk_without_diff.txt:e", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "wp:e",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "wp:e",
                    hunk: SingleHunk {
                        hunk_header: None,
                        path: "hunk_without_diff.txt",
                        diff: None,
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
    );

    Ok(())
}

#[test]
fn uncommitted_hunks_by_id_increase_id_length_as_necessary() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("foo", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,6", "+1,7")),
            diff: Some(BString::new(
                "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-23,6", "+24,7")),
            diff: Some(BString::new(
                "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+hellooo\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
    ];

    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:78", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:78",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:78",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,6", "+1,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:79", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:79",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:79",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-23,6", "+24,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+hellooo\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    Ok(())
}

/// If there are two hunks with IDs that have common leading characters, the short ID is lengthened
/// to disambiguate. If one of the hunks is subsequently committed, discarded or changed s.t. it no
/// longer clashes with the prefix of the other hunk, that other hunk's short ID is shortened to the
/// minimum necessary for uniqueness.
///
/// Because of this property, it's important that we can match the hunk by _any prefix_ of its full
/// ID. That way, if a short hunk ID is shortened, the longer version still works as a reference.
/// It's just as unique (sometimes more so) as any prefix of it, so there's no reason it wouldn't
/// work.
#[test]
fn uncommitted_hunks_overspecifying_id_prefix() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("foo", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![but_core::SingleHunk {
        hunk_header: Some(hunk_header("-1,6", "+1,7")),
        diff: Some(BString::new(
            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n"
                .as_bytes()
                .to_vec(),
        )),
        ..hunk("uncommitted1.txt")
    }];

    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:78", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:7",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:7",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,6", "+1,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    Ok(())
}

/// Same reasoning as [`uncommitted_hunks_can_be_referenced_by_longer_prefix_than_short_id`], but
/// including collision disambiguation.
#[test]
fn uncommitted_hunks_overspecifying_id_prefix_with_collision_disambiguation() -> anyhow::Result<()>
{
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("foo", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,6", "+1,7")),
            diff: Some(BString::new(
                "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        // Same context lines as first hunk, but different diff
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-23,6", "+24,7")),
            diff: Some(BString::new(
                "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
    ];

    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:3eeb#0-2", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:3#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:3#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,6", "+1,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn underspecifying_hunk_ids() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("foo", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,6", "+1,7")),
            diff: Some(BString::new(
                "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-23,6", "+24,7")),
            diff: Some(BString::new(
                "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+hellooo\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-33,6", "+35,7")),
            diff: Some(BString::new(
                "@@ -33,6 +35,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
    ];

    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    // Underspecifying with just first character finds all hunks
    snapbox::assert_data_eq!(
        id_map
            .parse("ro:7", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:78#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:78#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,6", "+1,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:79",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:79",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-23,6", "+24,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+hellooo\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:78#1-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:78#1-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-33,6", "+35,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -33,6 +35,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    // Underspecifying with collision index only finds hunk with precisely matching collision index.
    snapbox::assert_data_eq!(
        id_map
            .parse("ro:7#0-2", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:78#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:78#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,6", "+1,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hellooooo\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    // An entirely empty prefix matches nothing
    snapbox::assert_data_eq!(
        id_map
            .parse("ro:", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[]

"#]]
    );

    // Omitting only specifying collision index matches nothing - we don't allow omitting the prefix
    // unless you are explicitly indexing into the file's hunks
    snapbox::assert_data_eq!(
        id_map
            .parse("ro:#0-2", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[]

"#]]
    );

    Ok(())
}

#[test]
fn uncommitted_hunks_by_id_collision_handling() -> anyhow::Result<()> {
    let stacks = vec![Stack {
        id: Some(StackId::from_number_for_testing(1)),
        ..stack([segment("foo", [id(2)], Some(id(1)), [])])
    }];
    let hunks = vec![
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-1,6", "+1,7")),
            diff: Some(BString::new(
                "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
        but_core::SingleHunk {
            hunk_header: Some(hunk_header("-23,6", "+24,7")),
            diff: Some(BString::new(
                "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n"
                    .as_bytes()
                    .to_vec(),
            )),
            ..hunk("uncommitted1.txt")
        },
    ];

    let id_map = IdMap::new(
        stacks,
        vec![source_changes(ChangeSourceId::Head, hunks)],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:3#0-2", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:3#0-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:3#0-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-1,6", "+1,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("ro:3#1-2", &TestChanges(changed_paths_fn))?
            .to_debug(),
        snapbox::str![[r#"
[
    UncommittedHunkOrFile(
        UncommittedHunkOrFile {
            id: "ro:3#1-2",
            hunks: NonEmpty {
                head: IdAndHunk {
                    id: "ro:3#1-2",
                    hunk: SingleHunk {
                        hunk_header: Some(
                            HunkHeader("-23,6", "+24,7"),
                        ),
                        path: "uncommitted1.txt",
                        diff: Some(
                            "@@ -23,6 +24,7 @@\n 1\n 2\n 3\n+hello\n 4\n 5\n 6\n",
                        ),
                    },
                    tree_status: Addition,
                },
                tail: [],
            },
            is_entire_file: false,
            source: Head,
        },
    ),
]

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn commit_matches_are_deduplicated_by_commit_oid() -> anyhow::Result<()> {
    let commit_id = id(2);
    let stacks = vec![stack([segment(
        "branch",
        [commit_id],
        Some(id(1)),
        [commit_id],
    )])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let matches = id_map.parse("02", &TestChanges(changed_paths_fn))?;
    assert_eq!(matches.len(), 1);
    assert!(
        matches.iter().any(
            |m| matches!(m, CliId::Commit { commit: CommitId { commit_id: id, .. }, id: _ } if *id == commit_id)
        ),
        "same commit reachable through local and remote views should not be ambiguous"
    );

    Ok(())
}

#[test]
fn dedupe_does_not_hide_ambiguity_between_distinct_commits() -> anyhow::Result<()> {
    let id1 = hex_to_id("21aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let id2 = hex_to_id("21bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let stacks = vec![stack([segment("branch", [id1, id2], None, [])])];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let matches = id_map.parse("21", &TestChanges(changed_paths_fn))?;
    assert_eq!(
        matches.len(),
        2,
        "distinct commits sharing a prefix must remain ambiguous"
    );
    assert!(matches.iter().any(
        |m| matches!(m, CliId::Commit { commit: CommitId { commit_id, .. }, id: _ } if *commit_id == id1)
    ));
    assert!(matches.iter().any(
        |m| matches!(m, CliId::Commit { commit: CommitId { commit_id, .. }, id: _ } if *commit_id == id2)
    ));

    Ok(())
}

#[test]
fn dedupe_does_not_hide_ambiguity_between_branches_in_different_stacks() -> anyhow::Result<()> {
    let stacks = vec![
        Stack {
            id: Some(StackId::from_number_for_testing(1)),
            ..stack([segment("foo", [id(1)], None, [])])
        },
        Stack {
            id: Some(StackId::from_number_for_testing(2)),
            ..stack([segment("foo", [id(2)], None, [])])
        },
    ];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let matches = id_map.parse("foo", &TestChanges(changed_paths_fn))?;
    assert_eq!(
        matches.len(),
        2,
        "same branch name across different stacks must remain ambiguous"
    );
    assert!(
        matches
            .iter()
            .any(|m| matches!(m, CliId::Branch(branch) if branch.name == "foo" && branch.lane.stack_id() == Some(StackId::from_number_for_testing(1))))
    );
    assert!(
        matches
            .iter()
            .any(|m| matches!(m, CliId::Branch(branch) if branch.name == "foo" && branch.lane.stack_id() == Some(StackId::from_number_for_testing(2))))
    );

    Ok(())
}

#[test]
fn dedupe_treats_unmanaged_branches_with_same_name_as_the_same_branch() -> anyhow::Result<()> {
    let stacks = vec![
        stack([segment("foo", [id(1)], None, [])]),
        stack([segment("foo", [id(2)], None, [])]),
    ];
    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    let matches = id_map.parse("foo", &TestChanges(changed_paths_fn))?;
    assert!(
        matches!(
            matches.as_slice(),
            [CliId::Branch(branch)] if branch.name == "foo" && branch.lane.stack_id().is_none()
        ),
        "unmanaged branches with the same name have the same identity"
    );
    Ok(())
}

#[test]
fn find_commits_by_change_id() {
    let id1 = id(1);
    let id2 = id(2);
    let stacks = vec![stack([segment("not-important", [id1, id2], None, [])])];

    let commit_id_to_change_id: gix::hashtable::HashMap<gix::ObjectId, ChangeId> = [
        (id1, ChangeId::from_bytes("sv".as_bytes())), // swstzzzz...
        (id2, ChangeId::from_bytes("sx".as_bytes())), // swsrzzzz...
    ]
    .into_iter()
    .collect();

    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        commit_id_to_change_id,
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )
    .unwrap();
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 2
branches: [ no ]


"#]]
    );
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    // Should match both commits if we use a common prefix
    snapbox::assert_data_eq!(
        id_map
            .parse("sws", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0101010101010101010101010101010101010101),
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "01",
    },
    Commit {
        commit: CommitId {
            commit_id: Sha1(0202020202020202020202020202020202020202),
            change_id: Some(
                "swsrzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "02",
    },
]

"#]],
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("swst", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0101010101010101010101010101010101010101),
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "01",
    },
]

"#]],
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("swsr", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0202020202020202020202020202020202020202),
            change_id: Some(
                "swsrzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "02",
    },
]

"#]],
    )
}

#[test]
fn uncommitted_selector_is_not_shadowed_by_commit_change_id() -> anyhow::Result<()> {
    let changed_paths_fn = || {
        Box::new(
            |commit_id: gix::ObjectId,
             parent_id: Option<gix::ObjectId>|
             -> anyhow::Result<Vec<but_core::TreeChange>> {
                bail!("unexpected IDs {commit_id} {parent_id:?}");
            },
        )
    };

    // Discover the ID the file gets while no commit competes with it — the ID
    // an agent copies from `but diff` before committing.
    let commitless = IdMap::new(
        vec![stack([segment("not-important", [], None, [])])],
        vec![source_changes(
            ChangeSourceId::Head,
            vec![hunk("README.md")],
        )],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;
    let file_id = commitless
        .all_ids()
        .into_iter()
        .find_map(|cli_id| match cli_id {
            CliId::UncommittedHunkOrFile(uncommitted) => Some(uncommitted.id),
            _ => None,
        })
        .expect("one uncommitted file");

    // A commit is created whose random change ID starts with that file ID.
    let id1 = id(1);
    let colliding_change_id = ChangeId::from(BString::from(format!(
        "{file_id}{}",
        "z".repeat(32 - file_id.len())
    )));
    let commit_id_to_change_id: gix::hashtable::HashMap<gix::ObjectId, ChangeId> =
        [(id1, colliding_change_id)].into_iter().collect();
    let id_map = IdMap::new(
        vec![stack([segment("not-important", [id1], None, [])])],
        vec![source_changes(
            ChangeSourceId::Head,
            vec![hunk("README.md")],
        )],
        commit_id_to_change_id,
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    // In the full namespace the commit shadows the previously issued file ID.
    let full = id_map.parse(&file_id, &TestChanges(changed_paths_fn()))?;
    assert!(
        matches!(full.as_slice(), [CliId::Commit { .. }]),
        "the commit change ID shadows the file ID in the full namespace: {full:?}"
    );

    // Scoped to uncommitted files, the same selector still finds the file.
    let scoped = id_map.parse_uncommitted(&file_id, &TestChanges(changed_paths_fn()))?;
    match scoped.as_slice() {
        [CliId::UncommittedHunkOrFile(uncommitted)] => {
            assert_eq!(
                uncommitted.path(),
                "README.md",
                "the selector resolves to the file it was issued for"
            );
        }
        other => panic!("expected the uncommitted file, got {other:?}"),
    }

    // Hunk selectors under the file keep working too.
    let hunk =
        id_map.parse_uncommitted(&format!("{file_id}:e"), &TestChanges(changed_paths_fn()))?;
    assert!(
        matches!(hunk.as_slice(), [CliId::UncommittedHunkOrFile(_)]),
        "hunk selector resolves in the scoped namespace: {hunk:?}"
    );

    let tmp = tempfile::TempDir::new()?;
    let repo = gix::init(tmp.path())?;
    let resolved = CliIdArg(format!("{file_id}:e"))
        .try_resolve_uncommitted(&repo, &id_map)
        .expect("selector resolution succeeds")
        .expect("the issued hunk selector still resolves");
    assert_eq!(resolved.len(), 1, "exactly one hunk resolves");
    assert_eq!(resolved[0].path(), "README.md", "it is in the named file");

    let resolved = CliIdArg(format!("{file_id}:e"))
        .resolve_in_workspace(
            &repo,
            &id_map,
            crate::args::atoms::Purpose::Uncommitted,
            None,
        )
        .expect("a command requiring an uncommitted selector resolves the issued hunk");
    assert!(
        matches!(
            resolved,
            crate::args::atoms::ResolvedCliIdArg::UncommittedHunkOrFile(_)
        ),
        "the shared uncommitted-purpose resolver keeps the issued hunk"
    );

    Ok(())
}

#[test]
fn a_file_literally_named_at_competes_with_the_uncommitted_area() -> anyhow::Result<()> {
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    let id_map = IdMap::new(
        vec![stack([segment("not-important", [], None, [])])],
        vec![source_changes(ChangeSourceId::Head, vec![hunk("@")])],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    // `@` names the whole area, so a dirty file of the same name must surface
    // as a competing match for the resolver to report - not silently win, the
    // same way a file named after a worktree competes with the worktree.
    let scoped = id_map.parse_uncommitted("@", &TestChanges(changed_paths_fn))?;
    match scoped.as_slice() {
        [
            CliId::UncommittedHunkOrFile(uncommitted),
            CliId::UncommittedArea {
                source: ChangeSourceId::Head,
                ..
            },
        ] => {
            assert_eq!(uncommitted.path(), "@", "the file is a match of its own");
        }
        other => panic!("expected the file named @ and the area sentinel, got {other:?}"),
    }
    Ok(())
}

#[test]
fn uncommitted_scope_does_not_prefix_match_a_branch_short_id() -> anyhow::Result<()> {
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    // File "foo242" gets reverse-hex ID "kpo…"; a branch literally named "kp"
    // takes short ID "kp", which the ID assigner deliberately allows to be a
    // prefix of the file's ID (branches win in the full namespace).
    let id_map = IdMap::new(
        vec![stack([segment("kp", [id(1)], None, [])])],
        vec![source_changes(ChangeSourceId::Head, vec![hunk("foo242")])],
        gix::hashtable::HashMap::default(),
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )?;

    let full = id_map.parse("kp", &TestChanges(changed_paths_fn))?;
    assert!(
        matches!(full.as_slice(), [CliId::Branch(..)]),
        "precondition: the full namespace resolves 'kp' to the branch: {full:?}"
    );

    // The scoped parser must NOT silently resolve the displayed branch ID to
    // the file by hex-prefix accident — an empty result lets callers produce
    // the targeted "is a branch" error via their full-namespace fallback.
    let scoped = id_map.parse_uncommitted("kp", &TestChanges(changed_paths_fn))?;
    assert_eq!(
        scoped,
        vec![],
        "a displayed branch ID never resolves to a file in the uncommitted scope"
    );

    // A longer prefix that no branch owns still resolves the file.
    let scoped = id_map.parse_uncommitted("kpo", &TestChanges(changed_paths_fn))?;
    assert!(
        matches!(scoped.as_slice(), [CliId::UncommittedHunkOrFile(_)]),
        "file prefixes beyond the branch ID keep resolving: {scoped:?}"
    );

    let tmp = tempfile::TempDir::new()?;
    let repo = gix::init(tmp.path())?;
    let resolved = CliIdArg("kp".to_owned())
        .resolve_in_workspace(
            &repo,
            &id_map,
            crate::args::atoms::Purpose::Uncommitted,
            None,
        )
        .expect("the full lookup should preserve a non-uncommitted match");
    assert!(
        matches!(resolved, crate::args::atoms::ResolvedCliIdArg::Branch(_)),
        "when the uncommitted-only lookup deliberately yields nothing, the full lookup \
         preserves the branch kind for the caller's targeted error: {resolved:?}"
    );
    Ok(())
}

#[test]
fn change_ids_are_disambiguated_on_collision() {
    let id1 = id(1);
    let id2 = id(2);
    let stacks = vec![stack([segment("not-important", [id1, id2], None, [])])];

    let commit_id_to_change_id: gix::hashtable::HashMap<gix::ObjectId, ChangeId> = [
        (id1, ChangeId::from_bytes("sv".as_bytes())), // swstzzzz...
        (id2, ChangeId::from_bytes("sv".as_bytes())), // swstzzzz...
    ]
    .into_iter()
    .collect();

    let id_map = IdMap::new(
        stacks,
        Vec::new(),
        commit_id_to_change_id,
        Default::default(),
        3,
        Some(ChangeSourceId::Head),
    )
    .unwrap();
    snapbox::assert_data_eq!(
        id_map.debug_state().to_debug(),
        snapbox::str![[r#"
workspace_and_remote_commits_count: 2
branches: [ no ]


"#]]
    );
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };

    // Should match both commits if we use a common prefix
    snapbox::assert_data_eq!(
        id_map
            .parse("sws", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0101010101010101010101010101010101010101),
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "01",
    },
    Commit {
        commit: CommitId {
            commit_id: Sha1(0202020202020202020202020202020202020202),
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "02",
    },
]

"#]],
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("s#0", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0101010101010101010101010101010101010101),
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "01",
    },
]

"#]],
    );

    snapbox::assert_data_eq!(
        id_map
            .parse("s#1", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(0202020202020202020202020202020202020202),
            change_id: Some(
                "swstzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
        },
        id: "02",
    },
]

"#]],
    )
}

/// Commits owned by a linked worktree share the commit and change-ID namespace with the
/// workspace stacks: they resolve by change ID and hex prefix like workspace commits, and
/// colliding prefixes on either side lengthen the IDs of both.
#[test]
fn worktree_commits_share_the_commit_namespace() -> anyhow::Result<()> {
    let changed_paths_fn = |commit_id: gix::ObjectId,
                            parent_id: Option<gix::ObjectId>|
     -> anyhow::Result<Vec<but_core::TreeChange>> {
        bail!("unexpected IDs {commit_id} {parent_id:?}");
    };
    // The hashes share the prefix "21", so neither commit may print it bare.
    let ws_commit = hex_to_id("21aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let wt_commit = hex_to_id("21bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let stacks = vec![stack([segment("branch", [ws_commit], None, [])])];
    let commit_id_to_change_id = [
        (ws_commit, ChangeId::from(BString::from(&b"swst"[..]))),
        (wt_commit, ChangeId::from(BString::from(&b"swsr"[..]))),
    ]
    .into_iter()
    .collect();
    // The worktree registers as a change source even when clean, which is what keys its
    // commits into the map.
    let sources = vec![source_changes(
        ChangeSourceId::Worktree("wt-a".into()),
        Vec::new(),
    )];
    let worktrees = vec![but_graph::workspace::WorktreeStack {
        name: BString::from("wt-a"),
        ref_name: Some("refs/heads/wt-a".try_into()?),
        head: wt_commit,
        base: None,
        segments: vec![segment("wt-a", [wt_commit], None, [])],
    }];
    let id_map = IdMap::new(
        stacks,
        sources,
        commit_id_to_change_id,
        worktrees,
        3,
        Some(ChangeSourceId::Head),
    )?;

    // The worktree commit resolves by its change ID, disambiguated against the
    // workspace commit's "swst".
    snapbox::assert_data_eq!(
        id_map
            .parse("swsr", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(21bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb),
            change_id: Some(
                "swsr",
            ),
        },
        id: "21b",
    },
]

"#]],
    );

    // The shared hex prefix is ambiguous across the two sets.
    assert_eq!(
        id_map
            .parse("21", &TestChanges(changed_paths_fn))
            .unwrap()
            .len(),
        2,
        "a hex prefix shared by a workspace and a worktree commit matches both"
    );

    // One more nybble singles out the workspace commit, whose short ID grew to match.
    snapbox::assert_data_eq!(
        id_map
            .parse("21a", &TestChanges(changed_paths_fn))
            .unwrap()
            .to_debug(),
        snapbox::str![[r#"
[
    Commit {
        commit: CommitId {
            commit_id: Sha1(21aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa),
            change_id: Some(
                "swst",
            ),
        },
        id: "21a",
    },
]

"#]],
    );
    Ok(())
}

mod util {
    use std::{cmp::Ordering, collections::BTreeMap, fmt::Formatter, sync::Arc};

    use super::TestChanges;

    use anyhow::bail;
    use bstr::BString;
    use but_graph::workspace::{Stack, StackCommit, StackSegment, WorktreeStack};
    use itertools::Itertools;
    use nonempty::NonEmpty;

    use crate::{
        CliId, IdMap,
        id::{LaneId, UncommittedFile},
    };

    pub fn id(byte: u8) -> gix::ObjectId {
        gix::ObjectId::try_from([byte].repeat(20).as_slice()).expect("could not generate ID")
    }

    pub fn segment<const N1: usize, const N2: usize>(
        shortened_branch_name: &str,
        local_commit_ids: [gix::ObjectId; N1],
        base: Option<gix::ObjectId>,
        remote_commit_ids: [gix::ObjectId; N2],
    ) -> StackSegment {
        fn commit(id: gix::ObjectId, parent_id: Option<gix::ObjectId>) -> StackCommit {
            StackCommit {
                id,
                parent_ids: parent_id.into_iter().collect::<Vec<gix::ObjectId>>(),
                refs: Vec::new(),
                flags: Default::default(),
            }
        }

        let ref_info = Some(but_graph::RefInfo {
            ref_name: gix::refs::FullName::try_from(format!("refs/heads/{shortened_branch_name}"))
                .expect("could not generate ref name"),
            commit_id: local_commit_ids.first().copied(),
            worktree: None,
        });
        let mut commits: Vec<StackCommit> = Vec::new();
        for (i, id) in local_commit_ids.iter().enumerate() {
            let parent_id = local_commit_ids.get(i + 1).or(base.as_ref());
            commits.push(commit(*id, parent_id.cloned()));
        }
        let mut commits_on_remote: Vec<StackCommit> = Vec::new();
        for id in remote_commit_ids {
            commits_on_remote.push(commit(id, None))
        }
        StackSegment {
            ref_info,
            remote_tracking_ref_name: None,
            remote_tracking_branch_segment_id: None,
            id: Default::default(),
            commits,
            base,
            base_segment_id: None,
            commits_by_segment: Vec::new(),
            commits_on_remote,
            metadata: None,
        }
    }

    pub fn stack<const N: usize>(segments: [StackSegment; N]) -> Stack {
        Stack {
            id: None,
            segments: segments.into_iter().collect::<Vec<StackSegment>>(),
        }
    }

    pub fn worktree<const N: usize>(name: &str, segments: [StackSegment; N]) -> WorktreeStack {
        let top = segments.first().expect("a worktree lane is never empty");
        WorktreeStack {
            name: BString::from(name),
            ref_name: top.ref_info.as_ref().map(|info| info.ref_name.clone()),
            head: top
                .commits
                .first()
                .map_or_else(|| id(0), |commit| commit.id),
            base: None,
            segments: segments.into_iter().collect(),
        }
    }

    /// Group hunks by path, supplying addition metadata for these ID-focused tests.
    pub fn source_changes(
        source: crate::ChangeSourceId,
        hunks: Vec<but_core::SingleHunk>,
    ) -> crate::utils::change_source::SourceChanges {
        let mut hunks_by_path: BTreeMap<BString, NonEmpty<but_core::SingleHunk>> = BTreeMap::new();
        for hunk in hunks {
            let key = hunk.path.clone();

            match hunks_by_path.entry(key) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(NonEmpty::new(hunk));
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().push(hunk);
                }
            }
        }
        crate::utils::change_source::SourceChanges {
            source,
            changes: hunks_by_path
                .keys()
                .map(|path| tree_change_addition(path.clone()))
                .collect(),
            diff_hunks: Arc::new(move |change| hunks_by_path[&change.path].clone()),
        }
    }

    impl UncommittedFile {
        /// A file in the main worktree that was split into `hunks`.
        pub fn from_hunks(short_id: &str, hunks: NonEmpty<but_core::SingleHunk>) -> Arc<Self> {
            let state = but_core::ChangeState {
                id: gix::ObjectId::null(gix::hash::Kind::Sha1),
                kind: gix::objs::tree::EntryKind::Blob,
            };
            let change = but_core::TreeChange {
                path: hunks.head.path.clone(),
                status: but_core::TreeStatus::Modification {
                    previous_state: state,
                    state,
                    flags: None,
                },
            };
            let source = crate::ChangeSourceId::Head;
            let diff_hunks = Arc::new(move |_: &_| hunks.clone());
            Arc::new(Self::new(short_id.into(), source, change, diff_hunks))
        }
    }

    pub fn hunk(path: &str) -> but_core::SingleHunk {
        but_core::SingleHunk {
            hunk_header: None,
            path: BString::from(path),
            diff: None,
        }
    }

    pub fn tree_change_addition(path: impl Into<BString>) -> but_core::TreeChange {
        but_core::TreeChange {
            path: path.into(),
            status: but_core::TreeStatus::Addition {
                state: but_core::ChangeState {
                    // `IdMap` only identifies a committed file by its commit ID
                    // and filename, so the object ID does not matter.
                    id: gix::ObjectId::null(gix::hash::Kind::Sha1),
                    kind: gix::objs::tree::EntryKind::Blob,
                },
                is_untracked: false,
            },
        }
    }

    impl IdMap {
        /// Display internal information to aid understanding and debugging
        pub fn debug_state(&self) -> DebugState<'_> {
            DebugState { inner: self }
        }

        pub fn branch_ids(&self) -> Vec<String> {
            let mut short_ids = Vec::new();
            for stack_with_id in self.lanes.iter() {
                for segment_with_id in stack_with_id.segments.iter() {
                    short_ids.push(segment_with_id.short_id.clone());
                }
            }
            short_ids
        }

        pub fn stack_short_ids(&self) -> impl Iterator<Item = String> + '_ {
            self.lanes.iter().filter_map(|lane| lane.short_id.clone())
        }

        pub fn commit_ids(&self) -> Vec<String> {
            let mut short_ids = Vec::new();
            for stack_with_id in self.lanes.iter() {
                for segment_with_id in stack_with_id.segments.iter() {
                    for workspace_commit_with_id in segment_with_id.workspace_commits.iter() {
                        short_ids.push(workspace_commit_with_id.short_id.clone());
                    }
                    for remote_commit_with_id in segment_with_id.remote_commits.iter() {
                        short_ids.push(remote_commit_with_id.short_id.clone());
                    }
                }
            }
            short_ids
        }

        pub fn uncommitted_hunk_ids(&self) -> impl Iterator<Item = String> + '_ {
            let files = self.uncommitted_files.values();
            files.flat_map(|file| file.hunks().map(|hunk| hunk.id.clone()))
        }

        /// Return a sorted list of all CliIds we can provide, excluding uncommitted.
        pub fn all_ids(&self) -> Vec<CliId> {
            let IdMap {
                lanes: _,
                uncommitted_files,
                diff_context_lines: _,
                paths_in: _,
                invoked_directory: _,
            } = self;
            let changed_paths_fn = |commit_id: gix::ObjectId,
                                    parent_id: Option<gix::ObjectId>|
             -> anyhow::Result<Vec<but_core::TreeChange>> {
                bail!("unexpected IDs {commit_id} {parent_id:?}");
            };

            self.branch_ids()
                .into_iter()
                .chain(self.stack_short_ids())
                .chain(self.commit_ids())
                .chain(
                    uncommitted_files
                        .values()
                        .map(|uncommitted_file| uncommitted_file.short_id.clone()),
                )
                .chain(self.uncommitted_hunk_ids())
                .flat_map(|id| {
                    self.parse(&id, &TestChanges(changed_paths_fn))
                        .expect("BUG: valid ID means no error")
                })
                .sorted_by(id_cmp)
                .collect()
        }
    }

    pub struct DebugState<'a> {
        inner: &'a IdMap,
    }

    impl std::fmt::Debug for DebugState<'_> {
        fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
            use itertools::Itertools;
            let IdMap {
                lanes: _,
                uncommitted_files,
                diff_context_lines: _,
                paths_in: _,
                invoked_directory: _,
            } = self.inner;
            let commits_count = self.inner.commit_ids().len();
            writeln!(f, "workspace_and_remote_commits_count: {commits_count}")?;
            id_list_if_not_empty(f, "branches", self.inner.branch_ids().into_iter().sorted())?;
            id_list_if_not_empty(
                f,
                "uncommitted_files",
                uncommitted_files
                    .values()
                    .map(|uncommitted_file| uncommitted_file.short_id.clone())
                    .sorted(),
            )?;
            id_list_if_not_empty(
                f,
                "uncommitted_hunks",
                self.inner.uncommitted_hunk_ids().sorted(),
            )?;
            id_list_if_not_empty(
                f,
                "worktrees",
                self.inner
                    .worktree_lanes()
                    .filter_map(|lane| {
                        let LaneId::Worktree(name) = &lane.lane else {
                            return None;
                        };
                        Some(format!("{} {name}", lane.segments.first()?.short_id))
                    })
                    .sorted(),
            )?;
            id_list_if_not_empty(f, "stacks", self.inner.stack_short_ids().sorted())?;
            Ok(())
        }
    }

    fn id_list_if_not_empty(
        f: &mut Formatter<'_>,
        field: &str,
        ids: impl Iterator<Item = String>,
    ) -> std::fmt::Result {
        let ids: Vec<_> = ids.collect();
        if !ids.is_empty() {
            writeln!(f, "{field}: [ {} ]", ids.join(", "))
        } else {
            Ok(())
        }
    }

    fn id_cmp(a: &CliId, b: &CliId) -> Ordering {
        a.to_short_string().cmp(&b.to_short_string())
    }
}
use util::{hunk, id, segment, source_changes, stack, tree_change_addition, worktree};
