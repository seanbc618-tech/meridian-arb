use crate::{
    http::PublicClient,
    paper::market::{integer, Request},
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{collections::BTreeMap, thread, time::Duration};

pub(super) const TIMEOUT: Duration = Duration::from_secs(20);

pub(super) fn records(raw: &Value) -> Result<&[Value]> {
    raw.as_array()
        .map(Vec::as_slice)
        .context("expected public data array")
}

pub(crate) fn trim(
    rows: Vec<Value>,
    key: impl Fn(&Value) -> &Value,
    start: i64,
    end: i64,
) -> Result<Vec<Value>> {
    let mut out = BTreeMap::new();
    for row in rows {
        let at = integer(key(&row)).context("missing row timestamp")?;
        if (start..end).contains(&at) {
            out.insert(at, row);
        }
    }
    Ok(out.into_values().collect())
}

pub(super) fn okx_history(
    http: &PublicClient,
    path: &str,
    inst: &str,
    start: i64,
    mut cursor: Option<i64>,
    key: impl Fn(&Value) -> &Value,
) -> Result<Vec<Value>> {
    let mut all = vec![];
    for _ in 0..150 {
        let after = cursor.map_or(String::new(), |c| format!("&after={c}"));
        let response = Request::okx(path, format!("{path}instId={inst}&limit=100{after}"))
            .send(http, TIMEOUT)?;
        let batch = records(&response["data"])?;
        if batch.is_empty() {
            break;
        }
        let oldest = batch
            .iter()
            .map(|r| integer(key(r)).context("missing OKX timestamp"))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .min()
            .context("empty OKX timestamp page")?;
        ensure!(cursor.is_none_or(|c| oldest < c), "OKX pagination stalled");
        all.extend_from_slice(batch);
        if oldest <= start {
            break;
        }
        cursor = Some(oldest);
        thread::sleep(Duration::from_millis(50));
    }
    Ok(all)
}

pub(crate) fn okx_funding_window(
    http: &PublicClient,
    inst: &str,
    start: i64,
    end: i64,
) -> Result<Vec<Value>> {
    let rows = okx_history(
        http,
        "public/funding-rate-history?",
        inst,
        start,
        Some(end),
        |r| &r["fundingTime"],
    )?;
    trim(rows, |r| &r["fundingTime"], start, end)
}
