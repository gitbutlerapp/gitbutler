use anyhow::{Result, bail};
use bstr::ByteSlice;
use but_core::commit::SignCommit;
use but_rebase::graph_rebase::cherry_pick::{
    CherryPickOutcome, PickMode, TreeMergeMode, cherry_pick,
};
use but_testsupport::{visualize_commit_graph_all, visualize_tree};
use gix::prelude::ObjectIdExt;
use snapbox::prelude::*;

use crate::utils::fixture_writable;

fn get_parents(id: &gix::Id) -> Result<Vec<gix::ObjectId>> {
    Ok(id
        .object()?
        .peel_to_commit()?
        .parent_ids()
        .map(|i| i.detach())
        .collect())
}

#[test]
fn basic_cherry_pick_clean() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("single-clean-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(5a8f27d64a93b97e42b375c14540acebba2b1d09),
    change_id: "tluxvxwmqzsnmnkovynrsxsmkwnusryt",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto]);

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
96a9057
├── base-f:100644:7898192 "a\n"
├── clean-commit-f:100644:20a3acd "clean-commit\n"
└── target-f:100644:eb5a316 "target\n"

"#]]
        .raw()
    );

    Ok(())
}
// Basic cherry pick - conflicting
#[test]
fn basic_cherry_pick_cp_conflicts() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("single-conflicting-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(c36dcfcf8bab780dcacc0bc43e8a31af2a1e7703),
    change_id: "snzrqmxlovtnlnnpspxxzxlmqxtkryln",
    conflicted: true,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: true,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto]);

    snapbox::assert_data_eq!(visualize_tree(id.attach(&repo)).to_string(), snapbox::str![[r#"
1090f8a
├── .auto-resolution:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-base-0:45eb973 
│   ├── base-f:100644:7898192 "a\n"
│   └── clean-f:100644:8312630 "clean\n"
├── .conflict-files:100644:68fb397 "ancestorEntries = []\nourEntries = [\"target-f\"]\ntheirEntries = [\"target-f\"]\n"
├── .conflict-side-0:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-side-1:c1a7ba6 
│   ├── base-f:100644:7898192 "a\n"
│   ├── clean-f:100644:8312630 "clean\n"
│   └── target-f:100644:9b1719f "conflict\n"
├── base-f:100644:7898192 "a\n"
└── target-f:100644:eb5a316 "target\n"

"#]].raw());

    Ok(())
}
// Basic cherry pick - identity
#[test]
fn basic_cherry_pick_identity() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("single-conflicting-commit")?;
    let parents = get_parents(&target)?;
    let result = cherry_pick(
        &repo,
        target.detach(),
        &parents,
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Identity {
    id: Sha1(b23d933c3781f649b740445e5337362d74b9103e),
    change_id: "snzrqmxlovtnlnnpspxxzxlmqxtkryln",
    conflicted: false,
}

"#]]
    );

    Ok(())
}
// single parent to multiple parents - clean... this one is SFW
#[test]
fn single_parent_to_multiple_parents_clean() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("single-clean-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(26eb34db737ae1cee6887cd1ab9a48c72c3d9c04),
    change_id: "tluxvxwmqzsnmnkovynrsxsmkwnusryt",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto, onto2]);

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
2d609c4
├── base-f:100644:7898192 "a\n"
├── clean-commit-f:100644:20a3acd "clean-commit\n"
├── target-2-f:100644:caac8f9 "target 2\n"
└── target-f:100644:eb5a316 "target\n"

"#]]
        .raw()
    );

    Ok(())
}

