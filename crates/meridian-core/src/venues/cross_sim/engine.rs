use super::{archive::event_list, CrossHost, XLeg};
use crate::config::param_f64;
use crate::risk::{hold_cap_ms, intent_is_banned, per_venue_notional, single_trade_loss_usd};
use crate::sim::json_f64;
use crate::timeutil::{day_key, HOUR_MS};
use crate::types::{BookView, FundingView, Intent, PositionView, StrategyContext, VenueSettlement};
use crate::venues::clock::{edge_from_projected, project_settlement};
use serde_json::{json, Value};
use std::collections::BTreeMap;

impl CrossHost {
    fn params(&self) -> serde_json::Map<String, Value> {
        self.cfg.params(&self.strategy_name)
    }

    fn px(prices: &BTreeMap<String, f64>, venue: &str) -> Option<f64> {
        prices.get(venue).copied()
    }

    fn mtm(leg: &XLeg, px: f64) -> f64 {
        if leg.side == "long" {
            (px - leg.entry_px) * leg.size
        } else {
            (leg.entry_px - px) * leg.size
        }
    }

    fn mark(&self, prices: &BTreeMap<String, f64>) -> f64 {
        let mut unreal = 0.0;
        for leg in &self.book.positions {
            if let Some(px) = Self::px(prices, &leg.venue) {
                unreal += Self::mtm(leg, px);
            }
        }
        self.book.cash + unreal
    }

    fn note(&mut self, ts: i64, prices: &BTreeMap<String, f64>) {
        let eq = self.mark(prices);
        if eq > self.peak {
            self.peak = eq;
        }
        if self.peak != 0.0 {
            self.max_dd = self.max_dd.max((self.peak - eq) / self.peak);
        }
        self.risk.roll_day(&day_key(ts), eq);
        let _ = self.risk.observe_equity(eq);
        self.equity_curve.push((ts, eq));
    }

    fn close(&mut self, legs: &[XLeg], prices: &BTreeMap<String, f64>, ts: i64, reason: &str) {
        let Some(first) = legs.first() else {
            return;
        };
        let mut price_pnl = 0.0;
        for leg in legs {
            if let Some(px) = Self::px(prices, &leg.venue) {
                price_pnl += Self::mtm(leg, px);
            }
        }
        self.book.cash += price_pnl;
        let fees = legs.iter().map(|l| l.fees).sum::<f64>();
        let funding = legs.iter().map(|l| l.funding).sum::<f64>();
        let pnl = fees + funding + price_pnl;
        let mut venues: Vec<String> = legs.iter().map(|l| l.venue.clone()).collect();
        venues.sort();
        venues.dedup();
        self.book.trades.push(json!({
            "trade_id": first.trade_id,
            "coin": self.coin,
            "opened_ms": legs.iter().map(|l| l.opened_ms).min().unwrap_or(ts),
            "closed_ms": ts,
            "reason": reason,
            "fees": fees,
            "funding": funding,
            "price_pnl": price_pnl,
            "pnl": pnl,
            "clears_all_in_cost": pnl > 0.0,
            "venues": venues,
        }));
        let ids: Vec<String> = legs
            .iter()
            .map(|l| format!("{}:{}", l.trade_id, l.venue))
            .collect();
        self.book
            .positions
            .retain(|p| !ids.contains(&format!("{}:{}", p.trade_id, p.venue)));
    }

