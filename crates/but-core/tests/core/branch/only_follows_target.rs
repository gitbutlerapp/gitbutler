use but_core::{
    branch::follows_target,
    ref_metadata::{LocalRefName, ProjectMeta},
};
use but_testsupport::{invoke_bash, open_repo, writable_scenario};

#[test]
fn only_where_git_put_it_on_the_target() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("unborn-empty");
    invoke_bash(
        "git commit -q --allow-empty -m one && git tag one
         commit() { git tag $2 $(git commit-tree -p $1 -m $2 one^{tree}); }
         commit one two && commit two three && commit one own
         git remote add origin elsewhere
         fetched() { GIT_COMMITTER_DATE=\"2000-01-0$1 00:00:00 +0000\" git update-ref -m fetch refs/remotes/origin/main $2; }
         fetched 2 one && fetched 4 two && fetched 6 three
         git update-ref refs/remotes/origin/b two
         git branch -q -u origin/main main",
        &repo,
    );
    let project_meta = ProjectMeta {
        target_ref: Some(LocalRefName::new("refs/heads/main".try_into()?)?),
        target_commit_id: None,
        push_remote: None,
    };

    for (day, script, expected) in [
        (7, "git branch b two", true),
        (7, "git branch b three", true),
        (7, "git branch --track b origin/main", true),
        (7, "git branch old two && git branch -m old b", true),
        (7, "git switch -q -c b one && git reset -q two", true),
        (
            7,
            "git switch -q -c b one && git merge -q --ff-only two",
            true,
        ),
        (7, "git switch -q -c b one && git rebase -q two", true),
        // As when we pull in between.
        (
            7,
            "git switch -q -c b one && git update-ref refs/heads/b two && git reset -q three",
            true,
        ),
        // As when that is undone.
        (
            7,
            "git branch b one && git reflog exists refs/heads/b &&
             git update-ref refs/heads/b two && git update-ref -m 'GitButler reference' refs/heads/b one",
            true,
        ),
        // The upstream got the commit from the branch, or from where the branch got it.
        (3, "git branch b two", false),
        (
            7,
            "git branch b one && git update-ref refs/heads/b two",
            false,
        ),
        (
            7,
            "git switch -q -c b one && git commit -q --allow-empty -m own && git reset -q two",
            false,
        ),
        // A commit of ours landed, and then the branch got more from the target.
        (
            3,
            "git switch -q -c b one && git update-ref refs/heads/b two && git reset -q &&
             GIT_COMMITTER_DATE='2000-01-07 00:00:00 +0000' git merge -q --ff-only three",
            false,
        ),
        // `own` could have landed by a merge.
        (7, "git switch -q -c b own && git reset -q two", false),
        (7, "git branch b own", false),
        (7, "git branch --track b origin/b", false),
        (7, "git branch b two && rm .git/logs/refs/heads/b", false),
    ] {
        invoke_bash(
            &format!(
                "git checkout -q --detach one
                 git branch --list b | grep -q b && git branch -q -D b
                 export GIT_COMMITTER_DATE='2000-01-0{day} 00:00:00 +0000'
                 {script}"
            ),
            &repo,
        );
        let repo = open_repo(repo.path())?;
        assert_eq!(
            follows_target(&repo, &project_meta, "refs/heads/b".try_into()?),
            expected,
            "on day {day}: {script}"
        );
    }
    Ok(())
}
