use gix::object::tree::EntryKind;

#[test]
fn only_partial_clones_accept_missing_objects() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut repo = gix::init(tmp.path())?;
    let missing = gix::ObjectId::from_hex(b"1111111111111111111111111111111111111111")?;
    let write = |repo: &gix::Repository, name: &str| {
        let mut editor = repo.empty_tree().edit()?;
        editor.upsert(name, EntryKind::Blob, missing)?;
        but_core::write_edited_tree(&mut editor)
    };

    let err = write(&repo, "file").unwrap_err();
    assert!(
        err.to_string().contains("could not be found"),
        "nothing can supply the object later: {err}"
    );

    // Git takes any of these to mean that a remote can supply missing objects.
    for (key, value) in [
        ("extensions.partialClone", "origin"),
        ("remote.origin.partialclonefilter", "blob:none"),
        ("remote.origin.promisor", "true"),
    ] {
        let mut config = gix::config::File::default();
        config.set_raw_value(key, value)?;
        *repo.config_snapshot_mut() = config;
        let tree = repo.find_tree(write(&repo, "file")?)?;
        assert_eq!(
            tree.find_entry("file").expect("written").object_id(),
            missing,
            "{key}"
        );
    }
    let err = write(&repo, ".git").unwrap_err();
    assert_eq!(err.to_string(), r#"Invalid filename in tree: ".git""#);
    Ok(())
}
