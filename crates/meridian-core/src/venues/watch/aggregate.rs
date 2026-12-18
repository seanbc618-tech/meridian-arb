use crate::{config::Config, timeutil::clocks, universe::is_banned_from_cfg};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct WatchAggregator {
    pub(super) total: usize,
    pub(super) failed: usize,
    pub(super) pairs: BTreeMap<(String, String), PairState>,
}

#[derive(Default)]
pub(super) struct PairState {
    hurdle: f64,
    spreads: Vec<f64>,
    seen: usize,
    clears: usize,
    episodes: usize,
    pub(super) last_clear: usize,
    start: i64,
    streak: usize,
    longest: usize,
    span: f64,
    max_net: Option<f64>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ScoredPair {
    pub(super) coin: String,
    pub(super) pair: String,
    hurdle_bps: f64,
    exec_spread_bps: Option<f64>,
    pub(super) net_edge_bps: Option<f64>,
    pub(super) cleared: bool,
}

#[derive(Serialize)]
pub(super) struct PairStats {
    pub(super) coin: String,
    pub(super) pair: String,
    pub(super) hurdle_bps: f64,
    pub(super) samples_seen: usize,
    pub(super) max_exec_spread_bps: Option<f64>,
    p50_exec_spread_bps: Option<f64>,
    pub(super) p95_exec_spread_bps: Option<f64>,
    pub(super) max_net_edge_bps: Option<f64>,
    pub(super) clear_samples: usize,
    pub(super) clear_rate_pct: f64,
    pub(super) episodes: usize,
    pub(super) longest_clear_streak_samples: usize,
    pub(super) longest_clear_streak_seconds: f64,
}

impl WatchAggregator {
    pub fn observe(&mut self, cfg: &Config, ts: i64, sample: Result<Value>) -> Value {
        let sample = sample.and_then(|doc| {
            ensure!(doc["orders_submitted"] == false, "unexpected order status");
            Ok(doc)
        });
        let mut pairs = Vec::new();
        if let Ok(doc) = &sample {
            for row in ["rows", "locked_hl_okx_rows"]
                .into_iter()
                .filter_map(|k| doc[k].as_array())
                .flatten()
            {
                let (Some(coin), Some(pair), Some(hurdle)) = (
                    row["coin"].as_str(),
                    row["pair"].as_str(),
                    row["hurdle_bps"].as_f64(),
                ) else {
                    continue;
                };
                if row["status"] != "scored"
                    || row["executable_book"] != true
                    || is_banned_from_cfg(coin, cfg)
                {
                    continue;
                }
                let spread = row["best_fillable_edge_bps"].as_f64();
                pairs.push(ScoredPair {
                    coin: coin.into(),
                    pair: pair.into(),
                    hurdle_bps: hurdle,
                    exec_spread_bps: spread,
                    net_edge_bps: spread
                        .map(|v| -row["distance_to_hurdle_bps"].as_f64().unwrap_or(hurdle - v)),
                    cleared: row["clears_shared_notional"] == true,
                });
            }
        }
        self.record(ts, sample.is_ok(), &pairs);
        let clearing: Vec<_> = pairs
            .iter()
            .filter(|p| p.cleared)
            .map(|p| json!({"coin":p.coin,"pair":p.pair}))
            .collect();
        json!({"sample_index":self.total,"ts_ms":ts,"bjt":clocks(ts)["beijing"],"ok":sample.is_ok(),
            "error":sample.err().map(|e|format!("{e:#}")),"pair_count":pairs.len(),"clearing_pairs":clearing,
            "scored_pairs":pairs})
    }

    pub(super) fn record(&mut self, ts: i64, ok: bool, pairs: &[ScoredPair]) {
        self.total += 1;
        if !ok {
            self.failed += 1;
            return;
        }
        for row in pairs {
            let state = self
                .pairs
                .entry((row.coin.clone(), row.pair.clone()))
                .or_default();
            state.hurdle = row.hurdle_bps;
            state.seen += 1;
            state.spreads.extend(row.exec_spread_bps);
            if let Some(net) = row.net_edge_bps {
                state.max_net = Some(state.max_net.map_or(net, |old| old.max(net)));
            }
            if row.cleared {
                state.clears += 1;
                if state.last_clear == 0 || state.last_clear + 1 != self.total {
                    state.episodes += 1;
                    state.start = ts;
                    state.streak = 0;
                }
                state.streak += 1;
                state.last_clear = self.total;
                let span = (i128::from(ts) - i128::from(state.start)) as f64 / 1000.0;
                if state.streak > state.longest
                    || (state.streak == state.longest && span > state.span)
                {
                    state.longest = state.streak;
                    state.span = span;
                }
            }
        }
    }

    pub(super) fn ranked(self) -> Vec<PairStats> {
        let mut pairs: Vec<_> = self
            .pairs
            .into_iter()
            .map(|((coin, pair), s)| {
                let spread = crate::stats::SummaryStats::compute(s.spreads);
                PairStats {
                    coin,
                    pair,
                    hurdle_bps: s.hurdle,
                    samples_seen: s.seen,
                    max_exec_spread_bps: spread.max,
                    p50_exec_spread_bps: spread.p50,
                    p95_exec_spread_bps: spread.p95,
                    max_net_edge_bps: s.max_net,
                    clear_samples: s.clears,
                    clear_rate_pct: 100. * s.clears as f64 / s.seen as f64,
                    episodes: s.episodes,
                    longest_clear_streak_samples: s.longest,
                    longest_clear_streak_seconds: s.span,
                }
            })
            .collect();
        pairs.sort_by(|a, b| {
            b.clear_samples
                .cmp(&a.clear_samples)
                .then(
                    b.longest_clear_streak_samples
                        .cmp(&a.longest_clear_streak_samples),
                )
                .then_with(|| {
                    b.max_net_edge_bps
                        .unwrap_or(f64::NEG_INFINITY)
                        .total_cmp(&a.max_net_edge_bps.unwrap_or(f64::NEG_INFINITY))
                })
                .then_with(|| a.pair.cmp(&b.pair))
                .then_with(|| a.coin.cmp(&b.coin))
        });
        pairs
    }
}
