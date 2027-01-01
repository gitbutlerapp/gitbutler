use but_testsupport::Sandbox;
use crossterm::event::*;
use snapbox::{IntoData as _, file, str};
use temp_env::with_var;

use crate::command::legacy::status::tui::tests::utils::{
    TestTuiOptions, test_status_tui, test_status_tui_with_options, unarchive_worktrees,
};
use crate::command::legacy::status::{
    TuiLaunchOptions,
    tui::{App, BackstackEntry},
};
use crate::tui::test_utils::{Shift, TestTui};

const COPY_MORE: (KeyModifiers, char) = (KeyModifiers::SHIFT, 'Y');
const TEST_EDITOR_MESSAGE: &str = "commit from worktree";

/// A workspace with one stack, plus a linked worktree that branched off that stack's commit,
/// has a commit of its own, and an uncommitted change on top.
fn worktree_tui() -> (TestTui<App>, String) {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    // Outside the repository, or the script itself shows up as an uncommitted change.
    let editor_script = env.app_data_dir().join("editor.sh");
    std::fs::write(
        &editor_script,
        format!("printf '{TEST_EDITOR_MESSAGE}\\n' > \"$1\"\n"),
    )
    .expect("app data dir is writable");
    let editor_command = format!("sh {}", editor_script.display());
    unarchive_worktrees(&env);
    let tui = test_status_tui(env);
    (tui, editor_command)
}

#[test]
fn marking_a_worktree_commit_replaces_its_dot() {
    let (mut tui, _editor) = worktree_tui();

    tui.input([KeyCode::Down; 4])
        .assert_current_line_eq(str!["┊ ●   nll add W"]);

    // Keep both graph lanes intact and replace the commit dot, as in the main worktree.
    tui.input(' ').assert_marks_count_eq(1);
    // Marking advances the cursor to the next commit.
    tui.input([KeyCode::Up; 2])
        .assert_current_line_eq(str!["┊ ✔︎   nll add W"]);

    tui.input(' ')
        .assert_marks_count_eq(0)
        .assert_current_line_eq(str!["┊ ●   nll add W"]);
}

#[test]
fn marking_a_worktree_branch_replaces_its_connector() {
    let (mut tui, _editor) = worktree_tui();

    tui.input([KeyCode::Down; 3])
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);

    // Preserve the graph lanes and replace the branch connector, as in the main worktree.
    tui.input(' ').assert_marks_count_eq(1);
    // Marking advances to the main worktree's branch; move back to the linked branch.
    tui.input([KeyCode::Up; 2])
        .assert_current_line_eq(str!["┊ ✔︎  wt [wt-branch]"]);
}

