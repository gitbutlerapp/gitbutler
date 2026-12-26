use bstr::ByteSlice;
use but_core::DiffSpec;
use but_testsupport::{CommandExt, git, hunk_header, writable_scenario};
use gix::object::tree::EntryKind;

#[test]
fn filemode_disabled_preserves_conflict_stage_modes() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("filemode-disabled");
    let base = repo.head_tree_id()?.detach();
    for (path, expected_kind, reason) in [
        (
            "modify-delete.sh",
            EntryKind::BlobExecutable,
            "ours is absent, so the executable mode from the remaining stages must be preserved",
        ),
        (
            "base-preferred.sh",
            EntryKind::Blob,
            "ours is absent, so the non-executable base must take precedence over executable theirs",
        ),
        (
            "ours-preferred.sh",
            EntryKind::Blob,
            "non-executable ours must take precedence over executable base and theirs",
        ),
        (
            "theirs-only.sh",
            EntryKind::BlobExecutable,
            "only theirs is available, so its executable mode must be preserved",
        ),
        (
            "untracked.sh",
            EntryKind::Blob,
            "no index entry exists, so the mode must default to non-executable despite the worktree executable bit",
        ),
    ] {
        let mut changes = vec![Ok(spec(None, path))];
        let (tree, _) = but_core::tree::apply_worktree_changes(base, &repo, &mut changes, 0)?;
        assert!(
            changes.iter().all(Result::is_ok),
            "the edit must be accepted"
        );
        let tree = tree.object()?.into_tree();
        let entry = tree.lookup_entry_by_path(path)?.expect("script exists");
        assert_eq!(entry.mode().kind(), expected_kind, "{path}: {reason}");
        assert_eq!(
            entry.object()?.into_blob().data,
            b"after\n",
            "the worktree content must be preserved"
        );
    }
    Ok(())
}

#[test]
fn filemode_disabled_preserves_executable() -> anyhow::Result<()> {
    filemode_disabled_preserves_executable_inner(false)
}

#[test]
fn filemode_disabled_preserves_executable_with_hunks() -> anyhow::Result<()> {
    filemode_disabled_preserves_executable_inner(true)
}

fn filemode_disabled_preserves_executable_inner(with_hunks: bool) -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("filemode-disabled");
    let base = repo.head_tree_id()?.detach();
    for (path, expected_kind) in [
        ("script.sh", EntryKind::BlobExecutable),
        ("added.sh", EntryKind::BlobExecutable),
        ("removed.sh", EntryKind::Blob),
    ] {
        let mut changes = vec![Ok(spec(None, path))];
        if with_hunks {
            changes[0]
                .as_mut()
                .expect("valid spec")
                .hunk_headers
                .push(but_core::HunkHeader {
                    old_start: 1,
                    old_lines: 1,
                    new_start: 1,
                    new_lines: 1,
                });
        }
        let (tree, _) = but_core::tree::apply_worktree_changes(base, &repo, &mut changes, 0)?;
        assert!(
            changes.iter().all(Result::is_ok),
            "the edit must be accepted"
        );
        let tree = tree.object()?.into_tree();
        let entry = tree.lookup_entry_by_path(path)?.expect("script exists");
        assert_eq!(
            entry.mode().kind(),
            expected_kind,
            "core.fileMode=false must preserve the indexed executable bit for {path}"
        );
        assert_eq!(
            entry.object()?.into_blob().data,
            b"after\n",
            "the edited content must be committed"
        );
    }
    Ok(())
}

#[test]
fn filemode_disabled_commits_index_only_mode_change() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("filemode-disabled");
    let base = repo.head_tree_id()?.detach();
    let status = but_core::diff::worktree_changes(&repo)?;
    assert!(
        status
            .changes
            .iter()
            .any(|change| change.path == "mode-only.sh"),
        "the staged mode-only change must be visible"
    );
    let mut changes = vec![Ok(spec(None, "mode-only.sh"))];
    let (tree, _) = but_core::tree::apply_worktree_changes(base, &repo, &mut changes, 0)?;
    assert!(
        changes.iter().all(Result::is_ok),
        "the mode change must be accepted"
    );
    let tree = tree.object()?.into_tree();
    let entry = tree
        .lookup_entry_by_path("mode-only.sh")?
        .expect("script exists");
    assert_eq!(
        entry.mode().kind(),
        EntryKind::BlobExecutable,
        "the index-only executable bit must be committed"
    );
    assert_eq!(
        entry.object()?.into_blob().data,
        b"before\n",
        "a mode-only change must preserve content"
    );
    Ok(())
}

