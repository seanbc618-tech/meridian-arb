use super::{level, levels_json, pos, sort_book, Level};
use crate::http::PublicClient;
use crate::sim::{json_f64, json_i64};
use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::time::Duration;

fn push_levels(out: &mut Vec<Level>, px: Option<f64>, sz: Option<f64>, mult: f64) {
    if let Some(lv) = level(px, sz, mult) {
        out.push(lv);
    }
}

fn parse_okx_rows(rows: &[Value], mult: f64) -> Vec<Level> {
    let mut out = Vec::new();
    for row in rows {
        let arr = row.as_array();
        let Some(arr) = arr else { continue };
        push_levels(&mut out, pos(arr.first()), pos(arr.get(1)), mult);
    }
    out
}

fn book_value(
    venue: &str,
    coin: &str,
    symbol: &str,
    quote: &str,
    bids: Vec<Level>,
    asks: Vec<Level>,
    ts: Option<i64>,
    size_note: &str,
    source: &str,
) -> Value {
    let (bids, asks) = sort_book(bids, asks);
    json!({
        "venue": venue,
        "coin": coin,
        "symbol": symbol,
        "quote": quote,
        "bids": levels_json(&bids),
        "asks": levels_json(&asks),
        "exchange_ts_ms": ts,
        "size_known": true,
        "size_note": size_note,
        "source": source,
        "error": null,
        "executable_book": true,
        "price_kind": "bid_ask",
    })
}

fn error_book(venue: &str, coin: &str, symbol: &str, err: &str) -> Value {
    json!({
        "venue": venue,
        "coin": coin,
        "symbol": symbol,
        "bids": [],
        "asks": [],
        "size_known": false,
        "error": err,
        "executable_book": false,
        "price_kind": "bid_ask",
    })
}

fn symbol_for(coin: &str, venue: &str) -> String {
    let coin = coin.to_uppercase();
    match venue {
        "okx" => format!("{coin}-USDT-SWAP"),
        "bitget" => format!("{coin}USDT"),
        "gate" => format!("{coin}_USDT"),
        "hl" => coin,
        "kraken" => {
            if coin == "BTC" {
                "PF_XBTUSD".into()
            } else {
                format!("PF_{coin}USD")
            }
        }
        "dydx" => format!("{coin}-USD"),
        _ => coin,
    }
}

