use anyhow::Result;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

use crate::config::{param_f64, param_str, Config};
use crate::risk::per_venue_notional;
use crate::strategy::Strategy;
use crate::timeutil::HOUR_MS;
use crate::types::{book_for, funding_for, pair_position, BookView, Intent, StrategyContext};
use crate::universe::is_banned_from_cfg;
use crate::venues::clock::edge_from_projected;
use crate::venues::costs::pair_cost;
use crate::venues::registry::{get_venue, is_locked_hl_okx};

fn book_mid(book: &BookView) -> Option<f64> {
    match (book.bid, book.ask) {
        (Some(b), Some(a)) => Some((b + a) / 2.0),
        (Some(b), None) => Some(b),
        (None, Some(a)) => Some(a),
        _ => None,
    }
}

struct CrossBase {
    cfg: Config,
    name: &'static str,
    params: Map<String, Value>,
    left: String,
    right: String,
    coin: String,
    hold_ms: i64,
    entry_spread: BTreeMap<String, f64>,
    exit_after: BTreeMap<String, i64>,
    left_symbol: String,
    right_symbol: String,
    diagnostics: Value,
    cost: Option<Value>,
    ready: bool,
    funding: bool,
}

impl CrossBase {
    fn new(cfg: &Config, name: &'static str, funding: bool) -> Result<Self> {
        crate::risk::assert_shared_caps(cfg)?;
        let params = cfg.params(name);
        let left = param_str(&params, "left")
            .unwrap_or_default()
            .to_lowercase();
        let right = param_str(&params, "right")
            .unwrap_or_default()
            .to_lowercase();
        let coin = param_str(&params, "coin")
            .unwrap_or_else(|| "BTC".into())
            .to_uppercase();
        let hold_h = param_f64(&params, "planned_hold_hours")
            .unwrap_or(24.0)
            .min(24.0);
        let mut base = Self {
            cfg: cfg.clone(),
            name,
            params,
            left,
            right,
            coin,
            hold_ms: (hold_h * HOUR_MS as f64) as i64,
            entry_spread: BTreeMap::new(),
            exit_after: BTreeMap::new(),
            left_symbol: String::new(),
            right_symbol: String::new(),
            diagnostics: Value::Null,
            cost: None,
            ready: false,
            funding,
        };
        if !base.left.is_empty()
            && !base.right.is_empty()
            && !is_locked_hl_okx(&base.left, &base.right)
        {
            let cost = pair_cost(
                get_venue(&base.left)?,
                get_venue(&base.right)?,
                param_f64(&base.params, "slip_bps_per_leg"),
                param_f64(&base.params, "extra_buffer_bps"),
            )?;
            base.cost = Some(cost);
            base.ready = true;
        }
        Ok(base)
    }

    fn remember(
        &mut self,
        ctx: &StrategyContext,
        left: Option<&BookView>,
        right: Option<&BookView>,
    ) {
        if let Some(b) = left {
            self.left_symbol = b.symbol.clone();
        }
        if let Some(b) = right {
            self.right_symbol = b.symbol.clone();
        }
        for pos in &ctx.positions {
            if pos.venue == self.left && !pos.symbol.is_empty() {
                self.left_symbol = pos.symbol.clone();
            }
            if pos.venue == self.right && !pos.symbol.is_empty() {
                self.right_symbol = pos.symbol.clone();
            }
        }
    }

    fn legs(&self, direction: &str, size: f64, reason: &str) -> Vec<Intent> {
        if self.left_symbol.is_empty() || self.right_symbol.is_empty() || size <= 0.0 {
            return Vec::new();
        }
        let (a, b) = if direction == "long_left" {
            ("buy", "sell")
        } else {
            ("sell", "buy")
        };
        vec![
            Intent::market(&self.left, &self.left_symbol, a, size, reason),
            Intent::market(&self.right, &self.right_symbol, b, size, reason),
        ]
    }

