use serde::Serialize;
use std::{collections::BTreeMap, fmt::Write, path::PathBuf};

pub(super) type Counts = BTreeMap<String, usize>;

#[derive(Default, Serialize)]
pub struct CoinReplayStats {
    pub frames_seen: usize,
    pub max_long_okx_edge_bps: Option<f64>,
    pub max_short_okx_edge_bps: Option<f64>,
    pub max_abs_funding_spread_bps: Option<f64>,
    pub closed_trades: usize,
    pub open_at_end: bool,
}

#[derive(Serialize)]
pub struct ReplaySummary {
    pub input_path: PathBuf,
    pub input_paths: Vec<PathBuf>,
    pub sessions: usize,
    pub window_start_ms: Option<i64>,
    pub window_end_ms: Option<i64>,
    pub report_dir: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equity_csv: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trades_csv: Option<PathBuf>,
    pub strategy: String,
    pub schema_version: u32,
    pub frames: usize,
    pub empty_frames: usize,
    pub start_ts_ms: i64,
    pub end_ts_ms: i64,
    pub duration_seconds: f64,
    pub start_equity: f64,
    pub end_equity: Option<f64>,
    pub net_pnl: Option<f64>,
    pub return_pct: Option<f64>,
    pub max_drawdown_pct: f64,
    pub peak_equity: f64,
    pub closed_trades: usize,
    pub open_positions_at_end: usize,
    pub fees_paid: f64,
    pub funding_settled: f64,
    pub realized_pnl: f64,
    pub unrealized_pnl: Option<f64>,
    pub pending_okx_funding_count: usize,
    pub pending_hl_funding_count: usize,
    pub daily_soft_halt: bool,
    pub daily_hard_halt: bool,
    pub drawdown_halt: bool,
    pub unresolved_exposure: bool,
    pub signal_action_counts: Counts,
    pub signal_reason_counts: Counts,
    pub event_type_counts: Counts,
    pub per_coin: BTreeMap<String, CoinReplayStats>,
}

pub(super) fn input_header(inputs: &[PathBuf], start: Option<i64>, end: Option<i64>) -> String {
    let bound = |value: Option<i64>| value.map_or_else(|| "unbounded".into(), |ms| ms.to_string());
    let mut out = format!(
        "Sessions: {}\n\nInclusive window (ms): {} to {}\n\nInputs:\n",
        inputs.len(),
        bound(start),
        bound(end)
    );
    for path in inputs {
        let _ = writeln!(out, "- `{}`", path.display());
    }
    out.push('\n');
    out
}

impl ReplaySummary {
    pub(super) fn markdown(&self) -> String {
        let value = |x: Option<f64>| x.map_or_else(|| "unknown".into(), |v| format!("{v:.6}"));
        let mut out = format!(
            "# Offline L2 replay\n\nStrategy `{}`\n\n{}| KPI | Value |\n|---|---:|\n",
            self.strategy,
            input_header(&self.input_paths, self.window_start_ms, self.window_end_ms)
        );
        for (key, val) in [
            ("Frames", self.frames.to_string()),
            ("Empty frames", self.empty_frames.to_string()),
            ("Start equity", value(Some(self.start_equity))),
            ("End equity", value(self.end_equity)),
            ("Net PnL", value(self.net_pnl)),
            ("Return %", value(self.return_pct)),
            ("Peak equity", value(Some(self.peak_equity))),
            ("Max drawdown %", value(Some(self.max_drawdown_pct))),
            ("Closed trades", self.closed_trades.to_string()),
            ("Open positions", self.open_positions_at_end.to_string()),
            ("Fees", value(Some(self.fees_paid))),
            ("Settled funding", value(Some(self.funding_settled))),
            ("Realized PnL", value(Some(self.realized_pnl))),
            ("Unrealized PnL", value(self.unrealized_pnl)),
        ] {
            let _ = writeln!(out, "| {key} | {val} |");
        }
        let _ = writeln!(out,"\n## Risk status\n\n- Daily soft halt: {}\n- Daily hard halt: {}\n- Drawdown halt: {}\n- Unresolved exposure: {}\n- Pending funding (OKX / HL): {} / {}",
            self.daily_soft_halt,self.daily_hard_halt,self.drawdown_halt,self.unresolved_exposure,
            self.pending_okx_funding_count,self.pending_hl_funding_count);
        out.push_str("\n## Per coin\n\n| Coin | Frames | Long OKX edge bps | Short OKX edge bps | Raw funding spread bps | Closed | Open |\n|---|---:|---:|---:|---:|---:|---|\n");
        for (coin, s) in &self.per_coin {
            let _ = writeln!(
                out,
                "| {coin} | {} | {} | {} | {} | {} | {} |",
                s.frames_seen,
                value(s.max_long_okx_edge_bps),
                value(s.max_short_okx_edge_bps),
                value(s.max_abs_funding_spread_bps),
                s.closed_trades,
                s.open_at_end
            );
        }
        for (title, counts) in [
            ("Signal actions", &self.signal_action_counts),
            ("Signal reasons", &self.signal_reason_counts),
            ("Events", &self.event_type_counts),
        ] {
            let _ = writeln!(out, "\n## {title}\n");
            for (key, n) in counts {
                let _ = writeln!(out, "- {key}: {n}");
            }
        }
        out
    }
}
