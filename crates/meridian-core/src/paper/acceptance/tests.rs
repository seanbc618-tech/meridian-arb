use super::fixture;
use crate::paper::engine::Engine;
use serde_json::json;

#[test]
fn deterministic_paper_acceptance() {
    let cfg = crate::config::load_config(None).unwrap();
    super::check(&cfg).unwrap();
}
#[test]
fn delayed_settlement_survives_exit_and_restart() {
    let cfg = crate::config::load_config(None).unwrap();
    let boundary = crate::timeutil::HOUR_MS;
    let mut engine = Engine::new(cfg.clone(), None, boundary - 100_000).unwrap();
    for ts in [boundary - 100_000, boundary - 90_000] {
        let mut m = fixture(ts, 99.5, 100.);
        m.get_mut("BTC").unwrap().snap.okx_funding_time_ms = Some(boundary);
        engine.step(&m, ts).unwrap();
    }
    let qty = engine.state.portfolio.positions["BTC"].qty;
    let ts = boundary + 1000;
    let mut m = fixture(ts, 100., 100.);
    m.get_mut("BTC").unwrap().snap.okx_funding_time_ms =
        Some(boundary + 8 * crate::timeutil::HOUR_MS);
    engine.step(&m, ts).unwrap();
    assert!(engine.state.portfolio.positions.is_empty());
    assert_eq!(engine.state.portfolio.funding, 0.);
    let saved = serde_json::to_value(&engine.state).unwrap();
    let mut resumed = Engine::new(cfg, Some(serde_json::from_value(saved).unwrap()), ts).unwrap();
    m.get_mut("BTC")
        .unwrap()
        .settled_okx
        .insert(boundary, 0.0007);
    for t in [ts + 1000, ts + 2000] {
        resumed.step(&m, t).unwrap();
    }
    assert!((resumed.state.portfolio.funding + qty * 100. * 0.0007).abs() < 1e-10);
    assert_eq!(
        resumed
            .events
            .iter()
            .filter(|e| e["type"] == "funding_okx")
            .count(),
        1
    );
}

#[test]
fn okx_boundary_mark_tolerates_modest_host_clock_skew() {
    let cfg = crate::config::load_config(None).unwrap();
    let boundary = crate::timeutil::HOUR_MS;
    let mut engine = Engine::new(cfg, None, boundary - 100_000).unwrap();
    for ts in [boundary - 100_000, boundary - 90_000] {
        let mut m = fixture(ts, 99.5, 100.);
        m.get_mut("BTC").unwrap().snap.okx_funding_time_ms = Some(boundary);
        engine.step(&m, ts).unwrap();
    }
    let qty = engine.state.portfolio.positions["BTC"].qty;
    // Simulate local clock lagging OKX server timestamp by 1.5s.
    let local_now = boundary + 500;
    let mut m = fixture(local_now, 99.5, 100.);
    let btc = m.get_mut("BTC").unwrap();
    btc.okx_mark_ms = Some(boundary + 2_000);
    btc.settled_okx.insert(boundary, 0.0005);
    btc.snap.okx_funding_time_ms = Some(boundary + 8 * crate::timeutil::HOUR_MS);
    engine.step(&m, local_now).unwrap();
    assert!((engine.state.portfolio.funding + qty * 99.5 * 0.0005).abs() < 1e-10);
    assert!(engine
        .events
        .iter()
        .all(|e| e["reason"] != "missing_boundary_mark"));
}

#[test]
fn paper_rejects_directional_and_cross_venue_strategies() {
    let base = crate::config::load_config(None).unwrap();
    for name in [
        "grid",
        "ma_trend",
        "cross_venue_basis",
        "okx_perp_vs_expiry",
    ] {
        let mut cfg = base.clone();
        cfg.strategy = name.into();
        assert!(
            Engine::new(cfg, None, 60_000).is_err(),
            "{name} should be rejected in paper mode"
        );
    }
}