#[test]
fn linked_worktree_head_marker_survives_reload() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    unarchive_worktrees(&env);
    let mut tui = test_status_tui_with_options(
        env,
        TestTuiOptions {
            launch_options: TuiLaunchOptions {
                invoked_from: Some(crate::utils::change_source::InvokedFrom {
                    linked_worktree: Some("wt".into()),
                    directory: None,
                }),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    // Only the invoking checkout's branch is marked, including after rebuilding status.
    tui.reload().assert_rendered_term_svg_eq(file![
        "snapshots/linked_worktree_head_marker_survives_reload.svg"
    ]);
}

#[test]
fn interactive_commit_picker_marks_invoking_worktree_head() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    unarchive_worktrees(&env);
    let mut tui = test_status_tui_with_options(
        env,
        TestTuiOptions {
            run_options: crate::command::legacy::status::TuiRunOptions::PickChanges,
            launch_options: TuiLaunchOptions {
                invoked_from: Some(crate::utils::change_source::InvokedFrom {
                    linked_worktree: Some("wt".into()),
                    directory: None,
                }),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    // The picker must retain the invoking checkout's marker when rebuilding status.
    tui.reload().assert_rendered_term_svg_eq(file![
        "snapshots/interactive_commit_picker_marks_invoking_worktree_head.svg"
    ]);
}

#[test]
fn branch_picker_jumps_to_worktree_by_branch() {
    let (mut tui, _editor) = worktree_tui();

    tui.input('t');
    tui.input("wt-branch").assert_rendered_term_svg_eq(file![
        "snapshots/branch_picker_jumps_to_worktree_by_branch_001.svg"
    ]);
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);
}

#[test]
fn branch_picker_jumps_to_detached_worktree() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    env.invoke_bash("git -C .git/gitbutler/test-worktrees/wt checkout -q --detach");
    unarchive_worktrees(&env);
    let mut tui = test_status_tui(env);

    tui.input('t');
    tui.input("wt").assert_rendered_term_svg_eq(file![
        "snapshots/branch_picker_jumps_to_detached_worktree_001.svg"
    ]);
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ├┄ h0"]);
}

#[test]
fn branch_picker_excludes_worktrees_when_disabled() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    let mut tui = test_status_tui_with_options(env, TestTuiOptions::default());

    tui.input('t');
    tui.input("wt-branch").assert_rendered_term_svg_eq(file![
        "snapshots/branch_picker_excludes_worktrees_when_disabled_001.svg"
    ]);
    tui.input(KeyCode::Esc)
        .assert_current_line_eq(str!["╭┄ @ [uncommitted] (no changes)"]);
}

#[test]
fn branch_picker_excludes_worktrees_when_marking_files() {
    let (mut tui, _editor) = worktree_tui();

    tui.input([KeyCode::Down; 2])
        .assert_current_line_eq(str!["┊ ┊   ok A wt-file.txt"]);
    tui.input(' ');
    // All branch rows are unselectable while marking files, so the picker stays closed.
    tui.input('t')
        .assert_rendered_term_svg_eq(file![
            "snapshots/branch_picker_excludes_worktrees_when_marking_files_001.svg"
        ])
        .assert_current_line_eq(str!["┊ ┊✔︎  ok A wt-file.txt"]);
}

/// Two worktrees on the tip of a dirty worktree.
fn sibling_worktrees_tui() -> TestTui<App> {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    env.invoke_git(
        "worktree add -b wt-child-one .git/gitbutler/test-worktrees/zz-child-one wt-branch",
    );
    env.invoke_git(
        "worktree add -b wt-child-two .git/gitbutler/test-worktrees/zz-child-two wt-branch",
    );
    unarchive_worktrees(&env);
    test_status_tui(env)
}

/// Sibling worktrees on the tip of a dirty worktree keep a blank lane between them.
#[test]
fn sibling_worktree_lanes_are_separated_after_uncommitted_files() {
    let mut tui = sibling_worktrees_tui();

    tui.reload().assert_rendered_term_svg_eq(file![
        "snapshots/sibling_worktree_lanes_are_separated_after_uncommitted_files_001.svg"
    ]);
}

/// The branch of the last sibling ends with its lane, not in the worktree below it.
#[test]
fn branch_below_marker_stays_in_the_last_sibling_worktree() {
    let mut tui = sibling_worktrees_tui();

    tui.reload();
    tui.input('/');
    tui.input("hi");
    tui.input(KeyCode::Enter);
    tui.input('b');
    tui.input('a').assert_current_line_eq(str![
        "┊ ┊├┄ << branch below >> hi [wt-child-two] (no commits)"
    ]);
}

/// The worktree's uncommitted area `wt:@` also matches `wt`, but the branch's exact ID wins.
#[test]
fn jump_to_a_worktree_reference_despite_its_area_extending_the_id() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload();
    tui.input('/');
    tui.input("wt")
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/jump_to_a_worktree_reference_despite_its_area_extending_the_id_001.svg"
        ]);
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);
}

#[test]
fn jump_to_a_worktree_uncommitted_area() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload();
    tui.input('/');
    tui.input("wt:");
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt}"]);

    // Confirming the exact branch ID must win even when the area is already selected.
    tui.input('/');
    tui.input("wt");
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);
}

/// The same path dirty in the main worktree and a linked one is two rows, and the jump lands
/// on the linked worktree's rather than the main worktree's row above it.
#[test]
fn jump_to_a_file_that_is_also_dirty_in_the_main_worktree() {
    let (mut tui, _editor) = worktree_tui();
    tui.env().file("wt-file.txt", "main change");

    tui.reload();
    tui.input('/');
    tui.input("ok");
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ┊   ok A wt-file.txt"]);
}

/// Both of the lane's headings, its uncommitted file and its commit are all reachable with the
/// cursor.
#[test]
fn worktree_lane_is_navigable() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload()
        .assert_current_line_eq(str!["╭┄ @ [uncommitted] (no changes)"]);
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt}"]);
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ┊   ok A wt-file.txt"]);
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ●   nll add W"]);
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊├┄ g0 [A]"])
        .assert_rendered_term_svg_eq(file!["snapshots/worktree_lane_is_navigable_final.svg"]);
}

/// A worktree resting on a lower commit is drawn inside the stack, so it's highlighted with it.
#[test]
fn stack_highlighting_with_a_nested_worktree_lane() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload();
    tui.input([KeyCode::Down; 5])
        .assert_current_line_eq(str!["┊├┄ g0 [A]"]);
    // A new commit above the one the worktree rests on.
    tui.input('n')
        .assert_current_line_eq(str!["┊●   oun (no commit message) (no changes)"]);
    tui.input(KeyCode::Up)
        .assert_current_line_eq(str!["┊╭┄ g0 [A]"]);
    tui.input('s').assert_rendered_term_svg_eq(file![
        "snapshots/stack_highlighting_with_a_nested_worktree_lane_001.svg"
    ]);
}

