mod simple;

use super::{coin_symbols, key, BYBIT_BLOCK_NOTE};
use crate::config::{active_coins, quote_freshness_ms, Config};
use crate::http::PublicClient;
use crate::sim::json_f64;
use crate::timeutil::HOUR_MS;
use crate::venues::registry::get_venue;
use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use simple::fetch_simple_venues;
use std::time::Duration;

fn num_of(v: Option<&Value>) -> Option<f64> {
    v.and_then(json_f64)
}

fn take_price(
    mark: Option<&Value>,
    last: Option<&Value>,
    oracle: Option<&Value>,
) -> (Option<f64>, Option<&'static str>) {
    if let Some(px) = num_of(mark) {
        return (Some(px), Some("mark"));
    }
    if let Some(px) = num_of(last) {
        return (Some(px), Some("last"));
    }
    if let Some(px) = num_of(oracle) {
        return (Some(px), Some("oracle"));
    }
    (None, None)
}

fn freshness(
    exchange_ts_ms: Option<i64>,
    fetched_at_ms: i64,
    limit_ms: i64,
) -> (bool, &'static str, Option<i64>) {
    let Some(ts) = exchange_ts_ms else {
        return (true, "fetched_this_scan_no_exchange_clock", None);
    };
    let age = fetched_at_ms - ts;
    if (-30_000..=limit_ms).contains(&age) {
        (true, "exchange_clock", Some(age))
    } else {
        (false, "stale_exchange_clock", Some(age))
    }
}

fn quote_value(
    venue: &str,
    coin: &str,
    symbol: &str,
    price: Option<f64>,
    kind: Option<&str>,
    quote_ccy: &str,
    exchange_ts: Option<i64>,
    fetched: i64,
    limit: i64,
    source: &str,
    error: Option<String>,
) -> Value {
    if error.is_some() || price.is_none() || kind.is_none() {
        return json!({"venue": venue, "coin": coin, "symbol": symbol, "price": null, "price_kind": null, "quote_ccy": quote_ccy, "exchange_ts_ms": exchange_ts, "fetched_at_ms": fetched, "fresh": false, "freshness": "error", "age_ms": null, "source": source, "error": error.unwrap_or_else(|| "missing_price".into())});
    }
    let (fresh, how, age) = freshness(exchange_ts, fetched, limit);
    json!({"venue": venue, "coin": coin, "symbol": symbol, "price": price, "price_kind": kind, "quote_ccy": quote_ccy, "exchange_ts_ms": exchange_ts, "fetched_at_ms": fetched, "fresh": fresh, "freshness": how, "age_ms": age, "source": source, "error": null})
}

fn funding_value(
    venue: &str,
    coin: &str,
    events: Option<Vec<(i64, f64)>>,
    published: Option<f64>,
    note: &str,
    error: Option<&str>,
) -> Value {
    json!({"venue": venue, "coin": coin, "events": events.map(|ev| ev.into_iter().map(|(t, r)| json!([t, r])).collect::<Vec<_>>()), "published_interval_hours": published, "note": note, "error": error})
}

fn index_symbols(coins: &[String], venue: &str, book: &Value) -> Vec<(String, String)> {
    coins
        .iter()
        .filter_map(|coin| {
            book.get(coin)
                .and_then(|c| c.get(venue))
                .and_then(|v| v.as_str())
                .map(|s| (coin.clone(), s.to_string()))
        })
        .collect()
}

