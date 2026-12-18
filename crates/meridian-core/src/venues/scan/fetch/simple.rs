//! Public ticker and funding reads for Bitget, Gate, Kraken and dYdX.

use super::{funding_value, index_symbols, key, num_of, quote_value, take_price};
use crate::config::Config;
use crate::http::PublicClient;
use crate::timeutil::HOUR_MS;
use crate::venues::registry::get_venue;
use serde_json::{json, Map, Value};
use std::time::Duration;

pub(super) fn fetch_simple_venues(
    http: &PublicClient,
    _cfg: &Config,
    coins: &[String],
    book: &Value,
    now_ms: i64,
    limit: i64,
    quotes: &mut Map<String, Value>,
    fundings: &mut Map<String, Value>,
) {
    let timeout = Duration::from_secs(30);
    // Bitget
    if let Ok(doc) = http.get_json(
        "https://api.bitget.com/api/v2/mix/market/tickers?productType=USDT-FUTURES",
        timeout,
    ) {
        if let Ok(spec) = get_venue("bitget") {
            let batch_ts = num_of(doc.get("requestTime"));
            for (coin, symbol) in index_symbols(coins, "bitget", book) {
                let row = doc
                    .get("data")
                    .and_then(|v| v.as_array())
                    .and_then(|rows| {
                        rows.iter().find(|r| {
                            r.get("symbol").and_then(|v| v.as_str()) == Some(symbol.as_str())
                        })
                    })
                    .cloned()
                    .unwrap_or(json!({}));
                let (price, kind) = take_price(row.get("markPrice"), row.get("lastPr"), None);
                let ts = num_of(row.get("ts")).or(batch_ts);
                quotes.insert(
                    key("bitget", &coin),
                    quote_value(
                        "bitget",
                        &coin,
                        &symbol,
                        price,
                        kind,
                        spec.quote,
                        ts.map(|t| t as i64),
                        now_ms,
                        limit,
                        "https://api.bitget.com/api/v2/mix/market/tickers markPrice",
                        if price.is_none() {
                            Some(format!("{symbol} missing from Bitget tickers"))
                        } else {
                            None
                        },
                    ),
                );
                match http.get_json(&format!("https://api.bitget.com/api/v2/mix/market/history-fund-rate?symbol={symbol}&productType=usdt-futures&pageSize=8&pageNo=1"), Duration::from_secs(20)) {
                    Ok(hist) => {
                        let mut events = Vec::new();
                        for item in hist.get("data").and_then(|v| v.as_array()).into_iter().flatten() {
                            if let (Some(ts_f), Some(rate)) = (num_of(item.get("fundingTime")), num_of(item.get("fundingRate"))) {
                                events.push((ts_f as i64, rate));
                            }
                        }
                        fundings.insert(key("bitget", &coin), funding_value("bitget", &coin, Some(events), spec.published_interval_hours, "Bitget history-fund-rate print. The ticker fundingRate was not scored.", None));
                    }
                    Err(err) => {
                        fundings.insert(key("bitget", &coin), funding_value("bitget", &coin, None, spec.published_interval_hours, &format!("Bitget funding history failed ({err}). Not set to zero."), Some(&err.to_string())));
                    }
                }
            }
        }
    }
    if let Ok(rows) = http.get_json("https://api.gateio.ws/api/v4/futures/usdt/tickers", timeout) {
        if let Ok(spec) = get_venue("gate") {
            for (coin, symbol) in index_symbols(coins, "gate", book) {
                let row = rows
                    .as_array()
                    .and_then(|list| {
                        list.iter().find(|r| {
                            r.get("contract").and_then(|v| v.as_str()) == Some(symbol.as_str())
                        })
                    })
                    .cloned()
                    .unwrap_or(json!({}));
                let (price, kind) = take_price(row.get("mark_price"), row.get("last"), None);
                quotes.insert(
                    key("gate", &coin),
                    quote_value(
                        "gate",
                        &coin,
                        &symbol,
                        price,
                        kind,
                        spec.quote,
                        None,
                        now_ms,
                        limit,
                        "https://api.gateio.ws/api/v4/futures/usdt/tickers mark_price",
                        if price.is_none() {
                            Some(format!("{symbol} missing from Gate tickers"))
                        } else {
                            None
                        },
                    ),
                );
                match http.get_json(&format!("https://api.gateio.ws/api/v4/futures/usdt/funding_rate?contract={symbol}&limit=8"), Duration::from_secs(20)) {
                    Ok(hist) => {
                        let mut events = Vec::new();
                        for item in hist.as_array().into_iter().flatten() {
                            if let (Some(ts_f), Some(rate)) = (num_of(item.get("t")), num_of(item.get("r"))) {
                                events.push(((ts_f * 1000.0) as i64, rate));
                            }
                        }
                        fundings.insert(key("gate", &coin), funding_value("gate", &coin, Some(events), spec.published_interval_hours, "Gate funding_rate history print. The ticker funding_rate was not scored.", None));
                    }
                    Err(err) => {
                        fundings.insert(key("gate", &coin), funding_value("gate", &coin, None, spec.published_interval_hours, &format!("Gate funding history failed ({err}). Not set to zero."), Some(&err.to_string())));
                    }
                }
            }
        }
    }
    if let Ok(doc) = http.get_json(
        "https://futures.kraken.com/derivatives/api/v3/tickers",
        Duration::from_secs(40),
    ) {
        if let Ok(spec) = get_venue("kraken") {
            let server_ms = doc
                .get("serverTime")
                .and_then(|v| v.as_str())
                .and_then(iso_ms);
            for (coin, symbol) in index_symbols(coins, "kraken", book) {
                let row = doc
                    .get("tickers")
                    .and_then(|v| v.as_array())
                    .and_then(|rows| {
                        rows.iter().find(|r| {
                            r.get("symbol").and_then(|v| v.as_str()) == Some(symbol.as_str())
                        })
                    })
                    .cloned()
                    .unwrap_or(json!({}));
                if row
                    .get("suspended")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    quotes.insert(
                        key("kraken", &coin),
                        quote_value(
                            "kraken",
                            &coin,
                            &symbol,
                            None,
                            None,
                            spec.quote,
                            server_ms,
                            now_ms,
                            limit,
                            "https://futures.kraken.com/derivatives/api/v3/tickers",
                            Some(format!("{symbol} suspended")),
                        ),
                    );
                } else {
                    let (price, kind) = take_price(row.get("markPrice"), row.get("last"), None);
                    quotes.insert(
                        key("kraken", &coin),
                        quote_value(
                            "kraken",
                            &coin,
                            &symbol,
                            price,
                            kind,
                            spec.quote,
                            server_ms,
                            now_ms,
                            limit,
                            "https://futures.kraken.com/derivatives/api/v3/tickers markPrice",
                            if price.is_none() {
                                Some(format!("{symbol} missing from Kraken tickers"))
                            } else {
                                None
                            },
                        ),
                    );
                }
                match http.get_json(&format!("https://futures.kraken.com/derivatives/api/v3/historical-funding-rates?symbol={symbol}"), Duration::from_secs(60)) {
                    Ok(hist) => {
                        let mut events = Vec::new();
                        for item in hist.get("rates").and_then(|v| v.as_array()).into_iter().flatten() {
                            let ts_f = item.get("timestamp").and_then(|v| v.as_str()).and_then(iso_ms);
                            let rate = num_of(item.get("relativeFundingRate"));
                            if let (Some(ts_f), Some(rate)) = (ts_f, rate) {
                                if ts_f >= now_ms - 48 * HOUR_MS { events.push((ts_f, rate)); }
                            }
                        }
                        fundings.insert(key("kraken", &coin), funding_value("kraken", &coin, Some(events), spec.published_interval_hours, "Kraken historical relativeFundingRate. The absolute fundingRate and the ticker's current rate were not scored.", None));
                    }
                    Err(err) => {
                        fundings.insert(key("kraken", &coin), funding_value("kraken", &coin, None, spec.published_interval_hours, &format!("Kraken funding history failed ({err}). Not set to zero."), Some(&err.to_string())));
                    }
                }
            }
        }
    }
    if let Ok(doc) = http.get_json("https://indexer.dydx.trade/v4/perpetualMarkets", timeout) {
        if let Ok(spec) = get_venue("dydx") {
            let markets = doc.get("markets").cloned().unwrap_or(json!({}));
            for (coin, symbol) in index_symbols(coins, "dydx", book) {
                let row = markets.get(&symbol).cloned().unwrap_or(json!({}));
                let status = row.get("status").and_then(|v| v.as_str());
                if !row.is_null()
                    && status.is_some()
                    && status != Some("ACTIVE")
                    && !row.as_object().is_some_and(|o| o.is_empty())
                {
                    quotes.insert(
                        key("dydx", &coin),
                        quote_value(
                            "dydx",
                            &coin,
                            &symbol,
                            None,
                            None,
                            spec.quote,
                            None,
                            now_ms,
                            limit,
                            "https://indexer.dydx.trade/v4/perpetualMarkets",
                            Some(format!("{symbol} status {}", status.unwrap_or(""))),
                        ),
                    );
                } else {
                    let (price, kind) = take_price(None, None, row.get("oraclePrice"));
                    quotes.insert(
                        key("dydx", &coin),
                        quote_value(
                            "dydx",
                            &coin,
                            &symbol,
                            price,
                            kind,
                            spec.quote,
                            None,
                            now_ms,
                            limit,
                            "https://indexer.dydx.trade/v4/perpetualMarkets oraclePrice",
                            if price.is_none() {
                                Some(format!("{symbol} missing from dYdX markets"))
                            } else {
                                None
                            },
                        ),
                    );
                }
                match http.get_json(
                    &format!("https://indexer.dydx.trade/v4/historicalFunding/{symbol}?limit=8"),
                    Duration::from_secs(20),
                ) {
                    Ok(hist) => {
                        let mut events = Vec::new();
                        for item in hist
                            .get("historicalFunding")
                            .and_then(|v| v.as_array())
                            .into_iter()
                            .flatten()
                        {
                            let ts_f = item
                                .get("effectiveAt")
                                .and_then(|v| v.as_str())
                                .and_then(iso_ms);
                            let rate = num_of(item.get("rate"));
                            if let (Some(ts_f), Some(rate)) = (ts_f, rate) {
                                events.push((ts_f, rate));
                            }
                        }
                        fundings.insert(key("dydx", &coin), funding_value("dydx", &coin, Some(events), spec.published_interval_hours, "dYdX historicalFunding print. nextFundingRate was not scored. The price is the oracle, not a mark, last, or close.", None));
                    }
                    Err(err) => {
                        fundings.insert(
                            key("dydx", &coin),
                            funding_value(
                                "dydx",
                                &coin,
                                None,
                                spec.published_interval_hours,
                                &format!("dYdX funding history failed ({err}). Not set to zero."),
                                Some(&err.to_string()),
                            ),
                        );
                    }
                }
            }
        }
    }
}

fn iso_ms(text: &str) -> Option<i64> {
    let text = text.replace('Z', "+00:00");
    chrono::DateTime::parse_from_rfc3339(&text)
        .ok()
        .map(|dt| dt.timestamp_millis())
}
