use super::*;
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

#[test]
fn all_report_and_payload_formats() -> Result<()> {
    let stop =
        json!({"stop_reason":"hard_circuit_latched","hard_circuit":true,"final_equity_usd":95});
    for (source, level) in [
        (
            json!({"overall_status":"warn","alerts":[{"code":"drawdown","message":"High DD"}]}),
            Severity::Warn,
        ),
        (json!({"alerts_status":"ok","oos_net_usd":42}), Severity::Ok),
        (stop, Severity::Critical),
        (
            json!({"stop":{"hard_circuit":false},"poll_errors":1,"return_pct":0.2}),
            Severity::Warn,
        ),
        (
            json!({"stop":{"hard_circuit":false},"return_pct":0.2}),
            Severity::Ok,
        ),
    ] {
        let event = format::parse_event(&source)?;
        assert_eq!(event.severity, level);
        let generic = format::build_payload(&event, "generic", None)?;
        assert_eq!(generic["orders_submitted"], false);
        assert_eq!(generic["severity"], json!(level));
        assert!(!event.fields.is_empty());
        let slack = format::build_payload(&event, "slack", None)?;
        assert_eq!(slack["blocks"][0]["text"]["text"], slack["text"]);
        assert!(slack["text"]
            .as_str()
            .is_some_and(|s| s.contains(&event.title)));
        let telegram = format::build_payload(&event, "telegram", Some("-100"))?;
        assert_eq!(telegram["chat_id"], "-100");
        assert_eq!(telegram["disable_web_page_preview"], true);
        assert_eq!(telegram["text"], slack["text"]);
        assert!(format::build_payload(&event, "telegram", None).is_err());
    }
    for bad in [
        json!({}),
        json!({"overall_status":"fatal"}),
        json!({"orders_submitted":true,"alerts_status":"ok"}),
    ] {
        assert!(format::parse_event(&bad).is_err());
    }
    Ok(())
}

#[test]
fn threshold_and_dry_run_do_not_connect_or_leak_secrets() -> Result<()> {
    let dir = crate::download::report_directory(&std::env::temp_dir())?;
    let input = dir.join("alerts.json");
    fs::write(&input, r#"{"overall_status":"warn"}"#)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("http://{}/secret-path?token=secret", listener.local_addr()?);
    for (threshold, dry, skip) in [
        (Severity::Critical, false, true),
        (Severity::Warn, true, false),
    ] {
        let out = run_notify(&input, "slack", threshold, Some(&url), None, dry)?;
        assert!(!out.dispatched && !out.orders_submitted);
        assert_eq!(out.skipped_below_threshold, skip);
        assert_eq!(
            out.webhook_url.as_deref(),
            Some("http://127.0.0.1/<redacted>")
        );
        assert!(!serde_json::to_string(&out)?.contains("secret"));
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let local = run_notify(&input, "generic", Severity::Ok, None, None, false)?;
    assert!(!local.dispatched && !local.skipped_below_threshold);
    for bad in [
        "https://host/api/v5/account/secret",
        "http://host/api/v3/order?secret",
        "http://token:secret@host/",
        "https:///secret/path",
    ] {
        let err = run_notify(&input, "generic", Severity::Ok, Some(bad), None, false).unwrap_err();
        assert!(!format!("{err:#}").contains("secret"));
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}

fn receive(stream: TcpStream, status: u16) -> Result<Value> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream);
    let mut length = None;
    let mut headers = reader.by_ref().lines();
    assert_eq!(
        headers.next().context("missing request")??,
        "POST /secret?token=abc HTTP/1.1"
    );
    for line in headers {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = Some(size.trim().parse::<usize>()?);
        }
    }
    let mut buf = vec![0; length.context("missing content length")?];
    reader.read_exact(&mut buf)?;
    write!(
        reader.get_mut(),
        "HTTP/1.1 {status} Test\r\nContent-Length: 2\r\nContent-Type: text/plain\r\n\r\nok"
    )?;
    Ok(serde_json::from_slice(&buf)?)
}

#[test]
fn posts_once_accepts_plain_ok_and_redacts_failure() -> Result<()> {
    let dir = crate::download::report_directory(&std::env::temp_dir())?;
    let input = dir.join("cycle.json");
    fs::write(&input, r#"{"alerts_status":"critical"}"#)?;
    for status in [200, 500] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/secret?token=abc", listener.local_addr()?);
        let worker = thread::spawn(move || receive(listener.accept()?.0, status));
        let result = run_notify(&input, "slack", Severity::Critical, Some(&url), None, false);
        let body = worker
            .join()
            .map_err(|_| anyhow!("webhook mock panicked"))??;
        if status == 200 {
            let out = result?;
            assert!(out.dispatched && !out.orders_submitted);
            assert_eq!(out.http_status, Some(200));
            assert_eq!(body, out.payload);
            assert!(!serde_json::to_string(&out)?.contains("secret"));
        } else {
            assert_eq!(
                format!("{:#}", result.unwrap_err()),
                "webhook returned HTTP 500"
            );
        }
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}
