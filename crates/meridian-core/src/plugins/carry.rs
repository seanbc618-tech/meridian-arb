use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

use super::mid_spread_bps;
use crate::config::{param_f64, venue_symbol, Config};
use crate::funding::{carry_decision, known_edge_bps, snap_okx_interval_hours};
use crate::risk::{
    per_venue_notional, round_trip_hurdle_bps, LOCKED_HARD_HOLD_H, LOCKED_MAX_HOLD_H,
};
use crate::strategy::Strategy;
use crate::timeutil::{DAY_MS, HOUR_MS};
use crate::types::{book_for, coins_in, funding_for, hedge_position, Intent, StrategyContext};

fn price_two(ctx: &StrategyContext, coin: &str) -> Option<f64> {
    let mut vals = Vec::new();
    for venue in ["okx", "hl"] {
        if let Some(book) = book_for(ctx, venue, coin) {
            if let (Some(b), Some(a)) = (book.bid, book.ask) {
                vals.push((b + a) / 2.0);
            } else if let Some(b) = book.bid {
                vals.push(b);
            }
        }
    }
    if vals.is_empty() {
        None
    } else {
        Some(vals.iter().sum::<f64>() / vals.len() as f64)
    }
}

struct CarryState {
    cfg: Config,
    name: &'static str,
    params: Map<String, Value>,
    hurdle_bps: f64,
    opened: BTreeMap<String, i64>,
    dir: BTreeMap<String, String>,
    diagnostics: Value,
    planned_hold_h: f64,
    hard_hold_h: f64,
    review_days: f64,
    patient: bool,
}

impl CarryState {
    fn decision(&self, ctx: &StrategyContext, coin: &str) -> Result<Value> {
        let fund = funding_for(ctx, coin);
        let interval = fund.and_then(|f| {
            snap_okx_interval_hours(f.okx_interval_hours.filter(|hours| hours.is_finite()))
        });
        let edge = known_edge_bps(
            ctx.now_ms,
            self.hold_ms(),
            fund.and_then(|f| f.okx_rate),
            fund.and_then(|f| f.okx_funding_time_ms),
            interval,
            fund.and_then(|f| f.hl_hourly),
            fund.and_then(|f| f.hl_funding_time_ms),
        );
        let decided = carry_decision(edge, &self.cfg, Some(&self.params))?;
        Ok(json!({
            "direction": decided.edge.direction,
            "best_bps": decided.edge.best_bps,
            "enter": decided.enter,
            "hurdle_bps": decided.hurdle_bps,
            "taker_round_trip_bps": decided.taker_round_trip_bps,
            "slip_buffer_bps": decided.slip_buffer_bps,
            "scored_okx": decided.edge.scored_okx,
            "scored_hl": decided.edge.scored_hl,
            "hl_hourly_times_8_used": false,
            "okx_interval_source": fund.map(|f| f.okx_interval_source.clone()).unwrap_or_default(),
        }))
    }

    fn hold_ms(&self) -> i64 {
        if self.patient {
            (self.review_days * DAY_MS as f64) as i64
        } else {
            (self.planned_hold_h * HOUR_MS as f64) as i64
        }
    }

    fn open_legs(&self, coin: &str, direction: &str, size: f64, reason: &str) -> Vec<Intent> {
        let Ok(okx_s) = venue_symbol(&self.cfg, coin, "okx") else {
            return Vec::new();
        };
        let Ok(hl_s) = venue_symbol(&self.cfg, coin, "hl") else {
            return Vec::new();
        };
        let (o, h) = if direction == "losh" {
            ("buy", "sell")
        } else {
            ("sell", "buy")
        };
        vec![
            Intent::market("okx", okx_s, o, size, reason),
            Intent::market("hl", hl_s, h, size, reason),
        ]
    }

    fn close_legs(&mut self, coin: &str, direction: &str, size: f64, reason: &str) -> Vec<Intent> {
        self.opened.remove(coin);
        self.dir.remove(coin);
        let Ok(okx_s) = venue_symbol(&self.cfg, coin, "okx") else {
            return Vec::new();
        };
        let Ok(hl_s) = venue_symbol(&self.cfg, coin, "hl") else {
            return Vec::new();
        };
        let (o, h) = if direction == "losh" {
            ("sell", "buy")
        } else {
            ("buy", "sell")
        };
        vec![
            Intent::market("okx", okx_s, o, size, reason),
            Intent::market("hl", hl_s, h, size, reason),
        ]
    }
}

pub struct FundingCarry {
    state: CarryState,
}
pub struct PatientFundingCarry {
    state: CarryState,
}

