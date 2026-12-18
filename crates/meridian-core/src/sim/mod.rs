//! Hourly public-data backtest host.
//!
//! Fills are candle closes, not books. Hedge round trips reserve four-leg taker
//! plus the major slip buffer at entry. Directional plugins pay taker plus the
//! per-leg minimum slip on each fill. Shared circuits wrap every plugin.
//! This host reads caches. It does not download and it does not rewrite them.

mod archive;
mod csv;
mod engine;
mod execution;
mod report;

#[cfg(test)]
mod csv_tests;

pub(crate) use archive::read_linear_archive;
pub use archive::{json_f64, json_i64};
pub(crate) use report::gap_report;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

use archive::{build_bars, funding_events, load_pack};
use report::{attach_refresh, build_report, render_markdown};

use crate::config::{ensure_coin_spec, Config};
use crate::funding::infer_okx_interval_hours;
use crate::risk::RiskState;
use crate::strategy::{create_strategy, resolve_strategy_name, Strategy};
use crate::timeutil::{py_sig4, HOUR_MS};
use crate::venues::paths::rust_reports_dir;

#[derive(Clone, Debug)]
struct Leg {
    id: u64,
    venue: String,
    symbol: String,
    coin: String,
    side: String,
    size: f64,
    entry_px: f64,
    opened_ms: i64,
    trade_id: String,
    fees: f64,
    funding: f64,
    tag: String,
}

fn leg_mtm(leg: &Leg, px: f64) -> f64 {
    if leg.side == "long" {
        (px - leg.entry_px) * leg.size
    } else {
        (leg.entry_px - px) * leg.size
    }
}

struct BookAcct {
    cash: f64,
    positions: Vec<Leg>,
    trades: Vec<Value>,
    events: Vec<Value>,
    seq: u64,
    leg_seq: u64,
}

impl BookAcct {
    fn new(cash: f64) -> Self {
        Self {
            cash,
            positions: Vec::new(),
            trades: Vec::new(),
            events: Vec::new(),
            seq: 0,
            leg_seq: 0,
        }
    }
    fn new_id(&mut self) -> String {
        self.seq += 1;
        format!("t{}", self.seq)
    }
    fn new_leg_id(&mut self) -> u64 {
        self.leg_seq += 1;
        self.leg_seq
    }
}

#[derive(Clone, Debug)]
struct Bar {
    ts: i64,
    okx: Option<f64>,
    hl: Option<f64>,
    spread_bps: Option<f64>,
}

pub struct BacktestHost {
    cfg: Config,
    strategy_name: String,
    coin: String,
    strategy: Box<dyn Strategy>,
    risk: RiskState,
    book: BookAcct,
    equity_curve: Vec<(i64, f64)>,
    max_dd: f64,
    peak: f64,
    skipped: Vec<Value>,
    max_known_edge_bps: f64,
    known_edge_samples: i64,
}

impl BacktestHost {
    pub fn new(cfg: &Config, strategy_name: &str, coin: &str) -> Result<Self> {
        let strategy = create_strategy(strategy_name, cfg)?;
        let name = strategy.name().to_string();
        Ok(Self {
            cfg: cfg.clone(),
            strategy_name: name,
            coin: coin.to_uppercase(),
            strategy,
            risk: RiskState::new(cfg),
            book: BookAcct::new(cfg.capital_usd),
            equity_curve: Vec::new(),
            max_dd: 0.0,
            peak: cfg.capital_usd,
            skipped: Vec::new(),
            max_known_edge_bps: 0.0,
            known_edge_samples: 0,
        })
    }

    fn params(&self) -> serde_json::Map<String, Value> {
        self.cfg.params(&self.strategy_name)
    }
}

pub(crate) struct LinearBacktestArtifacts {
    curve: Vec<(i64, f64)>,
    trades: Vec<Value>,
    capital: f64,
}

pub fn run_backtest(
    cfg: &Config,
    strategy_name: Option<&str>,
    days: i64,
    refresh: bool,
    reports_dir: Option<&Path>,
    write: bool,
    coin: &str,
) -> Result<Value> {
    run_backtest_from_archive(
        cfg,
        strategy_name,
        days,
        refresh,
        reports_dir,
        write,
        coin,
        None,
    )
}

pub fn run_backtest_from_archive(
    cfg: &Config,
    strategy_name: Option<&str>,
    days: i64,
    refresh: bool,
    reports_dir: Option<&Path>,
    write: bool,
    coin: &str,
    archive: Option<&Path>,
) -> Result<Value> {
    run_backtest_capturing(
        cfg,
        strategy_name,
        days,
        refresh,
        reports_dir,
        write,
        coin,
        archive,
        None,
    )
}

