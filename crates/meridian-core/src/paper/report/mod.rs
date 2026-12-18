//! Read-only summaries of paper run logs.

mod metrics;
mod reader;
mod render;

#[cfg(test)]
mod tests;

use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

use crate::{download::report_directory, stats::SummaryStats};
use reader::parse_run;

type Counts = BTreeMap<String, usize>;

#[derive(Default, Serialize)]
pub struct CoinRunStats {
    rows: usize,
    max_exec_losh_bps: Option<f64>,
    max_exec_lhso_bps: Option<f64>,
    max_edge_losh_bps: Option<f64>,
    max_edge_lhso_bps: Option<f64>,
    best_edge_bps: Option<f64>,
    threshold_bps_min: Option<f64>,
    threshold_bps_max: Option<f64>,
    above_threshold_count: usize,
    reason_counts: Counts,
}

#[derive(Default, Serialize)]
struct EquityStats {
    equity_rows: usize,
    start_equity: Option<f64>,
    end_equity: Option<f64>,
    min_equity: Option<f64>,
    max_equity: Option<f64>,
    net_pnl: Option<f64>,
    return_pct: Option<f64>,
    max_drawdown_pct: Option<f64>,
    fees_paid: Option<f64>,
    funding_settled: Option<f64>,
    spread_pnl: Option<f64>,
    end_unrealized: Option<f64>,
    end_open_positions: Option<usize>,
    fx_min: Option<f64>,
    fx_max: Option<f64>,
    soft_circuit_triggered: bool,
    hard_circuit_triggered: bool,
    unresolved_exposure: Option<bool>,
    pending_okx_funding_count: Option<usize>,
    pending_hl_funding_count: Option<usize>,
}

#[derive(Default, Serialize)]
struct SignalStats {
    signal_rows: usize,
    signal_action_counts: Counts,
    signal_reason_counts: Counts,
    per_coin: BTreeMap<String, CoinRunStats>,
}

#[derive(Default, Serialize)]
pub struct HourlyBucket {
    pub hour_start_ts_ms: i64,
    pub utc_hour: String,
    pub bjt_hour: String,
    pub poll_ends: usize,
    pub poll_empty: usize,
    pub fetch_errors: u64,
    pub fetch_ms_p95: Option<f64>,
    pub fetch_ms_max: Option<f64>,
    pub signal_rows: usize,
    pub reject_rows: usize,
    pub top_reject_reason: Option<String>,
    pub best_edge_bps: Option<f64>,
    pub best_edge_coin: Option<String>,
    pub opens: usize,
    pub closes: usize,
}

#[derive(Default)]
struct HourAccumulator {
    bucket: HourlyBucket,
    fetch: Vec<f64>,
    rejects: Counts,
}

fn hour(hours: &mut BTreeMap<i64, HourAccumulator>, ts: i64) -> Result<&mut HourAccumulator> {
    use crate::timeutil::HOUR_MS;
    let start = ts
        .div_euclid(HOUR_MS)
        .checked_mul(HOUR_MS)
        .context("hour timestamp out of range")?;
    Ok(hours.entry(start).or_default())
}

/// Diagnostic highlights from the run's local logs.
#[derive(Default, Serialize)]
pub struct RunAnomalies {
    pub slowest_polls: Vec<SlowPoll>,
    pub longest_poll_gap: Option<PollGap>,
    pub max_drawdown_episode: Option<DrawdownEpisode>,
    pub top_error_hours: Vec<ErrorHour>,
}

#[derive(Serialize)]
pub struct SlowPoll {
    pub ts_ms: i64,
    pub bjt: String,
    pub fetch_ms: f64,
    pub elapsed_ms: Option<f64>,
    pub errors: u64,
}

#[derive(Serialize)]
pub struct PollGap {
    pub start_ts_ms: i64,
    pub end_ts_ms: i64,
    pub start_bjt: String,
    pub end_bjt: String,
    pub gap_seconds: f64,
}

#[derive(Serialize)]
pub struct DrawdownEpisode {
    pub peak_ts_ms: i64,
    pub peak_bjt: String,
    pub peak_equity: f64,
    pub trough_ts_ms: i64,
    pub trough_bjt: String,
    pub trough_equity: f64,
    pub drawdown_pct: f64,
    pub recovered_ts_ms: Option<i64>,
    pub recovered_bjt: Option<String>,
}