/// A worktree resting on the tip is drawn above the stack, and is still highlighted with it, but
/// the stack before it isn't.
#[test]
fn stack_highlighting_with_a_worktree_lane_on_the_tip() {
    let (mut tui, _editor) = worktree_tui();

    // A new stack before `A`.
    tui.input('b');
    tui.input('n');
    tui.input('n');
    tui.input([KeyCode::Down; 5])
        .assert_current_line_eq(str!["┊├┄ g0 [A]"]);
    tui.input('s').assert_rendered_term_svg_eq(file![
        "snapshots/stack_highlighting_with_a_worktree_lane_on_the_tip_001.svg"
    ]);
}

/// The two rows of a lane persist separately: they carry distinct remember keys, so a
/// collision between them would silently restore the wrong one.
#[test]
fn remember_selection_on_worktree_rows() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    let launch_options = TuiLaunchOptions {
        remember_selection: true,
        ..Default::default()
    };
    let options = || TestTuiOptions {
        launch_options: launch_options.clone(),
        ..Default::default()
    };
    unarchive_worktrees(&env);
    let mut tui = test_status_tui_with_options(env, options());

    tui.reload();
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt}"]);
    tui.input('q');

    let mut tui = test_status_tui_with_options(tui.into_env(), options());
    tui.reload()
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt}"]);

    tui.input([KeyCode::Down, KeyCode::Down])
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);
    tui.input('q');

    let mut tui = test_status_tui_with_options(tui.into_env(), options());
    tui.reload()
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);
}

/// A worktree's uncommitted area names that worktree's changes the way `@` names the main
/// worktree's, so `c` on it offers those changes as a commit source - and marks itself a
/// no-op destination, exactly as `@` does.
#[test]
fn commit_source_from_a_worktree_area() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload();
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt}"]);

    tui.input('c')
        .assert_current_line_eq(str!["┊ ╭┄ << source >> << noop >> wt:@ [uncommitted] {wt}"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/commit_source_from_a_worktree_area_final.svg"
        ]);
}

/// Committing every uncommitted change of a worktree at once: the area row is the source, and
/// the reference row two below it is the destination.
#[test]
fn commit_all_changes_of_a_worktree() {
    let (mut tui, editor) = worktree_tui();

    tui.reload();
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt}"]);

    tui.input('c');
    // In commit mode the area's own file rows are not selectable, so one step down from the
    // area row reaches the reference row that receives the commit.
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);
    with_var("GIT_EDITOR", Some(editor), || {
        tui.input(KeyCode::Enter);
    });

    // The worktree's branch moved to the new commit and the stack tip stayed put.
    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 27f2344 (wt-branch) commit from worktree
| * 998a235 add W
|/  
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
        .raw()
    );
}

/// `c` on the reference row offers that worktree's own changes, the way `c` on a branch row
/// offers the main area's, so confirming right there commits everything in the worktree.
#[test]
fn commit_all_changes_of_a_worktree_from_its_reference() {
    let (mut tui, editor) = worktree_tui();

    tui.reload();
    tui.input([KeyCode::Down, KeyCode::Down, KeyCode::Down])
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);

    tui.input('c')
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/commit_all_changes_of_a_worktree_from_its_reference_001.svg"
        ]);
    with_var("GIT_EDITOR", Some(editor), || {
        tui.input(KeyCode::Enter);
    });

    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 27f2344 (wt-branch) commit from worktree
| * 998a235 add W
|/  
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
        .raw()
    );
}

/// A worktree's own lane is a commit destination, so a single file in it can be committed onto
/// the branch that worktree has checked out.
#[test]
fn commit_one_worktree_file_onto_its_own_branch() {
    let (mut tui, editor) = worktree_tui();

    tui.reload();
    tui.input([KeyCode::Down, KeyCode::Down])
        .assert_current_line_eq(str!["┊ ┊   ok A wt-file.txt"]);

    tui.input('c')
        .assert_current_line_eq(str!["┊ ┊   << source >> << noop >> ok A wt-file.txt"]);

    // Down onto the worktree's branch row, which offers itself as the destination via the
    // `<< commit to branch >>` extension line.
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/commit_one_worktree_file_onto_its_own_branch_001.svg"
        ]);

    with_var("GIT_EDITOR", Some(editor), || {
        tui.input(KeyCode::Enter);
    });

    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 27f2344 (wt-branch) commit from worktree
| * 998a235 add W
|/  
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
        .raw()
    );
}