    fn enforce(&mut self, ts: i64, prices: &BTreeMap<String, f64>) {
        let limit = -single_trade_loss_usd(&self.cfg);
        let groups = self.book.positions.clone();
        if !groups.is_empty() {
            let mut mtm = 0.0;
            let mut missing = false;
            for leg in &groups {
                match Self::px(prices, &leg.venue) {
                    Some(px) => mtm += Self::mtm(leg, px),
                    None => {
                        missing = true;
                        break;
                    }
                }
            }
            if !missing {
                let pnl = mtm
                    + groups.iter().map(|l| l.funding).sum::<f64>()
                    + groups.iter().map(|l| l.fees).sum::<f64>();
                if pnl <= limit {
                    self.close(&groups, prices, ts, "single_trade_loss");
                }
            }
        }
        if let Some(cap) = hold_cap_ms(&self.strategy_name, &self.cfg) {
            let groups = self.book.positions.clone();
            if !groups.is_empty() {
                let opened = groups.iter().map(|l| l.opened_ms).min().unwrap_or(ts);
                if ts - opened >= cap {
                    self.close(&groups, prices, ts, "hard_hold_cap");
                }
            }
        }
        let eq = self.mark(prices);
        self.risk.roll_day(&day_key(ts), eq);
        let triggered = self.risk.observe_equity(eq);
        if self.risk.hard_circuit && !self.book.positions.is_empty() && !triggered.is_empty() {
            let groups = self.book.positions.clone();
            self.close(&groups, prices, ts, "hard_circuit");
        }
    }

    fn apply_funding(&mut self, prev: i64, ts: i64, prices: &BTreeMap<String, f64>) {
        let funding = self.pack.get("funding").cloned().unwrap_or(Value::Null);
        let Some(obj) = funding.as_object() else {
            return;
        };
        let mut cash_delta = 0.0;
        for (venue, events) in obj {
            let Some(rows) = events.as_array() else {
                continue;
            };
            for row in rows {
                let Some(arr) = row.as_array() else {
                    continue;
                };
                if arr.len() < 2 {
                    continue;
                }
                let event_ts = arr[0].as_i64().unwrap_or(0);
                let rate = json_f64(&arr[1]).unwrap_or(0.0);
                if !(prev < event_ts && event_ts <= ts) {
                    continue;
                }
                for leg in &mut self.book.positions {
                    if &leg.venue != venue {
                        continue;
                    }
                    let px = Self::px(prices, venue).unwrap_or(leg.entry_px);
                    let mut amt = leg.size * px * rate;
                    if leg.side == "long" {
                        amt = -amt;
                    }
                    leg.funding += amt;
                    cash_delta += amt;
                }
            }
        }
        self.book.cash += cash_delta;
    }

    fn apply(
        &mut self,
        intents: &[Intent],
        prices: &BTreeMap<String, f64>,
        volumes: &BTreeMap<String, Option<f64>>,
        ts: i64,
        allow_open: bool,
    ) {
        if intents.is_empty() {
            return;
        }
        if intents.iter().any(|i| intent_is_banned(&self.cfg, i)) {
            self.skipped.push(json!({"ts": ts, "reason": "blacklist"}));
            return;
        }
        let existing: Vec<XLeg> = self
            .book
            .positions
            .iter()
            .filter(|p| p.coin == self.coin)
            .cloned()
            .collect();
        let closing = !existing.is_empty()
            && intents.len() >= 2
            && existing.iter().all(|leg| {
                intents
                    .iter()
                    .find(|i| i.venue == leg.venue)
                    .is_some_and(|intent| {
                        (leg.side == "long" && intent.side == "sell")
                            || (leg.side == "short" && intent.side == "buy")
                    })
            });
        if let Some(first) = intents.first().filter(|_| closing) {
            self.close(&existing, prices, ts, &first.reason);
            return;
        }
        if !existing.is_empty() {
            self.skipped
                .push(json!({"ts": ts, "reason": "already_in_position"}));
            return;
        }
        if !allow_open {
            self.skipped
                .push(json!({"ts": ts, "reason": "no_next_bar"}));
            return;
        }
        let (ok_open, why) = self.risk.can_open();
        if !ok_open {
            self.skipped.push(json!({"ts": ts, "reason": why}));
            return;
        }
        let left_i = intents.iter().find(|i| i.venue == self.left);
        let right_i = intents.iter().find(|i| i.venue == self.right);
        let (Some(left_i), Some(right_i)) = (left_i, right_i) else {
            self.skipped.push(json!({"ts": ts, "reason": "not_a_pair"}));
            return;
        };
        let (Some(left_px), Some(right_px)) =
            (Self::px(prices, &self.left), Self::px(prices, &self.right))
        else {
            self.skipped
                .push(json!({"ts": ts, "reason": "missing_price"}));
            return;
        };
        let cap = per_venue_notional(&self.cfg, Some(&self.params())).unwrap_or(0.0);
        let size = left_i.size.min(right_i.size);
        if size * left_px > cap * 1.02 || size * right_px > cap * 1.02 {
            self.skipped
                .push(json!({"ts": ts, "reason": "leverage_cap"}));
            return;
        }
        let lv = volumes.get(&self.left).copied().flatten();
        let rv = volumes.get(&self.right).copied().flatten();
        if lv.is_none_or(|v| v + 1e-9 < cap) || rv.is_none_or(|v| v + 1e-9 < cap) {
            self.skipped.push(
                json!({"ts": ts, "reason": "hour_volume_below_notional", "left": lv, "right": rv}),
            );
            return;
        }
        let mid = (left_px + right_px) / 2.0;
        let all_in = self
            .cost
            .get("all_in_cost_bps")
            .and_then(json_f64)
            .unwrap_or(0.0);
        let fee = size * mid * all_in / 10000.0;
        self.book.cash -= fee;
        let tid = self.book.new_id();
        let reason = left_i.reason.clone();
        self.book.positions.push(XLeg {
            venue: self.left.clone(),
            symbol: left_i.symbol.clone(),
            coin: self.coin.clone(),
            side: if left_i.side == "buy" {
                "long"
            } else {
                "short"
            }
            .into(),
            size,
            entry_px: left_px,
            opened_ms: ts,
            trade_id: tid.clone(),
            fees: -fee,
            funding: 0.0,
        });
        self.book.positions.push(XLeg {
            venue: self.right.clone(),
            symbol: right_i.symbol.clone(),
            coin: self.coin.clone(),
            side: if right_i.side == "buy" {
                "long"
            } else {
                "short"
            }
            .into(),
            size,
            entry_px: right_px,
            opened_ms: ts,
            trade_id: tid,
            fees: 0.0,
            funding: 0.0,
        });
        let _ = reason;
    }