/// Regression test for data loss when a file is renamed and a *new directory* is committed at the
/// file's old path in the same commit.
///
/// Base tree (stand-in for `HEAD`) has a blob `A`. In the worktree, `A` is renamed to `B` and a new
/// directory `A/` (with files) is created at the old path. Committing all of this once dropped the
/// directory: changes are processed in path-sorted order (`A/one`, `A/two`, then the rename
/// `B` <- `A`), and the rename's unconditional source-removal `remove("A")` pruned the
/// freshly-built `A/` subtree.
#[test]
fn rename_with_new_directory_at_old_path_keeps_directory() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("unborn-empty");
    let work_dir = repo.workdir().expect("non-bare repo").to_owned();

    // Base tree: a single blob at path `A`.
    let mut base = repo.empty_tree().edit()?;
    base.upsert("A", EntryKind::Blob, repo.write_blob("a\n")?.detach())?;
    let base_tree = base.write()?.detach();

    // Worktree: `A` renamed to `B`, plus a brand-new `A/` directory at the old path.
    std::fs::write(work_dir.join("B"), "a\n")?;
    std::fs::create_dir(work_dir.join("A"))?;
    std::fs::write(work_dir.join("A").join("one"), "one\n")?;
    std::fs::write(work_dir.join("A").join("two"), "two\n")?;

    // The order `but` actually feeds in, sorted by destination path: the rename comes last.
    let mut changes = vec![
        Ok(spec(None, "A/one")),
        Ok(spec(None, "A/two")),
        Ok(spec(Some("A"), "B")),
    ];

    let (new_tree, _base) =
        but_core::tree::apply_worktree_changes(base_tree, &repo, &mut changes, 0)?;

    assert!(
        changes.iter().all(|c| c.is_ok()),
        "no change should be rejected: {changes:?}"
    );

    let tree = new_tree.object()?.into_tree();
    assert!(
        tree.lookup_entry_by_path("A/one")?.is_some(),
        "A/one must survive the commit"
    );
    assert!(
        tree.lookup_entry_by_path("A/two")?.is_some(),
        "A/two must survive the commit"
    );
    assert!(
        tree.lookup_entry_by_path("B")?.is_some(),
        "the renamed file B must exist"
    );
    let a = tree
        .lookup_entry_by_path("A")?
        .expect("`A` must exist as the new directory");
    assert!(
        a.mode().is_tree(),
        "`A` must be a directory, not a leftover blob"
    );
    Ok(())
}

#[test]
fn selected_lines_stay_separate_from_a_last_line_without_line_ending() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("unborn-empty");
    let file = repo.workdir().expect("non-bare").join("file");
    for (committed, worktree, selection, expected, reason) in [
        (
            "5\r\n6",
            "5\r\n6\r\n7\r\n8\r\n9",
            &[("-0,0", "+4,2")][..],
            "5\r\n6\r\n8\r\n9",
            "lines added after the last line stay after it",
        ),
        (
            "6",
            "6\r\n7\r\n8",
            &[("-0,0", "+3,1")],
            "6\r\n8",
            "the worktree has the line ending if the only committed line has none",
        ),
        (
            "a\nb\nc\nd\nx",
            "A\nd\nx\ny\nz\n",
            &[
                ("-0,0", "+1,1"),
                ("-2,2", "+0,0"),
                ("-0,0", "+5,1"),
                ("-5,1", "+0,0"),
            ],
            "A\na\nd\nz\n",
            "selecting its removal after an addition leaves the order in other hunks alone",
        ),
        (
            "a {\n}",
            "a {\n}\nb {\n}\n",
            &[("-0,0", "+3,2")],
            "a {\n}\nb {\n}\n",
            "also if a line added after it looks the same",
        ),
        (
            "a\nb",
            "a\nB\nc",
            &[("-0,0", "+3,1")],
            "a\nc\nb",
            "additions go before a last line that was edited, like before any edited line",
        ),
        (
            "a\nb\n",
            "a\nB",
            &[("-0,0", "+2,1")],
            "a\nB\nb\n",
            "the last line of the worktree can be the one without line ending",
        ),
    ] {
        std::fs::write(&file, committed)?;
        git(&repo).args(["add", "file"]).run();
        git(&repo)
            .args(["commit", "--allow-empty", "-m", "base"])
            .run();
        std::fs::write(&file, worktree)?;

        let mut changes = vec![Ok(DiffSpec {
            hunk_headers: (selection.iter())
                .map(|(old, new)| hunk_header(old, new))
                .collect(),
            ..spec(None, "file")
        })];
        let base = repo.head_tree_id()?.detach();
        let (tree, _) = but_core::tree::apply_worktree_changes(base, &repo, &mut changes, 3)?;
        assert!(
            changes.iter().all(Result::is_ok),
            "the selection must be accepted: {changes:?}"
        );
        let tree = tree.object()?.into_tree();
        let entry = tree.lookup_entry_by_path("file")?.expect("file exists");
        assert_eq!(
            entry.object()?.into_blob().data.as_bstr(),
            expected,
            "{reason}"
        );
    }
    Ok(())
}

