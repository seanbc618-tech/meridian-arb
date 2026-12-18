use super::aggregate::{ScoredPair, WatchAggregator};
use crate::{config::Config, download::report_directory, universe::is_banned_from_cfg};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct LogSample {
    ts_ms: i64,
    ok: bool,
    scored_pairs: Option<Vec<ScoredPair>>,
}

#[derive(Default)]
struct SampleStats {
    ok: usize,
    failed: usize,
    pairs: usize,
    clears: usize,
    legacy: usize,
    best: Option<(f64, String, String)>,
}

impl SampleStats {
    fn record(&mut self, ok: bool, legacy: bool, pairs: &[ScoredPair]) {
        if !ok {
            self.failed += 1;
            return;
        }
        self.ok += 1;
        self.legacy += usize::from(legacy);
        self.pairs += pairs.len();
        for p in pairs {
            self.clears += usize::from(p.cleared);
            if let Some(edge) = p.net_edge_bps {
                if self.best.as_ref().is_none_or(|(old, coin, pair)| {
                    edge > *old || (edge == *old && (&p.coin, &p.pair) < (coin, pair))
                }) {
                    self.best = Some((edge, p.coin.clone(), p.pair.clone()));
                }
            }
        }
    }

    fn summary(&self) -> Value {
        json!({
            "samples_ok":self.ok,"samples_failed":self.failed,
            "pairs_scored_avg":(self.ok>0 && self.legacy==0).then(||self.pairs as f64/self.ok as f64),
            "clearing_observations":(self.legacy==0).then_some(self.clears),
            "legacy_samples_without_scored_pairs":self.legacy,
            "max_net_edge_bps":self.best.as_ref().map(|v|v.0),
            "best_pair":self.best.as_ref().map(|(_,coin,pair)|json!({"coin":coin,"pair":pair}))
        })
    }
}

fn gap_seconds(start: i64, end: i64) -> f64 {
    (i128::from(end) - i128::from(start)) as f64 / 1000.0
}

