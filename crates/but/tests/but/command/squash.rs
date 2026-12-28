use snapbox::str;

use crate::{
    command::util::{
        branch_commit_cli_id_for_file, branch_commit_cli_ids,
        commit_file_with_worktree_changes_as_two_hunks, commit_two_files_as_two_hunks_each,
        status_json_with_files as status_json,
    },
    utils::{CommandExt, Sandbox},
};

#[test]
fn rejects_unnamed_segment_as_source_or_target() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("one-stack-anonymous-segment");
    env.setup_metadata(&["A"]);

    for command in ["squash g0 -m test", "squash tpm -t g0 -m test"] {
        env.but(command)
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: Cannot operate on anonymous branch 'g0'

Hint: Name it with `but reword g0` first! Note that the short ID is likely to change when the branch is named.

"#]]);
    }
}

fn one_branch_three_commits() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "content of one");
    env.file("two", "content of two");
    env.file("three", "content of three");

    env.but("commit -m 'add one' one").assert().success();
    env.but("commit -m 'add two' two").assert().success();
    env.but("commit -m 'add three' three").assert().success();

    env
}

fn two_branches() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "content of one");
    env.file("two", "content of two");
    env.file("three", "content of three");
    env.file("four", "content of four");

    env.but("commit -b one -m 'add one' one").assert().success();
    env.but("commit -b one -m 'add two' two").assert().success();

    env.but("commit -b second -m 'add three' three")
        .assert()
        .success();
    env.but("commit -b second -m 'add four' four")
        .assert()
        .success();

    env
}

fn scenario_with_uncommitted_changes() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "content of one");
    env.file("two", "content of two");
    env.file("three", "content of three");

    env.but("commit --empty --no-message").assert().success();

    env
}

#[test]
fn squash_two_commits() {
    let env = one_branch_three_commits();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   wmm add three
┊│     wmm:o A three
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash wmm --target zxw --message 'squashed'")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed wmm into zxw

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   zxw squashed
┊│     zxw:o A three
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("undo").assert().success();

    env.but("squash wmm --target zxw --message 'squashed' --json")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "newCommitId": "7dc61bd6d3e94e8d0d5bd33a41b5d8743bf656d3",
  "newCommitChangeId": "zxwvrwkvrsnkmqstkrorswsxonwpyqtk"
}

"#]]);
}

