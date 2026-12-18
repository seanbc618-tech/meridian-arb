//! Cross-venue backtest host.
//!
//! A fill is the next hour's USD close after the signal, not a book. The
//! all-in cost charged on a fill is the entry hurdle minus the 2 bp extra.
//! Missing FX drops the hour. It is not replaced with 1.0. The locked
//! Hyperliquid+OKX cache path is refused.

mod archive;
mod engine;
mod report;
#[cfg(test)]
mod tests;

pub use archive::build_pack;

use crate::config::{param_f64, param_str, Config};
use crate::risk::RiskState;
use crate::sim::json_f64;
use crate::strategy::{create_strategy, Strategy};
use crate::venues::costs::pair_cost;
use crate::venues::paths::rust_reports_dir;
use crate::venues::registry::{get_venue, is_locked_hl_okx, skipped_venues};
use anyhow::{Context, Result};
use archive::build_pack_from;
use report::{build_report, summary_md};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const PAIRS: &[(&str, &str)] = &[
    ("okx", "bitget"),
    ("okx", "gate"),
    ("bitget", "gate"),
    ("hl", "bitget"),
    ("hl", "gate"),
    ("kraken", "hl"),
    ("kraken", "dydx"),
    ("dydx", "hl"),
    ("bybit", "okx"),
    ("bybit", "bitget"),
    ("bybit", "gate"),
];
pub const COINS: &[&str] = &["BTC", "ETH"];
pub const STRATEGIES: &[&str] = &["cross_venue_basis", "cross_venue_funding"];

#[derive(Clone, Debug)]
struct XLeg {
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
}

struct XBook {
    cash: f64,
    positions: Vec<XLeg>,
    trades: Vec<Value>,
    seq: u64,
}

impl XBook {
    fn new_id(&mut self) -> String {
        self.seq += 1;
        format!("x{}", self.seq)
    }
}

pub struct CrossHost {
    cfg: Config,
    strategy_name: String,
    pack: Value,
    left: String,
    right: String,
    coin: String,
    strategy: Box<dyn Strategy>,
    risk: RiskState,
    book: XBook,
    equity_curve: Vec<(i64, f64)>,
    max_dd: f64,
    peak: f64,
    skipped: Vec<Value>,
    max_abs_spread: f64,
    hours_ge_hurdle: i64,
    max_known_edge: f64,
    signals: i64,
    cost: Value,
}

impl CrossHost {
    fn new(cfg: &Config, strategy_name: &str, pack: &Value) -> Result<Self> {
        let left = pack["left"].as_str().unwrap_or("").to_string();
        let right = pack["right"].as_str().unwrap_or("").to_string();
        let coin = pack["coin"].as_str().unwrap_or("BTC").to_string();
        let params = cfg.params(strategy_name);
        let cost = pair_cost(
            get_venue(&left)?,
            get_venue(&right)?,
            param_f64(&params, "slip_bps_per_leg"),
            param_f64(&params, "extra_buffer_bps"),
        )?;
        Ok(Self {
            cfg: cfg.clone(),
            strategy_name: strategy_name.into(),
            pack: pack.clone(),
            left,
            right,
            coin,
            strategy: create_strategy(strategy_name, cfg)?,
            risk: RiskState::new(cfg),
            book: XBook {
                cash: cfg.capital_usd,
                positions: Vec::new(),
                trades: Vec::new(),
                seq: 0,
            },
            equity_curve: Vec::new(),
            max_dd: 0.0,
            peak: cfg.capital_usd,
            skipped: Vec::new(),
            max_abs_spread: 0.0,
            hours_ge_hurdle: 0,
            max_known_edge: 0.0,
            signals: 0,
            cost,
        })
    }
}

pub fn cfg_for(cfg: &Config, strategy_name: &str, coin: &str, left: &str, right: &str) -> Config {
    let mut out = cfg.clone();
    let params = out.params_mut(strategy_name);
    params.insert("left".into(), Value::String(left.into()));
    params.insert("right".into(), Value::String(right.into()));
    params.insert("coin".into(), Value::String(coin.into()));
    if !params.contains_key("planned_hold_hours") {
        params.insert("planned_hold_hours".into(), json!(24));
    }
    if !params.contains_key("slip_bps_per_leg") {
        params.insert("slip_bps_per_leg".into(), json!(1.0));
    }
    if !params.contains_key("extra_buffer_bps") {
        params.insert("extra_buffer_bps".into(), json!(2.0));
    }
    out
}