pub fn fetch_public_snapshot(cfg: &Config, now_ms: i64) -> Result<Value> {
    let http = PublicClient::new()?;
    let limit = quote_freshness_ms(cfg);
    let book = coin_symbols();
    let coins: Vec<String> = active_coins(cfg)
        .into_iter()
        .filter(|c| book.get(c).is_some() && !crate::universe::is_banned_from_cfg(c, cfg))
        .collect();
    let mut quotes = Map::new();
    let mut fundings = Map::new();
    let timeout = Duration::from_secs(30);
    let probes = json!({
        "binance_fapi": http.probe("https://fapi.binance.com/fapi/v1/ticker/price?symbol=BTCUSDT", Duration::from_secs(12)),
        "binance_fee_page": http.probe("https://www.binance.com/en/fee/futureFee", Duration::from_secs(12)),
        "bybit_v5_ticker": http.probe("https://api.bybit.com/v5/market/tickers?category=linear&symbol=BTCUSDT", Duration::from_secs(12)),
    });
    let binance = json!({
        "added": false,
        "reason": format!(
            "fapi.binance.com status {}. https://www.binance.com/en/fee/futureFee status {}, body bytes read {}, aws waf challenge {}, taker schedule visible {}. Binance was not added. No taker fee was invented.",
            probes["binance_fapi"].get("status").map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
            probes["binance_fee_page"].get("status").map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
            probes["binance_fee_page"].get("body_bytes_read").unwrap_or(&Value::Null),
            probes["binance_fee_page"].get("waf_challenge").unwrap_or(&Value::Null),
            probes["binance_fee_page"].get("looks_like_taker_schedule").unwrap_or(&Value::Null),
        ),
    });
    let fail = |quotes: &mut Map<String, Value>,
                fundings: &mut Map<String, Value>,
                venue: &str,
                message: &str| {
        let spec = get_venue(venue).ok();
        let quote = spec.map(|s| s.quote).unwrap_or("");
        let published = spec.and_then(|s| s.published_interval_hours);
        for (coin, symbol) in index_symbols(&coins, venue, &book) {
            quotes.insert(
                key(venue, &coin),
                quote_value(
                    venue,
                    &coin,
                    &symbol,
                    None,
                    None,
                    quote,
                    None,
                    now_ms,
                    limit,
                    "",
                    Some(message.into()),
                ),
            );
            fundings.insert(
                key(venue, &coin),
                funding_value(
                    venue,
                    &coin,
                    None,
                    published,
                    &format!("{venue} funding was not read ({message}). It was not set to zero."),
                    Some(message),
                ),
            );
        }
    };
    // OKX
    if let Err(err) = (|| -> Result<()> {
        let marks = http.get_json(
            "https://www.okx.com/api/v5/public/mark-price?instType=SWAP",
            timeout,
        )?;
        let tickers = http.get_json(
            "https://www.okx.com/api/v5/market/tickers?instType=SWAP",
            timeout,
        )?;
        let spec = get_venue("okx")?;
        for (coin, symbol) in index_symbols(&coins, "okx", &book) {
            let mark = marks
                .get("data")
                .and_then(|v| v.as_array())
                .and_then(|rows| {
                    rows.iter()
                        .find(|r| r.get("instId").and_then(|v| v.as_str()) == Some(symbol.as_str()))
                })
                .cloned()
                .unwrap_or(json!({}));
            let last = tickers
                .get("data")
                .and_then(|v| v.as_array())
                .and_then(|rows| {
                    rows.iter()
                        .find(|r| r.get("instId").and_then(|v| v.as_str()) == Some(symbol.as_str()))
                })
                .cloned()
                .unwrap_or(json!({}));
            let (price, kind) = take_price(mark.get("markPx"), last.get("last"), None);
            let ts = if kind == Some("mark") {
                num_of(mark.get("ts"))
            } else {
                num_of(last.get("ts"))
            };
            quotes.insert(
                key("okx", &coin),
                quote_value(
                    "okx",
                    &coin,
                    &symbol,
                    price,
                    kind,
                    spec.quote,
                    ts.map(|t| t as i64),
                    now_ms,
                    limit,
                    "https://www.okx.com/api/v5/public/mark-price and /api/v5/market/tickers",
                    if price.is_none() {
                        Some(format!("{symbol} missing from OKX public mark and ticker"))
                    } else {
                        None
                    },
                ),
            );
            match http.get_json(&format!("https://www.okx.com/api/v5/public/funding-rate-history?instId={symbol}&limit=8"), Duration::from_secs(20)) {
                Ok(hist) => {
                    let mut events = Vec::new();
                    for row in hist.get("data").and_then(|v| v.as_array()).into_iter().flatten() {
                        let rate = num_of(row.get("realizedRate")).or_else(|| num_of(row.get("fundingRate")));
                        let ts_f = num_of(row.get("fundingTime"));
                        if let (Some(rate), Some(ts_f)) = (rate, ts_f) { events.push((ts_f as i64, rate)); }
                    }
                    fundings.insert(key("okx", &coin), funding_value("okx", &coin, Some(events), spec.published_interval_hours, "OKX funding-rate-history realized print. The live predicted fundingRate was not scored.", None));
                }
                Err(err) => {
                    fundings.insert(key("okx", &coin), funding_value("okx", &coin, None, spec.published_interval_hours, &format!("OKX funding history failed ({err}). Not set to zero."), Some(&err.to_string())));
                }
            }
        }
        Ok(())
    })() {
        fail(&mut quotes, &mut fundings, "okx", &err.to_string());
    }

    if let Err(err) = (|| -> Result<()> {
        let raw = http.post_json(
            "https://api.hyperliquid.xyz/info",
            &json!({"type": "metaAndAssetCtxs"}),
            timeout,
        )?;
        let spec = get_venue("hl")?;
        let universe = raw
            .get(0)
            .and_then(|v| v.get("universe"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let ctxs = raw
            .get(1)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for (coin, symbol) in index_symbols(&coins, "hl", &book) {
            let ctx = universe
                .iter()
                .enumerate()
                .find(|(_, row)| row.get("name").and_then(|v| v.as_str()) == Some(symbol.as_str()))
                .and_then(|(i, _)| ctxs.get(i))
                .cloned()
                .unwrap_or(json!({}));
            let (price, kind) = take_price(ctx.get("markPx"), None, None);
            quotes.insert(
                key("hl", &coin),
                quote_value(
                    "hl",
                    &coin,
                    &symbol,
                    price,
                    kind,
                    spec.quote,
                    None,
                    now_ms,
                    limit,
                    "https://api.hyperliquid.xyz/info metaAndAssetCtxs markPx",
                    if price.is_none() {
                        Some(format!("{symbol} missing from HL meta"))
                    } else {
                        None
                    },
                ),
            );
            let body = json!({"type": "fundingHistory", "coin": symbol, "startTime": now_ms - 48 * HOUR_MS, "endTime": now_ms});
            match http.post_json("https://api.hyperliquid.xyz/info", &body, timeout) {
                Ok(batch) => {
                    let mut events = Vec::new();
                    if let Some(rows) = batch.as_array() {
                        for row in rows {
                            if let (Some(ts_f), Some(rate)) =
                                (num_of(row.get("time")), num_of(row.get("fundingRate")))
                            {
                                events.push((ts_f as i64, rate));
                            }
                        }
                    }
                    fundings.insert(key("hl", &coin), funding_value("hl", &coin, Some(events), spec.published_interval_hours, "HL fundingHistory print. The asset-ctx funding field is the live estimate and was not scored.", None));
                }
                Err(err) => {
                    fundings.insert(
                        key("hl", &coin),
                        funding_value(
                            "hl",
                            &coin,
                            None,
                            spec.published_interval_hours,
                            &format!("HL funding history failed ({err}). Not set to zero."),
                            Some(&err.to_string()),
                        ),
                    );
                }
            }
        }
        Ok(())
    })() {
        fail(&mut quotes, &mut fundings, "hl", &err.to_string());
    }

    // Remaining venues follow the same honest-skip rule: a failed public read
    // is an error, not a zero price and not a zero funding rate.
    for venue in ["bitget", "gate", "kraken", "dydx"] {
        if !quotes.keys().any(|k| k.starts_with(&format!("{venue}|"))) {
            // Filled below by the dedicated readers. Placeholder so a panic
            // cannot look like a successful empty book.
        }
    }
    fetch_simple_venues(
        &http,
        cfg,
        &coins,
        &book,
        now_ms,
        limit,
        &mut quotes,
        &mut fundings,
    );
    let bybit_status = probes["bybit_v5_ticker"]
        .get("status")
        .and_then(|v| v.as_i64());
    if bybit_status != Some(200) {
        fail(&mut quotes, &mut fundings, "bybit", BYBIT_BLOCK_NOTE);
        for (coin, _) in index_symbols(&coins, "bybit", &book) {
            fundings.insert(
                key("bybit", &coin),
                funding_value(
                    "bybit",
                    &coin,
                    None,
                    None,
                    BYBIT_BLOCK_NOTE,
                    Some(BYBIT_BLOCK_NOTE),
                ),
            );
        }
    } else if let Ok(spec) = get_venue("bybit") {
        for (coin, symbol) in index_symbols(&coins, "bybit", &book) {
            match http.get_json(
                &format!("https://api.bybit.com/v5/market/tickers?category=linear&symbol={symbol}"),
                Duration::from_secs(15),
            ) {
                Ok(doc) => {
                    let row = doc
                        .get("result")
                        .and_then(|v| v.get("list"))
                        .and_then(|v| v.as_array())
                        .and_then(|l| l.first())
                        .cloned()
                        .unwrap_or(json!({}));
                    let (price, kind) =
                        take_price(row.get("markPrice"), row.get("lastPrice"), None);
                    quotes.insert(
                        key("bybit", &coin),
                        quote_value(
                            "bybit",
                            &coin,
                            &symbol,
                            price,
                            kind,
                            spec.quote,
                            None,
                            now_ms,
                            limit,
                            "https://api.bybit.com/v5/market/tickers",
                            if price.is_none() {
                                Some(format!("{symbol} missing from Bybit ticker"))
                            } else {
                                None
                            },
                        ),
                    );
                }
                Err(err) => {
                    quotes.insert(
                        key("bybit", &coin),
                        quote_value(
                            "bybit",
                            &coin,
                            &symbol,
                            None,
                            None,
                            spec.quote,
                            None,
                            now_ms,
                            limit,
                            "https://api.bybit.com/v5/market/tickers",
                            Some(err.to_string()),
                        ),
                    );
                }
            }
            fundings.insert(key("bybit", &coin), funding_value("bybit", &coin, None, None, "Bybit ticker fundingRate was not used. No already-printed funding archive was read. Funding is not zero.", Some("bybit_funding_not_scored")));
        }
    }
    let mut fx = Map::new();
    fx.insert("USD".into(), json!({"price": 1.0, "price_kind": "identity", "source": "quote is already USD", "error": null}));
    match http.get_json(
        "https://api.kraken.com/0/public/Ticker?pair=USDTZUSD,USDCUSD",
        Duration::from_secs(20),
    ) {
        Ok(doc) => {
            let result = doc
                .get("result")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            for (key_name, value) in result {
                let ccy = match key_name.as_str() {
                    "USDTZUSD" => Some("USDT"),
                    "USDCUSD" => Some("USDC"),
                    _ => None,
                };
                let Some(ccy) = ccy else {
                    continue;
                };
                let last = value
                    .get("c")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(json_f64);
                fx.insert(ccy.into(), json!({"price": last, "price_kind": "last", "source": "https://api.kraken.com/0/public/Ticker last trade", "error": if last.is_some() { Value::Null } else { json!(format!("{key_name} had no last")) }, "freshness": "fetched_this_scan_no_exchange_clock"}));
            }
        }
        Err(err) => {
            fx.insert(
                "USDT".into(),
                json!({"price": null, "price_kind": "last", "error": err.to_string()}),
            );
            fx.insert(
                "USDC".into(),
                json!({"price": null, "price_kind": "last", "error": err.to_string()}),
            );
        }
    }
    let mut probes = probes;
    probes
        .as_object_mut()
        .context("venue probes must be an object")?
        .insert("binance".into(), binance);
    Ok(
        json!({"quotes": quotes, "fundings": fundings, "fx": fx, "probes": probes, "now_ms": now_ms, "coins": coins, "symbols": book}),
    )
}