    fn settlements(&self, ts: i64) -> Vec<VenueSettlement> {
        let mut out = Vec::new();
        for venue in [&self.left, &self.right] {
            let events = event_list(self.pack.get("funding").and_then(|f| f.get(venue.as_str())));
            let interval = self
                .pack
                .get("intervals")
                .and_then(|v| v.get(venue.as_str()))
                .and_then(json_f64);
            let source = self
                .pack
                .get("interval_sources")
                .and_then(|v| v.get(venue.as_str()))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let (rate, nxt) = project_settlement(&events, ts, interval);
            out.push(VenueSettlement {
                venue: venue.clone(),
                rate,
                next_ms: nxt,
                interval_hours: interval,
                interval_source: source,
            });
        }
        out
    }

    fn observe(
        &mut self,
        ts: i64,
        prices: &BTreeMap<String, f64>,
        settlements: &[VenueSettlement],
    ) {
        let left_px = Self::px(prices, &self.left).unwrap_or(0.0);
        let right_px = Self::px(prices, &self.right).unwrap_or(0.0);
        let mid = (left_px + right_px) / 2.0;
        let spread = if mid == 0.0 {
            0.0
        } else {
            (left_px - right_px) / mid * 10000.0
        };
        self.max_abs_spread = self.max_abs_spread.max(spread.abs());
        let hurdle = self
            .cost
            .get("entry_hurdle_bps")
            .and_then(json_f64)
            .unwrap_or(0.0);
        if spread.abs() + 1e-12 >= hurdle {
            self.hours_ge_hurdle += 1;
        }
        let left = settlements.iter().find(|s| s.venue == self.left);
        let right = settlements.iter().find(|s| s.venue == self.right);
        let hold = (param_f64(&self.params(), "planned_hold_hours")
            .unwrap_or(24.0)
            .min(24.0)
            * HOUR_MS as f64) as i64;
        let edge = edge_from_projected(
            ts,
            hold,
            left.and_then(|s| s.rate),
            left.and_then(|s| s.next_ms),
            left.and_then(|s| s.interval_hours),
            right.and_then(|s| s.rate),
            right.and_then(|s| s.next_ms),
            right.and_then(|s| s.interval_hours),
        );
        if left.is_some_and(|s| s.rate.is_some()) && right.is_some_and(|s| s.rate.is_some()) {
            self.max_known_edge = self.max_known_edge.max(edge.best_bps);
        }
    }

