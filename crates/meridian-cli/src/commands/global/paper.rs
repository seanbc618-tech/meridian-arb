use anyhow::Result;
use meridian_core::{
    config::load_config,
    global::{
        calibrate::{run_calibrate, CalibrateConfig},
        notify::{parse_severity, NotifyFormat, Severity},
        paper::{
            hook::PaperNotifyHook, pack::pack_paper_snapshots, report, runtime,
            PaperConfigOverrides,
        },
    },
};
use std::path::PathBuf;

#[derive(clap::Args)]
pub(crate) struct GlobalPaperArgs {
    #[arg(
        long,
        required_unless_present = "replay_snapshots",
        conflicts_with = "replay_snapshots"
    )]
    targets_file: Option<PathBuf>,
    #[arg(long, conflicts_with_all = ["targets_file", "resume_dir", "max_polls", "stop_on_hard_circuit"])]
    replay_snapshots: Option<PathBuf>,
    #[arg(
        long,
        required_unless_present = "resume_dir",
        conflicts_with = "resume_dir"
    )]
    reports_dir: Option<PathBuf>,
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    #[arg(long, default_value_t = 60)]
    interval_seconds: u64,
    #[arg(long, default_value_t = 3600)]
    duration_seconds: u64,
    #[arg(long)]
    max_polls: Option<u64>,
    #[arg(long)]
    stop_on_hard_circuit: bool,
    /// Revalidate the targets file before each live poll, retaining the last valid set on error.
    #[arg(long, conflicts_with = "replay_snapshots")]
    hot_reload_targets: bool,
    /// Send live circuit, forced close and stop notifications to this HTTP(S) endpoint.
    #[arg(long, value_name = "URL", conflicts_with = "replay_snapshots")]
    notify_webhook_url: Option<String>,
    #[arg(
        long,
        default_value = "generic",
        value_name = "generic|slack|telegram",
        requires = "notify_webhook_url",
        conflicts_with = "replay_snapshots"
    )]
    notify_format: NotifyFormat,
    #[arg(long, default_value = "warn", value_parser = parse_severity, value_name = "ok|warn|critical",
        requires = "notify_webhook_url", conflicts_with = "replay_snapshots")]
    notify_min_severity: Severity,
    #[arg(
        long,
        allow_negative_numbers = true,
        value_name = "ID",
        requires = "notify_webhook_url",
        conflicts_with = "replay_snapshots"
    )]
    notify_telegram_chat_id: Option<String>,
    #[arg(long, allow_negative_numbers = true)]
    max_hold_dd_bps: Option<f64>,
    /// Measure the position stop by unrealized loss from entry instead of drawdown from peak
    /// unrealized profit. Portfolio soft and hard circuits are unchanged.
    #[arg(long)]
    position_dd_from_entry: bool,
    #[arg(long, allow_negative_numbers = true)]
    exit_live_apr_pct: Option<f64>,
    #[arg(long, allow_negative_numbers = true)]
    min_live_apr_pct: Option<f64>,
    #[arg(long, allow_negative_numbers = true)]
    min_live_exec_spread_bps: Option<f64>,
    #[arg(long)]
    exit_confirm_polls: Option<u32>,
    #[arg(long)]
    reentry_cooldown_secs: Option<u64>,
    #[arg(long)]
    min_hold_secs: Option<u64>,
    /// Minimum open or partial rebalance size in USD (default 0). Full exits are exempt.
    #[arg(long, allow_negative_numbers = true, value_name = "USD")]
    min_trade_notional_usd: Option<f64>,
}

