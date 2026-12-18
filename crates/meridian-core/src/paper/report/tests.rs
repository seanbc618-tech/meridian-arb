use super::*;
use crate::timeutil::bjt_full;
use serde_json::Value;

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Result<Self> {
        let path =
            std::env::temp_dir().join(format!("hl-paper-report-{name}-{}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove isolated report test directory");
    }
}

const EVENTS: &str = concat!(
    "{\"type\":\"paper_start\",\"ts_ms\":1000,\"strategy\":\"hl_okx_basis\",\"wall_clock\":true,\"record_books\":true,\"duration_seconds\":4,\"interval_seconds\":2}\n",
    "{\"type\":\"poll_start\",\"ts_ms\":1000}\n",
    "{\"type\":\"poll_end\",\"ts_ms\":2000,\"errors\":2,\"fetch_ms\":100,\"elapsed_ms\":120}\n",
    "{\"type\":\"poll_start\",\"ts_ms\":3000}\n",
    "{\"type\":\"poll_empty\",\"ts_ms\":3500}\n",
    "{\"type\":\"poll_end\",\"ts_ms\":4000,\"errors\":0,\"fetch_ms\":300,\"elapsed_ms\":320}\n",
    "{\"type\":\"open\",\"ts_ms\":4000}\n",
    "{\"type\":\"close\",\"ts_ms\":4000}\n",
    "{\"type\":\"funding_okx\",\"ts_ms\":4000}\n",
    "{\"type\":\"funding_hl\",\"ts_ms\":4000}\n",
    "{\"type\":\"funding_gap\",\"ts_ms\":4000}\n",
    "{\"type\":\"paper_stop\",\"ts_ms\":5000}\n",
);
const EQUITY: &str = concat!(
    "ts_ms,equity,fees,funding,spread_pnl,unrealized,usdc_usdt,n_positions,soft_circuit,hard_circuit,okx_usdt,hl_usdc\n",
    "2000,100,0,0,0,0,1,0,false,false,50,50\n",
    "3000,90,1,1,0,-10,1.001,1,true,false,50,50\n",
    "4000,105,2,3,4,0,0.999,0,true,false,55,50\n",
);
const SIGNALS: &str = concat!(
    "ts_ms,coin,action,reason,exec_losh_bps,exec_lhso_bps,edge_losh_bps,edge_lhso_bps,threshold_bps,details_json\r\n",
    "2000,BTC,flat,below,1,2,25,-2,32,\"{\"\"note\"\":\"\"a,b\"\",\"\"n\"\":1}\"\r\n",
    "3000,BTC,enter_losh,edge,3,1,32,20,32,\"{\r\n\"\"n\"\":2}\"\r\n",
);
fn sample(dir: &Path) -> Result<()> {
    for (name, contents) in [
        ("events.jsonl", EVENTS),
        ("equity.csv", EQUITY),
        ("signals.csv", SIGNALS),
    ] {
        fs::write(dir.join(name), contents)?;
    }
    Ok(())
}

