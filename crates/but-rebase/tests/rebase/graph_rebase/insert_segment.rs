//! These tests exercise the insert segment operation.
use anyhow::{Context, Result};
use bstr::ByteSlice;
use but_rebase::graph_rebase::{Editor, mutate};
use but_testsupport::{git_status, graph_tree, visualize_commit_graph, visualize_commit_graph_all};
use snapbox::IntoData;

use crate::utils::{fixture_writable, standard_options};

fn parent_subjects(repo: &gix::Repository, rev: &str) -> Result<Vec<String>> {
    let commit = repo.rev_parse_single(rev)?.object()?.peel_to_commit()?;
    commit
        .parent_ids()
        .map(|parent_id| {
            let parent = parent_id.object()?.peel_to_commit()?;
            let subject = parent
                .message_raw()?
                .as_bstr()
                .lines()
                .next()
                .unwrap_or_default()
                .to_str_lossy()
                .into_owned();
            Ok(subject)
        })
        .collect()
}
#[test]
fn insert_single_node_segment_above() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph(&repo, "@")?,
        snapbox::str![[r#"
*-.   1348870 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a748762 (B) B: another 10 lines at the bottom
| * | 62e05ba B: 10 lines at the bottom
| |/  
* / add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let a_selector = editor
        .select_commit(a)
        .context("Failed to find commit a in editor graph")?;
    let b = "refs/heads/B".try_into()?;
    let b_selector = editor
        .select_reference(b)
        .context("Failed to find reference b in editor graph")?;

    let delimiter = mutate::SegmentDelimiter {
        child: a_selector,
        parent: a_selector,
    };

    editor.insert_segment(b_selector, delimiter, mutate::InsertSide::Above)?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    └── ·8e61669 (⌂)
        ├── ►[1]:A
        │   └── ·69221b4 (⌂)
        │       ├── ►[2]:B
        │       │   ├── ·a748762 (⌂)
        │       │   └── ·62e05ba (⌂)
        │       │       └── ►[3]:anon:
        │       │           └── 🏁·8f0d338 (⌂) ►tags/base
        │       └── → segment ·8f0d338
        ├── → segment A
        └── ►[1]:C
            ├── ·930563a (⌂)
            ├── ·68a2fc3 (⌂)
            └── ·984fd1c (⌂)
                └── → segment ·8f0d338

"#]]
    );
    let mut outcome = outcome.materialize(Default::default())?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-. 8e61669 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \
| * 930563a (C) C: add another 10 lines to new file
| * 68a2fc3 C: add 10 lines to new file
| * 984fd1c C: new file with 10 lines
* | 69221b4 (A) A: 10 lines on top
|\| 
* | a748762 (B) B: another 10 lines at the bottom
* | 62e05ba B: 10 lines at the bottom
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}
/// `C` is the merge's third parent as well, which has no say in where it goes as the first.
#[test]
fn insert_segment_above_keeps_the_place_among_parents() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = editor.select_reference("refs/heads/A".try_into()?)?;
    let delimiter = mutate::SegmentDelimiter {
        child: editor.select_reference("refs/heads/C".try_into()?)?,
        parent: editor.select_commit(repo.rev_parse_single("C~2")?.detach())?,
    };
    editor.insert_segment(a, delimiter, mutate::InsertSide::Above)?;
    editor.rebase()?.materialize(Default::default())?;

    assert_eq!(
        parent_subjects(&repo, "main")?,
        [
            "C: add another 10 lines to new file",
            "B: another 10 lines at the bottom",
            "C: add another 10 lines to new file",
        ]
    );
    Ok(())
}
#[test]
fn insert_single_node_segment_below() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph(&repo, "@")?,
        snapbox::str![[r#"
*-.   1348870 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a748762 (B) B: another 10 lines at the bottom
| * | 62e05ba B: 10 lines at the bottom
| |/  
* / add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let a_selector = editor
        .select_commit(a)
        .context("Failed to find commit a in editor graph")?;
    let b = repo.rev_parse_single("B")?.detach();
    let b_selector = editor
        .select_commit(b)
        .context("Failed to find commit b in editor graph")?;

    let delimiter = mutate::SegmentDelimiter {
        child: a_selector,
        parent: a_selector,
    };

    editor.insert_segment(b_selector, delimiter, mutate::InsertSide::Below)?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    └── ·b005f3c (⌂)
        ├── ►[2]:A
        │   └── ·7f0cc55 (⌂)
        │       ├── ►[3]:anon:
        │       │   └── ·62e05ba (⌂)
        │       │       └── ►[4]:anon:
        │       │           └── 🏁·8f0d338 (⌂) ►tags/base
        │       └── → segment ·8f0d338
        ├── ►[1]:B
        │   └── ·a3301fe (⌂)
        │       └── → segment A
        └── ►[1]:C
            ├── ·930563a (⌂)
            ├── ·68a2fc3 (⌂)
            └── ·984fd1c (⌂)
                └── → segment ·8f0d338

"#]]
    );
    let mut outcome = outcome.materialize(Default::default())?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   b005f3c (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a3301fe (B) B: another 10 lines at the bottom
|/ /  
* | 7f0cc55 (A) A: 10 lines on top
|\| 
* | 62e05ba B: 10 lines at the bottom
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}
#[test]
fn insert_multi_node_segment_above() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph(&repo, "@")?,
        snapbox::str![[r#"
*-.   1348870 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a748762 (B) B: another 10 lines at the bottom
| * | 62e05ba B: 10 lines at the bottom
| |/  
* / add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let a_selector = editor
        .select_commit(a)
        .context("Failed to find commit a in editor graph")?;
    let b = repo.rev_parse_single("B")?.detach();
    let b_selector = editor
        .select_commit(b)
        .context("Failed to find commit b in editor graph")?;
    let b_parent = repo.rev_parse_single("B~")?.detach();
    let b_parent_selector = editor
        .select_commit(b_parent)
        .context("Failed to find parent of commit b in editor graph")?;

    let delimiter = mutate::SegmentDelimiter {
        child: b_selector,
        parent: b_parent_selector,
    };

    editor.insert_segment(a_selector, delimiter, mutate::InsertSide::Above)?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    └── ·4411c89 (⌂)
        ├── ►[1]:anon:
        │   └── ·758c8a3 (⌂) ►A, ►B
        │       └── ►[2]:anon:
        │           └── ·db40ffc (⌂)
        │               ├── ►[3]:anon:
        │               │   └── ·add59d2 (⌂)
        │               │       └── ►[4]:anon:
        │               │           └── 🏁·8f0d338 (⌂) ►tags/base
        │               └── → segment ·8f0d338
        ├── → segment ·758c8a3
        └── ►[1]:C
            ├── ·930563a (⌂)
            ├── ·68a2fc3 (⌂)
            └── ·984fd1c (⌂)
                └── → segment ·8f0d338

"#]]
    );
    let mut outcome = outcome.materialize(Default::default())?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-. 4411c89 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \
| * 930563a (C) C: add another 10 lines to new file
| * 68a2fc3 C: add 10 lines to new file
| * 984fd1c C: new file with 10 lines
* | 758c8a3 (B, A) B: another 10 lines at the bottom
* | db40ffc B: 10 lines at the bottom
|\| 
* | add59d2 A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}

#[test]
fn insert_multi_node_segment_below() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph(&repo, "@")?,
        snapbox::str![[r#"
*-.   1348870 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a748762 (B) B: another 10 lines at the bottom
| * | 62e05ba B: 10 lines at the bottom
| |/  
* / add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let a_selector = editor
        .select_commit(a)
        .context("Failed to find commit a in editor graph")?;
    let b = repo.rev_parse_single("B")?.detach();
    let b_selector = editor
        .select_commit(b)
        .context("Failed to find commit b in editor graph")?;
    let b_parent = repo.rev_parse_single("B~")?.detach();
    let b_parent_selector = editor
        .select_commit(b_parent)
        .context("Failed to find parent of commit b in editor graph")?;

    let delimiter = mutate::SegmentDelimiter {
        child: b_selector,
        parent: b_parent_selector,
    };

    editor.insert_segment(a_selector, delimiter, mutate::InsertSide::Below)?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    └── ·59ce15a (⌂)
        ├── ►[1]:A
        │   └── ·ba79e5f (⌂)
        │       └── ►[2]:B
        │           └── ·9fc31cd (⌂)
        │               └── ►[3]:anon:
        │                   └── ·d21ad66 (⌂)
        │                       ├── ►[4]:anon:
        │                       │   └── 🏁·8f0d338 (⌂) ►tags/base
        │                       └── → segment ·8f0d338
        ├── → segment B
        └── ►[1]:C
            ├── ·930563a (⌂)
            ├── ·68a2fc3 (⌂)
            └── ·984fd1c (⌂)
                └── → segment ·8f0d338

"#]]
    );
    let mut outcome = outcome.materialize(Default::default())?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   59ce15a (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
* | | ba79e5f (A) A: 10 lines on top
|/ /  
* | 9fc31cd (B) B: another 10 lines at the bottom
* | d21ad66 B: 10 lines at the bottom
|\| 
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}

#[test]
fn insert_single_node_segment_above_with_explicit_children() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph(&repo, "@")?,
        snapbox::str![[r#"
*-.   1348870 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a748762 (B) B: another 10 lines at the bottom
| * | 62e05ba B: 10 lines at the bottom
| |/  
* / add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let a_selector = editor
        .select_commit(a)
        .context("Failed to find commit a in editor graph")?;
    let b = repo.rev_parse_single("B")?.detach();
    let b_selector = editor
        .select_commit(b)
        .context("Failed to find commit b in editor graph")?;
    let c = repo.rev_parse_single("C")?.detach();
    let c_selector = editor
        .select_commit(c)
        .context("Failed to find commit c in editor graph")?;

    let delimiter = mutate::SegmentDelimiter {
        child: a_selector,
        parent: a_selector,
    };

    editor.insert_segment_into(
        b_selector,
        delimiter,
        mutate::InsertSide::Above,
        Some(mutate::SomeSelectors::new(vec![c_selector])?),
        mutate::ParentReparentingOrder::Prepend,
    )?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    └── ·cca953f (⌂)
        ├── ►[2]:A
        │   └── ·69221b4 (⌂)
        │       ├── ►[3]:B
        │       │   ├── ·a748762 (⌂)
        │       │   └── ·62e05ba (⌂)
        │       │       └── ►[4]:anon:
        │       │           └── 🏁·8f0d338 (⌂) ►tags/base
        │       └── → segment ·8f0d338
        ├── → segment B
        └── ►[1]:C
            └── ·76e2160 (⌂)
                ├── ►[2]:anon:
                │   ├── ·68a2fc3 (⌂)
                │   └── ·984fd1c (⌂)
                │       └── → segment ·8f0d338
                └── → segment A

"#]]
    );
    let mut outcome = outcome.materialize(Default::default())?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   cca953f (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | *   76e2160 (C) C: add another 10 lines to new file
| | |\  
| |_|/  
|/| |   
* | |   69221b4 (A) A: 10 lines on top
|\ \ \  
| |/ /  
|/| |   
* | | a748762 (B) B: another 10 lines at the bottom
* | | 62e05ba B: 10 lines at the bottom
|/ /  
| * 68a2fc3 C: add 10 lines to new file
| * 984fd1c C: new file with 10 lines
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}

#[test]
fn insert_single_node_segment_below_with_explicit_parents() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph(&repo, "@")?,
        snapbox::str![[r#"
*-.   1348870 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a748762 (B) B: another 10 lines at the bottom
| * | 62e05ba B: 10 lines at the bottom
| |/  
* / add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let a_selector = editor
        .select_commit(a)
        .context("Failed to find commit a in editor graph")?;
    let b = repo.rev_parse_single("B")?.detach();
    let b_selector = editor
        .select_commit(b)
        .context("Failed to find commit b in editor graph")?;
    let c = repo.rev_parse_single("C")?.detach();
    let c_selector = editor
        .select_commit(c)
        .context("Failed to find commit c in editor graph")?;

    let delimiter = mutate::SegmentDelimiter {
        child: b_selector,
        parent: b_selector,
    };

    editor.insert_segment_into(
        a_selector,
        delimiter,
        mutate::InsertSide::Below,
        Some(mutate::SomeSelectors::new(vec![c_selector])?),
        mutate::ParentReparentingOrder::Prepend,
    )?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    └── ·54f9cab (⌂)
        ├── ►[1]:A
        │   └── ·9501727 (⌂)
        │       ├── ►[4]:anon:
        │       │   └── 🏁·8f0d338 (⌂) ►tags/base
        │       └── ►[2]:B
        │           └── ·347772f (⌂)
        │               ├── ►[3]:C
        │               │   ├── ·930563a (⌂)
        │               │   ├── ·68a2fc3 (⌂)
        │               │   └── ·984fd1c (⌂)
        │               │       └── → segment ·8f0d338
        │               └── ►[3]:anon:
        │                   └── ·62e05ba (⌂)
        │                       └── → segment ·8f0d338
        ├── → segment B
        └── → segment C

"#]]
    );
    let mut outcome = outcome.materialize(Default::default())?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());
    assert_eq!(
        parent_subjects(&repo, "B")?,
        [
            "C: add another 10 lines to new file",
            "B: 10 lines at the bottom"
        ]
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   54f9cab (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
* | | 9501727 (A) A: 10 lines on top
|\| | 
| * |   347772f (B) B: another 10 lines at the bottom
| |\ \  
| | |/  
| |/|   
| | * 62e05ba B: 10 lines at the bottom
| |/  
|/|   
| * 930563a (C) C: add another 10 lines to new file
| * 68a2fc3 C: add 10 lines to new file
| * 984fd1c C: new file with 10 lines
|/  
* 8f0d338 (tag: base) base

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}

#[test]
fn insert_single_node_segment_below_can_append_reparented_parent() -> Result<()> {
    let (repo, _tmp, mut meta, mut db) = fixture_writable("three-branches-merged")?;
    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        but_core::ref_metadata::ProjectMeta::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("A")?.detach();
    let a_selector = editor
        .select_commit(a)
        .context("Failed to find commit a in editor graph")?;
    let b = repo.rev_parse_single("B")?.detach();
    let b_selector = editor
        .select_commit(b)
        .context("Failed to find commit b in editor graph")?;
    let c = repo.rev_parse_single("C")?.detach();
    let c_selector = editor
        .select_commit(c)
        .context("Failed to find commit c in editor graph")?;

    let delimiter = mutate::SegmentDelimiter {
        child: b_selector,
        parent: b_selector,
    };

    editor.insert_segment_into(
        a_selector,
        delimiter,
        mutate::InsertSide::Below,
        Some(mutate::SomeSelectors::new(vec![c_selector])?),
        mutate::ParentReparentingOrder::Append,
    )?;

    editor.rebase()?.materialize(Default::default())?;
    assert_eq!(
        parent_subjects(&repo, "B")?,
        [
            "B: 10 lines at the bottom",
            "C: add another 10 lines to new file"
        ]
    );

    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}
