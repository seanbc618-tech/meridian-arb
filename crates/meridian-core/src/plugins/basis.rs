use anyhow::Result;
use std::collections::BTreeMap;

use super::mid_spread_bps;
use crate::config::{converge_bps, entry_threshold_bps, stop_adverse_bps, venue_symbol, Config};
use crate::risk::{per_venue_notional, LOCKED_HARD_HOLD_H, LOCKED_MAX_HOLD_H};
use crate::signals::{evaluate_entry, evaluate_exit, Snapshot};
use crate::strategy::Strategy;
use crate::timeutil::HOUR_MS;
use crate::types::{
    book_for, coins_in, funding_for, hedge_position, Book, BookView, Intent, Level, StrategyContext,
};

fn clamp_hold(cfg: &Config) -> (f64, f64) {
    (
        cfg.risk.max_hold_hours.min(LOCKED_MAX_HOLD_H),
        cfg.risk.hard_hold_hours.min(LOCKED_HARD_HOLD_H),
    )
}

pub struct HlOkxBasis {
    cfg: Config,
    entry_spread: BTreeMap<String, f64>,
    entry_exec: BTreeMap<String, f64>,
    opened: BTreeMap<String, i64>,
}

impl HlOkxBasis {
    pub const SUMMARY: &'static str = "Same-underlying OKX USDT vs HL USDC perpetual hedge. Coin-equal, taker, 32 bps majors / 40 bps alts, 24h hold / 48h hard cap.";

    pub fn new(cfg: &Config) -> Result<Self> {
        crate::risk::assert_shared_caps(cfg)?;
        Ok(Self {
            cfg: cfg.clone(),
            entry_spread: BTreeMap::new(),
            entry_exec: BTreeMap::new(),
            opened: BTreeMap::new(),
        })
    }

    fn size(&self, px: f64) -> f64 {
        if !px.is_finite() || px <= 0.0 {
            0.0
        } else {
            per_venue_notional(&self.cfg, None).unwrap_or(0.0) / px
        }
    }

    fn legs(
        &self,
        coin: &str,
        direction: &str,
        size: f64,
        reason: &str,
        closing: bool,
    ) -> Vec<Intent> {
        if size <= 0.0 {
            return Vec::new();
        }
        let Ok(okx_s) = venue_symbol(&self.cfg, coin, "okx") else {
            return Vec::new();
        };
        let Ok(hl_s) = venue_symbol(&self.cfg, coin, "hl") else {
            return Vec::new();
        };
        let (okx_side, hl_side) = match (direction, closing) {
            ("losh", false) | ("lhso", true) => ("buy", "sell"),
            _ => ("sell", "buy"),
        };
        vec![
            Intent::market("okx", okx_s, okx_side, size, reason),
            Intent::market("hl", hl_s, hl_side, size, reason),
        ]
    }

    fn snapshot(&self, ctx: &StrategyContext, coin: &str) -> Option<Snapshot> {
        let okx = book_for(ctx, "okx", coin)?;
        let hl = book_for(ctx, "hl", coin)?;
        if !okx.executable
            || !hl.executable
            || okx.bids.is_empty()
            || okx.asks.is_empty()
            || hl.bids.is_empty()
            || hl.asks.is_empty()
        {
            return None;
        }
        let (okx_bid, okx_ask, hl_bid, hl_ask) = (okx.bid?, okx.ask?, hl.bid?, hl.ask?);
        let fund = funding_for(ctx, coin);
        let to_book = |view: &BookView| Book {
            bids: view
                .bids
                .iter()
                .map(|(px, sz)| Level {
                    px: *px,
                    sz_base: *sz,
                })
                .collect(),
            asks: view
                .asks
                .iter()
                .map(|(px, sz)| Level {
                    px: *px,
                    sz_base: *sz,
                })
                .collect(),
            ts_ms: view.ts_ms,
            request_sent_ms: view.request_sent_ms,
        };
        Some(Snapshot {
            coin: coin.into(),
            ts_ms: ctx.now_ms,
            okx_bid,
            okx_ask,
            okx_mid: (okx_bid + okx_ask) / 2.0,
            okx_index: okx.index,
            okx_mark: okx.mark,
            hl_bid,
            hl_ask,
            hl_mid: (hl_bid + hl_ask) / 2.0,
            hl_oracle: hl.index,
            hl_mark: hl.mark,
            okx_book: to_book(okx),
            hl_book: to_book(hl),
            okx_funding_rate: fund.and_then(|f| f.okx_rate),
            okx_funding_time_ms: fund.and_then(|f| f.okx_funding_time_ms),
            okx_interval_hours: fund.and_then(|f| f.okx_interval_hours),
            hl_funding_hourly: fund.and_then(|f| f.hl_hourly),
            usdc_usdt_mid: ctx.fx,
        })
    }