fn new_carry(cfg: &Config, name: &'static str, patient: bool) -> Result<CarryState> {
    crate::risk::assert_shared_caps(cfg)?;
    let params = cfg.params(name);
    let hurdle_bps = round_trip_hurdle_bps(cfg, Some(&params))?;
    let mut state = CarryState {
        cfg: cfg.clone(),
        name,
        params,
        hurdle_bps,
        opened: BTreeMap::new(),
        dir: BTreeMap::new(),
        diagnostics: json!({"coins": [], "hl_hourly_times_8_used": false}),
        planned_hold_h: 24.0,
        hard_hold_h: cfg.risk.hard_hold_hours.min(LOCKED_HARD_HOLD_H),
        review_days: 30.0,
        patient,
    };
    if patient {
        let requested = param_f64(&state.params, "review_days").unwrap_or(30.0);
        if requested <= 0.0 {
            bail!("review_days must be positive");
        }
        state.review_days = requested.min(30.0);
    } else {
        let requested =
            param_f64(&state.params, "planned_hold_hours").unwrap_or(cfg.risk.max_hold_hours);
        state.planned_hold_h = requested.min(cfg.risk.max_hold_hours.min(LOCKED_MAX_HOLD_H));
        state.hard_hold_h = cfg.risk.hard_hold_hours.min(LOCKED_HARD_HOLD_H);
    }
    let _ = state.hurdle_bps;
    Ok(state)
}

fn carry_on_bar(state: &mut CarryState, ctx: &StrategyContext) -> Vec<Intent> {
    let mut intents = Vec::new();
    let mut diags = Vec::new();
    for coin in coins_in(ctx) {
        let decision = state
            .decision(ctx, &coin)
            .unwrap_or_else(|e| json!({"enter": false, "error": e.to_string()}));
        let mut row = decision.clone();
        if let Some(obj) = row.as_object_mut() {
            obj.insert("coin".into(), Value::String(coin.clone()));
        }
        diags.push(row);
        if let Some((direction, size, opened)) = hedge_position(ctx, &coin) {
            let opened_ms = state
                .opened
                .get(&coin)
                .copied()
                .unwrap_or_else(|| opened.unwrap_or(ctx.now_ms));
            state.opened.insert(coin.clone(), opened_ms);
            state.dir.insert(coin.clone(), direction.clone());
            let due = if state.patient {
                ctx.now_ms.saturating_sub(opened_ms) >= (state.review_days * DAY_MS as f64) as i64
            } else {
                let age_h = (ctx.now_ms.saturating_sub(opened_ms)) as f64 / HOUR_MS as f64;
                age_h >= state.planned_hold_h || age_h >= state.hard_hold_h
            };
            if !due {
                continue;
            }
            if state.patient {
                let enter = decision
                    .get("enter")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let favored = decision
                    .get("direction")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if enter && favored == direction {
                    state.opened.insert(coin.clone(), ctx.now_ms);
                    continue;
                }
                if enter && (favored == "losh" || favored == "lhso") && favored != direction {
                    let mut close = state.close_legs(
                        &coin,
                        &direction,
                        size,
                        &format!("{}:flip_close", state.name),
                    );
                    let px = price_two(ctx, &coin).unwrap_or(0.0);
                    let new_size = if px > 0.0 {
                        per_venue_notional(&state.cfg, Some(&state.params)).unwrap_or(0.0) / px
                    } else {
                        size
                    };
                    state.opened.insert(coin.clone(), ctx.now_ms);
                    state.dir.insert(coin.clone(), favored.into());
                    close.extend(state.open_legs(
                        &coin,
                        favored,
                        new_size,
                        &format!("{}:flip_open", state.name),
                    ));
                    intents.extend(close);
                    continue;
                }
                intents.extend(state.close_legs(
                    &coin,
                    &direction,
                    size,
                    &format!("{}:review_flat", state.name),
                ));
            } else {
                let age_h = (ctx
                    .now_ms
                    .saturating_sub(*state.opened.get(&coin).unwrap_or(&ctx.now_ms)))
                    as f64
                    / HOUR_MS as f64;
                let reason = if age_h >= state.hard_hold_h {
                    "hard_hold_cap"
                } else {
                    "max_hold"
                };
                intents.extend(state.close_legs(
                    &coin,
                    &direction,
                    size,
                    &format!("{}:{reason}", state.name),
                ));
            }
        } else if decision
            .get("enter")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let Some(px) = price_two(ctx, &coin).filter(|p| *p > 0.0) else {
                continue;
            };
            let direction = decision
                .get("direction")
                .and_then(|v| v.as_str())
                .unwrap_or("losh")
                .to_string();
            let size = per_venue_notional(&state.cfg, Some(&state.params)).unwrap_or(0.0) / px;
            state.opened.insert(coin.clone(), ctx.now_ms);
            state.dir.insert(coin.clone(), direction.clone());
            intents.extend(state.open_legs(
                &coin,
                &direction,
                size,
                &format!("{}:{direction}", state.name),
            ));
        }
    }
    state.diagnostics = json!({"coins": diags, "hl_hourly_times_8_used": false});
    intents
}

fn carry_on_stop(state: &mut CarryState, ctx: &StrategyContext) -> Vec<Intent> {
    let mut out = Vec::new();
    for coin in coins_in(ctx) {
        if let Some((direction, size, _)) = hedge_position(ctx, &coin) {
            out.extend(state.close_legs(&coin, &direction, size, &format!("{}:stop", state.name)));
        }
    }
    out
}

