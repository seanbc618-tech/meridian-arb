//! Summarize report data for the comparison tab.
use super::model::{ComparisonRow, Tone};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

pub(super) fn cycle_tone(status: &str) -> Tone {
    match status {
        "ok" => Tone::Ok,
        "warn" => Tone::Warn,
        "critical" => Tone::Critical,
        _ => Tone::Neutral,
    }
}

pub(super) fn paper_tone(hard: bool, ret: f64) -> Tone {
    if hard {
        Tone::Critical
    } else if ret < 0. {
        Tone::Warn
    } else {
        Tone::Ok
    }
}

fn label(dir: &Path) -> String {
    dir.file_name()
        .unwrap_or(dir.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn usd(value: Option<f64>, name: &str) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.2} USD {name}"))
}

pub(super) fn paper(dir: &Path, doc: &Value) -> Result<ComparisonRow> {
    let stop = &doc["stop"];
    let ret = doc["return_pct"]
        .as_f64()
        .context("missing paper return_pct")?;
    let hard = stop["hard_circuit"]
        .as_bool()
        .context("missing paper hard_circuit")?;
    Ok(ComparisonRow {
        label: label(dir),
        kind: "paper".into(),
        primary_metric: usd(stop["final_equity_usd"].as_f64(), "equity"),
        secondary_metric: doc["polls_completed"]
            .as_u64()
            .map_or_else(|| "—".into(), |n| format!("{n} polls")),
        max_dd_pct: stop["max_drawdown_pct"].as_f64(),
        status_tone: paper_tone(hard, ret),
        numeric_return_pct: Some(ret),
    })
}

pub(super) fn cycle(dir: &Path, doc: &Value, wf: Option<&Value>) -> Result<ComparisonRow> {
    Ok(ComparisonRow {
        label: label(dir),
        kind: "cycle".into(),
        primary_metric: usd(doc["oos_net_usd"].as_f64(), "OOS net"),
        secondary_metric: usd(doc["allocated_capital_usd"].as_f64(), "allocated"),
        max_dd_pct: wf
            .and_then(|w| w["worst_fold_oos_dd_bps"].as_f64())
            .map(|bps| bps / 100.),
        status_tone: cycle_tone(
            doc["alerts_status"]
                .as_str()
                .context("missing cycle alerts_status")?,
        ),
        numeric_return_pct: wf.and_then(|w| w["oos_total_return_pct"].as_f64()),
    })
}
