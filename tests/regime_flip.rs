use autobees::agent::memory::{Memory, Playbook};
use autobees::agent::regime::{Regime, RegimeDwell, try_regime_flip};

fn v40_body() -> String {
    "---\nselection.volume_bars: 10\nselection.volume_ratio: 1.5\nregime: bull\n---\n## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx"
        .to_string()
}

fn v41_body() -> String {
    "---\nselection.volume_bars: 10\nselection.volume_ratio: 1.5\nrisk.leverage: 3.0\nrisk.target_r: 4.0\nregime: bear\n---\n## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx"
        .to_string()
}

fn seed_memory(dir: &tempfile::TempDir) -> Memory {
    let db_path = dir.path().to_path_buf().join("regime_flip_test.sqlite");
    let memory = Memory::open(&db_path).unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 40,
            body: v40_body(),
            reason: "active".to_string(),
            created: 1,
            active: true,
        })
        .unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 41,
            body: v41_body(),
            reason: "candidate".to_string(),
            created: 2,
            active: false,
        })
        .unwrap();
    memory
}

#[test]
fn flip_activates_bear_body_when_dwell_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let memory = seed_memory(&dir);

    let active = memory.current_playbook().unwrap();
    assert_eq!(active.version, 40);

    let mut dwell = RegimeDwell::new(Regime::Bear, 0);
    // Confirm dwell: 24h sustained bear vote
    dwell.update(Regime::Bear, 24 * 3_600_000);

    let version =
        try_regime_flip(&memory, &mut dwell, 24 * 3_600_000, Regime::Bear, &active).unwrap();

    assert_eq!(version, Some(41));
    let active_after = memory.current_playbook().unwrap();
    assert_eq!(active_after.version, 41);
}

#[test]
fn flip_no_op_when_dwell_not_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let memory = seed_memory(&dir);

    let active = memory.current_playbook().unwrap();
    let mut dwell = RegimeDwell::new(Regime::Bear, 0);
    // Only 12h elapsed — dwell not confirmed
    let version =
        try_regime_flip(&memory, &mut dwell, 12 * 3_600_000, Regime::Bear, &active).unwrap();

    assert_eq!(version, None);
    let active_after = memory.current_playbook().unwrap();
    assert_eq!(active_after.version, 40);
}

#[test]
fn flip_no_op_when_no_eligible_bear_body() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::open(&dir.path().join("regime_flip_test.sqlite")).unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 40,
            body: v40_body(),
            reason: "active".to_string(),
            created: 1,
            active: true,
        })
        .unwrap();
    // No v41 bear body stored

    let active = memory.current_playbook().unwrap();
    let mut dwell = RegimeDwell::new(Regime::Bear, 0);
    dwell.update(Regime::Bear, 24 * 3_600_000);

    let version =
        try_regime_flip(&memory, &mut dwell, 24 * 3_600_000, Regime::Bear, &active).unwrap();

    assert_eq!(version, None);
    let active_after = memory.current_playbook().unwrap();
    assert_eq!(active_after.version, 40);
}

#[test]
fn flip_no_op_when_candidate_fails_envelope_guard() {
    // v41 declares 10x leverage — outside the ×2.0 band of v40's 3x.
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::open(&dir.path().join("regime_flip_test.sqlite")).unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 40,
            body: v40_body(),
            reason: "active".to_string(),
            created: 1,
            active: true,
        })
        .unwrap();
    let v41_overlev = v41_body().replace("risk.leverage: 3.0", "risk.leverage: 10.0");
    memory
        .save_playbook_version(&Playbook {
            version: 41,
            body: v41_overlev,
            reason: "candidate".to_string(),
            created: 2,
            active: false,
        })
        .unwrap();

    let active = memory.current_playbook().unwrap();
    let mut dwell = RegimeDwell::new(Regime::Bear, 0);
    dwell.update(Regime::Bear, 24 * 3_600_000);

    let version =
        try_regime_flip(&memory, &mut dwell, 24 * 3_600_000, Regime::Bear, &active).unwrap();

    assert_eq!(version, None);
    let active_after = memory.current_playbook().unwrap();
    assert_eq!(active_after.version, 40);
}
