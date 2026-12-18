use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::fs;

use super::archive::{build_bars, funding_events, json_f64};
use super::{BacktestHost, Bar};
use crate::config::{entry_threshold_bps, Config};
use crate::funding::{ex_post_static, infer_okx_interval_hours, rolling_best, ExPost};
use crate::risk::{round_trip_hurdle_bps, taker_leg_bps};
use crate::timeutil::{fmt_nd, mean, median};

fn spread_stats(bars: &[Bar]) -> Value {
    let spreads: Vec<f64> = bars.iter().filter_map(|b| b.spread_bps).collect();
    let frac = |th: f64| -> Option<f64> {
        if spreads.is_empty() {
            None
        } else {
            Some(spreads.iter().filter(|x| x.abs() >= th).count() as f64 / spreads.len() as f64)
        }
    };
    json!({
        "n": spreads.len(),
        "mean": mean(&spreads),
        "median": median(&spreads),
        "min": spreads.iter().copied().reduce(f64::min),
        "max": spreads.iter().copied().reduce(f64::max),
        "max_abs": spreads.iter().map(|x| x.abs()).reduce(f64::max),
        "frac_abs_ge_10": frac(10.0),
        "frac_abs_ge_19": frac(19.0),
        "frac_abs_ge_32": frac(32.0),
        "frac_abs_ge_40": frac(40.0),
    })
}

fn ex_post_value(
    block: &ExPost,
    okx: &[(i64, f64)],
    hl: &[(i64, f64)],
    start: i64,
    end: i64,
) -> Value {
    let okx_abs = okx
        .iter()
        .filter(|(t, _)| *t >= start && *t <= end)
        .map(|(_, r)| r.abs())
        .sum::<f64>()
        * 10000.0;
    let hl_abs = hl
        .iter()
        .filter(|(t, _)| *t >= start && *t <= end)
        .map(|(_, r)| r.abs())
        .sum::<f64>()
        * 10000.0;
    json!({
        "okx_settlements": block.okx_settlements,
        "hl_hours": block.hl_hours,
        "okx_signed_bps": block.okx_signed_bps,
        "hl_signed_bps": block.hl_signed_bps,
        "okx_abs_bps": okx_abs,
        "hl_abs_bps": hl_abs,
        "static_losh_bps": block.static_losh_bps,
        "static_lhso_bps": block.static_lhso_bps,
        "best_static_bps": block.best_static_bps,
        "best_static_direction": block.best_static_direction,
        "span_days": block.span_days,
        "best_static_bps_per_day": block.best_static_bps_per_day,
        "hl_hourly_times_8_used": false,
        "note": "Ex-post sum of public settlement rates while a hedge is imagined held for the whole window. The favorable direction is known only after the window. This is not a fill and not locked income.",
    })
}

