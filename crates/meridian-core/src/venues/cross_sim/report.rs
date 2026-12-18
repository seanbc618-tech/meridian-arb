use super::{archive::event_list, CrossHost};
use crate::config::Config;
use crate::sim::json_f64;
use crate::timeutil::py_sig4;
use crate::venues::clock::rolling_hindsight_best;
use serde_json::{json, Value};

fn conclusion(report: &Value) -> String {
    let perf = &report["performance"];
    let cost = &report["costs"];
    let cov = &report["coverage"];
    let name = report["strategy"].as_str().unwrap_or("");
    let pair = format!(
        "{}/{} {}",
        report["left"].as_str().unwrap_or(""),
        report["right"].as_str().unwrap_or(""),
        report["coin"].as_str().unwrap_or("")
    );
    let hurdle = cost
        .get("entry_hurdle_bps")
        .and_then(json_f64)
        .unwrap_or(0.0);
    let formula = cost.get("formula").and_then(|v| v.as_str()).unwrap_or("");
    let all_in = cost
        .get("all_in_cost_bps")
        .and_then(json_f64)
        .unwrap_or(0.0);
    let notes = report
        .get("funding_notes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let max_abs = report["spread"]["max_abs_bps"].as_f64().unwrap_or(0.0);
    let mut head = format!(
        "{pair} {name}. Hurdle {} bps = {formula}. All-in cost charged on a fill is {} bps (taker round trip plus 4 x 1 bp slip). Maker was not used. Matched hourly bars {} from {} to {} Beijing. Max absolute USD close spread {} bps. Hours at or beyond the hurdle: {}. ",
        py_sig4(hurdle),
        py_sig4(all_in),
        cov.get("matched_bars").unwrap_or(&Value::Null),
        cov.get("start_bjt").and_then(|v| v.as_str()).unwrap_or(""),
        cov.get("end_bjt").and_then(|v| v.as_str()).unwrap_or(""),
        py_sig4(max_abs),
        report["spread"]["hours_ge_hurdle"],
    );
    if name == "cross_venue_funding" && !notes.is_empty() {
        let text = notes
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        head.push_str(&format!("Funding history is missing for at least one venue ({text}). No funding fill is claimed. "));
    } else if name == "cross_venue_funding" {
        let edge = report["funding"]["max_known_edge_bps"]
            .as_f64()
            .unwrap_or(0.0);
        let hind = report["funding"]["max_rolling_24h_hindsight_bps"].as_f64();
        head.push_str(&format!(
            "Max next-settlement edge {} bps. Best rolling 24h hindsight sum {} bps is not a fill. ",
            py_sig4(edge),
            hind.map(py_sig4).unwrap_or_else(|| "null".into())
        ));
    }
    let trades = perf["trades"].as_u64().unwrap_or(0);
    let clears = perf["fills_clearing_all_in_cost"].as_u64().unwrap_or(0);
    if trades == 0 {
        return head + "No fill. These public hourly closes do not clear this pair's own all-in cost. This sample does not show a tradeable edge.";
    }
    if clears == 0 {
        let noun = if trades == 1 {
            format!("{trades} next-hour close fill was simulated. ")
        } else {
            format!("{trades} next-hour close fills were simulated. ")
        };
        return format!("{head}{noun}None had positive PnL after the all-in cost. End equity {:.4}, max drawdown {:.4}%. The public data does not support a tradeable edge after costs.", perf["end_equity"].as_f64().unwrap_or(0.0), perf["max_drawdown_pct"].as_f64().unwrap_or(0.0));
    }
    format!(
        "{head}{clears} of {trades} simulated next-hour fills had positive PnL after the all-in cost. End equity {:.4}, PnL {:.4}, max drawdown {:.4}%. Those fills are hourly closes, not books, and this is not a 30% annualized claim.",
        perf["end_equity"].as_f64().unwrap_or(0.0),
        perf["pnl"].as_f64().unwrap_or(0.0),
        perf["max_drawdown_pct"].as_f64().unwrap_or(0.0)
    )
}

pub(super) fn build_report(
    cfg: &Config,
    strategy_name: &str,
    pack: &Value,
    host: &CrossHost,
) -> Value {
    let end_eq = host
        .equity_curve
        .last()
        .map(|(_, e)| *e)
        .unwrap_or(cfg.capital_usd);
    let capital = cfg.capital_usd;
    let pnl = end_eq - capital;
    let trades = &host.book.trades;
    let clears = trades
        .iter()
        .filter(|t| {
            t.get("clears_all_in_cost")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        })
        .count();
    let left_events = event_list(pack.get("funding").and_then(|f| f.get(&host.left)));
    let right_events = event_list(pack.get("funding").and_then(|f| f.get(&host.right)));
    let hindsight = if !left_events.is_empty() && !right_events.is_empty() {
        Some(rolling_hindsight_best(
            &left_events,
            &right_events,
            86_400_000,
        ))
    } else {
        None
    };
    let mut report = json!({
        "strategy": strategy_name,
        "coin": host.coin,
        "left": host.left,
        "right": host.right,
        "directional": false,
        "not_live_trading": true,
        "supports_30pct_annualized": false,
        "coverage": pack.get("coverage").cloned().unwrap_or(Value::Null),
        "funding_notes": pack.get("funding_notes").cloned().unwrap_or(json!([])),
        "costs": host.cost,
        "spread": {"max_abs_bps": host.max_abs_spread, "hours_ge_hurdle": host.hours_ge_hurdle},
        "funding": {
            "max_known_edge_bps": host.max_known_edge,
            "max_rolling_24h_hindsight_bps": hindsight,
            "hindsight_is_not_a_fill": true,
            "left_interval_hours": pack.get("intervals").and_then(|v| v.get(&host.left)).cloned().unwrap_or(Value::Null),
            "right_interval_hours": pack.get("intervals").and_then(|v| v.get(&host.right)).cloned().unwrap_or(Value::Null),
            "left_interval_source": pack.get("interval_sources").and_then(|v| v.get(&host.left)).cloned().unwrap_or(Value::Null),
            "right_interval_source": pack.get("interval_sources").and_then(|v| v.get(&host.right)).cloned().unwrap_or(Value::Null),
            "scored": "next already-printed settlement on each venue inside the hold; later slots are not summed",
        },
        "performance": {
            "end_equity": end_eq,
            "pnl": pnl,
            "fees": trades.iter().filter_map(|t| t.get("fees").and_then(json_f64)).sum::<f64>(),
            "funding": trades.iter().filter_map(|t| t.get("funding").and_then(json_f64)).sum::<f64>(),
            "price_pnl": trades.iter().filter_map(|t| t.get("price_pnl").and_then(json_f64)).sum::<f64>(),
            "max_drawdown_pct": host.max_dd * 100.0,
            "trades": trades.len(),
            "signals": host.signals,
            "fills_clearing_all_in_cost": clears,
            "any_fill_clears_all_in_cost": clears > 0,
            "soft_circuit": host.risk.soft_circuit,
            "hard_circuit": host.risk.hard_circuit,
            "hard_reason": host.risk.hard_reason,
            "skipped": host.skipped,
        },
        "shared_risk": {
            "capital_usd": capital,
            "leverage": cfg.leverage,
            "leverage_cap": cfg.leverage_cap,
            "soft_drawdown_pct": cfg.risk.soft_drawdown_pct,
            "hard_drawdown_pct": cfg.risk.hard_drawdown_pct,
            "daily_loss_pct": cfg.risk.daily_loss_pct,
            "single_trade_loss_pct_of_capital": cfg.risk.single_trade_loss_pct_of_capital,
            "isolated": true,
        },
        "trades": trades,
    });
    let text = conclusion(&report);
    report["conclusion"] = Value::String(text);
    report
}

pub(super) fn summary_md(summary: &Value) -> String {
    let mut lines = vec![
        "# Cross-venue public backtests".into(),
        String::new(),
        "Same-underlying hedges only. Each pair uses its own taker round trip, plus 1 bp of slip on each of the four legs, plus a 2 bp extra buffer because the print is not a book. Maker fees are not used. The HL+OKX 32/40 basis gates and the 27 bp funding hurdle are not applied here and were not rewritten.".into(),
        String::new(),
        "A fill is the next hour's USD close after the signal. Funding entry counts only the next already-printed settlement on each venue inside 24 hours. A missing rate is unknown, not zero. Maker rates are recorded and not used as if the fill were maker.".into(),
        String::new(),
        "Shared risk is unchanged: 10,000 USD, 2x leverage, 3x hard cap, isolated wallets, circuits 5% / 8% / 4%, single-trade mark-to-market 0.8%. No API keys and no live orders.".into(),
        String::new(),
        "## Skipped".into(),
        String::new(),
    ];
    if let Some(rows) = summary.get("skipped_venues").and_then(|v| v.as_array()) {
        for row in rows {
            lines.push(format!(
                "- **{}**: {}",
                row["venue"].as_str().unwrap_or(""),
                row["reason"].as_str().unwrap_or("")
            ));
        }
    }
    lines.push(String::new());
    lines.push("Bybit funding is not scored when the archive is missing. A remembered fee is not invented for a venue whose schedule was not read. Binance is not added.".into());
    lines.push(String::new());
    lines.push("## Pairs".into());
    lines.push(String::new());
    lines.push("| strategy | coin | pair | hurdle bps | bars | trades | clears all-in | end equity | pnl | max dd % | max abs spread | max next edge |".into());
    lines.push("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |".into());
    if let Some(rows) = summary.get("rows").and_then(|v| v.as_array()) {
        for row in rows {
            if row.get("status").and_then(|v| v.as_str()) != Some("ran") {
                lines.push(format!(
                    "| {} | {} | {}/{} |  |  |  |  |  |  |  |  | {} |",
                    row["strategy"].as_str().unwrap_or(""),
                    row["coin"].as_str().unwrap_or(""),
                    row["left"].as_str().unwrap_or(""),
                    row["right"].as_str().unwrap_or(""),
                    row["status"].as_str().unwrap_or("")
                ));
                continue;
            }
            lines.push(format!(
                "| {} | {} | {}/{} | {:.2} | {} | {} | {} | {:.4} | {:.4} | {:.4} | {:.2} | {:.2} |",
                row["strategy"].as_str().unwrap_or(""),
                row["coin"].as_str().unwrap_or(""),
                row["left"].as_str().unwrap_or(""),
                row["right"].as_str().unwrap_or(""),
                row["hurdle_bps"].as_f64().unwrap_or(0.0),
                row["bars"],
                row["trades"],
                row["clears"],
                row["end_equity"].as_f64().unwrap_or(0.0),
                row["pnl"].as_f64().unwrap_or(0.0),
                row["max_drawdown_pct"].as_f64().unwrap_or(0.0),
                row["max_abs_spread_bps"].as_f64().unwrap_or(0.0),
                row["max_known_edge_bps"].as_f64().unwrap_or(0.0),
            ));
        }
    }
    lines.push(String::new());
    lines.push("Locked caches `btc_30d.json`, `btc_30d_refresh.json`, and the existing `*_30d.json` / `*_90d.json` / `*_180d.json` files were not rewritten. Locked HL+OKX reports were not rewritten.".into());
    lines.push(String::new());
    lines.join("\n")
}