// single parent to multiple parents - cp conflicts
#[test]
fn single_parent_to_multiple_parents_cp_conflicts() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("single-conflicting-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(333dd65cbcc689b08744e30717faa343f88b0554),
    change_id: "snzrqmxlovtnlnnpspxxzxlmqxtkryln",
    conflicted: true,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: true,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto, onto2]);

    snapbox::assert_data_eq!(visualize_tree(id.attach(&repo)).to_string(), snapbox::str![[r#"
4c6dc70
├── .auto-resolution:744efa9 
│   ├── base-f:100644:7898192 "a\n"
│   ├── target-2-f:100644:caac8f9 "target 2\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-base-0:45eb973 
│   ├── base-f:100644:7898192 "a\n"
│   └── clean-f:100644:8312630 "clean\n"
├── .conflict-files:100644:68fb397 "ancestorEntries = []\nourEntries = [\"target-f\"]\ntheirEntries = [\"target-f\"]\n"
├── .conflict-side-0:744efa9 
│   ├── base-f:100644:7898192 "a\n"
│   ├── target-2-f:100644:caac8f9 "target 2\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-side-1:c1a7ba6 
│   ├── base-f:100644:7898192 "a\n"
│   ├── clean-f:100644:8312630 "clean\n"
│   └── target-f:100644:9b1719f "conflict\n"
├── base-f:100644:7898192 "a\n"
├── target-2-f:100644:caac8f9 "target 2\n"
└── target-f:100644:eb5a316 "target\n"

"#]].raw());

    Ok(())
}

// single parent to multiple parents - parents conflict
#[test]
fn single_parent_to_multiple_parents_parents_conflict() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("single-clean-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-conflicting-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
FailedToMergeBases {
    base_merge_failed: false,
    bases: None,
    onto_merge_failed: true,
    ontos: Some(
        [
            Sha1(cc8998caa25bc039884eb893ec89b4880c6bd232),
            Sha1(16cfd2c3707e064337a80ba66fc0f6d2171d6ddb),
        ],
    ),
    conflicting_paths: [
        "target-f",
    ],
}

"#]]
    );

    Ok(())
}

#[test]
fn synthetic_empty_merge_template_with_conflicting_new_parents_materializes_conflicted_merge_commit()
-> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let template_source = repo.rev_parse_single("base")?.object()?.peel_to_commit()?;
    let mut template_commit: gix::objs::Commit = template_source.decode()?.try_into()?;
    template_commit.tree = gix::ObjectId::empty_tree(repo.object_hash());
    template_commit.parents.clear();
    template_commit.message = b"synthetic merge template".into();
    let target = repo.write_object(template_commit)?.detach();

    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-conflicting-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(009287dffe7bc486ed6e08ce70ac55f291b15354),
    change_id: "nonuwuruzsrzzpklznvyqztzxrtwmwkr",
    conflicted: true,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: true,
    } = result
    else {
        bail!("synthetic merge template should materialize a conflicted merge commit");
    };

    assert_eq!(
        &get_parents(&id.attach(&repo))?,
        &[onto, onto2],
        "synthetic merge template should keep the conflicting new parents",
    );

    let commit = id.attach(&repo).object()?.peel_to_commit()?;
    snapbox::assert_data_eq!(
        commit.message_raw()?.as_bstr().to_string(),
        snapbox::str![[r#"
[conflict] synthetic merge template

GitButler-Conflict: This is a GitButler-managed conflicted commit. Files are auto-resolved
   using the "ours" side. The commit tree contains additional directories:
     .conflict-side-0  — our tree
     .conflict-side-1  — their tree
     .conflict-base-0  — the merge base tree
     .auto-resolution  — the auto-resolved tree
     .conflict-files   — metadata about conflicted files
   To manually resolve, check out this commit, remove the directories
   listed above, resolve the conflicts, and amend the commit.

"#]]
    );

    snapbox::assert_data_eq!(visualize_tree(id.attach(&repo)).to_string(), snapbox::str![[r#"
7e70098
├── .auto-resolution:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-base-0:964aa4d 
│   └── base-f:100644:7898192 "a\n"
├── .conflict-files:100644:68fb397 "ancestorEntries = []\nourEntries = [\"target-f\"]\ntheirEntries = [\"target-f\"]\n"
├── .conflict-side-0:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-side-1:e6ffce2 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:caac8f9 "target 2\n"
├── base-f:100644:7898192 "a\n"
└── target-f:100644:eb5a316 "target\n"

"#]].raw());

    Ok(())
}

#[test]
fn synthetic_empty_merge_template_with_unrelated_new_parents_uses_empty_base_tree() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("disjoint-orphan-branches")?;

    let template_source = repo.rev_parse_single("main")?.object()?.peel_to_commit()?;
    let mut template_commit: gix::objs::Commit = template_source.decode()?.try_into()?;
    template_commit.tree = gix::ObjectId::empty_tree(repo.object_hash());
    template_commit.parents.clear();
    template_commit.message = b"synthetic unrelated merge template".into();
    let target = repo.write_object(template_commit)?.detach();

    let onto = repo.rev_parse_single("main")?.detach();
    let onto2 = repo.rev_parse_single("orphan")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(8deb9d849412560636bc9dce3a82392324467c0b),
    change_id: "uuyuxzmmxzozlpwnpzwyrtszumrozzxt",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("unrelated synthetic merge template should merge from the empty tree base");
    };

    assert_eq!(
        &get_parents(&id.attach(&repo))?,
        &[onto, onto2],
        "unrelated synthetic merge template should keep both new parents",
    );

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
9418a9b
├── base:100644:df967b9 "base\n"
├── main-1:100644:114be18 "main-1\n"
├── orphan-base:100644:0b12d02 "orphan-base\n"
└── orphan-tip:100644:1647ebd "orphan-tip\n"

"#]]
        .raw()
    );

    Ok(())
}

// multiple parent to single parent - clean
#[test]
fn multiple_parents_to_single_parent_clean() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("merge-clean-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(52a5e75c1e032898649d840c92a4e0a0ef03a60b),
    change_id: "pnrsvxnoxmkuqzonwuwzttvnztymnrrm",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto]);

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
96a9057
├── base-f:100644:7898192 "a\n"
├── clean-commit-f:100644:20a3acd "clean-commit\n"
└── target-f:100644:eb5a316 "target\n"

