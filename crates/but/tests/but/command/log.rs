use snapbox::str;

use crate::utils::{CommandExt as _, Sandbox};

fn two_stacks() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env
}

/// `topic` is a branch outside the workspace with a merge, a rename and a deletion. The merged
/// commit is newer than the deletion.
fn topic_branch() -> Sandbox {
    let env = two_stacks();
    env.invoke_bash(
        r#"
git checkout -q -b topic main
mkdir src
seq 9 >src/kept && seq 11 19 >src/old
git add . && git commit -qm "add src"
git checkout -q -b side
echo 10 >>src/kept && GIT_COMMITTER_DATE="2000-01-03 00:00:00 +0000" git commit -qam "extend kept"
git checkout -q topic
git rm -q M && git commit -qm "remove M" -m "Nothing reads it."
git merge -q --no-ff -m "merge side" side
git mv src/old src/new && git commit -qm "rename old"
git branch -q -D side
git checkout -q gitbutler/workspace
"#,
    );
    env
}

#[test]
fn shows_the_workspace_and_the_history_below_it() {
    let env = two_stacks();

    env.but("log")
        .assert()
        .success()
        .stdout_eq(str![[r#"
● lrm author 2000-01-01 00:00:00 +0000 (sha d3e2ba3) [B]
    add B
● tpm author 2000-01-01 00:00:00 +0000 (sha 9477ae7) [A]
    add A
● 0dc3733 author 2000-01-01 00:00:00 +0000 [main] [origin/main]
    add M

"#]])
        .stderr_eq(str![]);
    env.but("log --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
lrm [B] add B
tpm [A] add A
0dc3733 [main] [origin/main] add M

"#]])
        .stderr_eq(str![]);
    env.but("log --json -1")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "commits": [
    {
      "cliId": "lrm",
      "changeId": "lrmqkrvsuswuvvsnqpzqsoyswomkqvpw",
      "commitId": "d3e2ba36c529fbdce8de90593e22aceae21f9b17",
      "parentIds": [
        "0dc37334a458df421bf67ea806103bf5004845dd"
      ],
      "createdAt": "2000-01-01T00:00:00+00:00",
      "message": "add B/n",
      "authorName": "author",
      "authorEmail": "author@example.com",
      "conflicted": false,
      "branches": [
        "B"
      ]
    }
  ],
  "hasMore": true
}

"#]])
        .stderr_eq(str![]);
}

#[test]
fn shows_branches_and_ranges() {
    let env = topic_branch();

    // Outside the workspace.
    env.but("log topic --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
0c8aa0b [topic] rename old
6b71a48 merge side
f3b4ae8 extend kept
a21c859 remove M
a315166 add src
0dc3733 [main] [origin/main] add M

"#]]);
    env.but("log main..topic~1 --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
6b71a48 merge side
f3b4ae8 extend kept
a21c859 remove M
a315166 add src

"#]]);
    // By CLI ID, together, and from what is checked out.
    env.but("log g0 B --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
tpm [A] add A
lrm [B] add B
0dc3733 [main] [origin/main] add M

"#]]);
    env.but("log A.. --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
lrm [B] add B

"#]]);
    // A changed file with the name of a branch doesn't get in the way.
    env.file("A", "changed");
    env.but("log A --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
tpm [A] add A
0dc3733 [main] [origin/main] add M

"#]]);
    env.but("log topic..main")
        .assert()
        .success()
        .stdout_eq(str![[r#"
No commits in 'topic..main'

"#]])
        .stderr_eq(str![]);

    // A branch that only exists on a remote doesn't need its remote.
    env.invoke_bash("git update-ref refs/remotes/origin/topic topic && git branch -q -D topic");
    env.but("log topic -1 --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
0c8aa0b [origin/topic] rename old

"#]]);
}

#[test]
fn says_when_a_limit_left_out_commits() {
    let env = two_stacks();
    env.invoke_bash(
        r#"
git checkout -q -b long main
for n in $(seq 21); do git commit -q --allow-empty -m "commit $n"; done
git checkout -q gitbutler/workspace
"#,
    );
    // The notice is not in the output, which may be piped.
    let notice = "Showing the newest 20 commits. Use `-n <count>` for more.\n";
    for (args, count, notice) in [
        ("long", 20, notice),
        ("long -n 3", 3, ""),
        ("long --max-count=3", 3, ""),
        ("-3 long", 3, ""),
        ("long -n 100", 22, ""),
        ("main..long", 21, ""),
        ("main..long -n 2", 2, ""),
    ] {
        let newest: String = (1..=21)
            .rev()
            .map(|n| format!("[..] commit {n}\n"))
            .chain(["[..] add M\n".to_owned()])
            .take(count)
            .collect();
        env.but(format!("log --oneline {args}"))
            .assert()
            .success()
            .stdout_eq(newest)
            .stderr_eq(notice);
    }
}

#[test]
fn marks_conflicted_commits() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "two-conflicted-commits-in-one-branch",
    );
    env.but("pull").assert().success();

    env.but("log --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
run [A] {conflicted} newer change
tnr {conflicted} older change
7f73771 [main] [origin/main] upstream change
8fa27c9 base

"#]]);
}

#[test]
fn shows_only_commits_that_changed_a_path() {
    let env = topic_branch();
    // Something else that doesn't get in the way of naming the directory.
    env.invoke_bash("git update-ref refs/remotes/origin/src main");
    env.file("src/unrelated", "");

    for (args, dir) in [
        ("-- src", "."),
        ("-- src/", "."),
        ("src", "."),
        ("-- .", "src"),
        (".", "src"),
        ("../src", "src"),
        ("-- ../src", "src"),
        // From the root, as `but status` shows it.
        ("src", "src"),
    ] {
        env.but(format!("log topic --oneline {args}"))
            .current_dir(env.projects_root().join(dir))
            .assert()
            .success()
            .stdout_eq(str![[r#"
0c8aa0b [topic] rename old
f3b4ae8 extend kept
a315166 add src

"#]]);
    }
    // The merge has the same content as one of its parents.
    for path in ["-- src/kept", "-- 's*/k?pt'", "'*ept'"] {
        env.but(format!("log topic --oneline {path}"))
            .assert()
            .success()
            .stdout_eq(str![[r#"
f3b4ae8 extend kept
a315166 add src

"#]]);
    }
    // After `--` it needn't exist, so it is only from the current directory.
    env.but("log topic -- src")
        .current_dir(env.projects_root().join("src"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
No commits changed 'src/src'

"#]]);
    // Neither exists any more.
    env.but("log topic --oneline -- src/old M")
        .assert()
        .success()
        .stdout_eq(str![[r#"
0c8aa0b [topic] rename old
a21c859 remove M
a315166 add src
0dc3733 [main] [origin/main] [origin/src] add M

"#]]);

    // Two changed files with the same name.
    env.invoke_bash("echo 1 >kept && echo 1 >>src/kept && git add kept src/kept");
    env.but("log kept")
        .current_dir(env.projects_root().join("src"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
No commits changed 'src/kept'

"#]]);
    // Neither a range nor a pattern.
    env.file("app/[...slug]/page", "");
    env.but("commit -b slug -m 'add page' 'app/[...slug]/page'")
        .assert()
        .success();
    env.but("log 'app/[...slug]/page' --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
suo [slug] add page

"#]]);
}

#[test]
fn shows_messages_files_and_patches() {
    let env = topic_branch();

    env.but("log main..topic -v")
        .assert()
        .success()
        .stdout_eq(str![[r#"
● 0c8aa0b author 2000-01-01 00:00:00 +0000 [topic]
    rename old

src/old => src/new +0 -0
1 file changed, +0 -0

● 6b71a48 author 2000-01-01 00:00:00 +0000
    Merge, see `but diff 6b71a48`

    merge side

● f3b4ae8 author 2000-01-01 00:00:00 +0000
    extend kept

src/kept +1 -0
1 file changed, +1 -0

● a21c859 author 2000-01-01 00:00:00 +0000
    remove M

    Nothing reads it.

M +0 -1
1 file changed, +0 -1

● a315166 author 2000-01-01 00:00:00 +0000
    add src

src/kept +9 -0
src/old  +9 -0
2 files changed, +18 -0

"#]]);
    // Only the changes to the path.
    env.but("log main..topic --oneline -p -- src/kept M")
        .assert()
        .success()
        .stdout_eq(str![[r#"
6b71a48 merge side

f3b4ae8 extend kept

────────────╮
 M src/kept │
────────────╯

@@ -7,3 +7,4 @@
───────────────
 7 ┊  7 │  7
 8 ┊  8 │  8
 9 ┊  9 │  9
   ┊ 10 │ +10

a21c859 remove M

─────╮
 D M │
─────╯

@@ -1,1 +1,0 @@
───────────────
1 ┊   │ -M

a315166 add src

────────────╮
 A src/kept │
────────────╯

@@ -1,0 +1,9 @@
───────────────
  ┊  1 │ +1
  ┊  2 │ +2
  ┊  3 │ +3
  ┊  4 │ +4
  ┊  5 │ +5
  ┊  6 │ +6
  ┊  7 │ +7
  ┊  8 │ +8
  ┊  9 │ +9

"#]]);
    env.but("log topic~3 -1 -v -p --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "commits": [
    {
      "cliId": "a315166",
      "commitId": "a31516613aa8b83582410db5edd7319f26a257e7",
      "parentIds": [
        "0dc37334a458df421bf67ea806103bf5004845dd"
      ],
      "createdAt": "2000-01-01T00:00:00+00:00",
      "message": "add src/n",
      "authorName": "author",
      "authorEmail": "author@example.com",
      "conflicted": false,
      "branches": [],
      "files": [
        {
          "path": "src/kept",
          "status": "added",
          "insertions": 9,
          "deletions": 0
        },
        {
          "path": "src/old",
          "status": "added",
          "insertions": 9,
          "deletions": 0
        }
      ],
      "changes": [
        {
          "path": "src/kept",
          "status": "added",
          "diff": {
            "type": "patch",
            "hunks": [
              {
                "oldStart": 1,
                "oldLines": 0,
                "newStart": 1,
                "newLines": 9,
                "diff": "@@ -1,0 +1,9 @@/n+1/n+2/n+3/n+4/n+5/n+6/n+7/n+8/n+9/n"
              }
            ]
          }
        },
        {
          "path": "src/old",
          "status": "added",
          "diff": {
            "type": "patch",
            "hunks": [
              {
                "oldStart": 1,
                "oldLines": 0,
                "newStart": 1,
                "newLines": 9,
                "diff": "@@ -1,0 +1,9 @@/n+11/n+12/n+13/n+14/n+15/n+16/n+17/n+18/n+19/n"
              }
            ]
          }
        }
      ]
    }
  ],
  "hasMore": true
}

"#]]);
}

#[test]
fn refuses_to_show_files_that_a_partial_clone_lacks() {
    let env = topic_branch();
    env.invoke_bash(
        r#"
blob=$(git rev-parse topic:src/new)
rm ".git/objects/${blob:0:2}/${blob:2}"
git config remote.origin.promisor true
"#,
    );

    for args in ["log topic -v", "log topic -p -- src", "log topic -p --json"] {
        env.but(args)
            .allow_json()
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: This partial clone hasn't downloaded 'src/new' of commit 0c8aa0b

Hint: Run `git log --stat <branch> -- <path>` to download the files of the commits it shows, then try again.

"#]]);
    }
    // Neither of these needs the file.
    env.but("log topic -v --oneline -- src/kept")
        .assert()
        .success()
        .stdout_eq(str![[r#"
f3b4ae8 extend kept

src/kept +1 -0
1 file changed, +1 -0

a315166 add src

src/kept +9 -0
1 file changed, +9 -0

"#]]);
    env.but("log topic -1 --oneline -- src/new")
        .assert()
        .success()
        .stdout_eq(str![[r#"
0c8aa0b [topic] rename old

"#]]);
}

#[test]
fn starts_from_the_worktree_it_runs_in() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-with-worktree");
    env.setup_metadata(&["A"]);

    env.but("log --oneline")
        .current_dir(env.projects_root().join(".git/gitbutler/test-worktrees/wt"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
nll [wt-branch] add W
tpm [A] add A
0dc3733 [main] [origin/main] add M

"#]]);
}

#[test]
fn shows_changes_without_changed_lines() {
    let env = two_stacks();
    env.invoke_bash(
        r#"
git checkout -q -b odd main
git mv M renamed && git commit -qm "only rename"
git update-index --add --cacheinfo 160000,1111111111111111111111111111111111111111,vendor
git commit -qm "add submodule"
git rm -q --cached vendor
mkdir -p vendor && echo 1 >vendor/file
git add vendor/file && git commit -qm "replace submodule with a folder"
git checkout -q gitbutler/workspace
"#,
    );

    env.but("log main..odd --oneline -p")
        .assert()
        .success()
        .stdout_eq(str![[r#"
7e6018b [odd] replace submodule with a folder

──────────╮
 D vendor │
──────────╯

No diff available

───────────────╮
 A vendor/file │
───────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +1

2985d72 add submodule

──────────╮
 A vendor │
──────────╯

No diff available

ca0e3f1 only rename

───────────╮
 R renamed │
───────────╯

No diff available

"#]]);
    // The submodule's commits aren't in this repository.
    env.but("log odd --oneline -- vendor/file")
        .assert()
        .success()
        .stdout_eq(str![[r#"
7e6018b [odd] replace submodule with a folder

"#]]);
}

#[test]
fn infers_a_target_but_needs_none() {
    // So that IDs are the ones other commands show.
    let env = Sandbox::open_with_default_settings("repo-no-remote");
    env.invoke_bash("git checkout -q -b feature && git commit -q --allow-empty -m new");
    env.but("log --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
wvk [feature] new
85efbe4 [main] M

"#]]);

    let env = Sandbox::open_with_default_settings("repo-no-remote");
    // With a single branch, that would be the target.
    env.invoke_bash("git branch -m trunk && git branch other");

    env.but("log --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "commits": [
    {
      "cliId": "ppk",
      "changeId": "ppkvqpzsmvluynwmkpmkyoszkkmnttup",
      "commitId": "85efbe4d5a663bff0ed8fb5fbc38a72be0592f55",
      "parentIds": [],
      "createdAt": "2000-01-01T00:00:00+00:00",
      "message": "M/n",
      "authorName": "author",
      "authorEmail": "author@example.com",
      "conflicted": false,
      "branches": [
        "other",
        "trunk"
      ]
    }
  ],
  "hasMore": false
}

"#]]);
}

#[test]
fn a_repository_without_commits_has_no_history() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("unborn");

    env.but("log")
        .assert()
        .success()
        .stdout_eq(str![[r#"
No commits yet

"#]])
        .stderr_eq(str![]);

    // Only the checked out branch has none.
    let env = Sandbox::open_with_default_settings("repo-no-remote");
    env.invoke_bash("git checkout -q --orphan scratch");
    env.but("log").assert().success().stdout_eq(str![[r#"
No commits yet

"#]]);
    env.but("log main --oneline")
        .assert()
        .success()
        .stdout_eq(str![[r#"
85efbe4 [main] M

"#]]);
}

#[test]
fn explains_what_it_cannot_show() {
    let env = topic_branch();

    for (args, error) in [
        (
            "log nope",
            str![[r#"
Error: Could not find commit, branch or path: 'nope'

Hint: Run `but branch list --all <text>` to search for a branch. If it's a path that no longer exists, run `but log -- nope`.

"#]],
        ),
        (
            "log nope..topic",
            str![[r#"
Error: Could not find commit or branch: 'nope'

Hint: Run `but branch list --all <text>` to search for a branch.

"#]],
        ),
        (
            "log main...topic",
            str![[r#"
Error: 'main...topic' is not supported

Hint: Use `<a>..<b>` for the commits that are in `<b>` but not in `<a>`, and `<commit> -1` for a single one.

"#]],
        ),
        (
            "log main..topic^!",
            str![[r#"
Error: 'main..topic^!' is not supported

Hint: Use `<a>..<b>` for the commits that are in `<b>` but not in `<a>`, and `<commit> -1` for a single one.

"#]],
        ),
        (
            "log -- :(top)src",
            str![[r#"
Error: ':(top)src' is not a path

Hint: Name files, directories or patterns like `*.rs`, or run `git log <branch> -- ':(top)src'`.

"#]],
        ),
        (
            "log -- ../elsewhere",
            str![[r#"
Error: '../elsewhere' is outside of the repository

Hint: Paths are relative to the current directory.

"#]],
        ),
        // Clap would suggest `--json-schema`, and to pass the next one after `--`.
        (
            "log --since=x",
            str![[r#"
error: unexpected argument '--since' found

Usage: but log [OPTIONS] [TARGETS]... [-- <PATHS>...]

For more information, try '--help'.

Examples:
  but log <branch> -n 50                # any local or remote branch
  but log <branch> --oneline -- <path>  # only the commits that changed a path
  but log <a>..<b> -p                   # what branch <b> adds to <a>, with patches
  git log <flag>...                     # any other Git log flag

"#]],
        ),
        (
            "log --format=%h",
            str![[r#"
error: unexpected argument '--format' found

Usage: but log [OPTIONS] [TARGETS]... [-- <PATHS>...]

For more information, try '--help'.

Examples:
  but log <branch> -n 50                # any local or remote branch
  but log <branch> --oneline -- <path>  # only the commits that changed a path
  but log <a>..<b> -p                   # what branch <b> adds to <a>, with patches
  git log <flag>...                     # any other Git log flag

"#]],
        ),
    ] {
        env.but(args)
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(error);
    }
}
