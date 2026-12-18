//! Paper ledger inputs for saved reports, stopped runs and live checkpoints.
use super::{
    loader::{f64_at, read_optional_json},
    model::{CurvePoint, DashboardBundle, PaperPairRow, PaperSummary},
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

fn point_label(index: usize, ts_ms: Option<i64>) -> String {
    ts_ms
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map_or_else(
            || format!("P{}", index + 1),
            |time| {
                time.with_timezone(&chrono_tz::Asia::Shanghai)
                    .format("%H:%M")
                    .to_string()
            },
        )
}

fn read_events(
    path: &Path,
    state: Option<&Value>,
    report: &mut Value,
    build_curve: bool,
    investor: bool,
) -> Result<Vec<CurvePoint>> {
    let mut pairs = BTreeMap::<String, PairAttribution>::new();
    let mut polls = BTreeMap::new();
    let mut soft = 0_u64;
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
            soft += u64::from(matches!(event.kind, Some(PaperActionKind::SoftCircuit)));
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
        report["soft_circuit_triggers"] = json!(soft);
        report["pairs"] = serde_json::to_value(pairs)?;
    }
    if polls.is_empty() {
        return Ok(Vec::new());
    }
    // Only poll closes can raise the high-water mark, including unsampled closes.
    let mut peak = amount(report, "initial_equity_usd")?;
    ensure!(peak > 0., "invalid paper initial equity");
    Ok(polls
        .into_iter()
        .enumerate()
        .map(|(i, (ts, eq))| {
            peak = peak.max(eq);
            CurvePoint {
                label: point_label(i, investor.then_some(ts)),
                equity_usd: eq,
                drawdown_pct: ((peak - eq) / peak * 100.).max(0.),
            }
        })
        .collect())
}

fn csv_curve(path: &Path, investor: bool) -> Result<Vec<CurvePoint>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let mut lines = text.lines();
    let headers: Vec<_> = lines.next().unwrap_or_default().split(',').collect();
    let time = headers.iter().position(|h| investor && *h == "ts_ms");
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
                label: point_label(i, time.and_then(|col| cols.get(col)?.parse().ok())),
                equity_usd: number(eq)?,
                drawdown_pct: number(dd)?,
            })
        })
        .collect())
}

pub(super) struct PaperInput {
    pub report: Value,
    pub curve: Vec<CurvePoint>,
    pub state: Option<Value>,
}

pub(super) fn load(dir: &Path, with_curve: bool, investor: bool) -> Result<PaperInput> {
    ensure!(
        dir.is_dir(),
        "paper-dir is not a directory: {}",
        dir.display()
    );
    let mut checkpoint = None;
    let mut live = false;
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
        live = stop
            .as_ref()
            .is_none_or(|s| s["polls_completed"].as_u64().is_some_and(|n| n < polls));
        let report = if live {
            live_report(&state)?
        } else {
            // Keep full journal validation for completed runs.
            serde_json::to_value(read_report(dir)?)?
        };
        checkpoint = Some(state);
        report
    };
    let live = checkpoint.as_ref().filter(|_| live);
    // The first batch of events may already be visible before poll 1 commits.
    if !with_curve || live.is_some_and(|s| s["poll_count"] == 0) {
        return Ok(PaperInput {
            report,
            curve: Vec::new(),
            state: checkpoint,
        });
    }
    let csv = dir.join("equity.csv");
    let events = dir.join("events.jsonl");
    let use_csv = csv.try_exists()?;
    let mut raw = Vec::new();
    if live.is_some() || (!use_csv && events.try_exists()?) {
        raw = read_events(&events, live, &mut report, !use_csv, investor)?;
    }
    if use_csv {
        raw = csv_curve(&csv, investor)?;
    }
    Ok(PaperInput {
        report,
        curve: raw,
        state: checkpoint,
    })
}

pub(super) fn load_pairs(
    dir: &Path,
    rep_val: &Value,
    state: Option<Value>,
    b: &mut DashboardBundle,
    investor: bool,
) -> Result<()> {
    if let Some(pairs) = rep_val.get("pairs").and_then(Value::as_object) {
        for (pair, attr) in pairs {
            b.paper_pairs.push(PaperPairRow {
                pair: pair.clone(),
                unrealized_spread_usd: 0.,
                opens: attr.get("opens").and_then(Value::as_u64).unwrap_or(0),
                closes: attr.get("closes").and_then(Value::as_u64).unwrap_or(0),
                blocked: attr.get("blocked").and_then(Value::as_u64).unwrap_or(0),
                realized_spread_usd: f64_at(attr, "realized_spread_usd").unwrap_or(0.),
                funding_usd: f64_at(attr, "funding_usd").unwrap_or(0.),
                fees_usd: f64_at(attr, "fees_usd").unwrap_or(0.),
                net_realized_pnl_usd: f64_at(attr, "net_realized_pnl_usd").unwrap_or(0.),
                ending_open_notional_usd: f64_at(attr, "ending_open_notional_usd").unwrap_or(0.),
            });
        }
    }
    if investor {
        b.paper_summary = Some(summary(dir, rep_val, state, &mut b.paper_pairs)?);
    }
    Ok(())
}