"#]]
        .raw()
    );

    Ok(())
}

// multiple parent to single parent - cp conflicts
#[test]
fn multiple_parents_to_single_parent_cp_conflicts() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("merge-conflicting-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(3621c40c48ee697ce42ace960055702479ca5267),
    change_id: "stlsupktwqskpwmxyovkxqzwwnoyqyrs",
    conflicted: true,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: true,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto]);

    snapbox::assert_data_eq!(visualize_tree(id.attach(&repo)).to_string(), snapbox::str![[r#"
8c4acd1
├── .auto-resolution:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-base-0:4acd705 
│   ├── base-f:100644:7898192 "a\n"
│   ├── clean-2-f:100644:13e9394 "clean 2\n"
│   └── clean-f:100644:8312630 "clean\n"
├── .conflict-files:100644:68fb397 "ancestorEntries = []\nourEntries = [\"target-f\"]\ntheirEntries = [\"target-f\"]\n"
├── .conflict-side-0:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-side-1:09af0e9 
│   ├── base-f:100644:7898192 "a\n"
│   ├── clean-2-f:100644:13e9394 "clean 2\n"
│   ├── clean-f:100644:8312630 "clean\n"
│   └── target-f:100644:9b1719f "conflict\n"
├── base-f:100644:7898192 "a\n"
└── target-f:100644:eb5a316 "target\n"

"#]].raw());

    Ok(())
}

// multiple parent to single parent - parents conflict
#[test]
fn multiple_parents_to_single_parent_parents_conflict() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo
        .rev_parse_single("merge-clean-commit-conflicting-parents")?
        .detach();
    let onto = repo.rev_parse_single("single-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
FailedToMergeBases {
    base_merge_failed: true,
    bases: Some(
        [
            Sha1(5183ac6942d0fc2fc0cca84e1a8ad06370f2952c),
            Sha1(a3e84fbc36af1f7f48f9b8e3c61f71db360d6b7c),
        ],
    ),
    onto_merge_failed: false,
    ontos: None,
    conflicting_paths: [
        "clean-f",
    ],
}

"#]]
    );

    Ok(())
}

// multiple parents to multiple parents - clean
#[test]
fn multiple_parents_to_multiple_parents_clean() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("merge-clean-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(e1211f8c8ed78875cd0c231a3d9e51cff51186f9),
    change_id: "pnrsvxnoxmkuqzonwuwzttvnztymnrrm",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto, onto2]);

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
2d609c4
├── base-f:100644:7898192 "a\n"
├── clean-commit-f:100644:20a3acd "clean-commit\n"
├── target-2-f:100644:caac8f9 "target 2\n"
└── target-f:100644:eb5a316 "target\n"