/// A worktree on the tip of a stack is drawn above it, but the stack's own branch stays the first
/// target when moving down from the uncommitted changes.
#[test]
fn uncommitted_changes_target_a_stack_before_the_worktrees_above_it() {
    let (mut tui, _editor) = worktree_tui();
    tui.env().file("main-file.txt", "content");
    tui.reload();

    for down in [(KeyModifiers::NONE, 'j'), (KeyModifiers::SHIFT, 'J')] {
        tui.input('c');
        tui.input(down).assert_current_line_eq(str!["┊├┄ g0 [A]"]);
        tui.input([KeyCode::Esc, KeyCode::Char('g')]);

        tui.input('r');
        tui.input(down)
            .assert_current_line_eq(str!["┊├┄ << amend >> g0 [A]"]);
        tui.input([KeyCode::Esc, KeyCode::Char('g')]);

        tui.input('b');
        tui.input(down)
            .assert_current_line_eq(str!["┊├┄ << branch >> g0 [A]"]);
        tui.input([KeyCode::Esc, KeyCode::Char('g')]);
    }
}

/// The same goes for moving down from another stack.
#[test]
fn commits_target_a_stack_before_the_worktrees_above_it() {
    let (mut tui, _editor) = worktree_tui();

    // A new stack before `A`, with a commit.
    tui.input('b');
    tui.input('n');
    tui.input('n');

    tui.input('m');
    tui.input('j').assert_current_line_eq(str!["┊├┄ g0 [A]"]);
    tui.input(KeyCode::Esc);
    tui.input("gjj");

    tui.input('p');
    tui.input('j').assert_current_line_eq(str!["┊├┄ g0 [A]"]);
    tui.input(KeyCode::Esc);
    tui.input("gjj");

    tui.input('r');
    tui.input('j')
        .assert_current_line_eq(str!["┊├┄ << squash >> g0 [A]"]);
}

/// The heading accepts changes from other checkouts too: a main-worktree change committed onto
/// it leaves the main uncommitted area and lands on the branch the worktree has checked out.
#[test]
fn commit_a_main_worktree_change_onto_a_worktree() {
    let (mut tui, editor) = worktree_tui();

    tui.env().file("main-file.txt", "content");
    tui.reload()
        .assert_current_line_eq(str!["╭┄ @ [uncommitted]"]);

    tui.input('c')
        .assert_current_line_eq(str!["╭┄ << source >> << noop >> @ [uncommitted]"]);

    // Up from the stack the worktree rests on, past the worktree's commit.
    tui.input([KeyCode::Down, KeyCode::Up, KeyCode::Up])
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);

    with_var("GIT_EDITOR", Some(editor), || {
        tui.input(KeyCode::Enter);
    });

    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * cdc9ff4 (wt-branch) commit from worktree
| * 998a235 add W
|/  
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
        .raw()
    );
    // The change left the main checkout for the worktree's branch, so only the worktree's own
    // dirty file remains anywhere.
    snapbox::assert_data_eq!(tui.env().git_status(), str![""]);
}

/// Marks spanning the main worktree and a linked worktree have no single source repository to
/// read from, so confirming such a commit is refused rather than mixing worktrees.
#[test]
fn marks_spanning_worktrees_are_refused() {
    let (mut tui, _editor) = worktree_tui();

    tui.env().file("main-file.txt", "content");
    tui.reload()
        .assert_current_line_eq(str!["╭┄ @ [uncommitted]"]);

    // Mark the main worktree's file and the linked worktree's file.
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊   nu A main-file.txt"]);
    tui.input(' ');
    tui.input([KeyCode::Down, KeyCode::Down])
        .assert_current_line_eq(str!["┊ ┊   ok A wt-file.txt"]);
    tui.input(' ');

    tui.input('c');
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);

    // The refusal shows as an error and nothing was committed.
    tui.input(KeyCode::Enter)
        .assert_rendered_term_svg_eq(file!["snapshots/marks_spanning_worktrees_are_refused.svg"]);
    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 998a235 (wt-branch) add W
|/  
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main) add M

"#]]
        .raw()
    );
}

/// A detached worktree's top is an anonymous segment, which like a stack's anonymous segment
/// names no branch to commit to, so confirming on it does nothing rather than committing
/// somewhere else.
#[test]
fn copies_worktree_path_and_name_from_its_reference() {
    let (mut tui, _editor) = worktree_tui();
    let path = tui
        .env()
        .projects_root()
        .join(".git/gitbutler/test-worktrees/wt");

    tui.reload();
    tui.input([KeyCode::Down; 3])
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);

    tui.input(COPY_MORE);
    tui.input([KeyCode::Down; 4]);
    tui.input(KeyCode::Enter)
        .assert_copied_text_eq(std::fs::canonicalize(&path).unwrap().display().to_string());

    tui.input(COPY_MORE);
    tui.input([KeyCode::Down; 5]);
    tui.input(KeyCode::Enter).assert_copied_text_eq("wt");
}

