use super::csv::{append_csv_row, csv_bjt};
use super::*;

#[test]
fn linear_csv_matches_hourly_and_trade_metrics() -> Result<()> {
    let mut escaped = String::new();
    append_csv_row(
        &mut escaped,
        ["one".into(), "comma, quote \" and \r\n".into()],
    );
    assert_eq!(escaped, "one,\"comma, quote \"\" and \r\n\"\r\n");
    let cfg = crate::config::load_config(None)?;
    let archive = cfg.repo_root.join("backtest/data/btc_30d.json");
    let root = crate::download::report_directory(&std::env::temp_dir())?;
    for strategy in ["hl_okx_basis", "grid"] {
        let plain = root.join(format!("{strategy}-plain"));
        let exported = root.join(strategy);
        let run = |dir: &Path, export| {
            run_backtest_with_csv(
                &cfg,
                Some(strategy),
                30,
                Some(dir),
                true,
                "BTC",
                Some(&archive),
                export,
            )
        };
        let baseline = run(&plain, false)?;
        let report = run(&exported, true)?;
        assert_eq!(baseline["performance"], report["performance"]);
        assert_eq!(fs::read_dir(&plain)?.count(), 2);
        for extension in ["json", "md"] {
            let filename = format!("backtest_{strategy}.{extension}");
            assert_eq!(
                fs::read(plain.join(&filename))?,
                fs::read(exported.join(&filename))?
            );
        }
        let equity = fs::read_to_string(exported.join("backtest_equity.csv"))?;
        let mut rows = equity.lines();
        assert_eq!(rows.next(), Some("ts_ms,bjt,equity,drawdown_pct"));
        let mut timestamps = Vec::new();
        let mut max_drawdown: f64 = 0.0;
        let mut end_equity = 0.0;
        for row in rows {
            let fields: Vec<_> = row.split(',').collect();
            assert_eq!(fields.len(), 4);
            let ts = fields[0].parse()?;
            timestamps.push(ts);
            chrono::NaiveDateTime::parse_from_str(fields[1], "%Y-%m-%d %H:%M:%S")?;
            assert_eq!(fields[1], csv_bjt(ts));
            end_equity = fields[2].parse()?;
            let drawdown = fields[3].parse::<f64>()?;
            assert!(drawdown >= 0.0);
            max_drawdown = max_drawdown.max(drawdown);
        }
        assert_eq!(
            json!(timestamps.len()),
            report["sample"]["matched_hourly_bars"]
        );
        assert!(timestamps.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(json!(end_equity), report["performance"]["end_equity"]);
        assert_eq!(
            json!(max_drawdown),
            report["performance"]["max_drawdown_pct"]
        );
        let trades = fs::read_to_string(exported.join("backtest_trades.csv"))?;
        let mut rows = trades.lines();
        assert_eq!(rows.next(), Some("trade_id,coin,tag,opened_ms,opened_bjt,closed_ms,closed_bjt,reason,fees,funding,price_pnl,pnl,venues"));
        let ledger: Vec<_> = rows.collect();
        assert_eq!(json!(ledger.len()), report["performance"]["trades"]);
        assert_eq!(ledger.is_empty(), strategy == "hl_okx_basis");
        if let Some(row) = ledger.first() {
            let fields: Vec<_> = row.split(',').collect();
            let trade = &report["trades"][0];
            assert_eq!(fields.len(), 13);
            assert_eq!(fields[0], trade["trade_id"].as_str().unwrap());
            assert_eq!(fields[1], "BTC");
            assert_eq!(fields[4], csv_bjt(fields[3].parse()?));
            assert_eq!(fields[6], csv_bjt(fields[5].parse()?));
            assert_eq!(fields[7], trade["reason"].as_str().unwrap());
            assert_eq!(fields[11].parse::<f64>()?, trade["pnl"].as_f64().unwrap());
            assert!(!fields[12].is_empty());
        }
    }
    fs::remove_dir_all(root)?;
    Ok(())
}
