use anyhow::{Context, Result};
use bstr::ByteSlice as _;
use but_rebase::graph_rebase::{Editor, LookupStep};
use but_testsupport::{graph_workspace, visualize_commit_graph_all};
use but_workspace::commit::squash_commits;
use gix::prelude::ObjectIdExt as _;
use snapbox::IntoData;

use crate::ref_info::with_workspace_commit::utils::{
    StackState, add_stack_with_segments,
    named_writable_scenario_with_description_and_graph as writable_scenario,
};

#[test]
fn squash_top_commit_into_parent() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c9f444c (HEAD -> three) commit three
* 16fd221 (origin/two, two) commit two
* 8b426d0 (one) commit one

"#]]
    );

    let subject_id = repo.rev_parse_single("three")?.detach();
    let target_id = repo.rev_parse_single("two")?.detach();
    let subject_tree = repo.find_commit(subject_id)?.tree_id()?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let squashed_commit = repo.find_commit(squashed_id)?;
    assert_eq!(
        squashed_commit.message_raw()?,
        "commit two\n\ncommit three\n",
        "combined message should be target followed by subject with one blank line"
    );
    assert_eq!(
        squashed_commit.tree_id()?,
        subject_tree,
        "squashed commit should take the top-most (subject) tree"
    );

    let two_tip = repo.find_reference("two")?.peel_to_id()?.detach();
    let three_tip = repo.find_reference("three")?.peel_to_id()?.detach();
    assert_eq!(
        two_tip, squashed_id,
        "target reference should point to squashed commit"
    );
    assert_eq!(
        three_tip, squashed_id,
        "subject reference should be reconnected to squashed commit"
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 38b3243 (HEAD -> three, two) commit two
| * 16fd221 (origin/two) commit two
|/  
* 8b426d0 (one) commit one

"#]]
    );

    Ok(())
}

#[test]
fn squash_top_commit_into_parent_keeping_target_message() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c9f444c (HEAD -> three) commit three
* 16fd221 (origin/two, two) commit two
* 8b426d0 (one) commit one

"#]]
    );

    let subject_id = repo.rev_parse_single("three")?.detach();
    let target_id = repo.rev_parse_single("two")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepTarget,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let squashed_commit = repo.find_commit(squashed_id)?;
    assert_eq!(
        squashed_commit.message_raw()?,
        "commit two\n",
        "combined message should keep only the target message"
    );

    Ok(())
}

#[test]
fn squash_top_commit_into_parent_keeping_subject_message() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c9f444c (HEAD -> three) commit three
* 16fd221 (origin/two, two) commit two
* 8b426d0 (one) commit one

"#]]
    );

    let subject_id = repo.rev_parse_single("three")?.detach();
    let target_id = repo.rev_parse_single("two")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepSubject,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let squashed_commit = repo.find_commit(squashed_id)?;
    assert_eq!(
        squashed_commit.message_raw()?,
        "commit three\n",
        "combined message should keep only the subject message"
    );

    Ok(())
}

#[test]
fn squash_reorders_when_subject_is_not_on_top() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c9f444c (HEAD -> three) commit three
* 16fd221 (origin/two, two) commit two
* 8b426d0 (one) commit one

"#]]
    );

    // Explicitly place the subject below the target before squashing.
    let subject_id = repo.rev_parse_single("two")?.detach();
    let target_id = repo.rev_parse_single("three")?.detach();
    let target_tree = repo.find_commit(target_id)?.tree_id()?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let squashed_commit = repo.find_commit(squashed_id)?;
    assert_eq!(
        squashed_commit.message_raw()?,
        "commit three\n\ncommit two\n",
        "combined message should respect target-then-subject order"
    );
    assert_eq!(
        squashed_commit.tree_id()?,
        target_tree,
        "when subject is above target in ancestry, the target tree is top-most and must be kept"
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 7ec20cb (HEAD -> three) commit three
| * 16fd221 (origin/two) commit two
|/  
* 8b426d0 (two, one) commit one

"#]]
    );

    Ok(())
}