    fn decision(&self, ctx: &StrategyContext, left: &BookView, right: &BookView) -> Value {
        let cost = self.cost.clone().unwrap_or(Value::Null);
        let hurdle = cost
            .get("entry_hurdle_bps")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let left_px = book_mid(left);
        let right_px = book_mid(right);
        let spread = match (left_px, right_px) {
            (Some(l), Some(r)) if l > 0.0 && r > 0.0 => {
                let mid = (l + r) / 2.0;
                if mid == 0.0 {
                    None
                } else {
                    Some((l - r) / mid * 10000.0)
                }
            }
            _ => None,
        };
        if !self.funding {
            let (Some(l), Some(r)) = (left_px, right_px) else {
                return json!({"enter": false, "reason": "missing_price", "hurdle_bps": hurdle});
            };
            if l <= 0.0 || r <= 0.0 {
                return json!({"enter": false, "reason": "missing_price", "hurdle_bps": hurdle});
            }
            let spread = spread.unwrap_or(0.0);
            let direction = if spread >= hurdle {
                "short_left"
            } else if spread <= -hurdle {
                "long_left"
            } else {
                ""
            };
            return json!({
                "enter": !direction.is_empty(),
                "direction": if direction.is_empty() { "flat" } else { direction },
                "spread_bps": spread,
                "hurdle_bps": hurdle,
                "all_in_cost_bps": cost.get("all_in_cost_bps").cloned().unwrap_or(Value::Null),
                "formula": cost.get("formula").cloned().unwrap_or(Value::Null),
                "maker_not_used": true,
                "executable_book": false,
            });
        }
        let left_s = funding_for(ctx, &self.coin)
            .and_then(|f| f.settlements.iter().find(|s| s.venue == self.left));
        let right_s = funding_for(ctx, &self.coin)
            .and_then(|f| f.settlements.iter().find(|s| s.venue == self.right));
        let edge = edge_from_projected(
            ctx.now_ms,
            self.hold_ms,
            left_s.and_then(|s| s.rate),
            left_s.and_then(|s| s.next_ms),
            left_s.and_then(|s| s.interval_hours),
            right_s.and_then(|s| s.rate),
            right_s.and_then(|s| s.next_ms),
            right_s.and_then(|s| s.interval_hours),
        );
        let best = edge.best_bps;
        let known = left_s.is_some_and(|s| s.rate.is_some() && s.interval_hours.is_some())
            && right_s.is_some_and(|s| s.rate.is_some() && s.interval_hours.is_some());
        let enter = known
            && best > 0.0
            && best + 1e-12 >= hurdle
            && (edge.scored_left || edge.scored_right);
        let mut times = Vec::new();
        if enter {
            if edge.scored_left {
                if let Some(ms) = left_s.and_then(|s| s.next_ms) {
                    times.push(ms);
                }
            }
            if edge.scored_right {
                if let Some(ms) = right_s.and_then(|s| s.next_ms) {
                    times.push(ms);
                }
            }
        }
        let exit_after = times.into_iter().max();
        json!({
            "enter": enter,
            "direction": edge.direction,
            "best_bps": best,
            "spread_bps": spread,
            "hurdle_bps": hurdle,
            "all_in_cost_bps": cost.get("all_in_cost_bps").cloned().unwrap_or(Value::Null),
            "formula": cost.get("formula").cloned().unwrap_or(Value::Null),
            "maker_not_used": true,
            "funding_known": known,
            "summed_future_settlements": false,
            "exit_after_ms": exit_after,
            "scored_left": edge.scored_left,
            "scored_right": edge.scored_right,
        })
    }

