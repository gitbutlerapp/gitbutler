use but_db::legacy::{VirtualBranches, legacy_to_snapshot, snapshot_to_legacy};

#[test]
fn reads_and_writes_leave_legacy_toml_alone() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("virtual_branches.toml");
    let mut db = but_db::DbHandle::new_in_directory(tmp.path())?;
    let stale = VirtualBranches {
        last_pushed_base: Some(gix::ObjectId::from_hex(
            b"1111111111111111111111111111111111111111",
        )?),
        ..Default::default()
    };
    std::fs::write(&path, toml::to_string(&stale)?)?;
    assert_eq!(
        snapshot_to_legacy(&db.virtual_branches().get_snapshot()?.unwrap_or_default())?
            .last_pushed_base,
        None,
        "legacy TOML is ignored even when no database state exists"
    );
    let state = VirtualBranches {
        last_pushed_base: Some(gix::ObjectId::from_hex(
            b"2222222222222222222222222222222222222222",
        )?),
        ..Default::default()
    };
    db.virtual_branches_mut()?
        .replace_snapshot(&legacy_to_snapshot(&state)?)?;
    assert_eq!(
        toml::from_str::<VirtualBranches>(&std::fs::read_to_string(&path)?)?,
        stale,
        "database writes leave the old file alone"
    );
    assert_eq!(
        snapshot_to_legacy(&db.virtual_branches().get_snapshot()?.unwrap_or_default())?,
        state,
        "newer TOML cannot overwrite database metadata"
    );
    std::fs::write(&path, "invalid TOML = [")?;
    assert_eq!(
        snapshot_to_legacy(&db.virtual_branches().get_snapshot()?.unwrap_or_default())?,
        state,
        "corrupt TOML cannot affect database metadata"
    );
    std::fs::remove_file(&path)?;
    assert_eq!(
        snapshot_to_legacy(&db.virtual_branches().get_snapshot()?.unwrap_or_default())?,
        state,
        "missing TOML cannot affect database metadata"
    );
    assert!(!path.exists(), "reads leave the old file absent");
    db.virtual_branches_mut()?
        .replace_snapshot(&legacy_to_snapshot(&state)?)?;
    assert!(!path.exists(), "writes leave the old file absent");
    Ok(())
}

#[test]
fn legacy_snapshot_roundtrip_preserves_fields() -> anyhow::Result<()> {
    for name in [
        "virtual-branches-01",
        "non-unique-branches",
        "legacy-change-id",
    ] {
        let source: VirtualBranches = toml::from_str(&std::fs::read_to_string(format!(
            "tests/fixtures/{name}.toml"
        ))?)?;
        let snapshot = legacy_to_snapshot(&source)?;
        assert_eq!(
            snapshot_to_legacy(&snapshot)?,
            source,
            "archived snapshots preserve all legacy fields through the database representation"
        );
    }
    Ok(())
}

#[test]
fn legacy_change_id_deserializes_as_null_sha() -> anyhow::Result<()> {
    let source: VirtualBranches =
        toml::from_str(include_str!("../fixtures/legacy-change-id.toml"))?;
    let stack = source
        .branches
        .values()
        .next()
        .expect("fixture contains one stack");
    assert_eq!(
        stack.heads.len(),
        1,
        "fixture contains one legacy change ID"
    );
    assert!(
        stack.heads[0].head.is_null(),
        "legacy change IDs have no object ID"
    );
    Ok(())
}