#[test]
fn squash_deduplicates_duplicate_subjects() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;

    let subject_id = repo.rev_parse_single("three")?.detach();
    let target_id = repo.rev_parse_single("two")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id, subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;
    let squashed_commit = repo.find_commit(squashed_id)?;

    assert_eq!(
        squashed_commit.message_raw()?,
        "commit two\n\ncommit three\n",
        "duplicate subject commits should only be squashed once"
    );

    Ok(())
}

#[test]
fn squash_same_commit_is_rejected() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c9f444c (HEAD -> three) commit three
* 16fd221 (origin/two, two) commit two
* 8b426d0 (one) commit one

"#]]
    );

    let commit_id = repo.rev_parse_single("two")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;

    let err = squash_commits(
        editor,
        vec![commit_id],
        commit_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )
    .expect_err("must fail");
    assert!(
        err.to_string()
            .contains("Cannot squash a commit into itself"),
        "error should make same-commit squash invalid"
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c9f444c (HEAD -> three) commit three
* 16fd221 (origin/two, two) commit two
* 8b426d0 (one) commit one

"#]]
    );

    Ok(())
}

#[test]
fn squash_rejects_target_in_subject_commit_ids() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;

    let subject_id = repo.rev_parse_single("three")?.detach();
    let target_id = repo.rev_parse_single("two")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;

    let err = squash_commits(
        editor,
        vec![subject_id, target_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )
    .expect_err("must fail");
    assert!(
        err.to_string()
            .contains("Cannot squash a commit into itself"),
        "error should explain that target cannot be one of the source commits"
    );

    Ok(())
}

#[test]
fn squash_down_keeps_topmost_tree_for_shared_file_lineage() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("squash-shared-file-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a209f1b (HEAD -> three) commit three
* c0570de (two) commit two
* 8df0fa3 (one) commit one

"#]]
    );

    let subject_id = repo.rev_parse_single("three")?.detach();
    let target_id = repo.rev_parse_single("two")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let spec = format!("{squashed_id}:shared.txt");
    let object = repo.rev_parse_single(spec.as_str())?.object()?;
    assert_eq!(object.data.as_bstr(), "v3\n");

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 0ce39ca (HEAD -> three, two) commit two
* 8df0fa3 (one) commit one

"#]]
    );

    Ok(())
}

#[test]
fn squash_move_subject_below_target_for_shared_file_lineage() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("squash-shared-file-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a209f1b (HEAD -> three) commit three
* c0570de (two) commit two
* 8df0fa3 (one) commit one

"#]]
    );

    let subject_id = repo.rev_parse_single("two")?.detach();
    let target_id = repo.rev_parse_single("three")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let spec = format!("{squashed_id}:shared.txt");
    let object = repo.rev_parse_single(spec.as_str())?.object()?;
    assert_eq!(object.data.as_bstr(), "v3\n");

    let squashed_commit = repo.find_commit(squashed_id)?;
    assert_eq!(
        squashed_commit.message_raw()?,
        "commit three\n\ncommit two\n"
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 56f600f (HEAD -> three) commit three
* 8df0fa3 (two, one) commit one

"#]]
    );

    Ok(())
}

#[test]
fn squash_move_subject_above_target_out_of_order_for_shared_file_lineage() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("squash-shared-file-three-commits", |_| {})?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a209f1b (HEAD -> three) commit three
* c0570de (two) commit two
* 8df0fa3 (one) commit one

"#]]
    );

    let subject_id = repo.rev_parse_single("three")?.detach();
    let target_id = repo.rev_parse_single("one")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let err = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )
    .expect_err("squash should fail before rebase materialization when the merge conflicts");
    assert_eq!(
        err.to_string(),
        "Cannot squash commits that would result in merge conflicts"
    );
    assert_eq!(
        err.downcast_ref::<but_error::Context>()
            .map(|refusal| refusal.code),
        Some(but_error::Code::PreconditionFailed),
        "the state refuses the squash, nothing broke"
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a209f1b (HEAD -> three) commit three
* c0570de (two) commit two
* 8df0fa3 (one) commit one

"#]]
    );

    Ok(())
}

