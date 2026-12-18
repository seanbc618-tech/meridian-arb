use super::pricing::{depth_within_bps, direction, top_edge};
use super::{fx_of, level, pos, Level};
use crate::config::{entry_threshold_bps, quote_freshness_ms, Config};
use crate::risk::{assert_shared_caps, per_venue_notional};
use crate::sim::{json_f64, json_i64};
use crate::timeutil::py_sig4;
use crate::universe::is_banned_from_cfg;
use crate::venues::costs::pair_cost;
use crate::venues::cross_sim::{ordered_pair_or_sorted, PAIRS};
use crate::venues::registry::{get_venue, is_locked_hl_okx};
use anyhow::Result;
use serde_json::{json, Map, Value};

const BOOK_NOTE: &str = "public bid/ask snapshot; not an hourly close, mark, last, or oracle";

fn book_side(book: &Value, side: &str) -> Vec<Level> {
    book.get(side)
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let arr = row.as_array()?;
                    level(pos(arr.first()), pos(arr.get(1)), 1.0)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn skip_row(coin: &str, left: &str, right: &str, reason: &str, hurdle: Option<f64>) -> Value {
    json!({
        "coin": coin,
        "left": left,
        "right": right,
        "pair": format!("{left}/{right}"),
        "status": "skipped",
        "skip_reason": reason,
        "executable_book": false,
        "price_kind": "bid_ask",
        "hurdle_bps": hurdle,
        "clears_shared_notional": false,
        "orders_submitted": false,
        "maker_not_used": true,
        "fill_rule": "no fill; bucket skipped",
    })
}

fn load_book<'a>(books: &'a Map<String, Value>, venue: &str, coin: &str) -> Option<&'a Value> {
    books.get(&format!("{venue}|{coin}"))
}

/// Score already-normalized books. Sizes are base coin. Prices are the venue quote.
pub fn score_books(
    cfg: &Config,
    books: &Map<String, Value>,
    fx: &Value,
    now_ms: i64,
    coins: &[String],
) -> Result<Value> {
    assert_shared_caps(cfg)?;
    let notional = per_venue_notional(cfg, None)?;
    let fresh_ms = quote_freshness_ms(cfg);
    let mut rows = Vec::new();
    let mut locked_rows = Vec::new();
    for coin in coins {
        if is_banned_from_cfg(coin, cfg) {
            continue;
        }
        for (left_name, right_name) in PAIRS {
            if is_locked_hl_okx(left_name, right_name) {
                rows.push(skip_row(
                    coin,
                    left_name,
                    right_name,
                    "locked_hl_okx_refused",
                    None,
                ));
                continue;
            }
            rows.push(score_pair(
                cfg, books, fx, now_ms, fresh_ms, notional, coin, left_name, right_name, false,
            )?);
        }
        locked_rows.push(score_pair(
            cfg, books, fx, now_ms, fresh_ms, notional, coin, "hl", "okx", true,
        )?);
    }
    Ok(json!({
        "measurement": BOOK_NOTE,
        "executable_book": true,
        "hourly_close": false,
        "mark_last_oracle": false,
        "notional_usd_per_venue": notional,
        "notional_source": "capital_usd/2 * leverage, shared wrapper, not raised",
        "quote_freshness_ms": fresh_ms,
        "fx_rule": "Kraken public USDT/USD and USDC/USD bid/ask. Missing FX skips the bucket. 1.0 is not assumed. Same-quote pairs are not crossed through the FX spread.",
        "hurdle_rule": "Other pairs use 2*(taker_a+taker_b)+4*1+2. The 4 bp slip and 2 bp buffer stay in the hurdle even though the walk already pays the book. Locked HL+OKX uses 32 bps for BTC/ETH/SOL and 40 bps otherwise, plus the existing 2 bp depth multiple. It is not passed to cross_venue_basis or cross_venue_funding.",
        "maker_not_used": true,
        "orders_submitted": false,
        "rows": rows,
        "locked_hl_okx_rows": locked_rows,
    }))
}