#[test]
fn copies_worktree_path_and_name_from_its_empty_uncommitted_area() {
    let (mut tui, _editor) = worktree_tui();
    let path = tui
        .env()
        .projects_root()
        .join(".git/gitbutler/test-worktrees/wt");
    std::fs::remove_file(path.join("wt-file.txt")).unwrap();

    tui.reload();
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt} (no changes)"]);

    tui.input(COPY_MORE);
    tui.input(KeyCode::Enter)
        .assert_copied_text_eq(std::fs::canonicalize(&path).unwrap().display().to_string());

    tui.input(COPY_MORE);
    tui.input(KeyCode::Down);
    tui.input(KeyCode::Enter).assert_copied_text_eq("wt");
}

#[test]
fn copies_short_id_and_worktree_values_from_a_detached_worktree_segment() {
    let (mut tui, _editor) = worktree_tui();
    let path = tui
        .env()
        .projects_root()
        .join(".git/gitbutler/test-worktrees/wt");
    but_testsupport::invoke_bash_at_dir("git checkout -q --detach", &path);

    tui.reload();
    tui.input([KeyCode::Down; 3])
        .assert_current_line_eq(str!["┊ ├┄ h0"]);

    tui.input(COPY_MORE);
    tui.input(KeyCode::Enter).assert_copied_text_eq("h0");

    tui.input(COPY_MORE);
    tui.input(KeyCode::Down);
    tui.input(KeyCode::Enter)
        .assert_copied_text_eq(std::fs::canonicalize(&path).unwrap().display().to_string());

    tui.input(COPY_MORE);
    tui.input([KeyCode::Down; 2]);
    tui.input(KeyCode::Enter).assert_copied_text_eq("wt");
}

#[test]
fn commit_to_a_detached_worktree_reference_is_refused() {
    let (mut tui, _editor) = worktree_tui();

    but_testsupport::invoke_bash_at_dir(
        "git checkout -q --detach",
        &tui.env()
            .projects_root()
            .join(".git/gitbutler/test-worktrees/wt"),
    );

    // Detached, the lane's top is an anonymous segment with a generated ID.
    tui.reload();
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ╭┄ h0:@ [uncommitted] {wt}"]);

    tui.input('c')
        .assert_current_line_eq(str!["┊ ╭┄ << source >> << noop >> h0:@ [uncommitted] {wt}"]);
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊ ├┄ h0"]);

    tui.input(KeyCode::Enter).assert_rendered_term_svg_eq(file![
        "snapshots/commit_to_a_detached_worktree_reference_is_refused.svg"
    ]);
    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 998a235 (wt-branch) add W
|/  
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main) add M

"#]]
        .raw()
    );
}

/// `n` on a worktree's reference row inserts an empty commit at the tip of that worktree's
/// branch, the way it does on a branch heading in the workspace.
#[test]
fn empty_commit_on_a_worktree_reference() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload();
    tui.input([KeyCode::Down, KeyCode::Down, KeyCode::Down])
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"]);

    tui.input('n')
        .assert_rendered_term_svg_eq(file![
            "snapshots/empty_commit_on_a_worktree_reference_final.svg"
        ])
        .assert_current_line_eq(str!["┊ ●   uxy (no commit message) (no changes)"]);
}

/// A worktree's reference row is a move target: confirming on it moves the commit to the tip
/// of the branch the worktree has checked out.
#[test]
fn move_commit_below_a_worktree_reference() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload();
    tui.input([KeyCode::Down; 5])
        .assert_current_line_eq(str!["┊├┄ g0 [A]"]);
    // An empty commit moves without conflicts, so the move itself is all this test sees.
    tui.input('n')
        .assert_current_line_eq(str!["┊●   oun (no commit message) (no changes)"]);

    tui.input('m');
    // The worktree forks from the commit below, so its reference row is further down.
    tui.input(KeyCode::Down)
        .assert_current_line_eq(str!["┊┊├┄ wt [wt-branch]"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/move_commit_below_a_worktree_reference_001.svg"
        ]);

    tui.input(KeyCode::Enter).assert_rendered_term_svg_eq(file![
        "snapshots/move_commit_below_a_worktree_reference_002.svg"
    ]);

    // The empty commit left the stack for the tip of the worktree's branch.
    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* 76d9e4b (wt-branch) 
* 998a235 add W
* 9477ae7 (HEAD -> A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
        .raw()
    );
}

