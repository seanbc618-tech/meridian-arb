//! Pure zero-IO asymmetric margin, liquidation distance, and rally top-up engine.

pub mod tiers;

use super::model::is_spot_venue;
use crate::{download::report_directory, venues::paths::resolve_output_dir};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{fmt::Write, fs, path::Path};
pub use tiers::{venue_margin_tier, VenueMarginTier};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct MarginConfig {
    pub perp_target_leverage: f64,
    pub min_liquidation_distance_pct: f64,
    pub rally_shock_pcts: [f64; 3],
}

impl Default for MarginConfig {
    fn default() -> Self {
        Self {
            perp_target_leverage: 3.,
            min_liquidation_distance_pct: 25.,
            rally_shock_pcts: [20., 35., 50.],
        }
    }
}

impl MarginConfig {
    pub fn validate(self) -> Result<()> {
        ensure!(
            self.perp_target_leverage.is_finite()
                && self.perp_target_leverage > 1.
                && self.perp_target_leverage <= 20.,
            "perp-leverage must be in (1, 20]"
        );
        ensure!(
            self.min_liquidation_distance_pct.is_finite()
                && self.min_liquidation_distance_pct > 0.
                && self.min_liquidation_distance_pct < 100.,
            "min-liq-distance-pct must be in (0, 100)"
        );
        ensure!(
            self.rally_shock_pcts
                .iter()
                .all(|s| s.is_finite() && *s > 0. && *s < 100.)
                && self.rally_shock_pcts[0] < self.rally_shock_pcts[1]
                && self.rally_shock_pcts[1] < self.rally_shock_pcts[2],
            "rally shocks must be strictly increasing in (0, 100)"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct MarginPortfolio {
    pub capital_usd: f64,
    pub allocated_capital_usd: f64,
    pub allocations: Vec<MarginAllocation>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MarginAllocation {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub notional_usd: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PositionMarginRow {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub notional_usd: f64,
    pub long_is_spot: bool,
    pub long_tier: u8,
    pub short_tier: u8,
    pub long_imr: f64,
    pub long_mmr: f64,
    pub short_imr: f64,
    pub short_mmr: f64,
    pub long_margin_usd: f64,
    pub short_margin_usd: f64,
    pub total_required_margin_usd: f64,
    pub capital_efficiency_ratio: f64,
    pub long_liq_distance_pct: Option<f64>,
    pub short_liq_distance_pct: Option<f64>,
    pub min_leg_liq_distance_pct: Option<f64>,
    pub within_liq_buffer: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DirectionalShockRow {
    pub id: String,
    pub direction: String,
    pub shock_pct: f64,
    pub legs_liquidated: usize,
    pub maintenance_deficit_usd: f64,
    pub initial_topup_usd: f64,
    pub reserve_covers_maintenance: bool,
    pub reserve_covers_initial_topup: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GlobalMarginReport {
    pub orders_submitted: bool,
    pub config: MarginConfig,
    pub capital_usd: f64,
    pub allocated_notional_usd: f64,
    pub total_required_margin_usd: f64,
    pub unallocated_reserve_usd: f64,
    pub margin_deficit_usd: f64,
    pub effective_leverage: f64,
    pub portfolio_capital_efficiency: Option<f64>,
    pub worst_liq_distance_pct: Option<f64>,
    pub all_within_liq_buffer: bool,
    pub positions: Vec<PositionMarginRow>,
    pub directional_shocks: Vec<DirectionalShockRow>,
}

fn clean_zero(v: f64) -> f64 {
    if v.abs() < 1e-12 {
        0.
    } else {
        v
    }
}

fn short_liq_distance_pct(margin_ratio: f64, mmr: f64) -> f64 {
    clean_zero((((margin_ratio - mmr) / (1. + mmr)).max(0.)) * 100.)
}

fn long_liq_distance_pct(margin_ratio: f64, mmr: f64) -> f64 {
    clean_zero((((margin_ratio - mmr) / (1. - mmr)).clamp(0., 1.)) * 100.)
}

pub fn evaluate_margin(
    portfolio: &MarginPortfolio,
    cfg: MarginConfig,
) -> Result<GlobalMarginReport> {
    cfg.validate()?;
    ensure!(
        portfolio.capital_usd.is_finite() && portfolio.capital_usd > 0.,
        "capital must be finite and positive"
    );
    ensure!(
        portfolio.allocated_capital_usd.is_finite() && portfolio.allocated_capital_usd >= 0.,
        "allocated capital must be finite and nonnegative"
    );

    let mut positions = Vec::with_capacity(portfolio.allocations.len());
    let mut total_notional = 0.;
    let mut total_margin = 0.;
    let mut worst_liq: Option<f64> = None;

    for alloc in &portfolio.allocations {
        ensure!(
            alloc.notional_usd.is_finite() && alloc.notional_usd >= 0.,
            "allocation notional must be finite and nonnegative"
        );
        ensure!(
            !is_spot_venue(&alloc.short_venue),
            "spot short is unsupported in margin evaluation: {}",
            alloc.short_venue
        );
        if alloc.notional_usd == 0. {
            continue;
        }
        let long_t = venue_margin_tier(&alloc.long_venue, alloc.notional_usd)?;
        let short_t = venue_margin_tier(&alloc.short_venue, alloc.notional_usd)?;
        ensure!(!short_t.is_spot, "spot short is unsupported");

        let (long_m_ratio, long_liq) = if long_t.is_spot {
            (1., None)
        } else {
            let eff = cfg.perp_target_leverage.min(long_t.max_leverage);
            let m = (1. / eff).max(long_t.initial_margin_rate);
            (
                m,
                Some(long_liq_distance_pct(m, long_t.maintenance_margin_rate)),
            )
        };
        let short_eff = cfg.perp_target_leverage.min(short_t.max_leverage);
        let short_m_ratio = (1. / short_eff).max(short_t.initial_margin_rate);
        let short_liq = Some(short_liq_distance_pct(
            short_m_ratio,
            short_t.maintenance_margin_rate,
        ));

        let long_margin_usd = alloc.notional_usd * long_m_ratio;
        let short_margin_usd = alloc.notional_usd * short_m_ratio;
        let req_margin = long_margin_usd + short_margin_usd;
        ensure!(req_margin.is_finite() && req_margin > 0., "margin overflow");

        let min_leg = match (long_liq, short_liq) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        if let Some(d) = min_leg {
            worst_liq = Some(worst_liq.map_or(d, |w| w.min(d)));
        }
        let within_liq_buffer =
            min_leg.is_none_or(|d| d + 1e-12 >= cfg.min_liquidation_distance_pct);

        total_notional += alloc.notional_usd;
        total_margin += req_margin;
        positions.push(PositionMarginRow {
            canonical_asset: alloc.canonical_asset.clone(),
            long_venue: alloc.long_venue.clone(),
            short_venue: alloc.short_venue.clone(),
            notional_usd: alloc.notional_usd,
            long_is_spot: long_t.is_spot,
            long_tier: long_t.tier,
            short_tier: short_t.tier,
            long_imr: long_m_ratio,
            long_mmr: long_t.maintenance_margin_rate,
            short_imr: short_m_ratio,
            short_mmr: short_t.maintenance_margin_rate,
            long_margin_usd,
            short_margin_usd,
            total_required_margin_usd: req_margin,
            capital_efficiency_ratio: alloc.notional_usd / req_margin,
            long_liq_distance_pct: long_liq,
            short_liq_distance_pct: short_liq,
            min_leg_liq_distance_pct: min_leg,
            within_liq_buffer,
        });
    }

    let reserve = clean_zero((portfolio.capital_usd - total_margin).max(0.));
    let deficit = clean_zero((total_margin - portfolio.capital_usd).max(0.));
    let effective_leverage = total_notional / portfolio.capital_usd;
    let efficiency = (total_margin > 0.).then(|| total_notional / total_margin);
    let all_within = positions.iter().all(|p| p.within_liq_buffer) && deficit == 0.;

    let mut shocks = Vec::with_capacity(6);
    for (dir, up) in [("rally_up", true), ("crash_down", false)] {
        for &pct in &cfg.rally_shock_pcts {
            let r = pct / 100.;
            let mut liq_count = 0usize;
            let mut maint_def = 0.;
            let mut init_topup = 0.;
            for p in &positions {
                if up {
                    let post_eq = p.short_margin_usd - p.notional_usd * r;
                    let post_notional = p.notional_usd * (1. + r);
                    let req_maint = p.short_mmr * post_notional;
                    let req_init = p.short_imr * post_notional;
                    if post_eq <= req_maint + 1e-12 {
                        liq_count += 1;
                    }
                    maint_def += (req_maint - post_eq).max(0.);
                    init_topup += (req_init - post_eq).max(0.);
                } else if !p.long_is_spot {
                    let post_eq = p.long_margin_usd - p.notional_usd * r;
                    let post_notional = p.notional_usd * (1. - r);
                    let req_maint = p.long_mmr * post_notional;
                    let req_init = p.long_imr * post_notional;
                    if post_eq <= req_maint + 1e-12 {
                        liq_count += 1;
                    }
                    maint_def += (req_maint - post_eq).max(0.);
                    init_topup += (req_init - post_eq).max(0.);
                }
            }
            maint_def = clean_zero(maint_def);
            init_topup = clean_zero(init_topup);
            shocks.push(DirectionalShockRow {
                id: format!("{dir}_{pct:.0}pct"),
                direction: dir.into(),
                shock_pct: pct,
                legs_liquidated: liq_count,
                maintenance_deficit_usd: maint_def,
                initial_topup_usd: init_topup,
                reserve_covers_maintenance: reserve + 1e-9 >= maint_def,
                reserve_covers_initial_topup: reserve + 1e-9 >= init_topup,
            });
        }
    }

    Ok(GlobalMarginReport {
        orders_submitted: false,
        config: cfg,
        capital_usd: portfolio.capital_usd,
        allocated_notional_usd: total_notional,
        total_required_margin_usd: total_margin,
        unallocated_reserve_usd: reserve,
        margin_deficit_usd: deficit,
        effective_leverage,
        portfolio_capital_efficiency: efficiency,
        worst_liq_distance_pct: worst_liq,
        all_within_liq_buffer: all_within,
        positions,
        directional_shocks: shocks,
    })
}

impl GlobalMarginReport {
    pub fn json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn markdown(&self) -> Result<String> {
        let mut out = format!(
            "# Global margin & liquidation audit\n\n\
            Capital USD {:.2} · Notional USD {:.2} · Required margin USD {:.2} · Reserve USD {:.2} · Margin deficit USD {:.2}.\n\n\
            Target perp leverage {:.2}x · Worst liquidation distance {} · All within {:.1}% buffer: {}.\n\n\
            | Asset | Route | Notional USD | Long margin | Short margin | Total margin | Efficiency | Long liq % | Short liq % | Buffer OK |\n\
            |---|---|---:|---:|---:|---:|---:|---:|---:|---|\n",
            self.capital_usd,
            self.allocated_notional_usd,
            self.total_required_margin_usd,
            self.unallocated_reserve_usd,
            self.margin_deficit_usd,
            self.config.perp_target_leverage,
            self.worst_liq_distance_pct
                .map_or_else(|| "—".into(), |v| format!("{v:.2}%")),
            self.config.min_liquidation_distance_pct,
            if self.all_within_liq_buffer { "yes" } else { "no" },
        );
        let opt = |v: Option<f64>| v.map_or_else(|| "—".into(), |x| format!("{x:.2}"));
        for p in &self.positions {
            writeln!(
                out,
                "| {} | {} → {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2}x | {} | {} | {} |",
                p.canonical_asset,
                p.long_venue,
                p.short_venue,
                p.notional_usd,
                p.long_margin_usd,
                p.short_margin_usd,
                p.total_required_margin_usd,
                p.capital_efficiency_ratio,
                opt(p.long_liq_distance_pct),
                opt(p.short_liq_distance_pct),
                if p.within_liq_buffer { "yes" } else { "no" },
            )?;
        }
        writeln!(
            out,
            "\n## Directional rally & crash top-up shocks\n\n\
            | Scenario | Shock % | Legs liquidated | Maint deficit USD | Initial top-up USD | Reserve covers maint | Reserve covers top-up |\n\
            |---|---:|---:|---:|---:|---|---|\n"
        )?;
        for s in &self.directional_shocks {
            writeln!(
                out,
                "| {} | {:.1} | {} | {:.2} | {:.2} | {} | {} |",
                s.id,
                s.shock_pct,
                s.legs_liquidated,
                s.maintenance_deficit_usd,
                s.initial_topup_usd,
                if s.reserve_covers_maintenance {
                    "yes"
                } else {
                    "no"
                },
                if s.reserve_covers_initial_topup {
                    "yes"
                } else {
                    "no"
                },
            )?;
        }
        Ok(out)
    }
}

pub fn run_margin(
    portfolio_path: &Path,
    cfg: MarginConfig,
    repo_root: &Path,
    reports_dir: Option<&Path>,
) -> Result<GlobalMarginReport> {
    cfg.validate()?;
    let dest = reports_dir
        .map(|p| resolve_output_dir(repo_root, p, false))
        .transpose()?;
    let bytes =
        fs::read(portfolio_path).with_context(|| format!("read {}", portfolio_path.display()))?;
    let portfolio: MarginPortfolio = serde_json::from_slice(&bytes)
        .with_context(|| format!("parse {}", portfolio_path.display()))?;
    let report = evaluate_margin(&portfolio, cfg)?;
    if let Some(dir) = dest {
        let out = report_directory(&dir)?;
        fs::write(out.join("global_margin.json"), report.json()?)?;
        fs::write(out.join("global_margin.md"), report.markdown()?)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
