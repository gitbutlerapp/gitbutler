use bstr::ByteSlice as _;
use but_rebase::graph_rebase::{
    Editor, LookupStep as _,
    mutate::{InsertSide, RelativeTo},
};
use but_testsupport::{visualize_commit_graph_all, visualize_tree};
use gix::prelude::ObjectIdExt as _;
use snapbox::IntoData as _;

use crate::ref_info::with_workspace_commit::utils::named_writable_scenario_with_description_and_graph as writable_scenario;

/// Revert `sources` on top of branch `A` of a fresh copy of the scenario, and return its
/// repository along with the new commits.
fn revert_onto_a(
    sources: &[&str],
) -> anyhow::Result<(
    but_testsupport::gix_testtools::tempfile::TempDir,
    gix::Repository,
    Vec<gix::ObjectId>,
)> {
    let (tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("landed-commits-to-revert", |_| {})?;
    let mut workspace = graph.into_workspace()?;
    let sources = sources
        .iter()
        .map(|source| Ok(repo.rev_parse_single(*source)?.detach()))
        .collect::<anyhow::Result<Vec<_>>>()?;

    let editor = Editor::create(&mut workspace, &mut meta, &repo, &mut db)?;
    let (rebase, selectors) = but_workspace::commit::revert_commits(
        editor,
        sources,
        RelativeTo::Reference("refs/heads/A".try_into()?),
        InsertSide::Below,
    )?;
    let reverts = selectors
        .into_iter()
        .map(|selector| rebase.lookup_pick(selector))
        .collect::<anyhow::Result<Vec<_>>>()?;
    rebase.materialize(Default::default())?;
    Ok((tmp, repo, reverts))
}

fn message(repo: &gix::Repository, commit: gix::ObjectId) -> anyhow::Result<String> {
    Ok(repo.find_commit(commit)?.message_raw()?.to_string())
}

#[test]
fn a_landed_commit() -> anyhow::Result<()> {
    let (_tmp, repo, reverts) = revert_onto_a(&["main"])?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 13a3f1f (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 9b79733 (A) Revert "edit feature"
* 7fc831e A
* 7954f0e (origin/main, main) edit feature
*   9bfdd75 Merge branch 'topic'
|\  
| * 033d9ac topic 2
| * c4b804d topic 1
|/  
* d68858f add feature
* 03668aa root

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        message(&repo, reverts[0])?,
        snapbox::str![[r#"
Revert "edit feature"

This reverts commit 7954f0ec0a3b47d40060afbac854f013f33591c7.

"#]]
    );
    assert_eq!(
        repo.rev_parse_single("A:feature")?.object()?.data.as_bstr(),
        "one\n",
        "the edit is undone"
    );
    assert_eq!(
        repo.rev_parse_single("A:file-a")?.object()?.data.as_bstr(),
        "a\n",
        "what the branch changed stays"
    );
    Ok(())
}

#[test]
fn a_merge_commit_takes_back_the_whole_branch() -> anyhow::Result<()> {
    let (_tmp, repo, reverts) = revert_onto_a(&["main~1"])?;

    // Both files of the merged branch are gone.
    snapbox::assert_data_eq!(
        visualize_tree(repo.rev_parse_single("A")?).to_string(),
        snapbox::str![[r#"
94c760f
├── base:100644:df967b9 "base/n"
├── feature:100644:f719efd "two/n"
└── file-a:100644:7898192 "a/n"

"#]]
    );
    snapbox::assert_data_eq!(
        message(&repo, reverts[0])?,
        snapbox::str![[r#"
Revert "Merge branch 'topic'"

This reverts commit 9bfdd75860d4791731ac6018e02becf6be616ef7, reversing
changes made to d68858fa642dff7369baf98976905ced7258f62a.

"#]]
    );
    Ok(())
}

#[test]
fn a_root_commit() -> anyhow::Result<()> {
    let (_tmp, repo, reverts) = revert_onto_a(&["main~3"])?;

    // Only the file the root commit added is gone.
    snapbox::assert_data_eq!(
        visualize_tree(repo.rev_parse_single("A")?).to_string(),
        snapbox::str![[r#"
5307edf
├── feature:100644:f719efd "two/n"
├── file-a:100644:7898192 "a/n"
├── topic-1:100644:d00491f "1/n"
└── topic-2:100644:0cfbf08 "2/n"

"#]]
    );
    snapbox::assert_data_eq!(
        message(&repo, reverts[0])?,
        snapbox::str![[r#"
Revert "root"

This reverts commit 03668aa93847780ed68b2db139f27eb7fc27590d.

"#]]
    );
    Ok(())
}

#[test]
fn an_older_commit_that_later_ones_changed_conflicts() -> anyhow::Result<()> {
    let (_tmp, repo, reverts) = revert_onto_a(&["main~2"])?;

    let revert = but_core::Commit::from_id(reverts[0].attach(&repo))?;
    assert!(
        revert.is_conflicted(),
        "it would delete a file that was edited since"
    );
    Ok(())
}

#[test]
fn several_commits_newest_first() -> anyhow::Result<()> {
    let (_tmp, repo, reverts) = revert_onto_a(&["main", "main~2"])?;

    // The file goes away without a conflict, as its edit is undone first.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 05901d5 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 08b44c9 (A) Revert "add feature"
* 9b79733 Revert "edit feature"
* 7fc831e A
* 7954f0e (origin/main, main) edit feature
*   9bfdd75 Merge branch 'topic'
|\  
| * 033d9ac topic 2
| * c4b804d topic 1
|/  
* d68858f add feature
* 03668aa root

"#]]
        .raw()
    );
    assert!(
        repo.rev_parse_single("A:feature").is_err(),
        "both commits are undone"
    );
    assert_eq!(reverts.len(), 2, "each source gets its own commit");
    Ok(())
}

#[test]
fn a_revert_reapplies_what_it_reverted() -> anyhow::Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("landed-commits-to-revert", |_| {})?;
    let mut workspace = graph.into_workspace()?;
    let edit = repo.rev_parse_single("main")?.detach();
    let a_ref = gix::refs::FullName::try_from("refs/heads/A")?;

    let mut source = edit;
    let mut messages = String::new();
    for _ in 0..3 {
        let editor = Editor::create(&mut workspace, &mut meta, &repo, &mut db)?;
        let (rebase, selectors) = but_workspace::commit::revert_commits(
            editor,
            [source],
            RelativeTo::Reference(a_ref.clone()),
            InsertSide::Below,
        )?;
        source = rebase.lookup_pick(selectors[0])?;
        rebase
            .materialize(Default::default())?
            .refresh_workspace(&repo)?;
        messages += message(&repo, source)?.lines().next().unwrap_or_default();
        messages += "\n";
    }

    snapbox::assert_data_eq!(
        messages,
        snapbox::str![[r#"
Revert "edit feature"
Reapply "edit feature"
Revert "Reapply "edit feature""

"#]]
    );
    assert_eq!(
        repo.rev_parse_single("A:feature")?.object()?.data.as_bstr(),
        "one\n",
        "reverting three times is reverting once"
    );

    let editor = Editor::create(&mut workspace, &mut meta, &repo, &mut db)?;
    let err = but_workspace::commit::revert_commits(
        editor,
        [edit],
        RelativeTo::Reference(a_ref),
        InsertSide::Below,
    )
    .expect_err("it is reverted already");
    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Nothing to revert: 7954f0e has no changes left to undo"]
    );
    Ok(())
}

#[test]
fn a_commit_that_is_not_there_is_refused() -> anyhow::Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("landed-commits-to-revert", |_| {})?;
    let mut workspace = graph.into_workspace()?;
    let a = repo.rev_parse_single("A")?.detach();
    let before = visualize_commit_graph_all(&repo)?;

    let editor = Editor::create(&mut workspace, &mut meta, &repo, &mut db)?;
    let err = but_workspace::commit::revert_commits(
        editor,
        [a],
        RelativeTo::Commit(a),
        InsertSide::Below,
    )
    .expect_err("there is nothing to undo below the commit itself");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str![
            "7fc831e isn't in the history the revert goes on. If it landed upstream, update the workspace first"
        ]
    );
    assert_eq!(
        err.downcast_ref::<but_error::Context>()
            .map(|context| context.code),
        Some(but_error::Code::PreconditionFailed),
        "callers can tell the refusal from a failure"
    );
    assert_eq!(
        visualize_commit_graph_all(&repo)?,
        before,
        "nothing changed"
    );
    Ok(())
}
