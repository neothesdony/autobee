use autobees::agent::memory::{Memory, Playbook};
use autobees::agent::playbook_drift;

#[test]
fn an_export_matches_the_active_row_after_activation() {
    let memory = Memory::in_memory().unwrap();
    let body = "## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";
    let dir = tempfile::tempdir().unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 12,
            body: body.to_string(),
            reason: "owner sync".into(),
            created: 0,
            active: true,
        })
        .unwrap();
    let active = memory.current_playbook().unwrap();
    autobees::agent::memory::export_playbook(active.version, &active.body, dir.path()).unwrap();

    let report = playbook_drift::drift_report(&active, dir.path());

    assert!(report.matches);
    assert_eq!(report.version, 12);
    assert_ne!(report.db_sha256, "");
    assert_eq!(
        Some(report.db_sha256.as_str()),
        report.tracked_sha256.as_deref()
    );
}

#[test]
fn drift_reports_body_mismatch_without_writing() {
    let memory = Memory::in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_body = "## edge_thesis\nDB\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";
    std::fs::write(dir.path().join("v7.md"), "different").unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 7,
            body: db_body.into(),
            reason: "test".into(),
            created: 0,
            active: true,
        })
        .unwrap();
    let before = std::fs::read(dir.path().join("v7.md")).unwrap();

    let report = playbook_drift::drift_report(&memory.current_playbook().unwrap(), dir.path());

    assert!(!report.matches);
    assert_eq!(std::fs::read(dir.path().join("v7.md")).unwrap(), before);
}

#[test]
fn missing_tracked_copy_is_mismatch_not_success() {
    let memory = Memory::in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 9,
            body: "## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into(),
            reason: "test".into(),
            created: 0,
            active: true,
        })
        .unwrap();

    let report = playbook_drift::drift_report(&memory.current_playbook().unwrap(), dir.path());

    assert!(!report.matches);
    assert_eq!(report.tracked_sha256, None);
    assert!(report.tracked_error.is_some());
}

#[test]
fn unreadable_tracked_copy_is_mismatch_not_success() {
    let memory = Memory::in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let tracked = dir.path().join("v10.md");
    std::fs::create_dir(&tracked).unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 10,
            body: "## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into(),
            reason: "test".into(),
            created: 0,
            active: true,
        })
        .unwrap();

    let report = playbook_drift::drift_report(&memory.current_playbook().unwrap(), dir.path());

    assert!(!report.matches);
    assert_eq!(report.tracked_sha256, None);
    assert!(report.tracked_error.is_some());
}

#[test]
fn read_active_playbook_does_not_create_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.sqlite");

    assert!(playbook_drift::read_active_playbook(&missing).is_err());
    assert!(!missing.exists());
}

#[test]
fn read_active_playbook_reads_the_active_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.sqlite");
    {
        let memory = autobees::agent::memory::Memory::open(&path).unwrap();
        memory
            .save_playbook_version(&Playbook {
                version: 12,
                body: "## edge_thesis\nActive\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into(),
                reason: "owner sync".into(),
                created: 0,
                active: true,
            })
            .unwrap();
    }

    let active = playbook_drift::read_active_playbook(&path).unwrap();

    assert_eq!(active.version, 12);
    assert!(active.body.contains("Active"));
}
