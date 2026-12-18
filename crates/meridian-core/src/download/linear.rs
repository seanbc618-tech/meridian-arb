use super::{
    archive::write_new_json,
    history::{okx_funding_window, okx_history, records, trim, TIMEOUT},
};
use crate::{
    config::{symbol_spec, Config},
    http::PublicClient,
    paper::market::{integer, Request},
    timeutil::{clocks, DAY_MS, HOUR_MS},
    universe::is_banned_from_cfg,
};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

pub fn linear(cfg: &Config, coin: &str, days: i64, out: &Path) -> Result<PathBuf> {
    let coin = coin.trim().to_uppercase();
    ensure!(
        !coin.is_empty() && coin.bytes().all(|b| b.is_ascii_alphanumeric()),
        "invalid coin"
    );
    ensure!((1..=180).contains(&days), "days must be between 1 and 180");
    let default_inst = format!("{coin}-USDT-SWAP");
    let (inst, hl) = symbol_spec(cfg, &coin)
        .map(|s| (s.okx_inst_id.as_str(), s.hl_coin.as_str()))
        .unwrap_or((&default_inst, &coin));
    ensure!(
        [coin.as_str(), inst, hl]
            .iter()
            .all(|s| !is_banned_from_cfg(s, cfg)),
        "blacklisted contract"
    );
    let end = Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    let start = end - days * DAY_MS;
    let folder = out.join(format!(
        "linear_{}",
        Utc::now().format("%Y%m%dT%H%M%S%.9fZ")
    ));
    let http = PublicClient::new()?;
    let okx = okx_history(
        &http,
        "market/history-candles?bar=1H&",
        inst,
        start,
        None,
        |r| &r[0],
    )?;
    let okx_fr = okx_funding_window(&http, inst, start, end)?;
    let h= Request::hl("candles",json!({"type":"candleSnapshot","req":{"coin":hl,"interval":"1h","startTime":start,"endTime":end}})).send(&http,TIMEOUT)?;
    let mut hf = vec![];
    let mut cursor = start;
    for _ in 0..40 {
        let raw = Request::hl(
            "funding",
            json!({"type":"fundingHistory","coin":hl,"startTime":cursor,"endTime":end}),
        )
        .send(&http, TIMEOUT)?;
        let rows = records(&raw)?;
        if rows.is_empty() {
            break;
        }
        let last = rows
            .iter()
            .filter_map(|r| integer(&r["time"]))
            .max()
            .context("missing HL funding time")?;
        ensure!(last >= cursor, "HL funding pagination stalled");
        hf.extend_from_slice(rows);
        if last >= end - HOUR_MS {
            break;
        }
        cursor = last + 1;
        thread::sleep(Duration::from_millis(50));
    }
    let okx = trim(okx, |r| &r[0], start, end)?;
    let h = trim(records(&h)?.to_vec(), |r| &r["t"], start, end)?;
    let hf = trim(hf, |r| &r["time"], start, end)?;
    let okx_ts: std::collections::BTreeSet<_> = okx.iter().filter_map(|r| integer(&r[0])).collect();
    let paired = h
        .iter()
        .filter_map(|r| integer(&r["t"]))
        .filter(|t| okx_ts.contains(t))
        .count();
    let expected = (days * 24) as usize;
    let okx_times: Vec<_> = okx_fr
        .iter()
        .filter(|r| crate::paper::market::number(&r["realizedRate"]).is_some())
        .filter_map(|r| integer(&r["fundingTime"]))
        .collect();
    let hl_times: Vec<_> = hf
        .iter()
        .filter(|r| crate::paper::market::number(&r["fundingRate"]).is_some())
        .filter_map(|r| integer(&r["time"]))
        .collect();
    let interval = crate::funding::infer_okx_interval_hours(&okx_times).0;
    let funding_complete = crate::funding::covers_window(&okx_times, interval, start, end)
        && crate::funding::covers_window(&hl_times, Some(1.), start, end);
    let status = if paired < expected || !funding_complete {
        "INVALID_DECLARED_GAP"
    } else {
        "COMPLETE"
    };
    let doc = json!({"coin":coin,"okx_inst_id":inst,"fetched":clocks(Utc::now().timestamp_millis()),"start_ms":start,"end_ms":end,"days":days,"coverage":{"status":status,"expected_hours":expected,"matched_hours":paired,"funding_complete":funding_complete,"short_of_request":paired<expected},"okx_candles":okx,"hl_candles":h,"okx_funding":okx_fr,"hl_funding":hf});
    fs::create_dir_all(out)?;
    fs::create_dir(&folder)?;
    let path = folder.join(format!("{}_{}d.json", coin.to_lowercase(), days));
    let mut file = File::create_new(&path)?;
    serde_json::to_writer(&mut file, &doc)?;
    writeln!(file)?;
    Ok(path)
}

