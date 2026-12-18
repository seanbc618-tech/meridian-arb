use super::{Engine, Position};
use crate::{
    config::planned_notional,
    paper::{
        execution::{execute, Venue},
        market::{Market, Markets},
    },
    portfolio::Portfolio,
};
use anyhow::{ensure, Context, Result};
use serde_json::json;

impl Engine {
    fn available_margin(&self, markets: &Markets) -> Result<Portfolio> {
        let wallet = &self.state.portfolio;
        let mut free = Portfolio::new(&self.cfg);
        free.okx_usdt = wallet.okx_usdt;
        free.hl_usdc = wallet.hl_usdc;
        for (coin, pos) in &wallet.positions {
            let m = markets.get(coin).context("held contract has no snapshot")?;
            let s = &m.snap;
            let okx = s.okx_mark.context("missing OKX mark for held contract")?;
            let hl = s.hl_oracle.context("missing HL oracle for held contract")?;
            let (_, margin) =
                free.check_liq_buffer(coin, pos.qty, okx, hl, &m.okx_tiers, &m.hl_tiers)?;
            let (o, h) = if pos.sign() > 0. {
                pos.pnl(s.okx_bid, s.hl_ask)
            } else {
                pos.pnl(s.okx_ask, s.hl_bid)
            };
            // Reserve each isolated position's current initial margin and MMR buffer.
            // Unrealized losses reduce available cash. Unrealized gains stay isolated.
            free.okx_usdt += o.min(0.) - pos.qty * okx * margin.okx_required;
            free.hl_usdc += h.min(0.) - pos.qty * hl * margin.hl_required;
        }
        Ok(free)
    }

