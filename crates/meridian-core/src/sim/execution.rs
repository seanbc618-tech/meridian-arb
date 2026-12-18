use serde_json::json;
use std::collections::BTreeMap;

use super::{leg_mtm, BacktestHost, Leg};
use crate::config::Config;
use crate::risk::{intent_is_banned, per_venue_notional, round_trip_hurdle_bps};
use crate::types::Intent;

impl BacktestHost {
    fn directional_fee(&self, venue: &str, notional: f64) -> f64 {
        let taker = if venue == "okx" {
            self.cfg.fees.okx_taker_bps
        } else {
            self.cfg.fees.hl_taker_bps
        };
        let slip = self.cfg.fees.min_slip_bps_per_leg;
        notional.abs() * (taker + slip) / 10000.0
    }

    pub(super) fn close_legs(
        &mut self,
        legs: &[Leg],
        prices: &BTreeMap<(String, String), f64>,
        ts: i64,
        reason: &str,
        charge_directional_fee: bool,
    ) {
        let Some(first) = legs.first() else {
            return;
        };
        let mut price_pnl = 0.0;
        let mut close_fee = 0.0;
        for leg in legs {
            if let Some(px) = prices.get(&(leg.venue.clone(), leg.coin.clone())) {
                price_pnl += leg_mtm(leg, *px);
                if charge_directional_fee && leg.tag != "hedge" {
                    close_fee += self.directional_fee(&leg.venue, leg.size * px);
                }
            }
        }
        self.book.cash += price_pnl - close_fee;
        let fees = legs.iter().map(|l| l.fees).sum::<f64>() - close_fee;
        let funding = legs.iter().map(|l| l.funding).sum::<f64>();
        let opened = legs.iter().map(|l| l.opened_ms).min().unwrap_or(ts);
        let mut venues: Vec<String> = legs.iter().map(|l| l.venue.clone()).collect();
        venues.sort();
        venues.dedup();
        self.book.trades.push(json!({
            "trade_id": first.trade_id,
            "coin": first.coin,
            "tag": first.tag,
            "opened_ms": opened,
            "closed_ms": ts,
            "reason": reason,
            "fees": fees,
            "funding": funding,
            "price_pnl": price_pnl,
            "pnl": fees + funding + price_pnl,
            "venues": venues,
        }));
        let drop: Vec<u64> = legs.iter().map(|l| l.id).collect();
        self.book.positions.retain(|p| !drop.contains(&p.id));
        self.book.events.push(
            json!({"ts": ts, "type": "close", "reason": reason, "pnl": fees + funding + price_pnl}),
        );
    }

    fn notional_cap(&self) -> f64 {
        per_venue_notional(&self.cfg, Some(&self.params())).unwrap_or(0.0)
    }

    pub(super) fn apply_intents(
        &mut self,
        intents: &[Intent],
        prices: &BTreeMap<(String, String), f64>,
        ts: i64,
    ) {
        let mut order = Vec::new();
        let mut grouped: BTreeMap<String, Vec<Intent>> = BTreeMap::new();
        for intent in intents {
            if intent.size <= 0.0 {
                continue;
            }
            if intent_is_banned(&self.cfg, intent) {
                self.skipped
                    .push(json!({"ts": ts, "reason": "blacklist", "symbol": intent.symbol}));
                continue;
            }
            let coin = coin_of(&self.cfg, intent);
            if !grouped.contains_key(&coin) {
                order.push(coin.clone());
            }
            grouped.entry(coin).or_default().push(intent.clone());
        }
        for coin in order {
            if let Some(batch) = grouped.remove(&coin) {
                self.apply_coin(&coin, &batch, prices, ts);
            }
        }
    }