    fn executable(&mut self, ctx: &StrategyContext, coin: &str, snap: &Snapshot) -> Vec<Intent> {
        if let Some((direction, size, opened)) = hedge_position(ctx, coin) {
            let opened_ms =
                opened.unwrap_or_else(|| self.opened.get(coin).copied().unwrap_or(ctx.now_ms));
            let entry_exec = self.entry_exec.get(coin).copied().unwrap_or(0.0);
            let dec = evaluate_exit(
                snap, &self.cfg, &direction, entry_exec, opened_ms, ctx.now_ms,
            );
            let (max_h, hard_h) = clamp_hold(&self.cfg);
            let age_h = (ctx.now_ms.saturating_sub(opened_ms)) as f64 / HOUR_MS as f64;
            if dec.action == "exit" || age_h >= hard_h || age_h >= max_h {
                let reason = if dec.action == "exit" {
                    dec.reason
                } else if age_h >= hard_h {
                    "hard_hold_cap".into()
                } else {
                    "max_hold_cap".into()
                };
                self.entry_exec.remove(coin);
                self.opened.remove(coin);
                return self.legs(
                    coin,
                    &direction,
                    size,
                    &format!("hl_okx_basis:{reason}"),
                    true,
                );
            }
            return Vec::new();
        }
        let dec = evaluate_entry(snap, &self.cfg, ctx.now_ms);
        if dec.action != "enter_losh" && dec.action != "enter_lhso" {
            return Vec::new();
        }
        let direction = if dec.action == "enter_losh" {
            "losh"
        } else {
            "lhso"
        };
        let px = if snap.okx_mid != 0.0 {
            snap.okx_mid
        } else {
            snap.hl_mid
        };
        let size = self.size(px);
        let key = if direction == "losh" {
            "exec_losh_bps"
        } else {
            "exec_lhso_bps"
        };
        self.entry_exec
            .insert(coin.into(), dec.detail_f64(key).unwrap_or(0.0));
        self.opened.insert(coin.into(), ctx.now_ms);
        self.legs(
            coin,
            direction,
            size,
            &format!("hl_okx_basis:{direction}"),
            false,
        )
    }

    pub fn candle_decide(
        &mut self,
        ctx: &StrategyContext,
        coin: &str,
        sp: f64,
        confirmed: bool,
    ) -> Vec<Intent> {
        let name = if confirmed {
            "confirmed_hl_okx_basis"
        } else {
            "hl_okx_basis"
        };
        if let Some((direction, size, opened)) = hedge_position(ctx, coin) {
            let opened_ms = self
                .opened
                .get(coin)
                .copied()
                .unwrap_or_else(|| opened.unwrap_or(ctx.now_ms));
            let entry = self.entry_spread.get(coin).copied().unwrap_or(sp);
            let adverse = if direction == "losh" {
                sp - entry
            } else {
                entry - sp
            };
            let (max_h, hard_h) = clamp_hold(&self.cfg);
            let age_h = (ctx.now_ms.saturating_sub(opened_ms)) as f64 / HOUR_MS as f64;
            let reason = if adverse >= stop_adverse_bps(&self.cfg, coin) {
                Some("stop_adverse")
            } else if sp.abs() <= converge_bps(&self.cfg, coin) {
                Some("converged")
            } else if age_h >= hard_h {
                Some("hard_hold_cap")
            } else if age_h >= max_h {
                Some("max_hold_cap")
            } else {
                None
            };
            if let Some(reason) = reason {
                self.entry_spread.remove(coin);
                self.opened.remove(coin);
                return self.legs(coin, &direction, size, &format!("{name}:{reason}"), true);
            }
            return Vec::new();
        }
        let thr = entry_threshold_bps(&self.cfg, coin);
        if sp.abs() < thr {
            return Vec::new();
        }
        let direction = if sp < 0.0 { "losh" } else { "lhso" };
        let okx = book_for(ctx, "okx", coin)
            .and_then(|b| b.bid)
            .unwrap_or(0.0);
        let hl = book_for(ctx, "hl", coin).and_then(|b| b.bid).unwrap_or(0.0);
        let size = self.size((okx + hl) / 2.0);
        self.entry_spread.insert(coin.into(), sp);
        self.opened.insert(coin.into(), ctx.now_ms);
        self.legs(coin, direction, size, &format!("{name}:{direction}"), false)
    }

