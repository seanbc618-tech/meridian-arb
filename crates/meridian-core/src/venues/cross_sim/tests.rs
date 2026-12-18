use super::*;
use crate::timeutil::HOUR_MS;

fn archive(root: &Path, venue: &str, prices: [f64; 4], interval: i64) -> Result<()> {
    let start = 8 * HOUR_MS;
    let candles: Vec<_> = prices
        .into_iter()
        .enumerate()
        .map(|(i, close)| json!({"ts":start+i as i64*HOUR_MS,"close":close,"quote_volume":100000.}))
        .collect();
    let funding: Vec<_> = (0..4)
        .step_by(interval as usize)
        .map(|i| json!({"ts":start+i*HOUR_MS,"rate":0.}))
        .collect();
    let doc = json!({"venue":venue,"coin":"BTC","symbol":"BTC-USD","coverage_status":"COMPLETE","window_start_ms":start,"window_end_ms":start+4*HOUR_MS,
        "published_interval_hours":interval,"candles":candles,"funding":funding});
    fs::write(
        root.join(format!("btc_{venue}.json")),
        serde_json::to_vec(&doc)?,
    )?;
    Ok(())
}

fn run(cfg: &Config, root: &Path, left: &str, right: &str) -> Result<Value> {
    run_cross_backtest_from_archive(
        cfg,
        "cross_venue_basis",
        Some("BTC"),
        Some(left),
        Some(right),
        false,
        None,
        Some(root),
    )
}

#[test]
fn archive_without_fx_is_unscored_and_locked_pair_is_refused() -> Result<()> {
    let cfg = crate::config::load_config(None)?;
    let root = crate::download::report_directory(&std::env::temp_dir())?;
    archive(&root, "okx", [99.5; 4], 8)?;
    archive(&root, "kraken", [100.; 4], 1)?;
    let report = run(&cfg, &root, "okx", "kraken")?;
    assert_eq!(report["status"], "INVALID_DECLARED_GAP");
    assert_eq!(report["coverage"]["dropped_missing_fx"], 4);
    assert!(report["performance"]["pnl"].is_null());
    for (left, right) in [("hl", "okx"), ("okx", "hl")] {
        assert!(run(&cfg, &root, left, right)
            .unwrap_err()
            .to_string()
            .contains("locked plugins"));
    }
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn archive_round_trip_uses_next_close_and_charges_pair_cost() -> Result<()> {
    let cfg = crate::config::load_config(None)?;
    let root = crate::download::report_directory(&std::env::temp_dir())?;
    archive(&root, "dydx", [100.; 4], 1)?;
    for entry in [99.8, 99.5] {
        archive(&root, "kraken", [entry, entry, 100., 100.], 1)?;
        let out = run(&cfg, &root, "kraken", "dydx")?;
        assert_eq!(out["costs"]["entry_hurdle_bps"], 26.);
        assert_eq!(out["costs"]["all_in_cost_bps"], 24.);
        if entry == 99.8 {
            assert_eq!(out["performance"]["trades"], 0);
            continue;
        }
        assert_eq!(out["performance"]["trades"], 1);
        let t = &out["trades"][0];
        assert_eq!(t["opened_ms"], 9 * HOUR_MS);
        assert_eq!(t["closed_ms"], 11 * HOUR_MS);
        assert_eq!(t["reason"], "cross_venue_basis:converged");
        let qty = cfg.capital_usd / 2. * cfg.leverage / 100.;
        let gross = qty * (100. - entry);
        let fee = qty * ((100. + entry) / 2.) * 24. / 10_000.;
        assert!((t["price_pnl"].as_f64().unwrap() - gross).abs() < 1e-9);
        assert!((t["fees"].as_f64().unwrap() + fee).abs() < 1e-9);
        assert!((out["performance"]["pnl"].as_f64().unwrap() - (gross - fee)).abs() < 1e-9);
    }
    fs::remove_dir_all(root)?;
    Ok(())
}