#[test]
fn thin_book_skips_open_instead_of_flattening_one_leg() {
    let mut cfg = crate::config::load_config(None).unwrap();
    cfg.strategy = "confirmed_hl_okx_basis".into();
    let mut engine = Engine::new(cfg, None, 60_000).unwrap();
    // confirmed_hl_okx_basis needs two consecutive bars above threshold; provide thin HL book
    // so opening_qty preview fails to hedge and skips cleanly with zero fees lost.
    for ts in [60_000, 70_000, 80_000] {
        let mut m = fixture(ts, 99.0, 100.);
        m.get_mut("BTC").unwrap().snap.hl_book.bids[0].sz_base = 0.001;
        engine.step(&m, ts).unwrap();
    }
    assert!(engine.state.portfolio.positions.is_empty());
    assert_eq!(engine.state.portfolio.fees, 0.0);
    assert!(engine.events.iter().all(|e| e["type"] != "exec"));
}

#[test]
fn expired_pending_okx_emits_gap_and_clears() {
    let cfg = crate::config::load_config(None).unwrap();
    let boundary = crate::timeutil::HOUR_MS;
    let mut engine = Engine::new(cfg, None, boundary - 100_000).unwrap();
    for ts in [boundary - 100_000, boundary - 90_000] {
        let mut m = fixture(ts, 99.5, 100.);
        m.get_mut("BTC").unwrap().snap.okx_funding_time_ms = Some(boundary);
        engine.step(&m, ts).unwrap();
    }
    let ts = boundary + 1000;
    let mut m = fixture(ts, 100., 100.);
    m.get_mut("BTC").unwrap().snap.okx_funding_time_ms =
        Some(boundary + 8 * crate::timeutil::HOUR_MS);
    engine.step(&m, ts).unwrap();
    assert!(!engine.settlement_coins().is_empty());
    let later = boundary + 8 * crate::timeutil::DAY_MS;
    let m_later = fixture(later, 100., 100.);
    engine.step(&m_later, later).unwrap();
    assert!(engine.settlement_coins().is_empty());
    assert!(engine
        .events
        .iter()
        .any(|e| e["reason"] == "settlement_history_expired"));
}

#[test]
fn delayed_hl_settlement_survives_exit_and_restart() {
    let cfg = crate::config::load_config(None).unwrap();
    let boundary = crate::timeutil::HOUR_MS;
    let mut engine = Engine::new(cfg.clone(), None, boundary - 100_000).unwrap();
    for ts in [boundary - 100_000, boundary - 90_000] {
        let m = fixture(ts, 99.5, 100.);
        engine.step(&m, ts).unwrap();
    }
    let qty = engine.state.portfolio.positions["BTC"].qty;
    // Cross UTC hour boundary with a different predicted HL rate; realized HL rate not published yet.
    let ts = boundary + 1000;
    let mut m = fixture(ts, 100., 100.);
    m.get_mut("BTC").unwrap().snap.hl_funding_hourly = Some(0.009);
    engine.step(&m, ts).unwrap();
    assert!(engine.state.portfolio.positions.is_empty());
    assert_eq!(engine.state.portfolio.funding, 0.);
    assert_eq!(engine.state.pending_hl_len(), 1);
    let saved = serde_json::to_value(&engine.state).unwrap();
    let mut resumed = Engine::new(cfg, Some(serde_json::from_value(saved).unwrap()), ts).unwrap();
    m.get_mut("BTC")
        .unwrap()
        .settled_hl
        .insert(boundary, 0.0004);
    for t in [ts + 1000, ts + 2000] {
        resumed.step(&m, t).unwrap();
    }
    assert!((resumed.state.portfolio.funding - qty * 100. * 0.0004).abs() < 1e-10);
    assert_eq!(resumed.state.pending_hl_len(), 0);
    assert_eq!(
        resumed
            .events
            .iter()
            .filter(|e| e["type"] == "funding_hl")
            .count(),
        1
    );
}