    fn apply_coin(
        &mut self,
        coin: &str,
        batch: &[Intent],
        prices: &BTreeMap<(String, String), f64>,
        ts: i64,
    ) {
        let mut okx = None;
        let mut hl = None;
        let mut singles = Vec::new();
        for intent in batch {
            if intent.venue == "okx" && okx.is_none() {
                okx = Some(intent.clone());
            } else if intent.venue == "hl" && hl.is_none() {
                hl = Some(intent.clone());
            } else {
                singles.push(intent.clone());
            }
        }
        if let (Some(o), Some(h)) = (okx, hl) {
            self.apply_hedge(coin, &o, &h, prices, ts);
            return;
        }
        let all: Vec<Intent> = batch.to_vec();
        for intent in all {
            self.apply_single(coin, &intent, prices, ts);
        }
        let _ = singles;
    }

    fn exposure(&self, venue: &str, coin: &str) -> f64 {
        self.book
            .positions
            .iter()
            .filter(|l| l.venue == venue && l.coin == coin)
            .map(|l| (l.size * l.entry_px).abs())
            .sum()
    }

    fn apply_hedge(
        &mut self,
        coin: &str,
        okx_i: &Intent,
        hl_i: &Intent,
        prices: &BTreeMap<(String, String), f64>,
        ts: i64,
    ) {
        let (Some(okx_px), Some(hl_px)) = (
            prices.get(&("okx".into(), coin.into())).copied(),
            prices.get(&("hl".into(), coin.into())).copied(),
        ) else {
            self.skipped
                .push(json!({"ts": ts, "reason": "missing_price", "coin": coin}));
            return;
        };
        let existing: Vec<Leg> = self
            .book
            .positions
            .iter()
            .filter(|p| p.coin == coin && p.tag == "hedge")
            .cloned()
            .collect();
        if !existing.is_empty() {
            let closing = existing.iter().all(|leg| {
                let want = if leg.venue == "okx" {
                    &okx_i.side
                } else {
                    &hl_i.side
                };
                (leg.side == "long" && want == "sell") || (leg.side == "short" && want == "buy")
            });
            if closing {
                self.close_legs(&existing, prices, ts, &okx_i.reason, false);
                return;
            }
            self.skipped
                .push(json!({"ts": ts, "reason": "already_in_position", "coin": coin}));
            return;
        }
        let (ok_open, why) = self.risk.can_open();
        if !ok_open {
            self.skipped
                .push(json!({"ts": ts, "reason": why, "coin": coin}));
            return;
        }
        let size = okx_i.size.min(hl_i.size);
        let cap = self.notional_cap();
        if size * okx_px > cap * 1.02 || size * hl_px > cap * 1.02 {
            self.skipped
                .push(json!({"ts": ts, "reason": "leverage_cap", "coin": coin}));
            return;
        }
        let hurdle = round_trip_hurdle_bps(&self.cfg, Some(&self.params())).unwrap_or(27.0);
        let fee = size * okx_px * hurdle / 10000.0;
        self.book.cash -= fee;
        let tid = self.book.new_id();
        let okx_side = if okx_i.side == "buy" { "long" } else { "short" };
        let hl_side = if hl_i.side == "buy" { "long" } else { "short" };
        let id1 = self.book.new_leg_id();
        let id2 = self.book.new_leg_id();
        self.book.positions.push(Leg {
            id: id1,
            venue: "okx".into(),
            symbol: okx_i.symbol.clone(),
            coin: coin.into(),
            side: okx_side.into(),
            size,
            entry_px: okx_px,
            opened_ms: ts,
            trade_id: tid.clone(),
            fees: -fee,
            funding: 0.0,
            tag: "hedge".into(),
        });
        self.book.positions.push(Leg {
            id: id2,
            venue: "hl".into(),
            symbol: hl_i.symbol.clone(),
            coin: coin.into(),
            side: hl_side.into(),
            size,
            entry_px: hl_px,
            opened_ms: ts,
            trade_id: tid,
            fees: 0.0,
            funding: 0.0,
            tag: "hedge".into(),
        });
        self.book.events.push(
            json!({"ts": ts, "type": "open", "coin": coin, "reason": okx_i.reason, "fee": fee}),
        );
    }