fn score_pair(
    cfg: &Config,
    books: &Map<String, Value>,
    fx: &Value,
    now_ms: i64,
    fresh_ms: i64,
    notional: f64,
    coin: &str,
    left_name: &str,
    right_name: &str,
    locked_hl_okx: bool,
) -> Result<Value> {
    let (left_name, right_name) = if locked_hl_okx {
        ("hl".to_string(), "okx".to_string())
    } else {
        ordered_pair_or_sorted(left_name, right_name)
    };
    if !locked_hl_okx && is_locked_hl_okx(&left_name, &right_name) {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "locked_hl_okx_refused",
            None,
        ));
    }
    let hurdle = if locked_hl_okx {
        entry_threshold_bps(cfg, coin)
    } else {
        let cost = pair_cost(get_venue(&left_name)?, get_venue(&right_name)?, None, None)?;
        cost["entry_hurdle_bps"].as_f64().unwrap_or(0.0)
    };
    let formula = if locked_hl_okx {
        format!("locked HL+OKX entry {} bps", py_sig4(hurdle))
    } else {
        pair_cost(get_venue(&left_name)?, get_venue(&right_name)?, None, None)?["formula"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let Some(left) = load_book(books, &left_name, coin) else {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "missing_book",
            Some(hurdle),
        ));
    };
    let Some(right) = load_book(books, &right_name, coin) else {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "missing_book",
            Some(hurdle),
        ));
    };
    if left.get("error").is_some_and(|v| !v.is_null())
        || right.get("error").is_some_and(|v| !v.is_null())
    {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "book_error",
            Some(hurdle),
        ));
    }
    if left.get("size_known").and_then(|v| v.as_bool()) == Some(false)
        || right.get("size_known").and_then(|v| v.as_bool()) == Some(false)
    {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "size_unit_unknown",
            Some(hurdle),
        ));
    }
    let lq = left.get("quote").and_then(|v| v.as_str()).unwrap_or("");
    let rq = right.get("quote").and_then(|v| v.as_str()).unwrap_or("");
    if lq.is_empty() || rq.is_empty() {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "missing_quote",
            Some(hurdle),
        ));
    }
    let same = lq == rq;
    if !same || lq != "USD" {
        for quote in [lq, rq] {
            if quote != "USD" {
                let Some(top) = fx_of(fx, quote) else {
                    return Ok(skip_row(
                        coin,
                        &left_name,
                        &right_name,
                        &format!("missing_{}_fx", quote.to_lowercase()),
                        Some(hurdle),
                    ));
                };
                let need = notional / top.bid;
                if top.bid_size_quote + 1e-6 < need || top.ask_size_quote + 1e-6 < need {
                    return Ok(skip_row(
                        coin,
                        &left_name,
                        &right_name,
                        &format!("{}_fx_top_smaller_than_notional", quote.to_lowercase()),
                        Some(hurdle),
                    ));
                }
            }
        }
    }
    let lb = book_side(left, "bids");
    let la = book_side(left, "asks");
    let rb = book_side(right, "bids");
    let ra = book_side(right, "asks");
    let (Some(lb_top), Some(la_top), Some(rb_top), Some(ra_top)) =
        (lb.first(), la.first(), rb.first(), ra.first())
    else {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "empty_book",
            Some(hurdle),
        ));
    };
    if lb_top.px >= la_top.px || rb_top.px >= ra_top.px {
        return Ok(skip_row(
            coin,
            &left_name,
            &right_name,
            "crossed_book",
            Some(hurdle),
        ));
    }
    let stale = |book: &Value| -> (bool, Value) {
        match book.get("exchange_ts_ms").and_then(json_i64) {
            Some(ts) => {
                let age = now_ms - ts;
                (age > fresh_ms || age < -60_000, json!(age))
            }
            None => (false, Value::Null),
        }
    };
    let (left_stale, left_age) = stale(left);
    let (right_stale, right_age) = stale(right);
    let arrival_only = left.get("exchange_ts_ms").is_none()
        || left.get("exchange_ts_ms").is_some_and(|v| v.is_null())
        || right.get("exchange_ts_ms").is_none()
        || right.get("exchange_ts_ms").is_some_and(|v| v.is_null());
    let buy_left = direction(&la, &rb, lq, rq, fx, notional, same);
    let buy_right = direction(&ra, &lb, rq, lq, fx, notional, same);
    let best_fillable = match (
        buy_left.fillable.then_some(buy_left.edge_bps).flatten(),
        buy_right.fillable.then_some(buy_right.edge_bps).flatten(),
    ) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        _ => None,
    };
    let top = top_edge(&lb, &la, &rb, &ra, lq, rq, fx);
    let fresh_ok = !left_stale && !right_stale;
    let volume_supports = |book: &Value| -> Option<bool> {
        let published = book.get("quote_volume_24h").and_then(json_f64)?;
        Some(published + 1e-6 >= notional)
    };
    // Published 24h volume below the shared notional does not show that this
    // venue traded the required size. A missing volume field is not a zero
    // and does not, by itself, veto the row.
    let volume_ok = volume_supports(left).unwrap_or(true) && volume_supports(right).unwrap_or(true);
    let clears =
        fresh_ok && volume_ok && best_fillable.map(|e| e + 1e-9 >= hurdle).unwrap_or(false);
    let mut depth_ok = Value::Null;
    let mut clears_with_depth = clears;
    if locked_hl_okx {
        // losh: buy OKX ask, sell HL bid. lhso: buy HL ask, sell OKX bid.
        // The books here are ordered hl (left) / okx (right) for this branch.
        let okx_touch_ask = ra.first().map(|lv| lv.px).unwrap_or(0.0);
        let okx_touch_bid = rb.first().map(|lv| lv.px).unwrap_or(0.0);
        let hl_touch_ask = la.first().map(|lv| lv.px).unwrap_or(0.0);
        let hl_touch_bid = lb.first().map(|lv| lv.px).unwrap_or(0.0);
        let okx_ask_depth = depth_within_bps(&ra, okx_touch_ask, 2.0, "ask");
        let okx_bid_depth = depth_within_bps(&rb, okx_touch_bid, 2.0, "bid");
        let hl_ask_depth = depth_within_bps(&la, hl_touch_ask, 2.0, "ask");
        let hl_bid_depth = depth_within_bps(&lb, hl_touch_bid, 2.0, "bid");
        let general = cfg.risk.depth_multiple_general;
        let sol_mult = if coin == "SOL" {
            Some(cfg.risk.sol_depth_2bps_multiple)
        } else {
            None
        };
        let to_usd = |quote: &str, amount: f64| -> Option<f64> {
            if quote == "USD" {
                return Some(amount);
            }
            Some(amount * fx_of(fx, quote)?.bid)
        };
        let hl_bid_usd = to_usd(lq, hl_bid_depth);
        let hl_ask_usd = to_usd(lq, hl_ask_depth);
        let okx_bid_usd = to_usd(rq, okx_bid_depth);
        let okx_ask_usd = to_usd(rq, okx_ask_depth);
        let need = sol_mult.unwrap_or(general) * notional;
        let losh_depth = match (okx_ask_usd, hl_bid_usd) {
            (Some(a), Some(b)) => Some(a.min(b)),
            _ => None,
        };
        let lhso_depth = match (hl_ask_usd, okx_bid_usd) {
            (Some(a), Some(b)) => Some(a.min(b)),
            _ => None,
        };
        let depth_pass = losh_depth.map(|d| d >= need - 1e-6).unwrap_or(false)
            || lhso_depth.map(|d| d >= need - 1e-6).unwrap_or(false);
        let depth_usd_known = losh_depth.is_some() && lhso_depth.is_some();
        clears_with_depth = clears && depth_pass && depth_usd_known;
        depth_ok = json!({
            "band_bps": 2.0,
            "multiple": sol_mult.unwrap_or(general),
            "need_usd": need,
            "hl_bid_depth_quote": hl_bid_depth,
            "hl_ask_depth_quote": hl_ask_depth,
            "okx_bid_depth_quote": okx_bid_depth,
            "okx_ask_depth_quote": okx_ask_depth,
            "hl_bid_depth_usd": hl_bid_usd,
            "hl_ask_depth_usd": hl_ask_usd,
            "okx_bid_depth_usd": okx_bid_usd,
            "okx_ask_depth_usd": okx_ask_usd,
            "passes_existing_depth_rule": depth_pass,
            "depth_is_quote_currency": true,
        });
    }
    let distance = best_fillable.or(top).map(|e| hurdle - e);
    let mut row = json!({
        "coin": coin,
        "left": left_name,
        "right": right_name,
        "pair": format!("{left_name}/{right_name}"),
        "status": "scored",
        "locked_hl_okx": locked_hl_okx,
        "executable_book": true,
        "price_kind": "bid_ask",
        "hourly_close": false,
        "hurdle_bps": hurdle,
        "formula": formula,
        "all_in_note": "Entry hurdle is unchanged. A clear means the walked book edge is at least that hurdle. Fees are not subtracted a second time.",
        "notional_usd": notional,
        "buy_left_sell_right_bps": buy_left.edge_bps,
        "buy_left_fillable": buy_left.fillable,
        "buy_right_sell_left_bps": buy_right.edge_bps,
        "buy_right_fillable": buy_right.fillable,
        "best_fillable_edge_bps": best_fillable,
        "top_of_book_edge_bps": top,
        "top_of_book_is_not_shared_notional": true,
        "distance_to_hurdle_bps": distance,
        "stale": left_stale || right_stale,
        "left_age_ms": left_age,
        "right_age_ms": right_age,
        "freshness": if arrival_only { "response_arrival_only" } else if left_stale || right_stale { "stale_exchange_clock" } else { "exchange_clock" },
        "clears_shared_notional": if locked_hl_okx { clears_with_depth && volume_ok } else { clears },
        "depth_2bps": depth_ok,
        "orders_submitted": false,
        "maker_not_used": true,
        "fill_rule": "walk public asks on the buy leg and bids on the sell leg until the shared per-venue notional is filled; one snapshot, not a backtest",
        "left_symbol": left.get("symbol").cloned().unwrap_or(Value::Null),
        "right_symbol": right.get("symbol").cloned().unwrap_or(Value::Null),
        "left_best_bid": lb_top.px,
        "left_best_ask": la_top.px,
        "right_best_bid": rb_top.px,
        "right_best_ask": ra_top.px,
        "left_levels": {"bids": lb.len(), "asks": la.len()},
        "right_levels": {"bids": rb.len(), "asks": ra.len()},
    });
    if let Some(obj) = row.as_object_mut() {
        obj.insert(
            "quote_volume_24h_left".into(),
            left.get("quote_volume_24h").cloned().unwrap_or(Value::Null),
        );
        obj.insert(
            "quote_volume_24h_right".into(),
            right
                .get("quote_volume_24h")
                .cloned()
                .unwrap_or(Value::Null),
        );
        obj.insert("volume_supports_shared_notional".into(), json!(volume_ok));
    }
    Ok(row)
}