#[test]
fn cherry_picking_commits_into_worktrees() {
    let (mut tui, _editor) = worktree_tui();

    tui.input('b');
    tui.input('n');
    tui.input('n');

    tui.input('p');
    // Up from the stack the worktree rests on, past the worktree's commit.
    tui.input("jkk").assert_rendered_term_svg_eq(file![
        "snapshots/cherry_picking_commits_into_worktrees_001.svg"
    ]);

    tui.input(KeyCode::Enter).assert_rendered_term_svg_eq(file![
        "snapshots/cherry_picking_commits_into_worktrees_002.svg"
    ]);
}

/// A worktree's commit uncommits into that worktree's area, never the main one, and the cursor
/// lands on that area afterwards.
#[test]
fn uncommit_a_worktree_commit_into_its_own_area() {
    let (mut tui, _editor) = worktree_tui();

    tui.reload();
    tui.input([KeyCode::Down, KeyCode::Down, KeyCode::Down, KeyCode::Down])
        .assert_current_line_eq(str!["┊ ●   nll add W"]);
    tui.input('r');
    // Past the worktree's reference row and files to its own area.
    tui.input('k')
        .assert_current_line_eq(str!["┊ ╭┄ << uncommit >> wt:@ [uncommitted] {wt}"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/uncommit_a_worktree_commit_into_its_own_area_001.svg"
        ]);
    // The main area is not a target for a worktree's commit, so this is as far as the cursor
    // goes.
    tui.input('k')
        .assert_current_line_eq(str!["┊ ╭┄ << uncommit >> wt:@ [uncommitted] {wt}"]);
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ╭┄ wt:@ [uncommitted] {wt}"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/uncommit_a_worktree_commit_into_its_own_area_002.svg"
        ]);
    snapbox::assert_data_eq!(
        tui.env().git_log(),
        str![[r#"
* 9477ae7 (HEAD -> A, wt-branch) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
        .raw()
    );
}

#[test]
fn discard_worktree() {
    let (mut tui, _editor) = worktree_tui();

    tui.input('j');
    tui.input('j');
    tui.input('j')
        .assert_rendered_term_svg_eq(file!["snapshots/discard_worktree_001.svg"]);
    tui.input('x')
        .assert_rendered_term_svg_eq(file!["snapshots/discard_worktree_002.svg"]);
    tui.input('y')
        .assert_rendered_term_svg_eq(file!["snapshots/discard_worktree_003.svg"]);
}

#[test]
fn a_branch_below_the_worktree_top_gets_the_branch_confirm_not_worktree_removal() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack-with-worktree");
    env.setup_metadata(&["A"]);
    env.invoke_bash(
        r#"
        git branch wt-below wt-branch
        git -C .git/gitbutler/test-worktrees/wt commit -q --allow-empty -m "top work"
        "#,
    );
    unarchive_worktrees(&env);
    let mut tui = test_status_tui(env);

    tui.input("jjjjj")
        .assert_current_line_eq(str!["┊ ├┄ el [wt-below]"]);
    tui.input('x').assert_rendered_term_svg_eq(file![
        "snapshots/a_branch_below_the_worktree_top_gets_the_branch_confirm_not_worktree_removal_001.svg"
    ]);
    tui.input('y').assert_rendered_term_svg_eq(file![
        "snapshots/a_branch_below_the_worktree_top_gets_the_branch_confirm_not_worktree_removal_002.svg"
    ]);
}

#[test]
fn cannot_enter_worktree_mode_from_commit_file_list() {
    let (mut tui, _editor) = worktree_tui();

    tui.input("jjjj")
        .assert_current_line_eq(str!["┊ ●   nll add W"]);
    tui.input('f')
        .assert_backstack_eq([BackstackEntry::ShowFileList]);
    tui.input('w')
        .assert_backstack_eq([BackstackEntry::ShowFileList])
        .assert_rendered_term_svg_eq(file![
            "snapshots/cannot_enter_worktree_mode_from_commit_file_list_001.svg"
        ]);

    // Closing the file list allows entering worktree mode again.
    tui.input(KeyCode::Esc)
        .assert_current_line_eq(str!["┊ ●   nll add W"]);
    tui.input('w')
        .assert_current_line_eq(str!["┊ ●   << worktree >> nll add W"])
        .assert_rendered_term_svg_eq(file![
            "snapshots/cannot_enter_worktree_mode_from_commit_file_list_002.svg"
        ]);
}

#[test]
fn archive_worktree() {
    let (mut tui, _editor) = worktree_tui();

    tui.input("jjj");
    tui.input('w')
        .assert_current_line_eq(str!["┊ ├┄ << worktree >> wt [wt-branch]"])
        .assert_rendered_term_svg_eq(file!["snapshots/archive_worktree_001.svg"]);
    tui.input('a')
        .assert_rendered_term_svg_eq(file!["snapshots/archive_worktree_002.svg"]);
    tui.input('y')
        .assert_rendered_term_svg_eq(file!["snapshots/archive_worktree_003.svg"]);
    tui.reload()
        .assert_rendered_term_svg_eq(file!["snapshots/archive_worktree_004.svg"]);
}