    fn context(
        &self,
        ts: i64,
        prices: &BTreeMap<String, f64>,
        settlements: Vec<VenueSettlement>,
    ) -> StrategyContext {
        let books = vec![
            BookView::candle(
                &self.left,
                self.pack["left_symbol"].as_str().unwrap_or(""),
                &self.coin,
                Self::px(prices, &self.left).unwrap_or(0.0),
                ts,
            ),
            BookView::candle(
                &self.right,
                self.pack["right_symbol"].as_str().unwrap_or(""),
                &self.coin,
                Self::px(prices, &self.right).unwrap_or(0.0),
                ts,
            ),
        ];
        let positions = self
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
                tag: "hedge".into(),
            })
            .collect();
        StrategyContext {
            now_ms: ts,
            equity: self.mark(prices),
            positions,
            books,
            funding: vec![FundingView {
                coin: self.coin.clone(),
                settlements,
                ..FundingView::default()
            }],
            fx: None,
        }
    }

    pub(super) fn run(&mut self) {
        let bars = self
            .pack
            .get("bars")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let start_ts = bars
            .first()
            .and_then(|b| b.get("ts"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        self.strategy
            .on_start(&StrategyContext::empty(start_ts, self.cfg.capital_usd));
        let mut pending: Vec<Intent> = Vec::new();
        let mut prev = if bars.is_empty() { 0 } else { start_ts - 1 };
        let mut last_ctx = None;
        for bar in &bars {
            let ts = bar.get("ts").and_then(|v| v.as_i64()).unwrap_or(0);
            let mut prices = BTreeMap::new();
            prices.insert(self.left.clone(), json_f64(&bar["left"]).unwrap_or(0.0));
            prices.insert(self.right.clone(), json_f64(&bar["right"]).unwrap_or(0.0));
            let mut volumes = BTreeMap::new();
            volumes.insert(
                self.left.clone(),
                json_f64(bar.get("left_volume_usd").unwrap_or(&Value::Null)),
            );
            volumes.insert(
                self.right.clone(),
                json_f64(bar.get("right_volume_usd").unwrap_or(&Value::Null)),
            );
            if !pending.is_empty() && !self.risk.hard_circuit {
                let opening = self.book.positions.is_empty();
                if opening {
                    self.signals += 1;
                }
                let batch = std::mem::take(&mut pending);
                self.apply(&batch, &prices, &volumes, ts, true);
            }
            self.apply_funding(prev, ts, &prices);
            self.enforce(ts, &prices);
            let settlements = self.settlements(ts);
            self.observe(ts, &prices, &settlements);
            if !self.risk.hard_circuit {
                let ctx = self.context(ts, &prices, settlements);
                last_ctx = Some(ctx.clone());
                pending = self.strategy.on_bar(&ctx);
            }
            self.enforce(ts, &prices);
            self.note(ts, &prices);
            prev = ts;
        }
        if !pending.is_empty() && self.book.positions.is_empty() {
            self.signals += 1;
            self.skipped
                .push(json!({"ts": prev, "reason": "no_next_bar"}));
        }
        if let Some(ctx) = last_ctx {
            if !self.book.positions.is_empty() && !self.risk.hard_circuit {
                let stop = self.strategy.on_stop(&ctx);
                if let Some(last) = bars.last() {
                    let mut prices = BTreeMap::new();
                    prices.insert(self.left.clone(), json_f64(&last["left"]).unwrap_or(0.0));
                    prices.insert(self.right.clone(), json_f64(&last["right"]).unwrap_or(0.0));
                    let ts = last.get("ts").and_then(|v| v.as_i64()).unwrap_or(prev);
                    self.apply(&stop, &prices, &BTreeMap::new(), ts, false);
                    self.note(ts, &prices);
                }
            }
        }
    }
}