#[derive(Serialize)]
pub struct ErrorHour {
    pub utc_hour: String,
    pub bjt_hour: String,
    pub fetch_errors: u64,
    pub poll_empty: usize,
    pub fetch_ms_max: Option<f64>,
    pub top_reject_reason: Option<String>,
}

#[derive(Serialize)]
pub struct PaperRunReport {
    run_dir: PathBuf,
    report_dir: PathBuf,
    strategy: Option<String>,
    wall_clock: Option<bool>,
    record_books: Option<bool>,
    configured_duration_seconds: Option<f64>,
    configured_interval_seconds: Option<f64>,
    start_ts_ms: i64,
    end_ts_ms: i64,
    start_bjt: String,
    end_bjt: String,
    elapsed_seconds: f64,
    clean_stop: bool,
    pub stop_reason: Option<String>,
    lock_file_present: bool,
    state_present: bool,
    poll_starts: usize,
    poll_ends: usize,
    poll_empty_count: usize,
    total_fetch_errors: u64,
    fetch_ms: SummaryStats,
    elapsed_ms: SummaryStats,
    poll_gap_seconds: SummaryStats,
    #[serde(flatten)]
    equity: EquityStats,
    event_type_counts: Counts,
    open_count: usize,
    close_count: usize,
    funding_okx_count: usize,
    funding_hl_count: usize,
    funding_gap_count: usize,
    #[serde(flatten)]
    signals: SignalStats,
    pub hourly: Vec<HourlyBucket>,
    pub anomalies: RunAnomalies,
}

#[derive(Serialize)]
pub struct PaperRunComparison {
    pub report_dir: PathBuf,
    pub runs: Vec<PaperRunReport>,
}

fn count(counts: &mut Counts, key: &str) {
    *counts.entry(key.into()).or_default() += 1;
}

pub fn summarize_run(run_dir: &Path, reports_dir: &Path) -> Result<PaperRunReport> {
    let mut report = parse_run(run_dir)?;
    report.report_dir = report_directory(reports_dir)?;
    fs::write(
        report.report_dir.join("paper_report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    fs::write(report.report_dir.join("paper_report.md"), report.markdown())?;
    Ok(report)
}

pub fn compare_runs(run_dirs: &[PathBuf], reports_dir: &Path) -> Result<PaperRunComparison> {
    ensure!(
        run_dirs.len() >= 2,
        "at least two paper run directories are required"
    );
    let mut runs = run_dirs
        .iter()
        .map(|dir| parse_run(dir).with_context(|| format!("summarize {}", dir.display())))
        .collect::<Result<Vec<_>>>()?;
    let report_dir = report_directory(reports_dir)?;
    let mut md=String::from("# Paper run comparison\n\n| Run | Window (BJT) | Clean Stop | Polls | Empty | Fetch Errs | Fetch p95 ms | Net PnL | Max DD % | Opens/Closes | Rejects | Best Edge bps |\n|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    let number = |value: Option<f64>| value.map_or_else(|| "—".into(), |x| format!("{x:.4}"));
    for run in &mut runs {
        run.report_dir = report_dir.clone();
        let best = run
            .hourly
            .iter()
            .filter_map(|hour| hour.best_edge_bps)
            .reduce(f64::max);
        let rejects: usize = run.hourly.iter().map(|hour| hour.reject_rows).sum();
        let name = run
            .run_dir
            .display()
            .to_string()
            .replace('|', "\\|")
            .replace(['\r', '\n'], " ");
        writeln!(
            md,
            "| {name} | {} → {} | {} | {} | {} | {} | {} | {} | {} | {}/{} | {rejects} | {} |",
            run.start_bjt,
            run.end_bjt,
            run.clean_stop,
            run.poll_ends,
            run.poll_empty_count,
            run.total_fetch_errors,
            number(run.fetch_ms.p95),
            number(run.equity.net_pnl),
            number(run.equity.max_drawdown_pct),
            run.open_count,
            run.close_count,
            number(best)
        )?;
    }
    let comparison = PaperRunComparison { report_dir, runs };
    fs::write(
        comparison.report_dir.join("paper_report_compare.json"),
        serde_json::to_vec_pretty(&comparison)?,
    )?;
    fs::write(comparison.report_dir.join("paper_report_compare.md"), md)?;
    Ok(comparison)
}
