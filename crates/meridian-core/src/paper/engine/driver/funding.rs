use super::{Engine, PendingFunding};
use crate::{paper::market::Markets, timeutil::HOUR_MS};
use serde_json::json;

impl Engine {
    pub fn settlement_coins(&self) -> std::collections::BTreeSet<String> {
        self.state
            .portfolio
            .positions
            .keys()
            .cloned()
            .chain(self.state.pending_okx.iter().map(|p| p.coin.clone()))
            .chain(self.state.pending_hl.iter().map(|p| p.coin.clone()))
            .collect()
    }
    pub(super) fn settle(&mut self, markets: &Markets, now: i64) {
        let prev = self.state.prev_ms;
        let w = &mut self.state.portfolio;
        for (c, p) in &mut w.positions {
            let Some(m) = markets.get(c) else { continue };
            let prev = self
                .state
                .funding_cursor
                .insert(c.clone(), now)
                .unwrap_or(prev)
                .max(p.opened_ms);
            let s = &m.snap;
            let sign = p.sign();
            let scheduled = self.state.next_okx.get(c).copied();
            let due: std::collections::BTreeSet<_> = m
                .settled_okx
                .keys()
                .copied()
                .chain(scheduled)
                .chain(s.okx_funding_time_ms)
                .chain(m.previous_okx_time)
                .filter(|t| prev < *t && *t <= now)
                .collect();
            for t in due {
                // Paper notional uses the first observed mark at the boundary. Allow modest
                // host-vs-exchange clock skew while still requiring the mark near settlement.
                let mark_ms = m
                    .okx_mark_ms
                    .filter(|ms| (*ms).abs_diff(t) <= 60_000 && *ms <= now.saturating_add(5_000));
                if let Some(mark) = s.okx_mark.filter(|px| *px > 0. && mark_ms.is_some()) {
                    if !self.state.pending_okx.iter().any(|existing| {
                        existing.coin == *c
                            && existing.opened_ms == p.opened_ms
                            && existing.settlement_ms == t
                    }) {
                        self.state.pending_okx.push(PendingFunding {
                            coin: c.clone(),
                            opened_ms: p.opened_ms,
                            settlement_ms: t,
                            signed_qty: -sign * p.qty,
                            mark,
                            mark_ms,
                        });
                    }
                } else {
                    self.events.push(json!({"type":"funding_gap","venue":"okx","coin":c,"settlement_ms":t,"status":"INVALID_DECLARED_GAP","amount":null,"reason":"missing_boundary_mark"}));
                }
            }
            if let Some(t) = s.okx_funding_time_ms.filter(|t| *t > now) {
                self.state.next_okx.insert(c.clone(), t);
            }
            if now / HOUR_MS > prev / HOUR_MS {
                // A snapshot can price the latest boundary only. Older hours lack a contemporaneous oracle.
                let latest_hour = (now / HOUR_MS) * HOUR_MS;
                if now / HOUR_MS - prev / HOUR_MS > 1 {
                    self.events.push(json!({"type":"funding_gap","venue":"hl","coin":c,"from_ms":prev,"to_ms":latest_hour,"status":"INVALID_DECLARED_GAP","amount":null,"reason":"missing_boundary_oracle"}));
                }
                let oracle_ms = m.hl_oracle_ms.filter(|ms| {
                    (*ms).abs_diff(latest_hour) <= 60_000 && *ms <= now.saturating_add(5_000)
                });
                if let Some(oracle) = s.hl_oracle.filter(|px| *px > 0. && oracle_ms.is_some()) {
                    if !self.state.pending_hl.iter().any(|existing| {
                        existing.coin == *c
                            && existing.opened_ms == p.opened_ms
                            && existing.settlement_ms == latest_hour
                    }) {
                        self.state.pending_hl.push(PendingFunding {
                            coin: c.clone(),
                            opened_ms: p.opened_ms,
                            settlement_ms: latest_hour,
                            signed_qty: sign * p.qty,
                            mark: oracle,
                            mark_ms: oracle_ms,
                        });
                    }
                } else {
                    self.events.push(json!({"type":"funding_gap","venue":"hl","coin":c,"settlement_ms":latest_hour,"status":"INVALID_DECLARED_GAP","amount":null,"reason":"missing_boundary_oracle"}));
                }
            }
        }
        const PENDING_MAX_AGE_MS: i64 = 7 * 24 * HOUR_MS;
        self.state.pending_okx.retain(|p| {
            let Some(rate) = markets.get(&p.coin).and_then(|m| m.settled_okx.get(&p.settlement_ms))
            else {
                if now.saturating_sub(p.settlement_ms) > PENDING_MAX_AGE_MS {
                    self.events.push(json!({"type":"funding_gap","venue":"okx","coin":p.coin,"settlement_ms":p.settlement_ms,"status":"INVALID_DECLARED_GAP","amount":null,"reason":"settlement_history_expired"}));
                    return false;
                }
                return true;
            };
            let amount = p.signed_qty * p.mark * rate;
            w.okx_usdt += amount;
            w.funding += amount;
            if let Some(pos) = w.positions.get_mut(&p.coin).filter(|pos| pos.opened_ms == p.opened_ms) {
                pos.funding += amount;
            }
            self.events.push(json!({"type":"funding_okx","coin":p.coin,"settlement_ms":p.settlement_ms,"amount":amount,"realized_rate":rate,"paper_mark":p.mark,"mark_ms":p.mark_ms}));
            false
        });
        self.state.pending_hl.retain(|p| {
            let Some(rate) = markets.get(&p.coin).and_then(|m| m.settled_hl.get(&p.settlement_ms))
            else {
                if now.saturating_sub(p.settlement_ms) > PENDING_MAX_AGE_MS {
                    self.events.push(json!({"type":"funding_gap","venue":"hl","coin":p.coin,"settlement_ms":p.settlement_ms,"status":"INVALID_DECLARED_GAP","amount":null,"reason":"settlement_history_expired"}));
                    return false;
                }
                return true;
            };
            let amount = p.signed_qty * p.mark * rate;
            w.hl_usdc += amount;
            w.funding += amount * self.fx;
            if let Some(pos) = w.positions.get_mut(&p.coin).filter(|pos| pos.opened_ms == p.opened_ms) {
                pos.funding += amount * self.fx;
            }
            self.events.push(json!({"type":"funding_hl","coin":p.coin,"settlement_ms":p.settlement_ms,"amount":amount,"realized_rate":rate,"paper_oracle":p.mark,"oracle_ms":p.mark_ms}));
            false
        });
        if w.positions.keys().all(|coin| markets.contains_key(coin)) {
            self.state.prev_ms = now;
        }
    }
}
