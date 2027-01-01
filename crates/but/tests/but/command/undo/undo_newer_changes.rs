use crate::{
    command::util::{conflicted_commit_cli_id, enter_edit_mode_with_conflicted_commit},
    utils::Sandbox,
};

fn read(env: &Sandbox, path: &str) -> String {
    std::fs::read_to_string(env.projects_root().join(path)).unwrap_or_else(|_| "<none>".into())
}

#[test]
fn undo_and_redo_keep_what_was_written_since() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);
    env.file("committed", "committed\n");
    env.but("commit -b A -m third").assert().success();

    env.file("first", "edited since\n");
    env.file("new", "new since\n");
    std::fs::remove_file(env.projects_root().join("second")).unwrap();
    let files = || ["committed", "first", "new", "second"].map(|path| read(&env, path));
    let written = files();

    env.but("undo").assert().success();
    assert_eq!(files(), written);
    assert_eq!(env.invoke_git("log -1 --format=%s A"), "add second");

    env.file("newer", "new since the undo\n");
    env.but("redo").assert().success();
    assert_eq!(files(), written);
    assert_eq!(read(&env, "newer"), "new since the undo\n");
    assert_eq!(env.invoke_git("log -1 --format=%s A"), "third");
}

#[test]
fn undo_refuses_to_overwrite_what_was_written_since() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);
    env.file("first", "discarded\n");
    env.but("discard first").assert().success();

    env.file("first", "written since\n");
    env.file("new", "new since\n");
    let files = || ["first", "new"].map(|path| read(&env, path));
    let written = files();
    let refusal = env
        .but("undo")
        .assert()
        .failure()
        .stdout_eq("")
        .stderr_eq(snapbox::str![[r#"
Error: Uncommitted files would be overwritten by checkout: "first"

Hint: Run `but oplog restore 3035123` to overwrite them, and `but undo` after that to get them back

"#]]);
    assert_eq!(files(), written);

    let stderr = String::from_utf8_lossy(&refusal.get_output().stderr).into_owned();
    let restore = stderr.split('`').nth(1).unwrap();
    env.but(restore.strip_prefix("but ").unwrap())
        .assert()
        .success();
    assert_eq!(files(), ["discarded\n", "<none>"]);
    env.but("undo").assert().success();
    assert_eq!(files(), written);
}

#[test]
fn undo_leaves_changes_committed_from_a_linked_worktree_uncommitted() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);
    env.but("worktree new agent").assert().success();
    let worktree = env.open_repo().worktrees().unwrap()[0].base().unwrap();
    std::fs::write(worktree.join("taken"), "from the worktree\n").unwrap();
    env.but("commit agent:@ -b feature -m taken")
        .assert()
        .success();
    assert!(!worktree.join("taken").exists());

    env.but("undo").assert().success();
    assert_eq!(read(&env, "taken"), "from the worktree\n");
    assert_eq!(env.invoke_git("status --short"), "?? taken");
}

#[test]
fn undo_cancels_editing_a_commit_or_takes_it_back_once_finished() {
    let env = enter_edit_mode_with_conflicted_commit();
    let head = || env.invoke_git("symbolic-ref --short HEAD");
    env.but("undo").assert().success();
    assert_eq!(head(), "gitbutler/workspace");
    assert_eq!(read(&env, "uncommitted.txt"), "uncommitted work\n");

    let conflicted = conflicted_commit_cli_id(&env);
    env.but(format!("resolve {conflicted}")).assert().success();
    env.file("file.txt", "resolved\n");
    env.but("resolve finish").assert().success();
    env.file("new", "new since\n");
    env.but("undo").assert().success();
    assert_eq!(conflicted_commit_cli_id(&env), conflicted);
    assert_eq!(read(&env, "uncommitted.txt"), "uncommitted work\n");
    assert_eq!(read(&env, "new"), "new since\n");
}

#[test]
fn undo_takes_no_files_git_checked_out_since_for_newer_ones() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);
    env.but("switch A").assert().success();
    env.file("committed", "committed\n");
    env.but("commit -b A -m third").assert().success();
    env.invoke_git("checkout -q main");
    env.file("new", "new since\n");

    env.but("undo").assert().success();
    assert_eq!(env.invoke_git("symbolic-ref --short HEAD"), "A");
    assert_eq!(env.invoke_git("status --short"), "?? committed\n?? new");
}

#[test]
fn undo_goes_back_past_conflicts_in_uncommitted_files() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);
    env.file("first", "uncommitted\n");
    env.but("unapply A").assert().success();
    assert_eq!(env.invoke_git("status --short"), "UD first");
    env.but("oplog snapshot").assert().success();

    env.but("undo").assert().success();
    assert_eq!(env.invoke_git("status --short"), "UD first");
    env.but("undo").assert().success();
    assert_eq!(env.invoke_git("status --short"), "M first");
    assert_eq!(read(&env, "first"), "uncommitted\n");
}