pub fn run_cross_backtest(
    cfg: &Config,
    strategy_name: &str,
    coin: Option<&str>,
    left: Option<&str>,
    right: Option<&str>,
    write: bool,
    reports_dir: Option<&Path>,
) -> Result<Value> {
    run_cross_backtest_from_archive(
        cfg,
        strategy_name,
        coin,
        left,
        right,
        write,
        reports_dir,
        None,
    )
}

pub fn run_cross_backtest_from_archive(
    cfg: &Config,
    strategy_name: &str,
    coin: Option<&str>,
    left: Option<&str>,
    right: Option<&str>,
    write: bool,
    reports_dir: Option<&Path>,
    archive_dir: Option<&Path>,
) -> Result<Value> {
    let params = cfg.params(strategy_name);
    let left_owned = left
        .map(|s| s.to_string())
        .or_else(|| param_str(&params, "left"))
        .unwrap_or_else(|| "okx".into())
        .to_lowercase();
    let right_owned = right
        .map(|s| s.to_string())
        .or_else(|| param_str(&params, "right"))
        .unwrap_or_else(|| "bitget".into())
        .to_lowercase();
    let coin_owned = coin
        .map(|s| s.to_string())
        .or_else(|| param_str(&params, "coin"))
        .unwrap_or_else(|| "BTC".into())
        .to_uppercase();
    let tuned = cfg_for(cfg, strategy_name, &coin_owned, &left_owned, &right_owned);
    let pack = if let Some(root) = archive_dir {
        build_pack_from(&tuned, &coin_owned, &left_owned, &right_owned, root, true)?
    } else {
        build_pack(&tuned, &coin_owned, &left_owned, &right_owned)?
    };
    let mut report = if pack["coverage"]["status"] == "INVALID_DECLARED_GAP" {
        let mut gap = crate::sim::gap_report(
            strategy_name,
            &coin_owned,
            "insufficient paired prices, FX or settled funding",
            &pack["coverage"],
        );
        gap["left"] = json!(left_owned);
        gap["right"] = json!(right_owned);
        gap
    } else {
        let mut host = CrossHost::new(&tuned, strategy_name, &pack)?;
        host.run();
        build_report(&tuned, strategy_name, &pack, &host)
    };
    if write {
        let out_dir = reports_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| rust_reports_dir(&cfg.repo_root).join("cross_venue"));
        fs::create_dir_all(&out_dir)?;
        let stem = format!(
            "{}_{}_{}_{}",
            report["strategy"].as_str().unwrap_or("x"),
            report["coin"].as_str().unwrap_or("X"),
            report["left"].as_str().unwrap_or("l"),
            report["right"].as_str().unwrap_or("r")
        );
        let md = out_dir.join(format!("{stem}.md"));
        fs::write(
            out_dir.join(format!("{stem}.json")),
            serde_json::to_string_pretty(&report)? + "\n",
        )?;
        fs::write(
            &md,
            format!("{}\n", report["conclusion"].as_str().unwrap_or("")),
        )?;
        report
            .as_object_mut()
            .context("cross-venue report must be an object")?
            .insert("_wrote".into(), Value::String(md.display().to_string()));
    }
    Ok(report)
}

