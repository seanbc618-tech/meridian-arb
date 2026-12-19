use super::*;

fn route() -> (PaperTarget, PaperLegObservation) {
    (
        PaperTarget {
            canonical_asset: "BTC".into(),
            long_venue: "binance_spot".into(),
            short_venue: "hl_perp".into(),
            target_notional_usd: 20_000.,
        },
        PaperLegObservation {
            canonical_asset: "BTC".into(),
            long_venue: "binance_spot".into(),
            short_venue: "hl_perp".into(),
            ready: true,
            l2_verified: true,
            long_entry_vwap: Some(100.),
            short_entry_vwap: Some(100.),
            long_exit_vwap: Some(100.),
            short_exit_vwap: Some(100.),
            live_exec_spread_bps: Some(0.),
            live_funding_apr_pct: Some(10.),
            long_fee_bps: Some(10.),
            short_fee_bps: Some(5.),
            warnings: vec!["quote_currency_mismatch".into()],
            issues: vec![],
        },
    )
}

#[test]
fn lifecycle_reconciles_spread_funding_and_fees() -> Result<()> {
    let (mut target, mut obs) = route();
    let mut engine = GlobalPaperEngine::new(GlobalPaperConfig::default())?;
    assert_eq!(
        engine.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?[0].kind,
        PaperActionKind::Open
    );
    obs.long_exit_vwap = Some(101.);
    target.target_notional_usd = 10_000.;
    let events = engine.step(900_000, &[target], std::slice::from_ref(&obs))?;
    assert_eq!(events[0].kind, PaperActionKind::FundingAccrual);
    assert_eq!(events[1].kind, PaperActionKind::Reduce);
    assert!((events[1].pnl_usd - 100.).abs() < 1e-9);
    let funding = 20_000. * 0.10 * (900. / 31_536_000.);
    let events = engine.step(3_000_000, &[], &[obs])?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, PaperActionKind::Close);
    let s = engine.state();
    assert!((s.realized_funding_usd - funding).abs() < 1e-9);
    assert!((s.total_fees_usd - 68.).abs() < 1e-9);
    assert!((s.equity_usd - (100_000. + 200. + funding - 68.)).abs() < 1e-9);
    assert!(s.positions.is_empty());
    Ok(())
}

#[test]
fn forced_exits_do_not_reopen_on_the_same_poll() -> Result<()> {
    for reason in ["comparability_hazard", "funding_flip", "position_drawdown"] {
        let (target, mut obs) = route();
        let mut engine = GlobalPaperEngine::new(GlobalPaperConfig::default())?;
        engine.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
        match reason {
            "comparability_hazard" => obs.warnings.push("missing_reference_price".into()),
            "funding_flip" => obs.live_funding_apr_pct = Some(-3.),
            _ => obs.long_exit_vwap = Some(99.),
        }
        let events = engine.step(0, &[target], &[obs])?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, PaperActionKind::Close);
        assert_eq!(events[0].reason, reason);
    }
    Ok(())
}

#[test]
fn default_position_drawdown_closes_on_retracement_from_peak() -> Result<()> {
    let cfg = GlobalPaperConfig {
        max_hold_dd_bps: 250.,
        ..Default::default()
    };
    let json = serde_json::to_string(&cfg)?;
    assert!(!json.contains("position_dd_from_entry"));
    let mut engine = GlobalPaperEngine::new(serde_json::from_str(&json)?)?;
    step_at_price(&mut engine, 0, 100.)?;
    step_at_price(&mut engine, 1, 102.2)?;
    step_at_price(&mut engine, 2, 100.)?;
    assert_eq!(engine.state().positions.len(), 1);
    let events = step_at_price(&mut engine, 3, 99.6)?;
    assert!(events
        .iter()
        .any(|e| e.kind == PaperActionKind::Close && e.reason == "position_drawdown"));
    assert!(engine.state().positions.is_empty());
    Ok(())
}

fn step_at_price(
    engine: &mut GlobalPaperEngine,
    ts_ms: i64,
    price: f64,
) -> Result<Vec<GlobalPaperEvent>> {
    let (target, mut obs) = route();
    obs.long_exit_vwap = Some(price);
    engine.step(ts_ms, &[target], &[obs])
}

