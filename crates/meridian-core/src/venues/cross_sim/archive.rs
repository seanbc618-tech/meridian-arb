use crate::config::Config;
use crate::sim::json_f64;
use crate::timeutil::bjt_minute;
use crate::venues::clock::resolve_interval;
use crate::venues::registry::{get_venue, is_locked_hl_okx};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(super) fn event_list(v: Option<&Value>) -> Vec<(i64, f64)> {
    let mut rows = Vec::new();
    let Some(arr) = v.and_then(|v| v.as_array()) else {
        return rows;
    };
    for item in arr {
        if let Some(pair) = item.as_array() {
            if pair.len() >= 2 {
                if let (Some(ts), Some(rate)) = (pair[0].as_i64(), json_f64(&pair[1])) {
                    rows.push((ts, rate));
                }
            }
        } else if let Some(obj) = item.as_object() {
            if let (Some(ts), Some(rate)) = (
                obj.get("ts").and_then(|v| v.as_i64()),
                obj.get("rate").and_then(json_f64),
            ) {
                rows.push((ts, rate));
            }
        }
    }
    rows.sort_by_key(|r| r.0);
    rows
}

fn fx_map(root: &Path, name: &str, archive: bool) -> BTreeMap<i64, f64> {
    let path = root.join(format!("fx_{}.json", name.to_lowercase()));
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        return out;
    };
    if archive && (doc["pair"] != name || doc["coverage_status"] != "COMPLETE") {
        return out;
    }
    if let Some(rows) = doc.get("candles").and_then(|v| v.as_array()) {
        for row in rows {
            if let (Some(ts), Some(close)) = (
                row.get("ts").and_then(|v| v.as_i64()),
                row.get("close").and_then(json_f64),
            ) {
                if close.is_finite() && close > 0. {
                    out.insert(ts, close);
                }
            }
        }
    }
    out
}

fn usd(close: f64, quote: &str, fx: &BTreeMap<&str, BTreeMap<i64, f64>>, ts: i64) -> Option<f64> {
    if quote == "USD" {
        return Some(close);
    }
    let key = match quote {
        "USDT" => "USDTUSD",
        "USDC" => "USDCUSD",
        _ => return None,
    };
    let rate = fx.get(key)?.get(&ts)?;
    Some(close * rate)
}

fn volume_usd(
    quote_volume: Option<f64>,
    quote: &str,
    fx: &BTreeMap<&str, BTreeMap<i64, f64>>,
    ts: i64,
) -> Option<f64> {
    let qv = quote_volume?;
    if quote == "USD" {
        return Some(qv);
    }
    Some(qv * usd(1.0, quote, fx, ts)?)
}

pub fn build_pack(cfg: &Config, coin: &str, left: &str, right: &str) -> Result<Value> {
    build_pack_from(
        cfg,
        coin,
        left,
        right,
        &cfg.repo_root.join("backtest/data/xvenue"),
        false,
    )
}

