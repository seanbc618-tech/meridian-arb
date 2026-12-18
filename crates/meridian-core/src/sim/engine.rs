use serde_json::json;
use std::collections::BTreeMap;

use super::{leg_mtm, BacktestHost, Bar, Leg};
use crate::funding::known_edge_bps;
use crate::risk::{hold_cap_ms, single_trade_loss_usd};
use crate::timeutil::{day_key, HOUR_MS};
use crate::types::{BookView, FundingView, PositionView, StrategyContext};

impl BacktestHost {
    fn mark(&self, prices: &BTreeMap<(String, String), f64>) -> f64 {
        let mut unreal = 0.0;
        for leg in &self.book.positions {
            if let Some(px) = prices.get(&(leg.venue.clone(), leg.coin.clone())) {
                unreal += leg_mtm(leg, *px);
            }
        }
        self.book.cash + unreal
    }

    fn note_equity(&mut self, ts: i64, prices: &BTreeMap<(String, String), f64>) -> f64 {
        let eq = self.mark(prices);
        if eq > self.peak {
            self.peak = eq;
        }
        if self.peak != 0.0 {
            self.max_dd = self.max_dd.max((self.peak - eq) / self.peak);
        }
        self.risk.roll_day(&day_key(ts), eq);
        for ev in self.risk.observe_equity(eq) {
            self.book
                .events
                .push(json!({"ts": ts, "type": ev, "equity": eq}));
        }
        self.equity_curve.push((ts, eq));
        eq
    }

    fn groups(&self) -> Vec<(String, Vec<Leg>)> {
        let mut order = Vec::new();
        let mut map: BTreeMap<String, Vec<Leg>> = BTreeMap::new();
        for leg in &self.book.positions {
            if !map.contains_key(&leg.trade_id) {
                order.push(leg.trade_id.clone());
            }
            map.entry(leg.trade_id.clone())
                .or_default()
                .push(leg.clone());
        }
        order
            .into_iter()
            .filter_map(|id| map.remove(&id).map(|v| (id, v)))
            .collect()
    }

    fn enforce_stops(&mut self, ts: i64, prices: &BTreeMap<(String, String), f64>) {
        let limit = -single_trade_loss_usd(&self.cfg);
        for (_tid, legs) in self.groups() {
            let mut mtm = 0.0;
            let mut missing = false;
            for leg in &legs {
                match prices.get(&(leg.venue.clone(), leg.coin.clone())) {
                    Some(px) => mtm += leg_mtm(leg, *px),
                    None => {
                        missing = true;
                        break;
                    }
                }
            }
            if missing {
                continue;
            }
            let pnl = mtm
                + legs.iter().map(|l| l.funding).sum::<f64>()
                + legs.iter().map(|l| l.fees).sum::<f64>();
            if pnl <= limit {
                self.book.events.push(
                    json!({"ts": ts, "type": "single_trade_stop", "pnl": pnl, "limit": limit}),
                );
                self.close_legs(&legs, prices, ts, "single_trade_loss", true);
            }
        }
        if let Some(cap) = hold_cap_ms(&self.strategy_name, &self.cfg) {
            for (_tid, legs) in self.groups() {
                let opened = legs.iter().map(|l| l.opened_ms).min().unwrap_or(ts);
                if ts - opened >= cap {
                    self.close_legs(&legs, prices, ts, "hard_hold_cap", true);
                }
            }
        }
        let eq = self.mark(prices);
        self.risk.roll_day(&day_key(ts), eq);
        let triggered = self.risk.observe_equity(eq);
        for ev in triggered {
            self.book
                .events
                .push(json!({"ts": ts, "type": ev, "equity": eq}));
        }
        if self.risk.hard_circuit && !self.book.positions.is_empty() {
            for (_tid, legs) in self.groups() {
                self.close_legs(&legs, prices, ts, "hard_circuit", true);
            }
        }
    }

    fn apply_funding(
        &mut self,
        okx_events: &[(i64, f64)],
        hl_events: &[(i64, f64)],
        prev_ms: i64,
        ts: i64,
        prices: &BTreeMap<(String, String), f64>,
    ) {
        let mut cash_delta = 0.0;
        for (t, rate) in okx_events {
            if !(prev_ms < *t && *t <= ts) {
                continue;
            }
            for leg in &mut self.book.positions {
                if leg.venue != "okx" {
                    continue;
                }
                let px = prices
                    .get(&("okx".into(), leg.coin.clone()))
                    .copied()
                    .unwrap_or(leg.entry_px);
                let mut amt = leg.size * px * rate;
                if leg.side == "long" {
                    amt = -amt;
                }
                leg.funding += amt;
                cash_delta += amt;
            }
        }
        for (t, rate) in hl_events {
            if !(prev_ms < *t && *t <= ts) {
                continue;
            }
            for leg in &mut self.book.positions {
                if leg.venue != "hl" {
                    continue;
                }
                let px = prices
                    .get(&("hl".into(), leg.coin.clone()))
                    .copied()
                    .unwrap_or(leg.entry_px);
                let mut amt = leg.size * px * rate;
                if leg.side == "long" {
                    amt = -amt;
                }
                leg.funding += amt;
                cash_delta += amt;
            }
        }
        self.book.cash += cash_delta;
    }

