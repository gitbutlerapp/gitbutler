use snapbox::IntoData;
use std::vec;

use anyhow::{Result, bail};
use bstr::ByteSlice;
use but_core::{ChangeId, Commit, commit::Headers};
use but_error::{AnyhowContextExt, Code};
use but_graph::init::Options;
use but_testsupport::gix_testtools::tempfile::TempDir;
use but_testsupport::{
    CommandExt, InMemoryRefMetadata, git, visualize_commit_graph_all, visualize_tree,
};
use but_workspace::branch::integrate_branch_upstream::{
    BranchIntegrationStrategy, InitialBranchIntegration, IntegrationDivergenceCommit,
    IntegrationDivergenceTargetRelation, InteractiveIntegration, InteractiveIntegrationStep,
    get_initial_integration_steps_for_branch, integrate_branch_with_steps,
};
use but_workspace::resolve_tracking_branch_ref_name;
use gix::prelude::ObjectIdExt;

use crate::{
    ref_info::with_workspace_commit::utils::{
        StackState, add_stack_with_segments, named_writable_scenario_with_description_and_graph,
    },
    utils::{read_only_in_memory_scenario, read_only_in_memory_scenario_named},
};

fn normalized_graph_snapshot(repo: &gix::Repository) -> Result<String> {
    let rendered = visualize_commit_graph_all(repo)?;
    Ok(rendered
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n"))
}

fn normalized_tree_snapshot(tree_id: gix::ObjectId, repo: &gix::Repository) -> Result<String> {
    Ok(visualize_tree(tree_id.attach(repo))
        .to_string()
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n"))
}

fn labeled_integration_snapshot(
    integration: &InteractiveIntegration,
    labels: &[(gix::ObjectId, &str)],
) -> String {
    let mut out = String::new();
    out.push_str("merge-base ");
    out.push_str(&label_for(integration.merge_base, labels));
    out.push('\n');

    for step in &integration.steps {
        match step {
            InteractiveIntegrationStep::Pick { commit_id } => {
                out.push_str("pick ");
                out.push_str(&label_for(*commit_id, labels));
            }
            InteractiveIntegrationStep::Merge { commit_id } => {
                out.push_str("merge ");
                out.push_str(&label_for(*commit_id, labels));
            }
            InteractiveIntegrationStep::Squash { commits, message } => {
                out.push_str("squash");
                for commit_id in commits {
                    out.push(' ');
                    out.push_str(&label_for(*commit_id, labels));
                }
                if let Some(message) = message {
                    out.push_str(" | message=");
                    out.push_str(&format!("{message:?}"));
                }
            }
        }
        out.push('\n');
    }

    out.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn labeled_divergence_snapshot(
    initial: &InitialBranchIntegration,
    labels: &[(gix::ObjectId, &str)],
) -> String {
    fn render_commit(
        prefix: &str,
        commit: &IntegrationDivergenceCommit,
        labels: &[(gix::ObjectId, &str)],
    ) -> String {
        let refs = if commit.refs.is_empty() {
            String::new()
        } else {
            format!(" ({})", commit.refs.join(", "))
        };
        let relation = match &commit.target_relation {
            IntegrationDivergenceTargetRelation::NotIntegrated => String::new(),
            IntegrationDivergenceTargetRelation::HistoricallyIntegrated { target_commit_id } => {
                format!(
                    " [historically-integrated:{}]",
                    label_for(*target_commit_id, labels)
                )
            }
        };
        format!(
            "{prefix}{}{}{} {}",
            label_for(commit.id, labels),
            refs,
            relation,
            commit.subject
        )
    }

    let mut out = Vec::new();
    for commit in &initial.divergence.local_only {
        out.push(render_commit("* ", commit, labels));
    }
    for commit in &initial.divergence.upstream_only {
        let prefix = if initial.divergence.local_only.is_empty() {
            "* "
        } else {
            "| * "
        };
        out.push(render_commit(prefix, commit, labels));
    }
    if !initial.divergence.local_only.is_empty() && !initial.divergence.upstream_only.is_empty() {
        out.push("|/".into());
    }
    out.push(render_commit("* ", &initial.divergence.merge_base, labels));
    out.join("\n")
}

fn labeled_graph_snapshot(
    repo: &gix::Repository,
    labels: &[(gix::ObjectId, &str)],
) -> Result<String> {
    let mut snapshot = normalized_graph_snapshot(repo)?;
    for (id, label) in labels {
        let short_id = id.to_string();
        let short_id = &short_id[..7];
        snapshot = snapshot.replace(short_id, label);
    }
    Ok(snapshot)
}

fn label_for(id: gix::ObjectId, labels: &[(gix::ObjectId, &str)]) -> String {
    labels
        .iter()
        .find_map(|(candidate, label)| (*candidate == id).then_some(*label))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| id.to_string())
}

fn initial_integration_for_branch(
    ref_name: &gix::refs::FullNameRef,
    repo: &gix::Repository,
    target_ref_name: Option<&gix::refs::FullNameRef>,
) -> Result<InitialBranchIntegration> {
    initial_integration_for_branch_with_strategy(
        ref_name,
        repo,
        target_ref_name,
        BranchIntegrationStrategy::PullRebase,
    )
}

fn initial_integration_for_branch_with_strategy(
    ref_name: &gix::refs::FullNameRef,
    repo: &gix::Repository,
    target_ref_name: Option<&gix::refs::FullNameRef>,
    strategy: BranchIntegrationStrategy,
) -> Result<InitialBranchIntegration> {
    let mut meta = InMemoryRefMetadata::default();
    let graph = integration_graph_for_branch(ref_name, repo, target_ref_name, &meta)?;
    let mut workspace = graph.into_workspace()?;
    let mut db = but_testsupport::in_memory_db();
    get_initial_integration_steps_for_branch(
        ref_name,
        strategy,
        &mut workspace,
        &mut meta,
        repo,
        &mut db,
    )
}

fn integration_graph_for_branch(
    ref_name: &gix::refs::FullNameRef,
    repo: &gix::Repository,
    target_ref_name: Option<&gix::refs::FullNameRef>,
    meta: &InMemoryRefMetadata,
) -> Result<but_graph::Graph> {
    // These tests never exercise worktree discovery, so the database stands alone.
    let mut db = but_testsupport::in_memory_db();
    if let Some(target_ref_name) = target_ref_name {
        let head = repo.head()?;
        let (head_id, head_ref_name) = match head.detach_repo() {
            gix::HeadOwned::Symbolic(reference) => {
                let ref_name = reference.name;
                let head_id = repo.find_reference(ref_name.as_ref())?.id().detach();
                (head_id, Some(ref_name))
            }
            gix::HeadOwned::Detached { target, peeled } => (peeled.unwrap_or(target), None),
            gix::HeadOwned::Unborn(_) => bail!("test repositories should not be unborn"),
        };
        let target_id = repo.find_reference(target_ref_name)?.id().detach();
        let project_meta = but_core::ref_metadata::ProjectMeta {
            target_ref: Some(but_core::ref_metadata::resolve_local_target(
                target_ref_name,
                repo,
            )?),
            target_commit_id: Some(target_id),
            ..Default::default()
        };
        let upstream_ref_name = resolve_tracking_branch_ref_name(ref_name, repo, &project_meta)?;
        let upstream_id = repo
            .find_reference(upstream_ref_name.as_ref())?
            .id()
            .detach();
        let options = Options::limited();
        Ok(but_graph::nosegment::workspace(
            repo,
            meta,
            but_graph::init::Overlay::default(),
            project_meta,
            head_ref_name.as_ref().map(|name| name.as_ref()),
            Some(head_id),
            [upstream_id, target_id],
            Vec::new(),
            options.collect_tags,
            options.commits_limit_hint,
        )?
        .graph)
    } else if let Ok(upstream_ref_name) =
        resolve_tracking_branch_ref_name(ref_name, repo, &Default::default())
    {
        let head = repo.head()?;
        let (head_id, head_ref_name) = match head.detach_repo() {
            gix::HeadOwned::Symbolic(reference) => {
                let ref_name = reference.name;
                let head_id = repo.find_reference(ref_name.as_ref())?.id().detach();
                (head_id, Some(ref_name))
            }
            gix::HeadOwned::Detached { target, peeled } => (peeled.unwrap_or(target), None),
            gix::HeadOwned::Unborn(_) => bail!("test repositories should not be unborn"),
        };
        let upstream_id = repo
            .find_reference(upstream_ref_name.as_ref())?
            .id()
            .detach();
        let options = Options::limited();
        Ok(but_graph::nosegment::workspace(
            repo,
            meta,
            but_graph::init::Overlay::default(),
            Default::default(),
            head_ref_name.as_ref().map(|name| name.as_ref()),
            Some(head_id),
            [upstream_id],
            Vec::new(),
            options.collect_tags,
            options.commits_limit_hint,
        )?
        .graph)
    } else {
        but_testsupport::graph_from_head(
            repo,
            meta,
            Default::default(),
            &mut db,
            Options::limited(),
        )
    }
}

fn integration_workspace_for_branch(
    ref_name: &gix::refs::FullNameRef,
    repo: &gix::Repository,
    target_ref_name: Option<&gix::refs::FullNameRef>,
) -> Result<(but_graph::Workspace, InMemoryRefMetadata)> {
    let meta = InMemoryRefMetadata::default();
    let graph = integration_graph_for_branch(ref_name, repo, target_ref_name, &meta)?;
    Ok((graph.into_workspace()?, meta))
}

#[test]
fn errors_when_branch_has_no_tracking_branch() -> Result<()> {
    let repo = read_only_in_memory_scenario("merge-with-two-branches-line-offset")
        .expect("fixture repo should be available");

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
*   2a6d103 (HEAD -> merge) Merge branch 'A' into merge
|\
| * 7f389ed (A) add 10 to the beginning
* | 91ef6f6 (B) add 10 to the end
|/
* ff045ef (main) init
"#]]
        .raw()
    );

    let err = initial_integration_for_branch(r("refs/heads/A"), &repo, None)
        .expect_err("branch without tracking must fail");

    assert!(
        err.to_string().contains("has no tracking branch"),
        "unexpected error: {err:#}"
    );

    Ok(())
}

#[test]
fn unrelated_tracking_history_is_an_actionable_precondition_failure() -> Result<()> {
    // A writable copy: the unrelated root and the retargeted remote ref are written to disk
    // and must not leak into the shared read-only fixture.
    let tmp = but_testsupport::gix_testtools::scripted_fixture_writable(
        "scenario/with-remotes-no-workspace.sh",
    )
    .map_err(anyhow::Error::from_boxed)?;
    let mut repo = but_testsupport::open_repo(&tmp.path().join("remote-diverged"))?;
    configure_tracking_for_branch_a(&mut repo)?;
    let unrelated = repo.commit(
        "refs/heads/unrelated",
        "unrelated root",
        repo.object_hash().empty_tree(),
        std::iter::empty::<gix::ObjectId>(),
    )?;
    repo.reference(
        "refs/remotes/origin/A",
        unrelated,
        gix::refs::transaction::PreviousValue::Any,
        "test",
    )?;

    let err = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )
    .expect_err("unrelated tracking history must fail before integration");

    assert_eq!(
        err.custom_context().map(|context| context.code),
        Some(Code::PreconditionFailed),
        "the caller needs a typed, recoverable precondition failure: {err:#}"
    );
    assert!(
        err.to_string().contains(
            "Fetch the missing history or choose a branch with shared first-parent history"
        ),
        "the error must name the missing first-parent boundary and how to recover: {err:#}"
    );
    Ok(())
}

#[test]
fn checked_out_branch_with_a_padding_commit_can_be_integrated() -> Result<()> {
    let tmp = but_testsupport::gix_testtools::scripted_fixture_writable(
        "scenario/with-remotes-no-workspace.sh",
    )
    .map_err(anyhow::Error::from_boxed)?;
    let mut repo = but_testsupport::open_repo(&tmp.path().join("remote-diverged"))?;
    configure_tracking_for_branch_a(&mut repo)?;
    let local_tip = repo.rev_parse_single("A")?.detach();
    let upstream_tip = repo.rev_parse_single("origin/A")?.detach();
    git(&repo)
        .args(["commit", "--allow-empty", "-m"])
        .arg(but_core::commit::padding::TITLE)
        .run();

    for shares_its_commit in [false, true] {
        if shares_its_commit {
            git(&repo).args(["branch", "other"]).run();
        }
        let initial = initial_integration_for_branch(
            r("refs/heads/A"),
            &repo,
            Some(r("refs/remotes/origin/main")),
        )?;
        assert_eq!(
            pick_step_ids(&initial.integration.steps),
            [upstream_tip, local_tip],
            "the padding commit isn't one of the branch's commits, shares_its_commit={shares_its_commit}"
        );
    }
    Ok(())
}

#[test]
fn partitions_diverged_branch_into_application_order() -> Result<()> {
    let mut repo =
        read_only_in_memory_scenario_named("with-remotes-no-workspace", "remote-diverged")?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 1a265a4 (HEAD -> A) local change in A
| * 89cc2d3 (origin/A) change in A
|/
* d79bba9 new file in A
* c166d42 (origin/main, origin/HEAD, main) init-integration
"#]]
    );

    let local_tip = repo.rev_parse_single("A")?.detach();
    let upstream_tip = repo.rev_parse_single("origin/A")?.detach();
    let merge_base = repo.rev_parse_single("A~1")?.detach();
    configure_tracking_for_branch_a(&mut repo)?;

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (local_tip, "local-tip"),
                (upstream_tip, "upstream-tip"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick upstream-tip
pick local-tip
"#]]
    );

    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(
            &initial,
            &[
                (merge_base, "merge-base"),
                (local_tip, "local-tip"),
                (upstream_tip, "upstream-tip"),
            ]
        ),
        snapbox::str![[r#"
* local-tip (A) local change in A
| * upstream-tip (origin/A) change in A
|/
* merge-base new file in A
"#]]
    );

    let step_ids = pick_step_ids(&initial.integration.steps);

    assert_eq!(
        step_ids,
        vec![upstream_tip, local_tip],
        "expected application order to replay the upstream commit before the local tip"
    );
    Ok(())
}