fn spec(previous_path: Option<&str>, path: &str) -> DiffSpec {
    DiffSpec {
        previous_path: previous_path.map(Into::into),
        path: path.into(),
        hunk_headers: vec![],
    }
}

#[test]
fn a_merge_forcing_ours_takes_the_hunks_that_merge_and_leaves_out_those_that_conflict()
-> anyhow::Result<()> {
    use but_core::{ChangeState, HunkHeader, RepositoryExt as _, tree::MergedFile};
    let tmp = but_testsupport::gix_testtools::tempfile::TempDir::new()?;
    let repo = gix::init(tmp.path())?;
    let numbered = |edits: &[(usize, &str)]| {
        let mut lines: Vec<String> = (1..=10).map(|n| format!("{n}\n")).collect();
        for (line, text) in edits {
            lines[line - 1] = format!("{text}\n");
        }
        lines.concat()
    };
    let tree_with = |content: String| -> anyhow::Result<gix::ObjectId> {
        let blob = repo.write_blob(content)?.detach();
        let mut editor = repo.edit_tree(gix::ObjectId::empty_tree(repo.object_hash()))?;
        editor.upsert("file", EntryKind::Blob, blob)?;
        Ok(editor.write()?.detach())
    };
    let base = tree_with(numbered(&[]))?;
    let changed = tree_with(numbered(&[(2, "two"), (8, "eight")]))?;
    let destination = tree_with(numbered(&[(8, "VIII")]))?;
    let mut merge = repo.merge_trees(
        base,
        destination,
        changed,
        repo.default_merge_labels(),
        repo.merge_options_force_ours()?,
    )?;
    let merged = merge.tree.write()?.detach();

    let state = |tree: gix::ObjectId| -> anyhow::Result<Option<ChangeState>> {
        let entry = repo.find_tree(tree)?.lookup_entry_by_path("file")?;
        Ok(entry.map(|entry| ChangeState {
            id: entry.object_id(),
            kind: EntryKind::Blob,
        }))
    };
    let file = MergedFile {
        path: "file".into(),
        base: state(base)?,
        changed: state(changed)?,
        destination: state(destination)?,
        merged: state(merged)?,
    };
    let hunks = file.hunks(&repo)?.expect("text diffs");
    let line = |n| HunkHeader {
        old_start: n,
        old_lines: 1,
        new_start: n,
        new_lines: 1,
    };
    assert_eq!(hunks.taken, [line(2)], "line 2 merges in");
    assert_eq!(
        hunks.left_out,
        [line(8)],
        "line 8 conflicts, and forcing ours kept the destination's"
    );
    Ok(())
}

const PARTIAL_DRIVER: &str =
    r#"printf 'partially merged\n<<<<<<< ours\n=======\n>>>>>>> theirs\n' >"%A"; exit 1"#;

fn repo_with_merge_driver(
    driver: &str,
) -> anyhow::Result<(
    gix::Repository,
    but_testsupport::gix_testtools::tempfile::TempDir,
)> {
    let tmp = but_testsupport::gix_testtools::tempfile::TempDir::new()?;
    let mut repo = gix::init(tmp.path())?;
    std::fs::create_dir_all(repo.git_dir().join("info"))?;
    std::fs::write(
        repo.git_dir().join("info/attributes"),
        "*.ext merge=external\n",
    )?;
    repo.config_snapshot_mut()
        .set_raw_value("merge.external.driver", driver)?;
    Ok((repo, tmp))
}

fn tree_with(repo: &gix::Repository, files: &[(&str, &str)]) -> anyhow::Result<gix::ObjectId> {
    let mut editor = repo.edit_tree(gix::ObjectId::empty_tree(repo.object_hash()))?;
    for (path, content) in files {
        editor.upsert(*path, EntryKind::Blob, repo.write_blob(content)?)?;
    }
    Ok(editor.write()?.detach())
}