    fn context(
        &self,
        ts: i64,
        prices: &BTreeMap<(String, String), f64>,
        funding_row: Option<FundingView>,
    ) -> StrategyContext {
        let mut books = Vec::new();
        for ((venue, coin), px) in prices {
            let spec = self.cfg.specs.get(coin);
            let symbol = if venue == "okx" {
                spec.map(|s| s.okx_inst_id.clone())
                    .unwrap_or_else(|| coin.clone())
            } else {
                spec.map(|s| s.hl_coin.clone())
                    .unwrap_or_else(|| coin.clone())
            };
            books.push(BookView::candle(venue, &symbol, coin, *px, ts));
        }
        let views = self
            .book
            .positions
            .iter()
            .map(|leg| PositionView {
                venue: leg.venue.clone(),
                symbol: leg.symbol.clone(),
                coin: leg.coin.clone(),
                side: leg.side.clone(),
                size: leg.size,
                entry_px: Some(leg.entry_px),
                opened_ms: Some(leg.opened_ms),
                tag: leg.tag.clone(),
            })
            .collect();
        StrategyContext {
            now_ms: ts,
            equity: self.mark(prices),
            positions: views,
            books,
            funding: funding_row.into_iter().collect(),
            fx: None,
        }
    }

    pub(super) fn run_bars(
        &mut self,
        bars: &[Bar],
        okx_events: &[(i64, f64)],
        hl_events: &[(i64, f64)],
        interval_h: Option<f64>,
        interval_source: &str,
    ) {
        let ctx0 = self.context(
            bars.first().map(|b| b.ts).unwrap_or(0),
            &BTreeMap::new(),
            None,
        );
        self.strategy.on_start(&ctx0);
        let mut prev = bars.first().map(|b| b.ts - 1).unwrap_or(0);
        let mut last_ctx = ctx0;
        for bar in bars {
            let ts = bar.ts;
            let mut prices = BTreeMap::new();
            if let Some(px) = bar.okx {
                prices.insert(("okx".into(), self.coin.clone()), px);
            }
            if let Some(px) = bar.hl {
                prices.insert(("hl".into(), self.coin.clone()), px);
            }
            self.apply_funding(okx_events, hl_events, prev, ts, &prices);
            self.enforce_stops(ts, &prices);
            if self.risk.hard_circuit {
                self.note_equity(ts, &prices);
                prev = ts;
                continue;
            }
            let fund = funding_view(
                ts,
                okx_events,
                hl_events,
                interval_h,
                interval_source,
                &self.coin,
            );
            self.observe_known_edge(ts, &fund);
            let ctx = self.context(ts, &prices, Some(fund));
            last_ctx = ctx.clone();
            let intents = self.strategy.on_bar(&ctx);
            self.record_diag();
            self.apply_intents(&intents, &prices, ts);
            self.enforce_stops(ts, &prices);
            self.note_equity(ts, &prices);
            prev = ts;
        }
        if let Some(last) = bars.last().filter(|_| !self.risk.hard_circuit) {
            let stop_intents = self.strategy.on_stop(&last_ctx);
            let mut prices = BTreeMap::new();
            if let Some(px) = last.okx {
                prices.insert(("okx".into(), self.coin.clone()), px);
            }
            if let Some(px) = last.hl {
                prices.insert(("hl".into(), self.coin.clone()), px);
            }
            self.apply_intents(&stop_intents, &prices, last.ts);
            self.note_equity(last.ts, &prices);
        }
    }

    fn observe_known_edge(&mut self, ts: i64, fund: &FundingView) {
        if self.strategy_name != "funding_carry" && self.strategy_name != "patient_funding_carry" {
            return;
        }
        let Some(hold) = self.strategy.hold_ms() else {
            return;
        };
        let edge = known_edge_bps(
            ts,
            hold,
            fund.okx_rate,
            fund.okx_funding_time_ms,
            fund.okx_interval_hours,
            fund.hl_hourly,
            fund.hl_funding_time_ms,
        );
        self.max_known_edge_bps = self.max_known_edge_bps.max(edge.best_bps);
        self.known_edge_samples += 1;
    }

    fn record_diag(&mut self) {
        let Some(diag) = self.strategy.diagnostics() else {
            return;
        };
        let Some(rows) = diag.get("coins").and_then(|v| v.as_array()) else {
            return;
        };
        for row in rows {
            if let Some(best) = row.get("best_bps").and_then(|v| v.as_f64()) {
                self.max_known_edge_bps = self.max_known_edge_bps.max(best);
            }
        }
    }
}

fn funding_view(
    ts: i64,
    okx_events: &[(i64, f64)],
    hl_events: &[(i64, f64)],
    interval_h: Option<f64>,
    interval_source: &str,
    coin: &str,
) -> FundingView {
    let mut last_okx = None;
    for (t, rate) in okx_events {
        if *t <= ts {
            last_okx = Some((*t, *rate));
        } else {
            break;
        }
    }
    let mut last_hl = None;
    for (t, rate) in hl_events {
        if *t <= ts {
            last_hl = Some((*t, *rate));
        } else {
            break;
        }
    }
    let (okx_rate, okx_next) = if let Some((t0, rate)) = last_okx {
        let next = if let Some(h) = interval_h {
            let step = (h * HOUR_MS as f64).round() as i64;
            let mut n = t0;
            let mut guard = 0;
            while n <= ts && guard < 10_000 {
                n += step;
                guard += 1;
            }
            Some(n)
        } else {
            None
        };
        (Some(rate), next)
    } else {
        (None, None)
    };
    FundingView {
        coin: coin.into(),
        okx_rate,
        okx_interval_hours: interval_h,
        okx_funding_time_ms: okx_next,
        okx_interval_source: interval_source.into(),
        hl_hourly: last_hl.map(|(_, r)| r),
        hl_funding_time_ms: Some(((ts / HOUR_MS) + 1) * HOUR_MS),
        settlements: Vec::new(),
    }
}
