//! Offline calibration from the global-paper snapshot journal.
mod analyzer;
#[cfg(test)]
mod tests;

pub use super::paper::runtime::Snapshot as CalibrateSample;
pub use analyzer::calibrate_sessions;

use super::paper::runtime::lines;
use crate::{
    config::default_repo_root, download::report_directory, venues::paths::resolve_output_dir,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Serialize)]
pub struct CalibrateConfig {
    pub quantile_pct: f64,
    pub min_samples_per_route: usize,
}

impl Default for CalibrateConfig {
    fn default() -> Self {
        Self {
            quantile_pct: 90.,
            min_samples_per_route: 5,
        }
    }
}

impl CalibrateConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (50.0..=99.9).contains(&self.quantile_pct),
            "quantile-pct must be in [50, 99.9]"
        );
        ensure!(
            self.min_samples_per_route >= 1,
            "min-samples must be at least 1"
        );
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct QuantileSummary {
    pub count: usize,
    pub mean: Option<f64>,
    pub p50: Option<f64>,
    pub p90: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct RouteCalibration {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub observations: usize,
    pub ready_pct: f64,
    pub l2_verified_pct: f64,
    pub comparability_hazard_count: usize,
    pub long_bid_ask_bounce_bps: QuantileSummary,
    pub short_bid_ask_bounce_bps: QuantileSummary,
    pub round_trip_l2_bounce_bps: QuantileSummary,
    pub exec_spread_bps: QuantileSummary,
    pub intraday_basis_range_bps: Option<f64>,
    pub live_funding_apr_pct: QuantileSummary,
    pub funding_sign_flips: usize,
    pub max_negative_funding_streak: usize,
}

#[derive(Debug, Serialize)]
pub struct VenueHealthCalibration {
    pub venue: String,
    pub total_observations: usize,
    pub ready_pct: f64,
    pub l2_verified_pct: f64,
    pub median_leg_bounce_bps: Option<f64>,
    pub p90_leg_bounce_bps: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct CalibrationRecommendations {
    pub recommended_extra_slip_bps: f64,
    pub recommended_max_hold_dd_bps: f64,
    pub recommended_exit_confirm_polls: u32,
    pub recommended_min_live_exec_spread_bps: f64,
    pub rationale: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct GlobalCalibrateReport {
    pub orders_submitted: bool,
    pub sessions_read: usize,
    pub polls_read: usize,
    pub poll_error_rate_pct: f64,
    pub config: CalibrateConfig,
    pub recommendations: CalibrationRecommendations,
    pub venues: Vec<VenueHealthCalibration>,
    pub routes: Vec<RouteCalibration>,
}

impl GlobalCalibrateReport {
    pub fn markdown(&self) -> Result<String> {
        let num = |value: Option<f64>| value.map_or_else(|| "—".into(), |v| format!("{v:.4}"));
        let mut out = format!(
            "# Global paper calibration\n\n{} sessions, {} polls, {:.2}% with preflight errors. Orders submitted = {}.\n\nTarget percentile {}. Minimum samples per route {}.\n",
            self.sessions_read, self.polls_read, self.poll_error_rate_pct, self.orders_submitted,
            self.config.quantile_pct, self.config.min_samples_per_route
        );
        let r = &self.recommendations;
        out.push_str("\n## Recommendations\n\n| Option | Value |\n|---|---:|\n");
        writeln!(
            out,
            "| `--extra-slip-bps` | {} |",
            r.recommended_extra_slip_bps
        )?;
        writeln!(
            out,
            "| `--max-hold-dd-bps` | {} |",
            r.recommended_max_hold_dd_bps
        )?;
        writeln!(
            out,
            "| `--exit-confirm-polls` | {} |",
            r.recommended_exit_confirm_polls
        )?;
        writeln!(
            out,
            "| `--min-live-exec-spread-bps` | {:.4} |\n",
            r.recommended_min_live_exec_spread_bps
        )?;
        for reason in &r.rationale {
            writeln!(out, "- {reason}")?;
        }
        out.push_str("\n## Venue health\n\n| Venue | Observations | Ready % | L2 verified % | Leg bounce p50 bps | p90 bps |\n|---|---:|---:|---:|---:|---:|\n");
        for v in &self.venues {
            writeln!(
                out,
                "| {} | {} | {:.2} | {:.2} | {} | {} |",
                v.venue,
                v.total_observations,
                v.ready_pct,
                v.l2_verified_pct,
                num(v.median_leg_bounce_bps),
                num(v.p90_leg_bounce_bps)
            )?;
        }
        out.push_str("\n## Routes\n");
        for s in &self.routes {
            writeln!(
                out,
                "\n### {} · long {} / short {}\n",
                s.canonical_asset, s.long_venue, s.short_venue
            )?;
            writeln!(
                out,
                "{} observations, {:.2}% ready, {:.2}% L2 verified, {} comparability hazards.",
                s.observations, s.ready_pct, s.l2_verified_pct, s.comparability_hazard_count
            )?;
            writeln!(out, "Largest session basis range {} bps, {} funding sign flips, longest negative streak {} polls.",
                num(s.intraday_basis_range_bps), s.funding_sign_flips, s.max_negative_funding_streak)?;
            out.push_str("\n| Metric | Count | Mean | p50 | p90 | p95 | Max |\n|---|---:|---:|---:|---:|---:|---:|\n");
            for (name, q) in [
                ("Long bounce bps", &s.long_bid_ask_bounce_bps),
                ("Short bounce bps", &s.short_bid_ask_bounce_bps),
                ("Round-trip L2 bounce bps", &s.round_trip_l2_bounce_bps),
                ("Executable spread bps", &s.exec_spread_bps),
                ("Funding APR %", &s.live_funding_apr_pct),
            ] {
                writeln!(
                    out,
                    "| {name} | {} | {} | {} | {} | {} | {} |",
                    q.count,
                    num(q.mean),
                    num(q.p50),
                    num(q.p90),
                    num(q.p95),
                    num(q.max)
                )?;
            }
        }
        Ok(out)
    }
}

fn read_session(input: &Path) -> Result<Vec<CalibrateSample>> {
    let path = if input.is_dir() {
        input.join("snapshots.jsonl")
    } else {
        input.to_owned()
    };
    let rows = lines(&path).with_context(|| format!("open {}", path.display()))?;
    rows.collect()
}

/// Validate and analyze every session before allocating a fresh report directory.
pub fn run_calibrate(
    inputs: &[PathBuf],
    cfg: CalibrateConfig,
    reports_dir: Option<&Path>,
) -> Result<GlobalCalibrateReport> {
    cfg.validate()?;
    let sessions = inputs
        .iter()
        .map(|p| read_session(p))
        .collect::<Result<Vec<_>>>()?;
    let report = calibrate_sessions(&sessions, cfg)?;
    if let Some(parent) = reports_dir {
        let dest = resolve_output_dir(&default_repo_root()?, parent, false)?;
        let json = serde_json::to_vec_pretty(&report)?;
        let md = report.markdown()?;
        let dir = report_directory(&dest)?;
        fs::write(dir.join("global_calibrate.json"), json)?;
        fs::write(dir.join("global_calibrate.md"), md)?;
    }
    Ok(report)
}

fn validate_sample(sample: &CalibrateSample, index: usize, last_ts: Option<i64>) -> Result<()> {
    ensure!(sample.schema_version == 1, "invalid schema_version");
    ensure!(!sample.orders_submitted, "orders_submitted must be false");
    ensure!(sample.poll_index == index as u64 + 1, "invalid poll_index");
    ensure!(
        last_ts.is_none_or(|ts| ts <= sample.ts_ms),
        "timestamp moved backwards"
    );
    let mut targets = std::collections::BTreeSet::new();
    for t in &sample.targets {
        let key = super::rebalance::key(&t.canonical_asset, &t.long_venue, &t.short_venue)?;
        ensure!(
            key.1 != key.2 && t.target_notional_usd.is_finite() && t.target_notional_usd >= 0.,
            "invalid paper target"
        );
        ensure!(targets.insert(key), "duplicate paper target");
    }
    Ok(())
}