#[test]
fn hard_circuit_logs_pending_close_when_snapshot_missing() {
    let cfg = crate::config::load_config(None).unwrap();
    let mut engine = Engine::new(cfg, None, 60_000).unwrap();
    for ts in [60_000, 70_000] {
        engine.step(&fixture(ts, 99.5, 100.), ts).unwrap();
    }
    assert!(engine.state.portfolio.positions.contains_key("BTC"));
    engine.state.risk.hard_circuit = true;
    engine.state.risk.hard_reason = "test_hard".into();
    // Step with only ETH snapshot (BTC missing) -> should log hard_circuit_pending_close.
    let mut eth_only = fixture(80_000, 100., 100.);
    let mut eth = eth_only.remove("BTC").unwrap();
    eth.snap.coin = "ETH".into();
    eth_only.insert("ETH".into(), eth);
    engine.step(&eth_only, 80_000).unwrap();
    assert!(engine.state.portfolio.positions.contains_key("BTC"));
    assert!(engine
        .events
        .iter()
        .any(|e| e["type"] == "hard_circuit_pending_close" && e["coins"] == json!(["BTC"])));
    // Next step with BTC snapshot present -> closes BTC immediately.
    engine.step(&fixture(90_000, 100., 100.), 90_000).unwrap();
    assert!(engine.state.portfolio.positions.is_empty());
}

mod entry_funding_tests {
    use super::fixture;
    use crate::{signals::evaluate_entry, timeutil::HOUR_MS};
    use anyhow::Result;

    #[test]
    fn entry_counts_only_next_settlements_inside_hold_window() -> Result<()> {
        let mut cfg = crate::config::load_config(None)?;
        let now = HOUR_MS / 2;
        let mut markets = fixture(now, 100., 100.);
        let snap = &mut markets.get_mut("BTC").unwrap().snap;
        snap.hl_funding_hourly = Some(0.003);
        snap.okx_funding_rate = Some(-0.002);
        snap.okx_funding_time_ms = Some(now + HOUR_MS);
        for (hours, expected) in [(0.25, 0.), (0.5, 30.), (1., 50.), (24., 50.)] {
            cfg.risk.max_hold_hours = hours;
            let decision = evaluate_entry(snap, &cfg, now);
            assert!(
                (decision.detail_f64("committed_funding_losh_bps").unwrap() - expected).abs()
                    < 1e-9
            );
            assert_eq!(decision.detail_f64("threshold_bps"), Some(32.));
            assert_eq!(
                decision.action,
                if expected > 32. { "enter_losh" } else { "flat" }
            );
        }
        for timestamp in [None, Some(now - 1), Some(now)] {
            snap.okx_funding_time_ms = timestamp;
            // At exactly now the existing OKX blackout rejects the entry.
            let decision = evaluate_entry(snap, &cfg, now);
            if timestamp == Some(now) {
                assert_eq!(decision.reason, "okx_funding_blackout");
            } else {
                assert_eq!(decision.detail_f64("committed_funding_losh_bps"), Some(30.));
            }
        }
        snap.okx_funding_time_ms = Some(now + HOUR_MS / 4);
        cfg.risk.max_hold_hours = 0.25;
        assert_eq!(
            evaluate_entry(snap, &cfg, now).detail_f64("committed_funding_losh_bps"),
            Some(20.)
        );
        Ok(())
    }

    #[test]
    fn accelerated_okx_interval_blocks_otherwise_valid_entry() -> Result<()> {
        let cfg = crate::config::load_config(None)?;
        let now = HOUR_MS / 2;
        let mut markets = fixture(now, 99.5, 100.);
        let snap = &mut markets.get_mut("BTC").unwrap().snap;
        for interval in [Some(1.), Some(2.), Some(4.), Some(7.99)] {
            snap.okx_interval_hours = interval;
            let decision = evaluate_entry(snap, &cfg, now);
            assert_eq!(decision.action, "reject");
            assert_eq!(decision.reason, "okx_accelerated_funding_interval");
            assert_eq!(decision.detail_f64("okx_interval_hours"), interval);
        }
        for interval in [None, Some(8.)] {
            snap.okx_interval_hours = interval;
            assert_eq!(evaluate_entry(snap, &cfg, now).action, "enter_losh");
        }
        Ok(())
    }
}