#[test]
fn squash_keeps_target_conflicted_when_it_conflicts_on_the_moved_subject() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("squash-target-conflicts-below-subject", |_| {})?;

    // `b` builds on `x`, so moving `x` up to `r` conflicts `b`, and `r` on top of it.
    let subject_id = repo.rev_parse_single("x")?.detach();
    let target_id = repo.rev_parse_single("r")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepTarget,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let squashed_commit = but_core::Commit::from_id(squashed_id.attach(&repo))?;
    assert!(
        squashed_commit.is_conflicted(),
        "the squashed commit takes a conflicted tree, so it must stay conflicted"
    );
    let entries = squashed_commit
        .tree_id_or_auto_resolution()?
        .object()?
        .into_tree()
        .iter()
        .map(|entry| Ok(entry?.filename().to_string()))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(
        entries,
        ["f.txt"],
        "the conflict representation must not show up as content of the commit"
    );

    Ok(())
}

#[test]
fn squash_across_stacks_subject_into_target() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("ws-ref-ws-commit-two-stacks", |meta| {
            add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            add_stack_with_segments(meta, 2, "B", StackState::InWorkspace, &[]);
        })?;

    let mut ws = graph.into_workspace()?;
    let normalized = visualize_commit_graph_all(&repo)?.replace("  \n", "\n");
    snapbox::assert_data_eq!(
        normalized,
        snapbox::str![[r#"
*   c49e4d8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
| * 09d8e52 (A) A
* | c813d8d (B) B
|/
* 85efbe4 (origin/main, main) M

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        graph_workspace(&ws).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 85efbe4
├── ≡📙:A on 85efbe4 {1}
│   └── 📙:A
│       └── ·09d8e52 (🏘️)
└── ≡📙:B on 85efbe4 {2}
    └── 📙:B
        └── ·c813d8d (🏘️)

"#]]
    );

    let subject_id = repo.rev_parse_single("A")?.detach();
    let target_id = repo.rev_parse_single("B")?.detach();
    let subject_tree = repo.find_commit(subject_id)?.tree_id()?.detach();
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let mut materialized = outcome.rebase.materialize(Default::default())?;
    materialized.refresh_workspace(&repo)?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let squashed_commit = repo.find_commit(squashed_id)?;
    assert_eq!(squashed_commit.message_raw()?, "B\n\nA\n");
    assert_eq!(squashed_commit.tree_id()?, subject_tree);

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   99e4ea1 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * a2dc4c7 (B) B
|/  
* 85efbe4 (origin/main, main, A) M

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        graph_workspace(&ws).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 85efbe4
├── ≡📙:A on 85efbe4 {1}
│   └── 📙:A
└── ≡📙:B on 85efbe4 {2}
    └── 📙:B
        └── ·a2dc4c7 (🏘️)

"#]]
    );

    Ok(())
}

#[test]
fn squash_across_stacks_target_into_subject() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("ws-ref-ws-commit-two-stacks", |meta| {
            add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            add_stack_with_segments(meta, 2, "B", StackState::InWorkspace, &[]);
        })?;

    let mut ws = graph.into_workspace()?;

    let normalized = visualize_commit_graph_all(&repo)?.replace("  \n", "\n");
    snapbox::assert_data_eq!(
        normalized,
        snapbox::str![[r#"
*   c49e4d8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
| * 09d8e52 (A) A
* | c813d8d (B) B
|/
* 85efbe4 (origin/main, main) M

"#]]
        .raw()
    );

    snapbox::assert_data_eq!(
        graph_workspace(&ws).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 85efbe4
├── ≡📙:A on 85efbe4 {1}
│   └── 📙:A
│       └── ·09d8e52 (🏘️)
└── ≡📙:B on 85efbe4 {2}
    └── 📙:B
        └── ·c813d8d (🏘️)

"#]]
    );

    let subject_id = repo.rev_parse_single("B")?.detach();
    let target_id = repo.rev_parse_single("A")?.detach();
    let subject_tree = repo.find_commit(subject_id)?.tree_id()?.detach();
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let mut materialized = outcome.rebase.materialize(Default::default())?;
    materialized.refresh_workspace(&repo)?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let squashed_commit = repo.find_commit(squashed_id)?;
    assert_eq!(squashed_commit.message_raw()?, "A\n\nB\n");
    assert_eq!(squashed_commit.tree_id()?, subject_tree);

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   a2bca63 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
* | 80db672 (A) A
|/  
* 85efbe4 (origin/main, main, B) M

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        graph_workspace(&ws).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 85efbe4
├── ≡📙:A on 85efbe4 {1}
│   └── 📙:A
│       └── ·80db672 (🏘️)
└── ≡📙:B on 85efbe4 {2}
    └── 📙:B

"#]]
    );

    Ok(())
}

