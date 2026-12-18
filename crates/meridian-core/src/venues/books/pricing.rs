use super::{fx_of, walk_vwap, Level};
use serde_json::Value;

fn edge_bps(sell_vwap: f64, buy_vwap: f64) -> Option<f64> {
    let mid = (sell_vwap + buy_vwap) / 2.0;
    if mid <= 0.0 || !sell_vwap.is_finite() || !buy_vwap.is_finite() {
        return None;
    }
    Some((sell_vwap - buy_vwap) / mid * 10_000.0)
}

pub(super) struct DirScore {
    pub(super) edge_bps: Option<f64>,
    pub(super) fillable: bool,
}

pub(super) fn direction(
    buy_asks: &[Level],
    sell_bids: &[Level],
    buy_quote: &str,
    sell_quote: &str,
    fx: &Value,
    notional_usd: f64,
    same_quote: bool,
) -> DirScore {
    if same_quote {
        let target = if buy_quote == "USD" {
            notional_usd
        } else {
            match fx_of(fx, buy_quote) {
                Some(fx) => notional_usd / fx.bid,
                None => {
                    return DirScore {
                        edge_bps: None,
                        fillable: false,
                    }
                }
            }
        };
        let buy = walk_vwap(buy_asks, target, Some);
        let sell = walk_vwap(sell_bids, target, Some);
        let (Some(buy), Some(sell)) = (buy, sell) else {
            return DirScore {
                edge_bps: None,
                fillable: false,
            };
        };
        return DirScore {
            edge_bps: edge_bps(sell, buy),
            fillable: true,
        };
    }
    let buy_fx = if buy_quote == "USD" {
        None
    } else {
        match fx_of(fx, buy_quote) {
            Some(v) => Some(v),
            None => {
                return DirScore {
                    edge_bps: None,
                    fillable: false,
                }
            }
        }
    };
    let sell_fx = if sell_quote == "USD" {
        None
    } else {
        match fx_of(fx, sell_quote) {
            Some(v) => Some(v),
            None => {
                return DirScore {
                    edge_bps: None,
                    fillable: false,
                }
            }
        }
    };
    let buy = walk_vwap(buy_asks, notional_usd, |px| match buy_fx {
        Some(fx) => Some(px * fx.ask),
        None => Some(px),
    });
    let sell = walk_vwap(sell_bids, notional_usd, |px| match sell_fx {
        Some(fx) => Some(px * fx.bid),
        None => Some(px),
    });
    let (Some(buy), Some(sell)) = (buy, sell) else {
        return DirScore {
            edge_bps: None,
            fillable: false,
        };
    };
    DirScore {
        edge_bps: edge_bps(sell, buy),
        fillable: true,
    }
}

pub(super) fn top_edge(
    left_bids: &[Level],
    left_asks: &[Level],
    right_bids: &[Level],
    right_asks: &[Level],
    left_quote: &str,
    right_quote: &str,
    fx: &Value,
) -> Option<f64> {
    let same = left_quote == right_quote;
    let l_ask = left_asks.first()?.px;
    let l_bid = left_bids.first()?.px;
    let r_ask = right_asks.first()?.px;
    let r_bid = right_bids.first()?.px;
    let (l_ask_c, l_bid_c, r_ask_c, r_bid_c) = if same {
        (l_ask, l_bid, r_ask, r_bid)
    } else {
        let conv = |px: f64, quote: &str, buy: bool| -> Option<f64> {
            if quote == "USD" {
                return Some(px);
            }
            let fx = fx_of(fx, quote)?;
            Some(if buy { px * fx.ask } else { px * fx.bid })
        };
        (
            conv(l_ask, left_quote, true)?,
            conv(l_bid, left_quote, false)?,
            conv(r_ask, right_quote, true)?,
            conv(r_bid, right_quote, false)?,
        )
    };
    let a = edge_bps(r_bid_c, l_ask_c);
    let b = edge_bps(l_bid_c, r_ask_c);
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        _ => None,
    }
}

pub(super) fn depth_within_bps(levels: &[Level], touch: f64, bps: f64, side: &str) -> f64 {
    if touch <= 0.0 {
        return 0.0;
    }
    let mut total = 0.0;
    for lv in levels {
        let move_bps = if side == "ask" {
            (lv.px - touch) / touch * 10_000.0
        } else {
            (touch - lv.px) / touch * 10_000.0
        };
        if move_bps <= bps + 1e-9 {
            total += lv.px * lv.sz_base;
        } else {
            break;
        }
    }
    total
}