pub fn run_venue_shortlist(cfg: &Config, write: bool, reports_dir: Option<&Path>) -> Result<i32> {
    let mut rows = Vec::new();
    for coin in COINS {
        for (left, right) in PAIRS {
            for name in STRATEGIES {
                match run_cross_backtest(
                    cfg,
                    name,
                    Some(coin),
                    Some(left),
                    Some(right),
                    write,
                    reports_dir,
                ) {
                    Ok(report) if report["status"] == "INVALID_DECLARED_GAP" => {
                        rows.push(json!({"coin":coin,"strategy":name,"left":left,"right":right,"status":report["status"],"skip_reason":report["conclusion"],"pnl":null,"max_known_edge_bps":null,"trades":null}));
                    }
                    Ok(report) => {
                        let perf = &report["performance"];
                        let best =
                            report
                                .get("trades")
                                .and_then(|v| v.as_array())
                                .and_then(|trades| {
                                    trades
                                        .iter()
                                        .filter(|t| {
                                            t.get("clears_all_in_cost")
                                                .and_then(|v| v.as_bool())
                                                .unwrap_or(false)
                                        })
                                        .filter_map(|t| t.get("pnl").and_then(json_f64))
                                        .fold(None, |acc: Option<f64>, v| {
                                            Some(acc.map_or(v, |a| a.max(v)))
                                        })
                                });
                        rows.push(json!({
                            "strategy": name,
                            "coin": coin,
                            "left": left,
                            "right": right,
                            "status": "ran",
                            "hurdle_bps": report["costs"]["entry_hurdle_bps"],
                            "formula": report["costs"]["formula"],
                            "all_in_cost_bps": report["costs"]["all_in_cost_bps"],
                            "bars": report["coverage"]["matched_bars"],
                            "window": format!("{} -> {}", report["coverage"]["start_bjt"].as_str().unwrap_or(""), report["coverage"]["end_bjt"].as_str().unwrap_or("")),
                            "max_abs_spread_bps": report["spread"]["max_abs_bps"],
                            "hours_ge_hurdle": report["spread"]["hours_ge_hurdle"],
                            "max_known_edge_bps": report["funding"]["max_known_edge_bps"],
                            "hindsight_24h_bps": report["funding"]["max_rolling_24h_hindsight_bps"],
                            "trades": perf["trades"],
                            "end_equity": perf["end_equity"],
                            "pnl": perf["pnl"],
                            "max_drawdown_pct": perf["max_drawdown_pct"],
                            "clears": perf["fills_clearing_all_in_cost"],
                            "best_clear_pnl": best,
                            "soft": perf["soft_circuit"],
                            "hard": perf["hard_circuit"],
                            "conclusion": report["conclusion"],
                        }));
                        println!(
                            "{name} {coin} {left} {right} trades {} clears {} pnl {}",
                            perf["trades"], perf["fills_clearing_all_in_cost"], perf["pnl"]
                        );
                    }
                    Err(err) => {
                        let status = if err.to_string().contains("missing") {
                            "missing_cache"
                        } else {
                            "error"
                        };
                        rows.push(json!({"strategy": name, "coin": coin, "left": left, "right": right, "status": status, "conclusion": err.to_string()}));
                        println!("{status} {coin} {left} {right} {err}");
                    }
                }
            }
        }
    }
    let summary = json!({
        "not_live_trading": true,
        "supports_30pct_annualized": false,
        "skipped_venues": skipped_venues().into_iter().map(|(v, r)| json!({"venue": v, "reason": r})).collect::<Vec<_>>(),
        "locked_hl_okx_not_rerun": true,
        "rows": rows,
    });
    if write {
        let out_dir = reports_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| rust_reports_dir(&cfg.repo_root));
        fs::create_dir_all(&out_dir)?;
        let path = out_dir.join("CROSS_VENUE_PAIRS.md");
        fs::write(
            out_dir.join("CROSS_VENUE_PAIRS.json"),
            serde_json::to_string_pretty(&summary)? + "\n",
        )?;
        fs::write(&path, summary_md(&summary))?;
        println!("wrote {}", path.display());
    }
    Ok(0)
}

pub fn ordered_pair_or_sorted(left: &str, right: &str) -> (String, String) {
    if is_locked_hl_okx(left, right) {
        return ("okx".into(), "hl".into());
    }
    if let Some((a, b)) = PAIRS.iter().find(|(a, b)| {
        let set = [*a, *b];
        set.contains(&left) && set.contains(&right)
    }) {
        return ((*a).into(), (*b).into());
    }
    let mut pair = [left.to_string(), right.to_string()];
    pair.sort();
    (pair[0].clone(), pair[1].clone())
}

pub fn xvenue_dir(cfg: &Config) -> PathBuf {
    cfg.repo_root.join("backtest/data/xvenue")
}