fn conclusion(
    name: &str,
    stats: &Value,
    thr: f64,
    hurdle: f64,
    taker: f64,
    max_known: f64,
    full: &ExPost,
    last7: &ExPost,
    roll24: Option<f64>,
    n_trades: usize,
    pnl: f64,
    directional: bool,
    coin: &str,
) -> String {
    let mean_s = fmt_opt(stats.get("mean"));
    let med_s = fmt_opt(stats.get("median"));
    let min_s = fmt_opt(stats.get("min"));
    let max_s = fmt_opt(stats.get("max"));
    if name == "overlap_carry_screen" {
        return format!("{coin} screen only; no orders were emitted. Hourly mid mean {mean_s}, median {med_s}, min {min_s} (negative extreme only), max {max_s} (positive extreme). Overlap spread gate stays 40 bps. Known next-settlement edge max {} bps versus the 27 bps hurdle. Trades {n_trades}. This is not a 30% annualized claim.", fmt_nd(Some(max_known), 5));
    }
    if name == "hl_okx_basis" {
        let min_v = stats.get("min").and_then(json_f64).unwrap_or(0.0);
        let max_v = stats.get("max").and_then(json_f64).unwrap_or(0.0);
        let reached = min_v.abs() >= thr || max_v >= thr;
        let reach = if reached {
            format!("At least one side of the hourly mid reached the {thr:.0} bps entry.")
        } else {
            format!("Neither side of the hourly mid reached the {thr:.0} bps entry.")
        };
        return format!("{coin} hourly mid spread mean {mean_s}, median {med_s}, min {min_s} (OKX below HL), max {max_s} (OKX above HL). {reach} Trades {n_trades}. This sample does not support a 30% annualized claim.");
    }
    if name == "confirmed_hl_okx_basis" {
        return format!("{coin} confirmed_hl_okx_basis requires two consecutive hourly closes past the {thr:.0} bps gate, same sign, before a candle entry. Stop, 24h/48h hold, and the 27 bps taker-plus-slip reserve are unchanged. Hourly closes are not books. Trades {n_trades}, PnL {}. This is not a 30% annualized claim.", fmt_nd(Some(pnl), 4));
    }
    if name == "funding_carry" || name == "patient_funding_carry" {
        let pace = last7.best_static_bps_per_day.unwrap_or(0.0);
        let static_bps = full.best_static_bps;
        let static_note = if static_bps + 1e-9 < hurdle {
            format!(
                "does not clear the {} bps all-in hurdle",
                fmt_nd(Some(hurdle), 2)
            )
        } else {
            "is above the all-in hurdle only as a hindsight sum, and is still not a fill".into()
        };
        let pace_note = if pace * 30.0 < taker {
            format!("30 days at that pace does not repay {taker:.0} bps of taker.")
        } else {
            format!("30 days at that last-7-day pace is {:.2} bps before costs. That is still hindsight, not a fill, and it does not lower the 27 bps known-settlement hurdle.", pace * 30.0)
        };
        let clock = if name == "patient_funding_carry" {
            if n_trades == 0 {
                " The 30-day review clock does not lower the entry hurdle. It did not open a trade."
            } else {
                " The 30-day review clock does not lower the entry hurdle. Early flatten still applies."
            }
        } else {
            " Planned hold stays 24h with a 48h hard cap."
        };
        return format!(
            "{coin}: no locked HL hourly x 8 income. Max next-settlement edge in sample {} bps versus hurdle {} bps (taker {} plus slip buffer). Best hindsight 24h static funding {} bps. Last 7 days best static net {} bps ({} bps/day); {pace_note} Full-window hindsight static {} bps before costs in direction {} {static_note}. Trades {n_trades}, strategy PnL {}.{clock} Not a 30% annualized result.",
            fmt_nd(Some(max_known), 5),
            fmt_nd(Some(hurdle), 2),
            fmt_nd(Some(taker), 2),
            fmt_nd(roll24, 5),
            fmt_nd(Some(last7.best_static_bps), 5),
            fmt_nd(Some(pace), 5),
            fmt_nd(Some(full.best_static_bps), 5),
            full.best_static_direction,
            fmt_nd(Some(pnl), 4),
        );
    }
    let kind = if directional {
        "Directional, not arbitrage."
    } else {
        ""
    };
    let gap = if directional {
        " Hourly closes can gap through the 0.8% single-trade stop."
    } else {
        ""
    };
    format!("{kind} Trades {n_trades}, PnL {}.{gap} Candle fills, taker costs, shared circuits. This is not a live result and not a 30% annualized claim.", fmt_nd(Some(pnl), 4))
}

fn fmt_opt(v: Option<&Value>) -> String {
    match v.and_then(json_f64) {
        Some(x) => format!("{x:.5}"),
        None => "null".into(),
    }
}

