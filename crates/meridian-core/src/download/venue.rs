use super::{
    archive::write_new_json,
    history::{okx_history, records, trim, TIMEOUT},
};
use crate::{
    config::Config,
    http::PublicClient,
    paper::market::{integer, Request},
    timeutil::{DAY_MS, HOUR_MS},
    universe::is_banned_from_cfg,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

pub(super) fn bitget_previous_page_end(oldest: i64, cursor: i64) -> Result<i64> {
    ensure!(oldest < cursor, "Bitget pagination stalled");
    // Bitget rounds the boundary down and can exclude it. Keep the
    // previous page's oldest hour aligned; trim deduplicates any overlap.
    ensure!(oldest % HOUR_MS == 0, "unaligned Bitget candle timestamp");
    Ok(oldest)
}

/// Archive one venue's public hourly closes and settled funding.
pub fn venue_history(
    cfg: &Config,
    venue: &str,
    coin: &str,
    start: i64,
    end: i64,
    out: &Path,
) -> Result<PathBuf> {
    use crate::venues::registry::get_venue;
    let spec = get_venue(venue)?;
    let coin = coin.trim().to_uppercase();
    ensure!(
        !coin.is_empty()
            && coin.bytes().all(|b| b.is_ascii_alphanumeric())
            && !is_banned_from_cfg(&coin, cfg),
        "invalid or blacklisted coin"
    );
    ensure!(
        start >= DAY_MS
            && end > start
            && end - start <= DAY_MS * 30
            && start % HOUR_MS == 0
            && end % HOUR_MS == 0,
        "use an aligned window of at most 30 days"
    );
    let http = PublicClient::new()?;
    let get = |url: &str| http.get_json(url, TIMEOUT);
    let symbol = match venue {
        "okx" => format!("{coin}-USDT-SWAP"),
        "hl" => coin.clone(),
        "bitget" => format!("{coin}USDT"),
        "gate" => format!("{coin}_USDT"),
        "kraken" => format!("PF_{}USD", if coin == "BTC" { "XBT" } else { &coin }),
        "dydx" => format!("{coin}-USD"),
        _ => anyhow::bail!("no verified public history adapter for {venue}"),
    };
    let mut interval = spec.published_interval_hours;
    let mut candles = Vec::new();
    let mut funding = Vec::new();
    let ts = |row: &Value| integer(row).context("missing timestamp");
    let iso = |row: &Value| -> Result<i64> {
        Ok(
            chrono::DateTime::parse_from_rfc3339(row.as_str().context("missing ISO timestamp")?)?
                .timestamp_millis(),
        )
    };
    let seconds_to_ms = |row: &Value| -> Result<i64> {
        ts(row)?
            .checked_mul(1000)
            .context("timestamp is out of range")
    };
    let num = |v: &Value| crate::sim::json_f64(v).filter(|v| v.is_finite());
    let candle = |at, close: &Value, volume: Option<f64>| json!({"ts":at,"close":num(close),"quote_volume":volume});
    let rate = |at, raw: &Value| json!({"ts":at,"rate":num(raw)});
    let funding_start = start - DAY_MS;
    let throttle = || thread::sleep(Duration::from_millis(60));
    match venue {
        "okx" => {
            for r in okx_history(
                &http,
                "market/history-candles?bar=1H&",
                &symbol,
                start,
                Some(end),
                |r| &r[0],
            )? {
                candles.push(candle(ts(&r[0])?, &r[4], num(&r[7])));
            }
            for r in okx_history(
                &http,
                "public/funding-rate-history?",
                &symbol,
                funding_start,
                Some(end + 1),
                |r| &r["fundingTime"],
            )? {
                funding.push(rate(ts(&r["fundingTime"])?, &r["realizedRate"]));
            }
        }
        "hl" => {
            let raw=Request::hl("candles",json!({"type":"candleSnapshot","req":{"coin":symbol,"interval":"1h","startTime":start,"endTime":end}})).send(&http,TIMEOUT)?;
            for r in records(&raw)? {
                candles.push(candle(
                    ts(&r["t"])?,
                    &r["c"],
                    num(&r["c"]).zip(num(&r["v"])).map(|(c, v)| c * v),
                ));
            }
            let mut cursor = funding_start;
            for _ in 0..4 {
                let raw = Request::hl(
                    "funding",
                    json!({"type":"fundingHistory","coin":symbol,"startTime":cursor,"endTime":end}),
                )
                .send(&http, TIMEOUT)?;
                let rows = records(&raw)?;
                if rows.is_empty() {
                    break;
                }
                let mut last = cursor - 1;
                for r in rows {
                    let at = ts(&r["time"])?;
                    last = last.max(at);
                    funding.push(rate(at, &r["fundingRate"]));
                }
                ensure!(last >= cursor, "HL pagination stalled");
                if last >= end - HOUR_MS {
                    break;
                }
                cursor = last + 1;
                throttle();
            }
        }
        "bitget" => {
            let base = "https://api.bitget.com/api/v2/mix/market";
            let filters = format!("symbol={symbol}&productType=USDT-FUTURES");
            let meta = get(&format!("{base}/contracts?{filters}"))?;
            let item = &meta["data"][0];
            ensure!(
                item["symbolStatus"] == "normal"
                    && num(&item["takerFeeRate"])
                        .is_some_and(|fee| (fee * 10000. - spec.taker_bps).abs() <= 0.01),
                "Bitget contract or taker fee failed verification"
            );
            interval = num(&item["fundInterval"]);
            let mut cursor = end;
            for _ in 0..10 {
                let raw=get(&format!("{base}/history-candles?{filters}&granularity=1H&startTime={start}&endTime={cursor}&limit=200"))?;
                let rows = records(&raw["data"])?;
                if rows.is_empty() {
                    break;
                }
                let mut oldest = cursor;
                for r in rows {
                    let at = ts(&r[0])?;
                    oldest = oldest.min(at);
                    candles.push(candle(at, &r[4], num(&r[6])));
                }
                if oldest <= start {
                    break;
                }
                cursor = bitget_previous_page_end(oldest, cursor)?;
                throttle();
            }
            for page in 1..=20 {
                let raw = get(&format!(
                    "{base}/history-fund-rate?{filters}&pageSize=100&pageNo={page}"
                ))?;
                let rows = records(&raw["data"])?;
                let mut oldest = i64::MAX;
                for r in rows {
                    let at = ts(&r["fundingTime"])?;
                    oldest = oldest.min(at);
                    funding.push(rate(at, &r["fundingRate"]));
                }
                if rows.len() < 100 || oldest <= funding_start {
                    break;
                }
                throttle();
            }
        }
        "gate" => {
            let base = "https://api.gateio.ws/api/v4/futures/usdt";
            let meta = get(&format!("{base}/contracts/{symbol}"))?;
            ensure!(
                meta["in_delisting"] == false
                    && num(&meta["taker_fee_rate"])
                        .is_some_and(|fee| (fee * 10000. - spec.taker_bps).abs() <= 0.01),
                "Gate contract or taker fee failed verification"
            );
            interval = num(&meta["funding_interval"]).map(|s| s / 3600.);
            let raw = get(&format!(
                "{base}/candlesticks?contract={symbol}&interval=1h&from={}&to={}",
                start / 1000,
                end / 1000
            ))?;
            for r in records(&raw)? {
                candles.push(candle(seconds_to_ms(&r["t"])?, &r["c"], num(&r["sum"])));
            }
            let raw = get(&format!("{base}/funding_rate?contract={symbol}&limit=1000"))?;
            for r in records(&raw)? {
                funding.push(rate(seconds_to_ms(&r["t"])?, &r["r"]));
            }
        }
        "kraken" => {
            let base = "https://futures.kraken.com";
            let meta = get(&format!("{base}/derivatives/api/v3/instruments"))?;
            ensure!(
                records(&meta["instruments"])?
                    .iter()
                    .any(|r| r["symbol"] == symbol && r["tradeable"] == true),
                "Kraken contract is unavailable"
            );
            let raw = get(&format!(
                "{base}/api/charts/v1/trade/{symbol}/1h?from={}&to={}",
                start / 1000,
                end / 1000
            ))?;
            for r in records(&raw["candles"])? {
                candles.push(candle(
                    ts(&r["time"])?,
                    &r["close"],
                    num(&r["close"]).zip(num(&r["volume"])).map(|(c, v)| c * v),
                ));
            }
            let raw = get(&format!(
                "{base}/derivatives/api/v3/historical-funding-rates?symbol={symbol}"
            ))?;
            for r in records(&raw["rates"])? {
                funding.push(rate(iso(&r["timestamp"])?, &r["relativeFundingRate"]));
            }
        }
        "dydx" => {
            let base = "https://indexer.dydx.trade/v4";
            let meta = get(&format!("{base}/perpetualMarkets"))?;
            ensure!(
                meta["markets"][&symbol]["status"] == "ACTIVE",
                "dYdX contract is unavailable"
            );
            for (path, key, stamp_field, cursor_key, is_funding, start) in [
                (
                    format!("candles/perpetualMarkets/{symbol}?resolution=1HOUR&limit=100"),
                    "candles",
                    "startedAt",
                    "toISO",
                    false,
                    start,
                ),
                (
                    format!("historicalFunding/{symbol}?limit=100"),
                    "historicalFunding",
                    "effectiveAt",
                    "effectiveBeforeOrAt",
                    true,
                    funding_start,
                ),
            ] {
                let mut cursor = end;
                for _ in 0..12 {
                    let until = chrono::DateTime::from_timestamp_millis(cursor)
                        .context("invalid cursor")?
                        .format("%Y-%m-%dT%H%%3A%M%%3A%S%.3fZ");
                    let raw = get(&format!("{base}/{path}&{cursor_key}={until}"))?;
                    let rows = records(&raw[key])?;
                    let mut oldest = cursor;
                    for r in rows {
                        let at = iso(&r[stamp_field])?;
                        oldest = oldest.min(at);
                        if is_funding {
                            funding.push(rate(at, &r["rate"]));
                        } else {
                            candles.push(candle(at, &r["close"], num(&r["usdVolume"])));
                        }
                    }
                    if rows.len() < 100 || oldest <= start {
                        break;
                    }
                    ensure!(oldest < cursor, "dYdX pagination stalled");
                    cursor = oldest - 1;
                    throttle();
                }
            }
        }
        _ => anyhow::bail!("no verified public history adapter for {venue}"),
    }
    let candles = trim(candles, |r| &r["ts"], start, end)?;
    let funding = trim(funding, |r| &r["ts"], funding_start, end + 1)?;
    let expected = ((end - start) / HOUR_MS) as usize;
    let times: Vec<_> = funding
        .iter()
        .filter(|r| r["rate"].as_f64().is_some())
        .filter_map(|r| r["ts"].as_i64())
        .collect();
    let interval_h = crate::venues::clock::resolve_interval(interval, &times).0;
    let funding_complete = crate::funding::covers_window(&times, interval_h, start, end);
    let status = if funding_complete
        && candles.len() == expected
        && candles
            .iter()
            .all(|r| r["close"].as_f64().is_some_and(|v| v > 0.))
    {
        "COMPLETE"
    } else {
        "INVALID_DECLARED_GAP"
    };
    fs::create_dir_all(out)?;
    let path = out.join(format!("{}_{venue}.json", coin.to_lowercase()));
    write_new_json(
        &path,
        &json!({"venue":venue,"coin":coin,"symbol":symbol,"quote":spec.quote,"history":spec.history_note,"published_interval_hours":interval,"candles":candles,"funding":funding,"coverage_status":status,"executable_book":false,"window_start_ms":start,"window_end_ms":end}),
    )?;
    Ok(path)
}

/// Archive Kraken spot conversion rates with their original sparse coverage.
pub fn fx_history(start: i64, end: i64, out: &Path) -> Result<PathBuf> {
    ensure!(
        start >= DAY_MS
            && end > start
            && end - start <= 30 * DAY_MS
            && start % HOUR_MS == 0
            && end % HOUR_MS == 0,
        "use an aligned window of at most 30 days"
    );
    let http = PublicClient::new()?;
    fs::create_dir_all(out)?;
    for (name, pair) in [("USDTUSD", "USDTZUSD"), ("USDCUSD", "USDCUSD")] {
        let source = format!(
            "https://api.kraken.com/0/public/OHLC?pair={pair}&interval=60&since={}",
            start / 1000
        );
        let raw = http.get_json(&source, TIMEOUT)?;
        ensure!(
            records(&raw["error"])?.is_empty(),
            "Kraken OHLC error: {}",
            raw["error"]
        );
        let result = raw["result"]
            .as_object()
            .context("missing Kraken OHLC result")?;
        let (_, series) = result
            .iter()
            .find(|(key, _)| *key != "last")
            .context("missing Kraken FX series")?;
        let mut candles = Vec::new();
        for row in records(series)? {
            let stamp = integer(&row[0])
                .and_then(|stamp| stamp.checked_mul(1000))
                .context("invalid FX timestamp")?;
            let close = crate::sim::json_f64(&row[4])
                .filter(|p| p.is_finite() && *p > 0.0)
                .context("invalid FX close")?;
            if (start..end).contains(&stamp) {
                candles.push(json!({"ts":stamp,"close":close}));
            }
        }
        let status = if candles.len() == ((end - start) / HOUR_MS) as usize {
            "COMPLETE"
        } else {
            "INVALID_DECLARED_GAP"
        };
        write_new_json(
            &out.join(format!("fx_{}.json", name.to_lowercase())),
            &json!({"pair":name,"source":source,"coverage_status":status,"candles":candles,"window_start_ms":start,"window_end_ms":end}),
        )?;
    }
    Ok(out.to_path_buf())
}
