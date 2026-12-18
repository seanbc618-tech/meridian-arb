mod funding;
mod trading;

use crate::{
    config::Config,
    paper::{execution::Fill, market::Markets},
    risk::{single_trade_loss_usd, RiskState},
    signals::{evaluate_entry, evaluate_exit, Snapshot},
    strategy::{create_strategy, Strategy},
    timeutil::{day_key, HOUR_MS},
    types::{BookView, Decision, FundingView, PositionView, StrategyContext},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Position {
    pub direction: String,
    pub qty: f64,
    pub opened_ms: i64,
    pub entry_exec_bps: f64,
    pub okx_entry_px: f64,
    pub hl_entry_px: f64,
    pub fees: f64,
    pub funding: f64,
}
impl Position {
    fn sign(&self) -> f64 {
        if self.direction == "losh" {
            1.
        } else {
            -1.
        }
    }
    fn pnl(&self, okx: f64, hl: f64) -> (f64, f64) {
        (
            (okx - self.okx_entry_px) * self.qty * self.sign(),
            (self.hl_entry_px - hl) * self.qty * self.sign(),
        )
    }
    fn unreal(&self, s: &Snapshot, fx: f64) -> f64 {
        let (o, h) = if self.sign() > 0. {
            self.pnl(s.okx_bid, s.hl_ask)
        } else {
            self.pnl(s.okx_ask, s.hl_bid)
        };
        o + h * fx
    }
}

#[derive(Serialize, Deserialize)]
pub struct Wallet {
    pub okx_usdt: f64,
    pub hl_usdc: f64,
    pub fees: f64,
    pub funding: f64,
    pub spread_pnl: f64,
    pub positions: BTreeMap<String, Position>,
}

#[derive(Serialize, Deserialize)]
struct PendingFunding {
    coin: String,
    opened_ms: i64,
    settlement_ms: i64,
    signed_qty: f64,
    mark: f64,
    #[serde(default)]
    mark_ms: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct State {
    pub portfolio: Wallet,
    pub risk: RiskState,
    pub prev_ms: i64,
    #[serde(default)]
    pub strategy: Option<String>,
    #[serde(default)]
    pub residuals: Vec<Fill>,
    #[serde(default)]
    funding_cursor: BTreeMap<String, i64>,
    #[serde(default)]
    next_okx: BTreeMap<String, i64>,
    #[serde(default)]
    pending_okx: Vec<PendingFunding>,
    #[serde(default)]
    pending_hl: Vec<PendingFunding>,
}
impl State {
    pub fn pending_okx_len(&self) -> usize {
        self.pending_okx.len()
    }
    pub fn pending_hl_len(&self) -> usize {
        self.pending_hl.len()
    }
}

pub struct Engine {
    pub cfg: Config,
    pub state: State,
    pub events: Vec<Value>,
    pub signals: Vec<(String, Decision)>,
    confirm: BTreeMap<String, (String, i64, i64)>,
    plugin: Box<dyn Strategy>,
    started: bool,
    pub fx: f64,
}
impl Engine {
    pub fn new(cfg: Config, old: Option<State>, now: i64) -> Result<Self> {
        let plugin = create_strategy(&cfg.strategy, &cfg)?;
        ensure!(
            !plugin.directional()
                && !matches!(
                    cfg.strategy.as_str(),
                    "cross_venue_basis" | "cross_venue_funding" | "okx_perp_vs_expiry"
                ),
            "paper loop supports HL+OKX two-leg strategies only; {} is not supported",
            cfg.strategy
        );
        let risk = RiskState::new(&cfg);
        let mut state = old.unwrap_or_else(|| State {
            portfolio: Wallet {
                okx_usdt: cfg.capital_usd / 2.,
                hl_usdc: cfg.capital_usd / 2.,
                fees: 0.,
                funding: 0.,
                spread_pnl: 0.,
                positions: BTreeMap::new(),
            },
            risk,
            prev_ms: now,
            strategy: None,
            residuals: vec![],
            funding_cursor: BTreeMap::new(),
            next_okx: BTreeMap::new(),
            pending_okx: vec![],
            pending_hl: vec![],
        });
        ensure!(
            state.strategy.as_ref().is_none_or(|s| s == &cfg.strategy),
            "state belongs to another strategy"
        );
        state.strategy = Some(cfg.strategy.clone());
        state.risk.configure(&cfg);
        ensure!(
            state.residuals.is_empty(),
            "unresolved single-leg exposure requires review"
        );
        for (coin, pos) in &state.portfolio.positions {
            ensure!(
                cfg.specs.contains_key(coin)
                    && (pos.direction == "losh" || pos.direction == "lhso")
                    && pos.qty > 0.,
                "invalid saved position for {coin}"
            );
        }
        Ok(Self {
            cfg,
            state,
            plugin,
            started: false,
            confirm: BTreeMap::new(),
            events: vec![],
            signals: vec![],
            fx: 1.,
        })
    }
    pub fn unreal(&self, markets: &Markets) -> Option<f64> {
        self.state
            .portfolio
            .positions
            .iter()
            .map(|(c, p)| Some(p.unreal(&markets.get(c)?.snap, self.fx)))
            .sum()
    }
    pub fn equity(&self, markets: &Markets) -> Option<f64> {
        let w = &self.state.portfolio;
        Some(w.okx_usdt + w.hl_usdc * self.fx + self.unreal(markets)?)
    }
    fn observe(&mut self, markets: &Markets, now: i64) {
        if let Some(eq) = self.equity(markets) {
            self.state.risk.roll_day(&day_key(now), eq);
            for ev in self.state.risk.observe_equity(eq) {
                self.events.push(json!({"type":ev,"equity":eq}));
            }
        }
    }

    fn context(&self, markets: &Markets, now: i64) -> Result<StrategyContext> {
        let mut ctx = StrategyContext::empty(
            now,
            self.equity(markets).context("missing strategy equity")?,
        );
        ctx.fx = Some(self.fx);
        for (c, m) in markets {
            let s = &m.snap;
            let spec = self
                .cfg
                .specs
                .get(c)
                .with_context(|| format!("missing symbol spec for {c}"))?;
            for (venue, symbol, b, mark, index) in [
                (
                    "okx",
                    &spec.okx_inst_id,
                    &s.okx_book,
                    s.okx_mark,
                    s.okx_index,
                ),
                ("hl", &spec.hl_coin, &s.hl_book, s.hl_mark, s.hl_oracle),
            ] {
                ctx.books.push(BookView {
                    venue: venue.into(),
                    symbol: symbol.clone(),
                    coin: c.clone(),
                    bid: b.bid(),
                    ask: b.ask(),
                    bid_size: b.bids.first().map(|l| l.sz_base),
                    ask_size: b.asks.first().map(|l| l.sz_base),
                    mark,
                    index,
                    ts_ms: b.ts_ms,
                    request_sent_ms: b.request_sent_ms,
                    executable: true,
                    bids: b.bids.iter().map(|l| (l.px, l.sz_base)).collect(),
                    asks: b.asks.iter().map(|l| (l.px, l.sz_base)).collect(),
                });
                if let Some(p) = self.state.portfolio.positions.get(c) {
                    let long = (venue == "okx") == (p.direction == "losh");
                    ctx.positions.push(PositionView {
                        venue: venue.into(),
                        symbol: symbol.clone(),
                        coin: c.clone(),
                        side: if long { "long" } else { "short" }.into(),
                        size: p.qty,
                        entry_px: Some(if venue == "okx" {
                            p.okx_entry_px
                        } else {
                            p.hl_entry_px
                        }),
                        opened_ms: Some(p.opened_ms),
                        tag: p.direction.clone(),
                    });
                }
            }
            ctx.funding.push(FundingView {
                coin: c.clone(),
                okx_rate: s.okx_funding_rate,
                okx_interval_hours: s.okx_interval_hours,
                okx_interval_source: "snapshot".into(),
                okx_funding_time_ms: s.okx_funding_time_ms,
                hl_hourly: s.hl_funding_hourly,
                hl_funding_time_ms: Some((now / HOUR_MS + 1) * HOUR_MS),
                settlements: vec![],
            });
        }
        Ok(ctx)
    }
    pub fn clear_confirmation(&mut self) {
        self.confirm.clear();
    }

    pub fn step(&mut self, markets: &Markets, now: i64) -> Result<()> {
        ensure!(
            self.state.residuals.is_empty(),
            "unresolved single-leg exposure"
        );
        self.fx = markets
            .values()
            .find_map(|m| m.snap.usdc_usdt_mid)
            .context("missing FX")?;
        self.settle(markets, now);
        self.observe(markets, now);
        for (c, m) in markets {
            if let Some(p) = self.state.portfolio.positions.get(c) {
                let reason = if self.state.risk.hard_circuit {
                    Some("hard_circuit")
                } else if p.unreal(&m.snap, self.fx) + p.funding - p.fees
                    <= -single_trade_loss_usd(&self.cfg)
                {
                    Some("single_trade_loss")
                } else {
                    None
                };
                if let Some(r) = reason {
                    self.trade(markets, m, p.direction != "losh", true, now, r)?;
                }
            }
        }
        if self.state.risk.hard_circuit {
            let pending_close: Vec<_> = self
                .state
                .portfolio
                .positions
                .keys()
                .filter(|c| !markets.contains_key(*c))
                .cloned()
                .collect();
            if !pending_close.is_empty() {
                self.events.push(json!({
                    "type": "hard_circuit_pending_close",
                    "coins": pending_close,
                    "reason": "missing_snapshot"
                }));
            }
        }
        self.observe(markets, now);
        if self.equity(markets).is_none() {
            self.events.push(json!({"type":"mark_unavailable"}));
            self.confirm.clear();
            return Ok(());
        }
        let mut decisions = BTreeMap::new();
        if self.cfg.strategy == "hl_okx_basis" {
            for (c, m) in markets {
                let dec = if let Some(p) = self.state.portfolio.positions.get(c) {
                    evaluate_exit(
                        &m.snap,
                        &self.cfg,
                        &p.direction,
                        p.entry_exec_bps,
                        p.opened_ms,
                        now,
                    )
                } else {
                    evaluate_entry(&m.snap, &self.cfg, now)
                };
                decisions.insert(c.clone(), dec);
            }
        } else {
            let ctx = self.context(markets, now)?;
            if !self.started {
                self.plugin.on_start(&ctx);
                self.started = true
            }
            let intents = self.plugin.on_bar(&ctx);
            for c in markets.keys() {
                let spec = self
                    .cfg
                    .specs
                    .get(c)
                    .with_context(|| format!("missing symbol spec for {c}"))?;
                let batch: Vec<_> = intents
                    .iter()
                    .filter(|i| i.symbol == spec.okx_inst_id || i.symbol == spec.hl_coin)
                    .collect();
                if batch
                    .iter()
                    .any(|i| crate::risk::intent_is_banned(&self.cfg, i))
                {
                    decisions.insert(
                        c.clone(),
                        Decision::new("reject", "blacklisted", Map::new()),
                    );
                    continue;
                }
                let o = batch.iter().find(|i| i.venue == "okx");
                let h = batch.iter().find(|i| i.venue == "hl");
                let (action, reason) = match (o, h) {
                    (Some(o), Some(h)) if batch.len() == 2 && o.side != h.side => {
                        let losh = o.side == "buy";
                        let action = match self.state.portfolio.positions.get(c) {
                            Some(p) if (p.direction == "losh") != losh => "exit",
                            Some(_) => "hold",
                            None if losh => "enter_losh",
                            None => "enter_lhso",
                        };
                        (action, o.reason.as_str())
                    }
                    _ if batch.is_empty() => ("flat", "no_intent"),
                    _ => ("flat", "plugin_intent_not_filled"),
                };
                decisions.insert(c.clone(), Decision::new(action, reason, Map::new()));
            }
        }
        self.confirm.retain(|c, _| markets.contains_key(c));
        for (c, d) in &decisions {
            if d.action == "exit" {
                let p = self
                    .state
                    .portfolio
                    .positions
                    .get(c)
                    .with_context(|| format!("missing exit position for {c}"))?;
                self.trade(
                    markets,
                    markets
                        .get(c)
                        .with_context(|| format!("missing exit market for {c}"))?,
                    p.direction != "losh",
                    true,
                    now,
                    &d.reason,
                )?;
            }
        }
        self.observe(markets, now);
        for (c, d) in decisions {
            let m = markets
                .get(&c)
                .with_context(|| format!("missing decision market for {c}"))?;
            if d.action.starts_with("enter_") && self.state.residuals.is_empty() {
                let r = &self.cfg.risk;
                let ts = m.snap.ts_ms;
                let count = self
                    .confirm
                    .get(&c)
                    .filter(|(action, last, _)| {
                        action == &d.action
                            && (r.confirm_min_gap_ms..=r.confirm_max_gap_ms).contains(&(ts - last))
                    })
                    .map_or(1, |(_, _, n)| n + 1);
                if count >= r.confirm_snapshots {
                    self.confirm.remove(&c);
                    self.trade(markets, m, d.action == "enter_losh", false, now, &d.reason)?;
                } else {
                    self.confirm
                        .insert(c.clone(), (d.action.clone(), ts, count));
                }
            } else {
                self.confirm.remove(&c);
            }
            self.signals.push((c, d));
        }
        Ok(())
    }
}