    fn candle(&mut self, ctx: &StrategyContext, coin: &str) -> Vec<Intent> {
        let Some(okx) = book_for(ctx, "okx", coin) else {
            return Vec::new();
        };
        let Some(hl) = book_for(ctx, "hl", coin) else {
            return Vec::new();
        };
        let (Some(ob), Some(hb)) = (okx.bid, hl.bid) else {
            return Vec::new();
        };
        let Some(sp) = mid_spread_bps(ob, hb) else {
            return Vec::new();
        };
        self.candle_decide(ctx, coin, sp, false)
    }
}

impl Strategy for HlOkxBasis {
    fn name(&self) -> &'static str {
        "hl_okx_basis"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn on_start(&mut self, _ctx: &StrategyContext) {
        self.entry_spread.clear();
        self.entry_exec.clear();
        self.opened.clear();
    }
    fn on_stop(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let mut out = Vec::new();
        for coin in coins_in(ctx) {
            if let Some((direction, size, _)) = hedge_position(ctx, &coin) {
                out.extend(self.legs(&coin, &direction, size, "hl_okx_basis:stop", true));
            }
        }
        out
    }
    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let mut out = Vec::new();
        let coins = coins_in(ctx);
        for coin in coins {
            if let Some(snap) = self.snapshot(ctx, &coin) {
                out.extend(self.executable(ctx, &coin, &snap));
            } else {
                out.extend(self.candle(ctx, &coin));
            }
        }
        out
    }
}

pub struct ConfirmedHlOkxBasis {
    inner: HlOkxBasis,
    prev_spread: BTreeMap<String, f64>,
}

impl ConfirmedHlOkxBasis {
    pub const SUMMARY: &'static str = "Same HL-OKX taker hedge as hl_okx_basis, but a candle entry needs two consecutive hourly closes past 32/40 bps with the same sign. Stop, 24h/48h hold, and taker-plus-slip costs are unchanged.";

    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            inner: HlOkxBasis::new(cfg)?,
            prev_spread: BTreeMap::new(),
        })
    }

    fn confirmed(&self, coin: &str, sp: f64, prev: Option<f64>) -> bool {
        let Some(prev) = prev else {
            return false;
        };
        let thr = entry_threshold_bps(&self.inner.cfg, coin);
        if sp.abs() < thr || prev.abs() < thr {
            return false;
        }
        (sp < 0.0 && prev < 0.0) || (sp > 0.0 && prev > 0.0)
    }
}

impl Strategy for ConfirmedHlOkxBasis {
    fn name(&self) -> &'static str {
        "confirmed_hl_okx_basis"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn on_start(&mut self, ctx: &StrategyContext) {
        self.inner.on_start(ctx);
        self.prev_spread.clear();
    }
    fn on_stop(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let mut out = Vec::new();
        for coin in coins_in(ctx) {
            if let Some((direction, size, _)) = hedge_position(ctx, &coin) {
                out.extend(self.inner.legs(
                    &coin,
                    &direction,
                    size,
                    "confirmed_hl_okx_basis:stop",
                    true,
                ));
            }
        }
        out
    }
    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let mut out = Vec::new();
        for coin in coins_in(ctx) {
            if let Some(snap) = self.inner.snapshot(ctx, &coin) {
                out.extend(self.inner.executable(ctx, &coin, &snap));
                continue;
            }
            let Some(okx) = book_for(ctx, "okx", &coin) else {
                continue;
            };
            let Some(hl) = book_for(ctx, "hl", &coin) else {
                continue;
            };
            let (Some(ob), Some(hb)) = (okx.bid, hl.bid) else {
                continue;
            };
            let Some(sp) = mid_spread_bps(ob, hb) else {
                continue;
            };
            let prev = self.prev_spread.get(&coin).copied();
            let held = hedge_position(ctx, &coin).is_some();
            if held || self.confirmed(&coin, sp, prev) {
                // When not held, candle_decide still checks the threshold. The
                // confirmation gate is the extra condition above.
                if held || self.confirmed(&coin, sp, prev) {
                    out.extend(self.inner.candle_decide(ctx, &coin, sp, true));
                }
            }
            self.prev_spread.insert(coin, sp);
        }
        out
    }
}