#[test]
fn unarchive_worktree() {
    let (mut tui, _editor) = worktree_tui();

    tui.input("jjj");
    tui.input('w');
    tui.input('a');
    tui.input('y')
        .assert_rendered_term_svg_eq(file!["snapshots/unarchive_worktree_001.svg"]);

    tui.input('w');
    tui.input('u')
        .assert_rendered_term_svg_eq(file!["snapshots/unarchive_worktree_002.svg"]);
    tui.input(KeyCode::Enter)
        .assert_current_line_eq(str!["┊ ├┄ wt [wt-branch]"])
        .assert_rendered_term_svg_eq(file!["snapshots/unarchive_worktree_003.svg"]);
    tui.reload()
        .assert_rendered_term_svg_eq(file!["snapshots/unarchive_worktree_004.svg"]);
}

#[test]
fn unarchive_worktree_picker_filters_archived_worktrees() {
    // Worktree creation resolves the user's home through but_path, outside the sandbox repo.
    but_testsupport::isolated_app_data_dir(|| {
        let (mut tui, _editor) = worktree_tui();
        // Keep the fixture's original worktree active; create and archive two more through the TUI.
        for _ in 0..2 {
            tui.input((KeyModifiers::SHIFT, 'G'));
            tui.input('w');
            tui.input('n');
            tui.input('w');
            tui.input('a');
            tui.input('y');
        }
        tui.reload().assert_rendered_term_svg_eq(file![
            "snapshots/unarchive_worktree_picker_filters_archived_worktrees_001.svg"
        ]);

        tui.input('w');
        tui.input('u').assert_rendered_term_svg_eq(file![
            "snapshots/unarchive_worktree_picker_filters_archived_worktrees_002.svg"
        ]);
        tui.input("2").assert_rendered_term_svg_eq(file![
            "snapshots/unarchive_worktree_picker_filters_archived_worktrees_003.svg"
        ]);
        tui.input(KeyCode::Enter).assert_rendered_term_svg_eq(file![
            "snapshots/unarchive_worktree_picker_filters_archived_worktrees_004.svg"
        ]);
        // Only the chosen worktree was restored; the other remains available to unarchive.
        tui.input('w');
        tui.input('u').assert_rendered_term_svg_eq(file![
            "snapshots/unarchive_worktree_picker_filters_archived_worktrees_005.svg"
        ]);
    });
}

#[test]
fn creating_new_worktrees() {
    // Worktree creation resolves the user's home through but_path, outside the sandbox repo.
    but_testsupport::isolated_app_data_dir(|| {
        let env = Sandbox::init_scenario_with_target_and_default_settings_slow("one-stack");
        env.setup_metadata(&["A"]);

        let mut tui = test_status_tui(env);

        // create a new worktree at the base
        tui.input('w')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_001.svg"]);
        tui.input('j')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_002.svg"]);
        tui.input('n')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_003.svg"]);

        // create worktree at commit
        tui.input('g');
        tui.input('w')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_004.svg"]);
        tui.input('n')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_005.svg"]);

        // discard both worktrees
        tui.input('g');
        tui.input('w');
        tui.input('x')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_006.svg"]);
        tui.input('y')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_007.svg"]);
        tui.input('w');
        tui.input('j')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_008.svg"]);
        tui.input('x')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_009.svg"]);
        tui.input('y')
            .assert_rendered_term_svg_eq(file!["snapshots/creating_new_worktrees_010.svg"]);
    });
}

#[test]
fn cannot_create_worktrees_on_conflicted_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings_slow(
        "one-stack-two-dependent-commits",
    );
    env.setup_metadata(&["A"]);

    let mut tui = test_status_tui(env);

    // create a conflicted commit
    tui.input('j');
    tui.input('j');
    tui.input('m');
    tui.input('j');
    tui.input('a');
    tui.input(KeyCode::Enter).assert_rendered_term_svg_eq(file![
        "snapshots/cannot_create_worktrees_on_conflicted_commits_001.svg"
    ]);

    // attempt to create a worktree on that commit
    tui.input('w').assert_rendered_term_svg_eq(file![
        "snapshots/cannot_create_worktrees_on_conflicted_commits_002.svg"
    ]);
    tui.input('n').assert_rendered_term_svg_eq(file![
        "snapshots/cannot_create_worktrees_on_conflicted_commits_003.svg"
    ]);
}

