use super::aggregate::WatchAggregator;
use crate::{
    config::{active_coins, Config},
    download::report_directory,
    paper::runtime::{install_stop_handlers, stop_requested},
    venues::{books::watch_books, scan::run_scan},
};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

pub fn run_scan_watch(
    cfg: &Config,
    duration_seconds: u64,
    interval_seconds: f64,
    reports_dir: &Path,
) -> Result<Value> {
    ensure!(duration_seconds > 0, "duration-seconds must be positive");
    ensure!(
        interval_seconds.is_finite() && interval_seconds > 0.,
        "interval-seconds must be finite and positive"
    );
    let interval = Duration::try_from_secs_f64(interval_seconds)?;
    ensure!(
        !interval.is_zero(),
        "interval-seconds is below clock resolution"
    );
    let start = Instant::now();
    let deadline = start
        .checked_add(Duration::from_secs(duration_seconds))
        .context("duration too long")?;
    install_stop_handlers();
    let start_ms = Utc::now().timestamp_millis();
    let dir = report_directory(reports_dir)?;
    let mut samples = File::create(dir.join("scan_watch_samples.jsonl"))?;
    let mut aggregator = WatchAggregator::default();
    let mut quotes: Option<std::thread::JoinHandle<Result<Value>>> = None;
    let mut books: Option<mpsc::Receiver<Result<Value>>> = None;
    while Instant::now() < deadline && !stop_requested() {
        if quotes.is_none() {
            let quote_cfg = cfg.clone();
            quotes = Some(std::thread::spawn(move || {
                run_scan(&quote_cfg, false, None, None)
            }));
        }
        // A timed-out request cannot supply the next sample. Keep at most one
        // L2 request in flight and discard the result if it arrives late.
        if books
            .as_ref()
            .is_some_and(|rx| !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            books = None;
        }
        let started_poll = books.is_none();
        if started_poll {
            let poll_cfg = cfg.clone();
            let (send, receive) = mpsc::channel();
            books = Some(receive);
            std::thread::spawn(move || {
                let result = watch_books(&poll_cfg, &active_coins(&poll_cfg)).and_then(|doc| {
                    let scored = ["rows", "locked_hl_okx_rows"].iter().any(|key| {
                        doc[*key]
                            .as_array()
                            .is_some_and(|rows| rows.iter().any(|row| row["status"] == "scored"))
                    });
                    ensure!(scored, "no public L2 pairs scored");
                    Ok(doc)
                });
                let _ = send.send(result);
            });
        }
        let next = Instant::now()
            .checked_add(interval)
            .unwrap_or(deadline)
            .min(deadline);
        let sample = loop {
            if !started_poll {
                break Err(anyhow::anyhow!("previous L2 poll still in flight"));
            }
            if stop_requested() || Instant::now() >= next {
                break Err(anyhow::anyhow!("poll interrupted or timed out"));
            }
            match books
                .as_ref()
                .context("missing L2 poll receiver")?
                .recv_timeout(
                    Duration::from_millis(50).min(next.saturating_duration_since(Instant::now())),
                ) {
                Ok(value) => {
                    books = None;
                    break value;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(error) => break Err(error.into()),
            }
        };
        let mut line = aggregator.observe(cfg, Utc::now().timestamp_millis(), sample);
        if quotes
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
        {
            line["indicative_scan"] = match quotes
                .take()
                .context("missing indicative quote worker")?
                .join()
            {
                Ok(Ok(scan)) => json!({"ts_ms":scan["clock"]["unix_ms"],"counts":scan["counts"]}),
                Ok(Err(error)) => json!({"error":format!("{error:#}")}),
                Err(_) => json!({"error":"indicative quote scan worker panicked"}),
            };
        }
        writeln!(samples, "{line}")?;
        while Instant::now() < next && !stop_requested() {
            std::thread::sleep(
                Duration::from_millis(50).min(next.saturating_duration_since(Instant::now())),
            );
        }
    }
    let end_ms = Utc::now().timestamp_millis();
    let (total, failed) = (aggregator.total, aggregator.failed);
    let pairs = aggregator.ranked();
    let mut md=format!("# L2 spread persistence\n\nSamples {total}, successful {}, failed {failed}. Interrupted {}. Orders submitted false.\n\n| Coin | Pair | Hurdle bps | Seen | Max Spread bps | P95 Spread bps | Max Net bps | Clears | Clear % | Episodes | Max Streak (samples / s) |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n",total-failed,stop_requested());
    let fmt = |v: Option<f64>| v.map_or("—".into(), |x| format!("{x:.2}"));
    use std::fmt::Write as _;
    for p in &pairs {
        writeln!(
            md,
            "| {} | {} | {:.2} | {} | {} | {} | {} | {} | {:.2} | {} | {} / {:.2} |",
            p.coin,
            p.pair,
            p.hurdle_bps,
            p.samples_seen,
            fmt(p.max_exec_spread_bps),
            fmt(p.p95_exec_spread_bps),
            fmt(p.max_net_edge_bps),
            p.clear_samples,
            p.clear_rate_pct,
            p.episodes,
            p.longest_clear_streak_samples,
            p.longest_clear_streak_seconds
        )?;
    }
    let doc = json!({"orders_submitted":false,"report_dir":dir,"configured_duration_seconds":duration_seconds,"configured_interval_seconds":interval_seconds,
    "interrupted":stop_requested(),"start_ts_ms":start_ms,"end_ts_ms":end_ms,"elapsed_seconds":start.elapsed().as_secs_f64(),
    "samples_total":total,"samples_ok":total-failed,"samples_failed":failed,"pairs":pairs});
    samples.flush()?;
    fs::write(
        dir.join("scan_watch.json"),
        serde_json::to_vec_pretty(&doc)?,
    )?;
    fs::write(dir.join("scan_watch.md"), md)?;
    Ok(doc)
}