pub(super) fn build_report(
    cfg: &Config,
    strategy_name: &str,
    pack: &Value,
    host: &BacktestHost,
    bars: &[Bar],
    okx: &[(i64, f64)],
    hl: &[(i64, f64)],
    interval_h: Option<f64>,
    interval_source: &str,
    coin: &str,
) -> Value {
    let stats = spread_stats(bars);
    let end_eq = host
        .equity_curve
        .last()
        .map(|(_, e)| *e)
        .unwrap_or(cfg.capital_usd);
    let capital = cfg.capital_usd;
    let pnl = end_eq - capital;
    let (taker, slip) = taker_leg_bps(cfg);
    let hurdle = round_trip_hurdle_bps(cfg, Some(&host.params())).unwrap_or(taker + slip);
    let (start, end) = if let (Some(oa), Some(ob), Some(ha), Some(hb)) =
        (okx.first(), okx.last(), hl.first(), hl.last())
    {
        (oa.0.min(ha.0), ob.0.max(hb.0))
    } else if let (Some(a), Some(b)) = (bars.first(), bars.last()) {
        (a.ts, b.ts)
    } else {
        (0, 0)
    };
    let full = ex_post_static(okx, hl, start, end);
    let last7 = ex_post_static(okx, hl, end - 7 * 86_400_000, end);
    let roll24 = if matches!(
        strategy_name,
        "funding_carry" | "patient_funding_carry" | "hl_okx_basis" | "confirmed_hl_okx_basis"
    ) {
        Some(rolling_best(okx, hl, 86_400_000))
    } else {
        None
    };
    let directional = host.strategy.directional();
    let entered = !host.book.trades.is_empty()
        || host
            .book
            .events
            .iter()
            .any(|ev| ev.get("type").and_then(|v| v.as_str()) == Some("open"));
    let fees = host
        .book
        .trades
        .iter()
        .filter_map(|t| t.get("fees").and_then(json_f64))
        .sum::<f64>();
    let funding = host
        .book
        .trades
        .iter()
        .filter_map(|t| t.get("funding").and_then(json_f64))
        .sum::<f64>();
    let price = host
        .book
        .trades
        .iter()
        .filter_map(|t| t.get("price_pnl").and_then(json_f64))
        .sum::<f64>();
    let thr = entry_threshold_bps(cfg, coin);
    let text = conclusion(
        strategy_name,
        &stats,
        thr,
        hurdle,
        taker,
        host.max_known_edge_bps,
        &full,
        &last7,
        roll24,
        host.book.trades.len(),
        pnl,
        directional,
        coin,
    );
    json!({
        "strategy": strategy_name,
        "coin": coin,
        "directional": directional,
        "not_live_trading": true,
        "window": {
            "start_ms": pack.get("start_ms").cloned().unwrap_or(json!(start)),
            "end_ms": pack.get("end_ms").cloned().unwrap_or(json!(end)),
            "days": pack.get("days").cloned().unwrap_or(Value::Null),
            "cache": pack.get("_cache").cloned().unwrap_or(Value::Null),
            "refreshed": pack.get("_refreshed").and_then(|v| v.as_bool()).unwrap_or(false),
            "window_bjt": pack.get("window_bjt").cloned().unwrap_or(Value::Null),
        },
        "sample": {
            "matched_hourly_bars": bars.len(),
            "okx_funding_events": okx.len(),
            "hl_funding_events": hl.len(),
            "okx_interval_hours": interval_h,
            "okx_interval_source": interval_source,
        },
        "costs": {
            "taker_four_leg_bps": taker,
            "slip_buffer_bps": slip,
            "entry_hurdle_bps": hurdle,
            "maker_not_used": true,
            "basis_entry_threshold_bps": thr,
            "note": "Hedge plugins reserve taker+slip at entry and do not assume maker. Directional plugins pay taker plus min slip on each candle fill. Hourly closes are not executable books.",
        },
        "spread_stats_bps": stats,
        "known_next_settlement": {
            "max_best_edge_bps": host.max_known_edge_bps,
            "samples": host.known_edge_samples,
            "hl_hourly_times_8_used": false,
            "scored": "next OKX settlement and next HL hour only",
        },
        "ex_post_funding": {
            "full_sample": ex_post_value(&full, okx, hl, start, end),
            "last_7d": ex_post_value(&last7, okx, hl, end - 7 * 86_400_000, end),
            "max_rolling_24h_best_static_bps": roll24,
        },
        "performance": {
            "end_equity": end_eq,
            "pnl": pnl,
            "pnl_pct_on_capital": if capital != 0.0 { pnl / capital * 100.0 } else { 0.0 },
            "fees": fees,
            "funding": funding,
            "price_pnl": price,
            "max_drawdown_pct": host.max_dd * 100.0,
            "trades": host.book.trades.len(),
            "entered": entered,
            "soft_circuit": host.risk.soft_circuit,
            "hard_circuit": host.risk.hard_circuit,
            "hard_reason": host.risk.hard_reason,
        },
        "shared_risk": {
            "capital_usd": capital,
            "leverage": cfg.leverage,
            "leverage_cap": cfg.leverage_cap,
            "soft_drawdown_pct": cfg.risk.soft_drawdown_pct,
            "hard_drawdown_pct": cfg.risk.hard_drawdown_pct,
            "daily_loss_pct": cfg.risk.daily_loss_pct,
            "single_trade_loss_pct_of_capital": cfg.risk.single_trade_loss_pct_of_capital,
            "patient_exempt_from_24h_48h": strategy_name == "patient_funding_carry",
        },
        "conclusion": text,
        "trades": host.book.trades,
        "supports_30pct_annualized": false,
    })
}