    fn apply_single(
        &mut self,
        coin: &str,
        intent: &Intent,
        prices: &BTreeMap<(String, String), f64>,
        ts: i64,
    ) {
        let Some(px) = prices.get(&(intent.venue.clone(), coin.into())).copied() else {
            self.skipped
                .push(json!({"ts": ts, "reason": "missing_price", "coin": coin}));
            return;
        };
        let reducing: Vec<Leg> = self
            .book
            .positions
            .iter()
            .filter(|p| {
                p.venue == intent.venue
                    && p.coin == coin
                    && ((p.side == "long" && intent.side == "sell")
                        || (p.side == "short" && intent.side == "buy"))
            })
            .cloned()
            .collect();
        if !reducing.is_empty() {
            self.reduce(&reducing, intent, prices, ts);
            return;
        }
        let (ok_open, why) = self.risk.can_open();
        if !ok_open {
            self.skipped
                .push(json!({"ts": ts, "reason": why, "coin": coin, "venue": intent.venue}));
            return;
        }
        let cap = self.notional_cap();
        if self.exposure(&intent.venue, coin) + intent.size * px > cap * 1.02 {
            self.skipped.push(
                json!({"ts": ts, "reason": "leverage_cap", "coin": coin, "venue": intent.venue}),
            );
            return;
        }
        let fee = self.directional_fee(&intent.venue, intent.size * px);
        self.book.cash -= fee;
        let same_id = self
            .book
            .positions
            .iter()
            .find(|p| p.venue == intent.venue && p.coin == coin)
            .map(|p| p.trade_id.clone());
        let tid = same_id.unwrap_or_else(|| self.book.new_id());
        let side = if intent.side == "buy" {
            "long"
        } else {
            "short"
        };
        let id = self.book.new_leg_id();
        self.book.positions.push(Leg {
            id,
            venue: intent.venue.clone(),
            symbol: intent.symbol.clone(),
            coin: coin.into(),
            side: side.into(),
            size: intent.size,
            entry_px: px,
            opened_ms: ts,
            trade_id: tid,
            fees: -fee,
            funding: 0.0,
            tag: "directional".into(),
        });
        self.book.events.push(
            json!({"ts": ts, "type": "open", "coin": coin, "reason": intent.reason, "fee": fee}),
        );
    }

    fn reduce(
        &mut self,
        legs: &[Leg],
        intent: &Intent,
        prices: &BTreeMap<(String, String), f64>,
        ts: i64,
    ) {
        let mut left = intent.size;
        for leg in legs {
            if left <= 1e-12 {
                break;
            }
            let Some(current) = self.book.positions.iter().find(|p| p.id == leg.id).cloned() else {
                continue;
            };
            let take = current.size.min(left);
            let mut part = current.clone();
            part.id = self.book.new_leg_id();
            part.size = take;
            part.fees = if current.size != 0.0 {
                current.fees * (take / current.size)
            } else {
                0.0
            };
            part.funding = if current.size != 0.0 {
                current.funding * (take / current.size)
            } else {
                0.0
            };
            if let Some(orig) = self.book.positions.iter_mut().find(|p| p.id == leg.id) {
                orig.size -= take;
                orig.fees -= part.fees;
                orig.funding -= part.funding;
                if orig.size <= 1e-12 {
                    let id = orig.id;
                    self.book.positions.retain(|p| p.id != id);
                }
            }
            left -= take;
            self.close_legs(
                std::slice::from_ref(&part),
                prices,
                ts,
                &intent.reason,
                true,
            );
        }
    }
}

fn coin_of(cfg: &Config, intent: &Intent) -> String {
    for (coin, spec) in &cfg.specs {
        if intent.venue == "okx" && spec.okx_inst_id == intent.symbol {
            return coin.clone();
        }
        if intent.venue == "hl" && spec.hl_coin == intent.symbol {
            return coin.clone();
        }
    }
    intent
        .symbol
        .split('-')
        .next()
        .unwrap_or(&intent.symbol)
        .to_string()
}
