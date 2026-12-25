use but_gerrit::{parse::PushOutput, record_push_metadata};
use but_project_handle::{ProjectSignal, process_sentinel_token};
use snapbox::str;

#[test]
fn record_push_metadata_fallback_url() -> anyhow::Result<()> {
    let (repo, _tmp_writable_for_database) =
        but_testsupport::writable_scenario("one-commit-with-gerrit-remote");
    snapbox::assert_data_eq!(
        but_testsupport::visualize_commit_graph_all(&repo)?,
        str![[r#"
* 7923fae (HEAD -> main) commit with gitbutler change-id

"#]]
    );

    let repo = gix::open(repo.path())?;
    let commit_id = but_testsupport::id_by_rev(&repo, "7923fae");
    let candidate_ids = vec![commit_id.detach()];
    let push_output = PushOutput {
        success: true,
        warnings: vec![],
        changes: vec![], // Empty changes to trigger fallback
        processing_info: None,
    };

    let change_id = but_core::Commit::from_id(commit_id)?
        .headers()
        .expect("gb header are set")
        .change_id
        .expect("commit has change id");
    let ctx = but_ctx::Context::from_repo_for_testing(repo)?;
    let repo = ctx.repo.get()?;
    let mut db = ctx.db.get_cache_mut()?;
    let signal = ctx
        .project_data_dir
        .join(ProjectSignal::Workspace.file_name());
    assert!(
        !signal.try_exists()?,
        "opening the database does not signal a push"
    );
    record_push_metadata(&repo, &mut db, candidate_ids, push_output)?;
    assert_eq!(
        std::fs::read_to_string(signal)?,
        process_sentinel_token(),
        "recording a Gerrit push notifies other clients without a tracking ref update"
    );

    let reader = but_db::DbHandle::open_existing_read_only_in_directory(&ctx.project_data_dir)?
        .expect("another client can open the project database");
    let db = reader.gerrit_metadata();
    let meta = db
        .get(&change_id.to_string())?
        .expect("Metadata should be recorded");

    snapbox::assert_data_eq!(
        format!("{:#?}", meta),
        str![[r#"
GerritMeta {
    change_id: "00000000-0000-0000-0000-000000000001",
    commit_id: "7923faec4760ee74d7ad794892766d1b9b00ca96",
    review_url: "https://gerrithost/q/I10c56efd90c998f406d4e0b99d9c58feeaf896c5",
...
}
"#]]
    );

    Ok(())
}