"#]]
        .raw()
    );

    Ok(())
}

// multiple parents to multiple parents - cp conflicts
#[test]
fn multiple_parents_to_multiple_parents_cp_conflicts() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("merge-conflicting-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(718d834a2a57256c4a54706573a5d9863d54a653),
    change_id: "stlsupktwqskpwmxyovkxqzwwnoyqyrs",
    conflicted: true,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: true,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto, onto2]);

    snapbox::assert_data_eq!(visualize_tree(id.attach(&repo)).to_string(), snapbox::str![[r#"
1620d95
├── .auto-resolution:744efa9 
│   ├── base-f:100644:7898192 "a\n"
│   ├── target-2-f:100644:caac8f9 "target 2\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-base-0:4acd705 
│   ├── base-f:100644:7898192 "a\n"
│   ├── clean-2-f:100644:13e9394 "clean 2\n"
│   └── clean-f:100644:8312630 "clean\n"
├── .conflict-files:100644:68fb397 "ancestorEntries = []\nourEntries = [\"target-f\"]\ntheirEntries = [\"target-f\"]\n"
├── .conflict-side-0:744efa9 
│   ├── base-f:100644:7898192 "a\n"
│   ├── target-2-f:100644:caac8f9 "target 2\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-side-1:09af0e9 
│   ├── base-f:100644:7898192 "a\n"
│   ├── clean-2-f:100644:13e9394 "clean 2\n"
│   ├── clean-f:100644:8312630 "clean\n"
│   └── target-f:100644:9b1719f "conflict\n"
├── base-f:100644:7898192 "a\n"
├── target-2-f:100644:caac8f9 "target 2\n"
└── target-f:100644:eb5a316 "target\n"

"#]].raw());

    Ok(())
}

// multiple parents to multiple parents - parents conflict
#[test]
fn multiple_parents_to_multiple_parents_base_parents_conflict() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo
        .rev_parse_single("merge-clean-commit-conflicting-parents")?
        .detach();
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
FailedToMergeBases {
    base_merge_failed: true,
    bases: Some(
        [
            Sha1(5183ac6942d0fc2fc0cca84e1a8ad06370f2952c),
            Sha1(a3e84fbc36af1f7f48f9b8e3c61f71db360d6b7c),
        ],
    ),
    onto_merge_failed: false,
    ontos: None,
    conflicting_paths: [
        "clean-f",
    ],
}

"#]]
    );

    Ok(())
}

#[test]
fn multiple_parents_to_multiple_parents_target_parents_conflict() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("merge-clean-commit")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-conflicting-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
FailedToMergeBases {
    base_merge_failed: false,
    bases: None,
    onto_merge_failed: true,
    ontos: Some(
        [
            Sha1(cc8998caa25bc039884eb893ec89b4880c6bd232),
            Sha1(16cfd2c3707e064337a80ba66fc0f6d2171d6ddb),
        ],
    ),
    conflicting_paths: [
        "target-f",
    ],
}

"#]]
    );

    Ok(())
}