// A running checkpoint may have newer journal lines. Count only committed polls.
fn live_stats(dir: &Path, polls: u64, summary: &mut PaperSummary) -> Result<()> {
    let path = dir.join("snapshots.jsonl");
    if !path.try_exists()? {
        return Ok(());
    }
    #[derive(Deserialize)]
    struct Poll {
        ts_ms: i64,
        preflight_errors: Vec<String>,
    }
    let mut errors = 0;
    let mut lines = BufReader::new(File::open(path)?).lines();
    for _ in 0..polls {
        let Some(line) = lines.next() else {
            return Ok(());
        };
        let poll: Poll = serde_json::from_str(&line?)?;
        summary.start_ts_ms.get_or_insert(poll.ts_ms);
        errors += u64::from(!poll.preflight_errors.is_empty());
    }
    summary.poll_errors = Some(errors);
    Ok(())
}

fn summary(
    dir: &Path,
    report: &Value,
    checkpoint: Option<Value>,
    pairs: &mut [PaperPairRow],
) -> Result<PaperSummary> {
    let live = checkpoint.is_some() && report["stop"]["stop_reason"].is_null();
    let state = match checkpoint {
        Some(s) => s,
        None => read_optional_json(&dir.join("state.json"))?.unwrap_or_default(),
    };
    let stop = &report["stop"];
    ensure!(
        [report, stop, &state]
            .iter()
            .all(|doc| doc["orders_submitted"] != true),
        "invalid paper orders_submitted"
    );
    let polls_completed = report["polls_completed"]
        .as_u64()
        .or_else(|| stop["polls_completed"].as_u64());
    if let (Some(n), Some(m)) = (polls_completed, state["poll_count"].as_u64()) {
        ensure!(
            n == m,
            "paper report and state.json refer to different poll counts"
        );
    }
    let config = read_optional_json(&dir.join("config.json"))?.unwrap_or_default();
    let metric = |key: &str| f64_at(stop, key).or_else(|| amount(&state, key).ok());
    let realized = metric("realized_spread_pnl_usd");
    let unrealized = metric("unrealized_spread_pnl_usd");
    let funding = metric("realized_funding_usd");
    let mut marked = state["positions"].is_object() || unrealized == Some(0.);
    for row in pairs.iter_mut() {
        let pos = &state["positions"][&row.pair];
        if !pos["unrealized_spread_pnl_usd"].is_null() {
            row.unrealized_spread_usd = amount(pos, "unrealized_spread_pnl_usd")?;
        } else if row.ending_open_notional_usd > 0. || !pos.is_null() {
            marked = false;
        }
    }
    let deployed = if let Some(positions) = state["positions"].as_object() {
        positions
            .values()
            .map(|p| amount(p, "notional_usd").ok())
            .sum()
    } else {
        report["pairs"].as_object().and_then(|rows| {
            rows.values()
                .map(|p| f64_at(p, "ending_open_notional_usd"))
                .sum()
        })
    };
    let mut summary = PaperSummary {
        initial_equity_usd: f64_at(report, "initial_equity_usd")
            .or_else(|| amount(&state, "initial_capital_usd").ok()),
        final_equity_usd: f64_at(stop, "final_equity_usd")
            .or_else(|| amount(&state, "equity_usd").ok()),
        return_pct: f64_at(report, "return_pct"),
        max_drawdown_pct: metric("max_drawdown_pct"),
        hard_drawdown_pct: f64_at(&config, "hard_drawdown_pct"),
        gross_alpha_usd: realized
            .zip(unrealized)
            .zip(funding)
            .map(|((r, u), f)| r + u + f),
        realized_spread_usd: realized,
        unrealized_spread_usd: unrealized,
        realized_funding_usd: funding,
        total_fees_usd: metric("total_fees_usd"),
        polls_completed,
        poll_errors: report["poll_errors"].as_u64(),
        hard_circuit: stop["hard_circuit"]
            .as_bool()
            .or_else(|| state["hard_circuit"].as_bool()),
        soft_circuit_triggers: report["soft_circuit_triggers"].as_u64(),
        deployed_notional_usd: deployed,
        stop_reason: stop["stop_reason"].as_str().map(String::from),
        start_ts_ms: report["window_start"]["unix_ms"]
            .as_i64()
            .or_else(|| report["start_ts_ms"].as_i64()),
        end_ts_ms: report["window_end"]["unix_ms"]
            .as_i64()
            .or_else(|| report["end_ts_ms"].as_i64())
            .or_else(|| state["last_ts_ms"].as_i64()),
        missing_position_marks: !marked,
    };
    if live {
        summary.stop_reason = Some("running".into());
        if let Some(n) = polls_completed {
            live_stats(dir, n, &mut summary)?;
        }
    }
    Ok(summary)
}
