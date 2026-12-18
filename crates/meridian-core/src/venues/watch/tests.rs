use super::{summarize_watch_logs, WatchAggregator};
use crate::{config::Config, venues::books::score_books};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

fn frame(cfg: &Config, ts: i64, clear: bool) -> Value {
    let book = |venue: &str, bid: f64, ask: f64| {
        json!({
            "venue":venue,"coin":"SOL","symbol":"SOL","quote":"USDT","bids":[[bid,500.]],
            "asks":[[ask,500.]],"exchange_ts_ms":ts,"size_known":true,"error":null,
        })
    };
    let books = Map::from_iter([
        ("okx|SOL".into(), book("okx", 99.9, 100.)),
        (
            "bitget|SOL".into(),
            book("bitget", if clear { 101. } else { 99.9 }, 101.1),
        ),
    ]);
    let mut doc = score_books(
        cfg,
        &books,
        &json!({"USDT":{"bid":1.0,"ask":1.0,"bid_size_quote":5000000.0,"ask_size_quote":5000000.0}}),
        ts,
        &["SOL".into(), "SKHYNIX".into()],
    )
    .unwrap();
    assert_eq!(doc["orders_submitted"], false);
    let mut forged = doc["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["status"] == "scored")
        .unwrap()
        .clone();
    forged["coin"] = json!("SKHYNIX");
    doc["rows"].as_array_mut().unwrap().push(forged);
    doc
}

struct Temp(PathBuf);
impl Temp {
    fn new() -> Result<Self> {
        let path =
            std::env::temp_dir().join(format!("hl-watch-report-test-{}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove watch report fixture");
    }
}

#[test]
fn watch_logs_round_trip_and_break_sessions() -> Result<()> {
    let cfg = crate::config::load_config(None)?;
    let temp = Temp::new()?;
    let first = temp.0.join("first.jsonl");
    let second = temp.0.join("second.jsonl");
    let output = temp.0.join("reports");
    let mut agg = WatchAggregator::default();
    let mut file = File::create(&first)?;
    for ts in [3_598_000, 3_599_000] {
        writeln!(file, "{}", agg.observe(&cfg, ts, Ok(frame(&cfg, ts, true))))?;
    }
    let doc = summarize_watch_logs(&cfg, std::slice::from_ref(&first), &output)?;
    assert_eq!(doc["pairs"], serde_json::to_value(agg.ranked())?);
    let mut agg = WatchAggregator::default();
    let mut file = File::create(&second)?;
    for ts in [3_600_000, 3_602_000] {
        writeln!(file, "{}", agg.observe(&cfg, ts, Ok(frame(&cfg, ts, true))))?;
    }
    let doc = summarize_watch_logs(&cfg, &[first, second], &output)?;
    assert_eq!(doc["sessions"], 2);
    assert_eq!(doc["samples_total"], 4);
    let p = &doc["pairs"][0];
    assert_eq!(p["episodes"], 2);
    assert_eq!(p["longest_clear_streak_samples"], 2);
    assert_eq!(p["longest_clear_streak_seconds"], 2.0);
    assert_eq!(p["clear_samples"], 4);
    assert_eq!(doc["hourly"].as_array().unwrap().len(), 2);
    assert_eq!(doc["hourly"][0]["clearing_observations"], 2);
    assert_eq!(doc["hourly"][1]["hour_start_ts_ms"], 3600000);
    assert_eq!(doc["hourly"][1]["pairs_scored_avg"], 1.0);
    assert_eq!(doc["hourly"][1]["best_pair"]["coin"], "SOL");
    assert_eq!(doc["orders_submitted"], false);
    let summaries = doc["sessions_summary"].as_array().unwrap();
    assert_eq!(summaries.len(), 2);
    let first = &summaries[0];
    assert_eq!(first["start_ts_ms"], 3_598_000);
    assert_eq!(first["end_ts_ms"], 3_599_000);
    assert_eq!(first["start_bjt"], "1970-01-01 08:59:58");
    assert_eq!(first["end_bjt"], "1970-01-01 08:59:59");
    assert_eq!(first["duration_seconds"], 1.0);
    assert_eq!(first["max_gap_seconds"], 1.0);
    assert_eq!(first["samples_ok"], 2);
    assert_eq!(first["samples_failed"], 0);
    assert_eq!(first["pairs_scored_avg"], 1.0);
    assert_eq!(first["clearing_observations"], 2);
    assert_eq!(first["best_pair"], doc["hourly"][0]["best_pair"]);
    assert_eq!(
        first["max_net_edge_bps"],
        doc["hourly"][0]["max_net_edge_bps"]
    );
    assert_eq!(summaries[1]["max_gap_seconds"], 2.0);
    let dir = Path::new(doc["report_dir"].as_str().unwrap());
    let markdown = fs::read_to_string(dir.join("watch_report.md"))?;
    assert!(markdown.contains("## Sessions"));
    assert!(markdown.contains("first.jsonl | 1970-01-01 08:59:58 – 1970-01-01 08:59:59 | 1.00 | 2/2 | 0 | 1.00 | 1.00 | 2 |"));
    let invalid = temp.0.join("invalid.jsonl");
    let rejected = temp.0.join("rejected");
    assert!(summarize_watch_logs(&cfg, &[], &rejected).is_err());
    assert!(summarize_watch_logs(&cfg, std::slice::from_ref(&invalid), &rejected).is_err());
    for bad in [
        "",
        "{",
        "{}",
        "{\"ts_ms\":1,\"ok\":true}\n{\"ts_ms\":1,\"ok\":true}",
    ] {
        fs::write(&invalid, bad)?;
        assert!(summarize_watch_logs(&cfg, std::slice::from_ref(&invalid), &rejected).is_err());
        assert!(!rejected.exists());
    }
    fs::write(&invalid, "{\"ts_ms\":1,\"ok\":true}")?;
    let legacy = summarize_watch_logs(&cfg, &[invalid], &output)?;
    assert_eq!(legacy["legacy_samples_without_scored_pairs"], 1);
    assert!(legacy["hourly"][0]["pairs_scored_avg"].is_null());
    let legacy_session = &legacy["sessions_summary"][0];
    for key in [
        "pairs_scored_avg",
        "clearing_observations",
        "max_gap_seconds",
        "best_pair",
        "max_net_edge_bps",
    ] {
        assert!(legacy_session[key].is_null(), "{key}");
    }
    assert_eq!(legacy_session["legacy_samples_without_scored_pairs"], 1);

    let mixed = temp.0.join("mixed|line\nname.jsonl");
    let pair = |coin, pair, edge| {
        json!({"coin":coin,"pair":pair,"hurdle_bps":20.0,
        "exec_spread_bps":25.0,"net_edge_bps":edge,"cleared":true})
    };
    let mut file = File::create(&mixed)?;
    writeln!(
        file,
        "{}",
        json!({"ts_ms":1000,"ok":true,"scored_pairs":[
            pair("SOL","z",5.0), pair("BTC","z",5.0), pair("BTC","a",5.0),
            pair("SKHYNIX","a",99.0), pair("SKHX","a",99.0), pair("SKHY","a",99.0)
        ]})
    )?;
    writeln!(
        file,
        "{}",
        json!({"ts_ms":2000,"ok":false,"scored_pairs":[]})
    )?;
    writeln!(
        file,
        "{}",
        json!({"ts_ms":6000,"ok":true,"scored_pairs":[]})
    )?;
    let doc = summarize_watch_logs(&cfg, &[mixed], &output)?;
    let s = &doc["sessions_summary"][0];
    assert_eq!(s["samples_total"], 3);
    assert_eq!(s["samples_failed"], 1);
    assert_eq!(s["samples_ok"], 2);
    assert_eq!(s["max_gap_seconds"], 4.0);
    assert_eq!(s["duration_seconds"], 5.0);
    assert_eq!(s["pairs_scored_avg"], 1.5);
    assert_eq!(s["clearing_observations"], 3);
    assert_eq!(s["max_net_edge_bps"], 5.0);
    assert_eq!(s["best_pair"], json!({"coin":"BTC","pair":"a"}));
    let markdown =
        fs::read_to_string(Path::new(doc["report_dir"].as_str().unwrap()).join("watch_report.md"))?;
    assert!(markdown.contains("mixed&#124;line name.jsonl"));
    Ok(())
}

#[test]
fn blip_has_one_episode_and_zero_span() {
    let cfg = crate::config::load_config(None).unwrap();
    let mut agg = WatchAggregator::default();
    let line = agg.observe(&cfg, 1000, Ok(frame(&cfg, 1000, true)));
    assert_eq!(line["clearing_pairs"].as_array().unwrap().len(), 1);
    let pairs = agg.ranked();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].coin, "SOL");
    assert_eq!(pairs[0].episodes, 1);
    assert_eq!(pairs[0].longest_clear_streak_samples, 1);
    assert_eq!(pairs[0].longest_clear_streak_seconds, 0.);
}

#[test]
fn missing_nonclearing_and_failed_polls_break_streaks() {
    let cfg = crate::config::load_config(None).unwrap();
    for gap in [
        Ok(json!({"orders_submitted":false,"rows":[]})),
        Ok(frame(&cfg, 7500, false)),
        Err(anyhow::anyhow!("offline")),
    ] {
        let mut agg = WatchAggregator::default();
        for ts in [1000, 3500, 7000] {
            agg.observe(&cfg, ts, Ok(frame(&cfg, ts, true)));
        }
        let failed = gap.is_err();
        assert_eq!(agg.observe(&cfg, 7500, gap)["ok"], !failed);
        agg.observe(&cfg, 8000, Ok(frame(&cfg, 8000, true)));
        agg.observe(&cfg, 9000, Ok(frame(&cfg, 9000, true)));
        assert_eq!(agg.failed, usize::from(failed));
        let row = agg.ranked().pop().unwrap();
        assert_eq!(
            (
                row.episodes,
                row.clear_samples,
                row.longest_clear_streak_samples
            ),
            (2, 5, 3)
        );
        assert_eq!(row.longest_clear_streak_seconds, 6.);
    }
}