pub(super) fn fetch_one(http: &PublicClient, coin: &str, venue: &str) -> Value {
    let symbol = symbol_for(coin, venue);
    let timeout = Duration::from_secs(20);
    let result = (|| -> Result<Value> {
        match venue {
            "okx" => {
                let inst = http.get_json(
                    &format!("https://www.okx.com/api/v5/public/instruments?instType=SWAP&instId={symbol}"),
                    timeout,
                )?;
                let row = inst
                    .get("data")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .cloned()
                    .context("okx instrument missing")?;
                let ct_ccy = row.get("ctValCcy").and_then(|v| v.as_str()).unwrap_or("");
                if !ct_ccy.eq_ignore_ascii_case(coin) {
                    anyhow::bail!("okx ctValCcy {ct_ccy} is not {coin}");
                }
                let mult = pos(row.get("ctVal")).context("okx ctVal missing")?;
                let book = http.get_json(
                    &format!("https://www.okx.com/api/v5/market/books?instId={symbol}&sz=400"),
                    timeout,
                )?;
                let data = book
                    .get("data")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .context("okx book missing")?;
                let bids = parse_okx_rows(
                    data.get("bids")
                        .and_then(|v| v.as_array())
                        .map(|a| a.as_slice())
                        .unwrap_or(&[]),
                    mult,
                );
                let asks = parse_okx_rows(
                    data.get("asks")
                        .and_then(|v| v.as_array())
                        .map(|a| a.as_slice())
                        .unwrap_or(&[]),
                    mult,
                );
                let ts = json_i64(data.get("ts").unwrap_or(&Value::Null));
                Ok(book_value(
                    venue,
                    coin,
                    &symbol,
                    "USDT",
                    bids,
                    asks,
                    ts,
                    &format!("OKX books sz * ctVal {mult} {ct_ccy}"),
                    "https://www.okx.com/api/v5/market/books",
                ))
            }
            "bitget" => {
                let meta = http.get_json(
                    &format!("https://api.bitget.com/api/v2/mix/market/contracts?productType=USDT-FUTURES&symbol={symbol}"),
                    timeout,
                )?;
                let row = meta
                    .get("data")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .context("bitget contract missing")?;
                if row.get("symbolStatus").and_then(|v| v.as_str()) != Some("normal") {
                    anyhow::bail!("bitget {symbol} not normal");
                }
                let taker =
                    pos(row.get("takerFeeRate")).context("bitget taker missing")? * 10_000.0;
                if (taker - 6.0).abs() > 0.01 {
                    anyhow::bail!(
                        "bitget taker {taker} bps does not match the cited 6.0; book not scored"
                    );
                }
                let book = http.get_json(
                    &format!("https://api.bitget.com/api/v2/mix/market/orderbook?symbol={symbol}&productType=USDT-FUTURES&limit=100"),
                    timeout,
                )?;
                let data = book.get("data").context("bitget book missing")?;
                let mut bids = Vec::new();
                let mut asks = Vec::new();
                for row in data
                    .get("bids")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    let arr = row.as_array();
                    let Some(arr) = arr else { continue };
                    push_levels(&mut bids, pos(arr.first()), pos(arr.get(1)), 1.0);
                }
                for row in data
                    .get("asks")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    let arr = row.as_array();
                    let Some(arr) = arr else { continue };
                    push_levels(&mut asks, pos(arr.first()), pos(arr.get(1)), 1.0);
                }
                let ts = json_i64(data.get("ts").unwrap_or(&Value::Null));
                Ok(book_value(venue, coin, &symbol, "USDT", bids, asks, ts, "Bitget v2 mix orderbook size is base coin. The contract sizeMultiplier is the order step, not a face value. Taker on this contract matched 6.0 bps.", "https://api.bitget.com/api/v2/mix/market/orderbook"))
            }
            "gate" => {
                let meta = http.get_json(
                    &format!("https://api.gateio.ws/api/v4/futures/usdt/contracts/{symbol}"),
                    timeout,
                )?;
                if meta.get("in_delisting").and_then(|v| v.as_bool()) == Some(true) {
                    anyhow::bail!("gate {symbol} delisting");
                }
                let taker =
                    pos(meta.get("taker_fee_rate")).context("gate taker missing")? * 10_000.0;
                if (taker - 7.5).abs() > 0.01 {
                    anyhow::bail!(
                        "gate taker {taker} bps does not match the cited 7.5; book not scored"
                    );
                }
                let quanto = pos(meta.get("quanto_multiplier")).context("gate quanto missing")?;
                let book = http.get_json(
                    &format!("https://api.gateio.ws/api/v4/futures/usdt/order_book?contract={symbol}&limit=100"),
                    timeout,
                )?;
                let mut bids = Vec::new();
                let mut asks = Vec::new();
                for row in book
                    .get("bids")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    push_levels(&mut bids, pos(row.get("p")), pos(row.get("s")), quanto);
                }
                for row in book
                    .get("asks")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    push_levels(&mut asks, pos(row.get("p")), pos(row.get("s")), quanto);
                }
                let ts = json_f64(book.get("current_us").unwrap_or(&Value::Null))
                    .map(|us| us as i64 / 1000)
                    .or_else(|| {
                        json_f64(book.get("current").unwrap_or(&Value::Null))
                            .map(|s| (s * 1000.0) as i64)
                    });
                Ok(book_value(
                    venue,
                    coin,
                    &symbol,
                    "USDT",
                    bids,
                    asks,
                    ts,
                    &format!(
                        "Gate order size * quanto_multiplier {quanto}. Taker matched 7.5 bps."
                    ),
                    "https://api.gateio.ws/api/v4/futures/usdt/order_book",
                ))
            }
            "hl" => {
                let book = http.post_json(
                    "https://api.hyperliquid.xyz/info",
                    &json!({"type": "l2Book", "coin": symbol}),
                    timeout,
                )?;
                let levels = book
                    .get("levels")
                    .and_then(|v| v.as_array())
                    .context("hl book missing")?;
                let mut bids = Vec::new();
                let mut asks = Vec::new();
                for row in levels
                    .first()
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    push_levels(&mut bids, pos(row.get("px")), pos(row.get("sz")), 1.0);
                }
                for row in levels
                    .get(1)
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    push_levels(&mut asks, pos(row.get("px")), pos(row.get("sz")), 1.0);
                }
                let ts = json_i64(book.get("time").unwrap_or(&Value::Null));
                Ok(book_value(venue, coin, &symbol, "USDC", bids, asks, ts, "Hyperliquid l2Book sz is base coin. The public book returns 20 levels. If those levels cannot fill the shared notional, the row does not clear.", "https://api.hyperliquid.xyz/info l2Book"))
            }
            "kraken" => {
                let book = http.get_json(
                    &format!(
                        "https://futures.kraken.com/derivatives/api/v3/orderbook?symbol={symbol}"
                    ),
                    timeout,
                )?;
                if book.get("result").and_then(|v| v.as_str()) != Some("success") {
                    anyhow::bail!("kraken orderbook result not success");
                }
                let ob = book.get("orderBook").context("kraken orderBook missing")?;
                let mut bids = Vec::new();
                let mut asks = Vec::new();
                for row in ob
                    .get("bids")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    let arr = row.as_array();
                    let Some(arr) = arr else { continue };
                    push_levels(&mut bids, pos(arr.first()), pos(arr.get(1)), 1.0);
                }
                for row in ob
                    .get("asks")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    let arr = row.as_array();
                    let Some(arr) = arr else { continue };
                    push_levels(&mut asks, pos(arr.first()), pos(arr.get(1)), 1.0);
                }
                let ts = book.get("serverTime").and_then(|v| {
                    json_i64(v).or_else(|| {
                        v.as_str().and_then(|s| {
                            chrono::DateTime::parse_from_rfc3339(s)
                                .ok()
                                .map(|dt| dt.timestamp_millis())
                        })
                    })
                });
                Ok(book_value(venue, coin, &symbol, "USD", bids, asks, ts, "Kraken futures orderbook size is base coin. Bids are sorted by price descending so a far bid is not treated as the touch.", "https://futures.kraken.com/derivatives/api/v3/orderbook"))
            }
            "dydx" => {
                let book = http.get_json(
                    &format!("https://indexer.dydx.trade/v4/orderbooks/perpetualMarket/{symbol}"),
                    timeout,
                )?;
                let mut bids = Vec::new();
                let mut asks = Vec::new();
                for row in book
                    .get("bids")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    push_levels(&mut bids, pos(row.get("price")), pos(row.get("size")), 1.0);
                }
                for row in book
                    .get("asks")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    push_levels(&mut asks, pos(row.get("price")), pos(row.get("size")), 1.0);
                }
                Ok(book_value(venue, coin, &symbol, "USD", bids, asks, None, "dYdX indexer order book size is base coin. This response has no exchange timestamp in the payload read here, so freshness is response arrival only.", "https://indexer.dydx.trade/v4/orderbooks/perpetualMarket"))
            }
            _ => anyhow::bail!("no public book reader for {venue}"),
        }
    })();
    match result {
        Ok(v) => v,
        Err(err) => error_book(venue, coin, &symbol, &err.to_string()),
    }
}

