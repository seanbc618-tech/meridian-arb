use super::{BYBIT_BLOCK_NOTE, RATE_CONVENTION};
use crate::config::Config;
use crate::sim::json_f64;
use crate::timeutil::scan_stamp;
use crate::venues::paths::{assert_safe_report_path, rust_reports_dir};
use anyhow::Result;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

pub fn render_markdown(doc: &Value) -> String {
    let clock = &doc["clock"];
    let counts = &doc["counts"];
    let mut lines = vec![
        "# Analysis-only realtime scan".into(),
        String::new(),
        format!("Scanned at {} / Beijing {} / Pacific {}.", clock["utc"].as_str().unwrap_or(""), clock["beijing"].as_str().unwrap_or(""), clock["pacific"].as_str().unwrap_or("")),
        String::new(),
        "This is one public snapshot of already-connected same-underlying buckets. It is not a paper-trading restart and not a live bot. No order was submitted, no private or trading endpoint was called, and no API key was read. Plugin intents, when a spread or funding print cleared its hurdle, were discarded.".into(),
        String::new(),
        format!("A {}. That convention was not changed. A missing funding print is unknown, not zero. Only the next already-printed settlement inside 24 hours is scored.", doc["funding_rate_convention"].as_str().unwrap_or(RATE_CONVENTION)),
        String::new(),
        "Locked Hyperliquid+OKX uses the config entry threshold (32 bps on BTC, ETH, and SOL, 40 bps on anything else) and the settlement-aligned 27 bps funding hurdle. Other pairs use `2*(taker_a+taker_b)+4*1+2` bps. Those pairs do not copy 32/40.".into(),
        String::new(),
        "Each price is the venue's public mark, last, or oracle. Bid and ask were not read. dYdX's print is the indexer oracle.".into(),
        String::new(),
        format!("Buckets {}. Scanned {}. Skipped {}. Basis clears {}. Funding clears {}. Scanned rows with unknown next funding {}.", counts["buckets"], counts["scanned"], counts["skipped"], counts["basis_clears"], counts["funding_clears"], counts["funding_unknown"]),
        String::new(),
        "## Venues not added".into(),
        String::new(),
    ];
    if let Some(rows) = doc.get("skipped_registry").and_then(|v| v.as_array()) {
        for row in rows {
            lines.push(format!(
                "- **{}**: {}",
                row["venue"].as_str().unwrap_or(""),
                row["reason"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(reason) = doc
        .get("probes")
        .and_then(|p| p.get("binance"))
        .and_then(|b| b.get("reason"))
        .and_then(|v| v.as_str())
    {
        lines.push(format!("- **binance this scan**: {reason}"));
    }
    let bybit_status = doc
        .get("probes")
        .and_then(|p| p.get("bybit_v5_ticker"))
        .and_then(|b| b.get("status"))
        .map(|v| v.to_string())
        .unwrap_or_else(|| "null".into());
    lines.push(format!(
        "- **bybit this scan**: v5 ticker status {bybit_status}. {BYBIT_BLOCK_NOTE}"
    ));
    lines.push(String::new());
    lines.push("## FX".into());
    lines.push(String::new());
    lines.push("Mixed USDT, USDC, and USD legs use Kraken's public last trade. A missing FX print skips the bucket. It is not replaced with 1.0. Same-quote pairs are not converted.".into());
    lines.push(String::new());
    if let Some(fx) = doc.get("fx").and_then(|v| v.as_object()) {
        for (name, row) in fx {
            lines.push(format!(
                "- {name}: {} {} ({})",
                row.get("price_kind").unwrap_or(&Value::Null),
                row.get("price").unwrap_or(&Value::Null),
                row.get("error")
                    .filter(|v| !v.is_null())
                    .or_else(|| row.get("source"))
                    .unwrap_or(&Value::Null)
            ));
        }
    }
    let mut no_clock = Vec::new();
    if let Some(rows) = doc.get("rows").and_then(|v| v.as_array()) {
        for row in rows {
            if row.get("status").and_then(|v| v.as_str()) != Some("scanned") {
                continue;
            }
            for side in ["left", "right"] {
                if row
                    .get(format!("{side}_freshness"))
                    .and_then(|v| v.as_str())
                    == Some("fetched_this_scan_no_exchange_clock")
                {
                    if let Some(name) = row.get(side).and_then(|v| v.as_str()) {
                        if !no_clock.contains(&name.to_string()) {
                            no_clock.push(name.to_string());
                        }
                    }
                }
            }
        }
    }
    if !no_clock.is_empty() {
        no_clock.sort();
        lines.push(String::new());
        lines.push(format!("Fresh in the table means the quote was accepted for this snapshot. An exchange timestamp, when the payload had one, had to fall inside the configured {} ms window. These venues returned no exchange timestamp on the public payload used here: {}. Their legs are fresh because the response arrived in this scan.", doc.get("quote_freshness_ms").unwrap_or(&Value::Null), no_clock.join(", ")));
    }
    lines.push(String::new());
    lines.push("## Scanned buckets".into());
    lines.push(String::new());
    lines.push("| coin | pair | fresh | prices | spread bps | basis hurdle | distance | basis clears | next funding bps | funding hurdle | funding distance | funding clears |".into());
    lines.push("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |".into());
    if let Some(rows) = doc.get("rows").and_then(|v| v.as_array()) {
        for row in rows {
            if row["status"] != "scanned" {
                continue;
            }
            lines.push(format!(
                "| {} | {} | {} | {}/{} | {} | {} | {} | {} | {} | {} | {} | {} |",
                row["coin"].as_str().unwrap_or(""),
                row["pair"].as_str().unwrap_or(""),
                if row["fresh"].as_bool().unwrap_or(false) {
                    "yes"
                } else {
                    "no"
                },
                row.get("left_price_kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                row.get("right_price_kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                cell(row.get("spread_bps"), 4),
                cell(row.get("basis_hurdle_bps"), 2),
                cell(row.get("distance_to_basis_hurdle_bps"), 4),
                cell(row.get("basis_clears"), 0),
                cell(row.get("next_known_funding_bps"), 4),
                cell(row.get("funding_hurdle_bps"), 2),
                cell(row.get("distance_to_funding_hurdle_bps"), 4),
                cell(row.get("funding_clears"), 0),
            ));
        }
        lines.push(String::new());
        lines.push("## Skipped buckets".into());
        lines.push(String::new());
        let skipped: Vec<&Value> = rows.iter().filter(|r| r["status"] != "scanned").collect();
        if skipped.is_empty() {
            lines.push("None.".into());
        } else {
            lines.push("| coin | pair | reason | detail |".into());
            lines.push("| --- | --- | --- | --- |".into());
            for row in skipped {
                let detail = row
                    .get("detail")
                    .filter(|v| !v.is_null())
                    .or_else(|| row.get("funding_note"))
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                lines.push(format!(
                    "| {} | {} | {} | {detail} |",
                    row["coin"].as_str().unwrap_or(""),
                    row["pair"].as_str().unwrap_or(""),
                    row.get("skip_reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                ));
            }
        }
    }
    lines.push(String::new());
    lines.push("## Not run".into());
    lines.push(String::new());
    if let Some(notes) = doc.get("not_run").and_then(|v| v.as_array()) {
        for note in notes {
            lines.push(format!("- {}", note.as_str().unwrap_or("")));
        }
    }
    lines.push(String::new());
    lines.push("Hourly historical backtests of SOL were not added here. Locked caches and locked HL+OKX reports were not rewritten.".into());
    lines.push(String::new());
    lines.join("\n")
}

fn cell(v: Option<&Value>, nd: usize) -> String {
    match v {
        None | Some(Value::Null) => "unknown".into(),
        Some(Value::Bool(b)) => {
            if *b {
                "yes".into()
            } else {
                "no".into()
            }
        }
        Some(other) => match json_f64(other) {
            Some(x) => format!("{x:.prec$}", prec = nd),
            None => other.to_string(),
        },
    }
}

pub fn write_scan_report(cfg: &Config, doc: &Value, reports_dir: Option<&Path>) -> Result<Value> {
    let stamp = scan_stamp(doc["clock"]["unix_ms"].as_i64().unwrap_or(0));
    let out_dir = reports_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| rust_reports_dir(&cfg.repo_root).join("scan"));
    fs::create_dir_all(&out_dir)?;
    let md_path = out_dir.join(format!("scan_{stamp}.md"));
    let json_path = out_dir.join(format!("scan_{stamp}.json"));
    assert_safe_report_path(&md_path)?;
    assert_safe_report_path(&json_path)?;
    fs::write(&md_path, render_markdown(doc))?;
    fs::write(&json_path, serde_json::to_string_pretty(doc)? + "\n")?;
    Ok(json!({"markdown": md_path.display().to_string(), "json": json_path.display().to_string()}))
}