impl FundingCarry {
    pub const SUMMARY: &'static str = "Funding-first hedge. Enters only when the next OKX settlement plus the next HL hour, and only those, cover four-leg taker plus the slip buffer. 24h hold, 48h hard cap. Does not treat HL hourly x 8 as income.";
    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            state: new_carry(cfg, "funding_carry", false)?,
        })
    }
}
impl PatientFundingCarry {
    pub const SUMMARY: &'static str = "Delta-neutral funding carry with a 30-day review/flip clock. Same settlement scoring as funding_carry (one OKX settlement, one HL hour, no HL x 8). Does not use the 24h/48h hold. Shared 2x/3x, 5%/8%/4%, and 0.8% MTM still apply.";
    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            state: new_carry(cfg, "patient_funding_carry", true)?,
        })
    }
}

macro_rules! impl_carry {
    ($ty:ty, $name:expr) => {
        impl Strategy for $ty {
            fn name(&self) -> &'static str { $name }
            fn summary(&self) -> &'static str { Self::SUMMARY }
            fn on_start(&mut self, _ctx: &StrategyContext) {
                self.state.opened.clear();
                self.state.dir.clear();
                self.state.diagnostics = json!({"coins": [], "hl_hourly_times_8_used": false});
            }
            fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> { carry_on_bar(&mut self.state, ctx) }
            fn on_stop(&mut self, ctx: &StrategyContext) -> Vec<Intent> { carry_on_stop(&mut self.state, ctx) }
            fn hold_ms(&self) -> Option<i64> { Some(self.state.hold_ms()) }
            fn diagnostics(&self) -> Option<Value> { Some(self.state.diagnostics.clone()) }
        }
    };
}
impl_carry!(FundingCarry, "funding_carry");
impl_carry!(PatientFundingCarry, "patient_funding_carry");

pub struct OverlapCarryScreen {
    cfg: Config,
    params: Map<String, Value>,
    diagnostics: Value,
    best_abs_spread: f64,
    bars_spread_40: i64,
    bars_funding_27: i64,
}

impl OverlapCarryScreen {
    pub const SUMMARY: &'static str = "Screen only for funding plugins. No orders. Overlap spread flag stays 40 bps. Funding flag is the 27 bps next-settlement hurdle. Blacklist unchanged.";
    pub fn new(cfg: &Config) -> Self {
        Self {
            params: cfg.params("overlap_carry_screen"),
            cfg: cfg.clone(),
            diagnostics: json!({"coins": [], "orders": false}),
            best_abs_spread: 0.0,
            bars_spread_40: 0,
            bars_funding_27: 0,
        }
    }
}

impl Strategy for OverlapCarryScreen {
    fn name(&self) -> &'static str {
        "overlap_carry_screen"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn on_start(&mut self, _ctx: &StrategyContext) {}
    fn on_stop(&mut self, _ctx: &StrategyContext) -> Vec<Intent> {
        Vec::new()
    }
    fn diagnostics(&self) -> Option<Value> {
        Some(self.diagnostics.clone())
    }
    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let mut rows = Vec::new();
        for coin in coins_in(ctx) {
            let spread = match (book_for(ctx, "okx", &coin), book_for(ctx, "hl", &coin)) {
                (Some(okx), Some(hl)) => match (okx.bid, hl.bid) {
                    (Some(o), Some(h)) => mid_spread_bps(o, h),
                    _ => None,
                },
                _ => None,
            };
            let mut edge_best = None;
            let mut enter = false;
            if let Some(fund) = funding_for(ctx, &coin) {
                let hold = (param_f64(&self.params, "planned_hold_hours").unwrap_or(24.0)
                    * HOUR_MS as f64) as i64;
                let known = known_edge_bps(
                    ctx.now_ms,
                    hold,
                    fund.okx_rate,
                    fund.okx_funding_time_ms,
                    fund.okx_interval_hours,
                    fund.hl_hourly,
                    fund.hl_funding_time_ms,
                );
                if let Ok(decided) = carry_decision(known, &self.cfg, Some(&self.params)) {
                    edge_best = Some(decided.edge.best_bps);
                    enter = decided.enter;
                }
            }
            if let Some(abs_spread) = spread.map(|s| s.abs()) {
                self.best_abs_spread = self.best_abs_spread.max(abs_spread);
                if abs_spread >= 40.0 {
                    self.bars_spread_40 += 1;
                }
            }
            if enter {
                self.bars_funding_27 += 1;
            }
            rows.push(json!({
                "coin": coin,
                "spread_bps": spread,
                "best_bps": edge_best,
                "spread_flag_40": spread.map(|s| s.abs() >= 40.0).unwrap_or(false),
                "funding_flag_27": enter,
            }));
        }
        self.diagnostics = json!({
            "coins": rows,
            "orders": false,
            "overlap_spread_bps": 40.0,
            "bars_abs_spread_ge_40": self.bars_spread_40,
            "bars_known_funding_ge_27": self.bars_funding_27,
            "best_abs_spread_bps": self.best_abs_spread,
        });
        Vec::new()
    }
}
