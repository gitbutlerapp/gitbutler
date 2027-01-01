use but_core::RefMetadata;
use but_testsupport::{id_by_rev, invoke_bash, visualize_commit_graph_all};
use snapbox::prelude::*;

use super::target_meta;
use crate::{
    support::graph_dag,
    utils::{
        StackState, add_stack, in_memory_meta, read_only_in_memory_scenario, standard_options,
    },
};

#[test]
fn walk_stops_below_the_target_commit() -> anyhow::Result<()> {
    let (repo, meta, mut db) = read_only_in_memory_scenario("history-below-target")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 6bfd487 (HEAD -> A) A
* 203882d (origin/main, main) M
* 75fb04b old-2
* cb41913 old-1

"#]]
    );
    let ws = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        target_meta(&repo),
        &mut db,
        standard_options(),
    )?
    .validated()?
    .into_workspace()?;

    let graph = but_graph::nosegment::workspace_segment_graph(
        &ws,
        &repo,
        &*meta,
        vec![repo.head_id()?.detach()],
    )?;
    let mut subjects = Vec::new();
    for sidx in graph.segments() {
        for commit in &graph[sidx].commits {
            subjects.push(
                repo.find_commit(commit.id)?
                    .message()?
                    .summary()
                    .to_string(),
            );
        }
    }
    subjects.sort();
    assert_eq!(
        subjects,
        ["A", "M", "old-2"],
        "the walk ends right below the target commit, which no tip needs it to go past"
    );
    Ok(())
}

#[test]
fn commits_limit_bounds_only_a_walk_without_target_commit() -> anyhow::Result<()> {
    let (repo, meta, _db) = read_only_in_memory_scenario("history-below-target")?;
    let head_ref = repo.head_name()?;
    let head_id = repo.head_id()?.detach();
    // The first commit, so the walk down to it takes longer than the limit.
    let target_commit_id = repo.rev_parse_single("A~3")?.detach();
    // No target branch, so the target commit isn't walked as a head that the limit can't cut.
    let subjects = |target_commit_id| -> anyhow::Result<Vec<String>> {
        let graph = but_graph::nosegment::segment_graph(
            &repo,
            &*meta,
            but_graph::init::Overlay::default(),
            Default::default(),
            head_ref.as_ref().map(|name| name.as_ref()),
            Some(head_id),
            vec![head_id],
            Vec::new(),
            target_commit_id,
            false,
            Some(1),
        )?;
        let mut subjects = Vec::new();
        for sidx in graph.segments() {
            for commit in &graph[sidx].commits {
                subjects.push(
                    repo.find_commit(commit.id)?
                        .message()?
                        .summary()
                        .to_string(),
                );
            }
        }
        subjects.sort();
        Ok(subjects)
    };

    assert_eq!(
        subjects(None)?,
        ["A", "M"],
        "without a target commit, the walk stops after the limit, at a commit that keeps its parents"
    );
    assert_eq!(
        subjects(Some(target_commit_id))?,
        ["A", "M", "old-1", "old-2"],
        "the target commit bounds the walk instead of the limit"
    );
    Ok(())
}

#[test]
fn worktree_lane_lands_on_the_target_commit_beside_another_worktree() -> anyhow::Result<()> {
    use but_graph::petgraph::{Direction, visit::EdgeRef};
    let (repo, meta, mut db) =
        read_only_in_memory_scenario("worktree-merged-beside-worktree-on-target")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   bc6525f (origin/main) merge feature
|\  
| * ba2a20b (feature) F2
| * fe8cdb4 F1
* | ce9073f other
|/  
* 965998b (HEAD -> main, idle) base

"#]]
        .raw()
    );
    // Adoption already ran, so the fixture worktrees count as active.
    db.worktree_meta_mut().mark_adopted()?;
    let project_meta = but_core::ref_metadata::ProjectMeta {
        target_commit_id: Some(id_by_rev(&repo, "main").detach()),
        target_ref: Some(but_core::ref_metadata::LocalRefName::new(
            "refs/heads/main".try_into()?,
        )?),
        ..Default::default()
    };
    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        project_meta,
        &mut db,
        but_graph::init::Options {
            worktrees: true,
            ..standard_options()
        },
    )?
    .validated()?;
    // With `idle` on `base` too, `main` owns no commit there, yet `feature` lands on `base`
    // rather than on `main`, which the main checkout has there.
    snapbox::assert_data_eq!(
        graph_dag(&graph),
        snapbox::str![[r#"
◎  feature[📁worktree-merged-beside-worktree-on-target-feature]
│ ◎  idle[📁worktree-merged-beside-worktree-on-target-idle]
│ │ ◎  origin/main
│ │ ●  🟣bc6525f (✓)
╭───┤
│ │ ●  🟣ce9073f (✓)
│ │ ◎  👉main[🌳@repo] <> origin/main
│ ├─╯
● │  ·ba2a20b (⌂|✓)
● │  ·fe8cdb4 (⌂|✓)
├─╯
●  🏁·965998b (⌂|✓)
"#]]
    );

    let feature_lane = graph.segment_id_by_commit_id(id_by_rev(&repo, "feature~1").detach())?;
    let lands_on: Vec<_> = graph
        .edges_directed(feature_lane, Direction::Outgoing)
        .map(|edge| &graph[edge.target()])
        .collect();
    assert_eq!(
        lands_on
            .iter()
            .map(|segment| (
                segment.ref_name().map(ToOwned::to_owned),
                segment.commits.first().map(|commit| commit.id)
            ))
            .collect::<Vec<_>>(),
        [(None, Some(id_by_rev(&repo, "main").detach()))],
        "the editor rebases `feature` only with what moves `base`, not with `main`"
    );
    Ok(())
}

#[test]
fn a_repeated_parent_of_the_workspace_commit_is_no_lane_of_its_own() -> anyhow::Result<()> {
    let (repo, mut meta, mut db) =
        read_only_in_memory_scenario("ws/workspace-with-repeated-parents")?;
    add_stack(&mut meta, 0, "empty", StackState::InWorkspace);
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);

    let ws = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        target_meta(&repo),
        &mut db,
        standard_options(),
    )?
    .validated()?
    .into_workspace()?;
    assert_eq!(
        (ws.stacks.iter())
            .map(|stack| stack.ref_name().map(|name| name.shorten().to_string()))
            .collect::<Vec<_>>(),
        [Some("empty".to_owned()), Some("A".to_owned())],
        "each stack is there once"
    );
    Ok(())
}

