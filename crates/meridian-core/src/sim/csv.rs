use anyhow::Result;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

use super::LinearBacktestArtifacts;

pub(super) fn append_csv_row(out: &mut String, fields: impl IntoIterator<Item = String>) {
    out.push_str(&crate::paper::runtime::csv_row(fields));
    out.push_str("\r\n");
}

pub(super) fn csv_bjt(ts: i64) -> String {
    use chrono::TimeZone;
    crate::timeutil::bjt()
        .timestamp_millis_opt(ts)
        .single()
        .map_or_else(String::new, |dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
}

impl LinearBacktestArtifacts {
    pub(crate) fn write_csv(self, dir: &Path, suffix: &str) -> Result<(PathBuf, PathBuf)> {
        let mut equity = String::from("ts_ms,bjt,equity,drawdown_pct\r\n");
        let mut peak = self.capital;
        let mut hour_drawdown: f64 = 0.0;
        let mut marks = self.curve.into_iter().peekable();
        while let Some((ts, value)) = marks.next() {
            peak = peak.max(value);
            if peak > 0.0 {
                hour_drawdown = hour_drawdown.max((peak - value) / peak * 100.0);
            }
            // The final bar can also contain a liquidation mark at the same timestamp.
            // Keep the closing equity and the worst drawdown observed within that hour.
            if marks.peek().is_some_and(|&(next_ts, _)| next_ts == ts) {
                continue;
            }
            append_csv_row(
                &mut equity,
                [
                    ts.to_string(),
                    csv_bjt(ts),
                    value.to_string(),
                    hour_drawdown.to_string(),
                ],
            );
            hour_drawdown = 0.0;
        }
        let mut trades = String::from("trade_id,coin,tag,opened_ms,opened_bjt,closed_ms,closed_bjt,reason,fees,funding,price_pnl,pnl,venues\r\n");
        for trade in &self.trades {
            let field = |key: &str| match &trade[key] {
                Value::String(value) => value.clone(),
                Value::Null => String::new(),
                value => value.to_string(),
            };
            let venues = trade["venues"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("+");
            let stamp = |key: &str| trade[key].as_i64().map_or_else(String::new, csv_bjt);
            append_csv_row(
                &mut trades,
                [
                    field("trade_id"),
                    field("coin"),
                    field("tag"),
                    field("opened_ms"),
                    stamp("opened_ms"),
                    field("closed_ms"),
                    stamp("closed_ms"),
                    field("reason"),
                    field("fees"),
                    field("funding"),
                    field("price_pnl"),
                    field("pnl"),
                    venues,
                ],
            );
        }
        let equity_path = dir.join(format!("backtest_equity{suffix}.csv"));
        let trades_path = dir.join(format!("backtest_trades{suffix}.csv"));
        fs::write(&equity_path, equity)?;
        fs::write(&trades_path, trades)?;
        Ok((equity_path, trades_path))
    }
}
