use anyhow::{bail, Result};
use serde_json::{Map, Value};

use crate::config::{param_f64, param_i64, param_str, venue_symbol, Config};
use crate::risk::per_venue_notional;
use crate::strategy::Strategy;
use crate::types::{book_for, single_position, Intent, StrategyContext};

pub struct Grid {
    cfg: Config,
    params: Map<String, Value>,
    venue: String,
    coin: String,
    step_bps: f64,
    max_rungs: i64,
    anchor: Option<f64>,
}

impl Grid {
    pub const SUMMARY: &'static str = "Directional single-venue grid (default OKX BTC) on public candles. Not a hedge. Inventory can lose if price trends. Taker fees, no maker.";
    pub fn new(cfg: &Config) -> Result<Self> {
        crate::risk::assert_shared_caps(cfg)?;
        let params = cfg.params("grid");
        let step_bps = param_f64(&params, "step_bps").unwrap_or(100.0);
        let max_rungs = param_i64(&params, "max_rungs").unwrap_or(3);
        if step_bps <= 0.0 || max_rungs <= 0 {
            bail!("grid step_bps and max_rungs must be positive");
        }
        Ok(Self {
            venue: param_str(&params, "venue").unwrap_or_else(|| "okx".into()),
            coin: param_str(&params, "symbol")
                .or_else(|| param_str(&params, "coin"))
                .unwrap_or_else(|| "BTC".into()),
            step_bps,
            max_rungs,
            anchor: None,
            cfg: cfg.clone(),
            params,
        })
    }
}

impl Strategy for Grid {
    fn name(&self) -> &'static str {
        "grid"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn directional(&self) -> bool {
        true
    }
    fn on_start(&mut self, _ctx: &StrategyContext) {
        self.anchor = None;
    }
    fn on_stop(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let Some(pos) = single_position(ctx, &self.venue, &self.coin) else {
            return Vec::new();
        };
        if pos.size <= 0.0 {
            return Vec::new();
        }
        let side = if pos.side == "long" { "sell" } else { "buy" };
        vec![Intent::market(
            &self.venue,
            &pos.symbol,
            side,
            pos.size,
            "grid:stop",
        )]
    }
    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let Some(book) = book_for(ctx, &self.venue, &self.coin) else {
            return Vec::new();
        };
        let Some(bid) = book.bid else {
            return Vec::new();
        };
        let px = book.ask.map(|a| (bid + a) / 2.0).unwrap_or(bid);
        if !px.is_finite() || px <= 0.0 {
            return Vec::new();
        }
        let Some(anchor) = self.anchor else {
            self.anchor = Some(px);
            return Vec::new();
        };
        let step = anchor * self.step_bps / 10000.0;
        if !step.is_finite() || step <= 0.0 {
            return Vec::new();
        }
        let mut desired = 0i64;
        if px < anchor {
            desired = ((anchor - px) / step) as i64;
        }
        desired = desired.clamp(0, self.max_rungs);
        let rung_ntl = per_venue_notional(&self.cfg, Some(&self.params)).unwrap_or(0.0)
            / self.max_rungs as f64;
        let rung_size = rung_ntl / px;
        let pos = single_position(ctx, &self.venue, &self.coin);
        let have = match pos {
            Some(p) if p.side == "long" => p.size,
            _ => 0.0,
        };
        if !have.is_finite() || have < 0.0 || !rung_size.is_finite() {
            return Vec::new();
        }
        let have_rungs = if rung_size > 0.0 {
            crate::timeutil::py_round_i64(have / rung_size)
        } else {
            0
        };
        let symbol =
            venue_symbol(&self.cfg, &self.coin, &self.venue).unwrap_or_else(|_| self.coin.clone());
        if desired > have_rungs {
            let n = desired - have_rungs;
            return vec![Intent::market(
                &self.venue,
                symbol,
                "buy",
                n as f64 * rung_size,
                "grid:buy_dip",
            )];
        }
        if desired < have_rungs && have > 0.0 {
            let n = have_rungs - desired;
            return vec![Intent::market(
                &self.venue,
                symbol,
                "sell",
                have.min(n as f64 * rung_size),
                "grid:sell_rung",
            )];
        }
        Vec::new()
    }
}