mod recording_tests {
    use super::{fixture, Engine};
    use crate::paper::record::{append_frame, read_frames, SCHEMA_VERSION};
    use crate::types::Level;
    use anyhow::Result;
    use std::{
        fs::{self, File},
        io::BufReader,
    };

    #[test]
    fn recorded_book_frames_round_trip_and_drive_identical_engine_steps() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("hl-okx-record-unit-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("snapshots.jsonl");
        let cfg = crate::config::load_config(None)?;
        let mut original = Engine::new(cfg.clone(), None, 60_000)?;
        let mut decoded = Engine::new(cfg, None, 60_000)?;
        let mut originals = Vec::new();
        for ts in [60_000, 65_000] {
            let mut markets = fixture(ts, 99.5, 100.0);
            let market = markets.get_mut("BTC").unwrap();
            market.previous_okx_time = Some(0);
            market.settled_okx.insert(0, -0.00012345678912345678);
            market.settled_hl.insert(0, 0.00003219876543219876);
            market.snap.okx_funding_time_ms = Some(28_800_000);
            market.snap.usdc_usdt_mid = Some(f64::from_bits(1.0f64.to_bits() + 1));
            for book in [&mut market.snap.okx_book, &mut market.snap.hl_book] {
                book.request_sent_ms = Some(ts - 10);
                book.bids.push(Level {
                    px: book.bid().unwrap() - 0.01,
                    sz_base: 0.12345678912345678,
                });
                book.asks.push(Level {
                    px: book.ask().unwrap() + 0.01,
                    sz_base: 0.9876543219876543,
                });
            }
            append_frame(&path, ts, &markets)?;
            originals.push((ts, markets));
        }
        let frames = read_frames(BufReader::new(File::open(&path)?)).collect::<Result<Vec<_>>>()?;
        fs::remove_file(&path)?;
        fs::remove_dir(&dir)?;
        assert_eq!(frames.len(), originals.len());
        for ((ts, markets), frame) in originals.into_iter().zip(frames) {
            assert_eq!(frame.schema_version, SCHEMA_VERSION);
            assert_eq!(frame.ts_ms, ts);
            assert_eq!(
                serde_json::to_vec(&frame.markets)?,
                serde_json::to_vec(&markets)?
            );
            original.step(&markets, ts)?;
            decoded.step(&frame.markets, frame.ts_ms)?;
            assert_eq!(
                serde_json::to_vec(&original.state)?,
                serde_json::to_vec(&decoded.state)?
            );
            assert_eq!(original.events, decoded.events);
            assert_eq!(original.fx.to_bits(), decoded.fx.to_bits());
            assert_eq!(original.signals.len(), decoded.signals.len());
            for ((coin, expected), (other_coin, actual)) in
                original.signals.iter().zip(&decoded.signals)
            {
                assert_eq!(
                    (coin, &expected.action, &expected.reason, &expected.details),
                    (other_coin, &actual.action, &actual.reason, &actual.details)
                );
            }
        }
        assert!(original.state.portfolio.positions.contains_key("BTC"));
        Ok(())
    }

    #[test]
    fn recording_reader_stops_on_bad_json_or_unknown_version() {
        let valid = r#"{"schema_version":1,"ts_ms":42,"markets":{}}"#;
        for (bad, detail) in [
            (
                r#"{"schema_version":2,"ts_ms":42,"markets":{}}"#,
                "unsupported market frame schema_version 2",
            ),
            ("{", "EOF"),
        ] {
            let text = format!("{valid}\n{bad}\n{valid}\n");
            let mut frames = read_frames(text.as_bytes());
            assert!(frames.next().unwrap().is_ok());
            let error = frames.next().unwrap().err().unwrap();
            assert!(error.to_string().contains("line 2"));
            assert!(format!("{error:#}").contains(detail));
            assert!(frames.next().is_none());
        }
    }
}