#[test]
fn entry_stop_ignores_favorable_spike_and_preserves_peak_telemetry() -> Result<()> {
    let mut engine = GlobalPaperEngine::new(GlobalPaperConfig {
        max_hold_dd_bps: 250.,
        position_dd_from_entry: true,
        ..Default::default()
    })?;
    step_at_price(&mut engine, 0, 100.)?;
    step_at_price(&mut engine, 1, 102.2)?;
    for (ts, price, peak_dd) in [(2, 100., 220.), (3, 99.6, 260.)] {
        let events = step_at_price(&mut engine, ts, price)?;
        assert!(events.iter().all(|e| e.reason != "position_drawdown"));
        let p = &engine.state().positions["BTC|binance_spot|hl_perp"];
        assert!((p.peak_unrealized_pnl_usd - 440.).abs() < 1e-9);
        assert!((p.current_dd_bps - peak_dd).abs() < 1e-9);
        assert_eq!(p.exit_signal_streak, 0);
    }
    Ok(())
}

#[test]
fn entry_stop_confirms_losses_but_hard_circuit_exits_immediately() -> Result<()> {
    let mut engine = GlobalPaperEngine::new(GlobalPaperConfig {
        max_hold_dd_bps: 250.,
        position_dd_from_entry: true,
        min_hold_secs: 60,
        exit_confirm_polls: 2,
        ..Default::default()
    })?;
    step_at_price(&mut engine, 0, 100.)?;
    step_at_price(&mut engine, 59_000, 97.4)?;
    step_at_price(&mut engine, 60_000, 97.4)?;
    assert_eq!(
        engine.state().positions["BTC|binance_spot|hl_perp"].exit_signal_streak,
        1
    );
    let events = step_at_price(&mut engine, 61_000, 97.4)?;
    assert!(events
        .iter()
        .any(|e| e.kind == PaperActionKind::Close && e.reason == "position_drawdown"));
    assert!(engine.state().positions.is_empty());

    step_at_price(&mut engine, 62_000, 100.)?;
    let events = step_at_price(&mut engine, 63_000, 50.)?;
    assert!(engine.state().hard_circuit && engine.state().positions.is_empty());
    assert!(events
        .iter()
        .any(|e| e.kind == PaperActionKind::Close && e.reason == "hard_drawdown"));
    Ok(())
}

#[test]
fn entry_stop_override_changes_replay_and_is_rejected_on_resume() -> Result<()> {
    use std::fs;

    let config = crate::config::load_config(None)?;
    let dir = crate::download::report_directory(&std::env::temp_dir())?;
    let (target, obs) = route();
    let mut row = runtime::Snapshot {
        schema_version: 1,
        ts_ms: 0,
        poll_index: 1,
        orders_submitted: false,
        targets: vec![target],
        observations: vec![obs],
        preflight_errors: vec![],
    };
    let mut bytes = Vec::new();
    for price in [100., 102.2, 99.6] {
        row.observations[0].long_exit_vwap = Some(price);
        runtime::json_line(&row, &mut bytes)?;
        row.poll_index += 1;
        row.ts_ms += 1;
    }
    let source = dir.join("snapshots.jsonl");
    fs::write(&source, bytes)?;
    let baseline = runtime::replay(&config, &source, &dir)?;
    assert!(fs::read_to_string(baseline.join("events.jsonl"))?.contains("position_drawdown"));
    assert!(
        !fs::read_to_string(baseline.join("global_paper_report.md"))?.contains("position_dd_mode")
    );
    let overrides = PaperConfigOverrides {
        position_dd_from_entry: Some(true),
        ..Default::default()
    };
    let replay = runtime::replay_with_overrides(
        &config,
        &baseline.join("snapshots.jsonl"),
        &dir,
        &overrides,
    )?;
    let state: GlobalPaperState = runtime::read_json(&replay.join("state.json"))?;
    assert_eq!(state.positions.len(), 1);
    assert!(fs::read_to_string(replay.join("global_paper_report.md"))?
        .contains("| position_dd_mode | from_entry |"));

    let targets = dir.join("targets.json");
    fs::write(&targets, serde_json::to_vec(&row.targets)?)?;
    let options = runtime::PaperRunOptions {
        config_overrides: overrides,
        ..Default::default()
    };
    let err = runtime::run_live(&config, &targets, None, Some(&baseline), &options).unwrap_err();
    assert!(err
        .to_string()
        .contains("cannot override paper risk parameters"));
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn hard_circuit_remains_sticky_after_midnight_and_restore() -> Result<()> {
    let (target, mut obs) = route();
    let cfg = GlobalPaperConfig::default();
    let mut engine = GlobalPaperEngine::new(cfg.clone())?;
    engine.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
    obs.long_exit_vwap = Some(50.);
    let events = engine.step(1, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
    assert!(events
        .iter()
        .any(|e| e.kind == PaperActionKind::HardCircuit));
    assert!(engine.state().positions.is_empty());
    let image = serde_json::to_vec(engine.state())?;
    let mut restored = GlobalPaperEngine::from_state(cfg, serde_json::from_slice(&image)?)?;
    obs.long_exit_vwap = Some(100.);
    let run = |e: &mut GlobalPaperEngine| {
        e.step(
            86_400_000,
            std::slice::from_ref(&target),
            std::slice::from_ref(&obs),
        )
    };
    assert_eq!(
        serde_json::to_vec(&run(&mut engine)?)?,
        serde_json::to_vec(&run(&mut restored)?)?
    );
    assert_eq!(
        serde_json::to_vec(restored.state())?,
        serde_json::to_vec(engine.state())?
    );
    assert!(restored.state().hard_circuit && restored.state().positions.is_empty());
    Ok(())
}

#[test]
fn invalid_targets_and_restores_are_transactional() -> Result<()> {
    let (mut target, obs) = route();
    let cfg = GlobalPaperConfig::default();
    let mut engine = GlobalPaperEngine::new(cfg.clone())?;
    for asset in ["SKHYNIX", "SKHX", "SKHY"] {
        target.canonical_asset = asset.into();
        assert!(engine
            .step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))
            .is_err());
    }
    target.canonical_asset = "BTC".into();
    target.short_venue = "okx_spot".into();
    assert!(engine.step(0, &[target], &[obs]).is_err());
    assert_eq!(engine.state().poll_count, 0);
    let mut bad = engine.state().clone();
    bad.equity_usd += 1.;
    assert!(GlobalPaperEngine::from_state(cfg, bad).is_err());
    Ok(())
}