pub(super) fn fetch_fx(http: &PublicClient) -> Value {
    let timeout = Duration::from_secs(20);
    let doc = match http.get_json(
        "https://api.kraken.com/0/public/Ticker?pair=USDTZUSD,USDCUSD",
        timeout,
    ) {
        Ok(v) => v,
        Err(err) => {
            return json!({"error": err.to_string(), "USDT": null, "USDC": null});
        }
    };
    let result = doc.get("result").cloned().unwrap_or(json!({}));
    let mut out = Map::new();
    if let Some(obj) = result.as_object() {
        for (key, row) in obj {
            let upper = key.to_uppercase();
            let quote = if upper.contains("USDT") {
                "USDT"
            } else if upper.contains("USDC") {
                "USDC"
            } else {
                continue;
            };
            let ask = row.get("a").and_then(|v| v.as_array());
            let bid = row.get("b").and_then(|v| v.as_array());
            out.insert(
                quote.into(),
                json!({
                    "pair_key": key,
                    "bid": bid.and_then(|a| pos(a.first())),
                    "ask": ask.and_then(|a| pos(a.first())),
                    "bid_size_quote": bid.and_then(|a| pos(a.get(1))),
                    "ask_size_quote": ask.and_then(|a| pos(a.get(1))),
                    "source": "https://api.kraken.com/0/public/Ticker bid/ask, not last and not 1.0",
                }),
            );
        }
    }
    if !out.contains_key("USDT") {
        out.insert("USDT".into(), Value::Null);
    }
    if !out.contains_key("USDC") {
        out.insert("USDC".into(), Value::Null);
    }
    Value::Object(out)
}

pub(super) fn add_dydx_volume(
    http: &PublicClient,
    coins: &[String],
    books: &mut Map<String, Value>,
) {
    if let Ok(markets) = http.get_json(
        "https://indexer.dydx.trade/v4/perpetualMarkets",
        Duration::from_secs(20),
    ) {
        for coin in coins {
            let Some(book) = books.get_mut(&format!("dydx|{coin}")) else {
                continue;
            };
            let vol = markets
                .get("markets")
                .and_then(|v| v.get(format!("{coin}-USD")))
                .and_then(|row| row.get("volume24H"))
                .and_then(json_f64);
            if let Some(obj) = book.as_object_mut() {
                match vol {
                    Some(vol) => {
                        obj.insert("quote_volume_24h".into(), json!(vol));
                        obj.insert(
                            "volume_note".into(),
                            json!("dYdX indexer perpetualMarkets volume24H, USD. A value below the shared notional blocks a fill claim. It is not a zero price."),
                        );
                    }
                    None => {
                        obj.insert(
                            "volume_note".into(),
                            json!("dYdX volume24H was missing. It was not set to zero."),
                        );
                    }
                }
            }
        }
    }
}