#[test]
fn squash_multiple_sources() {
    let env = one_branch_three_commits();

    env.but("squash wmm zxw --target unl --message 'squashed'")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed wmm, zxw into unl

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   unl squashed
┊│     unl:k A one
┊│     unl:o A three
┊│     unl:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_between_oldest_and_newest_commit() {
    let env = one_branch_three_commits();

    // Squashing the oldest commit into the newest one has to carry `one` into the target,
    // even though removing the source rewrites the commits in between.
    env.but("squash unl --target wmm --message 'squashed'")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed unl into wmm

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   wmm squashed
┊│     wmm:k A one
┊│     wmm:o A three
┊●   zxw add two
┊│     zxw:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("undo").assert().success();

    // The same squash in the other direction ends up with the same files per commit.
    env.but("squash wmm --target unl --message 'squashed'")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed wmm into unl

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   zxw add two
┊│     zxw:t A two
┊●   unl squashed
┊│     unl:k A one
┊│     unl:o A three
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn use_target_message() {
    let env = one_branch_three_commits();

    env.but("squash wmm --target zxw --use-target-message")
        .assert()
        .success();

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● zxw author 2000-01-01 00:00:00 +0000 (sha 24ba093)
┊│     add two
┊│     zxw:o A three
┊│     zxw:t A two
┊● unl author 2000-01-01 00:00:00 +0000 (sha 72aceac)
┊│     add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn use_source_message() {
    let env = one_branch_three_commits();

    env.but("squash wmm --target zxw --use-source-message")
        .assert()
        .success();

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● zxw author 2000-01-01 00:00:00 +0000 (sha 83dd951)
┊│     add three
┊│     zxw:o A three
┊│     zxw:t A two
┊● unl author 2000-01-01 00:00:00 +0000 (sha 72aceac)
┊│     add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_whole_branch() {
    let env = one_branch_three_commits();

    env.but("squash a-branch-1 -m 'squashed a branch'")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed branch 'a-branch-1' into unl

"#]]);

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● unl author 2000-01-01 00:00:00 +0000 (sha ed1d278)
┊│     squashed a branch
┊│     unl:k A one
┊│     unl:o A three
┊│     unl:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_whole_branch_into_commit_on_same_branch() {
    let env = one_branch_three_commits();

    env.but("squash a-branch-1 -t zxw --use-target-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed branch 'a-branch-1' into zxw

"#]]);

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● zxw author 2000-01-01 00:00:00 +0000 (sha 1a1b8f3)
┊│     add two
┊│     zxw:k A one
┊│     zxw:o A three
┊│     zxw:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_whole_branch_into_commit_on_other_branch() {
    let env = one_branch_three_commits();

    env.but("commit -b target-branch -m 'new commit on new branch'")
        .assert()
        .success();

    env.file("file", "new file");
    env.but("commit file -b add-file-branch -m 'add file'")
        .assert()
        .success();

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ fi [add-file-branch]
┊● vkm author 2000-01-01 00:00:00 +0000 (sha 327daf7)
┊│     add file
┊│     vkm:q A file
├╯
┊
┊╭┄ ta [target-branch]
┊● tqv author 2000-01-01 00:00:00 +0000 (sha d1ca6df) (no changes)
┊│     new commit on new branch
├╯
┊
┊╭┄ br [a-branch-1]
┊● wmm author 2000-01-01 00:00:00 +0000 (sha cc25973)
┊│     add three
┊│     wmm:o A three
┊● zxw author 2000-01-01 00:00:00 +0000 (sha 23dc0c8)
┊│     add two
┊│     zxw:t A two
┊● unl author 2000-01-01 00:00:00 +0000 (sha 72aceac)
┊│     add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash a-branch-1 add-file-branch -t tqv --use-target-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed branches 'a-branch-1', 'add-file-branch' into tqv

"#]]);

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ta [target-branch] [HEAD]
┊● tqv author 2000-01-01 00:00:00 +0000 (sha 5ce6b4f)
┊│     new commit on new branch
┊│     tqv:q A file
┊│     tqv:k A one
┊│     tqv:o A three
┊│     tqv:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_multiple_branches_into_commit_on_one_of_the_branch_sources() {
    let env = one_branch_three_commits();

    env.but("commit -b target-branch -m 'target commit'")
        .assert()
        .success();
    env.but("commit -b target-branch -m 'random commit on target-branch'")
        .assert()
        .success();

    env.file("file", "new file");
    env.but("commit file -b add-file-branch -m 'add file'")
        .assert()
        .success();

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ fi [add-file-branch]
┊● vkm author 2000-01-01 00:00:00 +0000 (sha 327daf7)
┊│     add file
┊│     vkm:q A file
├╯
┊
┊╭┄ ta [target-branch]
┊● qvx author 2000-01-01 00:00:00 +0000 (sha b9eb681) (no changes)
┊│     random commit on target-branch
┊● tqv author 2000-01-01 00:00:00 +0000 (sha 6dae581) (no changes)
┊│     target commit
├╯
┊
┊╭┄ br [a-branch-1]
┊● wmm author 2000-01-01 00:00:00 +0000 (sha cc25973)
┊│     add three
┊│     wmm:o A three
┊● zxw author 2000-01-01 00:00:00 +0000 (sha 23dc0c8)
┊│     add two
┊│     zxw:t A two
┊● unl author 2000-01-01 00:00:00 +0000 (sha 72aceac)
┊│     add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash target-branch a-branch-1 add-file-branch -t tqv --use-target-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed branches 'target-branch', 'a-branch-1', 'add-file-branch' into tqv

"#]]);

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ta [target-branch] [HEAD]
┊● tqv author 2000-01-01 00:00:00 +0000 (sha 2a2f0c1)
┊│     target commit
┊│     tqv:q A file
┊│     tqv:k A one
┊│     tqv:o A three
┊│     tqv:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_reword_with_editor() {
    let env = one_branch_three_commits();

    env.file(
        ".git/editor.sh",
        "printf 'message from editor\\n' > \"$1\"\n",
    );
    let editor_path = env.projects_root().join(".git/editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.but("squash a-branch-1")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed branch 'a-branch-1' into unl

"#]]);

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● unl author 2000-01-01 00:00:00 +0000 (sha a806dcc)
┊│     message from editor
┊│     unl:k A one
┊│     unl:o A three
┊│     unl:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_combine_messages_with_editor() {
    let env = one_branch_three_commits();

    env.file(".git/editor.sh", "true");
    let editor_path = env.projects_root().join(".git/editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.but("squash a-branch-1")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed branch 'a-branch-1' into unl

"#]]);

    // Keep the target message first, followed by sources in newest-first branch order.
    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● unl author 2000-01-01 00:00:00 +0000 (sha 615f4cb)
┊│     add one  add three  add two
┊│     unl:k A one
┊│     unl:o A three
┊│     unl:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn agent_squash_without_message_keeps_combined_message_instead_of_editor() {
    let env = one_branch_three_commits();

    // Agents get no editor even if one is configured; a spawned editor would fail the test.
    env.but("squash a-branch-1")
        .as_agent()
        .env("GIT_EDITOR", "false")
        .assert()
        .success();

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● unl author 2000-01-01 00:00:00 +0000 (sha 615f4cb)
┊│     add one  add three  add two
┊│     unl:k A one
┊│     unl:o A three
┊│     unl:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn json_squash_without_message_keeps_combined_message_instead_of_editor() {
    let env = one_branch_three_commits();

    // JSON runs get no editor even if one is configured; a spawned editor would fail the test.
    env.but("squash a-branch-1 --json")
        .env("GIT_EDITOR", "false")
        .assert()
        .success();

    env.but("status -fv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊● unl author 2000-01-01 00:00:00 +0000 (sha 615f4cb)
┊│     add one  add three  add two
┊│     unl:k A one
┊│     unl:o A three
┊│     unl:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn cannot_squash_nothing() {
    let env = one_branch_three_commits();

    env.but("squash")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
error: the following required arguments were not provided:
  <SOURCES>...

Usage: but squash <SOURCES>...

For more information, try '--help'.

Examples:
  but squash <commit>... -t <other-commit> -m "message"   # squash commits into another commit
  but squash <branch> -m "message"                # squash a branch into a single commit
  but squash <file> -t <commit>                    # move an uncommitted file into a commit
  but squash <commit>:<file>:<hunk> -t <other-commit> # move a committed hunk to another commit

"#]]);
}

#[test]
fn cannot_mix_sources() {
    let env = one_branch_three_commits();

    env.but("squash a-branch-1 wmm --target unl")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot mix different types of sources

"#]]);
}

#[test]
fn cannot_squash_multiple_commits_without_target() {
    let env = one_branch_three_commits();

    env.but("squash wmm unl")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: When --target isn't used the source must be exactly one branch

Hint: To squash into the last source, use `but squash wmm -t unl`

"#]]);
}

#[test]
fn cannot_squash_multiple_branches_without_target() {
    let env = one_branch_three_commits();

    env.but("commit --no-message -b second-branch")
        .assert()
        .success();

    env.but("squash a-branch-1 second-branch")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: When --target isn't used the source must be exactly one branch

Hint: To squash into the last source, use `but squash a-branch-1 -t second-branch`

"#]]);
}

#[test]
fn cannot_squash_branch_with_just_one_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "content of one");
    env.but("commit -m 'add one' one -b the-branch")
        .assert()
        .success();

    env.but("squash the-branch -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Need at least 2 commits to squash

"#]]);
}

#[test]
fn cannot_squash_commit_into_itself() {
    let env = one_branch_three_commits();

    env.but("squash wmm -t wmm")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot squash a commit into itself

Hint: Use a --target that is not also a source

"#]]);
}

#[test]
fn cannot_squash_empty_branch_into_itself() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("branch new empty-branch").assert().success();

    env.but("squash empty-branch")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot squash empty branch into itself

"#]]);
}

#[test]
fn cannot_squash_empty_branch_into_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit -m 'target commit'").assert().success();

    env.but("branch new empty-branch").assert().success();

    env.but("squash empty-branch -t a-branch-1")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Need at least 2 commits to squash

"#]]);
}

#[test]
fn aborts_on_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file.txt", "file content");
    env.but("commit -m 'add file'").assert().success();

    env.file("file.txt", "changed file content");
    env.but("commit -m 'change file'").assert().success();

    env.file("other.txt", "other content");
    env.but("commit -m 'add other file'").assert().success();

    env.remove_file("file.txt");
    env.but("commit -m 'remove file'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   nvz remove file
┊│     nvz:u D file.txt
┊●   pkx add other file
┊│     pkx:x A other.txt
┊●   lyo change file
┊│     lyo:u M file.txt
┊●   oyv add file
┊│     oyv:u A file.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // The hint names the commit that also changes file.txt, but not the one that adds other.txt.
    env.but("squash nvz -t oyv")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot squash commits that would result in merge conflicts

Hint: Earlier commits change the same lines. To squash them along, run `but squash nvz lyo -t oyv`

"#]]);

    env.but("squash nvz lyo -t oyv -u").assert().success();
}

#[test]
fn refuses_to_squash_into_a_conflicted_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file.txt", "first\n");
    env.but("commit -m 'add file'").assert().success();
    env.file("file.txt", "first\nsecond\n");
    env.but("commit -m 'change file'").assert().success();
    env.file("other.txt", "other content");
    env.but("commit -m 'add other file'").assert().success();

    // `uzk` builds on `mrl`, so it conflicts below it.
    env.but("move mrl --above uzk").assert().success();

    env.but("squash loz -t uzk")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot squash commits that would result in merge conflicts

Hint: Start resolving with `but resolve conflicts uzk`, then squash again

"#]]);
    env.but("resolve conflicts uzk").assert().success();
}

#[test]
fn cannot_squash_into_commits_on_unapplied_branches() {
    let env = two_branches();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ se [second]
┊●   uqr add four
┊│     uqr:q A four
┊●   slw add three
┊│     slw:o A three
├╯
┊
┊╭┄ on [one]
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // Unapplied commits have no change ID in the workspace map, so use the commit ID intentionally.
    let unapplied_target = env.invoke_git("rev-parse --short=7 refs/heads/second");
    env.but("unapply second").assert().success();

    env.but(format!("squash zxw -t {unapplied_target}"))
        .assert()
        .failure()
        .stderr_eq(format!(
            "Error: Could not find target: '{unapplied_target}'\n\n\
             Hint: --target must be an applied commit, branch, or @. Run `but status` for applicable targets.\n"
        ));
}

#[test]
fn cannot_squash_unapplied_branch() {
    let env = two_branches();

    env.but("unapply second").assert().success();

    env.but("squash second")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find branch: 'second'

Hint: Run `but status` for applicable targets.

"#]]);
}

#[test]
fn cannot_squash_branch_with_one_commit_into_that_one_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash A -t tpm")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Need at least 2 commits to squash

"#]]);
}

#[test]
fn squash_with_duplicate_commit_sources() {
    let env = one_branch_three_commits();

    env.but("squash wmm wmm -t zxw -u")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed wmm into zxw

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   zxw add two
┊│     zxw:o A three
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_with_duplicate_branch_sources() {
    let env = two_branches();

    env.but("squash one one -t uqr --use-source-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Squashed branch 'one' into uqr

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ se [second] [HEAD]
┊●   uqr add two
┊│     uqr:q A four
┊│     uqr:k A one
┊│     uqr:t A two
┊●   slw add three
┊│     slw:o A three
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
    // Repeated branch arguments must preserve source order without repeating messages.
    snapbox::assert_data_eq!(
        env.invoke_git("log -1 --format=%B second"),
        str!["add two\n\nadd one"]
    );
}

#[test]
fn amend_uncommitted_files_into_commit() {
    let env = scenario_with_uncommitted_changes();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   kl   A one
┊   or   A three
┊   twop A two
┊
┊╭┄ br [a-branch-1]
┊●   tqv (no commit message) (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("squash one two -t tqv -u")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Amended tqv

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   or A three
┊
┊╭┄ br [a-branch-1]
┊●   tqv (no commit message)
┊│     tqv:k A one
┊│     tqv:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn amend_all_uncommitted_changes_into_commit() {
    let env = scenario_with_uncommitted_changes();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   kl   A one
┊   or   A three
┊   twop A two
┊
┊╭┄ br [a-branch-1]
┊●   tqv (no commit message) (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("squash @ -t tqv -u")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Amended tqv

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   tqv (no commit message)
┊│     tqv:k A one
┊│     tqv:o A three
┊│     tqv:t A two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn amend_uncommitted_hunks_into_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    let lines = std::iter::repeat_n("line\n", 10).collect::<Vec<_>>();
    env.file("file", lines.concat());

    env.but("commit -b my-branch --no-message")
        .assert()
        .success();

    env.prepend_file("file", "top");
    env.append_file("file", "bottom");

    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:9 M file │
─────────────╯

@@ -1,3 +1,4 @@
───────────────
  ┊ 1 │ +topline
1 ┊ 2 │  line
2 ┊ 3 │  line
3 ┊ 4 │  line

─────────────╮
 qs:5 M file │
─────────────╯

@@ -7,4 +8,4 @@
───────────────
 7 ┊  8 │  line
 8 ┊  9 │  line
 9 ┊ 10 │  line
10 ┊    │ -line
   ┊ 11 │ +bottom
/ No newline at end of file

"#]]);

    env.but("squash qs:9 -t nky -u")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Amended nky

"#]]);

    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:5 M file │
─────────────╯

@@ -8,4 +8,4 @@
───────────────
 8 ┊  8 │  line
 9 ┊  9 │  line
10 ┊ 10 │  line
11 ┊    │ -line
   ┊ 11 │ +bottom
/ No newline at end of file

"#]]);
}

#[test]
fn amend_all_uncommitted_changes_when_area_is_empty() {
    let env = one_branch_three_commits();

    env.but("squash @ -t wmm -u")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Amended wmm

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   wmm add three
┊│     wmm:o A three
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn amend_committed_file() {
    let env = one_branch_three_commits();

    env.but("squash wmm:o -t zxw -u")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Amended zxw

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   wmm add three (no changes)
┊●   zxw add two
┊│     zxw:o A three
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn cannot_amend_files_from_different_commits() {
    let env = one_branch_three_commits();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   wmm add three
┊│     wmm:o A three
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash wmm:o zxw:t -t unl -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: All committed changes must come from the same commit. Found changes from [..] and [..]

"#]]);
}

#[test]
fn cannot_amend_files_in_ways_that_cause_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "file content");
    env.but("commit -m 'add file'").assert().success();

    env.file("file", "changed");
    env.but("commit -m 'change file'").assert().success();

    env.remove_file("file");
    env.but("commit -m 'remove file'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   xnw remove file
┊│     xnw:q D file
┊●   qon change file
┊│     qon:q M file
┊●   lrm add file
┊│     lrm:q A file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash xnw:q -t lrm -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: The changes conflict with the destination commit, so they can't move into it

"#]]);

    // "change file" has no conflicts, but would get one without the file it changes.
    env.but("squash lrm:q -t qon -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: The changes conflict with the destination commit, so they can't move into it

"#]]);
}

#[test]
fn cannot_move_changes_into_a_conflicted_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "file content");
    env.but("commit -m 'add file'").assert().success();
    env.file("file", "changed");
    env.but("commit -m 'change file'").assert().success();
    env.file("other", "other");
    env.but("commit -m 'add other'").assert().success();
    // Below the commit that adds the file it changes, "change file" is conflicted.
    env.but("move qon --below lrm").assert().success();

    env.but("squash mwo:m -t qon -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: The commit to move changes into has conflicts. Resolve them first.

"#]]);
}

#[test]
fn squash_into_branch_tip() {
    let env = one_branch_three_commits();

    env.file("file", "file content");

    env.but("squash file -t a-branch-1 -u")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Amended wmm

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   wmm add three
┊│     wmm:q A file
┊│     wmm:o A three
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_into_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "file content");

    env.but("branch new bottom").assert().success();
    env.but("squash file -t bottom -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --target cannot be an empty branch

"#]]);

    // middle and bottom are stil empty even if they're stacked
    env.but("branch new middle -A bottom").assert().success();
    env.but("squash file -t middle -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --target cannot be an empty branch

"#]]);
    env.but("squash file -t bottom -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --target cannot be an empty branch

"#]]);

    env.but("commit --empty -b bottom --no-message")
        .assert()
        .success();
    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   qs A file
┊
┊╭┄ mi [middle] (no commits)
┊│
┊├┄ bo [bottom]
┊●   tqv (no commit message) (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
    // middle should be considered empty even though there are commits on its parent
    env.but("squash file -t middle -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --target cannot be an empty branch

"#]]);
}

#[test]
fn cannot_squash_into_targets_that_dont_exist() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "file content");

    env.but("squash file -t does-not-exist -u")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find target: 'does-not-exist'

Hint: --target must be an applied commit, branch, or @. Run `but status` for applicable targets.

"#]]);
}

#[test]
fn squash_into_uncommitted_area_to_uncommit_commit() {
    let env = one_branch_three_commits();

    env.but("squash wmm -t @")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Uncommitted wmm

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   or A three
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("undo").assert().success();

    env.but("squash wmm -t @ --json")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#""#]]);
}

#[test]
fn squash_into_uncommitted_area_to_uncommit_file() {
    let env = one_branch_three_commits();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   wmm add three
┊│     wmm:o A three
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash wmm:o -t @")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Uncommitted from wmm

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   or A three
┊
┊╭┄ br [a-branch-1]
┊●   wmm add three (no changes)
┊●   zxw add two
┊│     zxw:t A two
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn cannot_uncommit_files_in_ways_that_cause_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "file content");
    env.but("commit -m 'add file'").assert().success();

    env.file("file", "changed");
    env.but("commit -m 'change file'").assert().success();

    env.remove_file("file");
    env.but("commit -m 'remove file'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   xnw remove file
┊│     xnw:q D file
┊●   qon change file
┊│     qon:q M file
┊●   lrm add file
┊│     lrm:q A file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash lrm -t @")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot uncommit commits that would result in merge conflicts

Hint: Later commits depend on these changes. Run `but uncommit qon xnw` first, then retry

"#]]);

    env.but("squash lrm:q -t @")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot uncommit hunks that would result in merge conflicts

Hint: Later commits depend on these changes. Run `but uncommit qon xnw` first, then retry

"#]]);
}

#[test]
fn cannot_use_source_message_with_uncommitted_changes() {
    let env = one_branch_three_commits();

    env.file("file", "file content");

    env.but("squash file -t a-branch-1 --use-source-message")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --use-source-message cannot be used when squashing uncommitted changes

"#]]);

    env.but("squash @ -t a-branch-1 --use-source-message")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --use-source-message cannot be used when squashing uncommitted changes

"#]]);
}

#[test]
fn cannot_use_source_message_when_moving_committed_files() {
    let env = one_branch_three_commits();

    env.but("squash wmm:o -t zxw --use-source-message")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --use-source-message cannot be used when moving committed changes

"#]]);
}

#[test]
fn committed_file_to_uncommitted_area() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata(&["A", "B"]);
    commit_two_files_as_two_hunks_each(&env, "A", "a.txt", "b.txt", "first commit");
    commit_two_files_as_two_hunks_each(&env, "A", "a.txt", "b.txt", "second commit");

    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        // .stderr_eq(snapbox::str![""])
        .stdout_eq(snapbox::str![[r#"
...
{
  "uncommittedChanges": [],
  "stacks": [
    {
      "cliId": "i0",
      "assignedChanges": [],
      "branches": [
        {
          "cliId": "g0",
          "name": "A",
          "commits": [
            {
...
              "changes": [
                {
                  "cliId": "k:n",
                  "filePath": "a.txt",
                  "changeType": "modified"
                },
                {
                  "cliId": "k:p",
                  "filePath": "b.txt",
                  "changeType": "modified"
                }
              ]
            },
            {
...
              "changes": [
                {
                  "cliId": "m:n",
                  "filePath": "a.txt",
                  "changeType": "added"
                },
                {
                  "cliId": "m:p",
                  "filePath": "b.txt",
                  "changeType": "added"
                }
              ]
            },
            {
...
              "changes": [
                {
                  "cliId": "t:t",
                  "filePath": "A",
                  "changeType": "added"
                }
              ]
            }
...

"#]]);

    env.but("squash k:p -t @").assert().success();

    // Verify that `status` reflects the move.
    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![""])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "pn",
      "filePath": "b.txt",
      "changeType": "modified"
    }
  ],
  "stacks": [
    {
      "cliId": "i0",
      "assignedChanges": [],
      "branches": [
        {
          "cliId": "g0",
          "name": "A",
          "commits": [
            {
...
              "changes": [
                {
                  "cliId": "k:n",
                  "filePath": "a.txt",
                  "changeType": "modified"
                }
              ]
            },
            {
...
              "changes": [
                {
                  "cliId": "m:n",
                  "filePath": "a.txt",
                  "changeType": "added"
                },
                {
                  "cliId": "m:p",
                  "filePath": "b.txt",
                  "changeType": "added"
                }
              ]
            },
            {
...
              "changes": [
                {
                  "cliId": "t:t",
                  "filePath": "A",
                  "changeType": "added"
                }
...
    },
    {
      "cliId": "j0",
      "assignedChanges": [],
      "branches": [
        {
          "cliId": "h0",
          "name": "B",
          "commits": [
            {
...
              "changes": [
                {
                  "cliId": "l:p",
                  "filePath": "B",
                  "changeType": "added"
                }
              ]
            }
...

"#]]);
}

#[test]
fn uncommitted_hunk_to_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    // Must set metadata to match the scenario
    env.setup_metadata(&["A", "B"]);

    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");

    let target_cli_id = branch_commit_cli_ids(&status_json(&env), "A")[0].clone();
    // The amended commit is identified by its change ID, from a freshly built
    // map that knows the post-amend workspace.
    env.but(format!("squash @:a.txt:#0 -t {target_cli_id} -u"))
        .assert()
        .success();

    // Verify that only one hunk was assigned ("a.txt" still appears in the
    // uncommitted area because there is one hunk still unassigned).
    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "nk",
      "filePath": "a.txt",
      "changeType": "modified"
    }
  ],
...

"#]]);

    // Verify that the commit indeed received the hunk.
    snapbox::assert_data_eq!(
        env.open_repo()
            .rev_parse_single("A:a.txt")
            .unwrap()
            .object()
            .unwrap()
            .try_into_blob()
            .unwrap()
            .take_data(),
        str![[r#"
firsta
line
line
line
line
line
line
line
last

"#]],
    );
}

// Regression: filenames with dashes should not be misinterpreted as ranges.
// Before the fix, "my-file.txt" would be split on '-' and treated as a range
// from "my" to "file.txt", which would fail.

#[test]
fn uncommitted_hunk_to_commit_smoke() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.file("uncommitted-to-commit.txt", "content\n");

    let before = status_json(&env);
    let target_cli_id = branch_commit_cli_ids(&before, "A")[0].clone();

    env.but(format!(
        "squash uncommitted-to-commit.txt -t {target_cli_id} -u"
    ))
    .assert()
    .success();

    env.but("status -f").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
┊│     tpm:s A uncommitted-to-commit.txt
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_path_prefix_into_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.file("prefix/a", "content of a\n");
    env.file("prefix/b", "content of b\n");
    env.file("prefixx", "content outside the prefix\n");

    let before = status_json(&env);
    let target_cli_id = branch_commit_cli_ids(&before, "A")[0].clone();

    env.but(format!("squash prefix/ -t {target_cli_id} -u"))
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   tm A prefixx
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
┊│     tpm:y A prefix/a
┊│     tpm:u A prefix/b
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn uncommitted_area_to_commit_smoke() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.file("zz-to-commit.txt", "content\n");

    let before = status_json(&env);
    let target_cli_id = branch_commit_cli_ids(&before, "A")[0].clone();

    env.but(format!("squash @ -t {target_cli_id} -u"))
        .assert()
        .success();

    env.but("status -f").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
┊│     tpm:n A zz-to-commit.txt
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn uncommitted_to_commit_consumes_renames() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    let original = (1..=120)
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    env.file("rename-source.txt", &original);
    env.but("commit -b A -m 'seed rename source'")
        .assert()
        .success();

    std::fs::rename(
        env.projects_root().join("rename-source.txt"),
        env.projects_root().join("rename-target.txt"),
    )
    .unwrap();
    env.file(
        "rename-target.txt",
        original.replace("40\n41\n42\n", "40\nchanged\n42\n"),
    );

    let before = status_json(&env);
    let target_cli_id = branch_commit_cli_ids(&before, "A")[0].clone();

    env.but(format!("squash @ -t {target_cli_id} -u"))
        .assert()
        .success();

    env.but("status -f").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ptu seed rename source
┊│     ptu:q A rename-target.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
    assert_eq!(
        env.invoke_git("status --porcelain"),
        "",
        "expected all @ changes to be committed"
    );
}

#[test]
fn uncommitted_file_to_commit_consumes_renames() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    let original = (1..=120)
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    env.file("rename-source-single.txt", &original);
    env.but("commit -b A -m 'seed rename source single'")
        .assert()
        .success();

    std::fs::rename(
        env.projects_root().join("rename-source-single.txt"),
        env.projects_root().join("rename-target-single.txt"),
    )
    .unwrap();
    env.file(
        "rename-target-single.txt",
        original.replace("70\n71\n72\n", "70\nchanged\n72\n"),
    );

    let before = status_json(&env);
    let source_file_cli_id = before["uncommittedChanges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|change| change["filePath"].as_str() == Some("rename-target-single.txt"))
        .and_then(|change| change["cliId"].as_str())
        .expect("renamed uncommitted file should be present in status");
    let target_cli_id = branch_commit_cli_ids(&before, "A")[0].clone();

    env.but(format!("squash {source_file_cli_id} -t {target_cli_id} -u"))
        .assert()
        .success();

    env.but("status -f").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   yrk seed rename source single
┊│     yrk:x A rename-target-single.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    let remaining = env.invoke_git("status --porcelain");
    assert_eq!(
        remaining, "",
        "expected selected renamed file to be committed; remaining status:\n{remaining}"
    );
}

#[test]
fn uncommitted_deleted_file_to_commit_keeps_unrelated_deleted_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.file("a.txt", "a\n");
    env.file("b.txt", "b\n");
    env.file("c.txt", "c\n");
    env.but("commit -b A -m 'Add a.txt, b.txt, and c.txt'")
        .assert()
        .success();

    std::fs::remove_file(env.projects_root().join("a.txt")).unwrap();
    std::fs::remove_file(env.projects_root().join("b.txt")).unwrap();

    let before = status_json(&env);
    let source_file_cli_id = before["uncommittedChanges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|change| change["filePath"].as_str() == Some("a.txt"))
        .and_then(|change| change["cliId"].as_str())
        .expect("a.txt deletion should be present in the uncommitted area");
    let target_cli_id = branch_commit_cli_ids(&before, "A")[0].clone();

    env.but(format!("squash {source_file_cli_id} -t {target_cli_id} -u"))
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   pn D b.txt
┊
┊╭┄ g0 [A]
┊●   rzo Add a.txt, b.txt, and c.txt
┊│     rzo:p A b.txt
┊│     rzo:k A c.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
    assert!(
        !env.projects_root().join("a.txt").exists(),
        "selected a.txt deletion should stay applied to the worktree"
    );
    assert!(
        !env.projects_root().join("b.txt").exists(),
        "unrelated b.txt deletion should stay applied to the worktree"
    );
    assert!(
        env.projects_root().join("c.txt").exists(),
        "untouched c.txt should stay in the worktree"
    );
}

#[test]
fn commit_to_uncommitted_smoke() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    commit_two_files_as_two_hunks_each(&env, "A", "a.txt", "b.txt", "first commit");

    let before = status_json(&env);
    let commit_cli_ids_before = branch_commit_cli_ids(&before, "A");
    let source_cli_id = commit_cli_ids_before[0].clone();

    env.but(format!("squash {source_cli_id} -t @"))
        .assert()
        .success();

    let after = status_json(&env);
    let commit_cli_ids_after = branch_commit_cli_ids(&after, "A");

    assert_eq!(
        commit_cli_ids_after.len() + 1,
        commit_cli_ids_before.len(),
        "uncommitting a commit should remove that commit from branch history"
    );
    assert!(
        !commit_cli_ids_after.contains(&source_cli_id),
        "source commit should no longer be present after uncommit"
    );

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   nk A a.txt
┊   pn A b.txt
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn commit_to_commit_smoke() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    commit_two_files_as_two_hunks_each(&env, "A", "a.txt", "b.txt", "first commit");
    commit_two_files_as_two_hunks_each(&env, "A", "a.txt", "b.txt", "second commit");

    let before = status_json(&env);
    let commit_cli_ids_before = branch_commit_cli_ids(&before, "A");
    let source_cli_id = commit_cli_ids_before[0].clone();
    let target_cli_id = commit_cli_ids_before[1].clone();

    env.but(format!("squash {source_cli_id} -t {target_cli_id} -u"))
        .assert()
        .success();

    let after = status_json(&env);
    let commit_cli_ids_after = branch_commit_cli_ids(&after, "A");
    assert_eq!(
        commit_cli_ids_after.len() + 1,
        commit_cli_ids_before.len(),
        "squashing should reduce commit count by one"
    );
}

#[test]
fn commit_without_message_to_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("one.txt", "one.txt contents");
    env.but("commit -m 'add one.txt' one.txt")
        .assert()
        .success();

    env.but("status --no-hint")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   our add one.txt
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

"#]]);

    env.but("commit --empty --no-message").assert().success();

    env.but("status --no-hint")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   qkv (no commit message) (no changes)
┊●   our add one.txt
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

"#]]);

    env.but("squash qkv -t our -u").assert().success();

    env.but("status --no-hint")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   our add one.txt
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

"#]]);
}

#[test]
fn commit_to_commit_without_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("one.txt", "one.txt contents");
    env.but("commit -m 'add one.txt' one.txt")
        .assert()
        .success();
    env.but("commit --empty --no-message").assert().success();

    env.but("squash our -t qkv --use-source-message")
        .assert()
        .success();

    let status = status_json(&env);
    let branch = status["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().unwrap().iter())
        .find(|branch| branch["name"].as_str().unwrap() == "A")
        .unwrap();
    let commit_messages = branch["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|commit| commit["message"].as_str().unwrap().trim_end_matches('\n'))
        .collect::<Vec<_>>();

    assert_eq!(commit_messages, vec!["add one.txt", "add A"]);
}

#[test]
fn committed_file_to_commit_smoke() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    commit_two_files_as_two_hunks_each(&env, "A", "source-a.txt", "source-b.txt", "source commit");
    commit_two_files_as_two_hunks_each(&env, "A", "target-a.txt", "target-b.txt", "target commit");

    let before = status_json(&env);
    let source_cli_id = branch_commit_cli_id_for_file(&before, "A", "source-a.txt")
        .expect("source commit with file");
    let target_cli_id = branch_commit_cli_id_for_file(&before, "A", "target-a.txt")
        .expect("target commit with file");

    env.but(format!(
        "squash {source_cli_id}:source-a.txt -t {target_cli_id} -u"
    ))
    .assert()
    .success();

    let after = status_json(&env);
    let branch = after["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().unwrap().iter())
        .find(|branch| branch["name"].as_str() == Some("A"))
        .expect("branch A should remain in status");
    let commit_contains_file = |message: &str, file_path: &str| {
        branch["commits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|commit| {
                commit["message"]
                    .as_str()
                    .is_some_and(|actual| actual.trim_end_matches('\n') == message)
            })
            .unwrap_or_else(|| panic!("commit '{message}' should remain in branch A"))["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|change| change["filePath"].as_str() == Some(file_path))
    };
    assert!(
        !commit_contains_file("create source-a.txt and source-b.txt", "source-a.txt"),
        "moved file should be absent from the rewritten source commit"
    );
    assert!(
        commit_contains_file("create target-a.txt and target-b.txt", "source-a.txt"),
        "moved file should be present in the rewritten target commit"
    );
}

#[test]
fn squash_amending_modified_and_renamed_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "content");
    env.file("file-2", "content-2");

    env.but("commit -m 'add files'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   ouv add files
┊│     ouv:q A file
┊│     ouv:k A file-2
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.file("file-2", "new content");
    env.rename_file("file-2", "file");

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   qs M file
┊   kw D file-2
┊
┊╭┄ br [a-branch-1]
┊●   ouv add files
┊│     ouv:q A file
┊│     ouv:k A file-2
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("squash @ -t ouv -u").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   ouv add files
┊│     ouv:q A file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_committed_hunks() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    let content = "one
two
three
four
five
six
seven
";

    env.file("file", content);
    env.but("commit -m 'Add file'").assert().success();

    env.file("file", format!("beginning\n{content}end"));
    env.but("commit -m 'Update file'").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   szk Update file
┊●   knw Add file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("diff szk")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 s:q:3 M file │
──────────────╯

@@ -1,3 +1,4 @@
───────────────
  ┊ 1 │ +beginning
1 ┊ 2 │  one
2 ┊ 3 │  two
3 ┊ 4 │  three

──────────────╮
 s:q:e M file │
──────────────╯

@@ -5,3 +6,4 @@
───────────────
5 ┊  6 │  five
6 ┊  7 │  six
7 ┊  8 │  seven
  ┊  9 │ +end
/ No newline at end of file

"#]]);

    env.but("squash szk:q:3 -t knw")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Amended knw

"#]]);

    // no longer contains "beginning"
    env.but("diff szk")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 s:q:e M file │
──────────────╯

@@ -6,3 +6,4 @@
───────────────
6 ┊  6 │  five
7 ┊  7 │  six
8 ┊  8 │  seven
  ┊  9 │ +end
/ No newline at end of file

"#]]);

    // now contains "beginning"
    env.but("diff knw")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 k:q:c A file │
──────────────╯

@@ -1,0 +1,8 @@
───────────────
  ┊ 1 │ +beginning
  ┊ 2 │ +one
  ┊ 3 │ +two
  ┊ 4 │ +three
  ┊ 5 │ +four
  ┊ 6 │ +five
  ┊ 7 │ +six
  ┊ 8 │ +seven

"#]]);

    env.but("squash szk:q:e -t @").assert().success();

    // "end" is now uncommitted and no longer in its source commit.
    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:e M file │
─────────────╯

@@ -6,3 +6,4 @@
───────────────
6 ┊  6 │  five
7 ┊  7 │  six
8 ┊  8 │  seven
  ┊  9 │ +end
/ No newline at end of file

"#]]);
    env.but("diff szk")
        .assert()
        .success()
        .stdout_eq(snapbox::str![]);
}

#[test]
fn squash_committed_hunks_in_different_ways_yields_same_result() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    let content = "one
two
three
four
five
six
seven
";

    env.file("file", content);
    env.but("commit -m 'Add file'").assert().success();

    env.file("file", format!("beginning\n{content}end"));
    env.but("commit -m 'Update file'").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   szk Update file
┊●   knw Add file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("diff szk")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 s:q:3 M file │
──────────────╯

@@ -1,3 +1,4 @@
───────────────
  ┊ 1 │ +beginning
1 ┊ 2 │  one
2 ┊ 3 │  two
3 ┊ 4 │  three

──────────────╮
 s:q:e M file │
──────────────╯

@@ -5,3 +6,4 @@
───────────────
5 ┊  6 │  five
6 ┊  7 │  six
7 ┊  8 │  seven
  ┊  9 │ +end
/ No newline at end of file

"#]]);

    // entire file, this is the baseline
    env.but("squash szk:q -t knw").assert().success();
    let output_entire_file = env.but("diff knw").output().unwrap();
    env.but("diff knw")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 k:q:7 A file │
──────────────╯

@@ -1,0 +1,9 @@
───────────────
  ┊  1 │ +beginning
  ┊  2 │ +one
  ┊  3 │ +two
  ┊  4 │ +three
  ┊  5 │ +four
  ┊  6 │ +five
  ┊  7 │ +six
  ┊  8 │ +seven
  ┊  9 │ +end
/ No newline at end of file

"#]]);

    // hunk order
    env.but("undo").assert().success();
    env.but("squash szk:q:3 szk:q:e -t knw").assert().success();
    let output_hunk_order = env.but("diff knw").output().unwrap();
    assert_eq!(
        output_hunk_order, output_entire_file,
        "outcome should be the same regardless of hunk order"
    );

    // reverse hunk order
    env.but("undo").assert().success();
    env.but("squash szk:q:e szk:q:3 -t knw").assert().success();
    let output_reverse_hunk_order = env.but("diff knw").output().unwrap();

    assert_eq!(
        output_reverse_hunk_order, output_entire_file,
        "outcome should be the same regardless of hunk order"
    );

    // repeated hunks
    env.but("undo").assert().success();
    env.but("squash szk:q:e szk:q:3 szk:q:e -t knw")
        .assert()
        .success();
    let output_repeated_hunks = env.but("diff knw").output().unwrap();

    assert_eq!(
        output_repeated_hunks, output_entire_file,
        "repeated hunks are deduplicated"
    );

    // hunk then file
    env.but("undo").assert().success();
    env.but("squash szk:q:e szk:q -t knw").assert().success();
    let output_hunk_then_file = env.but("diff knw").output().unwrap();

    assert_eq!(
        output_hunk_then_file, output_entire_file,
        "file overlapping with hunks is deduplicated",
    );

    // file then hunk
    env.but("undo").assert().success();
    env.but("squash szk:q szk:q:e -t knw").assert().success();
    let output_file_then_hunk = env.but("diff knw").output().unwrap();

    assert_eq!(
        output_file_then_hunk, output_entire_file,
        "hunks overlapping with a file are deduplicated",
    );
}

/// If a file has been deleted, it doesn't matter if you squash the single hunk or the entire file -
/// the deletion follows both.
#[test]
fn squash_deleted_committed_file_and_hunk_both_propagate_deletion() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    env.file("deleted.txt", "content\n");
    env.but("commit -m 'Add file to delete'").assert().success();
    env.but("commit --empty -m 'Target'").assert().success();
    env.remove_file("deleted.txt");
    env.but("commit -m 'Delete file'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   oos Delete file
┊│     oos:n D deleted.txt
┊●   uyq Target (no changes)
┊●   qss Add file to delete
┊│     qss:n A deleted.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
    env.but("diff oos:n")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────────────╮
 o:n:f D deleted.txt │
─────────────────────╯

@@ -1,1 +1,0 @@
───────────────
1 ┊   │ -content

"#]]);

    env.but("squash oos:n -t uyq -u").assert().success();
    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   oos Delete file (no changes)
┊●   uyq Target
┊│     uyq:n D deleted.txt
┊●   qss Add file to delete
┊│     qss:n A deleted.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
    let file_outcome = env.but("status -f").output().unwrap();

    env.but("undo").assert().success();
    env.but("squash oos:n:f -t uyq -u").assert().success();
    let hunk_outcome = env.but("status -f").output().unwrap();

    assert_eq!(
        hunk_outcome, file_outcome,
        "squashing deleted file or its only hunk should produce same outcome"
    );
}

/// If you squash an entire renamed file, both content and renaming follows the squash.
#[test]
fn squash_renamed_committed_file_transfers_both_content_and_renaming() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    let original_content = "one\ntwo\nthree\n";
    env.file("original.txt", original_content);
    env.but("commit -m 'Add file to rename'").assert().success();
    env.but("commit --empty -m 'Target'").assert().success();
    env.remove_file("original.txt");
    env.file("renamed.txt", format!("{original_content}new line"));
    env.but("commit -m 'Rename and update file'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   xyk Rename and update file
┊│     xyk:s R renamed.txt
┊●   kzy Target (no changes)
┊●   nxx Add file to rename
┊│     nxx:n A original.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash xyk:s -t kzy -u").assert().success();
    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   xyk Rename and update file (no changes)
┊●   kzy Target
┊│     kzy:s R renamed.txt
┊●   nxx Add file to rename
┊│     nxx:n A original.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

/// If you squash a hunk from a renamed commited file, the renaming itself does not follow. This is
/// inconsistent with how it works when squashing from the uncommitted area, where squashing any
/// hunk from a renamed file into a commit also propagates the renaming itself.
///
/// Possibly something to change.
#[test]
fn squash_hunk_from_renamed_committed_file_does_not_transfer_renaming() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    let original_content = "one\ntwo\nthree\n";
    env.file("original.txt", original_content);
    env.but("commit -m 'Add file to rename'").assert().success();
    env.but("commit --empty -m 'Target'").assert().success();
    env.remove_file("original.txt");
    env.file("renamed.txt", format!("{original_content}new line"));
    env.but("commit -m 'Rename and update file'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   xyk Rename and update file
┊│     xyk:s R renamed.txt
┊●   kzy Target (no changes)
┊●   nxx Add file to rename
┊│     nxx:n A original.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("diff xyk:s")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────────────╮
 x:s:4 R renamed.txt │
─────────────────────╯

@@ -1,3 +1,4 @@
───────────────
1 ┊ 1 │  one
2 ┊ 2 │  two
3 ┊ 3 │  three
  ┊ 4 │ +new line
/ No newline at end of file

"#]]);

    env.but("squash xyk:s:4 -t kzy -u").assert().success();
    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   xyk Rename and update file
┊│     xyk:s R renamed.txt
┊●   kzy Target
┊│     kzy:n M original.txt
┊●   nxx Add file to rename
┊│     nxx:n A original.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn doesnt_open_editor_if_no_sources_have_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file(".git/editor.sh", "false");
    let editor_path = env.projects_root().join(".git/editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.but("commit --empty --no-message").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   orn (no commit message) (no changes)
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash orn -t tpm")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn doesnt_open_editor_if_no_target_has_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file(".git/editor.sh", "false");
    let editor_path = env.projects_root().join(".git/editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.but("commit --empty --no-message").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   orn (no commit message) (no changes)
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash tpm -t orn")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   orn add A
┊│     orn:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn doesnt_open_editor_if_both_source_and_target_doesnt_have_a_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file(".git/editor.sh", "false");
    let editor_path = env.projects_root().join(".git/editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.but("commit --empty --no-message").assert().success();
    env.but("commit --empty --no-message").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   mwn (no commit message) (no changes)
┊●   orn (no commit message) (no changes)
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash mwn -t orn")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   orn (no commit message) (no changes)
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squashing_into_branch_that_sits_below_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file", "content");

    env.but("branch new -A A").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   qs A file
┊
┊╭┄ br [a-branch-1] (no commits)
┊│
┊├┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("squash file -t A").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] (no commits)
┊│
┊├┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
┊│     tpm:q A file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_rejects_merged_upstream_commits() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");

    // `nyq` is branch A's landed commit, `kyl` is branch B's live commit.
    // Landed commits are rejected both as source and as target.
    env.but("squash nyq --target kyl --use-target-message")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Commit 756ee31 is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);

    env.but("squash kyl --target nyq --use-target-message")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Commit 756ee31 is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn squash_without_source_implies_uncommitted() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file", "content");

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   qs A file
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("squash -t tpm")
        .assert()
        .success()
        .stderr_eq(snapbox::str![[r#"

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
┊│     tpm:q A file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_uncommit_branches() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "two-stacks-one-single-and-ready-to-mingle-one-double",
    );
    env.setup_metadata(&["A", "B", "C"]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [C]
┊●   xwn add C
┊│     xwn:w A C
┊│
┊├┄ i0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash A B C -t @")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Uncommitted 'A', 'B', 'C'

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   tm A A
┊   pl A B
┊   wx A C
┊
┴ 0dc3733 (common base, main, origin/main, HEAD) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("undo").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [C]
┊●   xwn add C
┊│     xwn:w A C
┊│
┊├┄ i0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn squash_uncommit_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("branch new").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("squash br -t @")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Uncommitted 'a-branch-1'

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 0dc3733 (common base, main, origin/main, HEAD) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

/// A commit owned by a linked worktree is a squash source like any workspace commit:
/// squashing it into a workspace commit folds its changes in there, and the worktree's
/// branch and checkout move onto the combined result.
#[test]
fn squash_a_worktree_commit_into_a_workspace_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("status").assert().success();
    let wt_dir = super::util::add_worktree_with_commit(&env, "wt-feature", "A");

    env.but("squash 580bef0 --target tpm --message 'add A and W'")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Squashed nsn into tpm

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 53e4c58 (HEAD -> A, wt-feature) add A and W
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
    // The worktree sits on the squashed commit with its file still checked out and clean.
    snapbox::assert_data_eq!(
        but_testsupport::visualize_commit_graph_all_from_dir(&wt_dir).unwrap(),
        snapbox::str![[r#"
* 53e4c58 (HEAD -> wt-feature, A) add A and W
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
    assert!(
        wt_dir.join("wt-file.txt").exists(),
        "the squashed-in change stays checked out in the worktree"
    );
}

#[test]
fn squash_a_worktree_branch_into_its_bottom_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("status").assert().success();
    let wt_dir = super::util::add_worktree_with_commit(&env, "wt-feature", "A");
    env.invoke_bash(format!(
        r#"cd "{}" && echo more >>wt-file.txt && git commit -q -am 'more W'"#,
        wt_dir.display()
    ));

    env.but("squash wt-feature --message 'add W'")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Squashed branch 'wt-feature' into nsn

"#]]);

    // Both worktree commits become one, and the worktree's checkout follows it.
    snapbox::assert_data_eq!(
        but_testsupport::visualize_commit_graph_all_from_dir(&wt_dir).unwrap(),
        snapbox::str![[r#"
* 376d6e7 (HEAD -> wt-feature) add W
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

/// `--target` takes a linked worktree's branch the way it takes that branch's tip commit.
#[test]
fn squash_into_a_worktree_branch_by_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("status").assert().success();
    let wt_dir = super::util::add_worktree_with_commit(&env, "wt-feature", "A");
    env.invoke_bash(format!(
        r#"cd "{}" && echo more >more.txt && git add more.txt && git commit -q -m 'more W'"#,
        wt_dir.display()
    ));
    let bottom = env.invoke_git("rev-parse wt-feature^");

    env.but(format!("squash {bottom} -t wt-feature -m 'add W'"))
        .current_dir(&wt_dir)
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Squashed [..] into [..]

"#]]);

    assert_eq!(
        env.invoke_git("rev-list --count A..wt-feature"),
        "1",
        "the bottom commit folded into the tip of the branch"
    );
    assert_eq!(
        env.invoke_git("show --format=%s --name-only wt-feature"),
        "add W\n\nmore.txt\nwt-file.txt",
        "the tip holds the files of both commits under the new message"
    );
}

/// A worktree's commit uncommits into that worktree's area, so `@` is refused for it and its
/// own area is the target; a workspace commit cannot target a worktree's area either.
#[test]
fn uncommit_a_worktree_commit_into_its_own_area() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("status").assert().success();
    let wt_dir = super::util::add_worktree_with_commit(&env, "wt-feature", "A");

    env.but("squash 580bef0 --target @")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Commit 580bef0 belongs to worktree wt-feature, so it can only be uncommitted into wt-feature:@

Hint: Use `--target wt-feature:@`

"#]]);
    env.but("squash tpm --target wt:@")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Commit 9477ae7 belongs to the workspace, so it can only be uncommitted into @

Hint: Use `--target @`

"#]]);

    env.but("squash 580bef0 --target wt:@")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(snapbox::str![[r#"
Uncommitted nsn

"#]]);
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊┊
┊┊╭┄ wt:@ [uncommitted] {wt-feature}
┊┊┊   nv A wt-file.txt
┊┊├┄ wt [wt-feature] (no commits)
┊├╯
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
    snapbox::assert_data_eq!(
        but_testsupport::visualize_commit_graph_all_from_dir(&wt_dir).unwrap(),
        snapbox::str![[r#"
* 9477ae7 (HEAD -> wt-feature, A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

#[test]
fn squash_a_worktrees_whole_uncommitted_area_into_a_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    super::util::add_dirty_worktree(&env, "wt-feature", "A");
    env.file("main-file.txt", "main change");

    env.but("squash @ wt:@ --target lrm")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot use changes from the uncommitted area and worktree wt-feature together

Hint: An operation can only take changes from one checkout at a time

"#]]);

    env.but("squash wt:@ --target lrm")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Amended lrm

"#]]);

    // The worktree's change lands in B's commit and leaves its area; main's change stays put.
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   nu A main-file.txt
┊
┊╭┄ g0 [A]
┊┊
┊┊╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊┊├┄ wt [wt-feature] (no commits)
┊├╯
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
┊│     lrm:u A note.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn squash_without_sources_in_a_linked_worktree_takes_its_changes() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = super::util::add_dirty_worktree(&env, "wt-feature", "A");
    env.file("main-file.txt", "main change");

    env.but("squash --target lrm")
        .current_dir(&wt_dir)
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Amended lrm

"#]]);

    // The worktree's change lands in B's commit; main's change stays uncommitted.
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   nu A main-file.txt
┊
┊╭┄ g0 [A]
┊┊
┊┊╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊┊├┄ wt [wt-feature] (no commits)
┊├╯
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
┊│     lrm:u A note.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn squash_without_sources_in_an_unmanaged_worktree_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    let wt_dir = super::util::add_unmanaged_worktree(&env, "wt-feature");
    env.file("main-file.txt", "main change");

    env.but("squash --target lrm")
        .current_dir(&wt_dir)
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Worktree wt-feature is not managed by GitButler

Hint: Run `but worktree list` to see the worktrees GitButler manages

"#]]);
}

#[test]
fn squash_whole_branch_with_message_from_stdin() {
    let env = one_branch_three_commits();

    env.but("squash a-branch-1 -F -")
        .stdin("squashed a branch\n\nwith a body\n")
        .assert()
        .success();

    // `-` reads the message from stdin, with surrounding whitespace trimmed.
    env.but("show unl").assert().success().stdout_eq(str![[r#"
Commit:    f644bc04b0cc83e4e27c0f30ab163021ea2a9c9a
Change-ID: unllrlqkktorzunwnukvtrnwtunkoktw
Author:    author <author@example.com>
Date:      2000-01-02 00:00:00 +0000 ([Y] ago)
Committer: committer <committer@example.com>

squashed a branch

with a body

Files changed:
  A one
  A three
  A two

"#]]);
}

/// Reading the message can wait for the user, who may edit the files to squash in the meantime.
#[test]
fn sources_are_resolved_before_the_message_is_read() {
    let env = one_branch_three_commits();

    env.but("squash nope -t unl -F missing.txt")
        .assert()
        .failure()
        .stdout_eq(str![])
        // The source is refused, not the missing message file.
        .stderr_eq(str![[r#"
Error: Could not find source: 'nope'

Hint: Run `but status` for applicable targets.

"#]]);
}

#[test]
fn message_file_cannot_be_used_when_uncommitting() {
    let env = one_branch_three_commits();

    // `@` keeps no message, so a message from a file is rejected like `-m`.
    env.but("squash unl -t @ -F -")
        .stdin("unused\n")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: --message and --file cannot be used when uncommitting

"#]]);
}

#[test]
fn squash_uncommit_current_branch_in_single_branch_mode_stack_is_undoable() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("bottom.txt", "bottom\n");
    env.but("commit -b bottom -m 'on bottom'")
        .assert()
        .success();
    env.file("top.txt", "top\n");
    env.but("commit -b top --above bottom -m 'on top'")
        .assert()
        .success();

    env.but("squash top -t @")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Uncommitted 'top'

"#]]);

    // HEAD moves to the surviving branch, and the uncommitted changes stay in the worktree.
    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   my A top.txt
┊
┊╭┄ bo [bottom] [HEAD]
┊●   rtw on bottom
┊│     rtw:t A bottom.txt
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("undo").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   mqp on top
┊│     mqp:m A top.txt
┊│
┊├┄ bo [bottom]
┊●   rtw on bottom
┊│     rtw:t A bottom.txt
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}
