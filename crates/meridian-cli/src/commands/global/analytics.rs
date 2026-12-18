use super::MinRegime;
use anyhow::Result;
use meridian_core::{
    config::load_config,
    global::{basis_portfolio::BasisPortfolioConfig, rotate::RotateObjective},
};
use std::path::PathBuf;

#[derive(clap::Args)]
struct PortfolioArgs {
    #[arg(long, required = true, value_name = "PATH")]
    archive_file: Vec<PathBuf>,
    #[arg(long, default_value_t = 100_000.0, allow_negative_numbers = true)]
    capital_usd: f64,
    #[arg(long, default_value_t = 4.0, allow_negative_numbers = true)]
    extra_slip_bps: f64,
    #[arg(long, default_value_t = 25.0, allow_negative_numbers = true)]
    max_per_asset_pct: f64,
    #[arg(long, default_value_t = 40.0, allow_negative_numbers = true)]
    max_per_venue_pct: f64,
    #[arg(long, allow_negative_numbers = true)]
    max_long_venue_pct: Option<f64>,
    #[arg(long, allow_negative_numbers = true)]
    max_short_venue_pct: Option<f64>,
    #[arg(long, default_value_t = 8)]
    max_pairs: usize,
    #[arg(long, default_value_t = 2.0, allow_negative_numbers = true)]
    min_combined_apr_pct: f64,
    #[arg(long, default_value_t = 100.0, allow_negative_numbers = true)]
    max_combined_dd_bps: f64,
    #[arg(long, allow_negative_numbers = true)]
    min_persistence_pct: Option<f64>,
    #[arg(long, allow_negative_numbers = true)]
    max_pair_corr: Option<f64>,
    #[arg(long, allow_negative_numbers = true)]
    max_quote_mismatch_pct: Option<f64>,
    #[arg(long, value_parser=["greedy","inv-vol"], default_value="greedy")]
    weight_mode: String,
    #[arg(long, allow_negative_numbers = true)]
    max_per_pair_pct: Option<f64>,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
    #[arg(long, requires = "reports_dir")]
    export_csv: bool,
}