pub struct MaTrend {
    cfg: Config,
    params: Map<String, Value>,
    venue: String,
    coin: String,
    channel_bars: usize,
    ma_bars: usize,
    closes: Vec<f64>,
}

impl MaTrend {
    pub const SUMMARY: &'static str = "Directional MA/channel breakout on one venue (default OKX BTC). Not a hedge and not related to any other trend program. Taker fees, no maker.";
    pub fn new(cfg: &Config) -> Result<Self> {
        crate::risk::assert_shared_caps(cfg)?;
        let params = cfg.params("ma_trend");
        let channel_bars = param_i64(&params, "channel_bars").unwrap_or(24).max(0) as usize;
        let ma_bars = param_i64(&params, "ma_bars").unwrap_or(24).max(0) as usize;
        if channel_bars < 2 || ma_bars < 2 {
            bail!("ma_trend lookbacks must be at least 2");
        }
        Ok(Self {
            venue: param_str(&params, "venue").unwrap_or_else(|| "okx".into()),
            coin: param_str(&params, "symbol")
                .or_else(|| param_str(&params, "coin"))
                .unwrap_or_else(|| "BTC".into()),
            channel_bars,
            ma_bars,
            closes: Vec::new(),
            cfg: cfg.clone(),
            params,
        })
    }
}

impl Strategy for MaTrend {
    fn name(&self) -> &'static str {
        "ma_trend"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn directional(&self) -> bool {
        true
    }
    fn on_start(&mut self, _ctx: &StrategyContext) {
        self.closes.clear();
    }
    fn on_stop(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let Some(pos) = single_position(ctx, &self.venue, &self.coin) else {
            return Vec::new();
        };
        if pos.size <= 0.0 {
            return Vec::new();
        }
        let side = if pos.side == "long" { "sell" } else { "buy" };
        vec![Intent::market(
            &self.venue,
            &pos.symbol,
            side,
            pos.size,
            "ma_trend:stop",
        )]
    }
    fn on_bar(&mut self, ctx: &StrategyContext) -> Vec<Intent> {
        let Some(book) = book_for(ctx, &self.venue, &self.coin) else {
            return Vec::new();
        };
        let Some(bid) = book.bid else {
            return Vec::new();
        };
        let px = book.ask.map(|a| (bid + a) / 2.0).unwrap_or(bid);
        if !px.is_finite() || px <= 0.0 {
            return Vec::new();
        }
        let prior = self.closes.clone();
        self.closes.push(px);
        let Some(window) = prior
            .len()
            .checked_sub(self.channel_bars)
            .and_then(|start| prior.get(start..))
        else {
            return Vec::new();
        };
        let Some(ma_window) = prior
            .len()
            .checked_sub(self.ma_bars)
            .and_then(|start| prior.get(start..))
        else {
            return Vec::new();
        };
        let hi = window.iter().copied().fold(f64::MIN, f64::max);
        let lo = window.iter().copied().fold(f64::MAX, f64::min);
        let ma = ma_window.iter().sum::<f64>() / self.ma_bars as f64;
        let pos = single_position(ctx, &self.venue, &self.coin);
        let symbol =
            venue_symbol(&self.cfg, &self.coin, &self.venue).unwrap_or_else(|_| self.coin.clone());
        let ntl = per_venue_notional(&self.cfg, Some(&self.params)).unwrap_or(0.0);
        let size = ntl / px;
        match pos {
            None if px > hi => vec![Intent::market(
                &self.venue,
                symbol,
                "buy",
                size,
                "ma_trend:breakout_long",
            )],
            None if px < lo => vec![Intent::market(
                &self.venue,
                symbol,
                "sell",
                size,
                "ma_trend:breakout_short",
            )],
            Some(p) if p.side == "long" && px < ma => vec![Intent::market(
                &self.venue,
                symbol,
                "sell",
                p.size,
                "ma_trend:exit_long",
            )],
            Some(p) if p.side == "short" && px > ma => vec![Intent::market(
                &self.venue,
                symbol,
                "buy",
                p.size,
                "ma_trend:exit_short",
            )],
            _ => Vec::new(),
        }
    }
}
