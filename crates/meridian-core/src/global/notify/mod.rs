//! Read-only report notifications. Only explicit, eligible deliveries use HTTP.
pub mod format;

use crate::http::{assert_public_url, PublicClient};
use anyhow::{anyhow, ensure, Context, Result};
pub use format::{parse_severity, NotifyEvent, NotifyFormat, Severity};
use reqwest::Url;
use serde::Serialize;
use serde_json::Value;
use std::{fs, path::Path};

#[derive(Debug, Serialize)]
pub struct NotifyResult {
    pub orders_submitted: bool,
    pub severity: Severity,
    pub dispatched: bool,
    pub skipped_below_threshold: bool,
    pub webhook_url: Option<String>,
    pub http_status: Option<u16>,
    pub payload: Value,
}

pub(super) fn webhook(raw: &str) -> Result<Url> {
    ensure!(
        raw.starts_with("https://") || raw.starts_with("http://"),
        "webhook URL requires http:// or https://"
    );
    let url = Url::parse(raw).map_err(|_| anyhow!("invalid webhook URL"))?;
    // URL parsers may reinterpret the first path component as a host after an extra slash.
    ensure!(
        !raw.starts_with("https:///") && !raw.starts_with("http:///"),
        "invalid webhook URL"
    );
    ensure!(
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && !raw.contains(['\\', '\n', '\r', '\t', ' ']),
        "invalid webhook URL"
    );
    // Never propagate URL-bearing validation errors, even in a dry run.
    assert_public_url(url.as_str()).map_err(|_| anyhow!("blocked non-public webhook URL"))?;
    ensure!(
        !url.path()
            .to_ascii_lowercase()
            .split('/')
            .any(|part| matches!(
                part,
                "account" | "order" | "orders" | "trade" | "exchange" | "private"
            )),
        "blocked non-public webhook URL"
    );
    Ok(url)
}

pub fn run_notify(
    input: &Path,
    format: &str,
    min_severity: Severity,
    webhook_url: Option<&str>,
    telegram_chat_id: Option<&str>,
    dry_run: bool,
) -> Result<NotifyResult> {
    let bytes = fs::read(input).context("read notification input")?;
    let event = format::parse_event(&serde_json::from_slice(&bytes)?)?;
    let payload = format::build_payload(&event, format, telegram_chat_id)?;
    let url = webhook_url.map(webhook).transpose()?;
    let skipped_below_threshold = event.severity < min_severity;
    let mut http_status = None;
    let mut redacted = None;
    if let Some(url) = url {
        let host = url.host_str().context("missing webhook host")?;
        redacted = Some(format!("{}://{host}/<redacted>", url.scheme()));
        if !dry_run && !skipped_below_threshold {
            http_status = Some(PublicClient::new()?.post_notification(
                url,
                &payload,
                std::time::Duration::from_secs(10),
            )?);
        }
    }
    Ok(NotifyResult {
        orders_submitted: false,
        severity: event.severity,
        dispatched: http_status.is_some(),
        skipped_below_threshold,
        webhook_url: redacted,
        http_status,
        payload,
    })
}

#[cfg(test)]
mod tests;
