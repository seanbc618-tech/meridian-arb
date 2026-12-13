//! Institutional trading friction: L2 non-linear impact ladders & cross-venue transfer drag.

pub mod impact;
pub mod transfer;

use crate::{
    download::report_directory,
    global::{
        preflight::{fetch_live_books, PreflightConfig},
        rebalance::load_positions,
    },
    venues::paths::resolve_output_dir,
    Config,
};
use anyhow::{ensure, Context, Result};
pub use impact::{
    evaluate_pair_impact, ImpactRung, PairBookInput, PairCapacityReport, DEFAULT_LADDER_USD,
};
use serde::{Deserialize, Serialize};
use std::{fmt::Write, fs, path::Path};
pub use transfer::{pair_transfer_hours, venue_transfer_hours};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct FrictionConfig {
    pub opportunity_apr_pct: f64,
    pub max_impact_bps: f64,
    pub hold_days: f64,
}

impl Default for FrictionConfig {
    fn default() -> Self {
        Self {
            opportunity_apr_pct: 6.,
            max_impact_bps: 10.,
            hold_days: 30.,
        }
    }
}

impl FrictionConfig {
    pub fn validate(self) -> Result<()> {
        ensure!(
            self.opportunity_apr_pct.is_finite() && self.opportunity_apr_pct >= 0.,
            "opportunity-apr-pct must be finite and nonnegative"
        );
        ensure!(
            self.max_impact_bps.is_finite() && self.max_impact_bps >= 0.,
            "max-impact-bps must be finite and nonnegative"
        );
        ensure!(
            self.hold_days.is_finite() && self.hold_days > 0.,
            "hold-days must be finite and positive"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct RebalanceFrictionInput {
    pub instructions: Vec<RebalanceTradeRow>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RebalanceTradeRow {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub action: String,
    pub delta_notional_usd: f64,
    pub estimated_cost_usd: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TransferDragRow {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub action: String,
    pub turnover_usd: f64,
    pub transfer_hours: f64,
    pub fee_cost_usd: f64,
    pub dead_capital_drag_usd: f64,
    pub drag_bps: f64,
    pub all_in_cost_usd: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GlobalFrictionReport {
    pub orders_submitted: bool,
    pub config: FrictionConfig,
    pub total_turnover_usd: f64,
    pub total_fee_cost_usd: f64,
    pub total_dead_capital_drag_usd: f64,
    pub total_all_in_cost_usd: f64,
    pub weighted_avg_transfer_hours: Option<f64>,
    pub transfer_rows: Vec<TransferDragRow>,
    pub capacity_rows: Vec<PairCapacityReport>,
    pub live_errors: Vec<String>,
}

/// Evaluate cross-venue transfer latency & dead-capital drag over an offline rebalance plan.
pub fn evaluate_transfer_drag(
    input: &RebalanceFrictionInput,
    cfg: FrictionConfig,
) -> Result<GlobalFrictionReport> {
    cfg.validate()?;
    let mut rows = Vec::new();
    let mut total_turnover = 0.;
    let mut total_fee = 0.;
    let mut total_drag = 0.;
    let mut weighted_hours = 0.;

    for t in &input.instructions {
        ensure!(
            t.delta_notional_usd.is_finite()
                && t.estimated_cost_usd.is_finite()
                && t.estimated_cost_usd >= 0.,
            "invalid rebalance trade numbers"
        );
        let turnover = t.delta_notional_usd.abs();
        if turnover <= 0. {
            continue;
        }
        let hours = pair_transfer_hours(&t.long_venue, &t.short_venue)?;
        let drag = turnover * (hours / 8760.) * (cfg.opportunity_apr_pct / 100.);
        let drag_bps = drag / turnover * 10_000.;
        total_turnover += turnover;
        total_fee += t.estimated_cost_usd;
        total_drag += drag;
        weighted_hours += turnover * hours;
        rows.push(TransferDragRow {
            canonical_asset: t.canonical_asset.clone(),
            long_venue: t.long_venue.clone(),
            short_venue: t.short_venue.clone(),
            action: t.action.clone(),
            turnover_usd: turnover,
            transfer_hours: hours,
            fee_cost_usd: t.estimated_cost_usd,
            dead_capital_drag_usd: drag,
            drag_bps,
            all_in_cost_usd: t.estimated_cost_usd + drag,
        });
    }

    Ok(GlobalFrictionReport {
        orders_submitted: false,
        config: cfg,
        total_turnover_usd: total_turnover,
        total_fee_cost_usd: total_fee,
        total_dead_capital_drag_usd: total_drag,
        total_all_in_cost_usd: total_fee + total_drag,
        weighted_avg_transfer_hours: (total_turnover > 0.).then(|| weighted_hours / total_turnover),
        transfer_rows: rows,
        capacity_rows: vec![],
        live_errors: vec![],
    })
}

impl GlobalFrictionReport {
    pub fn json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn markdown(&self) -> Result<String> {
        let mut out = format!(
            "# Global trading friction & capacity report\n\n\
            Opportunity APR {:.2}% · Max impact cap {:.2} bps · Hold horizon {:.1} days · Orders submitted: false.\n",
            self.config.opportunity_apr_pct,
            self.config.max_impact_bps,
            self.config.hold_days,
        );
        if !self.transfer_rows.is_empty() || self.capacity_rows.is_empty() {
            writeln!(
                out,
                "\n## Cross-venue transfer latency & dead-capital drag\n\n\
                Turnover USD {:.2} · Fee cost USD {:.2} · Dead-capital drag USD {:.4} · All-in cost USD {:.4} · Avg transfer {} h.\n\n\
                | Asset | Route | Action | Turnover USD | Transfer h | Fee USD | Drag USD | Drag bps | All-in USD |\n\
                |---|---|---|---:|---:|---:|---:|---:|---:|",
                self.total_turnover_usd,
                self.total_fee_cost_usd,
                self.total_dead_capital_drag_usd,
                self.total_all_in_cost_usd,
                self.weighted_avg_transfer_hours
                    .map_or_else(|| "—".into(), |h| format!("{h:.2}")),
            )?;
            for r in &self.transfer_rows {
                writeln!(
                    out,
                    "| {} | {} → {} | {} | {:.2} | {:.2} | {:.2} | {:.4} | {:.4} | {:.4} |",
                    r.canonical_asset,
                    r.long_venue,
                    r.short_venue,
                    r.action,
                    r.turnover_usd,
                    r.transfer_hours,
                    r.fee_cost_usd,
                    r.dead_capital_drag_usd,
                    r.drag_bps,
                    r.all_in_cost_usd,
                )?;
            }
        }
        if !self.capacity_rows.is_empty() {
            writeln!(
                out,
                "\n## Non-linear L2 capacity & impact ladder\n\n\
                | Asset | Route | Live APR % | Top spread bps | Long depth USD | Short depth USD | Max cap <= {:.0} bps | Max profitable cap |\n\
                |---|---|---:|---:|---:|---:|---:|---:|",
                self.config.max_impact_bps,
            )?;
            let opt = |v: Option<f64>| v.map_or_else(|| "—".into(), |x| format!("{x:.2}"));
            for c in &self.capacity_rows {
                writeln!(
                    out,
                    "| {} | {} → {} | {} | {} | {:.2} | {:.2} | {:.0} | {:.0} |",
                    c.canonical_asset,
                    c.long_venue,
                    c.short_venue,
                    opt(c.live_funding_apr_pct),
                    opt(c.top_spread_bps),
                    c.long_visible_depth_usd,
                    c.short_visible_depth_usd,
                    c.max_capacity_within_impact_usd,
                    c.max_profitable_capacity_usd,
                )?;
            }
        }
        Ok(out)
    }
}

pub fn run_friction(
    config: &Config,
    rebalance_file: Option<&Path>,
    live_targets_file: Option<&Path>,
    cfg: FrictionConfig,
    reports_dir: Option<&Path>,
) -> Result<GlobalFrictionReport> {
    cfg.validate()?;
    ensure!(
        rebalance_file.is_some() || live_targets_file.is_some(),
        "provide --rebalance-file and/or --live-targets"
    );
    let dest = reports_dir
        .map(|p| resolve_output_dir(&config.repo_root, p, false))
        .transpose()?;

    let mut report = if let Some(path) = rebalance_file {
        let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let input: RebalanceFrictionInput =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        evaluate_transfer_drag(&input, cfg)?
    } else {
        GlobalFrictionReport {
            orders_submitted: false,
            config: cfg,
            total_turnover_usd: 0.,
            total_fee_cost_usd: 0.,
            total_dead_capital_drag_usd: 0.,
            total_all_in_cost_usd: 0.,
            weighted_avg_transfer_hours: None,
            transfer_rows: vec![],
            capacity_rows: vec![],
            live_errors: vec![],
        }
    };

    if let Some(path) = live_targets_file {
        let targets = load_positions(path)?;
        let preflight_cfg = PreflightConfig {
            book_depth: 50,
            ..Default::default()
        };
        let (books, errors) = fetch_live_books(config, &targets, &preflight_cfg)?;
        report.live_errors = errors;
        for b in books {
            report.capacity_rows.push(evaluate_pair_impact(
                &b,
                &DEFAULT_LADDER_USD,
                cfg.max_impact_bps,
                cfg.hold_days,
            )?);
        }
    }

    if let Some(dir) = dest {
        let out = report_directory(&dir)?;
        fs::write(out.join("global_friction.json"), report.json()?)?;
        fs::write(out.join("global_friction.md"), report.markdown()?)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