#[test]
fn falls_back_to_unique_remote_branch_without_tracking_config() -> Result<()> {
    let repo = read_only_in_memory_scenario_named("with-remotes-no-workspace", "remote-diverged")?;

    let local_tip = repo.rev_parse_single("A")?.detach();
    let upstream_tip = repo.rev_parse_single("origin/A")?.detach();
    let merge_base = repo.rev_parse_single("A~1")?.detach();

    let initial = initial_integration_for_branch(r("refs/heads/A"), &repo, None)?;

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (local_tip, "local-tip"),
                (upstream_tip, "upstream-tip"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick upstream-tip
pick local-tip
"#]]
    );

    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(
            &initial,
            &[
                (merge_base, "merge-base"),
                (local_tip, "local-tip"),
                (upstream_tip, "upstream-tip"),
            ]
        ),
        snapbox::str![[r#"
* local-tip (A) local change in A
| * upstream-tip (origin/A) change in A
|/
* merge-base new file in A
"#]]
    );

    Ok(())
}

#[test]
fn keeps_graph_truth_even_when_change_ids_match() -> Result<()> {
    let mut repo = read_only_in_memory_scenario_named(
        "journey03",
        "01-rewritten-local-commit-is-paired-with-remote",
    )?;
    configure_tracking_for_branch_a(&mut repo)?;
    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 0b1ed50 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* e9c9d74 (A) A2
* 550b6ac A1
| * ad92cce (origin/A) A2
| * e1f216e A1
|/
* fafd9d0 (origin/main, main) init
"#]]
    );

    let local_only = repo.rev_parse_single("A~1")?.detach();
    let remote_only = repo.rev_parse_single("origin/A~1")?.detach();
    let local_tip = repo.rev_parse_single("A")?.detach();
    let remote_tip = repo.rev_parse_single("origin/A")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();
    configure_tracking_for_branch_a(&mut repo)?;

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (local_only, "local-only"),
                (remote_only, "remote-only"),
                (local_tip, "local-tip"),
                (remote_tip, "remote-tip"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick remote-only
pick remote-tip
pick local-only
pick local-tip
"#]]
    );

    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(
            &initial,
            &[
                (merge_base, "merge-base"),
                (local_only, "local-only"),
                (remote_only, "remote-only"),
                (local_tip, "local-tip"),
                (remote_tip, "remote-tip"),
            ]
        ),
        snapbox::str![[r#"
* local-tip (A) A2
* local-only A1
| * remote-tip (origin/A) A2
| * remote-only A1
|/
* merge-base [historically-integrated:merge-base] init
"#]]
    );

    let step_ids = pick_step_ids(&initial.integration.steps);

    assert_eq!(
        step_ids,
        vec![remote_only, remote_tip, local_only, local_tip],
        "expected application order to follow the graph, even for rewritten commits"
    );
    Ok(())
}

#[test]
fn initial_steps_strategy_variants_are_distinct_presets() -> Result<()> {
    let mut repo = read_only_in_memory_scenario_named(
        "journey03",
        "01-rewritten-local-commit-is-paired-with-remote",
    )?;
    configure_tracking_for_branch_a(&mut repo)?;

    let local_only = repo.rev_parse_single("A~1")?.detach();
    let remote_only = repo.rev_parse_single("origin/A~1")?.detach();
    let local_tip = repo.rev_parse_single("A")?.detach();
    let remote_tip = repo.rev_parse_single("origin/A")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();
    let labels = [
        (merge_base, "merge-base"),
        (local_only, "local-only"),
        (remote_only, "remote-only"),
        (local_tip, "local-tip"),
        (remote_tip, "remote-tip"),
    ];

    let mut snapshot = String::new();
    for (name, strategy) in [
        ("pull-rebase", BranchIntegrationStrategy::PullRebase),
        ("merge", BranchIntegrationStrategy::Merge),
        ("pick-remote", BranchIntegrationStrategy::PickRemote),
    ] {
        let initial = initial_integration_for_branch_with_strategy(
            r("refs/heads/A"),
            &repo,
            Some(r("refs/remotes/origin/main")),
            strategy,
        )?;
        snapshot.push_str(name);
        snapshot.push('\n');
        snapshot.push_str(&labeled_integration_snapshot(&initial.integration, &labels));
        snapshot.push_str("\n\n");
    }

    // strategy presets should remain distinct and ordered for editable integration
    snapbox::assert_data_eq!(
        snapshot.trim_end(),
        snapbox::str![[r#"
pull-rebase
merge-base merge-base
pick remote-only
pick remote-tip
pick local-only
pick local-tip

merge
merge-base merge-base
pick local-only
pick local-tip
merge remote-tip

pick-remote
merge-base merge-base
pick remote-only
pick remote-tip
"#]]
    );

    Ok(())
}

#[test]
fn initial_steps_smart_squash_folds_matching_upstream_commits_into_child_most_local_commit()
-> Result<()> {
    let (_tmp, mut repo) = build_smart_squash_example_repo()?;
    configure_tracking_for_branch_a(&mut repo)?;
    let change_id = ChangeId::from_number_for_testing(1);
    let change_id_string = change_id.to_string();

    let [local_parent, local_tip] = rewrite_commits_with_change_ids(
        &repo,
        "refs/heads/A",
        &["A~1", "A"],
        &[Some(change_id.clone()), Some(change_id.clone())],
    )?
    .try_into()
    .expect("rewrote two local commits");
    let [remote_parent, remote_tip] = rewrite_commits_with_change_ids(
        &repo,
        "refs/remotes/origin/A",
        &["origin/A~1", "origin/A"],
        &[Some(change_id.clone()), Some(change_id)],
    )?
    .try_into()
    .expect("rewrote two upstream commits");
    let merge_base = repo.rev_parse_single("A~2")?.detach();

    let initial = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::SmartSquash,
    )?;

    // smart-squash should fold matched upstream commits into the child-most matching local commit
    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (local_parent, "local-parent"),
                (local_tip, "local-tip"),
                (remote_parent, "remote-parent"),
                (remote_tip, "remote-tip"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick local-parent
squash local-tip remote-parent remote-tip
"#]]
    );

    assert_eq!(
        initial
            .integration
            .steps
            .iter()
            .filter(|step| matches!(step, InteractiveIntegrationStep::Pick { commit_id } if *commit_id == remote_parent || *commit_id == remote_tip))
            .count(),
        0,
        "matched upstream commits should not also be emitted as standalone picks"
    );
    let local_tip_display = initial
        .divergence
        .local_only
        .iter()
        .find(|commit| commit.id == local_tip)
        .expect("local tip should be visible in divergence rows");
    assert_eq!(
        local_tip_display.change_id.as_deref(),
        Some(change_id_string.as_str()),
        "divergence rows should expose explicit Change-Ids"
    );
    assert!(
        local_tip_display.created_at > 0,
        "divergence rows should expose commit timestamps"
    );
    assert!(
        !local_tip_display.author.name.is_empty(),
        "divergence rows should expose commit authors"
    );

    Ok(())
}

#[test]
fn initial_steps_smart_squash_falls_back_to_pull_rebase_without_matching_explicit_change_ids()
-> Result<()> {
    let (_tmp, mut repo) = build_smart_squash_example_repo()?;
    configure_tracking_for_branch_a(&mut repo)?;

    let local_parent = repo.rev_parse_single("A~1")?.detach();
    let remote_parent = repo.rev_parse_single("origin/A~1")?.detach();
    let local_tip = repo.rev_parse_single("A")?.detach();
    let remote_tip = repo.rev_parse_single("origin/A")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();
    let labels = [
        (merge_base, "merge-base"),
        (local_parent, "local-parent"),
        (local_tip, "local-tip"),
        (remote_parent, "remote-parent"),
        (remote_tip, "remote-tip"),
    ];

    let pull_rebase = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::PullRebase,
    )?;
    let smart_squash = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::SmartSquash,
    )?;

    // smart-squash should match pull-rebase when there are no explicit Change-Id headers
    snapbox::assert_data_eq!(
        labeled_integration_snapshot(&smart_squash.integration, &labels),
        snapbox::str![[r#"
merge-base merge-base
pick remote-parent
pick remote-tip
pick local-parent
pick local-tip
"#]]
    );
    assert_eq!(
        labeled_integration_snapshot(&smart_squash.integration, &labels),
        labeled_integration_snapshot(&pull_rebase.integration, &labels),
        "headerless commits should not use synthetic Change-Ids for smart-squash matching",
    );

    let [local_parent, local_tip] = rewrite_commits_with_change_ids(
        &repo,
        "refs/heads/A",
        &["A~1", "A"],
        &[
            Some(ChangeId::from_number_for_testing(1)),
            Some(ChangeId::from_number_for_testing(2)),
        ],
    )?
    .try_into()
    .expect("rewrote two local commits");
    let [remote_parent, remote_tip] = rewrite_commits_with_change_ids(
        &repo,
        "refs/remotes/origin/A",
        &["origin/A~1", "origin/A"],
        &[
            Some(ChangeId::from_number_for_testing(3)),
            Some(ChangeId::from_number_for_testing(4)),
        ],
    )?
    .try_into()
    .expect("rewrote two upstream commits");
    let labels = [
        (merge_base, "merge-base"),
        (local_parent, "local-parent"),
        (local_tip, "local-tip"),
        (remote_parent, "remote-parent"),
        (remote_tip, "remote-tip"),
    ];
    let smart_squash = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::SmartSquash,
    )?;

    // smart-squash should match pull-rebase when explicit Change-Ids do not match
    snapbox::assert_data_eq!(
        labeled_integration_snapshot(&smart_squash.integration, &labels),
        snapbox::str![[r#"
merge-base merge-base
pick remote-parent
pick remote-tip
pick local-parent
pick local-tip
"#]]
    );

    Ok(())
}

#[test]
fn initial_steps_smart_squash_does_not_target_integrated_local_commits() -> Result<()> {
    let (_tmp, mut repo) = build_branch_integration_example_repo(
        ExampleScenario::LocalCommitHistoricallyIntegratedOnTarget,
    )?;
    configure_tracking_for_branch_a(&mut repo)?;

    let integrated_change_id = ChangeId::from_number_for_testing(1);
    let [integrated_local, editable_local] = rewrite_commits_with_change_ids(
        &repo,
        "refs/heads/A",
        &["A~1", "A"],
        &[Some(integrated_change_id.clone()), None],
    )?
    .try_into()
    .expect("rewrote two local commits");
    let [upstream] = rewrite_commits_with_change_ids(
        &repo,
        "refs/remotes/origin/A",
        &["origin/A"],
        &[Some(integrated_change_id)],
    )?
    .try_into()
    .expect("rewrote one upstream commit");
    repo.reference(
        "refs/remotes/origin/main",
        integrated_local,
        gix::refs::transaction::PreviousValue::Any,
        "make rewritten local commit integrated"
            .as_bytes()
            .as_bstr(),
    )?;
    let merge_base = repo.rev_parse_single("A~2")?.detach();

    let initial = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::SmartSquash,
    )?;

    // smart-squash should not squash into local commits already integrated into the target
    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (integrated_local, "integrated-local"),
                (editable_local, "editable-local"),
                (upstream, "upstream"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick upstream
pick editable-local
"#]]
    );

    Ok(())
}

#[test]
fn initial_steps_merge_strategy_picks_local_commits_then_merges_upstream_tip() -> Result<()> {
    let mut repo =
        read_only_in_memory_scenario_named("with-remotes-no-workspace", "remote-diverged")?;

    let local_tip = repo.rev_parse_single("A")?.detach();
    let upstream_tip = repo.rev_parse_single("origin/A")?.detach();
    let merge_base = repo.rev_parse_single("A~1")?.detach();
    configure_tracking_for_branch_a(&mut repo)?;

    let initial = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::Merge,
    )?;

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (local_tip, "local-tip"),
                (upstream_tip, "upstream-tip"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick local-tip
merge upstream-tip
"#]]
    );

    Ok(())
}

#[test]
fn initial_steps_merge_strategy_skips_integrated_local_commits() -> Result<()> {
    let (_tmp, mut repo) = build_branch_integration_example_repo(
        ExampleScenario::LocalCommitHistoricallyIntegratedOnTarget,
    )?;
    configure_tracking_for_branch_a(&mut repo)?;

    let a = repo.rev_parse_single("main")?.detach();
    let b = repo.rev_parse_single("A~1")?.detach();
    let c = repo.rev_parse_single("A")?.detach();
    let d = repo.rev_parse_single("origin/A")?.detach();

    let initial = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::Merge,
    )?;

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[(a, "A"), (b, "B"), (c, "C"), (d, "D")]
        ),
        snapbox::str![[r#"
merge-base A
pick C
merge D
"#]]
    );

    assert!(
        !pick_step_ids(&initial.integration.steps).contains(&b),
        "merge strategy should skip local commits already integrated into the target"
    );

    Ok(())
}

#[test]
fn initial_steps_pick_remote_strategy_picks_only_upstream_commits() -> Result<()> {
    let mut repo = read_only_in_memory_scenario_named(
        "journey03",
        "01-rewritten-local-commit-is-paired-with-remote",
    )?;
    configure_tracking_for_branch_a(&mut repo)?;

    let local_only = repo.rev_parse_single("A~1")?.detach();
    let remote_only = repo.rev_parse_single("origin/A~1")?.detach();
    let local_tip = repo.rev_parse_single("A")?.detach();
    let remote_tip = repo.rev_parse_single("origin/A")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();

    let initial = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::PickRemote,
    )?;

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (local_only, "local-only"),
                (remote_only, "remote-only"),
                (local_tip, "local-tip"),
                (remote_tip, "remote-tip"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick remote-only
pick remote-tip
"#]]
    );

    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![remote_only, remote_tip],
        "pick-remote should keep only upstream commits in parent-to-child order",
    );

    Ok(())
}

#[test]
fn integrate_branch_with_steps_empty_errors_early() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "ws-ref-ws-commit-single-stack-double-stack",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
                add_stack_with_segments(meta, 2, "C", StackState::InWorkspace, &["B"]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
*   f3e1bf2 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
| * 09d8e52 (A) A
* | 09bc93e (C) C
* | c813d8d (B) B
|/
* 85efbe4 (origin/main, main) M
"#]]
        .raw()
    );

    let mut ws = graph.into_workspace()?;
    let merge_base = repo.rev_parse_single("main")?.detach();
    let integration = InteractiveIntegration {
        merge_base,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: None,
        steps: vec![],
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let err = integrate_branch_with_steps(
        r("refs/heads/B"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )
    .expect_err("expected early validation error for empty integration steps");
    assert!(
        err.to_string()
            .contains("Integration steps cannot be empty"),
        "unexpected error: {err:#}"
    );

    Ok(())
}

#[test]
fn integrate_branch_with_steps_rejects_duplicate_prepared_commit() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;
    let mut ws = graph.into_workspace()?;
    let remote_commit = repo.rev_parse_single("origin/A~1")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();
    let integration = InteractiveIntegration {
        merge_base,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: None,
        steps: vec![
            InteractiveIntegrationStep::Pick {
                commit_id: remote_commit,
            },
            InteractiveIntegrationStep::Pick {
                commit_id: remote_commit,
            },
        ],
    };
    let err = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )
    .expect_err("a repeated commit would alias one editor node and create a self-cycle");
    assert_eq!(
        err.custom_context().map(|context| context.code),
        Some(Code::PreconditionFailed),
        "a malformed integration plan is a recoverable caller precondition"
    );
    assert!(
        err.to_string().contains("prepared commit")
            && err.to_string().contains("appears more than once"),
        "the error should explain which plan invariant failed: {err:#}"
    );

    Ok(())
}

