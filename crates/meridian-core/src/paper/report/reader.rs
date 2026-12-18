use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

use super::metrics::{equity, signals};
use super::{
    count, hour, Counts, ErrorHour, HourlyBucket, PaperRunReport, PollGap, RunAnomalies, SlowPoll,
};
use crate::paper::engine::State;
use crate::stats::SummaryStats;
use crate::timeutil::{bjt_full, clocks};

fn longest_poll_gap(timestamps: &[i64]) -> Option<PollGap> {
    timestamps
        .windows(2)
        .map(|pair| (pair[0], pair[1]))
        .max_by_key(|&(start, end)| {
            (
                i128::from(end) - i128::from(start),
                std::cmp::Reverse(start),
            )
        })
        .map(|(start, end)| PollGap {
            start_ts_ms: start,
            end_ts_ms: end,
            start_bjt: bjt_full(start),
            end_bjt: bjt_full(end),
            gap_seconds: (i128::from(end) - i128::from(start)) as f64 / 1000.0,
        })
}

fn top_error_hours(hours: &[HourlyBucket]) -> Vec<ErrorHour> {
    let mut errors: Vec<_> = hours
        .iter()
        .filter(|h| h.fetch_errors > 0 || h.poll_empty > 0)
        .collect();
    errors.sort_by_key(|h| {
        (
            std::cmp::Reverse(h.fetch_errors),
            std::cmp::Reverse(h.poll_empty),
            h.hour_start_ts_ms,
        )
    });
    errors
        .into_iter()
        .take(5)
        .map(|h| ErrorHour {
            utc_hour: h.utc_hour.clone(),
            bjt_hour: h.bjt_hour.clone(),
            fetch_errors: h.fetch_errors,
            poll_empty: h.poll_empty,
            fetch_ms_max: h.fetch_ms_max,
            top_reject_reason: h.top_reject_reason.clone(),
        })
        .collect()
}