pub(crate) fn gap_report(strategy: &str, coin: &str, reason: &str, coverage: &Value) -> Value {
    json!({
        "strategy":strategy,"coin":coin,"status":"INVALID_DECLARED_GAP","coverage":coverage,
        "performance":{"trades":null,"pnl":null,"entered":null,"end_equity":null,"max_drawdown_pct":null},
        "known_next_settlement":{"max_best_edge_bps":null},"funding":{"max_known_edge_bps":null},
        "trades":null,"not_live_trading":true,
        "conclusion":format!("INVALID_DECLARED_GAP — {reason}")
    })
}

pub(super) fn render_markdown(report: &Value) -> String {
    if report["status"] == "INVALID_DECLARED_GAP" {
        return format!("{}\n", report["conclusion"].as_str().unwrap_or_default());
    }
    let p = &report["performance"];
    let s = &report["spread_stats_bps"];
    let c = &report["costs"];
    let w = &report["window"];
    let mut lines = vec![
        format!("# Backtest `{}`", report["strategy"].as_str().unwrap_or("")),
        String::new(),
        "Paper and backtest only. Public candles and funding. No API keys, no live orders, no profit claim.".into(),
        String::new(),
    ];
    if report
        .get("directional")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        lines.push("**Directional strategy.** This is inventory risk on one venue, not a delta-neutral hedge.".into());
        lines.push(String::new());
    }
    lines.push("## Window".into());
    lines.push(String::new());
    lines.push(format!(
        "- coin {}",
        report.get("coin").and_then(|v| v.as_str()).unwrap_or("BTC")
    ));
    lines.push(format!(
        "- cache `{}` refreshed={}",
        w.get("cache")
            .map(|v| v.to_string())
            .unwrap_or_else(|| "null".into()),
        w.get("refreshed").unwrap_or(&Value::Null)
    ));
    lines.push(format!(
        "- bars {}",
        report["sample"]["matched_hourly_bars"]
    ));
    lines.push(String::new());
    lines.push("## Costs and shared risk".into());
    lines.push(String::new());
    lines.push(format!(
        "- Four-leg taker {} bps, slip buffer {} bps, entry hurdle {} bps. Maker not used.",
        c["taker_four_leg_bps"], c["slip_buffer_bps"], c["entry_hurdle_bps"]
    ));
    lines.push(format!(
        "- Basis threshold remains {} bps.",
        c["basis_entry_threshold_bps"]
    ));
    lines.push(format!(
        "- Capital {}, leverage {}x, hard cap {}x.",
        report["shared_risk"]["capital_usd"],
        report["shared_risk"]["leverage"],
        report["shared_risk"]["leverage_cap"]
    ));
    lines.push(String::new());
    lines.push("## Hourly mid spread (OKX close minus HL close)".into());
    lines.push(String::new());
    lines.push(format!(
        "- mean {}, median {}, min {}, max {}",
        fmt_opt(s.get("mean")),
        fmt_opt(s.get("median")),
        fmt_opt(s.get("min")),
        fmt_opt(s.get("max"))
    ));
    lines.push(
        "- min is the negative extreme (OKX cheaper). max is the positive extreme (OKX richer)."
            .into(),
    );
    lines.push(String::new());
    lines.push("## Result".into());
    lines.push(String::new());
    lines.push(format!(
        "- trades {}, entered {}",
        p["trades"], p["entered"]
    ));
    lines.push(format!(
        "- end equity {}, PnL {}",
        fmt_nd(p.get("end_equity").and_then(json_f64), 4),
        fmt_nd(p.get("pnl").and_then(json_f64), 4)
    ));
    lines.push(format!(
        "- max drawdown {}%",
        fmt_nd(p.get("max_drawdown_pct").and_then(json_f64), 4)
    ));
    lines.push(format!(
        "- soft circuit {}, hard circuit {}",
        p["soft_circuit"], p["hard_circuit"]
    ));
    lines.push(String::new());
    lines.push("## What this sample cannot support".into());
    lines.push(String::new());
    lines.push(
        report
            .get("conclusion")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    );
    lines.push(String::new());
    lines.push(
        "It cannot support 30% annualized returns, live fill quality, or a maker-fee cost.".into(),
    );
    lines.push(String::new());
    if let Some(comp) = report.get("comparison") {
        lines.push("## Later public pull (does not replace the locked cache)".into());
        lines.push(String::new());
        lines.push(
            comp.get("note")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        );
        lines.push(String::new());
    }
    lines.join("\n")
}