#[test]
fn anomaly_poll_order_gaps_and_error_hours() -> Result<()> {
    use serde_json::json;

    let dir = Temp::new("anomaly-polls")?;
    sample(&dir.0)?;
    let mut events = Vec::new();
    for (ts, fetch, elapsed, errors) in [
        (1000, 90, 100, 0),
        (2000, 90, 120, 2),
        (3000, 90, 120, 0),
        (4000, 50, 500, 0),
        (5000, 100, 110, 0),
        (6000, 95, 100, 0),
        (7000, 20, 100, 0),
        (3_600_000, 10, 20, 2),
        (7_193_000, 10, 20, 3),
    ] {
        events.push(json!({"type":"poll_end","ts_ms":ts,"fetch_ms":fetch,"elapsed_ms":elapsed,"errors":errors}).to_string());
    }
    for ts in [3_600_001, 10_800_000] {
        events.push(json!({"type":"poll_empty","ts_ms":ts}).to_string());
    }
    let path = dir.0.join("events.jsonl");
    fs::write(&path, events.join("\n"))?;
    let report = parse_run(&dir.0)?;
    let anomalies = &report.anomalies;
    let order: Vec<_> = anomalies.slowest_polls.iter().map(|p| p.ts_ms).collect();
    assert_eq!(order, [5000, 6000, 2000, 3000, 1000]);
    let gap = anomalies.longest_poll_gap.as_ref().unwrap();
    assert_eq!(
        (gap.start_ts_ms, gap.end_ts_ms, gap.gap_seconds),
        (7000, 3_600_000, 3593.0)
    );
    assert_eq!(gap.start_bjt, bjt_full(7000));
    assert_eq!(gap.end_bjt, bjt_full(3_600_000));
    let hours: Vec<_> = anomalies
        .top_error_hours
        .iter()
        .map(|h| (h.utc_hour.as_str(), h.fetch_errors, h.poll_empty))
        .collect();
    assert_eq!(
        hours,
        [
            ("1970-01-01 01:00 UTC", 5, 1),
            ("1970-01-01 00:00 UTC", 2, 0),
            ("1970-01-01 03:00 UTC", 0, 1),
        ]
    );
    let markdown = report.markdown();
    for text in [
        "## Anomalies",
        "3593.00 s",
        "### Slowest polls",
        "### Top error or empty hours",
    ] {
        assert!(markdown.contains(text));
    }
    fs::write(&path, &events[0])?;
    assert!(parse_run(&dir.0)?.anomalies.longest_poll_gap.is_none());
    fs::write(&path, format!("{}\n{{\"type\":\"heartbeat\",\"ts_ms\":1000}}\n{{\"type\":\"heartbeat\",\"ts_ms\":3500}}", events[0]))?;
    assert_eq!(
        parse_run(&dir.0)?
            .anomalies
            .longest_poll_gap
            .unwrap()
            .gap_seconds,
        2.5
    );
    Ok(())
}

#[test]
fn drawdown_episode_recovery_and_equal_troughs() -> Result<()> {
    let dir = Temp::new("anomaly-equity")?;
    sample(&dir.0)?;
    let path = dir.0.join("equity.csv");
    for (values, recovered) in [
        (&[100, 110, 90, 90, 109, 110, 120][..], Some(6000)),
        (&[100, 110, 90, 90, 109][..], None),
        (&[100, 110, 120][..], None),
    ] {
        let mut csv = format!("{}\n", EQUITY.lines().next().unwrap());
        for (index, value) in values.iter().enumerate() {
            writeln!(
                csv,
                "{},{value},0,0,0,0,1,0,false,false,50,50",
                (index + 1) * 1000
            )?;
        }
        fs::write(&path, csv)?;
        let run = parse_run(&dir.0)?;
        if values.len() == 3 {
            assert!(run.anomalies.max_drawdown_episode.is_none());
            assert!(run.markdown().contains("None (0% drawdown)"));
            continue;
        }
        if recovered.is_none() {
            assert!(run.markdown().contains("unrecovered"));
        }
        let episode = run.anomalies.max_drawdown_episode.unwrap();
        assert_eq!((episode.peak_ts_ms, episode.peak_equity), (2000, 110.0));
        assert_eq!((episode.trough_ts_ms, episode.trough_equity), (3000, 90.0));
        assert_eq!(episode.drawdown_pct, (110.0 - 90.0) / 110.0 * 100.0);
        assert_eq!(episode.recovered_ts_ms, recovered);
        assert_eq!(episode.recovered_bjt, recovered.map(bjt_full));
    }
    Ok(())
}