/// Run an offline linear backtest and optionally export its equity and closed trades.
#[allow(clippy::too_many_arguments)]
pub fn run_backtest_with_csv(
    cfg: &Config,
    strategy_name: Option<&str>,
    days: i64,
    reports_dir: Option<&Path>,
    write: bool,
    coin: &str,
    archive: Option<&Path>,
    export_csv: bool,
) -> Result<Value> {
    let mut artifacts = None;
    let report = run_backtest_capturing(
        cfg,
        strategy_name,
        days,
        false,
        reports_dir,
        write,
        coin,
        archive,
        export_csv.then_some(&mut artifacts),
    )?;
    if let Some(artifacts) = artifacts.filter(|_| write) {
        let out = reports_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| rust_reports_dir(&cfg.repo_root));
        artifacts.write_csv(&out, "")?;
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_backtest_capturing(
    cfg: &Config,
    strategy_name: Option<&str>,
    days: i64,
    refresh: bool,
    reports_dir: Option<&Path>,
    write: bool,
    coin: &str,
    archive: Option<&Path>,
    artifacts: Option<&mut Option<LinearBacktestArtifacts>>,
) -> Result<Value> {
    let coin = coin.to_uppercase();
    let name = resolve_strategy_name(cfg, strategy_name)?;
    anyhow::ensure!(
        artifacts.is_none()
            || !matches!(
                name.as_str(),
                "cross_venue_basis" | "cross_venue_funding" | "okx_perp_vs_expiry"
            ),
        "--export-csv requires a linear strategy"
    );
    if archive.is_some()
        && matches!(
            name.as_str(),
            "cross_venue_basis" | "cross_venue_funding" | "okx_perp_vs_expiry"
        )
    {
        bail!("this archive format is for Hyperliquid/OKX linear perpetuals");
    }
    if name == "cross_venue_basis" || name == "cross_venue_funding" {
        return crate::venues::cross_sim::run_cross_backtest(
            cfg,
            &name,
            Some(&coin),
            None,
            None,
            write,
            reports_dir,
        );
    }
    if name == "okx_perp_vs_expiry" {
        return crate::expiry::run_expiry_backtest(cfg, reports_dir, write);
    }
    let mut cfg = cfg.clone();
    ensure_coin_spec(&mut cfg, &coin);
    let (pack, strict_archive) = if let Some(path) = archive {
        let (mut data, legacy) = read_linear_archive(&cfg, path)?;
        if data["coin"] != coin || data["days"] != days {
            bail!("archive does not match requested coin and days");
        }

        data["_cache"] = json!(path.display().to_string());
        data["_refreshed"] = json!(false);
        (data, !legacy)
    } else {
        (load_pack(&cfg, &coin, days, refresh)?, false)
    };
    let (okx, hl) = funding_events(&pack, strict_archive);
    let (interval_h, interval_source) =
        infer_okx_interval_hours(&okx.iter().map(|(t, _)| *t).collect::<Vec<_>>());
    let bars = build_bars(&pack);
    let invalid_archive = if strict_archive {
        let start = pack["start_ms"].as_i64().context("missing archive start")?;
        let end = pack["end_ms"].as_i64().context("missing archive end")?;
        let okx_times: Vec<_> = okx.iter().map(|row| row.0).collect();
        let hl_times: Vec<_> = hl.iter().map(|row| row.0).collect();
        let expected = days
            .checked_mul(24)
            .filter(|n| *n > 0 && *n <= 180 * 24)
            .context("invalid archive duration")?;
        let candles_ok = bars.len() as i64 == expected
            && end.checked_sub(start) == Some(expected * HOUR_MS)
            && bars.iter().enumerate().all(|(i, b)| {
                b.ts == start + i as i64 * HOUR_MS
                    && [b.okx, b.hl]
                        .iter()
                        .all(|p| p.is_some_and(|x| x.is_finite() && x > 0.))
            });
        pack["coverage"]["status"] != "COMPLETE"
            || !candles_ok
            || !crate::funding::covers_window(&okx_times, interval_h, start, end)
            || !crate::funding::covers_window(&hl_times, Some(1.), start, end)
    } else {
        false
    };
    let mut report = if invalid_archive || bars.is_empty() || okx.is_empty() || hl.is_empty() {
        let coverage = json!({"matched_hourly_bars":bars.len(),"okx_funding_events":okx.len(),"hl_funding_events":hl.len(),"start_ms":pack["start_ms"],"end_ms":pack["end_ms"]});
        let mut gap = gap_report(
            &name,
            &coin,
            "incomplete candles or settled funding",
            &coverage,
        );
        gap["sample"] = coverage;
        gap
    } else {
        let mut host = BacktestHost::new(&cfg, &name, &coin)?;
        host.run_bars(&bars, &okx, &hl, interval_h, interval_source);
        let report = build_report(
            &cfg,
            &name,
            &pack,
            &host,
            &bars,
            &okx,
            &hl,
            interval_h,
            interval_source,
            &coin,
        );
        if let Some(out) = artifacts {
            *out = Some(LinearBacktestArtifacts {
                curve: host.equity_curve,
                trades: host.book.trades,
                capital: cfg.capital_usd,
            });
        }
        report
    };
    if coin == "BTC"
        && days == 30
        && archive.is_none()
        && report["status"] != "INVALID_DECLARED_GAP"
    {
        attach_refresh(&cfg, &name, &mut report)?;
    }
    if write {
        let out_dir = reports_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| rust_reports_dir(&cfg.repo_root));
        fs::create_dir_all(&out_dir)?;
        let stem = if days == 30 && coin == "BTC" {
            format!("backtest_{name}")
        } else if days == 30 {
            format!("backtest_{name}_{coin}")
        } else {
            format!("backtest_{name}_{coin}_{days}d")
        };
        let md = out_dir.join(format!("{stem}.md"));
        let js = out_dir.join(format!("{stem}.json"));
        // Locked originals live in paper/reports. This writer stays in the rust directory
        // unless the caller picked somewhere else, and it never touches the cache.
        if md.starts_with(cfg.repo_root.join("paper/reports"))
            && !md.starts_with(rust_reports_dir(&cfg.repo_root))
            && reports_dir.is_none()
        {
            bail!("refusing to overwrite a landed report at {}", md.display());
        }
        fs::write(&js, serde_json::to_string_pretty(&report)? + "\n")?;
        fs::write(&md, render_markdown(&report))?;
        report
            .as_object_mut()
            .context("backtest report must be an object")?
            .insert("_wrote".into(), Value::String(md.display().to_string()));
    }
    let _ = py_sig4;
    Ok(report)
}

pub fn default_reports(cfg: &Config) -> PathBuf {
    rust_reports_dir(&cfg.repo_root)
}