/// Re-query the original intrabar windows and preserve supplier gaps.
pub fn intrabar(cfg: &Config, out: &Path) -> Result<Value> {
    let mut pack = crate::intrabar::load_pack(cfg)?;
    let http = PublicClient::new()?;
    for window in pack["windows"]
        .as_array_mut()
        .context("missing archived windows")?
    {
        let start = integer(&window["start_ms"]).context("missing window start")?;
        let end = integer(&window["end_ms"]).context("missing window end")?;
        let inst = window["okx_inst"]
            .as_str()
            .context("missing OKX contract")?
            .to_owned();
        let coin = window["hl_coin"]
            .as_str()
            .context("missing HL contract")?
            .to_owned();
        ensure!(
            [&inst, &coin].iter().all(|s| !is_banned_from_cfg(s, cfg)),
            "blacklisted contract"
        );
        window["okx"] = json!({});
        window["hl"] = json!({});
        for interval in ["1m", "5m"] {
            let rows = okx_history(
                &http,
                &format!("market/history-candles?bar={interval}&"),
                &inst,
                start,
                Some(end),
                |r| &r[0],
            )?;
            let rows = trim(rows, |r| &r[0], start, end)?;
            let step = if interval == "1m" { 60_000 } else { 300_000 };
            let gaps: Vec<_> = rows
                .windows(2)
                .filter_map(|pair| {
                    let left = integer(&pair[0][0])?;
                    let right = integer(&pair[1][0])?;
                    (right - left != step)
                        .then(|| json!({"from_ms":left,"to_ms":right,"step_ms":right-left}))
                })
                .collect();
            let unconfirmed = rows
                .iter()
                .filter(|r| r.get(8).is_some_and(|v| v != "1" && v != 1))
                .count();
            let status = if rows.len() == ((end - start) / step) as usize && gaps.is_empty() {
                "COMPLETE"
            } else {
                "INVALID_DECLARED_GAP"
            };
            window["okx"][interval] = json!({"n":rows.len(),"gaps":gaps,"unconfirmed":unconfirmed,"bars":rows,"status":status});
        }
        for interval in ["1m", "5m", "1h"] {
            let raw=Request::hl("intrabar",json!({"type":"candleSnapshot","req":{"coin":coin,"interval":interval,"startTime":start,"endTime":end}})).send(&http,TIMEOUT)?;
            let rows = trim(records(&raw)?.to_vec(), |r| &r["t"], start, end)?;
            let status = if rows.is_empty() {
                "INVALID_DECLARED_GAP"
            } else {
                "AVAILABLE"
            };
            window["hl"][interval] = json!({"n_returned":records(&raw)?.len(),"n_open_in_window":rows.len(),"bars":rows,"status":status});
        }
    }
    let time = clocks(Utc::now().timestamp_millis());
    pack["fetched_at_utc"] = time["utc"].clone();
    pack["fetched_at_bjt"] = time["beijing"].clone();
    pack.as_object_mut()
        .context("invalid intrabar pack")?
        .remove("hl_recent_control");
    let path = out.join("alt_basis_intrabar_1m_5m.json");
    pack["data_file"] = json!(path.display().to_string());
    write_new_json(&path, &pack)?;
    Ok(pack)
}
