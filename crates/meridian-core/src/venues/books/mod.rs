//! One public bid/ask snapshot. Marks, lasts, hourly closes, and the dYdX
//! oracle are not books and are not scored here.
//!
//! A row clears only when the walked bid/ask fills the shared per-venue
//! notional and that USD (or same-quote) edge is at least the pair's own
//! entry hurdle. The hurdle is not reduced because a book was readable.
//! Maker fees are not used. Missing FX skips the bucket.

mod fetch;
mod pricing;
mod score;
#[cfg(test)]
mod tests;

pub use score::score_books;

use crate::config::Config;
use crate::http::PublicClient;
use crate::sim::json_f64;
use crate::timeutil::clocks;
use crate::universe::is_banned_from_cfg;
use crate::venues::registry::skipped_venues;
use anyhow::{Context, Result};
use fetch::{add_dydx_volume, fetch_fx, fetch_one};
use serde_json::{json, Map, Value};
use std::time::Duration;

#[derive(Clone, Debug)]
struct Level {
    px: f64,
    sz_base: f64,
}

#[derive(Clone, Copy, Debug)]
struct FxTop {
    bid: f64,
    ask: f64,
    bid_size_quote: f64,
    ask_size_quote: f64,
}

fn pos(v: Option<&Value>) -> Option<f64> {
    json_f64(v.unwrap_or(&Value::Null)).filter(|n| n.is_finite() && *n > 0.0)
}

fn sort_book(mut bids: Vec<Level>, mut asks: Vec<Level>) -> (Vec<Level>, Vec<Level>) {
    bids.sort_by(|a, b| b.px.total_cmp(&a.px));
    asks.sort_by(|a, b| a.px.total_cmp(&b.px));
    (bids, asks)
}

fn level(px: Option<f64>, sz: Option<f64>, mult: f64) -> Option<Level> {
    let px = px.filter(|p| p.is_finite() && *p > 0.0)?;
    let sz = sz.filter(|s| s.is_finite() && *s > 0.0)?;
    let sz_base = sz * mult;
    if !sz_base.is_finite() || sz_base <= 0.0 {
        return None;
    }
    Some(Level { px, sz_base })
}

fn levels_json(levels: &[Level]) -> Value {
    Value::Array(levels.iter().map(|lv| json!([lv.px, lv.sz_base])).collect())
}

/// Walk one side until `notional_target` of the comparison currency is filled.
/// Returns the VWAP in that currency.
fn walk_vwap(
    levels: &[Level],
    notional_target: f64,
    px_of: impl Fn(f64) -> Option<f64>,
) -> Option<f64> {
    if notional_target <= 0.0 {
        return None;
    }
    let mut left = notional_target;
    let mut spent = 0.0;
    let mut base = 0.0;
    for lv in levels {
        let px = px_of(lv.px)?;
        if px <= 0.0 {
            return None;
        }
        let room = lv.sz_base * px;
        if room <= left + 1e-8 {
            spent += room;
            base += lv.sz_base;
            left -= room;
        } else {
            let take = left / px;
            spent += left;
            base += take;
            left = 0.0;
            break;
        }
        if left <= 0.01 {
            left = 0.0;
            break;
        }
    }
    if left > 0.01 || base <= 0.0 {
        return None;
    }
    Some(spent / base)
}

fn fx_of(fx: &Value, quote: &str) -> Option<FxTop> {
    if quote == "USD" {
        return None;
    }
    let row = fx.get(quote)?;
    Some(FxTop {
        bid: pos(row.get("bid"))?,
        ask: pos(row.get("ask"))?,
        bid_size_quote: pos(row.get("bid_size_quote")).unwrap_or(0.0),
        ask_size_quote: pos(row.get("ask_size_quote")).unwrap_or(0.0),
    })
}

