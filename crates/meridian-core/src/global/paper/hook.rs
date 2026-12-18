//! Best-effort alerts from committed live paper transitions only.
use super::{runtime::StopSummary, GlobalPaperEvent, PaperActionKind};
use crate::{
    global::notify::{self, format::parse_event, NotifyEvent, Severity},
    http::PublicClient,
};
use anyhow::Result;
pub use notify::NotifyFormat;
use std::{
    fmt,
    io::Write,
    sync::mpsc::{sync_channel, Receiver, SyncSender},
    thread,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct PaperNotifyHook {
    pub webhook_url: String,
    pub format: NotifyFormat,
    pub min_severity: Severity,
    pub telegram_chat_id: Option<String>,
}

impl fmt::Debug for PaperNotifyHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaperNotifyHook")
            .field("format", &self.format)
            .field("min_severity", &self.min_severity)
            .finish_non_exhaustive()
    }
}

impl Default for PaperNotifyHook {
    fn default() -> Self {
        Self {
            webhook_url: String::new(),
            format: NotifyFormat::Generic,
            min_severity: Severity::Warn,
            telegram_chat_id: None,
        }
    }
}

impl PaperNotifyHook {
    pub fn validate(&self) -> Result<reqwest::Url> {
        self.format
            .validate(self.telegram_chat_id.as_deref())
            .map_err(|_| anyhow::anyhow!("--notify-telegram-chat-id is required for telegram"))?;
        notify::webhook(&self.webhook_url)
    }
}

fn transition(event: &GlobalPaperEvent) -> Option<NotifyEvent> {
    use PaperActionKind::{Close, HardCircuit, SoftCircuit};
    let severity = match (event.kind, event.reason.as_str()) {
        (HardCircuit, _) | (Close, "hard_drawdown") => Severity::Critical,
        (SoftCircuit, _)
        | (Close, "funding_flip" | "position_drawdown" | "comparability_hazard") => Severity::Warn,
        _ => return None,
    };
    let mut fields = vec![
        ("ts_ms".into(), event.ts_ms.to_string()),
        ("equity_usd".into(), event.equity_usd.to_string()),
    ];
    if let Some(pair) = &event.pair_key {
        fields.push(("pair_key".into(), pair.clone()));
        fields.push(("pnl_usd".into(), event.pnl_usd.to_string()));
    }
    Some(NotifyEvent {
        severity,
        title: format!("Meridian paper {:?}", event.kind),
        summary: event.reason.clone(),
        fields,
        orders_submitted: false,
    })
}

fn warn(message: &'static str) {
    let _ = writeln!(
        std::io::stderr(),
        "warning: paper webhook <redacted> {message}"
    );
}

pub(super) struct Dispatcher {
    min_severity: Severity,
    sender: SyncSender<NotifyEvent>,
    done: Receiver<()>,
}

impl Dispatcher {
    pub(super) fn start(config: Option<&PaperNotifyHook>) -> Result<Option<Self>> {
        let Some(config) = config else {
            return Ok(None);
        };
        let url = config.validate()?;
        let format = config.format;
        let chat_id = config.telegram_chat_id.clone();
        let (sender, queue) = sync_channel(128);
        let (finished, done) = sync_channel(1);
        let worker = thread::Builder::new()
            .name("paper-notify".into())
            .spawn(move || {
                let Ok(client) = PublicClient::new() else {
                    warn("client unavailable");
                    return;
                };
                for event in queue {
                    let result = format
                        .payload(&event, chat_id.as_deref())
                        .and_then(|payload| {
                            client.post_notification(url.clone(), &payload, TIMEOUT)
                        });
                    if result.is_err() {
                        warn("delivery failed");
                    }
                }
                let _ = finished.send(());
            });
        if worker.is_err() {
            warn("worker unavailable");
            return Ok(None);
        }
        Ok(Some(Self {
            min_severity: config.min_severity,
            sender,
            done,
        }))
    }

    fn send(&self, event: NotifyEvent) {
        if event.severity >= self.min_severity && self.sender.try_send(event).is_err() {
            warn("queue full or unavailable, alert dropped");
        }
    }

    pub(super) fn events(&self, events: &[GlobalPaperEvent]) {
        for event in events.iter().filter_map(transition) {
            self.send(event);
        }
    }

