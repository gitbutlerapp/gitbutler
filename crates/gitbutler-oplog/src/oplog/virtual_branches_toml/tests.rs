use super::{VirtualBranches, legacy_to_snapshot, snapshot_to_legacy};

#[test]
fn legacy_snapshot_roundtrip_preserves_fields() -> anyhow::Result<()> {
    for name in [
        "virtual-branches-01",
        "non-unique-branches",
        "legacy-change-id",
    ] {
        let source: VirtualBranches = toml::from_str(&std::fs::read_to_string(format!(
            "tests/fixtures/legacy/{name}.toml"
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
    let source: VirtualBranches = toml::from_str(include_str!(
        "../../../tests/fixtures/legacy/legacy-change-id.toml"
    ))?;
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