pub(super) fn build_pack_from(
    cfg: &Config,
    coin: &str,
    left: &str,
    right: &str,
    root: &Path,
    verify_archive: bool,
) -> Result<Value> {
    anyhow::ensure!(
        !coin.is_empty()
            && coin.bytes().all(|byte| byte.is_ascii_alphanumeric())
            && !crate::universe::is_banned_from_cfg(coin, cfg),
        "invalid or blacklisted coin"
    );
    if is_locked_hl_okx(left, right) {
        bail!("HL+OKX stays on the locked plugins; this host will not reprice that pair");
    }
    let left_spec = get_venue(left)?;
    let right_spec = get_venue(right)?;
    let left_path = root.join(format!("{}_{}.json", coin.to_lowercase(), left));
    let right_path = root.join(format!("{}_{}.json", coin.to_lowercase(), right));
    let left_doc: Value = serde_json::from_str(
        &fs::read_to_string(&left_path)
            .with_context(|| format!("missing {}", left_path.display()))?,
    )?;
    let right_doc: Value = serde_json::from_str(
        &fs::read_to_string(&right_path)
            .with_context(|| format!("missing {}", right_path.display()))?,
    )?;
    if verify_archive {
        for (doc, venue) in [(&left_doc, left), (&right_doc, right)] {
            anyhow::ensure!(
                doc["venue"] == venue && doc["coin"] == coin,
                "archive contract does not match replay"
            );
            anyhow::ensure!(
                matches!(
                    doc["coverage_status"].as_str(),
                    Some("COMPLETE" | "INVALID_DECLARED_GAP")
                ),
                "unknown {venue} archive status"
            );
        }
        for key in ["window_start_ms", "window_end_ms"] {
            anyhow::ensure!(
                left_doc[key].as_i64().is_some() && left_doc[key] == right_doc[key],
                "archive windows differ"
            );
        }
    }
    let usdt = fx_map(root, "USDTUSD", verify_archive);
    let usdc = fx_map(root, "USDCUSD", verify_archive);
    let mut fx: BTreeMap<&str, BTreeMap<i64, f64>> = BTreeMap::new();
    fx.insert("USDTUSD", usdt);
    fx.insert("USDCUSD", usdc);
    let mut left_px = BTreeMap::new();
    let mut right_px = BTreeMap::new();
    for row in left_doc
        .get("candles")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        if let Some(ts) = row.get("ts").and_then(|v| v.as_i64()) {
            left_px.insert(ts, row.clone());
        }
    }
    for row in right_doc
        .get("candles")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        if let Some(ts) = row.get("ts").and_then(|v| v.as_i64()) {
            right_px.insert(ts, row.clone());
        }
    }
    let mut bars = Vec::new();
    let mut dropped_fx = 0i64;
    for (&ts, left_row) in &left_px {
        let Some(right_row) = right_px.get(&ts) else {
            continue;
        };
        let (Some(l_close), Some(r_close)) =
            (json_f64(&left_row["close"]), json_f64(&right_row["close"]))
        else {
            continue;
        };
        if !l_close.is_finite() || !r_close.is_finite() || l_close <= 0. || r_close <= 0. {
            continue;
        }
        let l_usd = usd(l_close, left_spec.quote, &fx, ts);
        let r_usd = usd(r_close, right_spec.quote, &fx, ts);
        let (Some(l_usd), Some(r_usd)) = (l_usd, r_usd) else {
            dropped_fx += 1;
            continue;
        };
        bars.push(json!({
            "ts": ts,
            "left": l_usd,
            "right": r_usd,
            "left_volume_usd": volume_usd(left_row.get("quote_volume").and_then(json_f64), left_spec.quote, &fx, ts),
            "right_volume_usd": volume_usd(right_row.get("quote_volume").and_then(json_f64), right_spec.quote, &fx, ts),
        }));
    }
    let left_events = event_list(left_doc.get("funding"));
    let right_events = event_list(right_doc.get("funding"));
    let interval_of =
        |doc: &Value, spec: &crate::venues::spec::VenueSpec, events: &[(i64, f64)]| {
            let published = doc
                .get("published_interval_hours")
                .and_then(json_f64)
                .or(spec.published_interval_hours);
            let times: Vec<i64> = events.iter().map(|(t, _)| *t).collect();
            resolve_interval(published, &times)
        };
    let (l_int, l_src) = interval_of(&left_doc, left_spec, &left_events);
    let (r_int, r_src) = interval_of(&right_doc, right_spec, &right_events);
    let mut gap = bars.is_empty() || left_events.is_empty() || right_events.is_empty();
    if verify_archive {
        let start = left_doc["window_start_ms"]
            .as_i64()
            .context("archive start")?;
        let end = left_doc["window_end_ms"].as_i64().context("archive end")?;
        let span = end.checked_sub(start).context("invalid archive window")?;
        anyhow::ensure!(
            start >= 0
                && span > 0
                && span <= 30 * crate::timeutil::DAY_MS
                && span % crate::timeutil::HOUR_MS == 0,
            "invalid archive window"
        );
        gap |= left_doc["coverage_status"] != "COMPLETE"
            || right_doc["coverage_status"] != "COMPLETE"
            || bars.len() as i64 != span / crate::timeutil::HOUR_MS
            || bars
                .iter()
                .enumerate()
                .any(|(i, b)| b["ts"] != start + i as i64 * crate::timeutil::HOUR_MS);
        for (events, interval) in [(&left_events, l_int), (&right_events, r_int)] {
            let times: Vec<_> = events
                .iter()
                .filter(|e| e.1.is_finite())
                .map(|e| e.0)
                .collect();
            gap |= !crate::funding::covers_window(&times, interval, start, end);
        }
    }
    let mut notes = Vec::new();
    for doc in [&left_doc, &right_doc] {
        if let Some(n) = doc.get("funding_note").and_then(|v| v.as_str()) {
            if !n.is_empty() {
                notes.push(n.to_string());
            }
        }
    }
    let start = bars
        .first()
        .and_then(|b| b.get("ts"))
        .and_then(|v| v.as_i64());
    let end = bars
        .last()
        .and_then(|b| b.get("ts"))
        .and_then(|v| v.as_i64());
    Ok(json!({
        "coin": coin.to_uppercase(),
        "left": left,
        "right": right,
        "left_symbol": left_doc.get("symbol").cloned().unwrap_or(Value::String(coin.into())),
        "right_symbol": right_doc.get("symbol").cloned().unwrap_or(Value::String(coin.into())),
        "bars": bars,
        "funding": { left: left_events.iter().map(|(t, r)| json!([t, r])).collect::<Vec<_>>(), right: right_events.iter().map(|(t, r)| json!([t, r])).collect::<Vec<_>>() },
        "intervals": { left: l_int, right: r_int },
        "interval_sources": { left: l_src, right: r_src },
        "funding_notes": notes,
        "coverage": {
            "status": if gap {"INVALID_DECLARED_GAP"}else if dropped_fx>0 {"PARTIAL"}else{"COMPLETE"},
            "left_candles": left_px.len(),
            "right_candles": right_px.len(),
            "matched_bars": bars.len(),
            "dropped_missing_fx": dropped_fx,
            "start_ms": start,
            "end_ms": end,
            "start_bjt": start.map(bjt_minute),
            "end_bjt": end.map(bjt_minute),
            "left_funding_events": left_events.len(),
            "right_funding_events": right_events.len(),
        },
    }))
}