impl PortfolioArgs {
    fn options(&self, rank_by: &str, min_regime: Option<MinRegime>) -> BasisPortfolioConfig {
        use meridian_core::global::basis_portfolio::{RankBy, WeightMode};
        BasisPortfolioConfig {
            capital_usd: self.capital_usd,
            extra_slip_bps: self.extra_slip_bps,
            max_per_asset_pct: self.max_per_asset_pct,
            max_per_venue_pct: self.max_per_venue_pct,
            max_long_venue_pct: self.max_long_venue_pct,
            max_short_venue_pct: self.max_short_venue_pct,
            max_pairs: self.max_pairs,
            min_combined_apr_pct: self.min_combined_apr_pct,
            max_combined_dd_bps: self.max_combined_dd_bps,
            min_persistence_pct: self.min_persistence_pct,
            max_pair_corr: self.max_pair_corr,
            max_quote_mismatch_pct: self.max_quote_mismatch_pct,
            min_regime: min_regime.map(Into::into),
            weight_mode: if self.weight_mode == "inv-vol" {
                WeightMode::InvVol
            } else {
                WeightMode::Greedy
            },
            max_per_pair_pct: self.max_per_pair_pct,
            rank_by: match rank_by {
                "calmar" => RankBy::Calmar,
                "funding-apr" => RankBy::FundingApr,
                _ => RankBy::Apr,
            },
            export_csv: self.export_csv,
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct GlobalBasisPortfolioArgs {
    #[command(flatten)]
    common: PortfolioArgs,
    #[arg(long, value_enum)]
    min_regime: Option<MinRegime>,
    #[arg(long,default_value="apr",value_parser=["apr","calmar","funding-apr"])]
    rank_by: String,
}

impl GlobalBasisPortfolioArgs {
    fn options(&self) -> BasisPortfolioConfig {
        self.common.options(&self.rank_by, self.min_regime)
    }
}

pub(crate) fn global_basis_portfolio(args: GlobalBasisPortfolioArgs) -> Result<i32> {
    use meridian_core::global::basis_portfolio::run_basis_portfolio;
    let options = args.options();
    let report = run_basis_portfolio(
        &load_config(None)?,
        &args.common.archive_file,
        &options,
        args.common.reports_dir.as_deref(),
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalWalkForwardArgs {
    #[arg(long, default_value_t = 7)]
    train_days: u32,
    #[arg(long, default_value_t = 7)]
    test_days: u32,
    #[arg(long, default_value_t = 7)]
    step_days: u32,
    #[arg(long)]
    carry_over: bool,
    #[arg(long, allow_negative_numbers = true)]
    min_entry_basis_bps: Option<f64>,
    #[command(flatten)]
    portfolio: GlobalBasisPortfolioArgs,
}

pub(crate) fn global_walk_forward(args: GlobalWalkForwardArgs) -> Result<i32> {
    use meridian_core::global::walk_forward::{run_walk_forward, WalkForwardConfig};
    let options = WalkForwardConfig {
        train_days: args.train_days,
        test_days: args.test_days,
        step_days: args.step_days,
        carry_over: args.carry_over,
        min_entry_basis_bps: args.min_entry_basis_bps,
        portfolio: args.portfolio.options(),
    };
    let report = run_walk_forward(
        &load_config(None)?,
        &args.portfolio.common.archive_file,
        &options,
        args.portfolio.common.reports_dir.as_deref(),
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalRotateArgs {
    #[command(flatten)]
    portfolio: PortfolioArgs,
    #[arg(long, default_value = "funding-apr", value_parser = ["apr", "calmar", "funding-apr"])]
    rank_by: String,
    #[arg(long, default_value = "3,7,14", value_name = "CSV")]
    cadence_days: String,
    #[arg(long, default_value = "7,14", value_name = "CSV")]
    train_days: String,
    #[arg(
        long,
        default_value = "all,spiky,mean-reverting,persistent",
        value_name = "CSV"
    )]
    regime_grid: String,
    #[arg(long, default_value_t = 3., allow_negative_numbers = true)]
    perp_leverage: f64,
    #[arg(long, default_value_t = 25., allow_negative_numbers = true)]
    min_liq_distance_pct: f64,
    #[arg(long, default_value_t = 6., allow_negative_numbers = true)]
    opportunity_apr_pct: f64,
    #[arg(
        long,
        default_value = "rorm-calmar",
        value_name = "rorm-calmar|rorm-apr|net-apr|calmar"
    )]
    objective: RotateObjective,
    #[arg(long, allow_negative_numbers = true)]
    min_entry_basis_bps: Option<f64>,
    #[arg(long)]
    json: bool,
}

pub(crate) fn global_rotate(args: GlobalRotateArgs) -> Result<i32> {
    use meridian_core::global::rotate::{parse_days, parse_regime_grid, run_rotate, RotateConfig};
    let cfg = RotateConfig {
        cadence_days: parse_days(&args.cadence_days, "cadence-days")?,
        train_days: parse_days(&args.train_days, "train-days")?,
        regime_grid: parse_regime_grid(&args.regime_grid)?,
        perp_leverage: args.perp_leverage,
        min_liquidation_distance_pct: args.min_liq_distance_pct,
        opportunity_apr_pct: args.opportunity_apr_pct,
        objective: args.objective,
        portfolio: args.portfolio.options(&args.rank_by, None),
        min_entry_basis_bps: args.min_entry_basis_bps,
        export_csv: args.portfolio.export_csv,
    };
    let report = run_rotate(
        &load_config(None)?,
        &args.portfolio.archive_file,
        &cfg,
        args.portfolio.reports_dir.as_deref(),
    )?;
    let output = if args.json {
        report.json()?
    } else {
        report.markdown()?
    };
    println!("{output}");
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalScorecardArgs {
    #[arg(long, required = true)]
    archive_file: Vec<PathBuf>,
    #[arg(long, default_value_t = 7)]
    window_days: u32,
    #[arg(long, default_value_t = 4.0)]
    extra_slip_bps: f64,
    #[arg(long, default_value_t = 2.0, allow_negative_numbers = true)]
    min_apr_pct: f64,
    #[arg(long, default_value_t = 50.0)]
    max_dd_bps: f64,
    #[arg(long, default_value_t = 60.0)]
    min_persistence_pct: f64,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
    #[arg(long)]
    export_csv: bool,
}

pub(crate) fn global_scorecard(args: GlobalScorecardArgs) -> Result<i32> {
    use meridian_core::global::scorecard::{run_scorecard, ScorecardConfig};
    let config = ScorecardConfig {
        window_days: args.window_days,
        extra_slip_bps: args.extra_slip_bps,
        min_apr_pct: args.min_apr_pct,
        max_dd_bps: args.max_dd_bps,
        min_persistence_pct: args.min_persistence_pct,
        export_csv: args.export_csv,
    };
    let report = run_scorecard(
        &load_config(None)?,
        &args.archive_file,
        &config,
        args.reports_dir.as_deref(),
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalCorrelationArgs {
    #[arg(long, required = true)]
    archive_file: Vec<PathBuf>,
    #[arg(long)]
    portfolio: Option<PathBuf>,
    #[arg(long, default_value_t = 12)]
    top_pairs: usize,
    #[arg(long, default_value_t = 4., allow_negative_numbers = true)]
    extra_slip_bps: f64,
    #[arg(long, default_value_t = 0.75, allow_negative_numbers = true)]
    redundancy_threshold: f64,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
}

pub(crate) fn global_correlation(args: GlobalCorrelationArgs) -> Result<i32> {
    use meridian_core::global::correlation::{run_correlation, CorrelationConfig};
    let report = run_correlation(
        &load_config(None)?,
        &CorrelationConfig {
            archive_files: args.archive_file,
            portfolio_file: args.portfolio,
            top_pairs: args.top_pairs,
            extra_slip_bps: args.extra_slip_bps,
            redundancy_threshold: args.redundancy_threshold,
        },
        args.reports_dir.as_deref(),
    )?;
    println!(
        "{}",
        if args.json {
            report.json()?
        } else {
            report.markdown()?
        }
    );
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalRegimeArgs {
    #[arg(long, required = true)]
    archive_file: Vec<PathBuf>,
    #[arg(long, default_value_t = 4., allow_negative_numbers = true)]
    extra_slip_bps: f64,
    #[arg(long, default_value_t = 7)]
    min_days: usize,
    #[arg(long, default_value_t = 25)]
    top: usize,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
}

pub(crate) fn global_regime(args: GlobalRegimeArgs) -> Result<i32> {
    use meridian_core::global::regime::{run_regime, RegimeConfig};
    let r = run_regime(
        &load_config(None)?,
        &args.archive_file,
        RegimeConfig {
            min_days: args.min_days,
            extra_slip_bps: args.extra_slip_bps,
        },
        args.top,
        args.reports_dir.as_deref(),
    )?;
    println!(
        "{}",
        if args.json {
            serde_json::to_string_pretty(&r)?
        } else {
            r.markdown(args.top)?
        }
    );
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalMarginArgs {
    #[arg(long)]
    portfolio_file: PathBuf,
    #[arg(long, default_value_t = 3., allow_negative_numbers = true)]
    perp_leverage: f64,
    #[arg(long, default_value_t = 25., allow_negative_numbers = true)]
    min_liq_distance_pct: f64,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
}

pub(crate) fn global_margin(args: GlobalMarginArgs) -> Result<i32> {
    use meridian_core::global::margin::{run_margin, MarginConfig};
    let r = run_margin(
        &args.portfolio_file,
        MarginConfig {
            perp_target_leverage: args.perp_leverage,
            min_liquidation_distance_pct: args.min_liq_distance_pct,
            ..Default::default()
        },
        &load_config(None)?.repo_root,
        args.reports_dir.as_deref(),
    )?;
    let output = if args.json { r.json()? } else { r.markdown()? };
    println!("{output}");
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalTreasuryArgs {
    #[arg(long, value_name = "PATH")]
    portfolio_file: PathBuf,
    #[arg(long, default_value_t = 3., allow_negative_numbers = true)]
    perp_leverage: f64,
    #[arg(long)]
    json: bool,
    #[arg(long, value_name = "DIR")]
    reports_dir: Option<PathBuf>,
    /// Omit to show funding requirements with zero starting cash.
    #[arg(long, value_name = "PATH")]
    balances_file: Option<PathBuf>,
    #[arg(long, default_value_t = 20., allow_negative_numbers = true)]
    perp_reserve_buffer_pct: f64,
    #[arg(long, default_value_t = 6., allow_negative_numbers = true)]
    opportunity_apr_pct: f64,
    #[arg(long, default_value_t = 50., allow_negative_numbers = true)]
    min_transfer_usd: f64,
}

pub(crate) fn global_treasury(args: GlobalTreasuryArgs) -> Result<i32> {
    use meridian_core::global::treasury::{run_treasury, TreasuryConfig};
    let r = run_treasury(
        &args.portfolio_file,
        args.balances_file.as_deref(),
        TreasuryConfig {
            perp_leverage: args.perp_leverage,
            perp_reserve_buffer_pct: args.perp_reserve_buffer_pct,
            opportunity_apr_pct: args.opportunity_apr_pct,
            min_transfer_usd: args.min_transfer_usd,
        },
        &meridian_core::config::default_repo_root()?,
        args.reports_dir.as_deref(),
    )?;
    let output = if args.json { r.json()? } else { r.markdown()? };
    println!("{output}");
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalFrictionArgs {
    #[arg(long)]
    rebalance_file: Option<PathBuf>,
    #[arg(long)]
    live_targets: Option<PathBuf>,
    #[arg(long, default_value_t = 6., allow_negative_numbers = true)]
    opportunity_apr_pct: f64,
    #[arg(long, default_value_t = 10., allow_negative_numbers = true)]
    max_impact_bps: f64,
    #[arg(long, default_value_t = 30., allow_negative_numbers = true)]
    hold_days: f64,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
}

pub(crate) fn global_friction(args: GlobalFrictionArgs) -> Result<i32> {
    use meridian_core::global::friction::{run_friction, FrictionConfig};
    let r = run_friction(
        &load_config(None)?,
        args.rebalance_file.as_deref(),
        args.live_targets.as_deref(),
        FrictionConfig {
            opportunity_apr_pct: args.opportunity_apr_pct,
            max_impact_bps: args.max_impact_bps,
            hold_days: args.hold_days,
        },
        args.reports_dir.as_deref(),
    )?;
    let output = if args.json { r.json()? } else { r.markdown()? };
    println!("{output}");
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalDashboardArgs {
    #[arg(long, value_parser = clap::value_parser!(u64).range(5..))]
    refresh_secs: Option<u64>,
    #[arg(long)]
    compare_paper_dir: Vec<PathBuf>,
    #[arg(long)]
    compare_cycle_dir: Vec<PathBuf>,
    #[arg(long)]
    cycle_dir: Option<PathBuf>,
    #[arg(long)]
    paper_dir: Option<PathBuf>,
    #[arg(long)]
    friction_file: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
}

pub(crate) fn global_dashboard(args: GlobalDashboardArgs) -> Result<i32> {
    use meridian_core::global::dashboard::{
        render_dashboard_html, run_dashboard_with_options, DashboardOptions,
    };
    let out = run_dashboard_with_options(
        &load_config(None)?.repo_root,
        args.cycle_dir.as_deref(),
        args.paper_dir.as_deref(),
        args.friction_file.as_deref(),
        args.reports_dir.as_deref(),
        &DashboardOptions {
            refresh_secs: args.refresh_secs,
            compare_paper_dir: args.compare_paper_dir,
            compare_cycle_dir: args.compare_cycle_dir,
        },
    )?;
    if args.json || args.reports_dir.is_some() {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!("{}", render_dashboard_html(&out.bundle)?);
    }
    Ok(0)
}