#[test]
fn squashing_changes_from_worktree_into_worktree() {
    let (mut tui, _editor) = worktree_tui();

    tui.input('j');
    tui.input('r').assert_rendered_term_svg_eq(file![
        "snapshots/squashing_changes_from_worktree_into_worktree_001.svg"
    ]);
    tui.input('j').assert_rendered_term_svg_eq(file![
        "snapshots/squashing_changes_from_worktree_into_worktree_002.svg"
    ]);
    tui.input(KeyCode::Enter).assert_rendered_term_svg_eq(file![
        "snapshots/squashing_changes_from_worktree_into_worktree_003.svg"
    ]);
}

#[test]
fn squashing_changes_from_worktree_into_commit_in_workspace() {
    let (mut tui, _editor) = worktree_tui();

    // create a new branch with a commit that we can squash into
    tui.input('b');
    tui.input('n');
    tui.input('n');

    // squash all uncommitted changes from the worktree into the commit
    tui.input('j');
    tui.input('r').assert_rendered_term_svg_eq(file![
        "snapshots/squashing_changes_from_worktree_into_commit_in_workspace_001.svg"
    ]);
    tui.input('k').assert_rendered_term_svg_eq(file![
        "snapshots/squashing_changes_from_worktree_into_commit_in_workspace_002.svg"
    ]);
    tui.input(KeyCode::Enter).assert_rendered_term_svg_eq(file![
        "snapshots/squashing_changes_from_worktree_into_commit_in_workspace_003.svg"
    ]);
    tui.input('f').assert_rendered_term_svg_eq(file![
        "snapshots/squashing_changes_from_worktree_into_commit_in_workspace_004.svg"
    ]);
}

#[test]
fn reverse_squash_from_worktree() {
    let (mut tui, _editor) = worktree_tui();

    tui.input('j');
    tui.input('j');
    tui.input('j');
    tui.input('j')
        .assert_rendered_term_svg_eq(file!["snapshots/reverse_squash_from_worktree_001.svg"]);
    tui.input(Shift('r'))
        .assert_rendered_term_svg_eq(file!["snapshots/reverse_squash_from_worktree_002.svg"]);
    tui.input(KeyCode::Enter)
        .assert_rendered_term_svg_eq(file!["snapshots/reverse_squash_from_worktree_003.svg"]);
}

#[test]
fn commit_from_commit_in_worktree() {
    let (mut tui, _editor) = worktree_tui();

    tui.input('j');
    tui.input('j');
    tui.input('j');
    tui.input('j');
    tui.input('c')
        .assert_rendered_term_svg_eq(file!["snapshots/commit_from_commit_in_worktree_001.svg"]);
    tui.input('a');
    tui.input('e');
    tui.input(KeyCode::Enter)
        .assert_rendered_term_svg_eq(file!["snapshots/commit_from_commit_in_worktree_002.svg"]);
}

#[test]
fn remove_worktree_from_empty_anonymous_segment_line() {
    let (mut tui, _editor) = worktree_tui();

    let path = tui
        .env()
        .projects_root()
        .join(".git/gitbutler/test-worktrees/wt");

    but_testsupport::invoke_bash_at_dir("git checkout -q --detach A", &path);
    std::fs::remove_file(path.join("wt-file.txt")).unwrap();

    tui.reload();

    tui.input('j');
    tui.input('j').assert_rendered_term_svg_eq(file![
        "snapshots/remove_worktree_from_empty_anonymous_segment_line_001.svg"
    ]);
    tui.input('x').assert_rendered_term_svg_eq(file![
        "snapshots/remove_worktree_from_empty_anonymous_segment_line_002.svg"
    ]);
    tui.input('y').assert_rendered_term_svg_eq(file![
        "snapshots/remove_worktree_from_empty_anonymous_segment_line_003.svg"
    ]);
}

#[test]
fn collapsing_from_a_worktree_commit_folds_the_worktree_branch() {
    let (mut tui, _editor) = worktree_tui();

    tui.input([KeyCode::Down; 5])
        .assert_current_line_eq(str!["┊┊●   nll add W"]);

    // The commit belongs to the worktree's branch even though its lane has no stack.
    tui.input('z')
        .assert_current_line_eq(str!["┊┊├┄ wt [wt-branch] (1 commit, 1 file)"]);
}

#[test]
fn collapsing_from_a_worktree_committed_file_folds_the_worktree_branch() {
    let (mut tui, _editor) = worktree_tui();

    tui.input([KeyCode::Down; 5])
        .assert_current_line_eq(str!["┊┊●   nll add W"]);
    tui.input(['f', 'j'].map(KeyCode::Char))
        .assert_current_line_eq(str!["┊┊│     n:l A W"]);

    tui.input('z')
        .assert_current_line_eq(str!["┊┊├┄ wt [wt-branch] (1 commit, 1 file)"]);
}
