//! These tests exercise the add_step, add_edge and remove_edge operations.

use anyhow::Result;
use but_core::Commit;
use but_rebase::graph_rebase::{Editor, LookupStep as _, Step, testing::Testing as _};
use gix::prelude::ObjectIdExt;

use crate::utils::{fixture, fixture_writable, standard_options};

#[test]
fn adding_a_step_returns_a_selector_that_can_be_connected_into_the_graph() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let c = repo.rev_parse_single("HEAD")?.detach();
    let a = repo.rev_parse_single("HEAD~2")?.detach();
    let c_selector = editor.select_commit(c)?;
    let a_selector = editor.select_commit(a)?;

    let mut commit = Commit::from_id(a.attach(&repo))?;
    commit.message = "synthetic parent for c".into();
    commit.parents = vec![].into();
    let new_commit = repo.write_object(commit.inner)?.detach();

    let new_selector = editor.add_step(Step::new_pick(new_commit))?;
    editor.add_edge(c_selector, new_selector, 1)?;
    editor.add_edge(new_selector, a_selector, 0)?;

    let steps_ascii = editor
        .steps_ascii()
        .replace(&new_commit.to_hex_with_len(7).to_string(), "[new]");

    snapbox::assert_data_eq!(
        steps_ascii,
        snapbox::str![[r#"
◎  refs/heads/main
●    120e3a9 c
├─╮
● │  a96434e b
│ ●  [new] synthetic parent for c
├─╯
●  d591dfe a
●  35b8235 base
"#]]
    );

    Ok(())
}

#[test]
fn adding_an_existing_edge_causes_an_error() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("four-commits")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let b = repo.rev_parse_single("HEAD~")?.detach();
    let a = repo.rev_parse_single("HEAD~2")?.detach();
    let b_selector = editor.select_commit(b)?;
    let a_selector = editor.select_commit(a)?;

    let err = editor
        .add_edge(b_selector, a_selector, 0)
        .expect_err("adding an existing edge order should fail");

    assert_eq!(
        err.to_string(),
        "An edge with desired order 0 already exists"
    );

    Ok(())
}

#[test]
fn adding_an_edge_that_introduces_a_cycle_causes_an_error() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("four-commits")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let c = repo.rev_parse_single("HEAD")?.detach();
    let a = repo.rev_parse_single("HEAD~2")?.detach();
    let c_selector = editor.select_commit(c)?;
    let a_selector = editor.select_commit(a)?;

    let err = editor
        .add_edge(a_selector, c_selector, 1)
        .expect_err("adding an edge to an existing descendant should fail");

    assert_eq!(err.to_string(), "BUG: Add edge introduces a cycle");

    Ok(())
}

#[test]
fn adding_a_valid_edge_is_successful() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("merge-in-the-middle")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let b = repo.rev_parse_single("B")?.detach();
    let a_selector = editor.select_commit(a)?;
    let b_selector = editor.select_commit(b)?;

    editor.add_edge(a_selector, b_selector, 1)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/with-inner-merge
●  e8ee978 on top of inner merge
●    2fc288c Merge branch 'B' into with-inner-merge
├─╮
◎ │  refs/heads/A
● │    add59d2 A: 10 lines on top
├───╮
│ ◎ │  refs/heads/B
│ ├─╯
│ ●  984fd1c C: new file with 10 lines
├─╯
◎  refs/heads/main
◎  refs/tags/base (immutable)
●  8f0d338 base
"#]]
    );

    Ok(())
}

#[test]
fn remove_edge_returns_no_orders_when_no_edges_found() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("four-commits")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let c = repo.rev_parse_single("HEAD")?.detach();
    let a = repo.rev_parse_single("HEAD~2")?.detach();
    let c_selector = editor.select_commit(c)?;
    let a_selector = editor.select_commit(a)?;

    editor.remove_edges(c_selector, a_selector)?;

    Ok(())
}

#[test]
fn removing_an_existing_edge_returns_its_order_and_allows_readding_it() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("four-commits")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let b = repo.rev_parse_single("HEAD~")?.detach();
    let a = repo.rev_parse_single("HEAD~2")?.detach();
    let b_selector = editor.select_commit(b)?;
    let a_selector = editor.select_commit(a)?;

    assert_eq!(editor.remove_edges(b_selector, a_selector)?, vec![0]);
    editor.add_edge(b_selector, a_selector, 0)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/main
●  120e3a9 c
●  a96434e b
●  d591dfe a
●  35b8235 base
"#]]
    );

    Ok(())
}

#[test]
fn inserting_a_parent_shifts_the_later_parents() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("merge-in-the-middle")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let merge = editor.select_commit(repo.rev_parse_single("HEAD~")?.detach())?;
    let base = editor.select_commit(repo.rev_parse_single("base")?.detach())?;
    let reference = editor.add_step(Step::new_reference("refs/heads/new".try_into()?))?;
    editor.add_edge(reference, base, 0)?;
    editor.insert_parent(merge, reference, Some(1))?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/with-inner-merge
●  e8ee978 on top of inner merge
●      2fc288c Merge branch 'B' into with-inner-merge
├─┬─╮
◎ │ │  refs/heads/A
● │ │  add59d2 A: 10 lines on top
│ ◎ │  refs/heads/new
│ │ ◎  refs/heads/B
│ │ ●  984fd1c C: new file with 10 lines
├───╯
◎ │  refs/heads/main
◎ │  refs/tags/base (immutable)
├─╯
●  8f0d338 base
"#]]
    );

    Ok(())
}

#[test]
fn frozen_unused_picks_are_not_rewritten() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let c = repo.rev_parse_single("HEAD")?.detach();
    let b = repo.rev_parse_single("HEAD~")?.detach();
    let a = repo.rev_parse_single("HEAD~2")?.detach();
    let main = editor.select_reference("refs/heads/main".try_into()?)?;
    let b_selector = editor.select_commit(b)?;
    let c_selector = editor.select_commit(c)?;

    editor.remove_edges(main, c_selector)?;
    editor.add_edge(main, b_selector, 0)?;
    let mut commit = Commit::from_id(a.attach(&repo))?;
    commit.message = "a, reworded".into();
    editor.amend_pick(a, repo.write_object(commit.inner)?.detach())?;

    editor.freeze_unused_picks()?;
    let outcome = editor.rebase()?;
    assert_ne!(
        outcome.lookup_pick(b_selector)?,
        b,
        "main is on `b`, so it follows its rewritten parent"
    );
    assert_eq!(
        outcome.lookup_pick(c_selector)?,
        c,
        "nothing is on `c` anymore, so it stays as it was"
    );

    Ok(())
}