pub fn summarize_watch_logs(cfg: &Config, inputs: &[PathBuf], reports_dir: &Path) -> Result<Value> {
    ensure!(!inputs.is_empty(), "at least one watch log is required");
    let mut agg = WatchAggregator::default();
    let mut hours: BTreeMap<i64, SampleStats> = BTreeMap::new();
    let mut legacy_samples = 0;
    let mut sessions_summary = Vec::new();
    for path in inputs {
        for state in agg.pairs.values_mut() {
            state.last_clear = 0;
        }
        let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut previous = None;
        let mut start = None;
        let mut max_gap: Option<f64> = None;
        let mut session = SampleStats::default();
        for (index, line) in BufReader::new(file).lines().enumerate() {
            (|| -> Result<()> {
                let row: LogSample = serde_json::from_str(&line?)?;
                ensure!(
                    previous.is_none_or(|ts| row.ts_ms > ts),
                    "non-increasing timestamp"
                );
                start.get_or_insert(row.ts_ms);
                if let Some(ts) = previous {
                    let gap = gap_seconds(ts, row.ts_ms);
                    max_gap = Some(max_gap.map_or(gap, |old| old.max(gap)));
                }
                previous = Some(row.ts_ms);
                let hour = row
                    .ts_ms
                    .div_euclid(crate::timeutil::HOUR_MS)
                    .checked_mul(crate::timeutil::HOUR_MS)
                    .context("hour timestamp overflow")?;
                let mut unique = std::collections::BTreeSet::new();
                let legacy = row.scored_pairs.is_none();
                let mut pairs = row.scored_pairs.unwrap_or_default();
                pairs.retain(|p| !is_banned_from_cfg(&p.coin, cfg));
                for p in &pairs {
                    ensure!(
                        !p.coin.is_empty()
                            && !p.pair.is_empty()
                            && unique.insert((&p.coin, &p.pair)),
                        "missing or duplicate scored pair"
                    );
                }
                ensure!(
                    row.ok || pairs.is_empty(),
                    "failed sample contains scored pairs"
                );
                hours
                    .entry(hour)
                    .or_default()
                    .record(row.ok, legacy, &pairs);
                session.record(row.ok, legacy, &pairs);
                agg.record(row.ts_ms, row.ok, &pairs);
                Ok(())
            })()
            .with_context(|| format!("{} line {}", path.display(), index + 1))?;
        }
        let (start, end) = start
            .zip(previous)
            .with_context(|| format!("empty watch log {}", path.display()))?;
        let bjt = |ts| -> Result<String> {
            let utc = chrono::DateTime::<Utc>::from_timestamp_millis(ts)
                .with_context(|| format!("invalid timestamp in {}", path.display()))?;
            Ok(utc
                .with_timezone(&crate::timeutil::bjt())
                .format("%Y-%m-%d %H:%M:%S")
                .to_string())
        };
        let mut summary = session.summary();
        summary["path"] = serde_json::to_value(path)?;
        summary["start_ts_ms"] = json!(start);
        summary["end_ts_ms"] = json!(end);
        summary["start_bjt"] = json!(bjt(start)?);
        summary["end_bjt"] = json!(bjt(end)?);
        summary["duration_seconds"] = json!(gap_seconds(start, end));
        summary["max_gap_seconds"] = json!(max_gap);
        summary["samples_total"] = json!(session.ok + session.failed);
        sessions_summary.push(summary);
        legacy_samples += session.legacy;
    }
    let total = agg.total;
    let failed = agg.failed;
    let pairs = agg.ranked();
    let hourly = hours
        .into_iter()
        .map(|(ts, h)| {
            let utc = chrono::DateTime::<Utc>::from_timestamp_millis(ts)
                .context("invalid hour timestamp")?;
            let mut summary = h.summary();
            summary["hour_start_ts_ms"] = json!(ts);
            summary["utc_hour"] = json!(utc.format("%Y-%m-%d %H:%M UTC").to_string());
            summary["bjt_hour"] = json!(utc
                .with_timezone(&crate::timeutil::bjt())
                .format("%Y-%m-%d %H:%M")
                .to_string());
            Ok(summary)
        })
        .collect::<Result<Vec<_>>>()?;
    let report_dir = report_directory(reports_dir)?;
    let doc = json!({"report_dir":report_dir,"orders_submitted":false,"input_files":inputs,"sessions":inputs.len(),
        "samples_total":total,"samples_ok":total-failed,"samples_failed":failed,
        "legacy_samples_without_scored_pairs":legacy_samples,"pairs":pairs,"hourly":hourly,"sessions_summary":sessions_summary});
    let mut md=format!("# Watch log report\n\n{} sessions, {total} samples, {} successful, {failed} failed. Successful legacy samples without pair detail: {legacy_samples}.\n\n## Pair persistence\n\n| Coin | Pair | Seen | Clears | Episodes | Longest streak | P95 spread bps | Max net bps |\n|---|---|---:|---:|---:|---:|---:|---:|\n",inputs.len(),total-failed);
    use std::fmt::Write as _;
    let fmt = |v: Option<f64>| v.map_or_else(|| "—".into(), |x| format!("{x:.2}"));
    for p in &pairs {
        writeln!(
            md,
            "| {} | {} | {} | {} | {} | {} / {:.2} s | {} | {} |",
            p.coin,
            p.pair,
            p.samples_seen,
            p.clear_samples,
            p.episodes,
            p.longest_clear_streak_samples,
            p.longest_clear_streak_seconds,
            fmt(p.p95_exec_spread_bps),
            fmt(p.max_net_edge_bps)
        )?;
    }
    md.push_str("\n## Hourly breakdown\n\n| UTC hour | BJT hour | OK | Failed | Avg scored | Clears | Max net bps | Best pair |\n|---|---|---:|---:|---:|---:|---:|---|\n");
    for h in &hourly {
        let best = &h["best_pair"];
        let best = best["coin"]
            .as_str()
            .zip(best["pair"].as_str())
            .map_or_else(|| "—".into(), |(coin, pair)| format!("{coin} {pair}"));
        writeln!(
            md,
            "| {} | {} | {} | {} | {} | {} | {} | {best} |",
            h["utc_hour"].as_str().unwrap_or_default(),
            h["bjt_hour"].as_str().unwrap_or_default(),
            h["samples_ok"],
            h["samples_failed"],
            fmt(h["pairs_scored_avg"].as_f64()),
            h["clearing_observations"]
                .as_u64()
                .map_or_else(|| "—".into(), |n| n.to_string()),
            fmt(h["max_net_edge_bps"].as_f64())
        )?;
    }
    md.push_str("\n## Sessions\n\n| File | BJT window | Duration s | OK/Total | Failed | Max Gap s | Avg Scored | Clears | Max Net bps | Best Pair |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---|\n");
    let sanitize = |value: &str| value.replace(['\r', '\n'], " ").replace('|', "&#124;");
    for s in &sessions_summary {
        let best = &s["best_pair"];
        let best = best["coin"]
            .as_str()
            .zip(best["pair"].as_str())
            .map_or_else(
                || "—".into(),
                |(coin, pair)| sanitize(&format!("{coin} {pair}")),
            );
        writeln!(
            md,
            "| {} | {} – {} | {} | {}/{} | {} | {} | {} | {} | {} | {best} |",
            sanitize(s["path"].as_str().unwrap_or_default()),
            s["start_bjt"].as_str().unwrap_or_default(),
            s["end_bjt"].as_str().unwrap_or_default(),
            fmt(s["duration_seconds"].as_f64()),
            s["samples_ok"],
            s["samples_total"],
            s["samples_failed"],
            fmt(s["max_gap_seconds"].as_f64()),
            fmt(s["pairs_scored_avg"].as_f64()),
            s["clearing_observations"]
                .as_u64()
                .map_or_else(|| "—".into(), |n| n.to_string()),
            fmt(s["max_net_edge_bps"].as_f64())
        )?;
    }
    fs::write(
        report_dir.join("watch_report.json"),
        serde_json::to_vec_pretty(&doc)?,
    )?;
    fs::write(report_dir.join("watch_report.md"), md)?;
    Ok(doc)
}