#[test]
fn damaged_references_are_skipped() -> anyhow::Result<()> {
    let tmp = but_testsupport::gix_testtools::scripted_fixture_writable("scenarios.sh")
        .map_err(anyhow::Error::from_boxed)?;
    let repo = but_testsupport::open_repo(&tmp.path().join("history-below-target"))?;
    // What's packed must not stand in for it, as it's outdated.
    invoke_bash("git branch damaged; git pack-refs --all", &repo);
    std::fs::create_dir_all(repo.git_dir().join("refs/heads"))?;
    std::fs::create_dir_all(repo.git_dir().join("refs/remotes/origin"))?;
    std::fs::write(repo.git_dir().join("refs/heads/damaged"), "")?;
    std::fs::write(repo.git_dir().join("refs/remotes/origin/damaged"), "")?;

    let meta = in_memory_meta(repo.git_dir())?;
    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        target_meta(&repo),
        &mut but_testsupport::in_memory_db(),
        standard_options(),
    )?
    .validated()?;
    // Neither damaged branch shows, nor what was packed for `damaged` before.
    snapbox::assert_data_eq!(
        graph_dag(&graph),
        snapbox::str![[r#"
◎  👉A[🌳]
●  ·6bfd487 (⌂)
│ ◎  origin/main
├─╯
◎  main <> origin/main
●  ·203882d (⌂|✓)
●  ✂·75fb04b (⌂|✓)
"#]]
    );
    Ok(())
}

fn open(repo: &gix::Repository, meta: &impl RefMetadata) -> Result<(), String> {
    but_testsupport::graph_from_head(
        repo,
        meta,
        target_meta(repo),
        &mut but_testsupport::in_memory_db(),
        standard_options(),
    )
    .map(drop)
    .map_err(|err| err.to_string())
}

#[test]
fn a_reference_whose_commit_is_missing_is_an_error_only_if_needed() -> anyhow::Result<()> {
    let tmp = but_testsupport::gix_testtools::scripted_fixture_writable("scenarios.sh")
        .map_err(anyhow::Error::from_boxed)?;
    let repo = but_testsupport::open_repo(&tmp.path().join("ws/reproduce-11483"))?;
    invoke_bash("git branch unapplied A", &repo);
    let mut meta = in_memory_meta(repo.git_dir())?;
    add_stack(&mut meta, 0, "A", StackState::InWorkspace);
    add_stack(&mut meta, 1, "unapplied", StackState::Inactive);

    let open_without_commit_of = |name: &str| -> anyhow::Result<_> {
        let path = repo.git_dir().join(name);
        let content = std::fs::read(&path).ok();
        std::fs::write(&path, "1111111111111111111111111111111111111111\n")?;
        let res = open(&repo, &*meta);
        match content {
            Some(content) => std::fs::write(&path, content)?,
            None => std::fs::remove_file(&path)?,
        }
        Ok(res)
    };
    for name in ["refs/heads/unapplied", "refs/remotes/origin/unapplied"] {
        assert_eq!(open_without_commit_of(name)?, Ok(()), "{name} is left out");
    }
    for name in [
        "refs/heads/A",
        "refs/remotes/origin/A",
        "refs/heads/main",
        "refs/remotes/origin/main",
    ] {
        open_without_commit_of(name)?.expect_err("commands that need it would stop halfway");
    }
    Ok(())
}

#[test]
fn a_damaged_target_or_branch_of_a_worktree_is_an_error() -> anyhow::Result<()> {
    let tmp = but_testsupport::gix_testtools::scripted_fixture_writable("scenarios.sh")
        .map_err(anyhow::Error::from_boxed)?;
    let repo = but_testsupport::open_repo(&tmp.path().join("ws/reproduce-11483"))?;
    invoke_bash(
        "git branch linked main; git branch below main; git branch other main; git worktree add ../linked linked",
        &repo,
    );
    let mut meta = but_meta::BranchOrderMetadata::from_path(repo.git_dir())?;
    meta.set_branch_stack_order(&[
        "refs/heads/linked".try_into()?,
        "refs/heads/below".try_into()?,
    ])?;
    std::fs::write(repo.git_dir().join("refs/heads/other"), "")?;
    open(&repo, &meta).expect("it's checked out nowhere");
    for name in [
        "refs/heads/linked",
        "refs/heads/below",
        "refs/heads/main",
        "refs/remotes/origin/main",
    ] {
        let path = repo.git_dir().join(name);
        let content = std::fs::read(&path)?;
        std::fs::write(&path, "")?;
        let err = open(&repo, &meta).expect_err("commands that need it would stop halfway");
        assert!(
            err.contains(&format!("\"{name}\" could not be")),
            "the error names the damaged file: {err}"
        );
        std::fs::write(&path, content)?;
    }
    open(&repo, &meta).expect("all are repaired");
    Ok(())
}

#[test]
fn a_damaged_reference_of_the_workspace_or_checked_out_stack_is_an_error() -> anyhow::Result<()> {
    let refused = snapbox::str![[r#"The reference at "refs/heads/A" could not be decoded[..]"#]];

    let tmp = but_testsupport::gix_testtools::scripted_fixture_writable("scenarios.sh")
        .map_err(anyhow::Error::from_boxed)?;
    let repo = but_testsupport::open_repo(&tmp.path().join("ws/reproduce-11483"))?;
    std::fs::write(repo.git_dir().join("refs/heads/A"), "")?;

    let mut meta = in_memory_meta(repo.git_dir())?;
    open(&repo, &*meta).expect("A isn't applied");
    add_stack(&mut meta, 0, "A", StackState::InWorkspace);
    let err = open(&repo, &*meta).expect_err("a commit on B would take A out of the workspace");
    // The error names the applied branch's file.
    snapbox::assert_data_eq!(err, refused.clone());

    // Its file can have a decomposed name on macOS.
    std::fs::write(repo.git_dir().join("refs/heads/a\u{308}"), "")?;
    let mut meta = in_memory_meta(repo.git_dir())?;
    add_stack(&mut meta, 0, "\u{e4}", StackState::InWorkspace);
    open(&repo, &*meta).expect_err("that's the same branch");

    std::fs::write(repo.git_dir().join("HEAD"), "ref: refs/heads/B")?;
    let mut meta = but_meta::BranchOrderMetadata::from_path(repo.git_dir())?;
    open(&repo, &meta).expect("A isn't stacked with B");
    meta.set_branch_stack_order(&["refs/heads/B".try_into()?, "refs/heads/A".try_into()?])?;
    let err = open(&repo, &meta).expect_err("amending below A would leave it on its old commits");
    // The same for a branch stacked with the checked-out one.
    snapbox::assert_data_eq!(err, refused);

    invoke_bash("git worktree add -f ../linked B", &repo);
    let linked = but_testsupport::open_repo(&tmp.path().join("ws/linked"))?;
    let err = open(&linked, &meta).expect_err("it's the same from a linked worktree");
    // There, the path starts from the worktree's own Git folder.
    snapbox::assert_data_eq!(
        err,
        snapbox::str![[r#"The reference at "../../refs/heads/A" could not be decoded[..]"#]]
    );
    Ok(())
}

#[test]
fn a_branch_renamed_in_case_is_there_once() -> anyhow::Result<()> {
    let tmp = but_testsupport::gix_testtools::scripted_fixture_writable("scenarios.sh")
        .map_err(anyhow::Error::from_boxed)?;
    let repo = but_testsupport::open_repo(&tmp.path().join("ws/reproduce-11483"))?;
    std::fs::write(repo.git_dir().join("refs/heads/damaged"), "")?;
    let mut meta = in_memory_meta(repo.git_dir())?;
    // Where the file system ignores case, looking this up still finds the file of `A`.
    add_stack(&mut meta, 0, "a", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        target_meta(&repo),
        &mut but_testsupport::in_memory_db(),
        standard_options(),
    )?;
    assert!(
        graph
            .segment_by_ref_name("refs/heads/A".try_into()?)
            .is_some(),
        "the branch is there under the name its file has"
    );
    assert!(
        graph
            .segment_by_ref_name("refs/heads/a".try_into()?)
            .is_none(),
        "and not again under the name it had before"
    );

    if repo.filesystem_options()?.ignore_case {
        std::fs::write(repo.git_dir().join("refs/heads/A"), "")?;
        open(&repo, &*meta).expect_err("it's the applied branch that's damaged");
    }
    Ok(())
}
