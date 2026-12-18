//! Convert saved reports to messages without filesystem or network access.
pub use crate::global::alerts::Severity;
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Serialize)]
pub struct NotifyEvent {
    pub severity: Severity,
    pub title: String,
    pub summary: String,
    pub fields: Vec<(String, String)>,
    pub orders_submitted: bool,
}

pub fn parse_severity(s: &str) -> Result<Severity> {
    match s {
        "ok" => Ok(Severity::Ok),
        "warn" => Ok(Severity::Warn),
        "critical" => Ok(Severity::Critical),
        _ => bail!("expected severity ok, warn or critical"),
    }
}

fn metrics(doc: &Value, keys: &[&str]) -> Vec<(String, String)> {
    keys.iter()
        .filter_map(|&k| {
            let value = doc.get(k)?;
            (value.is_number() || value.is_boolean()).then(|| (k.into(), value.to_string()))
        })
        .collect()
}

pub fn parse_event(doc: &Value) -> Result<NotifyEvent> {
    let stop = doc.get("stop").unwrap_or(doc);
    for source in [doc, stop] {
        ensure!(
            source.get("orders_submitted").is_none_or(|v| v == false),
            "expected read-only report"
        );
    }
    let (severity, title, summary, fields) = if let Some(status) = doc.get("overall_status") {
        let severity = parse_severity(status.as_str().context("invalid overall_status")?)?;
        let mut fields = metrics(&doc["counts"], &["checks_evaluated", "warn", "critical"]);
        if let Some(rows) = doc["alerts"].as_array() {
            for row in rows {
                if let Some(code) = row["code"].as_str() {
                    let message = row["message"].as_str().unwrap_or("Alert");
                    fields.push((code.into(), message.into()));
                }
            }
        }
        (
            severity,
            "Meridian alerts",
            format!("Overall status {severity:?}"),
            fields,
        )
    } else if let Some(status) = doc.get("alerts_status") {
        let severity = parse_severity(status.as_str().context("invalid alerts_status")?)?;
        let fields = metrics(
            doc,
            &[
                "doctor_ok",
                "tier_a_count",
                "oos_net_usd",
                "allocated_capital_usd",
                "preflight_ready",
                "rebalance_blocked_count",
            ],
        );
        (
            severity,
            "Meridian cycle",
            format!("Desk status {severity:?}"),
            fields,
        )
    } else {
        let hard = stop["hard_circuit"]
            .as_bool()
            .context("unrecognized report or missing hard_circuit")?;
        let reason = stop["stop_reason"].as_str().unwrap_or("Paper run");
        let severity = if hard
            || reason == "hard_circuit_latched"
            || doc["hard_circuit_triggers"].as_u64().is_some_and(|n| n > 0)
        {
            Severity::Critical
        } else if [
            "poll_errors",
            "soft_circuit_triggers",
            "slow_or_missing_polls",
            "exit_execution_unavailable",
        ]
        .iter()
        .any(|k| doc[k].as_u64().is_some_and(|n| n > 0))
            || doc["return_pct"].as_f64().is_some_and(|r| r < 0.)
        {
            Severity::Warn
        } else {
            Severity::Ok
        };
        let mut fields = metrics(
            stop,
            &[
                "polls_completed",
                "final_equity_usd",
                "max_drawdown_pct",
                "hard_circuit",
            ],
        );
        fields.extend(metrics(
            doc,
            &[
                "return_pct",
                "poll_errors",
                "soft_circuit_triggers",
                "slow_or_missing_polls",
                "exit_execution_unavailable",
            ],
        ));
        (severity, "Meridian paper", reason.into(), fields)
    };
    Ok(NotifyEvent {
        severity,
        title: title.into(),
        summary,
        fields,
        orders_submitted: false,
    })
}

pub fn build_payload(event: &NotifyEvent, format: &str, chat_id: Option<&str>) -> Result<Value> {
    if format == "generic" {
        return Ok(serde_json::to_value(event)?);
    }
    let mut text = format!(
        "[{:?}] {}\n{}\norders_submitted: false",
        event.severity, event.title, event.summary
    );
    for (name, value) in &event.fields {
        text.push_str(&format!("\n{name}: {value}"));
    }
    match format {
        "slack" => Ok(json!({
            "text": text,
            "blocks": [{"type": "section", "text": {"type": "plain_text", "text": text}}]
        })),
        "telegram" => {
            let id = chat_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("--telegram-chat-id is required for telegram")?;
            Ok(json!({"chat_id": id, "text": text, "disable_web_page_preview": true}))
        }
        _ => bail!("expected format generic, slack or telegram"),
    }
}
