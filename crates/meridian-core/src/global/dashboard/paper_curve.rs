//! Paper ledger inputs for saved reports, stopped runs and live checkpoints.
use super::{
    loader::{downsample_curve, read_optional_json},
    model::CurvePoint,
};
use crate::global::paper::{
    report::{read_report, PairAttribution},
    PaperActionKind,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufRead, BufReader},
    path::Path,
};

// Checkpoints store decimal strings, whereas exported reports use JSON numbers.
fn amount(obj: &Value, key: &str) -> Result<f64> {
    let v = &obj[key];
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|x| x.is_finite())
        .with_context(|| format!("missing or invalid paper {key}"))
}

fn live_report(state: &Value) -> Result<Value> {
    ensure!(state["orders_submitted"] != true, "invalid paper state");
    let initial = amount(state, "initial_capital_usd")?;
    ensure!(initial > 0., "invalid paper initial capital");
    let equity = amount(state, "equity_usd")?;
    Ok(json!({
        "initial_equity_usd": initial,
        "polls_completed": state["poll_count"],
        "return_pct": (equity / initial - 1.) * 100.,
        "stop": {
            "final_equity_usd": equity,
            "max_drawdown_pct": amount(state, "max_drawdown_pct")?,
            "hard_circuit": state["hard_circuit"].as_bool().context("missing hard_circuit")?,
        }
    }))
}

#[derive(Deserialize)]
struct Event {
    ts_ms: i64,
    equity_usd: f64,
    pair_key: Option<String>,
    kind: Option<PaperActionKind>,
    #[serde(default)]
    pnl_usd: f64,
    #[serde(default)]
    fee_usd: f64,
    #[serde(default)]
    orders_submitted: bool,
}

fn read_events(
    path: &Path,
    state: Option<&Value>,
    report: &mut Value,
    build_curve: bool,
) -> Result<Vec<CurvePoint>> {
    let mut pairs = BTreeMap::<String, PairAttribution>::new();
    let mut polls = BTreeMap::new();
    let last_ts = state.and_then(|s| s["last_ts_ms"].as_i64());
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = String::new();
    // The daemon appends events before publishing the corresponding checkpoint.
    while reader.read_line(&mut line)? != 0 {
        let event = match serde_json::from_str::<Event>(&line) {
            Ok(e) => e,
            Err(e) if state.is_some() && e.is_eof() && !line.ends_with('\n') => break,
            Err(e) => return Err(e).context("parse paper events.jsonl"),
        };
        line.clear();
        if last_ts.is_some_and(|ts| event.ts_ms > ts) {
            break;
        }
        ensure!(!event.orders_submitted, "invalid paper event");
        if build_curve {
            polls.insert(event.ts_ms, event.equity_usd);
        }
        if state.is_some() {
            if let (Some(key), Some(kind)) = (event.pair_key, event.kind) {
                pairs
                    .entry(key)
                    .or_default()
                    .record(kind, event.pnl_usd, event.fee_usd);
            }
        }
    }
    if let Some(state) = state {
        if let Some(positions) = state["positions"].as_object() {
            for (key, p) in positions {
                pairs
                    .entry(key.clone())
                    .or_default()
                    .ending_open_notional_usd = amount(p, "notional_usd")?;
            }
        }
        report["pairs"] = serde_json::to_value(pairs)?;
    }
    if polls.is_empty() {
        return Ok(Vec::new());
    }
    // Only poll closes can raise the high-water mark, including unsampled closes.
    let mut peak = amount(report, "initial_equity_usd")?;
    ensure!(peak > 0., "invalid paper initial equity");
    Ok(polls
        .into_values()
        .enumerate()
        .map(|(i, eq)| {
            peak = peak.max(eq);
            CurvePoint {
                label: format!("P{}", i + 1),
                equity_usd: eq,
                drawdown_pct: ((peak - eq) / peak * 100.).max(0.),
            }
        })
        .collect())
}

fn csv_curve(path: &Path) -> Result<Vec<CurvePoint>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let mut lines = text.lines();
    let headers: Vec<_> = lines.next().unwrap_or_default().split(',').collect();
    let eq = headers
        .iter()
        .position(|h| matches!(*h, "equity_usd" | "equity"))
        .unwrap_or(2);
    let dd = headers
        .iter()
        .position(|h| *h == "drawdown_pct")
        .unwrap_or(3);
    Ok(lines
        .enumerate()
        .filter_map(|(i, line)| {
            let cols: Vec<_> = line.split(',').collect();
            let number = |index: usize| {
                cols.get(index)?
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
            };
            Some(CurvePoint {
                label: format!("P{}", i + 1),
                equity_usd: number(eq)?,
                drawdown_pct: number(dd)?,
            })
        })
        .collect())
}

pub(super) fn load(dir: &Path, with_curve: bool) -> Result<(Value, Vec<CurvePoint>)> {
    ensure!(
        dir.is_dir(),
        "paper-dir is not a directory: {}",
        dir.display()
    );
    let mut live = None;
    let mut report = if let Some(saved) = read_optional_json(&dir.join("global_paper_report.json"))?
    {
        saved
    } else {
        let stop = read_optional_json(&dir.join("stop_summary.json"))?;
        let state =
            read_optional_json(&dir.join("state.json"))?.context("missing paper state.json")?;
        let polls = state["poll_count"]
            .as_u64()
            .context("missing paper poll_count")?;
        if stop
            .as_ref()
            .is_none_or(|s| s["polls_completed"].as_u64().is_some_and(|n| n < polls))
        {
            let report = live_report(&state)?;
            live = Some(state);
            report
        } else {
            // Keep full journal validation for completed runs.
            serde_json::to_value(read_report(dir)?)?
        }
    };
    // The first batch of events may already be visible before poll 1 commits.
    if !with_curve || live.as_ref().is_some_and(|s| s["poll_count"] == 0) {
        return Ok((report, Vec::new()));
    }
    let csv = dir.join("equity.csv");
    let events = dir.join("events.jsonl");
    let use_csv = csv.try_exists()?;
    let mut raw = Vec::new();
    if live.is_some() || (!use_csv && events.try_exists()?) {
        raw = read_events(&events, live.as_ref(), &mut report, !use_csv)?;
    }
    if use_csv {
        raw = csv_curve(&csv)?;
    }
    Ok((report, downsample_curve(raw, 180)))
}