#[test]
fn squash_cross_stack_commit_does_not_pull_in_ancestor_tree_state() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("ws-ref-ws-commit-single-stack-double-stack-files", |meta| {
            add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            add_stack_with_segments(meta, 2, "C", StackState::InWorkspace, &["B"]);
        })?;

    let normalized = visualize_commit_graph_all(&repo)?.replace("  \n", "\n");
    snapbox::assert_data_eq!(
        normalized,
        snapbox::str![[r#"
*   c47834b (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
| * 26e45af (A) A
* | 356de85 (C) C
* | f25f65c (B) B
|/
* 893d602 (origin/main, main) M

"#]]
        .raw()
    );

    let mut ws = graph.into_workspace()?;
    let subject_id = repo.rev_parse_single("C")?.detach();
    let target_id = repo.rev_parse_single("A")?.detach();
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![subject_id],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let file_a = repo
        .rev_parse_single(format!("{squashed_id}:file-a").as_str())
        .with_context(|| format!("expected squashed commit {squashed_id} to contain file-a"))?
        .object()
        .with_context(|| {
            format!("expected squashed commit {squashed_id}:file-a to resolve to an object")
        })?;
    assert_eq!(file_a.data.as_bstr(), "a\n");

    let file_c = repo
        .rev_parse_single(format!("{squashed_id}:file-c").as_str())
        .with_context(|| format!("expected squashed commit {squashed_id} to contain file-c"))?
        .object()
        .with_context(|| {
            format!("expected squashed commit {squashed_id}:file-c to resolve to an object")
        })?;
    assert_eq!(file_c.data.as_bstr(), "c\n");

    let missing_file_b = repo
        .rev_parse_single(format!("{squashed_id}:file-b").as_str())
        .expect_err("squashing C into A should not pull in B's file");
    assert!(
        missing_file_b.to_string().contains("file-b"),
        "missing file-b error should mention the absent path"
    );

    Ok(())
}

#[test]
fn squash_cross_stack_commit_with_deeper_stacks_does_not_pull_in_ancestor_tree_state() -> Result<()>
{
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("ws-ref-ws-commit-double-stack-triple-stack-files", |meta| {
            add_stack_with_segments(meta, 1, "D", StackState::InWorkspace, &["A"]);
            add_stack_with_segments(meta, 2, "E", StackState::InWorkspace, &["B", "C"]);
        })?;

    let normalized = visualize_commit_graph_all(&repo)?.replace("  \n", "\n");
    snapbox::assert_data_eq!(
        normalized,
        snapbox::str![[r#"
*   8cf5961 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
| * e352141 (D) D
| * 26e45af (A) A
* | b9b4be4 (E) E
* | 356de85 (C) C
* | f25f65c (B) B
|/
* 893d602 (origin/main, main) M

"#]]
        .raw()
    );

    let a_id = repo.rev_parse_single("A")?.detach();
    let d_id = repo.rev_parse_single("D")?.detach();
    let b_id = repo.rev_parse_single("B")?.detach();
    let c_id = repo.rev_parse_single("C")?.detach();
    let e_id = repo.rev_parse_single("E")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![e_id],
        d_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let normalized = visualize_commit_graph_all(&repo)?.replace("  \n", "\n");
    snapbox::assert_data_eq!(
        normalized,
        snapbox::str![[r#"
*   ccebfa3 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
| * 356de85 (E, C) C
| * f25f65c (B) B
* | 56cb644 (D) D
* | 26e45af (A) A
|/
* 893d602 (origin/main, main) M

"#]]
        .raw()
    );

    let file_a = repo
        .rev_parse_single(format!("{squashed_id}:file-a").as_str())
        .with_context(|| format!("expected squashed commit {squashed_id} to contain file-a"))?
        .object()
        .with_context(|| {
            format!("expected squashed commit {squashed_id}:file-a to resolve to an object")
        })?;
    assert_eq!(
        file_a.data.as_bstr(),
        "a\n",
        "squashed commit should have file A"
    );

    let file_d = repo
        .rev_parse_single(format!("{squashed_id}:file-d").as_str())
        .with_context(|| format!("expected squashed commit {squashed_id} to contain file-d"))?
        .object()
        .with_context(|| {
            format!("expected squashed commit {squashed_id}:file-d to resolve to an object")
        })?;
    assert_eq!(
        file_d.data.as_bstr(),
        "d\n",
        "squashed commit should have file D"
    );

    let file_e = repo
        .rev_parse_single(format!("{squashed_id}:file-e").as_str())
        .with_context(|| format!("expected squashed commit {squashed_id} to contain file-e"))?
        .object()
        .with_context(|| {
            format!("expected squashed commit {squashed_id}:file-e to resolve to an object")
        })?;
    assert_eq!(
        file_e.data.as_bstr(),
        "e\n",
        "squashed commti should have file E"
    );

    let missing_file_b = repo
        .rev_parse_single(format!("{squashed_id}:file-b").as_str())
        .expect_err("squashing E into D should not pull in B's file");
    assert!(
        missing_file_b.to_string().contains("file-b"),
        "missing file-b error should mention the absent path"
    );

    let missing_file_c = repo
        .rev_parse_single(format!("{squashed_id}:file-c").as_str())
        .expect_err("squashing E into D should not pull in C's file");
    assert!(
        missing_file_c.to_string().contains("file-c"),
        "missing file-c error should mention the absent path"
    );

    let file_a_in_a = repo
        .rev_parse_single(format!("{a_id}:file-a").as_str())
        .with_context(|| format!("expected commit A ({a_id}) to contain file-a"))?
        .object()
        .with_context(|| format!("expected commit A ({a_id}):file-a to resolve to an object"))?;
    assert_eq!(
        file_a_in_a.data.as_bstr(),
        "a\n",
        "commit A should have file A"
    );

    let file_a_in_d = repo
        .rev_parse_single(format!("{d_id}:file-a").as_str())
        .with_context(|| format!("expected commit D ({d_id}) to contain file-a"))?
        .object()
        .with_context(|| format!("expected commit D ({d_id}):file-a to resolve to an object"))?;
    assert_eq!(
        file_a_in_d.data.as_bstr(),
        "a\n",
        "commit D should retain file A"
    );

    let file_d_in_d = repo
        .rev_parse_single(format!("{d_id}:file-d").as_str())
        .with_context(|| format!("expected commit D ({d_id}) to contain file-d"))?
        .object()
        .with_context(|| format!("expected commit D ({d_id}):file-d to resolve to an object"))?;
    assert_eq!(
        file_d_in_d.data.as_bstr(),
        "d\n",
        "commit D should have file D"
    );

    let file_b_in_b = repo
        .rev_parse_single(format!("{b_id}:file-b").as_str())
        .with_context(|| format!("expected commit B ({b_id}) to contain file-b"))?
        .object()
        .with_context(|| format!("expected commit B ({b_id}):file-b to resolve to an object"))?;
    assert_eq!(file_b_in_b.data.as_bstr(), "b\n");

    let file_b_in_c = repo
        .rev_parse_single(format!("{c_id}:file-b").as_str())
        .with_context(|| format!("expected commit C ({c_id}) to contain file-b"))?
        .object()
        .with_context(|| format!("expected commit C ({c_id}):file-b to resolve to an object"))?;
    assert_eq!(file_b_in_c.data.as_bstr(), "b\n");

    let file_c_in_c = repo
        .rev_parse_single(format!("{c_id}:file-c").as_str())
        .with_context(|| format!("expected commit C ({c_id}) to contain file-c"))?
        .object()
        .with_context(|| format!("expected commit C ({c_id}):file-c to resolve to an object"))?;
    assert_eq!(file_c_in_c.data.as_bstr(), "c\n");

    let file_b_in_e = repo
        .rev_parse_single(format!("{e_id}:file-b").as_str())
        .with_context(|| format!("expected commit E ({e_id}) to contain file-b"))?
        .object()
        .with_context(|| format!("expected commit E ({e_id}):file-b to resolve to an object"))?;
    assert_eq!(file_b_in_e.data.as_bstr(), "b\n");

    let file_c_in_e = repo
        .rev_parse_single(format!("{e_id}:file-c").as_str())
        .with_context(|| format!("expected commit E ({e_id}) to contain file-c"))?
        .object()
        .with_context(|| format!("expected commit E ({e_id}):file-c to resolve to an object"))?;
    assert_eq!(file_c_in_e.data.as_bstr(), "c\n");

    let file_e_in_e = repo
        .rev_parse_single(format!("{e_id}:file-e").as_str())
        .with_context(|| format!("expected commit E ({e_id}) to contain file-e"))?
        .object()
        .with_context(|| format!("expected commit E ({e_id}):file-e to resolve to an object"))?;
    assert_eq!(
        file_e_in_e.data.as_bstr(),
        "e\n",
        "commit E should have file E"
    );

    Ok(())
}

#[test]
fn squash_all_c_commits_into_second_commit_of_b_keeps_new_file_content() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("three-stacks", |meta| {
            add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            add_stack_with_segments(meta, 2, "B", StackState::InWorkspace, &[]);
            add_stack_with_segments(meta, 3, "C", StackState::InWorkspace, &[]);
        })?;

    let c_top = repo.rev_parse_single("C")?.detach();
    let c_second = repo.rev_parse_single("C~1")?.detach();
    let c_third = repo.rev_parse_single("C~2")?.detach();
    let target_id = repo.rev_parse_single("B~1")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = squash_commits(
        editor,
        vec![c_top, c_second, c_third],
        target_id,
        squash_commits::MessageCombinationStrategy::KeepBoth,
    )?;

    let materialized = outcome.rebase.materialize(Default::default())?;
    let squashed_id = materialized.lookup_pick(outcome.commit_selector)?;

    let new_file_blob = repo
        .rev_parse_single(format!("{squashed_id}:new-file").as_str())?
        .object()?;
    snapbox::assert_data_eq!(
        new_file_blob.data.as_bstr().to_string(),
        snapbox::str![[r#"
1
2
3
4
5
6
7
8
9
10
11
12
13
14
15
16
17
18
19
20
21
22
23
24
25
26
27
28
29
30

"#]]
    );

    Ok(())
}

#[test]
fn squashing_the_last_commit_of_an_unnamed_lane_leaves_the_workspace() -> Result<()> {
    let (_tmp, graph, repo, mut meta, mut db, unnamed) = super::workspace_with_an_unnamed_lane()?;
    let c = repo.rev_parse_single("C")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    squash_commits(
        editor,
        vec![unnamed],
        c,
        but_workspace::commit::squash_commits::MessageCombinationStrategy::KeepTarget,
    )?
    .rebase
    .materialize(Default::default())?
    .refresh_workspace(&repo)?;

    // One stack is left, so `HEAD` is on its branch and the workspace commit is gone.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 9c26731 (HEAD -> C) C
* c813d8d (B) B
* 85efbe4 (origin/main, main) M

"#]]
    );

    Ok(())
}
