//! Analysis-only scan. Public marks, lasts, and oracles. No order book.
//! Plugin intents are discarded. A missing funding rate stays unknown.
//! A missing exchange timestamp may be marked fresh only because the response
//! arrived in this scan, and that caveat stays in the report.

mod fetch;
mod report;
mod score;

pub use fetch::fetch_public_snapshot;
pub use report::{render_markdown, write_scan_report};

use crate::config::{active_coins, quote_freshness_ms, Config};
use crate::timeutil::clocks;
use crate::venues::cross_sim::ordered_pair_or_sorted;
use crate::venues::registry::{list_venues, skipped_venues};
use anyhow::{Context, Result};
use score::scan_one;
use serde_json::{json, Map, Value};
use std::path::Path;

pub const RATE_CONVENTION: &str = "positive funding rate means longs pay shorts";
pub const BYBIT_BLOCK_NOTE: &str = "Bybit v5 market API returned HTTP 403 from this host. No live Bybit price was read. Bybit funding was not scored and was not treated as zero.";

fn coin_symbols() -> Value {
    json!({
        "BTC": {"okx": "BTC-USDT-SWAP", "bitget": "BTCUSDT", "gate": "BTC_USDT", "hl": "BTC", "kraken": "PF_XBTUSD", "dydx": "BTC-USD", "bybit": "BTCUSDT"},
        "ETH": {"okx": "ETH-USDT-SWAP", "bitget": "ETHUSDT", "gate": "ETH_USDT", "hl": "ETH", "kraken": "PF_ETHUSD", "dydx": "ETH-USD", "bybit": "ETHUSDT"},
        "SOL": {"okx": "SOL-USDT-SWAP", "bitget": "SOLUSDT", "gate": "SOL_USDT", "hl": "SOL", "kraken": "PF_SOLUSD", "dydx": "SOL-USD", "bybit": "SOLUSDT"}
    })
}

pub fn ordered_pairs() -> Vec<(String, String)> {
    let names: Vec<&str> = list_venues().into_iter().map(|v| v.name).collect();
    let mut found = Vec::new();
    for i in 0..names.len() {
        for j in (i + 1)..names.len() {
            let pair = ordered_pair_or_sorted(names[i], names[j]);
            if !found.iter().any(|p: &(String, String)| p == &pair) {
                found.push(pair);
            }
        }
    }
    found
}

fn key(venue: &str, coin: &str) -> String {
    format!("{venue}|{coin}")
}

pub fn scan_from_quotes(
    cfg: &Config,
    quotes: &Map<String, Value>,
    fundings: &Map<String, Value>,
    fx: &Value,
    now_ms: i64,
    coins: &[String],
    symbols: &Value,
    probes: &Value,
) -> Value {
    let mut rows = Vec::new();
    for coin in coins {
        for (left, right) in ordered_pairs() {
            rows.push(scan_one(
                cfg, coin, &left, &right, quotes, fundings, fx, now_ms, symbols,
            ));
        }
    }
    let scanned: Vec<&Value> = rows.iter().filter(|r| r["status"] == "scanned").collect();
    json!({
        "analysis_only": true,
        "orders_submitted": false,
        "keys_used": false,
        "private_api_called": false,
        "paper_rerun": false,
        "live_orders_flag": false,
        "default_strategy_unchanged": cfg.strategy,
        "funding_rate_convention": RATE_CONVENTION,
        "missing_funding_is_not_zero": true,
        "clock": clocks(now_ms),
        "shared_risk": {
            "capital_usd": cfg.capital_usd,
            "leverage": cfg.leverage,
            "leverage_cap": cfg.leverage_cap,
            "soft_drawdown_pct": cfg.risk.soft_drawdown_pct,
            "hard_drawdown_pct": cfg.risk.hard_drawdown_pct,
            "daily_loss_pct": cfg.risk.daily_loss_pct,
            "single_trade_loss_pct_of_capital": cfg.risk.single_trade_loss_pct_of_capital,
            "isolated": true,
            "applied_to_an_order": false,
        },
        "quote_freshness_ms": quote_freshness_ms(cfg),
        "coins": coins,
        "pairs": ordered_pairs().into_iter().map(|(a, b)| format!("{a}/{b}")).collect::<Vec<_>>(),
        "skipped_registry": skipped_venues().into_iter().map(|(v, r)| json!({"venue": v, "reason": r})).collect::<Vec<_>>(),
        "probes": probes,
        "fx": fx,
        "counts": {
            "buckets": rows.len(),
            "scanned": scanned.len(),
            "skipped": rows.len() - scanned.len(),
            "basis_clears": scanned.iter().filter(|r| r.get("basis_clears").and_then(|v| v.as_bool()) == Some(true)).count(),
            "funding_clears": scanned.iter().filter(|r| r.get("funding_clears").and_then(|v| v.as_bool()) == Some(true)).count(),
            "funding_unknown": scanned.iter().filter(|r| r.get("next_known_funding_bps").map(|v| v.is_null()).unwrap_or(true)).count(),
        },
        "rows": rows,
        "not_run": [
            "SOL and other-coin historical cross-venue backtests were not run in this pass. No new backtest/data/xvenue cache was written. CROSS_VENUE_PAIRS.md was not rewritten.",
            "Binance was not added. This scan records the live fee-page and fapi probe in probes.binance.",
        ],
    })
}

pub fn run_scan(
    cfg: &Config,
    write: bool,
    reports_dir: Option<&Path>,
    now_ms: Option<i64>,
) -> Result<Value> {
    let now = now_ms.unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    let payload = fetch_public_snapshot(cfg, now)?;
    let quotes = payload
        .get("quotes")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let fundings = payload
        .get("fundings")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let coins: Vec<String> = payload
        .get("coins")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_else(|| active_coins(cfg));
    let symbols = payload.get("symbols").cloned().unwrap_or_else(coin_symbols);
    let mut doc = scan_from_quotes(
        cfg,
        &quotes,
        &fundings,
        payload.get("fx").unwrap_or(&Value::Null),
        payload
            .get("now_ms")
            .and_then(|v| v.as_i64())
            .unwrap_or(now),
        &coins,
        &symbols,
        payload.get("probes").unwrap_or(&Value::Null),
    );
    doc.as_object_mut()
        .context("scan report must be an object")?
        .insert("orders_submitted".into(), json!(false));
    if write {
        let wrote = write_scan_report(cfg, &doc, reports_dir)?;
        doc.as_object_mut()
            .context("scan report must be an object")?
            .insert("wrote".into(), wrote);
    }
    Ok(doc)
}

/// Test helper: quotes keyed by "venue|coin".
// Keep the owning signature for existing callers.
#[allow(clippy::needless_pass_by_value)]
pub fn scan_from_keyed(
    cfg: &Config,
    quotes: Map<String, Value>,
    fundings: Map<String, Value>,
    fx: Value,
    now_ms: i64,
    coins: &[String],
    symbols: Value,
) -> Value {
    scan_from_quotes(
        cfg,
        &quotes,
        &fundings,
        &fx,
        now_ms,
        coins,
        &symbols,
        &json!({}),
    )
}