pub(super) fn watch_books(cfg: &Config, coins: &[String]) -> Result<Value> {
    let http = PublicClient::new()?;
    let coins: Vec<_> = coins
        .iter()
        .filter(|coin| !is_banned_from_cfg(coin, cfg))
        .cloned()
        .collect();
    std::thread::scope(|scope| {
        let fx = scope.spawn(|| fetch_fx(&http));
        let mut jobs = Vec::new();
        for coin in &coins {
            for venue in ["okx", "bitget", "gate", "hl", "kraken", "dydx"] {
                let client = &http;
                jobs.push((
                    format!("{venue}|{coin}"),
                    scope.spawn(move || fetch_one(client, coin, venue)),
                ));
            }
        }
        let mut books = Map::new();
        for (key, job) in jobs {
            books.insert(
                key,
                job.join()
                    .map_err(|_| anyhow::anyhow!("book worker panicked"))?,
            );
        }
        add_dydx_volume(&http, &coins, &mut books);
        score_books(
            cfg,
            &books,
            &fx.join()
                .map_err(|_| anyhow::anyhow!("FX worker panicked"))?,
            chrono::Utc::now().timestamp_millis(),
            &coins,
        )
    })
}

pub fn fetch_and_score(cfg: &Config, coins: &[String], now_ms: i64) -> Result<Value> {
    let http = PublicClient::new()?;
    let mut books = Map::new();
    for coin in coins {
        if is_banned_from_cfg(coin, cfg) {
            continue;
        }
        for venue in ["okx", "bitget", "gate", "hl", "kraken", "dydx"] {
            let book = fetch_one(&http, coin, venue);
            books.insert(format!("{venue}|{coin}"), book);
        }
    }
    add_dydx_volume(&http, coins, &mut books);
    let fx = fetch_fx(&http);
    let mut scored = score_books(cfg, &books, &fx, now_ms, coins)?;
    let probes = json!({
        "bybit_orderbook": http.probe("https://api.bybit.com/v5/market/orderbook?category=linear&symbol=SOLUSDT&limit=5", Duration::from_secs(12)),
        "binance_book": http.probe("https://fapi.binance.com/fapi/v1/ticker/bookTicker?symbol=SOLUSDT", Duration::from_secs(12)),
        "binance_fee_page": http.probe("https://www.binance.com/en/fee/futureFee", Duration::from_secs(12)),
    });
    let fields = scored
        .as_object_mut()
        .context("book score must be an object")?;
    fields.insert("fx".into(), fx);
    fields.insert("probes".into(), probes);
    fields.insert(
        "skipped_venues".into(),
        json!(skipped_venues()
            .into_iter()
            .map(|(v, r)| json!({"venue": v, "reason": r}))
            .collect::<Vec<_>>()),
    );
    fields.insert("bybit".into(), json!("Bybit v5 was probed and was not scored. A 403 is not a zero book and not a zero funding rate."));
    fields.insert("clock".into(), clocks(now_ms));
    // Drop the raw books from the returned score; the rows carry the touch.
    // Keep a compact touch list so a reviewer can see the prices without the full ladder.
    let mut touches = Vec::new();
    for (key, book) in &books {
        touches.push(json!({
            "key": key,
            "symbol": book.get("symbol").cloned().unwrap_or(Value::Null),
            "quote": book.get("quote").cloned().unwrap_or(Value::Null),
            "error": book.get("error").cloned().unwrap_or(Value::Null),
            "best_bid": book.get("bids").and_then(|v| v.as_array()).and_then(|a| a.first()).cloned(),
            "best_ask": book.get("asks").and_then(|v| v.as_array()).and_then(|a| a.first()).cloned(),
            "bid_levels": book.get("bids").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
            "ask_levels": book.get("asks").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
            "exchange_ts_ms": book.get("exchange_ts_ms").cloned().unwrap_or(Value::Null),
            "size_note": book.get("size_note").cloned().unwrap_or(Value::Null),
            "source": book.get("source").cloned().unwrap_or(Value::Null),
        }));
    }
    fields.insert("touches".into(), json!(touches));
    Ok(scored)
}