    fn exit_reason(
        &self,
        ctx: &StrategyContext,
        direction: &str,
        opened: i64,
        decision: &Value,
    ) -> String {
        if ctx.now_ms.saturating_sub(opened) >= self.hold_ms {
            return "max_hold".into();
        }
        if self.funding {
            if let Some(exit_after) = self.exit_after.get(&self.coin) {
                if ctx.now_ms > *exit_after {
                    return "scored_settlement_passed".into();
                }
            }
            return String::new();
        }
        let Some(spread) = decision.get("spread_bps").and_then(|v| v.as_f64()) else {
            return String::new();
        };
        let extra = self
            .cost
            .as_ref()
            .and_then(|c| c.get("extra_buffer_bps"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let all_in = self
            .cost
            .as_ref()
            .and_then(|c| c.get("all_in_cost_bps"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if spread.abs() <= extra {
            return "converged".into();
        }
        let Some(entry) = self.entry_spread.get(&self.coin).copied() else {
            return String::new();
        };
        if direction == "long_left" && spread <= entry - all_in {
            return "adverse_spread".into();
        }
        if direction == "short_left" && spread >= entry + all_in {
            return "adverse_spread".into();
        }
        String::new()
    }

    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        if !self.ready || self.cost.is_none() {
            self.diagnostics = json!({
                "enter": false,
                "reason": if is_locked_hl_okx(&self.left, &self.right) { "locked_hl_okx_pair" } else { "venue_not_configured" },
            });
            return Vec::new();
        }
        if is_banned_from_cfg(&self.coin, &self.cfg) {
            self.diagnostics = json!({"enter": false, "reason": "blacklist"});
            return Vec::new();
        }
        let Some(left_book) = book_for(ctx, &self.left, &self.coin).cloned() else {
            self.diagnostics = json!({"enter": false, "reason": "missing_book"});
            return Vec::new();
        };
        let Some(right_book) = book_for(ctx, &self.right, &self.coin).cloned() else {
            self.diagnostics = json!({"enter": false, "reason": "missing_book"});
            return Vec::new();
        };
        if is_banned_from_cfg(&left_book.symbol, &self.cfg)
            || is_banned_from_cfg(&right_book.symbol, &self.cfg)
        {
            self.diagnostics = json!({"enter": false, "reason": "blacklist"});
            return Vec::new();
        }
        let decision = self.decision(ctx, &left_book, &right_book);
        self.diagnostics = decision.clone();
        self.remember(ctx, Some(&left_book), Some(&right_book));
        if let Some((direction, size, opened)) =
            pair_position(ctx, &self.left, &self.right, &self.coin)
        {
            let Some(opened) = opened else {
                return Vec::new();
            };
            if opened >= ctx.now_ms {
                return Vec::new();
            }
            let reason = self.exit_reason(ctx, &direction, opened, &decision);
            if reason.is_empty() {
                return Vec::new();
            }
            self.entry_spread.remove(&self.coin);
            self.exit_after.remove(&self.coin);
            let opposite = if direction == "long_left" {
                "short_left"
            } else {
                "long_left"
            };
            return self.legs(opposite, size, &format!("{}:{reason}", self.name));
        }
        if decision
            .get("enter")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let (Some(lp), Some(rp)) = (book_mid(&left_book), book_mid(&right_book)) else {
                return Vec::new();
            };
            if lp <= 0.0 || rp <= 0.0 {
                return Vec::new();
            }
            let cap = per_venue_notional(&self.cfg, Some(&self.params)).unwrap_or(0.0);
            let size = cap / lp.max(rp);
            if size <= 0.0 {
                return Vec::new();
            }
            let direction = decision
                .get("direction")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if direction != "long_left" && direction != "short_left" {
                return Vec::new();
            }
            self.entry_spread.insert(
                self.coin.clone(),
                decision
                    .get("spread_bps")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0),
            );
            if let Some(ms) = decision.get("exit_after_ms").and_then(|v| v.as_i64()) {
                self.exit_after.insert(self.coin.clone(), ms);
            }
            return self.legs(&direction, size, &format!("{}:{direction}", self.name));
        }
        Vec::new()
    }
}

pub struct CrossVenueBasis {
    base: CrossBase,
}
pub struct CrossVenueFunding {
    base: CrossBase,
}

impl CrossVenueBasis {
    pub const SUMMARY: &'static str = "Delta-neutral close-to-close basis on two venues. Entry hurdle is that pair's taker round trip plus 1 bp slip per leg plus 2 bp extra. Hourly closes are not books. HL+OKX stays on hl_okx_basis.";
    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            base: CrossBase::new(cfg, "cross_venue_basis", false)?,
        })
    }
}
impl CrossVenueFunding {
    pub const SUMMARY: &'static str = "Delta-neutral funding hedge. Scores only the next already-printed settlement on each venue inside a 24h hold. Does not sum later settlements or a hindsight 24h window. HL+OKX stays on funding_carry at 27 bps.";
    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            base: CrossBase::new(cfg, "cross_venue_funding", true)?,
        })
    }
}

impl Strategy for CrossVenueBasis {
    fn name(&self) -> &'static str {
        "cross_venue_basis"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn on_start(&mut self, _ctx: &StrategyContext) {
        self.base.entry_spread.clear();
        self.base.exit_after.clear();
        self.base.diagnostics = Value::Null;
    }
    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        self.base.on_bar(ctx)
    }
    fn on_stop(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        if !self.base.ready {
            return Vec::new();
        }
        let Some((direction, size, _)) =
            pair_position(ctx, &self.base.left, &self.base.right, &self.base.coin)
        else {
            return Vec::new();
        };
        self.base.remember(ctx, None, None);
        let opposite = if direction == "long_left" {
            "short_left"
        } else {
            "long_left"
        };
        self.base.legs(opposite, size, "cross_venue_basis:stop")
    }
    fn diagnostics(&self) -> Option<Value> {
        Some(self.base.diagnostics.clone())
    }
}

impl Strategy for CrossVenueFunding {
    fn name(&self) -> &'static str {
        "cross_venue_funding"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn on_start(&mut self, _ctx: &StrategyContext) {
        self.base.entry_spread.clear();
        self.base.exit_after.clear();
        self.base.diagnostics = Value::Null;
    }
    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        self.base.on_bar(ctx)
    }
    fn on_stop(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        if !self.base.ready {
            return Vec::new();
        }
        let Some((direction, size, _)) =
            pair_position(ctx, &self.base.left, &self.base.right, &self.base.coin)
        else {
            return Vec::new();
        };
        self.base.remember(ctx, None, None);
        let opposite = if direction == "long_left" {
            "short_left"
        } else {
            "long_left"
        };
        self.base.legs(opposite, size, "cross_venue_funding:stop")
    }
    fn diagnostics(&self) -> Option<Value> {
        Some(self.base.diagnostics.clone())
    }
}