#[test]
fn integrate_branch_with_steps_classifies_a_stale_first_local_commit() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;
    let mut ws = graph.into_workspace()?;
    let local_commit = repo.rev_parse_single("A~1")?.detach();
    let remote_commit = repo.rev_parse_single("origin/A~1")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();
    let mut stale_commit = repo.find_commit(local_commit)?.decode()?.to_owned()?;
    stale_commit.message = "unreachable stale integration commit".into();
    let stale_commit = repo.write_object(stale_commit)?.detach();
    let integration = InteractiveIntegration {
        merge_base,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(stale_commit),
        steps: vec![InteractiveIntegrationStep::Pick {
            commit_id: remote_commit,
        }],
    };
    let err = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )
    .expect_err("an integration plan must be refreshed after its boundary commit changes");
    assert_eq!(
        err.custom_context().map(|context| context.code),
        Some(Code::PreconditionFailed),
        "a stale cross-operation plan is a recoverable caller precondition"
    );
    assert!(
        err.to_string().contains("Integration plan is stale")
            && err.to_string().contains(&stale_commit.to_string()),
        "the error should identify the stale commit and recovery: {err:#}"
    );

    Ok(())
}

#[test]
fn integrate_branch_with_steps_accepts_a_duplicate_merge_base_pick_off_path() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;
    let mut ws = graph.into_workspace()?;
    let local_commit = repo.rev_parse_single("A~1")?.detach();
    let remote_commit = repo.rev_parse_single("origin/A~1")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();
    let duplicate_merge_base = ws
        .graph
        .segment_by_commit_id(merge_base)?
        .commit_by_id(merge_base)
        .expect("the merge-base segment contains the merge-base commit")
        .clone();
    let remote_segment = ws
        .graph
        .segment_by_ref_name(r("refs/remotes/origin/A"))
        .expect("the fixture has the tracked remote branch")
        .id;
    ws.graph[remote_segment].commits.push(duplicate_merge_base);

    let integration = InteractiveIntegration {
        merge_base,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit),
        steps: vec![InteractiveIntegrationStep::Pick {
            commit_id: remote_commit,
        }],
    };
    integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;

    Ok(())
}

#[test]
fn integrate_branch_with_steps_rejects_a_boundary_from_another_branch() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "ws-ref-ws-commit-single-stack-double-stack",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
                add_stack_with_segments(meta, 2, "C", StackState::InWorkspace, &["B"]);
            },
        )?;
    let mut ws = graph.into_workspace()?;
    let boundary_on_b = repo.rev_parse_single("B")?.detach();
    let integration = InteractiveIntegration {
        merge_base: repo.rev_parse_single("main")?.detach(),
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(boundary_on_b),
        steps: vec![InteractiveIntegrationStep::Pick {
            commit_id: repo.rev_parse_single("C")?.detach(),
        }],
    };
    let err = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )
    .expect_err("a boundary on another branch must not delimit the selected branch");
    assert_eq!(
        err.custom_context().map(|context| context.code),
        Some(Code::PreconditionFailed),
        "a moved integration boundary is a recoverable caller precondition"
    );
    assert!(
        err.to_string().contains("Integration plan is stale")
            && err
                .to_string()
                .contains("no longer reachable from the selected branch"),
        "the error should explain that the boundary moved to another branch: {err:#}"
    );

    Ok(())
}

#[test]
fn integrate_branch_with_merge_step_does_not_require_preceding_commit() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let remote_tip_before = repo.rev_parse_single("origin/A")?.detach();
    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps: vec![InteractiveIntegrationStep::Merge {
            commit_id: remote_commit_1,
        }],
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 6b24d66 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   980e2cc (A) Merge 715d7b0b14844b459ef031a7332283932e99a6a5 into previous commit
|\
| | * 6a17628 (origin/A) remote change in A 2
| |/
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );

    assert_eq!(repo.rev_parse_single("origin/A")?, remote_tip_before);

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let remote_tip_before = remote_commit_2;
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_2,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_2,
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 455d393 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 298d472 (A) local change in A 2
* 422a07d local change in A 1
* 6a17628 (origin/A) remote change in A 2
* 715d7b0 remote change in A 1
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration

"#]]
    );

    assert_eq!(repo.rev_parse_single("origin/A")?, remote_tip_before);

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_merge_step() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps: vec![
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_1,
            },
            InteractiveIntegrationStep::Merge {
                commit_id: remote_commit_1,
            },
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_2,
            },
        ],
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 746624b (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* f9c6e49 (A) local change in A 2
*   48d5c10 Merge 715d7b0b14844b459ef031a7332283932e99a6a5 into previous commit
|\
* | 86838ae local change in A 1
| | * 6a17628 (origin/A) remote change in A 2
| |/
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    let branch_tip_parents = branch_tip.parent_ids().collect::<Vec<_>>();
    assert_eq!(
        branch_tip_parents.len(),
        1,
        "tip should remain a non-merge commit"
    );

    let merge_commit_id = branch_tip_parents[0].detach();
    let merge_commit = repo.find_commit(merge_commit_id)?;
    assert_eq!(
        merge_commit.message_raw()?,
        format!("Merge {remote_commit_1} into previous commit")
    );

    let merge_parents = merge_commit.parent_ids().collect::<Vec<_>>();
    assert_eq!(
        merge_parents.len(),
        2,
        "merge step should produce a merge commit"
    );
    assert_eq!(
        merge_parents[1], remote_commit_1,
        "merge step should retain the selected remote commit as the second parent"
    );

    let merged_previous_commit = merge_parents[0].detach();
    let merged_previous = repo.find_commit(merged_previous_commit)?;
    assert_eq!(merged_previous.message_raw()?, "local change in A 1\n");

    snapbox::assert_data_eq!(
        visualize_tree(merge_commit.tree_id()?).to_string(),
        snapbox::str![[r#"
4b825dc

"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_all_locals_then_merge_second_remote() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps: vec![
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_1,
            },
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_2,
            },
            InteractiveIntegrationStep::Merge {
                commit_id: remote_commit_2,
            },
        ],
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 8729586 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   049a2ea (A) Merge 6a176285f918d0e4249373b102abe662d4eeeb29 into previous commit
|\
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
* | 8347946 local change in A 2
* | 86838ae local change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    assert_eq!(
        branch_tip.message_raw()?,
        format!("Merge {remote_commit_2} into previous commit")
    );

    let merge_parents = branch_tip.parent_ids().collect::<Vec<_>>();
    assert_eq!(merge_parents.len(), 2, "tip should be a merge commit");
    assert_eq!(merge_parents[1], remote_commit_2);

    let first_parent = repo.find_commit(merge_parents[0])?;
    assert_eq!(first_parent.message_raw()?, "local change in A 2\n");

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_two_merges_in_sequence() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps: vec![
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_1,
            },
            InteractiveIntegrationStep::Merge {
                commit_id: remote_commit_1,
            },
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_2,
            },
            InteractiveIntegrationStep::Merge {
                commit_id: remote_commit_2,
            },
        ],
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 0fde470 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   e4e832d (A) Merge 6a176285f918d0e4249373b102abe662d4eeeb29 into previous commit
|\
| * 6a17628 (origin/A) remote change in A 2
* | f9c6e49 local change in A 2
* | 48d5c10 Merge 715d7b0b14844b459ef031a7332283932e99a6a5 into previous commit
|\|
| * 715d7b0 remote change in A 1
* | 86838ae local change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    assert_eq!(
        branch_tip.message_raw()?,
        format!("Merge {remote_commit_2} into previous commit")
    );

    let branch_tip_parents = branch_tip.parent_ids().collect::<Vec<_>>();
    assert_eq!(branch_tip_parents.len(), 2, "tip should be a merge commit");
    assert_eq!(
        branch_tip_parents[1], remote_commit_2,
        "second merge should keep the selected commit as second parent"
    );

    let first_parent = repo.find_commit(branch_tip_parents[0])?;
    assert_eq!(first_parent.message_raw()?, "local change in A 2\n");
    let first_parent_parents = first_parent.parent_ids().collect::<Vec<_>>();
    assert_eq!(
        first_parent_parents.len(),
        1,
        "the picked local commit before the self-merge should remain linear"
    );
    let remote_merge = repo.find_commit(first_parent_parents[0])?;
    assert_eq!(
        remote_merge.message_raw()?,
        format!("Merge {remote_commit_1} into previous commit"),
        "the later merge should preserve the earlier remote merge in first-parent history"
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_remote_on_top() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_2,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_2,
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* fb437fd (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 85ce57b (A) remote change in A 2
* 01b7a91 remote change in A 1
* 8347946 local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_remote_interlaced() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_2,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_2,
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 0ce7098 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* ad12639 (A) local change in A 2
* a6a4994 remote change in A 2
* 593d2d6 local change in A 1
| * 6a17628 (origin/A) remote change in A 2
|/
* 715d7b0 remote change in A 1
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_remote_one_local_one_remote() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_2,
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* ab8c010 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 801c92f (A) remote change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_remote_one_local_one_remote_and_extra_local_ref()
-> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    add_local_ref_at_ref(&repo, "A-shadow", "A")?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A-shadow, A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_2,
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 8347946 (A-shadow) local change in A 2
| * ab8c010 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 801c92f (A) remote change in A 2
|/
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_only_remote_commits() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_2,
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* b3d4566 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 6a17628 (origin/A, A) remote change in A 2
* 715d7b0 remote change in A 1
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_when_remote_is_ahead_of_local() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-advanced-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 2e72271 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * f15e6ab (origin/A) remote change in A 3
|/
* 220cc98 (A) local change in A 2
* f01c4f5 local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;
    configure_tracking_for_branch_a(&mut repo)?;
    let initial = get_initial_integration_steps_for_branch(
        r("refs/heads/A"),
        BranchIntegrationStrategy::PullRebase,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;

    let remote_commit = repo.rev_parse_single("origin/A")?.detach();
    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let base = repo.rev_parse_single("main")?.detach();
    let labels = [
        (remote_commit, "remote-commit"),
        (local_commit_2, "local-commit-2"),
        (local_commit_1, "local-commit-1"),
        (base, "base"),
    ];

    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(&initial, &labels),
        snapbox::str![[r#"
* remote-commit (origin/A) remote change in A 3
* local-commit-2 (A) local change in A 2
"#]]
    );

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(&initial.integration, &labels),
        snapbox::str![[r#"
merge-base local-commit-2
pick remote-commit
"#]]
    );
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        labeled_graph_snapshot(&repo, &labels)?,
        snapbox::str![[r#"
* 59a02cd (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* remote-commit (origin/A, A) remote change in A 3
* local-commit-2 local change in A 2
* local-commit-1 local change in A 1
* base (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

struct IntegratedBranchA {
    _tmp: TempDir,
    repo: gix::Repository,
    meta: but_meta::VirtualBranchesMetadata,
    db: but_db::DbHandle,
    labels: Vec<(gix::ObjectId, &'static str)>,
    plan: String,
}

impl IntegratedBranchA {
    fn parents(&self, spec: &str) -> Result<Vec<gix::ObjectId>> {
        Ok(self
            .repo
            .rev_parse_single(spec)?
            .object()?
            .into_commit()
            .parent_ids()
            .map(|id| id.detach())
            .collect())
    }

    fn tree(&self, spec: &str) -> Result<String> {
        let tree_id = self
            .repo
            .rev_parse_single(spec)?
            .object()?
            .into_commit()
            .tree_id()?
            .detach();
        normalized_tree_snapshot(tree_id, &self.repo)
    }

    fn graph(&self) -> Result<String> {
        labeled_graph_snapshot(&self.repo, &self.labels)
    }

    fn next_plan_step_count(&mut self) -> Result<usize> {
        let mut workspace = but_testsupport::graph_from_head(
            &self.repo,
            &self.meta,
            Default::default(),
            &mut self.db,
            Options::limited(),
        )?
        .into_workspace()?;
        Ok(get_initial_integration_steps_for_branch(
            r("refs/heads/A"),
            BranchIntegrationStrategy::PullRebase,
            &mut workspace,
            &mut self.meta,
            &self.repo,
            &mut self.db,
        )?
        .integration
        .steps
        .len())
    }
}

/// Integrate `origin/A` into `A` of `scenario` with the initial pull-rebase plan.
/// `labels` name revisions resolved before the integration, for snapshots.
fn pull_rebase_branch_a(
    scenario: &str,
    labels: &[(&str, &'static str)],
) -> Result<IntegratedBranchA> {
    integrate_branch_a(scenario, BranchIntegrationStrategy::PullRebase, &[], labels)
}

/// Integrate `origin/A` into `A` of `scenario` with the initial plan of `strategy`.
/// `A` is the first stack in the workspace, followed by one stack per name in `other_stacks`.
/// `labels` name revisions resolved before the integration, for snapshots.
fn integrate_branch_a(
    scenario: &str,
    strategy: BranchIntegrationStrategy,
    other_stacks: &[&str],
    labels: &[(&str, &'static str)],
) -> Result<IntegratedBranchA> {
    let (tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(scenario, |meta| {
            add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            for (stack_id, name) in (2..).zip(other_stacks) {
                add_stack_with_segments(meta, stack_id, name, StackState::InWorkspace, &[]);
            }
        })?;
    let labels = labels
        .iter()
        .map(|(spec, label)| Ok((repo.rev_parse_single(*spec)?.detach(), *label)))
        .collect::<Result<Vec<_>>>()?;

    let mut ws = graph.into_workspace()?;
    configure_tracking_for_branch_a(&mut repo)?;
    let initial = get_initial_integration_steps_for_branch(
        r("refs/heads/A"),
        strategy,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    let plan = labeled_integration_snapshot(&initial.integration, &labels);
    integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?
    .materialize(Default::default())?;

    Ok(IntegratedBranchA {
        _tmp: tmp,
        repo,
        meta,
        db,
        labels,
        plan,
    })
}

#[test]
fn fast_forward_lagging_target_across_upstream_merge() -> Result<()> {
    update_lagging_target("merge", TargetCheckout::None, TargetPlan::FastForward)
}

#[test]
fn fast_forward_lagging_target_in_visible_worktree() -> Result<()> {
    update_lagging_target("merge", TargetCheckout::Visible, TargetPlan::FastForward)
}

#[test]
fn reject_lagging_target_in_archived_worktree() -> Result<()> {
    update_lagging_target("merge", TargetCheckout::Archived, TargetPlan::FastForward)
}

#[test]
fn lagging_target_on_second_parent_keeps_upstream_topology() -> Result<()> {
    update_lagging_target(
        "second-parent",
        TargetCheckout::None,
        TargetPlan::FastForward,
    )
}

#[test]
fn lagging_target_beyond_workspace_cutoff_moves_on_disk() -> Result<()> {
    update_lagging_target("ahead", TargetCheckout::None, TargetPlan::FastForward)
}

#[test]
fn lagging_target_preserves_stacks_when_dropping_a_shared_pick() -> Result<()> {
    update_lagging_target("linear", TargetCheckout::None, TargetPlan::DropFirst)
}

#[test]
fn lagging_target_preserves_stacks_when_squashing_shared_picks() -> Result<()> {
    update_lagging_target("merge", TargetCheckout::None, TargetPlan::Squash)
}

#[test]
fn lagging_target_rebases_only_the_diverged_target() -> Result<()> {
    update_lagging_target("diverged", TargetCheckout::None, TargetPlan::Rebase)
}

#[test]
fn lagging_target_explicit_merge_keeps_both_parents() -> Result<()> {
    update_lagging_target("merge", TargetCheckout::None, TargetPlan::Merge)
}

#[test]
fn lagging_target_rebases_on_exact_merge_through_second_parent() -> Result<()> {
    update_lagging_target(
        "second-parent-diverged",
        TargetCheckout::None,
        TargetPlan::Rebase,
    )
}

#[test]
fn lagging_target_pick_remote_keeps_exact_merge() -> Result<()> {
    update_lagging_target(
        "second-parent-diverged",
        TargetCheckout::None,
        TargetPlan::PickRemote,
    )
}

#[test]
fn lagging_target_smart_squash_keeps_exact_merge() -> Result<()> {
    update_lagging_target(
        "second-parent",
        TargetCheckout::None,
        TargetPlan::SmartSquash,
    )
}

#[test]
fn lagging_target_rejects_plan_after_local_tip_advances() -> Result<()> {
    update_lagging_target("diverged", TargetCheckout::None, TargetPlan::Stale)
}

#[test]
fn lagging_target_rebase_avoids_duplicate_upstream_parent() -> Result<()> {
    update_lagging_target("merged-upstream", TargetCheckout::None, TargetPlan::Merged)
}

#[test]
fn lagging_target_edited_merge_avoids_duplicate_base_parent() -> Result<()> {
    update_lagging_target(
        "second-parent",
        TargetCheckout::None,
        TargetPlan::DropFirstParent,
    )
}

#[test]
fn lagging_target_checks_the_live_ref_even_with_a_cached_graph() -> Result<()> {
    update_lagging_target("diverged", TargetCheckout::None, TargetPlan::CachedStale)
}

#[test]
fn lagging_target_accepts_visible_worktree_padding() -> Result<()> {
    update_lagging_target("diverged", TargetCheckout::Visible, TargetPlan::Padded)
}

#[test]
fn lagging_target_rejects_plan_after_upstream_advances() -> Result<()> {
    update_lagging_target(
        "second-parent",
        TargetCheckout::None,
        TargetPlan::UpstreamAdvanced,
    )
}

#[test]
fn lagging_target_checks_the_live_upstream_even_with_a_cached_graph() -> Result<()> {
    update_lagging_target(
        "second-parent",
        TargetCheckout::None,
        TargetPlan::CachedUpstreamAdvanced,
    )
}

enum TargetPlan {
    CachedUpstreamAdvanced,
    UpstreamAdvanced,
    Padded,
    CachedStale,
    Stale,
    Merged,
    DropFirstParent,
    FastForward,
    PickRemote,
    SmartSquash,
    DropFirst,
    Squash,
    Rebase,
    Merge,
}

#[derive(PartialEq, Eq)]
enum TargetCheckout {
    None,
    Visible,
    Archived,
}

fn update_lagging_target(mode: &str, checkout: TargetCheckout, plan: TargetPlan) -> Result<()> {
    use crate::ref_info::with_workspace_commit::utils::project_meta;

    let (repo, _tmp) =
        but_testsupport::writable_scenario_with_args("lagging-target-with-upstream-merge", [mode]);
    let mut meta = but_meta::VirtualBranchesMetadata::from_path(repo.path())?;
    for (id, name) in (1..).zip(["empty-1", "A", "empty-2", "B"]) {
        add_stack_with_segments(&mut meta, id, name, StackState::InWorkspace, &[]);
    }
    let mut db = but_testsupport::project_db(&repo)?;
    if checkout != TargetCheckout::None {
        // Worktrees present on first discovery are archived by default.
        if checkout == TargetCheckout::Visible {
            db.worktree_meta_mut().mark_adopted()?;
        }
        git(&repo).args(["worktree", "add", "wt", "main"]).run();
        if matches!(plan, TargetPlan::Padded) {
            git(&repo)
                .args(["-C", "wt", "commit", "--allow-empty", "-m"])
                .arg(but_core::commit::padding::TITLE)
                .run();
        }
    }
    let mut project = project_meta(&repo)?;
    project.target_commit_id = Some(repo.rev_parse_single("A~")?.detach());
    let mut ws = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project.clone(),
        &mut db,
        Options {
            worktrees: true,
            ..Options::limited()
        },
    )?
    .into_workspace()?;
    let main = r("refs/heads/main");
    let old_main = repo.rev_parse_single("main")?.detach();
    let remote = repo.rev_parse_single("origin/main")?.detach();
    let feature = repo.rev_parse_single("A")?.detach();
    let sibling = repo.rev_parse_single("B")?.detach();
    let head = repo.head_id()?.detach();
    let mut initial = get_initial_integration_steps_for_branch(
        main,
        match plan {
            TargetPlan::Merge => BranchIntegrationStrategy::Merge,
            TargetPlan::SmartSquash => BranchIntegrationStrategy::SmartSquash,
            TargetPlan::PickRemote => BranchIntegrationStrategy::PickRemote,
            _ => BranchIntegrationStrategy::PullRebase,
        },
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    let steps = &mut initial.integration.steps;
    match plan {
        TargetPlan::CachedUpstreamAdvanced
        | TargetPlan::UpstreamAdvanced
        | TargetPlan::Stale
        | TargetPlan::CachedStale => {
            if matches!(
                plan,
                TargetPlan::UpstreamAdvanced | TargetPlan::CachedUpstreamAdvanced
            ) {
                repo.commit(
                    "refs/remotes/origin/main",
                    "advance upstream",
                    repo.find_commit(remote)?.tree_id()?,
                    [remote],
                )?;
            } else {
                repo.reference(
                    "refs/heads/main",
                    sibling,
                    gix::refs::transaction::PreviousValue::Any,
                    "advance main",
                )?;
            }
            if !matches!(
                plan,
                TargetPlan::CachedStale | TargetPlan::CachedUpstreamAdvanced
            ) {
                ws = but_testsupport::graph_from_head(
                    &repo,
                    &meta,
                    project,
                    &mut db,
                    Options {
                        worktrees: true,
                        ..Options::limited()
                    },
                )?
                .into_workspace()?;
            }
        }
        TargetPlan::DropFirst | TargetPlan::DropFirstParent => {
            steps.remove(0);
        }
        TargetPlan::Squash => {
            let commits = steps
                .drain(..2)
                .map(|step| match step {
                    InteractiveIntegrationStep::Pick { commit_id } => commit_id,
                    _ => panic!("expected two upstream picks"),
                })
                .collect();
            steps.insert(
                0,
                InteractiveIntegrationStep::Squash {
                    commits,
                    message: None,
                },
            );
        }
        _ => {}
    }
    let cutoff = repo.rev_parse_single("A~")?.detach();
    let result = integrate_branch_with_steps(
        main,
        initial.integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    );
    if matches!(
        plan,
        TargetPlan::CachedUpstreamAdvanced
            | TargetPlan::UpstreamAdvanced
            | TargetPlan::Stale
            | TargetPlan::CachedStale
    ) {
        let Err(err) = result else {
            bail!("a stale plan would apply to a different history")
        };
        assert_eq!(
            err.custom_context().map(|ctx| ctx.code),
            Some(Code::PreconditionFailed)
        );
        assert_eq!(
            repo.rev_parse_single("main")?.detach(),
            if matches!(
                plan,
                TargetPlan::UpstreamAdvanced | TargetPlan::CachedUpstreamAdvanced
            ) {
                old_main
            } else {
                sibling
            },
            "keep the current local commit"
        );
        return Ok(());
    }
    if checkout == TargetCheckout::Archived {
        let Err(err) = result else {
            bail!("moving the target would leave an archived checkout stale")
        };
        assert_eq!(
            err.custom_context().map(|context| context.code),
            Some(Code::PreconditionFailed),
            "the caller can unarchive the worktree and retry"
        );
        return Ok(());
    }
    let rebase = result?;
    let tip = rebase.reference_target(main)?;
    assert!(
        rebase.history.commit_mappings().is_empty(),
        "no original workspace commit was replaced"
    );
    let preview = rebase.overlayed_graph()?;
    assert_eq!(
        preview
            .segment_and_commit_by_ref_name(main)
            .map(|(_, c)| c.id),
        Some(tip),
        "the preview includes a real ref edit"
    );
    assert_eq!(
        repo.rev_parse_single("main")?.detach(),
        old_main,
        "preview does not write the ref"
    );
    rebase.materialize(Default::default())?;
    assert_eq!(
        repo.rev_parse_single("main")?.detach(),
        tip,
        "materialization matches the preview"
    );
    match plan {
        TargetPlan::FastForward | TargetPlan::PickRemote | TargetPlan::SmartSquash => {
            assert_eq!(tip, remote, "take the exact upstream object")
        }
        TargetPlan::Merge => assert_eq!(
            repo.find_commit(tip)?
                .parent_ids()
                .map(|id| id.detach())
                .collect::<Vec<_>>(),
            vec![old_main, remote],
            "explicit merge keeps both parents"
        ),
        TargetPlan::DropFirst => {
            assert!(
                repo.rev_parse_single("main:first").is_err(),
                "the edit drops only the first file"
            );
            repo.rev_parse_single("main:second")?;
            repo.rev_parse_single("main:tip")?;
        }
        TargetPlan::Squash => {
            assert_eq!(
                repo.rev_parse_single("main~2")?.detach(),
                old_main,
                "two upstream commits became one"
            );
            assert_eq!(
                repo.find_commit(tip)?.tree_id()?,
                repo.find_commit(remote)?.tree_id()?,
                "squashing preserves merged files"
            );
        }
        TargetPlan::CachedUpstreamAdvanced
        | TargetPlan::UpstreamAdvanced
        | TargetPlan::Stale
        | TargetPlan::CachedStale => {
            unreachable!()
        }
        TargetPlan::Merged | TargetPlan::DropFirstParent => {
            let (merged, expected) = if matches!(plan, TargetPlan::Merged) {
                (tip, remote)
            } else {
                (repo.rev_parse_single("main~")?.detach(), old_main)
            };
            assert_eq!(
                repo.find_commit(merged)?
                    .parent_ids()
                    .map(|id| id.detach())
                    .collect::<Vec<_>>(),
                vec![expected],
                "a side parent matching the new first parent appears only once"
            );
        }
        TargetPlan::Padded | TargetPlan::Rebase => {
            assert_eq!(
                repo.rev_parse_single("main~")?.detach(),
                remote,
                "local commit was replayed on the upstream"
            );
            repo.rev_parse_single("main:local")?;
        }
    }
    for name in ["empty-1", "empty-2"] {
        assert_eq!(
            repo.rev_parse_single(name)?.detach(),
            cutoff,
            "empty stacks keep the original cutoff"
        );
    }
    assert_eq!(
        repo.rev_parse_single("A")?.detach(),
        feature,
        "the applied branch keeps its base"
    );
    assert_eq!(
        repo.rev_parse_single("B")?.detach(),
        sibling,
        "a sibling branch based on the old target stays put"
    );
    assert_eq!(
        repo.head_id()?.detach(),
        head,
        "updating the target alone leaves the workspace untouched"
    );
    if checkout == TargetCheckout::Visible {
        let worktree = gix::open(repo.workdir().expect("non-bare fixture").join("wt"))?;
        assert!(
            !worktree.is_dirty()?,
            "the target checkout follows the fast-forward"
        );
    }
    Ok(())
}

#[test]
fn integrate_upstream_merge_commit_when_remote_is_ahead_of_local() -> Result<()> {
    let mut out = pull_rebase_branch_a(
        "remote-advanced-by-merge-with-workspace",
        &[
            ("origin/A", "remote-merge"),
            ("origin/feat", "feat"),
            ("A", "local"),
        ],
    )?;
    let (remote_merge, feat, local) = (out.labels[0].0, out.labels[1].0, out.labels[2].0);

    // The first-parent walk plans only the merge; its side parent comes with it.
    snapbox::assert_data_eq!(
        out.plan.as_str(),
        snapbox::str![[r#"
merge-base local
pick remote-merge
"#]]
    );
    // `A` fast-forwards onto the remote merge.
    snapbox::assert_data_eq!(
        out.graph()?,
        snapbox::str![[r#"
* de47c72 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   remote-merge (origin/A, A) Merge feat into A
|\
| * feat (origin/feat) add feat-file
|/
* local local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.repo.rev_parse_single("A")?.detach(),
        remote_merge,
        "a branch that is only behind takes the remote merge as is"
    );
    assert_eq!(
        out.parents("A")?,
        vec![local, feat],
        "the merge keeps both parents in their original order"
    );
    // The merged side's file arrives with the merge.
    snapbox::assert_data_eq!(
        out.tree("A")?,
        snapbox::str![[r#"
b1306fe
└── feat-file:100644:ed08981 "feat-file\n"
"#]]
        .raw()
    );
    assert_eq!(
        out.next_plan_step_count()?,
        0,
        "once `A` is at `origin/A` there is nothing left to integrate"
    );
    Ok(())
}

#[test]
fn integrate_upstream_merge_commit_below_local_commit() -> Result<()> {
    let out = pull_rebase_branch_a(
        "remote-diverged-by-merge-with-workspace",
        &[
            ("origin/A", "remote-merge"),
            ("origin/feat", "feat"),
            ("A~1", "base"),
            ("A", "local"),
        ],
    )?;
    let (remote_merge, feat, base) = (out.labels[0].0, out.labels[1].0, out.labels[2].0);

    // The remote merge goes first, the local commit is replayed on top.
    snapbox::assert_data_eq!(
        out.plan.as_str(),
        snapbox::str![[r#"
merge-base base
pick remote-merge
pick local
"#]]
    );
    // The remote merge stays untouched below the rebased local commit.
    snapbox::assert_data_eq!(
        out.graph()?,
        snapbox::str![[r#"
* a8768b9 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* e671588 (A) add local-file
*   remote-merge (origin/A) Merge feat into A
|\
| * feat (origin/feat) add feat-file
|/
* base local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.repo.rev_parse_single("A~1")?.detach(),
        remote_merge,
        "the remote merge is reused as is below the local commit"
    );
    assert_eq!(
        out.parents("A~1")?,
        vec![base, feat],
        "the merge keeps both parents in their original order"
    );
    // The tip has the merged side's file and the local change.
    snapbox::assert_data_eq!(
        out.tree("A")?,
        snapbox::str![[r#"
2d97103
├── feat-file:100644:ed08981 "feat-file\n"
└── local-file:100644:80fa125 "local-file\n"
"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn integrate_upstream_commit_below_rebuilt_local_merge() -> Result<()> {
    let out = pull_rebase_branch_a(
        "local-merge-with-remote-advanced-with-workspace",
        &[
            ("origin/A", "remote-commit"),
            ("A^2", "side"),
            ("A", "local-merge"),
            ("A~1", "base"),
        ],
    )?;
    let (remote_commit, side) = (out.labels[0].0, out.labels[1].0);

    // The remote commit goes first, the local merge is replayed on top.
    snapbox::assert_data_eq!(
        out.plan.as_str(),
        snapbox::str![[r#"
merge-base base
pick remote-commit
pick local-merge
"#]]
    );
    // The rebuilt local merge keeps its side branch.
    snapbox::assert_data_eq!(
        out.graph()?,
        snapbox::str![[r#"
* 3fb4466 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   42e5f52 (A) Merge side into A
|\
| * side add side-file
* | remote-commit (origin/A) add remote-file
|/
* base local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.parents("A")?,
        vec![remote_commit, side],
        "the local merge is rebased onto the remote commit and keeps its side parent"
    );
    // The tip has the remote change and the side branch's file.
    snapbox::assert_data_eq!(
        out.tree("A")?,
        snapbox::str![[r#"
d43de54
├── remote-file:100644:29cb857 "remote-file\n"
└── side-file:100644:c08fdf2 "side-file\n"
"#]]
        .raw()
    );
    Ok(())
}

/// `A` is stacked on `low`, so its merge reaches its first parent through a branch, and only its
/// second one directly.
#[test]
fn integrate_upstream_commit_below_local_merge_stacked_on_a_branch() -> Result<()> {
    let (_tmp, _graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "local-merge-with-remote-advanced-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &["low"]);
            },
        )?;
    add_local_ref_at_ref(&repo, "low", "A~1")?;
    configure_tracking_for_branch_a(&mut repo)?;
    let mut ws = but_testsupport::graph_from_head(
        &repo,
        &meta,
        Default::default(),
        &mut db,
        Options::limited(),
    )?
    .into_workspace()?;

    let initial = get_initial_integration_steps_for_branch(
        r("refs/heads/A"),
        BranchIntegrationStrategy::PullRebase,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?
    .materialize(Default::default())?;

    // The remote commit goes between `low` and the merge, which keeps its side branch.
    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 3fb4466 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   42e5f52 (A) Merge side into A
|\
| * 723dd13 add side-file
* | 0b9028f (origin/A) add remote-file
|/
* f01c4f5 (low) local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    Ok(())
}

/// Apply the steps `plan` returns to `A`, which is a single merge stacked on `low`, and return the
/// resulting graph and the tree of `commit`. `plan` can move `origin/A` first.
fn integrate_into_merge_stacked_on_a_branch(
    commit: &str,
    plan: impl FnOnce(&gix::Repository) -> Result<Vec<InteractiveIntegrationStep>>,
) -> Result<(String, String)> {
    let (_tmp, _graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "local-merge-with-remote-advanced-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &["low"]);
            },
        )?;
    add_local_ref_at_ref(&repo, "low", "A~1")?;
    configure_tracking_for_branch_a(&mut repo)?;
    let integration = InteractiveIntegration {
        merge_base: repo.rev_parse_single("A~1")?.detach(),
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(repo.rev_parse_single("A")?.detach()),
        steps: plan(&repo)?,
    };
    let mut ws = but_testsupport::graph_from_head(
        &repo,
        &meta,
        Default::default(),
        &mut db,
        Options::limited(),
    )?
    .into_workspace()?;
    integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?
    .materialize(Default::default())?;
    let tree = repo
        .find_commit(repo.rev_parse_single(commit)?)?
        .tree_id()?;
    let tree = normalized_tree_snapshot(tree.detach(), &repo)?;
    Ok((normalized_graph_snapshot(&repo)?, tree))
}

#[test]
fn squashing_neighbouring_upstream_commits_keeps_the_changes_of_both() -> Result<()> {
    let (graph, tree) = integrate_into_merge_stacked_on_a_branch("A~1", |repo| {
        let first = repo.rev_parse_single("origin/A")?.detach();
        let mut tree = repo.edit_tree(repo.find_commit(first)?.tree_id()?.detach())?;
        let blob = repo.write_blob("second-file\n")?;
        tree.upsert("second-file", gix::objs::tree::EntryKind::Blob, blob)?;
        let second = repo.commit(
            "refs/remotes/origin/A",
            "add second-file",
            tree.write()?,
            [first],
        )?;
        Ok(vec![
            InteractiveIntegrationStep::Squash {
                commits: vec![first, second.detach()],
                message: Some("add both files".into()),
            },
            InteractiveIntegrationStep::Pick {
                commit_id: repo.rev_parse_single("A")?.detach(),
            },
        ])
    })?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 66df3fc (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   52b6ff9 (A) Merge side into A
|\
| * 723dd13 add side-file
* | 0f28988 add both files
|/
| * 212dc11 (origin/A) add second-file
| * 0b9028f add remote-file
|/
* f01c4f5 (low) local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    // The squash has the file of each commit.
    snapbox::assert_data_eq!(
        tree,
        snapbox::str![[r#"
2ad42de
├── remote-file:100644:29cb857 "remote-file\n"
└── second-file:100644:ef00667 "second-file\n"
"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn squashing_a_merge_with_its_upstream_version_keeps_the_merged_changes() -> Result<()> {
    let (graph, tree) = integrate_into_merge_stacked_on_a_branch("A", |repo| {
        let local = repo.rev_parse_single("A")?.detach();
        let mut commit = repo.find_commit(local)?.decode()?.to_owned()?;
        commit.message = "Reworded upstream".into();
        let upstream = repo.write_object(commit)?.detach();
        repo.reference(
            "refs/remotes/origin/A",
            upstream,
            gix::refs::transaction::PreviousValue::Any,
            "reword",
        )?;
        Ok(vec![InteractiveIntegrationStep::Squash {
            commits: vec![local, upstream],
            message: None,
        }])
    })?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* b8a0c78 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 868b9bc (A) Reworded upstream
| * cc3c11e (origin/A) Reworded upstream
|/|
| * 723dd13 add side-file
|/
* f01c4f5 (low) local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    // Both files are from the side branch, which both versions merged.
    snapbox::assert_data_eq!(
        tree,
        snapbox::str![[r#"
d43de54
├── remote-file:100644:29cb857 "remote-file\n"
└── side-file:100644:c08fdf2 "side-file\n"
"#]]
        .raw()
    );
    Ok(())
}

/// Apply the steps `plan` returns to `A`, which has diverged from `origin/A` and whose lower local
/// commit is `low`, and return the resulting graph. Linked worktrees that `plan` adds take part.
fn integrate_into_diverged_branch_stacked_on_low(
    plan: impl FnOnce(&gix::Repository) -> Result<Vec<InteractiveIntegrationStep>>,
) -> Result<String> {
    let (_tmp, _graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &["low"]);
            },
        )?;
    add_local_ref_at_ref(&repo, "low", "A~1")?;
    configure_tracking_for_branch_a(&mut repo)?;
    let integration = InteractiveIntegration {
        merge_base: repo.rev_parse_single("A~2")?.detach(),
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(repo.rev_parse_single("low")?.detach()),
        steps: plan(&repo)?,
    };
    db.worktree_meta_mut().mark_adopted()?;
    let mut ws = but_testsupport::graph_from_head(
        &repo,
        &meta,
        Default::default(),
        &mut db,
        Options {
            worktrees: true,
            ..Options::limited()
        },
    )?
    .into_workspace()?;
    integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?
    .materialize(Default::default())?;
    normalized_graph_snapshot(&repo)
}

#[test]
fn replacing_a_branch_with_its_upstream_keeps_the_history_of_the_branch_below() -> Result<()> {
    let graph = integrate_into_diverged_branch_stacked_on_low(|repo| {
        ["origin/A~1", "origin/A"]
            .into_iter()
            .map(|spec| {
                let commit_id = repo.rev_parse_single(spec)?.detach();
                Ok(InteractiveIntegrationStep::Pick { commit_id })
            })
            .collect()
    })?;
    // `low` isn't part of the new version of `A`, and still builds on the shared commit.
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* b3d4566 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 6a17628 (origin/A, A) remote change in A 2
* 715d7b0 remote change in A 1
| * 86838ae (low) local change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn squashing_upstream_commits_into_a_branch_keeps_the_history_of_the_branch_below() -> Result<()> {
    let graph = integrate_into_diverged_branch_stacked_on_low(|repo| {
        let id = |spec| anyhow::Ok(repo.rev_parse_single(spec)?.detach());
        Ok(vec![
            InteractiveIntegrationStep::Pick {
                commit_id: id("origin/A~1")?,
            },
            InteractiveIntegrationStep::Squash {
                commits: vec![id("low")?, id("origin/A")?],
                message: Some("squash".into()),
            },
            InteractiveIntegrationStep::Pick {
                commit_id: id("A")?,
            },
        ])
    })?;
    // `low` keeps the commit that went into the squash, which still builds on the shared commit.
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 8f7c4f4 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 6210912 (A) local change in A 2
* a2354f6 squash
| * 86838ae (low) local change in A 1
| | * 6a17628 (origin/A) remote change in A 2
| |/
|/|
* | 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn a_detached_worktree_on_a_left_out_commit_follows_the_commit_below_it() -> Result<()> {
    let graph = integrate_into_diverged_branch_stacked_on_low(|repo| {
        git(repo)
            .args(["worktree", "add", "--detach", "wt", "A"])
            .run();
        ["origin/A~1", "origin/A", "low"]
            .into_iter()
            .map(|spec| {
                let commit_id = repo.rev_parse_single(spec)?.detach();
                Ok(InteractiveIntegrationStep::Pick { commit_id })
            })
            .collect()
    })?;
    // `A` ends at `low` now, and the worktree's commit is still on top of it.
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 2e22b69 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 298d472 local change in A 2
|/
* 422a07d (low, A) local change in A 1
* 6a17628 (origin/A) remote change in A 2
* 715d7b0 remote change in A 1
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn leaving_out_a_merge_of_commits_that_conflict_with_upstream_succeeds() -> Result<()> {
    let (tmp, mut repo) = build_smart_squash_example_repo()?;
    let repo_dir = tmp.path();
    run_git(repo_dir, &["checkout", "-b", "side", "A~1"])?;
    append_and_commit(repo_dir, "side.txt", "side\n", "side")?;
    run_git(repo_dir, &["checkout", "-B", "A", "A~1"])?;
    append_and_commit(repo_dir, "local.txt", "local\n", "local")?;
    run_git(repo_dir, &["merge", "--no-ff", "-m", "merge side", "side"])?;
    run_git(repo_dir, &["branch", "-D", "side"])?;
    configure_tracking_for_branch_a(&mut repo)?;

    let id = |spec| anyhow::Ok(repo.rev_parse_single(spec)?.detach());
    let integration = InteractiveIntegration {
        merge_base: id("main")?,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(id("A~2")?),
        steps: vec![
            InteractiveIntegrationStep::Pick {
                commit_id: id("origin/A~1")?,
            },
            InteractiveIntegrationStep::Pick {
                commit_id: id("A~1")?,
            },
        ],
    };
    let (mut workspace, mut meta) = integration_workspace_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;
    let mut db = but_testsupport::in_memory_db();
    integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
    )?
    .materialize(Default::default())?;

    let message = |spec| anyhow::Ok(repo.find_commit(id(spec)?)?.message_raw()?.to_owned());
    assert_eq!(
        (message("A")?, message("A~1")?, id("A~2")?),
        ("local\n".into(), "remote parent\n".into(), id("main")?),
        "the merge can't be redone on top of the upstream commit, but nothing needs it anymore",
    );
    Ok(())
}

#[test]
fn integrate_upstream_merge_of_target_when_remote_is_ahead_of_local() -> Result<()> {
    let mut out = pull_rebase_branch_a(
        "remote-advanced-by-target-merge-with-workspace",
        &[
            ("origin/A", "remote-merge"),
            ("origin/main", "target"),
            ("A", "local"),
        ],
    )?;
    let (remote_merge, target, local) = (out.labels[0].0, out.labels[1].0, out.labels[2].0);

    // A forge's "update branch" merged the target into `origin/A`; `A` fast-forwards onto it.
    snapbox::assert_data_eq!(
        out.graph()?,
        snapbox::str![[r#"
* bfaae65 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   remote-merge (origin/A, A) Merge main into A
|\
| * target (origin/main, main) add target-file
* | local local change in A 1
|/
* cfbcc20 init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.repo.rev_parse_single("A")?.detach(),
        remote_merge,
        "a branch that is only behind takes the remote merge as is"
    );
    assert_eq!(
        out.parents("A")?,
        vec![local, target],
        "the merge keeps the target as its second parent"
    );
    // The target's change arrives with the merge.
    snapbox::assert_data_eq!(
        out.tree("A")?,
        snapbox::str![[r#"
b0913ec
└── target-file:100644:b9969fd "target-file\n"
"#]]
        .raw()
    );
    assert_eq!(
        out.next_plan_step_count()?,
        0,
        "once `A` is at `origin/A` there is nothing left to integrate"
    );
    Ok(())
}

#[test]
fn integrate_upstream_octopus_merge_when_remote_is_ahead_of_local() -> Result<()> {
    let out = pull_rebase_branch_a(
        "remote-advanced-by-octopus-merge-with-workspace",
        &[
            ("origin/A", "octopus"),
            ("origin/A^2", "feat1"),
            ("origin/A^3", "feat2"),
            ("A", "local"),
        ],
    )?;
    let (octopus, feat1, feat2, local) = (
        out.labels[0].0,
        out.labels[1].0,
        out.labels[2].0,
        out.labels[3].0,
    );

    // `A` fast-forwards onto the octopus merge.
    snapbox::assert_data_eq!(
        out.graph()?,
        snapbox::str![[r#"
* 11117be (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*-.   octopus (origin/A, A) Merge feat1 and feat2 into A
|\ \
| | * feat2 add feat2-file
| |/
|/|
| * feat1 add feat1-file
|/
* local local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.repo.rev_parse_single("A")?.detach(),
        octopus,
        "a branch that is only behind takes the octopus merge as is"
    );
    assert_eq!(
        out.parents("A")?,
        vec![local, feat1, feat2],
        "the octopus merge keeps all its parents in their original order"
    );
    Ok(())
}

#[test]
fn integrate_upstream_merge_commit_next_to_another_stack() -> Result<()> {
    let out = integrate_branch_a(
        "remote-advanced-by-merge-next-to-another-stack-with-workspace",
        BranchIntegrationStrategy::PullRebase,
        &["B"],
        &[
            ("origin/A", "remote-merge"),
            ("origin/A^2", "feat"),
            ("A", "local"),
            ("B", "b"),
        ],
    )?;
    let (remote_merge, feat, local, b) = (
        out.labels[0].0,
        out.labels[1].0,
        out.labels[2].0,
        out.labels[3].0,
    );

    // `A` fast-forwards onto the remote merge, the workspace commit still merges both stacks.
    snapbox::assert_data_eq!(
        out.graph()?,
        snapbox::str![[r#"
*   a1e3271 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
| * b (B) add b-file
* |   remote-merge (origin/A, A) Merge feat into A
|\ \
| * | feat add feat-file
|/ /
* / local local change in A 1
|/
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.parents("A")?,
        vec![local, feat],
        "the merge keeps both parents in their original order"
    );
    assert_eq!(
        out.parents("gitbutler/workspace")?,
        vec![remote_merge, b],
        "the workspace commit follows `A` to the remote merge and keeps `B` unchanged"
    );
    Ok(())
}

#[test]
fn integrate_upstream_merge_of_another_stack_that_is_behind_locally() -> Result<()> {
    let mut out = integrate_branch_a(
        "remote-advanced-by-merge-of-another-stack-with-workspace",
        BranchIntegrationStrategy::PullRebase,
        &["C"],
        &[
            ("origin/A", "remote-merge"),
            ("origin/C", "c2"),
            ("C", "c1"),
            ("A", "local"),
        ],
    )?;
    let (remote_merge, c2, c1, local) = (
        out.labels[0].0,
        out.labels[1].0,
        out.labels[2].0,
        out.labels[3].0,
    );

    assert_eq!(
        out.repo.rev_parse_single("A")?.detach(),
        remote_merge,
        "`A` takes the merge of `C` as it is on the remote"
    );
    assert_eq!(
        out.parents("A")?,
        vec![local, c2],
        "the merge brings in `C`'s commit that local `C` lacks"
    );
    assert_eq!(
        out.repo.rev_parse_single("C")?.detach(),
        c1,
        "local `C` is not touched by updating `A`"
    );
    // `A` has both of `C`'s files through the merge.
    snapbox::assert_data_eq!(
        out.tree("A")?,
        snapbox::str![[r#"
6c6614d
├── c1-file:100644:1c6a34b "c1-file\n"
└── c2-file:100644:88e4add "c2-file\n"
"#]]
        .raw()
    );

    configure_tracking_for_branch(&mut out.repo, "C")?;
    let mut workspace = but_testsupport::graph_from_head(
        &out.repo,
        &out.meta,
        Default::default(),
        &mut out.db,
        Options::limited(),
    )?
    .into_workspace()?;
    let initial = get_initial_integration_steps_for_branch(
        r("refs/heads/C"),
        BranchIntegrationStrategy::PullRebase,
        &mut workspace,
        &mut out.meta,
        &out.repo,
        &mut out.db,
    )?;
    integrate_branch_with_steps(
        r("refs/heads/C"),
        initial.integration,
        &mut workspace,
        &mut out.meta,
        &out.repo,
        &mut out.db,
    )?
    .materialize(Default::default())?;

    // Updating `C` afterwards fast-forwards it; both stacks then share `C`'s commits.
    snapbox::assert_data_eq!(
        out.graph()?,
        snapbox::str![[r#"
*   af352c4 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
* | remote-merge (origin/A, A) Merge C into A
|\|
| * c2 (origin/C, C) add c2-file
| * c1 add c1-file
* | local local change in A 1
|/
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.repo.rev_parse_single("C")?.detach(),
        c2,
        "`C` catches up with `origin/C` when it is updated"
    );
    Ok(())
}

#[test]
fn integrate_with_merge_strategy_keeps_local_merge_below_the_upstream_merge() -> Result<()> {
    let out = integrate_branch_a(
        "local-merge-with-remote-advanced-with-workspace",
        BranchIntegrationStrategy::Merge,
        &[],
        &[
            ("origin/A", "remote-commit"),
            ("A^2", "side"),
            ("A", "local-merge"),
            ("A~1", "base"),
        ],
    )?;
    let (remote_commit, side, local_merge, base) = (
        out.labels[0].0,
        out.labels[1].0,
        out.labels[2].0,
        out.labels[3].0,
    );

    // The local merge is kept, then the upstream tip is merged on top of it.
    snapbox::assert_data_eq!(
        out.plan.as_str(),
        snapbox::str![[r#"
merge-base base
pick local-merge
merge remote-commit
"#]]
    );
    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&out.repo)?,
        snapbox::str![[r#"
* 4319bbd (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   85fbbc6 (A) Merge 0b9028f512ce7fe2878959478a0d0867007bb757 into previous commit
|\
| * 0b9028f (origin/A) add remote-file
* |   41dbfd9 Merge side into A
|\ \
| |/
|/|
| * 723dd13 add side-file
|/
* f01c4f5 local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
        .raw()
    );
    assert_eq!(
        out.parents("A~1")?,
        vec![base, side],
        "the local merge keeps the base as first parent and its side branch"
    );
    assert_eq!(
        out.repo.rev_parse_single("A~1")?.detach(),
        local_merge,
        "the local merge is unchanged below the new merge"
    );
    assert_eq!(
        out.parents("A")?,
        vec![local_merge, remote_commit],
        "the upstream tip is merged into the previous commit"
    );
    // The tip has the remote change and the side branch's file.
    snapbox::assert_data_eq!(
        out.tree("A")?,
        snapbox::str![[r#"
d43de54
├── remote-file:100644:29cb857 "remote-file\n"
└── side-file:100644:c08fdf2 "side-file\n"
"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn integrate_remote_advanced_branch_with_parallel_empty_branch() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-advanced-with-empty-top-branch",
            |meta| {
                add_stack_with_segments(meta, 1, "feature-foo", StackState::InWorkspace, &[]);
                add_stack_with_segments(meta, 2, "empty-branch", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* cd9798c (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 412aade (origin/feature-foo) update foo.txt (remote)
|/
* f0c6d1c (feature-foo) add foo.txt
* da7bed3 (origin/main, main, empty-branch) add main.txt
"#]]
    );

    let mut ws = graph.into_workspace()?;
    configure_tracking_for_branch(&mut repo, "feature-foo")?;
    let initial = get_initial_integration_steps_for_branch(
        r("refs/heads/feature-foo"),
        BranchIntegrationStrategy::PullRebase,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;

    let remote_commit = repo.rev_parse_single("origin/feature-foo")?.detach();
    let local_commit = repo.rev_parse_single("feature-foo")?.detach();
    let labels = [
        (remote_commit, "remote-commit"),
        (local_commit, "local-commit"),
    ];

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(&initial.integration, &labels),
        snapbox::str![[r#"
merge-base local-commit
pick remote-commit
"#]]
    );
    let rebase = integrate_branch_with_steps(
        r("refs/heads/feature-foo"),
        initial.integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        labeled_graph_snapshot(&repo, &labels)?,
        snapbox::str![[r#"
*   9bafbf1 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\
* | remote-commit (origin/feature-foo, feature-foo) update foo.txt (remote)
* | local-commit add foo.txt
|/
* da7bed3 (origin/main, main, empty-branch) add main.txt
"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn initial_pull_rebase_plan_includes_workspace_local_commits_above_branch_ref() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-advanced-with-local-workspace-commit",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* ea0ece6 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 5ea7c50 local change in A 3
| * f15e6ab (origin/A) remote change in A 3
|/
* 220cc98 (A) local change in A 2
* f01c4f5 local change in A 1
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;
    configure_tracking_for_branch_a(&mut repo)?;
    let initial = get_initial_integration_steps_for_branch(
        r("refs/heads/A"),
        BranchIntegrationStrategy::PullRebase,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;

    let remote_commit = repo.rev_parse_single("origin/A")?.detach();
    let local_commit_3 = repo.rev_parse_single("gitbutler/workspace~1")?.detach();
    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let base = repo.rev_parse_single("main")?.detach();
    let labels = [
        (remote_commit, "remote-commit"),
        (local_commit_3, "local-commit-3"),
        (local_commit_2, "local-commit-2"),
        (local_commit_1, "local-commit-1"),
        (base, "base"),
    ];

    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(&initial, &labels),
        snapbox::str![[r#"
* local-commit-3 (A) local change in A 3
| * remote-commit (origin/A) remote change in A 3
|/
* local-commit-2 local change in A 2
"#]]
    );

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(&initial.integration, &labels),
        snapbox::str![[r#"
merge-base local-commit-2
pick remote-commit
pick local-commit-3
"#]]
    );
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        labeled_graph_snapshot(&repo, &labels)?,
        snapbox::str![[r#"
* bf6f03c (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 705502a (A) local change in A 3
* remote-commit (origin/A) remote change in A 3
* local-commit-2 local change in A 2
* local-commit-1 local change in A 1
* base (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_initial_pull_rebase_plan_for_one_local_and_one_remote_commit() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;
    configure_tracking_for_branch_a(&mut repo)?;
    let initial = get_initial_integration_steps_for_branch(
        r("refs/heads/A"),
        BranchIntegrationStrategy::PullRebase,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;

    let local_tip = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_tip = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let base = repo.rev_parse_single("A~2")?.detach();
    let labels = [
        (local_tip, "local-tip"),
        (local_commit_1, "local-commit-1"),
        (remote_tip, "remote-tip"),
        (remote_commit_1, "remote-commit-1"),
        (base, "base"),
    ];

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(&initial.integration, &labels),
        snapbox::str![[r#"
merge-base base
pick remote-commit-1
pick remote-tip
pick local-commit-1
pick local-tip
"#]]
    );
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        labeled_graph_snapshot(&repo, &labels)?,
        snapbox::str![[r#"
* 455d393 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 298d472 (A) local change in A 2
* 422a07d local change in A 1
* remote-tip (origin/A) remote change in A 2
* remote-commit-1 remote change in A 1
* base shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_squashed_local_commits() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: remote_commit_2,
        },
        InteractiveIntegrationStep::Squash {
            commits: vec![local_commit_1, local_commit_2],
            message: Some("squashed local commits".to_string()),
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* d40c966 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* fb4b9eb (A) squashed local commits
* 6a17628 (origin/A) remote change in A 2
* 715d7b0 remote change in A 1
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    assert_eq!(branch_tip.message_raw()?, "squashed local commits");

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_squashed_remote_commits() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_1,
        },
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_2,
        },
        InteractiveIntegrationStep::Squash {
            commits: vec![remote_commit_1, remote_commit_2],
            message: Some("squashed remote commits".to_string()),
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 93f69a1 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 1577fe9 (A) squashed remote commits
* 8347946 local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    assert_eq!(branch_tip.message_raw()?, "squashed remote commits");

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_squashed_remote_into_local_commits() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Squash {
            commits: vec![remote_commit_1, local_commit_1],
            message: Some("squash commits 1".to_string()),
        },
        InteractiveIntegrationStep::Squash {
            commits: vec![remote_commit_2, local_commit_2],
            message: Some("squash commits 2".to_string()),
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* b3a4b49 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* b5f69de (A) squash commits 2
* a9e262f squash commits 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_squashed_remote_into_local_conflicts() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace-conflicting",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 8fd8fb6 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 61c4a24 (A) local change in A 1
| * f03fc2c (origin/A, new-origin) remote change in A 1
|/
* 2b73dee (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_1 = repo.rev_parse_single("A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A")?.detach();
    let local_and_remote = repo.rev_parse_single("main")?.detach();
    let steps = vec![InteractiveIntegrationStep::Squash {
        commits: vec![remote_commit_1, local_commit_1],
        message: Some("squashed conflicting commits".to_string()),
    }];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* f03fc2c (origin/A, new-origin) remote change in A 1
| * 19567a9 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 9e257ee (A) [conflict] squashed conflicting commits
|/
* 2b73dee (origin/main, main) init-integration
"#]]
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    assert!(Commit::from_id(branch_tip.id.attach(&repo))?.is_conflicted());
    snapbox::assert_data_eq!(
        branch_tip.message_raw()?.to_string(),
        snapbox::str![[r#"
[conflict] squashed conflicting commits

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
    snapbox::assert_data_eq!(normalized_tree_snapshot(branch_tip.tree_id()?.detach(), &repo)?, snapbox::str![[r#"
450d676
├── .auto-resolution:276d2b4
│   └── shared.txt:100644:4083037 "local\n"
├── .conflict-base-0:48e531d
│   └── shared.txt:100644:df967b9 "base\n"
├── .conflict-files:100644:d0a3da4 "ancestorEntries = [\"shared.txt\"]\nourEntries = [\"shared.txt\"]\ntheirEntries = [\"shared.txt\"]\n"
├── .conflict-side-0:276d2b4
│   └── shared.txt:100644:4083037 "local\n"
├── .conflict-side-1:cd74779
│   └── shared.txt:100644:9c998f7 "remote\n"
└── shared.txt:100644:4083037 "local\n"
"#]].raw());

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_merge_remote_into_local_conflicts() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace-conflicting",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* 8fd8fb6 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 61c4a24 (A) local change in A 1
| * f03fc2c (origin/A, new-origin) remote change in A 1
|/
* 2b73dee (origin/main, main) init-integration
"#]]
    );

    let mut ws = graph.into_workspace()?;

    let local_commit_1 = repo.rev_parse_single("A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A")?.detach();
    let local_and_remote = repo.rev_parse_single("main")?.detach();
    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps: vec![
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_1,
            },
            InteractiveIntegrationStep::Merge {
                commit_id: remote_commit_1,
            },
        ],
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a41d4aa (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   e22740e (A) [conflict] Merge f03fc2cb7251fb1707fa0f7bee28eb507ec1405c into previous commit
|\
| * f03fc2c (origin/A, new-origin) remote change in A 1
* | 61c4a24 local change in A 1
|/
* 2b73dee (origin/main, main) init-integration
"#]]
        .raw()
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    assert!(
        Commit::from_id(branch_tip.id.attach(&repo))?.is_conflicted(),
        "merge integration should materialize a conflicted commit when upstream and local changes conflict",
    );
    assert_eq!(
        branch_tip.message_raw()?,
        format!(
            "[conflict] Merge {remote_commit_1} into previous commit\n\nGitButler-Conflict: This is a GitButler-managed conflicted commit. Files are auto-resolved\n   using the \"ours\" side. The commit tree contains additional directories:\n     .conflict-side-0  — our tree\n     .conflict-side-1  — their tree\n     .conflict-base-0  — the merge base tree\n     .auto-resolution  — the auto-resolved tree\n     .conflict-files   — metadata about conflicted files\n   To manually resolve, check out this commit, remove the directories\n   listed above, resolve the conflicts, and amend the commit.\n"
        ),
        "merge integration should write the standard conflicted-commit message",
    );

    let merge_parents = branch_tip.parent_ids().collect::<Vec<_>>();
    assert_eq!(
        merge_parents.len(),
        2,
        "conflicted merge integration should still produce a merge commit",
    );
    assert_eq!(
        merge_parents[1], remote_commit_1,
        "merge integration should retain the upstream commit as the second parent even when conflicted",
    );

    let first_parent = repo.find_commit(merge_parents[0])?;
    assert_eq!(
        first_parent.message_raw()?,
        "local change in A 1\n",
        "merge integration should retain the local commit as first parent even when conflicted",
    );

    snapbox::assert_data_eq!(normalized_tree_snapshot(branch_tip.tree_id()?.detach(), &repo)?, snapbox::str![[r#"
450d676
├── .auto-resolution:276d2b4
│   └── shared.txt:100644:4083037 "local\n"
├── .conflict-base-0:48e531d
│   └── shared.txt:100644:df967b9 "base\n"
├── .conflict-files:100644:d0a3da4 "ancestorEntries = [\"shared.txt\"]\nourEntries = [\"shared.txt\"]\ntheirEntries = [\"shared.txt\"]\n"
├── .conflict-side-0:276d2b4
│   └── shared.txt:100644:4083037 "local\n"
├── .conflict-side-1:cd74779
│   └── shared.txt:100644:9c998f7 "remote\n"
└── shared.txt:100644:4083037 "local\n"
"#]].raw());

    Ok(())
}

#[test]
fn integrate_upstream_commits_into_local_with_merge_remote_into_local_conflicts_preview()
-> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace-conflicting",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;

    let local_commit_1 = repo.rev_parse_single("A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A")?.detach();
    let local_and_remote = repo.rev_parse_single("main")?.detach();
    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps: vec![
            InteractiveIntegrationStep::Pick {
                commit_id: local_commit_1,
            },
            InteractiveIntegrationStep::Merge {
                commit_id: remote_commit_1,
            },
        ],
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    let preview_graph = rebase.overlayed_graph()?;
    let preview_workspace = preview_graph.into_workspace()?;
    let ref_info = but_workspace::graph_to_ref_info(
        &preview_workspace,
        rebase.repo(),
        but_workspace::ref_info::Options {
            traversal: but_graph::init::Options::limited(),
            expensive_commit_info: true,
            ..Default::default()
        },
    )?;

    assert!(
        !ref_info.stacks.is_empty(),
        "dry-run branch integration preview should produce stack information"
    );

    Ok(())
}

#[test]
fn integrate_upstream_precomputes_squash_before_later_step_graph_rewiring() -> Result<()> {
    let (_tmp, graph, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;

    let mut ws = graph.into_workspace()?;

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let local_and_remote = repo.rev_parse_single("A~2")?.detach();
    let expected_squash_tree = repo.find_commit(local_commit_2)?.tree_id()?.detach();
    let steps = vec![
        InteractiveIntegrationStep::Squash {
            commits: vec![local_commit_1, local_commit_2],
            message: Some("squashed local commits".to_string()),
        },
        InteractiveIntegrationStep::Pick {
            commit_id: local_commit_2,
        },
    ];

    let integration = InteractiveIntegration {
        merge_base: local_and_remote,
        expected_target_tip: None,
        expected_upstream_tip: None,
        first_local_not_integrated: Some(local_commit_1),
        steps,
    };

    configure_tracking_for_branch_a(&mut repo)?;
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        integration,
        &mut ws,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    let mut current_commit_id = repo.rev_parse_single("A")?.detach();
    let squashed_commit_id = loop {
        let commit = repo.find_commit(current_commit_id)?;
        if commit.message_raw()? == "squashed local commits" {
            break current_commit_id;
        }
        let Some(parent_id) = commit.parent_ids().next() else {
            panic!("prepared squash should still be materialized into first-parent history");
        };
        current_commit_id = parent_id.detach();
    };
    let squashed_commit = repo.find_commit(squashed_commit_id)?;
    assert_eq!(
        squashed_commit.tree_id()?,
        expected_squash_tree,
        "squash tree should be computed from the original repo topology before later graph rewiring",
    );

    Ok(())
}

#[test]
fn initial_steps_remote_diverged_with_workspace_are_in_application_order() -> Result<()> {
    let (_tmp, _graph, mut repo, mut _meta, _description, _db) =
        named_writable_scenario_with_description_and_graph(
            "remote-diverged-with-workspace",
            |meta| {
                add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            },
        )?;
    configure_tracking_for_branch_a(&mut repo)?;

    snapbox::assert_data_eq!(
        normalized_graph_snapshot(&repo)?,
        snapbox::str![[r#"
* a7060f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 8347946 (A) local change in A 2
* 86838ae local change in A 1
| * 6a17628 (origin/A) remote change in A 2
| * 715d7b0 remote change in A 1
|/
* 621b98a shared local/remote
* cfbcc20 (origin/main, main) init-integration
"#]]
    );

    let local_commit_2 = repo.rev_parse_single("A")?.detach();
    let local_commit_1 = repo.rev_parse_single("A~1")?.detach();
    let remote_commit_2 = repo.rev_parse_single("origin/A")?.detach();
    let remote_commit_1 = repo.rev_parse_single("origin/A~1")?.detach();
    let merge_base = repo.rev_parse_single("A~2")?.detach();
    configure_tracking_for_branch_a(&mut repo)?;

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;

    snapbox::assert_data_eq!(
        labeled_integration_snapshot(
            &initial.integration,
            &[
                (merge_base, "merge-base"),
                (local_commit_2, "local-commit-2"),
                (local_commit_1, "local-commit-1"),
                (remote_commit_2, "remote-commit-2"),
                (remote_commit_1, "remote-commit-1"),
            ]
        ),
        snapbox::str![[r#"
merge-base merge-base
pick remote-commit-1
pick remote-commit-2
pick local-commit-1
pick local-commit-2
"#]]
    );

    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(
            &initial,
            &[
                (merge_base, "merge-base"),
                (local_commit_2, "local-commit-2"),
                (local_commit_1, "local-commit-1"),
                (remote_commit_2, "remote-commit-2"),
                (remote_commit_1, "remote-commit-1"),
            ]
        ),
        snapbox::str![[r#"
* local-commit-2 (A) local change in A 2
* local-commit-1 local change in A 1
| * remote-commit-2 (origin/A) remote change in A 2
| * remote-commit-1 remote change in A 1
|/
* merge-base shared local/remote
"#]]
    );

    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![
            remote_commit_1,
            remote_commit_2,
            local_commit_1,
            local_commit_2
        ],
        "expected parent-to-child application order for the integrated branch"
    );

    Ok(())
}

#[test]
fn initial_steps_example_1_keep_integrated_target_history_out_of_divergence() -> Result<()> {
    let (_tmp, mut repo) = build_branch_integration_example_repo(
        ExampleScenario::TargetHistoryExcludedFromDivergence,
    )?;
    configure_tracking_for_branch_a(&mut repo)?;

    let b = repo.rev_parse_single("main")?.detach();
    let c = repo.rev_parse_single("A")?.detach();
    let d = repo.rev_parse_single("origin/A")?.detach();
    let x = repo.rev_parse_single("origin/main")?.detach();

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;

    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(&initial, &[(b, "B"), (c, "C"), (d, "D"), (x, "X")]),
        snapbox::str![[r#"
* C (A) C
| * D (origin/A) D
|/
* B [historically-integrated:B] B
"#]]
    );
    snapbox::assert_data_eq!(
        labeled_integration_snapshot(&initial.integration, &[(b, "B"), (c, "C"), (d, "D")]),
        snapbox::str![[r#"
merge-base B
pick D
pick C
"#]]
    );

    assert_eq!(
        initial.integration.merge_base, b,
        "example 1 merge-base should remain B"
    );
    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![d, c],
        "example 1 should keep upstream then local editable commits in application order",
    );
    assert_eq!(
        initial
            .divergence
            .local_only
            .iter()
            .map(|commit| commit.id)
            .collect::<Vec<_>>(),
        vec![c],
        "example 1 should only show the local tip above the merge-base",
    );
    assert_eq!(
        initial
            .divergence
            .upstream_only
            .iter()
            .map(|commit| commit.id)
            .collect::<Vec<_>>(),
        vec![d],
        "example 1 should only show the upstream tip above the merge-base",
    );
    assert!(
        !initial
            .divergence
            .local_only
            .iter()
            .chain(initial.divergence.upstream_only.iter())
            .any(|commit| commit.id == x),
        "example 1 keeps target-only history out of divergence rows",
    );

    Ok(())
}

#[test]
fn initial_steps_example_2_excludes_integrated_local_commits_but_keeps_them_visible() -> Result<()>
{
    let (_tmp, mut repo) = build_branch_integration_example_repo(
        ExampleScenario::LocalCommitHistoricallyIntegratedOnTarget,
    )?;
    configure_tracking_for_branch_a(&mut repo)?;

    let a = repo.rev_parse_single("main")?.detach();
    let b = repo.rev_parse_single("A~1")?.detach();
    let c = repo.rev_parse_single("A")?.detach();
    let d = repo.rev_parse_single("origin/A")?.detach();

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;

    assert_eq!(
        initial.integration.merge_base, a,
        "example 2 merge-base should remain A"
    );
    assert_eq!(
        initial.integration.first_local_not_integrated,
        Some(c),
        "example 2 should record the first editable local commit as execution metadata",
    );
    // Pick only commit D and commit C.
    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![d, c],
        "example 2 should skip integrated local B while keeping local C editable",
    );
    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(&initial, &[(a, "A"), (b, "B"), (c, "C"), (d, "D")]),
        snapbox::str![[r#"
* C (A) C
* B [historically-integrated:B] B
| * D (origin/A) D
|/
* A [historically-integrated:A] A
"#]]
    );
    assert_eq!(
        initial.divergence.local_only[1].target_relation,
        IntegrationDivergenceTargetRelation::HistoricallyIntegrated {
            target_commit_id: b
        },
        "example 2 should annotate integrated local B with the target commit that contains it",
    );

    Ok(())
}

#[test]
fn apply_initial_steps_example_2_also_applies_integrated_local_commits() -> Result<()> {
    let (_tmp, mut repo) = build_branch_integration_example_repo(
        ExampleScenario::LocalCommitHistoricallyIntegratedOnTarget,
    )?;
    configure_tracking_for_branch_a(&mut repo)?;
    let b = repo.rev_parse_single("A~1")?.detach();
    let c = repo.rev_parse_single("A")?.detach();
    let d = repo.rev_parse_single("origin/A")?.detach();

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;
    assert_eq!(
        initial.integration.first_local_not_integrated,
        Some(c),
        "example 2 should pick c as the first non-integrated local commit"
    );
    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![d, c],
        "example 2 should still omit integrated local commits from the editable plan"
    );

    let (mut workspace, mut meta) = integration_workspace_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;
    let mut db = but_testsupport::in_memory_db();
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
    )?;

    rebase.materialize(Default::default())?;
    let c_prime = repo.rev_parse_single("A")?.detach();
    let d_prime = repo.rev_parse_single("A~1")?.detach();
    assert_ne!(
        d_prime, d,
        "example 2 should apply upstream D onto the integrated local base"
    );
    assert_eq!(
        repo.find_commit(d_prime)?
            .parent_ids()
            .map(|id| id.detach())
            .collect::<Vec<_>>(),
        vec![b],
        "rebuilt upstream D should keep historically integrated local B as its base",
    );
    assert_eq!(
        repo.find_commit(c_prime)?
            .parent_ids()
            .map(|id| id.detach())
            .collect::<Vec<_>>(),
        vec![d_prime],
        "rebuilt local C should be applied after rebuilt upstream D",
    );

    Ok(())
}

#[test]
fn apply_initial_steps_does_not_replay_an_upstream_commit_already_merged_locally() -> Result<()> {
    let (_tmp, mut repo) =
        build_branch_integration_example_repo(ExampleScenario::LocalMergeContainsUpstreamCommit {
            target_contains_merge: true,
        })?;
    configure_tracking_for_branch_a(&mut repo)?;
    let local_merge = repo.rev_parse_single("A~1")?.detach();
    let local_tip = repo.rev_parse_single("A")?.detach();
    let upstream_parent = repo.rev_parse_single("origin/A~1")?.detach();
    let upstream_tip = repo.rev_parse_single("origin/A")?.detach();

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;
    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![upstream_tip, local_tip],
        "the plan should omit the upstream commit already reachable through the local merge",
    );
    let (mut workspace, mut meta) = integration_workspace_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;
    let mut db = but_testsupport::in_memory_db();
    let rebase = integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
    )?;
    rebase.materialize(Default::default())?;

    assert_eq!(
        repo.rev_parse_single("A~2")?.detach(),
        local_merge,
        "the existing local merge should remain the base of the rebuilt commits",
    );
    let local_merge_parents = repo
        .find_commit(local_merge)?
        .parent_ids()
        .map(|id| id.detach())
        .collect::<Vec<_>>();
    assert_eq!(
        local_merge_parents.get(1),
        Some(&upstream_parent),
        "the local merge should retain the upstream commit as its second parent",
    );
    assert_eq!(
        repo.find_commit(repo.rev_parse_single("A")?.detach())?
            .message_raw()?,
        repo.find_commit(local_tip)?.message_raw()?,
        "the local tip should remain the child-most rebuilt commit",
    );
    assert_eq!(
        repo.find_commit(repo.rev_parse_single("A~1")?.detach())?
            .message_raw()?,
        repo.find_commit(upstream_tip)?.message_raw()?,
        "only the missing upstream tip should be inserted above the local merge",
    );

    Ok(())
}

#[test]
fn pick_remote_replays_upstream_commit_only_reachable_through_discarded_local_merge() -> Result<()>
{
    let (_tmp, mut repo) =
        build_branch_integration_example_repo(ExampleScenario::LocalMergeContainsUpstreamCommit {
            target_contains_merge: false,
        })?;
    configure_tracking_for_branch_a(&mut repo)?;
    let upstream_parent = repo.rev_parse_single("origin/A~1")?.detach();
    let upstream_tip = repo.rev_parse_single("origin/A")?.detach();

    let initial = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::PickRemote,
    )?;
    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![upstream_parent, upstream_tip],
        "pick-remote should keep upstream commits whose containing local merge is discarded",
    );

    let (mut workspace, mut meta) = integration_workspace_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;
    let mut db = but_testsupport::in_memory_db();
    integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
    )?
    .materialize(Default::default())?;
    assert_eq!(
        repo.find_commit(repo.rev_parse_single("A~1")?.detach())?
            .message_raw()?,
        repo.find_commit(upstream_parent)?.message_raw()?,
        "the rebuilt branch should retain the upstream parent's changes",
    );

    Ok(())
}

#[test]
fn pick_remote_does_not_replay_upstream_commit_reachable_below_rebuild_boundary() -> Result<()> {
    let (_tmp, mut repo) =
        build_branch_integration_example_repo(ExampleScenario::LocalMergeContainsUpstreamCommit {
            target_contains_merge: true,
        })?;
    configure_tracking_for_branch_a(&mut repo)?;
    let upstream_tip = repo.rev_parse_single("origin/A")?.detach();

    let initial = initial_integration_for_branch_with_strategy(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
        BranchIntegrationStrategy::PickRemote,
    )?;
    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![upstream_tip],
        "pick-remote should omit upstream commits retained below the rebuild boundary",
    );
    let (mut workspace, mut meta) = integration_workspace_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;
    let mut db = but_testsupport::in_memory_db();
    integrate_branch_with_steps(
        r("refs/heads/A"),
        initial.integration,
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
    )?
    .materialize(Default::default())?;

    Ok(())
}

#[test]
fn initial_steps_example_3_keeps_integrated_upstream_commits_editable() -> Result<()> {
    let (_tmp, mut repo) = build_branch_integration_example_repo(
        ExampleScenario::UpstreamCommitHistoricallyIntegratedOnTarget,
    )?;
    configure_tracking_for_branch_a(&mut repo)?;

    let b = repo.rev_parse_single("A~1")?.detach();
    let c = repo.rev_parse_single("A")?.detach();
    let x = repo.rev_parse_single("origin/A~1")?.detach();
    let d = repo.rev_parse_single("origin/A")?.detach();

    let initial = initial_integration_for_branch(
        r("refs/heads/A"),
        &repo,
        Some(r("refs/remotes/origin/main")),
    )?;

    assert_eq!(
        initial.integration.merge_base, b,
        "example 3 merge-base should remain B"
    );
    // Pick X, D and C
    assert_eq!(
        pick_step_ids(&initial.integration.steps),
        vec![x, d, c],
        "example 3 should keep integrated upstream X editable before D and local C",
    );
    snapbox::assert_data_eq!(
        labeled_divergence_snapshot(&initial, &[(b, "B"), (c, "C"), (d, "D"), (x, "X")]),
        snapbox::str![[r#"
* C (A) C
| * D (origin/A) D
| * X [historically-integrated:X] X
|/
* B [historically-integrated:B] B
"#]]
    );

    Ok(())
}

fn configure_tracking_for_branch_a(repo: &mut gix::Repository) -> Result<()> {
    configure_tracking_for_branch(repo, "A")
}

fn configure_tracking_for_branch(repo: &mut gix::Repository, branch: &str) -> Result<()> {
    let mut cfg = repo.config_snapshot_mut();
    cfg.set_raw_value(
        "remote.origin.fetch",
        gix::bstr::BStr::new(b"+refs/heads/*:refs/remotes/origin/*"),
    )?;
    cfg.set_raw_value("remote.origin.url", gix::bstr::BStr::new(b"."))?;
    let remote_key = format!("branch.{branch}.remote");
    cfg.set_raw_value(&remote_key, gix::bstr::BStr::new(b"origin"))?;
    let merge_key = format!("branch.{branch}.merge");
    let merge_value = format!("refs/heads/{branch}");
    cfg.set_raw_value(&merge_key, gix::bstr::BStr::new(merge_value.as_bytes()))?;
    Ok(())
}

fn pick_step_ids(steps: &[InteractiveIntegrationStep]) -> Vec<gix::ObjectId> {
    steps
        .iter()
        .map(|step| match step {
            InteractiveIntegrationStep::Pick { commit_id, .. }
            | InteractiveIntegrationStep::Merge { commit_id, .. } => *commit_id,
            InteractiveIntegrationStep::Squash { commits, .. } => {
                *commits.last().expect("squash step should contain commits")
            }
        })
        .collect()
}

fn add_local_ref_at_ref(repo: &gix::Repository, new_branch: &str, target: &str) -> Result<()> {
    let workdir = repo.workdir().expect("writable scenarios are non-bare");
    let target_id = repo.rev_parse_single(target)?.detach();

    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(workdir)
        .arg("update-ref")
        .arg(format!("refs/heads/{new_branch}"))
        .arg(target_id.to_string())
        .status()?;

    if !status.success() {
        bail!("failed to create local reference refs/heads/{new_branch}");
    }

    Ok(())
}

#[derive(Clone, Copy)]
enum ExampleScenario {
    TargetHistoryExcludedFromDivergence,
    LocalCommitHistoricallyIntegratedOnTarget,
    UpstreamCommitHistoricallyIntegratedOnTarget,
    LocalMergeContainsUpstreamCommit { target_contains_merge: bool },
}

fn build_branch_integration_example_repo(
    scenario: ExampleScenario,
) -> Result<(TempDir, gix::Repository)> {
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().to_path_buf();

    run_git(&repo_dir, &["init", "--initial-branch=main"])?;
    run_git(&repo_dir, &["config", "user.name", "GitButler Tests"])?;
    run_git(&repo_dir, &["config", "user.email", "tests@gitbutler.com"])?;
    run_git(&repo_dir, &["config", "commit.gpgsign", "false"])?;

    write_file(&repo_dir, "story.txt", "A\n")?;
    run_git(&repo_dir, &["add", "story.txt"])?;
    run_git(&repo_dir, &["commit", "-m", "A"])?;
    let a = git_rev_parse(&repo_dir, "HEAD")?;

    match scenario {
        ExampleScenario::TargetHistoryExcludedFromDivergence => {
            append_and_commit(&repo_dir, "story.txt", "B\n", "B")?;
            let b = git_rev_parse(&repo_dir, "HEAD")?;

            run_git(&repo_dir, &["checkout", "-b", "A", &b])?;
            append_and_commit(&repo_dir, "story.txt", "C\n", "C")?;

            run_git(&repo_dir, &["checkout", "-b", "target-main", &b])?;
            append_and_commit(&repo_dir, "story.txt", "X\n", "X")?;

            run_git(&repo_dir, &["checkout", "-b", "upstream-a", &b])?;
            append_and_commit(&repo_dir, "story.txt", "D\n", "D")?;
        }
        ExampleScenario::LocalCommitHistoricallyIntegratedOnTarget => {
            run_git(&repo_dir, &["checkout", "-b", "A", &a])?;
            append_and_commit(&repo_dir, "story.txt", "B\n", "B")?;
            let b = git_rev_parse(&repo_dir, "HEAD")?;
            append_and_commit(&repo_dir, "story.txt", "C\n", "C")?;

            run_git(&repo_dir, &["checkout", "-b", "target-main", &b])?;
            append_and_commit(&repo_dir, "story.txt", "X\n", "X")?;

            run_git(&repo_dir, &["checkout", "-b", "upstream-a", &a])?;
            append_and_commit(&repo_dir, "story.txt", "D\n", "D")?;
        }
        ExampleScenario::UpstreamCommitHistoricallyIntegratedOnTarget => {
            run_git(&repo_dir, &["checkout", "-b", "A", &a])?;
            append_and_commit(&repo_dir, "story.txt", "B\n", "B")?;
            let b = git_rev_parse(&repo_dir, "HEAD")?;
            append_and_commit(&repo_dir, "story.txt", "C\n", "C")?;

            run_git(&repo_dir, &["checkout", "-b", "target-main", &b])?;
            append_and_commit(&repo_dir, "story.txt", "X\n", "X")?;
            let x = git_rev_parse(&repo_dir, "HEAD")?;

            run_git(&repo_dir, &["checkout", "-b", "upstream-a", &x])?;
            append_and_commit(&repo_dir, "story.txt", "D\n", "D")?;
        }
        ExampleScenario::LocalMergeContainsUpstreamCommit {
            target_contains_merge,
        } => {
            run_git(&repo_dir, &["checkout", "-b", "A", &a])?;
            append_and_commit(&repo_dir, "local.txt", "A1\n", "A1")?;

            run_git(&repo_dir, &["checkout", "-b", "upstream-a", &a])?;
            append_and_commit(&repo_dir, "upstream.txt", "U1\n", "U1")?;
            let u1 = git_rev_parse(&repo_dir, "HEAD")?;
            append_and_commit(&repo_dir, "upstream.txt", "U2\n", "U2")?;

            run_git(&repo_dir, &["checkout", "A"])?;
            run_git(&repo_dir, &["merge", "--no-ff", &u1, "-m", "L"])?;
            run_git(
                &repo_dir,
                &[
                    "branch",
                    "target-main",
                    if target_contains_merge { "HEAD" } else { &a },
                ],
            )?;
            append_and_commit(&repo_dir, "local.txt", "C\n", "C")?;
        }
    }

    let target_tip = git_rev_parse(&repo_dir, "target-main")?;
    let upstream_tip = git_rev_parse(&repo_dir, "upstream-a")?;
    run_git(
        &repo_dir,
        &["update-ref", "refs/remotes/origin/main", &target_tip],
    )?;
    run_git(
        &repo_dir,
        &["update-ref", "refs/remotes/origin/A", &upstream_tip],
    )?;
    run_git(&repo_dir, &["checkout", "A"])?;

    let mut repo = gix::open(repo_dir)?;
    configure_tracking_for_branch(&mut repo, "main")?;
    Ok((tmp, repo))
}

fn build_smart_squash_example_repo() -> Result<(TempDir, gix::Repository)> {
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().to_path_buf();

    run_git(&repo_dir, &["init", "--initial-branch=main"])?;
    run_git(&repo_dir, &["config", "user.name", "GitButler Tests"])?;
    run_git(&repo_dir, &["config", "user.email", "tests@gitbutler.com"])?;
    run_git(&repo_dir, &["config", "commit.gpgsign", "false"])?;

    write_file(&repo_dir, "story.txt", "base\n")?;
    run_git(&repo_dir, &["add", "story.txt"])?;
    run_git(&repo_dir, &["commit", "-m", "base"])?;
    let merge_base = git_rev_parse(&repo_dir, "HEAD")?;

    run_git(&repo_dir, &["checkout", "-b", "A", &merge_base])?;
    append_and_commit(&repo_dir, "story.txt", "local parent\n", "local parent")?;
    append_and_commit(&repo_dir, "story.txt", "local tip\n", "local tip")?;

    run_git(&repo_dir, &["checkout", "-b", "upstream-a", &merge_base])?;
    append_and_commit(&repo_dir, "story.txt", "remote parent\n", "remote parent")?;
    append_and_commit(&repo_dir, "story.txt", "remote tip\n", "remote tip")?;

    let main_tip = git_rev_parse(&repo_dir, "main")?;
    let upstream_tip = git_rev_parse(&repo_dir, "upstream-a")?;
    run_git(
        &repo_dir,
        &["update-ref", "refs/remotes/origin/main", &main_tip],
    )?;
    run_git(
        &repo_dir,
        &["update-ref", "refs/remotes/origin/A", &upstream_tip],
    )?;
    run_git(&repo_dir, &["checkout", "A"])?;

    let mut repo = gix::open(repo_dir)?;
    configure_tracking_for_branch(&mut repo, "main")?;
    Ok((tmp, repo))
}

fn append_and_commit(
    repo_dir: &std::path::Path,
    path: &str,
    content: &str,
    message: &str,
) -> Result<()> {
    let file_path = repo_dir.join(path);
    let mut current = std::fs::read_to_string(&file_path).unwrap_or_default();
    current.push_str(content);
    std::fs::write(file_path, current)?;
    run_git(repo_dir, &["add", path])?;
    run_git(repo_dir, &["commit", "-m", message])?;
    Ok(())
}

fn rewrite_commits_with_change_ids(
    repo: &gix::Repository,
    ref_name: &str,
    revs_parent_to_child: &[&str],
    change_ids: &[Option<ChangeId>],
) -> Result<Vec<gix::ObjectId>> {
    assert_eq!(
        revs_parent_to_child.len(),
        change_ids.len(),
        "test helper must get one Change-Id option per commit"
    );
    let mut rewritten_commit_ids = Vec::with_capacity(revs_parent_to_child.len());
    let old_commit_ids = revs_parent_to_child
        .iter()
        .map(|rev| repo.rev_parse_single(*rev).map(|id| id.detach()))
        .collect::<std::result::Result<Vec<_>, _>>()?;

    for (old_commit_id, change_id) in old_commit_ids.iter().zip(change_ids) {
        let mut commit = repo.find_commit(*old_commit_id)?.decode()?.to_owned()?;
        commit.tree = repo.find_commit(*old_commit_id)?.tree_id()?.detach();
        if let Some(parent_id) = rewritten_commit_ids.last().copied() {
            commit.parents = vec![parent_id].into();
        }

        if let Some(change_id) = change_id {
            Headers::from_change_id(change_id.clone()).set_in_commit(&mut commit);
        } else {
            Headers::remove_in_commit(&mut commit);
        }

        rewritten_commit_ids.push(repo.write_object(commit)?.detach());
    }

    let tip = *rewritten_commit_ids
        .last()
        .expect("test helper should be called with at least one commit");
    repo.reference(
        ref_name,
        tip,
        gix::refs::transaction::PreviousValue::Any,
        "rewrite commits with Change-Ids".as_bytes().as_bstr(),
    )?;

    Ok(rewritten_commit_ids)
}

fn write_file(repo_dir: &std::path::Path, path: &str, content: &str) -> Result<()> {
    std::fs::write(repo_dir.join(path), content)?;
    Ok(())
}

fn git_rev_parse(repo_dir: &std::path::Path, rev: &str) -> Result<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .arg("rev-parse")
        .arg(rev)
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "git rev-parse failed for {rev}"
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn run_git(repo_dir: &std::path::Path, args: &[&str]) -> Result<()> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(args)
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "git command failed: git {args:?}",
    );
    Ok(())
}

fn r(name: &str) -> &gix::refs::FullNameRef {
    name.try_into().expect("statically known valid ref-name")
}