/// Merge the files in favor of ours. Return the merged files, and whether any conflicted.
fn merge_favoring_ours(
    repo: &gix::Repository,
    [base, ours, theirs]: [&[(&str, &str)]; 3],
) -> anyhow::Result<(Vec<(String, String)>, bool)> {
    use but_core::RepositoryExt as _;
    use gix::merge::tree::TreatAsUnresolved;
    let mut outcome = repo.merge_trees_favoring_side(
        tree_with(repo, base)?,
        tree_with(repo, ours)?,
        tree_with(repo, theirs)?,
        repo.default_merge_labels(),
        repo.merge_options_force_ours()?,
    )?;
    assert!(
        !outcome
            .conflicts
            .iter()
            .any(|conflict| conflict.is_unresolved(TreatAsUnresolved::git())),
        "a merge that favors a side leaves nothing with markers"
    );
    let conflicted = outcome.has_unresolved_conflicts(TreatAsUnresolved::forced_resolution());
    let tree = repo.find_tree(outcome.tree.write()?)?;
    let files = tree
        .iter()
        .map(|entry| {
            let entry = entry?;
            let content = entry.object()?.data.clone();
            Ok((entry.filename().to_string(), String::from_utf8(content)?))
        })
        .collect::<anyhow::Result<_>>()?;
    Ok((files, conflicted))
}

fn file(path: &str, content: &str) -> (String, String) {
    (path.into(), content.into())
}

#[test]
fn favoring_ours_resolves_conflicts_an_external_merge_driver_leaves() -> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_merge_driver(PARTIAL_DRIVER)?;
    let (files, conflicted) = merge_favoring_ours(
        &repo,
        [
            &[("f.ext", "1\n2\n3\n4\n5\n")],
            &[("f.ext", "ours\n2\n3\n4\n5\n")],
            &[("f.ext", "theirs\n2\n3\n4\ntheirs too\n")],
        ],
    )?;
    assert_eq!(
        files,
        [file("f.ext", "ours\n2\n3\n4\ntheirs too\n")],
        "ours wins where it conflicts, and other changes of theirs are merged"
    );
    assert!(conflicted, "it's still known that there was a conflict");
    Ok(())
}

#[test]
fn favoring_ours_keeps_a_conflict_only_the_external_merge_driver_sees() -> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_merge_driver(PARTIAL_DRIVER)?;
    let (files, conflicted) = merge_favoring_ours(
        &repo,
        [
            &[("f.ext", "1\n2\n3\n4\n5\n")],
            &[("f.ext", "ours\n2\n3\n4\n5\n")],
            &[("f.ext", "1\n2\n3\n4\ntheirs\n")],
        ],
    )?;
    assert_eq!(
        files,
        [file("f.ext", "ours\n2\n3\n4\ntheirs\n")],
        "the builtin driver merges both changes"
    );
    assert!(
        conflicted,
        "the external driver found a conflict, even if the builtin one didn't"
    );
    Ok(())
}

#[test]
fn favoring_ours_keeps_clean_results_of_an_external_merge_driver() -> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_merge_driver(r#"printf 'from driver\n' >"%A""#)?;
    let (files, conflicted) = merge_favoring_ours(
        &repo,
        [
            &[("f.ext", "base\n"), ("f.txt", "base\n")],
            &[("f.ext", "ours\n"), ("f.txt", "ours\n")],
            &[("f.ext", "theirs\n"), ("f.txt", "base\n")],
        ],
    )?;
    assert_eq!(
        files,
        [file("f.ext", "from driver\n"), file("f.txt", "ours\n")],
        "the driver resolved what the builtin one can't"
    );
    assert!(!conflicted, "the driver merged everything");
    Ok(())
}

#[test]
fn favoring_ours_resolves_external_merge_driver_conflicts_in_renamed_and_added_files()
-> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_merge_driver(PARTIAL_DRIVER)?;
    let base = "1\n2\n3\n4\n5\n6\n7\n8\n";
    let ours = "ours\n2\n3\n4\n5\n6\n7\n8\n";
    let theirs = "theirs\n2\n3\n4\n5\n6\n7\n8\n";
    let (files, conflicted) = merge_favoring_ours(
        &repo,
        [
            &[("old.ext", base)],
            &[("added.ext", "a\n"), ("new.ext", ours)],
            &[("added.ext", "b\n"), ("old.ext", theirs)],
        ],
    )?;
    assert_eq!(
        files,
        [file("added.ext", "a\n"), file("new.ext", ours)],
        "files without a base and at a new path are resolved as well"
    );
    assert!(conflicted, "both files conflicted");
    Ok(())
}