#[test]
fn hourly_diagnostics_and_comparison() -> Result<()> {
    let dir = Temp::new("hourly")?;
    let other = Temp::new("other")?;
    sample(&dir.0)?;
    fs::write(
        dir.0.join("events.jsonl"),
        format!(
            "{EVENTS}{{\"type\":\"poll_end\",\"ts_ms\":3600000,\"errors\":4,\"fetch_ms\":40}}\n"
        ),
    )?;
    fs::write(dir.0.join("signals.csv"),format!("{SIGNALS}3600000,ETH,reject,stale,1,2,7,9,32,{{}}\r\n3600001,BTC,reject,stale,1,2,5,8,32,{{}}\r\n3600002,SOL,reject,depth,1,2,5,6,32,{{}}\r\n"))?;
    let output = dir.0.join("compare");
    let inputs = [dir.0.clone(), other.0.clone()];
    assert!(compare_runs(&inputs, &output).is_err());
    assert!(!output.exists());
    sample(&other.0)?;
    let comparison = compare_runs(&inputs, &output)?;
    let hours = &comparison.runs[0].hourly;
    assert_eq!(hours.len(), 2);
    assert_eq!(
        (
            hours[0].poll_ends,
            hours[0].poll_empty,
            hours[0].fetch_ms_p95
        ),
        (2, 1, Some(290.))
    );
    let second = &hours[1];
    assert_eq!(second.hour_start_ts_ms, 3600000);
    assert_eq!(second.utc_hour, "1970-01-01 01:00 UTC");
    assert_eq!(second.bjt_hour, "1970-01-01 09:00");
    assert_eq!(
        (second.poll_ends, second.fetch_errors, second.fetch_ms_p95),
        (1, 4, Some(40.))
    );
    assert_eq!(
        (
            second.signal_rows,
            second.reject_rows,
            second.top_reject_reason.as_deref()
        ),
        (3, 3, Some("stale"))
    );
    assert_eq!(
        (second.best_edge_coin.as_deref(), second.best_edge_bps),
        (Some("ETH"), Some(9.))
    );
    let json: Value = serde_json::from_slice(&fs::read(
        comparison.report_dir.join("paper_report_compare.json"),
    )?)?;
    assert_eq!(json, serde_json::to_value(&comparison)?);
    assert!(
        fs::read_to_string(comparison.report_dir.join("paper_report_compare.md"))?
            .contains("Fetch p95 ms")
    );
    Ok(())
}

#[test]
fn stop_reason_supports_enriched_and_legacy_events() -> Result<()> {
    let dir = Temp::new("stop-reason")?;
    sample(&dir.0)?;
    let legacy = parse_run(&dir.0)?;
    assert_eq!(legacy.stop_reason, None);
    assert!(legacy.markdown().contains("| Stop reason | — |"));
    let events = dir.0.join("events.jsonl");
    let log = fs::read_to_string(&events)?.replace(
        r#""type":"paper_stop","ts_ms":5000"#,
        r#""type":"paper_stop","ts_ms":5000,"reason":"signal""#,
    );
    fs::write(events, log)?;
    let enriched = parse_run(&dir.0)?;
    assert_eq!(enriched.stop_reason.as_deref(), Some("signal"));
    assert!(enriched.markdown().contains("| Stop reason | signal |"));
    Ok(())
}