pub(super) fn attach_refresh(cfg: &Config, strategy_name: &str, report: &mut Value) -> Result<()> {
    let path = cfg.repo_root.join("backtest/data/btc_30d_refresh.json");
    if !path.exists() {
        return Ok(());
    }
    let pack: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    let (okx, hl) = funding_events(&pack, false);
    let (interval_h, interval_source) =
        infer_okx_interval_hours(&okx.iter().map(|(t, _)| *t).collect::<Vec<_>>());
    let bars = build_bars(&pack);
    let mut host = BacktestHost::new(cfg, strategy_name, "BTC")?;
    host.run_bars(&bars, &okx, &hl, interval_h, interval_source);
    let end_eq = host
        .equity_curve
        .last()
        .map(|(_, e)| *e)
        .unwrap_or(cfg.capital_usd);
    let stats = spread_stats(&bars);
    report.as_object_mut().context("backtest report must be an object")?.insert("comparison".into(), json!({
        "cache": "backtest/data/btc_30d_refresh.json",
        "start_ms": pack.get("start_ms").cloned().unwrap_or(Value::Null),
        "end_ms": pack.get("end_ms").cloned().unwrap_or(Value::Null),
        "bars": bars.len(),
        "spread_stats_bps": stats,
        "trades": host.book.trades.len(),
        "pnl": end_eq - cfg.capital_usd,
        "max_drawdown_pct": host.max_dd * 100.0,
        "fees": host.book.trades.iter().filter_map(|t| t.get("fees").and_then(json_f64)).sum::<f64>(),
        "funding": host.book.trades.iter().filter_map(|t| t.get("funding").and_then(json_f64)).sum::<f64>(),
        "max_known_edge_bps": host.max_known_edge_bps,
        "note": "This is a later public pull of a shifted 30-day window, not the locked cache. Keep the locked mean, median, min, and max above. Do not rewrite them from this pull.",
    }));
    Ok(())
}