#[test]
fn open_state_json_roundtrip_preserves_following_execution() -> Result<()> {
    let (mut target, mut obs) = route();
    let cfg = GlobalPaperConfig::default();
    let mut a = GlobalPaperEngine::new(cfg.clone())?;
    a.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
    obs.long_exit_vwap = Some(100.1);
    a.step(
        10_000,
        std::slice::from_ref(&target),
        std::slice::from_ref(&obs),
    )?;
    let mut b = GlobalPaperEngine::from_state(
        cfg,
        serde_json::from_slice(&serde_json::to_vec(a.state())?)?,
    )?;
    target.target_notional_usd -= 2_345.;
    let step = |e: &mut GlobalPaperEngine| {
        e.step(
            20_000,
            std::slice::from_ref(&target),
            std::slice::from_ref(&obs),
        )
    };
    assert_eq!(
        serde_json::to_vec(&step(&mut a)?)?,
        serde_json::to_vec(&step(&mut b)?)?
    );
    assert_eq!(
        serde_json::to_vec(a.state())?,
        serde_json::to_vec(b.state())?
    );
    Ok(())
}

#[test]
fn exit_confirm_polls_debounces_transient_glitches_but_never_delays_hard_circuit() -> Result<()> {
    let (target, mut obs) = route();
    let cfg = GlobalPaperConfig {
        exit_confirm_polls: 3,
        min_hold_secs: 600,
        ..GlobalPaperConfig::default()
    };
    let mut engine = GlobalPaperEngine::new(cfg)?;
    engine.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;

    // Transient funding flip for 2 polls after min_hold_secs must NOT close.
    obs.live_funding_apr_pct = Some(-5.);
    assert!(engine
        .step(
            600_000,
            std::slice::from_ref(&target),
            std::slice::from_ref(&obs)
        )?
        .iter()
        .all(|e| e.kind != PaperActionKind::Close));
    assert!(engine
        .step(
            660_000,
            std::slice::from_ref(&target),
            std::slice::from_ref(&obs)
        )?
        .iter()
        .all(|e| e.kind != PaperActionKind::Close));
    assert_eq!(engine.state().positions.len(), 1);

    // One healthy poll resets exit_signal_streak back to 0.
    obs.live_funding_apr_pct = Some(8.);
    engine.step(
        720_000,
        std::slice::from_ref(&target),
        std::slice::from_ref(&obs),
    )?;
    assert_eq!(
        engine.state().positions["BTC|binance_spot|hl_perp"].exit_signal_streak,
        0
    );

    // Three consecutive bad polls DO close cleanly.
    obs.live_funding_apr_pct = Some(-5.);
    for t in [780_000, 840_000] {
        engine.step(t, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
        assert_eq!(engine.state().positions.len(), 1);
    }
    let events = engine.step(
        900_000,
        std::slice::from_ref(&target),
        std::slice::from_ref(&obs),
    )?;
    assert!(events
        .iter()
        .any(|e| e.kind == PaperActionKind::Close && e.reason == "funding_flip"));
    assert!(engine.state().positions.is_empty());

    // Hard circuit ALWAYS exits immediately on the first poll despite exit_confirm_polls=3 and min_hold_secs=600.
    obs.live_funding_apr_pct = Some(10.);
    engine.step(
        1_000_000,
        std::slice::from_ref(&target),
        std::slice::from_ref(&obs),
    )?;
    assert_eq!(engine.state().positions.len(), 1);
    obs.long_exit_vwap = Some(50.);
    let events = engine.step(1_001_000, &[target], &[obs])?;
    assert!(events
        .iter()
        .any(|e| e.kind == PaperActionKind::HardCircuit));
    assert!(engine.state().positions.is_empty());
    Ok(())
}

#[test]
fn reentry_cooldown_and_min_hold_prevent_whipsaw_churn() -> Result<()> {
    let (target, mut obs) = route();
    let cfg = GlobalPaperConfig {
        exit_confirm_polls: 1,
        min_hold_secs: 600,
        reentry_cooldown_secs: 300,
        max_hold_dd_bps: 80.,
        ..GlobalPaperConfig::default()
    };
    let mut engine = GlobalPaperEngine::new(cfg)?;
    engine.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;

    // Position drawdown before min_hold_secs is ignored.
    obs.long_exit_vwap = Some(99.0);
    engine.step(
        300_000,
        std::slice::from_ref(&target),
        std::slice::from_ref(&obs),
    )?;
    assert_eq!(engine.state().positions.len(), 1);

    // At min_hold_secs, position drawdown closes and starts 300s cooldown.
    let close_events = engine.step(
        600_000,
        std::slice::from_ref(&target),
        std::slice::from_ref(&obs),
    )?;
    assert!(close_events
        .iter()
        .any(|e| e.kind == PaperActionKind::Close && e.reason == "position_drawdown"));
    assert!(engine.state().positions.is_empty());

    // Even when quote recovers at t=720s (< 600+300=900s), re-entry is blocked by cooldown.
    obs.long_exit_vwap = Some(100.0);
    let blocked = engine.step(
        720_000,
        std::slice::from_ref(&target),
        std::slice::from_ref(&obs),
    )?;
    assert!(blocked
        .iter()
        .any(|e| e.kind == PaperActionKind::Blocked && e.reason == "reentry_cooldown"));
    assert!(engine.state().positions.is_empty());

    // At t=900s, cooldown expires and position re-opens cleanly.
    let reopened = engine.step(900_000, &[target], &[obs])?;
    assert!(reopened.iter().any(|e| e.kind == PaperActionKind::Open));
    assert_eq!(engine.state().positions.len(), 1);
    Ok(())
}

#[test]
fn default_trade_floor_allows_small_trades() -> Result<()> {
    let (mut target, obs) = route();
    let cfg = GlobalPaperConfig::default();
    assert_eq!(cfg.min_trade_notional_usd, 0.);
    let mut engine = GlobalPaperEngine::new(cfg)?;
    for (size, kind, delta) in [
        (100., PaperActionKind::Open, 100.),
        (140., PaperActionKind::Increase, 40.),
        (100., PaperActionKind::Reduce, -40.),
    ] {
        target.target_notional_usd = size;
        let events = engine.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, kind);
        assert_eq!(events[0].notional_delta_usd, delta);
    }
    Ok(())
}

