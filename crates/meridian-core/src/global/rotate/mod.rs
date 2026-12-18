//! Compare causal, carry-over walk-forward schedules on cached basis archives.
mod engine;
mod report;
#[cfg(test)]
mod tests;

use super::{
    basis_carry::validate_entry_basis,
    basis_portfolio::{load_basis_archives, BasisPortfolioConfig, RankBy},
    margin::MarginConfig,
    regime::RegimeClass,
};
use crate::{download::report_directory, venues::paths::resolve_output_dir, Config};
use anyhow::{bail, ensure, Context, Result};
pub use engine::evaluate_rotation_grid;
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RotateObjective {
    #[default]
    RormCalmar,
    RormApr,
    NetApr,
    Calmar,
}

impl std::str::FromStr for RotateObjective {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "rorm-calmar" => Ok(Self::RormCalmar),
            "rorm-apr" => Ok(Self::RormApr),
            "net-apr" => Ok(Self::NetApr),
            "calmar" => Ok(Self::Calmar),
            _ => bail!("objective must be rorm-calmar, rorm-apr, net-apr or calmar"),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct RotateConfig {
    pub cadence_days: Vec<u32>,
    pub train_days: Vec<u32>,
    pub regime_grid: Vec<Option<RegimeClass>>,
    pub perp_leverage: f64,
    pub min_liquidation_distance_pct: f64,
    pub opportunity_apr_pct: f64,
    pub objective: RotateObjective,
    pub portfolio: BasisPortfolioConfig,
    pub min_entry_basis_bps: Option<f64>,
    pub export_csv: bool,
}

impl Default for RotateConfig {
    fn default() -> Self {
        use RegimeClass::*;
        Self {
            cadence_days: vec![3, 7, 14],
            train_days: vec![7, 14],
            regime_grid: vec![None, Some(Spiky), Some(MeanReverting), Some(Persistent)],
            perp_leverage: 3.,
            min_liquidation_distance_pct: 25.,
            opportunity_apr_pct: 6.,
            objective: RotateObjective::default(),
            portfolio: BasisPortfolioConfig {
                rank_by: RankBy::FundingApr,
                ..Default::default()
            },
            min_entry_basis_bps: None,
            export_csv: false,
        }
    }
}

pub fn parse_days(csv: &str, flag: &str) -> Result<Vec<u32>> {
    let mut days = csv
        .split(',')
        .map(|s| {
            s.trim()
                .parse::<u32>()
                .with_context(|| format!("invalid {flag} value {s:?}"))
        })
        .collect::<Result<Vec<_>>>()?;
    normalize_days(&mut days, flag)?;
    Ok(days)
}

fn normalize_days(days: &mut Vec<u32>, flag: &str) -> Result<()> {
    ensure!(
        !days.is_empty() && !days.contains(&0),
        "{flag} requires at least one value and all values must be >= 1"
    );
    days.sort_unstable();
    days.dedup();
    Ok(())
}

pub fn parse_regime_grid(csv: &str) -> Result<Vec<Option<RegimeClass>>> {
    csv.split(',')
        .map(|s| {
            Ok(match s.trim() {
                "all" => None,
                "spiky" => Some(RegimeClass::Spiky),
                "mean-reverting" => Some(RegimeClass::MeanReverting),
                "persistent" => Some(RegimeClass::Persistent),
                "structural" => Some(RegimeClass::Structural),
                _ => bail!("invalid regime-grid value {s:?}"),
            })
        })
        .collect()
}

impl RotateConfig {
    fn margin(&self) -> MarginConfig {
        MarginConfig {
            perp_target_leverage: self.perp_leverage,
            min_liquidation_distance_pct: self.min_liquidation_distance_pct,
            ..Default::default()
        }
    }

    fn normalized(&self) -> Result<Self> {
        let mut cfg = self.clone();
        normalize_days(&mut cfg.cadence_days, "cadence-days")?;
        normalize_days(&mut cfg.train_days, "train-days")?;
        ensure!(
            !cfg.regime_grid.is_empty() && !cfg.regime_grid.contains(&Some(RegimeClass::Negative)),
            "invalid regime-grid"
        );
        let mut seen = std::collections::BTreeSet::new();
        cfg.regime_grid.retain(|r| seen.insert(*r));
        cfg.margin().validate()?;
        ensure!(
            cfg.opportunity_apr_pct.is_finite() && cfg.opportunity_apr_pct >= 0.,
            "opportunity-apr-pct must be finite and nonnegative"
        );
        validate_entry_basis(cfg.min_entry_basis_bps)?;
        cfg.portfolio.validate()?;
        Ok(cfg)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RotationScheduleRow {
    pub cadence_days: u32,
    pub train_days: u32,
    pub min_regime: Option<RegimeClass>,
    pub folds_evaluated: usize,
    pub oos_span_days: f64,
    pub raw_oos_net_usd: f64,
    pub total_transfer_drag_usd: f64,
    pub net_oos_after_transfer_usd: f64,
    pub net_oos_apr_pct: f64,
    pub worst_fold_oos_dd_bps: f64,
    pub avg_required_margin_usd: f64,
    pub peak_required_margin_usd: f64,
    pub worst_liq_distance_pct: Option<f64>,
    pub all_folds_within_liq_buffer: bool,
    pub return_on_margin_apr_pct: Option<f64>,
    pub calmar: Option<f64>,
    pub rorm_calmar: Option<f64>,
}

#[derive(Serialize)]
pub struct SkippedSchedule {
    pub cadence_days: u32,
    pub train_days: u32,
    pub min_regime: Option<RegimeClass>,
    pub reason: String,
}

#[derive(Serialize)]
pub struct GlobalRotateReport {
    pub orders_submitted: bool,
    pub config: RotateConfig,
    pub best_schedule: Option<RotationScheduleRow>,
    pub schedules: Vec<RotationScheduleRow>,
    pub skipped_schedules: Vec<SkippedSchedule>,
    pub report_dir: Option<PathBuf>,
    pub csv_path: Option<PathBuf>,
}

pub fn run_rotate(
    config: &Config,
    inputs: &[PathBuf],
    cfg: &RotateConfig,
    reports_dir: Option<&Path>,
) -> Result<GlobalRotateReport> {
    let cfg = cfg.normalized()?;
    ensure!(
        !inputs.is_empty(),
        "at least one --archive-file is required"
    );
    ensure!(
        !cfg.export_csv || reports_dir.is_some(),
        "export-csv requires reports-dir"
    );
    let destination = reports_dir
        .map(|dir| resolve_output_dir(&config.repo_root, dir, false))
        .transpose()?;
    let archives = load_basis_archives(config, inputs)?;
    let mut report = engine::evaluate(&archives, cfg)?;
    if let Some(destination) = destination {
        let dir = report_directory(&destination)?;
        report.report_dir = Some(dir.clone());
        if report.config.export_csv {
            let path = dir.join("global_rotate.csv");
            fs::write(&path, report.csv())?;
            report.csv_path = Some(path);
        }
        fs::write(dir.join("global_rotate.json"), report.json()?)?;
        fs::write(dir.join("global_rotate.md"), report.markdown()?)?;
    }
    Ok(report)
}