pub(crate) fn global_paper(args: GlobalPaperArgs) -> Result<i32> {
    let config = load_config(None)?;
    let overrides = PaperConfigOverrides {
        max_hold_dd_bps: args.max_hold_dd_bps,
        position_dd_from_entry: args.position_dd_from_entry.then_some(true),
        exit_live_apr_pct: args.exit_live_apr_pct,
        min_live_apr_pct: args.min_live_apr_pct,
        min_live_exec_spread_bps: args.min_live_exec_spread_bps,
        exit_confirm_polls: args.exit_confirm_polls,
        reentry_cooldown_secs: args.reentry_cooldown_secs,
        min_hold_secs: args.min_hold_secs,
        min_trade_notional_usd: args.min_trade_notional_usd,
    };
    let dir = match (args.replay_snapshots, args.targets_file) {
        (Some(input), None) => runtime::replay_with_overrides(
            &config,
            &input,
            args.reports_dir
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("missing reports-dir"))?,
            &overrides,
        )?,
        (None, Some(input)) => runtime::run_live(
            &config,
            &input,
            args.reports_dir.as_deref(),
            args.resume_dir.as_deref(),
            &runtime::PaperRunOptions {
                interval_seconds: args.interval_seconds,
                duration_seconds: args.duration_seconds,
                max_polls: args.max_polls,
                stop_on_hard_circuit: args.stop_on_hard_circuit,
                hot_reload_targets: args.hot_reload_targets,
                notify: args.notify_webhook_url.map(|webhook_url| PaperNotifyHook {
                    webhook_url,
                    format: args.notify_format,
                    min_severity: args.notify_min_severity,
                    telegram_chat_id: args.notify_telegram_chat_id,
                }),
                config_overrides: overrides,
            },
        )?,
        _ => anyhow::bail!("choose targets-file or replay-snapshots"),
    };
    println!("{}", dir.display());
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalPaperPackArgs {
    /// Repeat in chronological order for each run directory or snapshot file.
    #[arg(long, required = true, value_name = "PATH")]
    input: Vec<PathBuf>,
    #[arg(long, value_name = "PATH")]
    output: PathBuf,
    #[arg(long, allow_negative_numbers = true)]
    start_ms: Option<i64>,
    #[arg(long, allow_negative_numbers = true)]
    end_ms: Option<i64>,
    #[arg(long, value_delimiter = ',', value_name = "CSV")]
    assets: Option<Vec<String>>,
}

pub(crate) fn global_paper_pack(args: GlobalPaperPackArgs) -> Result<i32> {
    let summary = pack_paper_snapshots(
        &load_config(None)?,
        &args.input,
        args.start_ms,
        args.end_ms,
        args.assets.as_deref(),
        &args.output,
    )?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalPaperReportArgs {
    #[arg(long)]
    run_dir: PathBuf,
    #[arg(long)]
    reports_dir: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

pub(crate) fn global_paper_report(args: GlobalPaperReportArgs) -> Result<i32> {
    let config = load_config(None)?;
    let report = report::write_report(
        &config,
        &args.run_dir,
        args.reports_dir.as_deref().unwrap_or(&args.run_dir),
    )?;
    println!(
        "{}",
        if args.json {
            serde_json::to_string_pretty(&report)?
        } else {
            report.markdown()?
        }
    );
    Ok(0)
}

#[derive(clap::Args)]
pub(crate) struct GlobalCalibrateArgs {
    /// Repeat for each run directory or snapshots.jsonl file.
    #[arg(long, required = true, value_name = "PATH")]
    input: Vec<PathBuf>,
    /// Per-route round-trip cost percentile (50 to 99.9).
    #[arg(long, default_value_t = CalibrateConfig::default().quantile_pct)]
    quantile_pct: f64,
    /// Minimum observations per route for a recommendation.
    #[arg(long, default_value_t = CalibrateConfig::default().min_samples_per_route)]
    min_samples: usize,
    #[arg(long)]
    json: bool,
    #[arg(long, value_name = "DIR")]
    reports_dir: Option<PathBuf>,
}

pub(crate) fn global_calibrate(args: GlobalCalibrateArgs) -> Result<i32> {
    let cfg = CalibrateConfig {
        quantile_pct: args.quantile_pct,
        min_samples_per_route: args.min_samples,
    };
    let report = run_calibrate(&args.input, cfg, args.reports_dir.as_deref())?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", report.markdown()?);
    }
    Ok(0)
}