#[test]
fn trade_floor_filters_small_fills_after_exposure_caps_and_allows_equality() -> Result<()> {
    let (mut target, obs) = route();
    let mut engine = GlobalPaperEngine::new(GlobalPaperConfig {
        min_trade_notional_usd: 250.,
        ..GlobalPaperConfig::default()
    })?;
    for (size, expected) in [
        (100., None),
        (250., Some(PaperActionKind::Open)),
        (290., None),
        (210., None),
        (500., Some(PaperActionKind::Increase)),
        (250., Some(PaperActionKind::Reduce)),
        (24_960., Some(PaperActionKind::Increase)),
        (30_000., None), // Only $40 left under the $25k cap.
    ] {
        let before = serde_json::to_vec(&engine.state().positions)?;
        let fees = engine.state().total_fees_usd;
        target.target_notional_usd = size;
        let events = engine.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
        if let Some(kind) = expected {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].kind, kind);
            assert_eq!(
                engine.state().positions["BTC|binance_spot|hl_perp"].notional_usd,
                size
            );
        } else {
            assert!(events.is_empty());
            assert_eq!(before, serde_json::to_vec(&engine.state().positions)?);
            assert_eq!(fees, engine.state().total_fees_usd);
        }
    }
    Ok(())
}

#[test]
fn trade_floor_never_blocks_full_exits() -> Result<()> {
    let (mut target, obs) = route();
    target.target_notional_usd = 2_000.;
    let mut cfg = GlobalPaperConfig {
        capital_usd: 10_000.,
        ..GlobalPaperConfig::default()
    };
    let mut opened = GlobalPaperEngine::new(cfg.clone())?;
    opened.step(0, std::slice::from_ref(&target), std::slice::from_ref(&obs))?;
    cfg.min_trade_notional_usd = 5_000.;
    for (signal, reason) in [
        ("target_removed", "target_reduction"),
        ("target_zero", "target_reduction"),
        ("funding_flip", "funding_flip"),
        ("soft_circuit", "position_drawdown"),
        ("hard_circuit", "hard_drawdown"),
        ("comparability_hazard", "comparability_hazard"),
    ] {
        let mut engine = GlobalPaperEngine::from_state(cfg.clone(), opened.state().clone())?;
        let mut targets = vec![target.clone()];
        let mut o = obs.clone();
        match signal {
            "target_removed" => targets.clear(),
            "target_zero" => targets[0].target_notional_usd = 0.,
            "funding_flip" => o.live_funding_apr_pct = Some(-3.),
            "soft_circuit" => o.long_exit_vwap = Some(70.),
            "hard_circuit" => o.long_exit_vwap = Some(50.),
            _ => o.warnings.push("missing_reference_price".into()),
        }
        let events = engine.step(1, &targets, &[o])?;
        assert!(
            events.iter().any(|e| e.kind == PaperActionKind::Close
                && e.reason == reason
                && e.notional_delta_usd == -2_000.),
            "{signal}"
        );
        assert!(engine.state().positions.is_empty());
        assert_eq!(engine.state().hard_circuit, signal == "hard_circuit");
    }
    Ok(())
}