/// Rebase `feature` onto where `main` moved to, then its merge with the old `main`.
#[test]
fn resolved_merge_keeps_its_resolution() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick-resolved-merge")?;
    let pick = |target: &str, ontos: &[gix::ObjectId]| -> Result<(gix::ObjectId, String)> {
        let outcome = cherry_pick(
            &repo,
            repo.rev_parse_single(target)?.detach(),
            ontos,
            PickMode::IfChanged,
            TreeMergeMode::WithRenames,
            SignCommit::No,
        )?;
        let CherryPickOutcome::Commit { id, conflicted, .. } = outcome else {
            return Ok((repo.object_hash().null(), "failed".into()));
        };
        let file = repo
            .rev_parse_single(format!("{id}:file").as_str())?
            .object()?;
        let conflicted = if conflicted { " (conflicted)" } else { "" };
        Ok((id, format!("{}{conflicted}", file.data.trim().as_bstr())))
    };

    let mut actual = String::new();
    for new_main in ["adds-other", "edits-again"] {
        let main = repo.rev_parse_single(new_main)?.detach();
        let (feature, _) = pick("feature", &[main])?;
        for (merge, ontos) in [
            ("keeps-feature", [feature, main]),
            ("takes-main", [feature, main]),
            ("combines", [main, feature]),
        ] {
            let (_, file) = pick(merge, &ontos)?;
            actual.push_str(&format!("{new_main} {merge}: {file}\n"));
        }
    }
    // The resolution stays until `main` edits the same line again.
    snapbox::assert_data_eq!(
        actual,
        snapbox::str![[r#"
adds-other keeps-feature: feature
adds-other takes-main: main
adds-other combines: feature and main
edits-again keeps-feature: main again (conflicted)
edits-again takes-main: main again
edits-again combines: main again (conflicted)

"#]]
    );

    let main = repo.rev_parse_single("main")?.detach();
    let reverts = repo.rev_parse_single("reverts")?.detach();
    let (feature, _) = pick("feature", &[reverts])?;
    for (merge, ontos, why) in [
        (
            "keeps-feature",
            [main, main],
            "`feature` stays behind, but the merge would still bring its change",
        ),
        (
            "takes-main",
            [feature, reverts],
            "`main` undid its side, so the merge would switch to the side of `feature`",
        ),
    ] {
        assert_eq!(pick(merge, &ontos)?.1, "failed", "{why}");
    }
    Ok(())
}

// multiple parents to multiple parents - identity
#[test]
fn multiple_parents_to_multiple_parents_identity() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("merge-clean-commit")?;
    let parents = get_parents(&target)?;

    let result = cherry_pick(
        &repo,
        target.detach(),
        &parents,
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Identity {
    id: Sha1(bec85a3ab113b86032660cac3d09afb4d342e135),
    change_id: "pnrsvxnoxmkuqzonwuwzttvnztymnrrm",
    conflicted: false,
}

"#]]
    );

    Ok(())
}

// no parents cherry pick - is identity
#[test]
fn no_parents_identity() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("base")?;

    let result = cherry_pick(
        &repo,
        target.detach(),
        &[],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Identity {
    id: Sha1(7a749663ddce268238da073e025f30a281120ef5),
    change_id: "pkszvrryvuznkpvzsnlzuoynvytvswoo",
    conflicted: false,
}

"#]]
    );

    Ok(())
}

// single parent to no parents - clean
#[test]
fn single_parent_to_no_parents_clean() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("single-clean-commit")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(768bf9f3dd8f1e6c5d24af762e87bba00a87cd5c),
    change_id: "tluxvxwmqzsnmnkovynrsxsmkwnusryt",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    assert!(&get_parents(&id.attach(&repo))?.is_empty());

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
3b64efb
└── clean-commit-f:100644:20a3acd "clean-commit\n"

"#]]
        .raw()
    );

    Ok(())
}

// no parents to single parent - clean
#[test]
fn no_parents_to_single_parent_clean() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("base")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(288077e946039664793caf577166f21a82f70830),
    change_id: "pkszvrryvuznkpvzsnlzuoynvytvswoo",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto]);

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
aa3d213
├── base-f:100644:7898192 "a\n"
└── target-f:100644:eb5a316 "target\n"

"#]]
        .raw()
    );

    Ok(())
}