pub(super) fn parse_run(run_dir: &Path) -> Result<PaperRunReport> {
    ensure!(
        run_dir.is_dir(),
        "paper run directory does not exist: {}",
        run_dir.display()
    );
    let mut hours = BTreeMap::new();
    let mut event_type_counts = Counts::new();
    let mut first = None;
    let mut last = None;
    let mut start = None;
    let mut stop = None;
    let mut stop_reason = None;
    let mut total_fetch_errors = 0_u64;
    let mut slowest_polls = Vec::new();
    let (mut fetch, mut elapsed, mut poll_ends, mut heartbeat) = (vec![], vec![], vec![], vec![]);
    for (index, line) in
        BufReader::new(File::open(run_dir.join("events.jsonl")).context("open events.jsonl")?)
            .lines()
            .enumerate()
    {
        (|| -> Result<()> {
            let event: Value = serde_json::from_str(&line?)?;
            let kind = event["type"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("missing event type")?;
            let ts = event["ts_ms"].as_i64().context("missing event ts_ms")?;
            count(&mut event_type_counts, kind);
            let hourly = hour(&mut hours, ts)?;
            let stamp = || {
                (
                    ts,
                    event["bjt"].as_str().map(str::to_owned).unwrap_or_else(|| {
                        clocks(ts)["beijing"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned()
                    }),
                )
            };
            first.get_or_insert_with(stamp);
            last = Some(stamp());
            match kind {
                "paper_start" if start.is_none() => start = Some((stamp(), event)),
                "paper_stop" => {
                    stop = Some(stamp());
                    stop_reason = event["reason"].as_str().map(str::to_owned);
                }
                "heartbeat" => heartbeat.push(ts),
                "poll_empty" => hourly.bucket.poll_empty += 1,
                "open" => hourly.bucket.opens += 1,
                "close" => hourly.bucket.closes += 1,
                "poll_end" => {
                    hourly.bucket.poll_ends += 1;
                    let errors = event["errors"]
                        .as_u64()
                        .context("invalid poll error count")?;
                    hourly.bucket.fetch_errors = hourly
                        .bucket
                        .fetch_errors
                        .checked_add(errors)
                        .context("hourly fetch error count overflow")?;
                    if let Some(ms) = event["fetch_ms"].as_f64() {
                        hourly.fetch.push(ms);
                    }
                    poll_ends.push(ts);
                    total_fetch_errors = total_fetch_errors
                        .checked_add(errors)
                        .context("poll error count overflow")?;
                    let duration = |field| {
                        event
                            .get(field)
                            .map(|raw| {
                                raw.as_f64()
                                    .filter(|x| x.is_finite() && *x >= 0.0)
                                    .with_context(|| format!("invalid {field}"))
                            })
                            .transpose()
                    };
                    let fetch_ms = duration("fetch_ms")?;
                    let elapsed_ms = duration("elapsed_ms")?;
                    fetch.extend(fetch_ms);
                    elapsed.extend(elapsed_ms);
                    if let Some(fetch_ms) = fetch_ms {
                        slowest_polls.push(SlowPoll {
                            ts_ms: ts,
                            bjt: stamp().1,
                            fetch_ms,
                            elapsed_ms,
                            errors,
                        });
                    }
                }
                _ => {}
            }
            Ok(())
        })()
        .with_context(|| format!("events.jsonl line {}", index + 1))?;
    }
    let first = first.context("events.jsonl is empty")?;
    let (start_ts_ms, start_bjt) = start.as_ref().map(|x| x.0.clone()).unwrap_or(first);
    let clean_stop = stop.is_some();
    let (end_ts_ms, end_bjt) = stop.or(last).context("missing end event")?;
    let gap_source = if poll_ends.len() >= 2 {
        &poll_ends
    } else {
        &heartbeat
    };
    let gaps = gap_source
        .windows(2)
        .map(|pair| (i128::from(pair[1]) - i128::from(pair[0])) as f64 / 1000.0)
        .collect();
    let meta = start.map(|x| x.1).unwrap_or(Value::Null);
    let state = match File::open(run_dir.join("state.json")) {
        Ok(file) => Some(serde_json::from_reader::<_, State>(file).context("invalid state.json")?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).context("open state.json"),
    };
    let (mut equity, max_drawdown_episode) = equity(&run_dir.join("equity.csv"), state.as_ref())?;
    let signals = signals(&run_dir.join("signals.csv"), &mut hours)?;
    let count = |key: &str| event_type_counts.get(key).copied().unwrap_or(0);
    equity.soft_circuit_triggered |= count("soft_circuit") != 0;
    equity.hard_circuit_triggered |=
        count("hard_circuit_daily_loss") != 0 || count("hard_circuit_drawdown") != 0;
    let lock_file_present = run_dir
        .join("paper.lock")
        .try_exists()
        .context("check paper.lock")?;
    let hourly = hours
        .into_iter()
        .map(|(ts, accumulator)| {
            use chrono::{DateTime, Utc};
            let mut bucket = accumulator.bucket;
            let utc =
                DateTime::<Utc>::from_timestamp_millis(ts).context("invalid hour timestamp")?;
            bucket.hour_start_ts_ms = ts;
            bucket.utc_hour = utc.format("%Y-%m-%d %H:%M UTC").to_string();
            bucket.bjt_hour = utc
                .with_timezone(&crate::timeutil::bjt())
                .format("%Y-%m-%d %H:%M")
                .to_string();
            let stats = SummaryStats::compute(accumulator.fetch);
            bucket.fetch_ms_p95 = stats.p95;
            bucket.fetch_ms_max = stats.max;
            bucket.top_reject_reason = accumulator
                .rejects
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(reason, _)| reason);
            Ok(bucket)
        })
        .collect::<Result<Vec<_>>>()?;
    slowest_polls.sort_by(|a, b| {
        b.fetch_ms
            .partial_cmp(&a.fetch_ms)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.elapsed_ms
                    .partial_cmp(&a.elapsed_ms)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.ts_ms.cmp(&b.ts_ms))
    });
    slowest_polls.truncate(5);
    let anomalies = RunAnomalies {
        slowest_polls,
        longest_poll_gap: longest_poll_gap(gap_source),
        max_drawdown_episode,
        top_error_hours: top_error_hours(&hourly),
    };
    Ok(PaperRunReport {
        run_dir: run_dir.into(),
        report_dir: PathBuf::new(),
        hourly,
        anomalies,
        strategy: meta["strategy"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| state.as_ref().and_then(|s| s.strategy.clone())),
        wall_clock: meta["wall_clock"].as_bool(),
        record_books: meta["record_books"].as_bool(),
        configured_duration_seconds: meta["duration_seconds"].as_f64(),
        configured_interval_seconds: meta["interval_seconds"].as_f64(),
        start_ts_ms,
        end_ts_ms,
        start_bjt,
        end_bjt,
        elapsed_seconds: (i128::from(end_ts_ms) - i128::from(start_ts_ms)) as f64 / 1000.0,
        clean_stop,
        stop_reason,
        lock_file_present,
        state_present: state.is_some(),
        poll_starts: count("poll_start"),
        poll_ends: count("poll_end"),
        poll_empty_count: count("poll_empty"),
        total_fetch_errors,
        fetch_ms: SummaryStats::compute(fetch),
        elapsed_ms: SummaryStats::compute(elapsed),
        poll_gap_seconds: SummaryStats::compute(gaps),
        equity,
        signals,
        open_count: count("open"),
        close_count: count("close"),
        funding_okx_count: count("funding_okx"),
        funding_hl_count: count("funding_hl"),
        funding_gap_count: count("funding_gap"),
        event_type_counts,
    })
}
