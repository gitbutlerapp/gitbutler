use anyhow::Result;
use but_testsupport::{CommandExt, git_at_dir};

#[test]
fn one_vbranch_in_workspace() -> Result<()> {
    init_env();
    let (ctx, _tmp) = project_ctx("one-vbranch-in-workspace")?;
    let list = list_branches(&ctx, None)?;
    assert_eq!(list.len(), 1);

    assert_equal(
        &list[0],
        ExpectedBranchListing {
            identity: "virtual".into(),
            virtual_branch_given_name: Some("virtual"),
            virtual_branch_in_workspace: true,
            has_local: true,
            ..Default::default()
        },
        "It's a bare virtual branch with no commit",
    );
    Ok(())
}

#[test]
fn one_vbranch_in_workspace_one_commit() -> Result<()> {
    init_env();
    let (ctx, _tmp) = project_ctx("one-vbranch-in-workspace-one-commit")?;
    let list = list_branches(&ctx, None)?;
    assert_eq!(list.len(), 1);

    assert_equal(
        &list[0],
        ExpectedBranchListing {
            identity: "virtual".into(),
            virtual_branch_given_name: Some("virtual"),
            virtual_branch_in_workspace: true,
            has_local: true,
            ..Default::default()
        },
        "It's a bare virtual branch with a single commit",
    );
    Ok(())
}

#[test]
fn target_remote_can_be_missing_from_git_config() -> Result<()> {
    init_env();
    let (mut ctx, tmp) =
        crate::driverless::writable_context("for-listing.sh", "one-vbranch-in-workspace")?;
    let repo_path = tmp.path().join("one-vbranch-in-workspace");
    git_at_dir(&repo_path)
        .args(["config", "--remove-section", "remote.origin"])
        .run();
    ctx.repo.get_mut()?.reload()?;

    {
        let repo = ctx.repo.get()?;
        assert!(
            repo.try_find_reference("refs/remotes/origin/main")?
                .is_some(),
            "precondition: stale target remote-tracking ref should still exist"
        );
        assert!(
            repo.find_remote("origin").is_err(),
            "precondition: origin remote should no longer be configured"
        );
    }

    let list = list_branches(&ctx, None)?;
    assert_eq!(list.len(), 1);
    assert_equal(
        &list[0],
        ExpectedBranchListing {
            identity: "virtual".into(),
            virtual_branch_given_name: Some("virtual"),
            virtual_branch_in_workspace: true,
            has_local: true,
            ..Default::default()
        },
        "Listing should not require the target remote to still be configured",
    );
    Ok(())
}

mod util {
    use anyhow::Result;
    use but_ctx::Context;
    use gitbutler_branch_actions::BranchIdentity;
    use gitbutler_branch_actions::{BranchListing, BranchListingFilter};

    /// A flattened and simplified mirror of `BranchListing` for comparing the actual and expected data.
    #[derive(Debug, PartialEq)]
    pub struct ExpectedBranchListing<'a> {
        pub identity: BranchIdentity,
        pub remotes: Vec<&'a str>,
        pub virtual_branch_given_name: Option<&'a str>,
        pub virtual_branch_in_workspace: bool,
        pub has_local: bool,
    }

    impl Default for ExpectedBranchListing<'static> {
        fn default() -> Self {
            ExpectedBranchListing {
                identity: "invalid-identity-should-always-be-specified".into(),
                remotes: vec![],
                virtual_branch_given_name: None,
                virtual_branch_in_workspace: false,
                has_local: false,
            }
        }
    }

    pub fn assert_equal(
        BranchListing {
            name,
            remotes,
            stack: virtual_branch,
            updated_at: _,
            head: _, // NOTE: can't have stable commits while `gitbutler-change-id` is not stable/is a UUID.
            last_commiter: _,
            has_local,
        }: &BranchListing,
        expected: ExpectedBranchListing,
        msg: &str,
    ) {
        assert_eq!(*name, expected.identity, "identity: {msg}");
        assert_eq!(
            *remotes,
            expected
                .remotes
                .into_iter()
                .map(|name| gix::remote::Name::symbol(name).expect("symbolic fixture remote"))
                .collect::<Vec<_>>(),
            "remotes: {msg}"
        );
        assert_eq!(
            virtual_branch.as_ref().map(|b| b.given_name.as_str()),
            expected.virtual_branch_given_name,
            "virtual-branch-name: {msg}"
        );
        assert_eq!(
            virtual_branch.as_ref().is_some_and(|b| b.in_workspace),
            expected.virtual_branch_in_workspace,
            "virtual-branch-in-workspace: {msg}"
        );
        assert_eq!(*has_local, expected.has_local, "{msg}");
    }

    /// This function affects all tests, but those who care should just call it, assuming
    /// they all care for the same default value.
    /// If not, they should be placed in their own integration test or run with `#[serial_test:serial]`.
    /// For `list_branches` it's needed as it compares the current author with commit authors to determine ownership.
    pub fn init_env() {
        for (name, value) in [
            ("GIT_AUTHOR_DATE", "2000-01-01 00:00:00 +0000"),
            ("GIT_AUTHOR_EMAIL", "author@example.com"),
            ("GIT_AUTHOR_NAME", "author"),
            ("GIT_COMMITTER_DATE", "2000-01-02 00:00:00 +0000"),
            ("GIT_COMMITTER_EMAIL", "committer@example.com"),
            ("GIT_COMMITTER_NAME", "committer"),
        ] {
            unsafe { std::env::set_var(name, value) };
        }
    }

    pub fn project_ctx(name: &str) -> Result<(Context, tempfile::TempDir)> {
        crate::driverless::writable_context("for-listing.sh", name)
    }

    pub fn list_branches(
        ctx: &Context,
        filter: Option<BranchListingFilter>,
    ) -> Result<Vec<BranchListing>> {
        let mut branches = gitbutler_branch_actions::list_branches(ctx, filter, None)?;
        branches.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(branches)
    }
}
pub use util::{ExpectedBranchListing, assert_equal, init_env, list_branches, project_ctx};