    // Only after polling and persistence have finished. Bound the whole drain, even
    // when many positions closed together and the endpoint has stopped responding.
    pub(super) fn finish(self, summary: &StopSummary) {
        match serde_json::to_value(summary)
            .map_err(Into::into)
            .and_then(|v| parse_event(&v))
        {
            Ok(event) => self.send(event),
            Err(_) => warn("cannot format stop summary"),
        }
        drop(self.sender);
        if self.done.recv_timeout(TIMEOUT).is_err() {
            warn("stopped before delivery completed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use serde_json::Value;
    use std::{
        io::{BufRead, BufReader, Read},
        net::TcpListener,
        time::Instant,
    };

    fn event(kind: PaperActionKind, reason: &str) -> GlobalPaperEvent {
        GlobalPaperEvent {
            ts_ms: 123,
            kind,
            pair_key: Some("BTC|binance_spot|hl_perp".into()),
            notional_delta_usd: 0.,
            pnl_usd: -300.,
            fee_usd: 0.,
            reason: reason.into(),
            equity_usd: 90000.,
            orders_submitted: false,
        }
    }

    fn stop(hard_circuit: bool) -> StopSummary {
        StopSummary {
            stop_reason: "max_polls_reached".into(),
            polls_completed: 4,
            final_equity_usd: 90000.,
            realized_spread_pnl_usd: 0.,
            realized_funding_usd: 0.,
            total_fees_usd: 0.,
            unrealized_spread_pnl_usd: 0.,
            max_drawdown_pct: 10.,
            hard_circuit,
            orders_submitted: false,
        }
    }

    #[test]
    fn validation_rejects_private_routes_and_missing_chat_without_secrets() {
        for url in [
            "ftp://host/secret",
            "https://host/api/v5/trade/secret",
            "https://host/private/secret",
        ] {
            let cfg = PaperNotifyHook {
                webhook_url: url.into(),
                ..Default::default()
            };
            assert!(!format!("{cfg:?}").contains("secret"));
            assert!(cfg
                .validate()
                .is_err_and(|e| !format!("{e:#}").contains("secret")));
        }
        let telegram = PaperNotifyHook {
            webhook_url: "https://host/secret".into(),
            format: NotifyFormat::Telegram,
            telegram_chat_id: Some("  ".into()),
            ..Default::default()
        };
        assert!(telegram.validate().is_err());
    }

    fn receive(listener: &TcpListener, status: Option<u16>) -> Result<Value> {
        let start = Instant::now();
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock && start.elapsed() < TIMEOUT =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) => return Err(e.into()),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        let mut reader = BufReader::new(&mut stream);
        let mut size = None;
        for line in reader.by_ref().lines() {
            let line = line?;
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                size = Some(value.trim().parse::<usize>()?);
            }
        }
        let mut body = vec![0; size.context("missing payload length")?];
        reader.read_exact(&mut body)?;
        if let Some(status) = status {
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )?;
        }
        Ok(serde_json::from_slice(&body)?)
    }

    #[test]
    fn transitions_continue_after_disconnect_and_http_500_without_poll_spam() -> Result<()> {
        use PaperActionKind::*;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let cfg = PaperNotifyHook {
            webhook_url: format!("http://{}/secret?token=abc", listener.local_addr()?),
            ..Default::default()
        };
        let hook = Dispatcher::start(Some(&cfg))?.context("no dispatcher")?;
        // The polling side must return before the server responds.
        hook.events(&[
            event(FundingAccrual, "funding"),
            event(Blocked, "blocked"),
            event(SoftCircuit, "portfolio_drawdown"),
        ]);
        hook.events(&[event(Close, "funding_flip"), event(Close, "target_removed")]);
        hook.events(&[
            event(HardCircuit, "portfolio_drawdown"),
            event(Close, "hard_drawdown"),
        ]);
        for (status, kind, reason, severity) in [
            (None, "SoftCircuit", "portfolio_drawdown", "warn"),
            (Some(500), "Close", "funding_flip", "warn"),
            (Some(200), "HardCircuit", "portfolio_drawdown", "critical"),
            (Some(200), "Close", "hard_drawdown", "critical"),
        ] {
            let payload = receive(&listener, status)?;
            assert_eq!(payload["title"], format!("Meridian paper {kind}"));
            assert_eq!(payload["summary"], reason);
            assert_eq!(payload["severity"], severity);
            assert_eq!(payload["orders_submitted"], false);
            assert!(!payload.to_string().contains("secret"));
        }
        hook.finish(&stop(false));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        Ok(())
    }

    #[test]
    fn stop_severity_respects_hard_latch_and_threshold() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        for (hard, min_severity, severity) in [
            (true, Severity::Critical, "critical"),
            (false, Severity::Ok, "ok"),
        ] {
            let config = PaperNotifyHook {
                webhook_url: format!("http://{}/secret", listener.local_addr()?),
                min_severity,
                ..Default::default()
            };
            let hook = Dispatcher::start(Some(&config))?.context("no dispatcher")?;
            if hard {
                hook.events(&[event(PaperActionKind::Close, "position_drawdown")]);
            }
            let worker = thread::spawn(move || hook.finish(&stop(hard)));
            let payload = receive(&listener, Some(200))?;
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("stop panicked"))?;
            assert_eq!(payload["summary"], "max_polls_reached");
            assert_eq!(payload["severity"], severity);
            assert_eq!(payload["orders_submitted"], false);
        }
        Ok(())
    }
}