    fn opening_qty(&self, markets: &Markets, m: &Market, losh: bool) -> Result<f64> {
        let s = &m.snap;
        let mut free = self.available_margin(markets)?;
        let okx_mark = s.okx_mark.context("missing OKX mark")?;
        let hl_oracle = s.hl_oracle.context("missing HL oracle")?;
        ensure!(okx_mark > 0. && hl_oracle > 0., "non-positive margin price");
        let planned = planned_notional(&self.cfg)?;
        let (mut qty, _) = free.size_for_hedge(
            &s.coin,
            okx_mark,
            hl_oracle,
            &m.okx_tiers,
            &m.hl_tiers,
            planned,
        )?;
        if qty <= 0. {
            return Ok(0.);
        }
        // Reserve fees and immediate close-side marking loss at the full candidate size.
        // A smaller taker order can only improve its VWAP on an ordered book.
        let preview = execute(s, losh, qty, &self.cfg, 0, 0, false);
        if !preview.hedged {
            return Ok(0.);
        }
        let mut okx = okx_mark;
        let mut hl = hl_oracle;
        for f in preview.fills {
            let close = match (f.venue, f.buy) {
                (Venue::Okx, true) => s.okx_bid,
                (Venue::Okx, false) => s.okx_ask,
                (Venue::Hl, true) => s.hl_bid,
                (Venue::Hl, false) => s.hl_ask,
            };
            let loss = (if f.buy { f.px - close } else { close - f.px }).max(0.) * qty + f.fee;
            match f.venue {
                Venue::Okx => {
                    free.okx_usdt -= loss;
                    okx = okx.max(f.px);
                }
                Venue::Hl => {
                    free.hl_usdc -= loss;
                    hl = hl.max(f.px);
                }
            }
        }
        qty = qty.min(
            free.size_for_hedge(&s.coin, okx, hl, &m.okx_tiers, &m.hl_tiers, planned)?
                .0,
        );
        Ok(qty)
    }
    pub(super) fn trade(
        &mut self,
        markets: &Markets,
        m: &Market,
        losh: bool,
        closing: bool,
        now: i64,
        reason: &str,
    ) -> Result<()> {
        let s = &m.snap;
        let c = &s.coin;
        let w = &self.state.portfolio;
        let qty = if closing {
            w.positions
                .get(c)
                .with_context(|| format!("missing position for {c}"))?
                .qty
        } else {
            if !self.state.risk.can_open().0
                || w.positions.len() as i64 >= self.cfg.risk.max_concurrent_symbols
            {
                return Ok(());
            }
            match self.opening_qty(markets, m, losh) {
                Ok(q) if q > 0. => q,
                other => {
                    self.events.push(json!({"type":"skip_open","coin":c,"reason":other.err().map(|e|e.to_string()).unwrap_or_else(||"liq_buffer_or_qty".into())}));
                    return Ok(());
                }
            }
        };
        if !self.state.residuals.is_empty() {
            return Ok(());
        }
        if [&s.okx_book, &s.hl_book].iter().any(|b| {
            b.request_sent_ms.or(b.ts_ms).is_none_or(|ts| {
                !(0..=crate::config::quote_freshness_ms(&self.cfg)).contains(&(now - ts))
            })
        }) {
            self.events
                .push(json!({"type":"skip_execution","coin":c,"reason":"stale_book"}));
            return Ok(());
        }
        let ex = execute(s, losh, qty, &self.cfg, 0, 0, false);
        let w = &mut self.state.portfolio;
        for f in &ex.fills {
            match f.venue {
                Venue::Okx => {
                    w.okx_usdt -= f.fee;
                    w.fees += f.fee
                }
                Venue::Hl => {
                    w.hl_usdc -= f.fee;
                    w.fees += f.fee * self.fx
                }
            }
        }
        self.events.push(json!({"type":"exec","coin":c,"fills":ex.fills,"reason":ex.reason,"residual":ex.residual}));
        if !ex.hedged {
            if let [a, b] = &ex.fills[..] {
                let pnl = (b.px - a.px) * qty * if a.buy { 1. } else { -1. };
                match a.venue {
                    Venue::Okx => {
                        w.okx_usdt += pnl;
                        w.spread_pnl += pnl
                    }
                    Venue::Hl => {
                        w.hl_usdc += pnl;
                        w.spread_pnl += pnl * self.fx
                    }
                }
            }
            if ex.residual {
                self.state.residuals.extend(ex.fills);
                self.state.risk.hard_circuit = true;
                self.state.risk.hard_reason = format!("unflattened leg {c}");
            }
            return Ok(());
        }
        let ok = ex
            .fills
            .iter()
            .find(|f| f.venue == Venue::Okx)
            .context("missing OKX fill")?;
        let hl = ex
            .fills
            .iter()
            .find(|f| f.venue == Venue::Hl)
            .context("missing HL fill")?;
        if closing {
            self.state.funding_cursor.remove(c);
            self.state.next_okx.remove(c);
            let p = w.positions.remove(c).context("missing position")?;
            let (o, h) = p.pnl(ok.px, hl.px);
            w.okx_usdt += o;
            w.hl_usdc += h;
            w.spread_pnl += o + h * self.fx;
            self.events
                .push(json!({"type":"close","coin":c,"reason":reason,"spread":o+h*self.fx}));
        } else {
            let direction = if losh { "losh" } else { "lhso" };
            let edge = if losh {
                s.okx_ask - s.hl_bid
            } else {
                s.hl_ask - s.okx_bid
            };
            let entry_exec_bps = edge * 20000. / (s.okx_mid + s.hl_mid);
            if let Some(t) = s.okx_funding_time_ms.filter(|t| *t > now) {
                self.state.next_okx.insert(c.clone(), t);
            }
            w.positions.insert(
                c.clone(),
                Position {
                    direction: direction.into(),
                    qty,
                    opened_ms: now,
                    entry_exec_bps,
                    okx_entry_px: ok.px,
                    hl_entry_px: hl.px,
                    fees: ok.fee + hl.fee * self.fx,
                    funding: 0.,
                },
            );
            self.events.push(json!({"type":"open","coin":c,"direction":direction,"qty":qty,"entry_exec_bps":entry_exec_bps}));
        }
        Ok(())
    }
}
