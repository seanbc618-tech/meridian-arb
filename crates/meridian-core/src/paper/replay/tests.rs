use super::replay;
use crate::paper::{acceptance::fixture, engine::Engine, market::Markets, record::append_frame};
use anyhow::{Context, Result};
use serde_json::Value;
use std::{fs, path::PathBuf};

struct TempDir(PathBuf);
impl TempDir {
    fn new(name: &str) -> Result<Self> {
        let path =
            std::env::temp_dir().join(format!("hl-okx-replay-{name}-{}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove isolated replay test directory");
    }
}

#[test]
fn replay_rejects_truncated_and_blank_trailing_records() -> Result<()> {
    let dir = TempDir::new("truncated")?;
    let input = dir.0.join("snapshots.jsonl");
    let output = dir.0.join("reports");
    let cfg = crate::config::load_config(None)?;
    for tail in ["{\"schema_version\":1", "\n", "  \t\n"] {
        fs::write(&input, [])?;
        append_frame(&input, 60000, &fixture(60000, 100., 100.))?;
        use std::io::Write as _;
        fs::OpenOptions::new()
            .append(true)
            .open(&input)?
            .write_all(tail.as_bytes())?;
        let error = replay(cfg.clone(), &input, &output)
            .err()
            .expect("corrupt recording accepted");
        assert!(format!("{error:#}").contains("market frame line 2"));
        assert!(!output.exists());
    }
    Ok(())
}

#[test]
fn funding_replay_refuses_a_market_with_no_symbol_spec() -> Result<()> {
    let dir = TempDir::new("missing-spec")?;
    let input = dir.0.join("snapshots.jsonl");
    let output = dir.0.join("reports");
    let mut cfg = crate::config::load_config(None)?;
    cfg.strategy = "funding_carry".into();
    cfg.specs.remove("BTC");
    append_frame(&input, 60_000, &fixture(60_000, 100., 100.))?;
    let error = replay(cfg, &input, &output)
        .err()
        .context("replay accepted a market without a symbol spec")?;
    assert!(format!("{error:#}").contains("missing symbol spec for BTC"));
    assert!(!output.exists());
    Ok(())
}

#[test]
fn batch_compares_neutral_strategies_and_tightens_basis_entry() -> Result<()> {
    use crate::paper::replay::replay_batch;
    let dir = TempDir::new("compare")?;
    let input = dir.0.join("frames.jsonl");
    let cfg = crate::config::load_config(None)?;
    for (ts, px) in [(60_000, 99.5), (65_000, 99.5), (70_000, 100.0)] {
        append_frame(&input, ts, &fixture(ts, px, 100.0))?;
    }
    let baseline = replay(cfg.clone(), &input, &dir.0)?;
    let batch = replay_batch(cfg.clone(), &input, &dir.0, true, None)?;
    assert_eq!(
        batch
            .runs
            .iter()
            .map(|r| (
                r.outcome.strategy.as_str(),
                r.outcome.closed_trades,
                r.outcome.net_pnl
            ))
            .collect::<Vec<_>>(),
        vec![
            ("hl_okx_basis", 1, baseline.net_pnl),
            ("funding_carry", 0, Some(0.)),
            ("patient_funding_carry", 0, Some(0.))
        ]
    );
    let json: Value =
        serde_json::from_slice(&fs::read(batch.report_dir.join("replay_l2_compare.json"))?)?;
    assert_eq!(json, serde_json::to_value(&batch)?);
    assert!(
        fs::read_to_string(batch.report_dir.join("replay_l2_compare.md"))?
            .contains("Entry Gate bps")
    );
    let sweep = replay_batch(cfg.clone(), &input, &dir.0, false, Some("60,32,45,32"))?;
    assert_eq!(
        sweep
            .runs
            .iter()
            .map(|r| (
                r.entry_gate_bps,
                r.alt_entry_gate_bps,
                r.outcome.closed_trades
            ))
            .collect::<Vec<_>>(),
        vec![
            (32., Some(40.), 1),
            (45., Some(45.), 1),
            (60., Some(60.), 0)
        ]
    );
    assert_eq!(sweep.runs[0].outcome.net_pnl, baseline.net_pnl);
    let both = replay_batch(cfg, &input, &dir.0, true, Some("32,45"))?;
    assert_eq!(both.runs.len(), 6);
    Ok(())
}

#[test]
fn batch_validates_entire_grid_and_stream_before_creating_reports() -> Result<()> {
    use crate::paper::replay::replay_batch;
    let dir = TempDir::new("grid-invalid")?;
    let input = dir.0.join("frames.jsonl");
    append_frame(&input, 60_000, &fixture(60_000, 100., 100.))?;
    let out = dir.0.join("reports");
    let cfg = crate::config::load_config(None)?;
    for grid in ["20", "32,20", "NaN", "inf", "abc", "", "32,", "32,,36"] {
        assert!(
            replay_batch(cfg.clone(), &input, &out, false, Some(grid)).is_err(),
            "{grid}"
        );
        assert!(!out.exists());
    }
    let mut carry = cfg.clone();
    carry.strategy = "funding_carry".into();
    assert!(replay_batch(carry.clone(), &input, &out, false, Some("25")).is_err());
    carry
        .params_mut("funding_carry")
        .insert("min_cover_bps".into(), serde_json::json!(35.));
    assert!(replay_batch(carry, &input, &out, true, Some("34")).is_err());
    assert!(!out.exists());
    fs::write(&input, "{")?;
    assert!(replay_batch(cfg, &input, &out, true, None).is_err());
    assert!(!out.exists());
    Ok(())
}

#[test]
fn multi_session_confirmation_and_inclusive_slice() -> Result<()> {
    use crate::paper::replay::replay_many;
    let dir = TempDir::new("multi-session")?;
    let inputs = [dir.0.join("a.jsonl"), dir.0.join("b.jsonl")];
    let cfg = crate::config::load_config(None)?;
    for (ts, price, session) in [
        (55_000, 100., 0),
        (60_000, 99.5, 0),
        (65_000, 99.5, 1),
        (70_000, 99.5, 1),
        (75_000, 100., 1),
    ] {
        append_frame(&inputs[session], ts, &fixture(ts, price, 100.))?;
    }
    let boundary = replay_many(cfg.clone(), &inputs, &dir.0, Some(60_000), Some(65_000))?;
    assert_eq!(
        (
            boundary.frames,
            boundary.sessions,
            boundary.open_positions_at_end,
            boundary.net_pnl
        ),
        (2, 2, 0, Some(0.))
    );
    let sliced = replay_many(cfg.clone(), &inputs, &dir.0, Some(65_000), Some(75_000))?;
    let standalone = replay(cfg, &inputs[1], &dir.0)?;
    assert_eq!(
        (
            sliced.frames,
            sliced.start_ts_ms,
            sliced.end_ts_ms,
            sliced.closed_trades
        ),
        (3, 65_000, 75_000, 1)
    );
    assert_eq!(sliced.net_pnl, standalone.net_pnl);
    assert!(sliced.net_pnl.is_some_and(|pnl| pnl != 0.));
    Ok(())
}

#[test]
fn flat_replay_writes_reports() -> Result<()> {
    let dir = TempDir::new("flat")?;
    let input = dir.0.join("frames.jsonl");
    for ts in [60_000, 65_000, 70_000] {
        let markets = if ts == 65_000 {
            Markets::new()
        } else {
            fixture(ts, 100.0, 100.0)
        };
        append_frame(&input, ts, &markets)?;
    }
    let summary = replay(crate::config::load_config(None)?, &input, &dir.0)?;
    assert_eq!(
        (summary.frames, summary.empty_frames, summary.closed_trades),
        (3, 1, 0)
    );
    assert_eq!(summary.max_drawdown_pct, 0.0);
    assert_eq!(summary.net_pnl, Some(0.0));
    assert_eq!(summary.per_coin["BTC"].frames_seen, 2);
    let doc: Value = serde_json::from_slice(&fs::read(summary.report_dir.join("replay_l2.json"))?)?;
    assert_eq!(doc, serde_json::to_value(&summary)?);
    assert!(fs::read_to_string(summary.report_dir.join("replay_l2.md"))?.contains("## Per coin"));
    Ok(())
}

#[test]
fn replay_csv_matches_equity_and_settlement_events() -> Result<()> {
    use crate::paper::replay::{replay_with_options, ReplayOptions};
    let dir = TempDir::new("replay-csv")?;
    let input = dir.0.join("snapshots.jsonl");
    let cfg = crate::config::load_config(None)?;
    let start = 60_000;
    let boundary = crate::timeutil::HOUR_MS;
    let mut engine = Engine::new(cfg.clone(), None, start)?;
    let mut equities = Vec::new();
    for (ts, price) in [
        (start, 99.5),
        (start + 5000, 99.5),
        (boundary, 99.5),
        (boundary + 5000, 100.),
    ] {
        let mut markets = fixture(ts, price, 100.);
        if ts == boundary {
            let market = markets.get_mut("BTC").unwrap();
            market.previous_okx_time = Some(ts);
            market.settled_okx.insert(ts, 0.0001);
            market.settled_hl.insert(ts, 0.0002);
            market.snap.okx_funding_time_ms = Some(ts + 8 * crate::timeutil::HOUR_MS);
        }
        append_frame(&input, ts, &markets)?;
        engine.step(&markets, ts)?;
        equities.push(engine.equity(&markets).unwrap());
    }
    let summary = replay_with_options(
        cfg.clone(),
        std::slice::from_ref(&input),
        &dir.0,
        ReplayOptions {
            export_csv: true,
            ..Default::default()
        },
    )?;
    let equity = fs::read_to_string(summary.equity_csv.as_ref().unwrap())?;
    let rows: Vec<_> = equity.lines().skip(1).collect();
    assert_eq!(rows.len(), summary.frames - summary.empty_frames);
    assert_eq!(
        rows.iter()
            .map(|row| row.split(',').nth(3).unwrap().parse::<f64>().unwrap())
            .collect::<Vec<_>>(),
        equities
    );
    assert_eq!(equities.last().copied(), summary.end_equity);
    let trades = fs::read_to_string(summary.trades_csv.as_ref().unwrap())?;
    let records: Vec<Vec<_>> = trades
        .lines()
        .skip(1)
        .map(|row| row.split(',').collect())
        .collect();
    assert_eq!(
        records.iter().map(|row| row[3]).collect::<Vec<_>>(),
        ["open", "funding_okx", "funding_hl", "close"]
    );
    for (row, event) in records.iter().zip(engine.events.iter().filter(|ev| {
        matches!(
            ev["type"].as_str(),
            Some("open" | "close" | "funding_okx" | "funding_hl")
        )
    })) {
        assert_eq!(row[4], event["coin"]);
        if row[3].starts_with("funding_") {
            assert_eq!(row[11].parse::<f64>()?, event["amount"].as_f64().unwrap());
        }
    }
    assert_eq!(records[0][5], "losh");
    assert_eq!(records[3][5], "losh");
    assert_eq!(
        records[3][10].parse::<f64>()?,
        engine.state.portfolio.spread_pnl
    );
    let charged = records[0][9].parse::<f64>()? + records[3][9].parse::<f64>()?;
    assert_eq!(charged, summary.fees_paid);
    let plain = replay(cfg, &input, &dir.0)?;
    let mut exported = serde_json::to_value(summary)?;
    let mut default = serde_json::to_value(&plain)?;
    for key in ["report_dir", "equity_csv", "trades_csv"] {
        exported.as_object_mut().unwrap().remove(key);
        default.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(exported, default);
    let written: Value =
        serde_json::from_slice(&fs::read(plain.report_dir.join("replay_l2.json"))?)?;
    assert!(written.get("equity_csv").is_none() && written.get("trades_csv").is_none());
    assert_eq!(fs::read_dir(plain.report_dir)?.count(), 2);
    Ok(())
}

#[test]
fn replay_confirms_enters_and_closes_with_engine_accounting() -> Result<()> {
    let dir = TempDir::new("trade")?;
    let input = dir.0.join("frames.jsonl");
    let cfg = crate::config::load_config(None)?;
    let mut direct = Engine::new(cfg.clone(), None, 60_000)?;
    for (ts, price) in [(60_000, 99.5), (65_000, 99.5), (70_000, 100.0)] {
        let markets = fixture(ts, price, 100.0);
        append_frame(&input, ts, &markets)?;
        direct.step(&markets, ts)?;
    }
    let summary = replay(cfg, &input, &dir.0)?;
    let wallet = &direct.state.portfolio;
    assert_eq!(summary.closed_trades, 1);
    assert_eq!(summary.per_coin["BTC"].closed_trades, 1);
    assert_eq!(summary.open_positions_at_end, 0);
    assert!(summary.fees_paid > 0.0);
    assert_eq!(summary.fees_paid, wallet.fees);
    assert_eq!(summary.funding_settled, wallet.funding);
    assert_eq!(
        summary.realized_pnl,
        wallet.spread_pnl + wallet.funding - wallet.fees
    );
    assert!((summary.net_pnl.unwrap() - summary.realized_pnl).abs() < 1e-9);
    assert_eq!(summary.unrealized_pnl, Some(0.0));
    assert!(summary.report_dir.join("replay_l2.md").is_file());
    assert!(summary.report_dir.join("replay_l2.json").is_file());
    Ok(())
}

#[test]
fn replay_rejects_invalid_streams_without_creating_reports() -> Result<()> {
    let dir = TempDir::new("invalid")?;
    let input = dir.0.join("frames.jsonl");
    let reports = dir.0.join("reports");
    let cfg = crate::config::load_config(None)?;
    let valid = r#"{"schema_version":1,"ts_ms":42,"markets":{}}"#;
    for (contents, error) in [
        (String::new(), "0 frames"),
        (format!("{valid}\n{{\n"), "line 2"),
        (
            valid.replace(":1,", ":2,"),
            "unsupported market frame schema_version",
        ),
        (format!("{valid}\n{valid}\n"), "non-increasing timestamp"),
        (
            format!("{valid}\n{}\n", valid.replace(":42,", ":41,")),
            "non-increasing timestamp",
        ),
    ] {
        fs::write(&input, contents)?;
        let result = replay(cfg.clone(), &input, &reports);
        assert!(format!("{:#}", result.err().expect("invalid replay accepted")).contains(error));
        assert!(!reports.exists());
    }
    fs::write(&input, valid)?;
    for name in ["directional_carry", "grid", "cross_venue_basis"] {
        let mut config = cfg.clone();
        config.strategy = name.into();
        assert!(replay(config, &input, &reports).is_err());
        assert!(!reports.exists());
    }
    assert!(replay(cfg, &dir.0.join("missing"), &reports).is_err());
    assert!(!reports.exists());
    Ok(())
}