#[test]
fn summarize_kpis_and_rfc4180_signals() -> Result<()> {
    let dir = Temp::new("valid")?;
    sample(&dir.0)?;
    let cfg = crate::config::load_config(None)?;
    let engine = super::super::engine::Engine::new(cfg, None, 1000)?;
    let mut state = engine.state;
    state.portfolio.fees = 2.5;
    state.risk.hard_circuit = true;
    fs::write(dir.0.join("state.json"), serde_json::to_vec(&state)?)?;
    fs::write(dir.0.join("paper.lock"), "test")?;
    let report = summarize_run(&dir.0, &dir.0.join("reports"))?;
    assert!(report.clean_stop && report.state_present && report.lock_file_present);
    assert_eq!(
        (report.start_ts_ms, report.end_ts_ms, report.elapsed_seconds),
        (1000, 5000, 4.)
    );
    assert_eq!(
        (
            report.poll_starts,
            report.poll_ends,
            report.poll_empty_count,
            report.total_fetch_errors
        ),
        (2, 2, 1, 2)
    );
    assert_eq!(
        (
            report.fetch_ms.min,
            report.fetch_ms.p50,
            report.fetch_ms.p95,
            report.fetch_ms.max,
            report.fetch_ms.mean
        ),
        (Some(100.), Some(200.), Some(290.), Some(300.), Some(200.))
    );
    assert_eq!(report.elapsed_ms.p95, Some(310.));
    assert_eq!(report.poll_gap_seconds.p95, Some(2.));
    assert_eq!(
        (
            report.open_count,
            report.close_count,
            report.funding_okx_count,
            report.funding_hl_count,
            report.funding_gap_count
        ),
        (1, 1, 1, 1, 1)
    );
    let equity = &report.equity;
    assert_eq!(
        (
            equity.equity_rows,
            equity.start_equity,
            equity.end_equity,
            equity.min_equity,
            equity.max_equity
        ),
        (3, Some(100.), Some(105.), Some(90.), Some(105.))
    );
    assert_eq!(
        (
            equity.net_pnl,
            equity.return_pct,
            equity.max_drawdown_pct,
            equity.fees_paid
        ),
        (Some(5.), Some(5.), Some(10.), Some(2.5))
    );
    assert_eq!(
        (equity.fx_min, equity.fx_max, equity.end_unrealized),
        (Some(0.999), Some(1.001), Some(0.))
    );
    assert!(equity.soft_circuit_triggered && equity.hard_circuit_triggered);
    assert_eq!(equity.unresolved_exposure, Some(false));
    assert_eq!(report.signals.signal_rows, 2);
    let btc = &report.signals.per_coin["BTC"];
    assert_eq!(
        (
            btc.rows,
            btc.above_threshold_count,
            btc.best_edge_bps,
            btc.max_edge_lhso_bps,
            btc.max_exec_losh_bps,
            btc.threshold_bps_max
        ),
        (2, 1, Some(32.), Some(20.), Some(3.), Some(32.))
    );
    assert_eq!(btc.reason_counts["below"], 1);
    let json: Value =
        serde_json::from_slice(&fs::read(report.report_dir.join("paper_report.json"))?)?;
    assert_eq!(json, serde_json::to_value(&report)?);
    assert!(
        fs::read_to_string(report.report_dir.join("paper_report.md"))?.contains("## Poll health")
    );
    Ok(())
}

#[test]
fn fail_closed_before_creating_output() -> Result<()> {
    let dir = Temp::new("invalid")?;
    let output = dir.0.join("reports");
    assert!(summarize_run(&dir.0.join("missing"), &output).is_err());
    assert!(summarize_run(&dir.0, &output).is_err());
    sample(&dir.0)?;
    for name in ["events.jsonl", "equity.csv", "signals.csv"] {
        fs::remove_file(dir.0.join(name))?;
        assert!(summarize_run(&dir.0, &output).is_err());
        assert!(!output.exists());
        sample(&dir.0)?;
    }
    for (name, body, error) in [
        ("events.jsonl", "", "empty"),
        (
            "events.jsonl",
            "{\"type\":\"start\",\"ts_ms\":1}\n{",
            "line 2",
        ),
        ("equity.csv", "ts_ms,equity\n", "missing header"),
        (
            "equity.csv",
            &format!("{EQUITY}5000,1\n"),
            "incorrect CSV column count",
        ),
        (
            "signals.csv",
            &format!("{SIGNALS}5000,BTC,flat,below,1,2,3,4,32,\""),
            "unterminated",
        ),
        ("state.json", "{", "invalid state.json"),
    ] {
        fs::write(dir.0.join(name), body)?;
        let err = summarize_run(&dir.0, &output)
            .err()
            .expect("corrupt run accepted");
        assert!(format!("{err:#}").contains(error), "{err:#}");
        assert!(!output.exists());
        sample(&dir.0)?;
    }
    fs::remove_file(dir.0.join("state.json"))?;
    assert!(!summarize_run(&dir.0, &output)?.state_present);
    Ok(())
}
