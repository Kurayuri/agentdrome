use super::*;

fn build() -> Build {
    Build {
        id: "base".into(),
        version: "0.3.1".into(),
        sha256: "a".repeat(64),
        platform: "linux-x86_64".into(),
        manager: 1,
        data: 1,
    }
}

fn fixture() -> Result<(tempfile::TempDir, Deployment, Engine)> {
    let home = tempfile::tempdir()?;
    agentdrome_core::private_dir(&home.path().join("supervisor"))?;
    let deployment = Deployment {
        home: home.path().into(),
        web: None,
        peers: None,
        port: 7840,
        background: false,
    };
    let engine = Engine::open(&deployment)?;
    Ok((home, deployment, engine))
}

fn fill(engine: &mut Engine) {
    for n in 1..=HISTORY {
        let id = Uuid::from_u128(n as u128);
        engine.state.history.push_back(Record {
            maintenance: false,
            id,
            node: "device".into(),
            at: now(),
            change: Change::Backup {},
            from: build(),
            to: build(),
            phase: Phase::Healthy,
            backup: Some(Backup {
                id,
                bytes: n as u64 * 4096,
                files: n as u64,
                sha256: "b".repeat(64),
            }),
        });
    }
}

fn accept(engine: &mut Engine, change: Change, maintenance: bool) -> Result<Uuid> {
    let snapshot = match change {
        Change::Verify { archive } | Change::Restore { archive } => {
            Some((build(), engine.find_archive(archive)?.clone()))
        }
        _ => None,
    };
    let id = Uuid::new_v4();
    let plan = Plan {
        maintenance,
        snapshot,
        from: build(),
        to: build(),
        change,
        key_id: "signed".into(),
        node: "device".into(),
        free: u64::MAX,
        required: 0,
        guard: "checked".into(),
    };
    engine.accept(
        id,
        plan,
        Health {
            node: "device".into(),
            maintenance,
            version: build().version,
            enabled: Default::default(),
            healthy: true,
        },
    )?;
    Ok(id)
}

#[test]
fn failed_or_interrupted_rollback_returns_to_its_original_mode() -> Result<()> {
    for phase in [Phase::Preparing, Phase::Probe, Phase::Starting] {
        for (maintenance, restart) in [(false, false), (false, true), (true, false), (true, true)] {
            let (_home, deployment, mut engine) = fixture()?;
            accept(&mut engine, Change::Rollback {}, maintenance)?;
            engine.mark(phase)?;
            assert_eq!(
                engine.rollback_paused(),
                (maintenance && phase != Phase::Preparing).then_some(false)
            );
            // Whether the live manager observes a failure or a new manager
            // finds the interrupted journal, it must choose the same mode.
            if restart {
                drop(engine);
                engine = Engine::open(&deployment)?;
            } else {
                assert!(engine.revert()?);
            }
            assert_eq!(engine.state.phase(), Some(Phase::Reverting));
            assert_eq!(engine.rollback_paused(), maintenance.then_some(true));
            engine.complete()?;
            assert_eq!(engine.state.phase(), Some(Phase::Recovered));
            // A later explicit service start must remain possible.
            assert_eq!(engine.rollback_paused(), None);
        }
    }
    Ok(())
}

#[test]
fn full_history_rotates_only_the_oldest_unrelated_entry() -> Result<()> {
    for installed in [false, true] {
        let (_home, _deployment, mut engine) = fixture()?;
        fill(&mut engine);
        if installed {
            engine.state.installation = Some(engine.state.history[HISTORY - 1].id);
        }
        let evicted = engine.state.history[HISTORY - 1 - usize::from(installed)].id;
        accept(&mut engine, Change::Backup {}, false)?;
        assert_eq!(engine.state.history.len(), HISTORY);
        assert!(engine.find_archive(evicted).is_err());
        if let Some(id) = engine.state.installation {
            engine.find_archive(id)?;
        }
    }
    Ok(())
}

#[test]
fn selected_archive_and_installation_survive_rotation_and_restart() -> Result<()> {
    // Oldest source without an active installation, pinned IDs in either
    // order, or a single record serving as both installation and source.
    let last = HISTORY - 1;
    for (source, installed, evicted) in [
        (last, None, last - 1),
        (last, Some(last - 1), last - 2),
        (last - 1, Some(last), last - 2),
        (last, Some(last), last - 1),
    ] {
        let (_home, deployment, mut engine) = fixture()?;
        fill(&mut engine);
        let archive = engine.state.history[source].id;
        let saved = engine.find_archive(archive)?.clone();
        let proof = installed.map(|i| engine.state.history[i].id);
        engine.state.installation = proof;
        let old = engine.state.history[evicted].id;
        let op = accept(&mut engine, Change::Verify { archive }, false)?;
        assert_eq!(engine.find_archive(archive)?, &saved);
        assert!(engine.find_archive(old).is_err());
        drop(engine);
        let mut restarted = Engine::open(&deployment)?;
        assert_eq!(restarted.state.history[0].id, op);
        assert_eq!(restarted.state.phase(), Some(Phase::Interrupted));
        assert_eq!(restarted.state.installation, proof);
        assert_eq!(restarted.find_archive(archive)?, &saved);
        // No automatic replay. A fresh approval can still restore the same
        // backup after the interruption, even with a full history again.
        let restore = accept(&mut restarted, Change::Restore { archive }, false)?;
        restarted.begin(restore)?;
        assert_eq!(restarted.state.history.len(), HISTORY);
        assert_eq!(restarted.find_archive(archive)?, &saved);
        if let Some(id) = proof {
            restarted.find_archive(id)?;
        }
    }
    Ok(())
}

#[test]
fn verification_and_restore_use_the_selected_operation_size() -> Result<()> {
    let (home, _deployment, mut engine) = fixture()?;
    fill(&mut engine);
    let saved = engine.state.history[0].backup.as_mut().unwrap();
    saved.bytes = 1 << 30;
    saved.files = 3;
    let archive = saved.id;
    let action = Change::Restore { archive };
    let needed = engine.required(&action)?;
    assert_eq!(needed, (1 << 30) + 3 * 8192 + (32 << 20));
    assert_eq!(
        restore_space(engine.find_archive(archive)?, 7)?,
        needed + 7 * 8192
    );
    assert!(engine.required(&Change::Backup {})? < needed);
    std::fs::File::create(home.path().join("large"))?.set_len(2 << 30)?;
    assert!(engine.required(&Change::Backup {})? > needed);
    assert_eq!(engine.required(&action)?, needed);
    assert_eq!(engine.required(&Change::Verify { archive })?, 0);
    assert!(
        engine
            .required(&Change::Restore {
                archive: Uuid::new_v4()
            })
            .is_err()
    );
    let mut invalid = engine.find_archive(archive)?.clone();
    assert!(restore_space(&invalid, u64::MAX).is_err());
    invalid.files = u64::MAX;
    assert!(restore_space(&invalid, 0).is_err());
    invalid.files = 0;
    invalid.bytes = u64::MAX;
    assert!(restore_space(&invalid, 0).is_err());
    Ok(())
}