#[test]
fn replay_trade_floor_overrides_saved_config_and_can_be_disabled() -> Result<()> {
    use std::fs;

    let config = crate::config::load_config(None)?;
    let dir = crate::download::report_directory(&std::env::temp_dir())?;
    let (mut target, obs) = route();
    target.target_notional_usd = 100.;
    let snapshot = runtime::Snapshot {
        schema_version: 1,
        ts_ms: 0,
        poll_index: 1,
        orders_submitted: false,
        targets: vec![target],
        observations: vec![obs],
        preflight_errors: vec![],
    };
    let source = dir.join("snapshots.jsonl");
    fs::write(&source, serde_json::to_vec(&snapshot)?)?;
    let baseline = runtime::replay(&config, &source, &dir)?;
    let replay = |input: &std::path::Path, floor| {
        let overrides = GlobalPaperReplayOverrides {
            min_trade_notional_usd: Some(floor),
            ..Default::default()
        };
        assert!(!overrides.is_empty());
        runtime::replay_with_overrides(&config, &input.join("snapshots.jsonl"), &dir, &overrides)
    };
    let filtered = replay(&baseline, 250.)?;
    assert!(fs::read(filtered.join("events.jsonl"))?.is_empty());
    let md = fs::read_to_string(filtered.join("global_paper_report.md"))?;
    assert!(md.contains("| min_trade_notional_usd | 250 |"));
    let disabled = replay(&filtered, 0.)?;
    assert!(!fs::read(baseline.join("events.jsonl"))?.is_empty());
    for file in [
        "state.json",
        "events.jsonl",
        "stop_summary.json",
        "config.json",
    ] {
        assert_eq!(
            fs::read(baseline.join(file))?,
            fs::read(disabled.join(file))?
        );
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn invalid_trade_floors_are_rejected() {
    for floor in [-1., f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let cfg = GlobalPaperConfig {
            min_trade_notional_usd: floor,
            ..GlobalPaperConfig::default()
        };
        assert!(cfg.validate().is_err());
    }
}
