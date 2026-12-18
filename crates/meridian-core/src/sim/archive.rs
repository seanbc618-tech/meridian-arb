use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::Bar;
use crate::config::Config;

fn okx_close_map(rows: &Value) -> BTreeMap<i64, f64> {
    let mut out = BTreeMap::new();
    for r in rows.as_array().into_iter().flatten() {
        if let Some(arr) = r.as_array() {
            if arr.len() >= 5 {
                if let (Some(ts), Some(c)) = (json_i64(&arr[0]), json_f64(&arr[4])) {
                    out.insert(ts, c);
                }
            }
        }
    }
    out
}

fn hl_close_map(rows: &Value) -> BTreeMap<i64, f64> {
    let mut out = BTreeMap::new();
    let Some(list) = rows.as_array() else {
        return out;
    };
    for r in list {
        if let Some(obj) = r.as_object() {
            let ts = obj
                .get("t")
                .and_then(json_i64)
                .or_else(|| obj.get("T").and_then(json_i64))
                .unwrap_or(0);
            let c = obj
                .get("c")
                .and_then(json_f64)
                .or_else(|| obj.get("close").and_then(json_f64));
            if ts != 0 {
                if let Some(c) = c {
                    out.insert(ts, c);
                }
            }
        } else if let Some(arr) = r.as_array() {
            if arr.len() >= 5 {
                if let (Some(ts), Some(c)) = (json_i64(&arr[0]), json_f64(&arr[4])) {
                    out.insert(ts, c);
                }
            }
        }
    }
    out
}

fn nearest(map: &BTreeMap<i64, f64>, ts: i64) -> Option<f64> {
    if let Some(v) = map.get(&ts) {
        return Some(*v);
    }
    let mut d = 1000i64;
    while d <= 120_000 {
        if let Some(v) = map.get(&(ts - d)) {
            return Some(*v);
        }
        if let Some(v) = map.get(&(ts + d)) {
            return Some(*v);
        }
        d += 1000;
    }
    None
}

pub fn json_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// Cache files store some timestamps as strings. `as_i64` misses those.
pub fn json_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

pub(super) fn funding_events(pack: &Value, archive: bool) -> (Vec<(i64, f64)>, Vec<(i64, f64)>) {
    let mut okx = Vec::new();
    if let Some(rows) = pack.get("okx_funding").and_then(|v| v.as_array()) {
        for r in rows {
            if let (Some(t), Some(rate)) = (
                r.get("fundingTime").and_then(json_i64),
                r.get(if archive {
                    "realizedRate"
                } else {
                    "fundingRate"
                })
                .and_then(json_f64)
                .filter(|v| v.is_finite()),
            ) {
                okx.push((t, rate));
            }
        }
    }
    okx.sort_by_key(|r| r.0);
    let mut hl = Vec::new();
    if let Some(rows) = pack.get("hl_funding").and_then(|v| v.as_array()) {
        for r in rows {
            if let (Some(t), Some(rate)) = (
                r.get("time").and_then(json_i64),
                r.get("fundingRate").and_then(json_f64),
            ) {
                hl.push((t, rate));
            }
        }
    }
    hl.sort_by_key(|r| r.0);
    (okx, hl)
}

pub(super) fn build_bars(pack: &Value) -> Vec<Bar> {
    let okx_px = okx_close_map(pack.get("okx_candles").unwrap_or(&Value::Null));
    let hl_px = hl_close_map(pack.get("hl_candles").unwrap_or(&Value::Null));
    let mut bars = Vec::new();
    for (ts, op) in &okx_px {
        let Some(hp) = nearest(&hl_px, *ts) else {
            continue;
        };
        let mid = (op + hp) / 2.0;
        let spread = if mid == 0.0 {
            None
        } else {
            Some((op - hp) / mid * 10000.0)
        };
        bars.push(Bar {
            ts: *ts,
            okx: Some(*op),
            hl: Some(hp),
            spread_bps: spread,
        });
    }
    bars
}

pub(super) fn load_pack(cfg: &Config, coin: &str, days: i64, refresh: bool) -> Result<Value> {
    if refresh {
        bail!("refusing to refresh: this command reads existing caches and will not rewrite btc_30d.json, btc_30d_refresh.json, or *_30d/_90d/_180d files");
    }
    let name = format!("{}_{days}d.json", coin.to_lowercase());
    if name == "btc_30d.json" && coin != "BTC" {
        bail!("refusing to load a non-BTC request as the locked BTC cache");
    }
    let path = cfg.repo_root.join("backtest/data").join(&name);
    if !path.exists() {
        bail!(
            "missing cache {}; refusing to download over a locked name",
            path.display()
        );
    }
    let mut pack: Value = serde_json::from_str(
        &fs::read_to_string(&path).with_context(|| path.display().to_string())?,
    )?;
    if let Some(obj) = pack.as_object_mut() {
        obj.insert(
            "_cache".into(),
            Value::String(format!("backtest/data/{name}")),
        );
        obj.insert("_refreshed".into(), Value::Bool(false));
    }
    Ok(pack)
}

// The frozen BTC pack predates the labeled archive schema and uses the
// original cache's time alignment and funding interpretation.
pub(crate) fn read_linear_archive(cfg: &Config, path: &Path) -> Result<(Value, bool)> {
    let bytes = fs::read(path).with_context(|| format!("read archive {}", path.display()))?;
    let mut data: Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("parse archive {}", path.display()))?;
    let legacy = data.get("coin").is_none()
        && data.get("coverage").is_none()
        && fs::read(cfg.repo_root.join("backtest/data/btc_30d.json"))
            .is_ok_and(|frozen| frozen == bytes);
    if legacy {
        data["coin"] = json!("BTC");
    }
    Ok((data, legacy))
}