// no parents to single parent - cp conflicts
#[test]
fn no_parents_to_single_parent_cp_conflicts() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("base-conflicting")?.detach();
    let onto = repo.rev_parse_single("single-target")?.detach();

    let result = cherry_pick(
        &repo,
        target,
        &[onto],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(46139f9346b201bf8cbff2112adecd3c99a2a956),
    change_id: "tppuzsoyyslzulsunvmtnqtywulolzsm",
    conflicted: true,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: true,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto]);

    snapbox::assert_data_eq!(visualize_tree(id.attach(&repo)).to_string(), snapbox::str![[r#"
38edd44
├── .auto-resolution:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-base-0:4b825dc 
├── .conflict-files:100644:68fb397 "ancestorEntries = []\nourEntries = [\"target-f\"]\ntheirEntries = [\"target-f\"]\n"
├── .conflict-side-0:aa3d213 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:eb5a316 "target\n"
├── .conflict-side-1:144e5f5 
│   ├── base-f:100644:7898192 "a\n"
│   └── target-f:100644:9b1719f "conflict\n"
├── base-f:100644:7898192 "a\n"
└── target-f:100644:eb5a316 "target\n"

"#]].raw());

    Ok(())
}

#[test]
fn cherry_pick_back_to_original_parents_unconflicts() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick")?;

    let target = repo.rev_parse_single("merge-conflicting-commit")?;
    let parents = get_parents(&target)?;
    let onto = repo.rev_parse_single("single-target")?.detach();
    let onto2 = repo.rev_parse_single("second-target")?.detach();

    let result = cherry_pick(
        &repo,
        target.detach(),
        &[onto, onto2],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(718d834a2a57256c4a54706573a5d9863d54a653),
    change_id: "stlsupktwqskpwmxyovkxqzwwnoyqyrs",
    conflicted: true,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: true,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto, onto2]);

    let result = cherry_pick(
        &repo,
        id,
        &parents,
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(56ee45903fbd7570c857b02d4c5487e718564e72),
    change_id: "stlsupktwqskpwmxyovkxqzwwnoyqyrs",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
09af0e9
├── base-f:100644:7898192 "a\n"
├── clean-2-f:100644:13e9394 "clean 2\n"
├── clean-f:100644:8312630 "clean\n"
└── target-f:100644:9b1719f "conflict\n"

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn cherry_pick_recursive_merge() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick-recursive-merge")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* aae265d (first-parent) first-parent
| * 7d9539e (second-parent) second-parent
|/  
* 486af94 (b) b
| * 7ae309b (third-parent) third-parent
|/  
| * bdbf7b1 (HEAD -> to-pick) to-pick
|/  
* 3ba97d6 (a) a
* dd35aa7 (base) base

"#]]
    );

    let target = repo.rev_parse_single("to-pick")?;
    let onto = repo.rev_parse_single("first-parent")?.detach();
    let onto2 = repo.rev_parse_single("second-parent")?.detach();
    let onto3 = repo.rev_parse_single("third-parent")?.detach();

    let result = cherry_pick(
        &repo,
        target.detach(),
        &[onto, onto2, onto3],
        PickMode::IfChanged,
        TreeMergeMode::WithRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    snapbox::assert_data_eq!(
        result.to_debug(),
        snapbox::str![[r#"
Commit {
    id: Sha1(b127ce2b2cf3e3c5bf2527a6082b565df4f8ab65),
    change_id: "otxmsnwkyqvrqrvztkqzqqxllkurozrn",
    conflicted: false,
}

"#]]
    );

    let CherryPickOutcome::Commit {
        id,
        change_id: _,
        conflicted: false,
    } = result
    else {
        bail!("impossible");
    };

    assert_eq!(&get_parents(&id.attach(&repo))?, &[onto, onto2, onto3]);

    snapbox::assert_data_eq!(
        visualize_tree(id.attach(&repo)).to_string(),
        snapbox::str![[r#"
4f825d9
├── base-f:100644:718e7e9 "a\nx\nc\nd\n"
└── foo-f:100644:2d07937 "1\nx\n2\n"

"#]]
        .raw()
    );

    Ok(())
}

/// Workspace merges surface delete-vs-modify conflicts instead of hiding
/// them behind false-positive renames.
///
/// Scenario: two stacks share a common base with file-a.txt and file-b.txt.
/// - Stack 1 modifies file-b.txt
/// - Stack 2 deletes both files and adds file-combined.txt (similar content to file-b.txt)
///
/// With rename detection enabled, gix would match file-b.txt to
/// file-combined.txt as a rename, hiding the real delete-vs-modify conflict
/// and silently dropping file-a.txt's deletion. With `TreeMergeMode::WithoutRenames`
/// (which disables rename detection), the conflict is correctly surfaced.
#[test]
fn workspace_merge_surfaces_delete_vs_modify_conflict() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick-rename-detection")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 8ef051f (stack-2-after) stack-2-after: combine files
| *   978e614 (HEAD -> workspace-before) GitButler Workspace Commit
| |\  
| | * b8f64ac (stack-2-before) stack-2-before: unrelated change
| |/  
|/|   
| * f02613a (stack-1) stack-1: modify file-b
|/  
* 57993f6 (main, base) base

"#]]
        .raw()
    );

    let workspace = repo.rev_parse_single("workspace-before")?.detach();
    let stack1 = repo.rev_parse_single("stack-1")?.detach();
    let stack2_after = repo.rev_parse_single("stack-2-after")?.detach();

    // The workspace commit currently has parents [stack-1, stack-2-before].
    // We want to rebase it onto [stack-1, stack-2-after] where stack-2-after
    // deletes file-a.txt and file-b.txt, replacing them with file-combined.txt.
    //
    // Stack-1 modifies file-b.txt while stack-2-after deletes it — this is a
    // genuine cross-stack conflict. Previously, rename detection hid this conflict
    // by treating file-b → file-combined as a rename, producing a wrong tree
    // where file-a.txt's deletion was silently dropped.
    //
    // With rename detection disabled, this correctly reports a conflict.
    let result = cherry_pick(
        &repo,
        workspace,
        &[stack1, stack2_after],
        PickMode::Force,
        TreeMergeMode::WithoutRenames,
        SignCommit::IfSignCommitsEnabled,
    )?;

    assert!(
        matches!(result, CherryPickOutcome::FailedToMergeBases { .. }),
        "Expected a conflict due to delete-vs-modify on file-b.txt, got: {result:?}"
    );

    Ok(())
}

mod ordered_merges {
    use anyhow::Result;
    use but_core::commit::SignCommit;
    use but_rebase::graph_rebase::cherry_pick::{
        CherryPickOutcome, PickMode, TreeMergeMode, cherry_pick,
    };

    fn merged_letters(scenario: &str, orders: &[&[&str]]) -> Result<String> {
        let repo = but_testsupport::read_only_in_memory_scenario_named("ordered-merges", scenario)?;
        let probe = repo.rev_parse_single("probe")?.detach();
        let mut out = String::new();
        for order in orders {
            let ontos = order
                .iter()
                .map(|name| Ok(repo.rev_parse_single(*name)?.detach()))
                .collect::<Result<Vec<_>>>()?;
            let outcome = cherry_pick(
                &repo,
                probe,
                &ontos,
                PickMode::Force,
                TreeMergeMode::WithRenames,
                SignCommit::No,
            )?;
            let merged = match outcome {
                CherryPickOutcome::Commit {
                    id,
                    conflicted: false,
                    ..
                } => {
                    let file = repo
                        .find_commit(id)?
                        .tree()?
                        .lookup_entry_by_path("file")?
                        .expect("every commit has the file")
                        .object()?;
                    file.data
                        .split(|byte| *byte == b'\n')
                        .filter(|line| !line.is_empty() && *line != b"-")
                        .map(|line| String::from_utf8_lossy(line).into_owned())
                        .collect()
                }
                outcome => format!("{outcome:?}"),
            };
            out.push_str(&format!("{}: {merged}\n", order.join(" ")));
        }
        Ok(out)
    }

    #[test]
    fn parents_merge_along_the_history_they_share() -> Result<()> {
        // p3 merges with p1 over c2, the commit they share, rather than over c1.
        snapbox::assert_data_eq!(
            merged_letters(
                "nested",
                &[
                    &["p1", "p2", "p3"],
                    &["p2", "p1", "p3"],
                    &["p1", "p3", "p2"],
                    &["p1", "p2", "c2"],
                ]
            )?,
            snapbox::str![[r#"
p1 p2 p3: cbbx
p2 p1 p3: cbbx
p1 p3 p2: cbbx
p1 p2 c2: cbb

"#]]
        );
        // p1 undid c2's change, and merging p3 over c1 would bring it back.
        snapbox::assert_data_eq!(
            merged_letters(
                "reverted",
                &[
                    &["p1", "p2", "p3"],
                    &["p2", "p1", "p3"],
                    &["p1", "p3", "p2"],
                    &["p1", "p2", "c2"],
                ]
            )?,
            snapbox::str![[r#"
p1 p2 p3: acbx
p2 p1 p3: acbx
p1 p3 p2: acbx
p1 p2 c2: acb

"#]]
        );
        Ok(())
    }
}

/// Pick `workspace` onto `ontos` like a rebase does, and return the clean result.
fn pick_workspace_onto(
    repo: &gix::Repository,
    workspace: gix::ObjectId,
    ontos: &[gix::ObjectId],
) -> Result<gix::ObjectId> {
    let result = cherry_pick(
        repo,
        workspace,
        ontos,
        PickMode::Force,
        TreeMergeMode::WithoutRenames,
        SignCommit::No,
    )?;
    let CherryPickOutcome::Commit {
        id,
        conflicted: false,
        ..
    } = result
    else {
        bail!("{ontos:?} should merge cleanly, got: {result:?}");
    };
    assert_eq!(
        get_parents(&id.attach(repo))?,
        ontos,
        "all parents are kept, including those that add nothing to the merge"
    );
    Ok(id)
}

#[test]
fn parents_contained_in_other_parents_leave_the_tree_unchanged() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick-mixed-bases")?;
    let id = |rev: &str| -> Result<gix::ObjectId> { Ok(repo.rev_parse_single(rev)?.detach()) };
    let tree = |id: gix::ObjectId| -> Result<gix::ObjectId> {
        Ok(repo.find_commit(id)?.tree_id()?.detach())
    };

    for (workspace, ontos, why) in [
        (
            "ws-older-reverts-main",
            &["main", "older", "reverts-main"][..],
            "`main` conflicts with `older`, but `reverts-main` already undid its change",
        ),
        (
            "ws-older-reverts-main",
            &["older", "main", "reverts-main"],
            "the same conflict, in the middle",
        ),
        (
            "ws-older-reverts-main",
            &["older", "reverts-main", "main"],
            "the same conflict, at the end",
        ),
        (
            "ws-adds-base-reverts-main",
            &["adds-base", "reverts-main", "main"],
            "`main` merges cleanly here, but must not bring the reverted change back",
        ),
        (
            "ws-edits-main-adds-main",
            &["edits-main", "adds-main", "base", "main"],
            "`base` must not become the merge base of `main`, which `edits-main` changed",
        ),
        (
            "ws-edits-main-adds-main",
            &["main", "edits-main", "main", "adds-main", "edits-main"],
            "a commit that is a parent more than once counts once",
        ),
    ] {
        let workspace = id(workspace)?;
        let ontos = ontos
            .iter()
            .map(|rev| id(rev))
            .collect::<Result<Vec<_>>>()?;

        let picked = pick_workspace_onto(&repo, workspace, &ontos)?;
        assert_eq!(tree(picked)?, tree(workspace)?, "{why}");

        let picked_again = pick_workspace_onto(&repo, picked, &ontos)?;
        assert_eq!(
            tree(picked_again)?,
            tree(workspace)?,
            "the parents of a commit are merged the same way as the new parents: {why}"
        );
    }
    Ok(())
}

#[test]
fn merge_base_of_a_parent_accounts_for_all_parents_before_it() -> Result<()> {
    let (repo, _tmpdir, _meta, _db) = fixture_writable("cherry-pick-mixed-bases")?;
    let id = |rev: &str| -> Result<gix::ObjectId> { Ok(repo.rev_parse_single(rev)?.detach()) };

    let picked = pick_workspace_onto(
        &repo,
        id("ws-adds-base-edits-main")?,
        &[id("adds-base")?, id("edits-main")?, id("adds-main")?],
    )?;

    assert_eq!(
        repo.find_commit(picked)?.tree_id()?,
        repo.find_commit(id("ws-adds-base-edits-main-adds-main")?)?
            .tree_id()?,
        "`adds-main` shares `main` with `edits-main`, even if `adds-base` is older"
    );
    Ok(())
}
