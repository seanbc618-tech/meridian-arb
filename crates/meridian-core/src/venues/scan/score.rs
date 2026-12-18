use super::{key, RATE_CONVENTION};
use crate::config::{entry_threshold_bps, Config};
use crate::funding::{carry_decision, known_edge_bps};
use crate::risk::round_trip_hurdle_bps;
use crate::sim::json_f64;
use crate::strategy::create_strategy;
use crate::timeutil::HOUR_MS;
use crate::types::{BookView, FundingView, StrategyContext, VenueSettlement};
use crate::venues::clock::{edge_from_projected, project_settlement, resolve_interval};
use crate::venues::costs::pair_cost;
use crate::venues::cross_sim::cfg_for;
use crate::venues::registry::{get_venue, is_locked_hl_okx};
use serde_json::{json, Map, Value};

fn row_base(mut extra: Map<String, Value>) -> Value {
    extra.insert("orders_submitted".into(), json!(false));
    extra.insert("executable_book".into(), json!(false));
    extra.insert("funding_rate_convention".into(), json!(RATE_CONVENTION));
    extra.insert("missing_funding_as_zero".into(), json!(false));
    Value::Object(extra)
}

fn skip(coin: &str, left: &str, right: &str, reason: &str, detail: Option<Value>) -> Value {
    let mut m = Map::new();
    m.insert("coin".into(), json!(coin));
    m.insert("left".into(), json!(left));
    m.insert("right".into(), json!(right));
    m.insert("pair".into(), json!(format!("{left}/{right}")));
    m.insert("locked_hl_okx".into(), json!(is_locked_hl_okx(left, right)));
    m.insert("status".into(), json!("skipped"));
    m.insert("skip_reason".into(), json!(reason));
    m.insert("fresh".into(), json!(false));
    m.insert("spread_bps".into(), Value::Null);
    m.insert("basis_hurdle_bps".into(), Value::Null);
    m.insert("distance_to_basis_hurdle_bps".into(), Value::Null);
    m.insert("basis_clears".into(), Value::Null);
    m.insert("next_known_funding_bps".into(), Value::Null);
    m.insert("funding_hurdle_bps".into(), Value::Null);
    m.insert("distance_to_funding_hurdle_bps".into(), Value::Null);
    m.insert("funding_clears".into(), Value::Null);
    m.insert("funding_known".into(), json!(false));
    if let Some(detail) = detail {
        m.insert("detail".into(), detail);
    }
    row_base(m)
}

fn comparison_price(
    raw: f64,
    quote: &str,
    other: &str,
    fx: &Value,
) -> (Option<f64>, Option<String>) {
    if quote == other || quote == "USD" {
        return (Some(raw), None);
    }
    let rate = fx
        .get(quote)
        .and_then(|row| row.get("price"))
        .and_then(json_f64);
    match rate {
        Some(rate) if rate > 0.0 => (Some(raw * rate), None),
        _ => (None, Some(format!("missing_{}_fx", quote.to_lowercase()))),
    }
}

fn spread_bps(left: f64, right: f64) -> Option<f64> {
    let mid = (left + right) / 2.0;
    if mid == 0.0 {
        None
    } else {
        Some((left - right) / mid * 10000.0)
    }
}

fn events_of(funding: Option<&Value>) -> Option<Vec<(i64, f64)>> {
    let funding = funding?;
    if funding.get("error").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let raw = funding.get("events")?;
    if raw.is_null() {
        return None;
    }
    let mut rows = Vec::new();
    for item in raw.as_array()? {
        let arr = item.as_array()?;
        if arr.len() < 2 {
            continue;
        }
        if arr[0].is_null() || arr[1].is_null() {
            continue;
        }
        if let (Some(ts), Some(rate)) = (arr[0].as_i64(), json_f64(&arr[1])) {
            rows.push((ts, rate));
        }
    }
    rows.sort_by_key(|r| r.0);
    Some(rows)
}

fn project(funding: Option<&Value>, now_ms: i64, venue: &str) -> Value {
    let note = funding
        .and_then(|f| f.get("note"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let error = funding.and_then(|f| f.get("error")).cloned();
    let Some(events) = events_of(funding) else {
        let note = if !note.is_empty() {
            note.to_string()
        } else {
            error
                .as_ref()
                .and_then(|v| v.as_str())
                .unwrap_or(&format!("{venue} funding history was not read"))
                .to_string()
        };
        return json!({"rate": null, "next_ms": null, "interval_hours": null, "interval_source": "missing", "note": note, "error": error});
    };
    let mut published = funding
        .and_then(|f| f.get("published_interval_hours"))
        .and_then(json_f64);
    if published.is_none() {
        published = get_venue(venue)
            .ok()
            .and_then(|v| v.published_interval_hours);
    }
    let times: Vec<i64> = events.iter().map(|(t, _)| *t).collect();
    let (interval, source) = resolve_interval(published, &times);
    let (rate, nxt) = project_settlement(&events, now_ms, interval);
    json!({"rate": rate, "next_ms": nxt, "interval_hours": interval, "interval_source": source, "note": note, "error": error})
}

fn funding_edge(now_ms: i64, left: &Value, right: &Value) -> Value {
    let both_rates = left.get("rate").and_then(json_f64).is_some()
        && right.get("rate").and_then(json_f64).is_some();
    let both_clocks = left.get("interval_hours").and_then(json_f64).is_some()
        && right.get("interval_hours").and_then(json_f64).is_some()
        && left.get("next_ms").and_then(|v| v.as_i64()).is_some()
        && right.get("next_ms").and_then(|v| v.as_i64()).is_some();
    if !both_rates || !both_clocks {
        let note = [
            left.get("note").and_then(|v| v.as_str()).unwrap_or(""),
            right.get("note").and_then(|v| v.as_str()).unwrap_or(""),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
        return json!({"known": false, "scored": false, "best_bps": null, "direction": null, "note": note});
    }
    let edge = edge_from_projected(
        now_ms,
        24 * HOUR_MS,
        left.get("rate").and_then(json_f64),
        left.get("next_ms").and_then(|v| v.as_i64()),
        left.get("interval_hours").and_then(json_f64),
        right.get("rate").and_then(json_f64),
        right.get("next_ms").and_then(|v| v.as_i64()),
        right.get("interval_hours").and_then(json_f64),
    );
    let scored = edge.scored_left || edge.scored_right;
    json!({
        "known": true,
        "scored": scored,
        "best_bps": if scored { Some(edge.best_bps) } else { None },
        "direction": if scored { Some(edge.direction) } else { None },
        "note": "",
    })
}

fn distance(hurdle: Option<f64>, magnitude: Option<f64>) -> Option<f64> {
    Some(hurdle? - magnitude?)
}

pub(super) fn scan_one(
    cfg: &Config,
    coin: &str,
    left: &str,
    right: &str,
    quotes: &Map<String, Value>,
    fundings: &Map<String, Value>,
    fx: &Value,
    now_ms: i64,
    symbols: &Value,
) -> Value {
    let left_symbol = symbols
        .get(coin)
        .and_then(|c| c.get(left))
        .and_then(|v| v.as_str());
    let right_symbol = symbols
        .get(coin)
        .and_then(|c| c.get(right))
        .and_then(|v| v.as_str());
    let (Some(left_symbol), Some(right_symbol)) = (left_symbol, right_symbol) else {
        return skip(coin, left, right, "no_symbol_for_coin", None);
    };
    let lq = quotes.get(&key(left, coin));
    let rq = quotes.get(&key(right, coin));
    let usable = |q: &&Value| {
        q.get("error").is_none_or(Value::is_null)
            && q.get("price")
                .and_then(json_f64)
                .is_some_and(|px| px.is_finite() && px > 0.)
    };
    let Some(lq) = lq.filter(usable) else {
        let detail = lq.and_then(|q| {
            q.get("error")
                .cloned()
                .filter(|v| !v.is_null())
                .or_else(|| q.get("freshness").cloned())
        });
        return skip(coin, left, right, "missing_left_quote", detail);
    };
    let Some(rq) = rq.filter(usable) else {
        let detail = rq.and_then(|q| {
            q.get("error")
                .cloned()
                .filter(|v| !v.is_null())
                .or_else(|| q.get("freshness").cloned())
        });
        return skip(coin, left, right, "missing_right_quote", detail);
    };
    if !lq.get("fresh").and_then(|v| v.as_bool()).unwrap_or(false)
        || !rq.get("fresh").and_then(|v| v.as_bool()).unwrap_or(false)
    {
        return skip(coin, left, right, "stale_quote", None);
    }
    let (left_px, left_fx) = comparison_price(
        json_f64(&lq["price"]).unwrap_or(0.0),
        lq["quote_ccy"].as_str().unwrap_or(""),
        rq["quote_ccy"].as_str().unwrap_or(""),
        fx,
    );
    let (right_px, right_fx) = comparison_price(
        json_f64(&rq["price"]).unwrap_or(0.0),
        rq["quote_ccy"].as_str().unwrap_or(""),
        lq["quote_ccy"].as_str().unwrap_or(""),
        fx,
    );
    if let Some(reason) = left_fx.or(right_fx) {
        return skip(coin, left, right, &reason, None);
    }
    let (Some(left_px), Some(right_px)) = (left_px, right_px) else {
        return skip(coin, left, right, "missing_fx", None);
    };
    let Some(mut spread) = spread_bps(left_px, right_px) else {
        return skip(coin, left, right, "bad_spread", None);
    };
    let left_proj = project(fundings.get(&key(left, coin)), now_ms, left);
    let right_proj = project(fundings.get(&key(right, coin)), now_ms, right);
    let funding = funding_edge(now_ms, &left_proj, &right_proj);
    let mut common = Map::new();
    common.insert("coin".into(), json!(coin));
    common.insert("left".into(), json!(left));
    common.insert("right".into(), json!(right));
    common.insert("pair".into(), json!(format!("{left}/{right}")));
    common.insert("locked_hl_okx".into(), json!(is_locked_hl_okx(left, right)));
    common.insert("status".into(), json!("scanned"));
    common.insert("skip_reason".into(), Value::Null);
    common.insert("fresh".into(), json!(true));
    common.insert("left_symbol".into(), json!(left_symbol));
    common.insert("right_symbol".into(), json!(right_symbol));
    common.insert("left_price".into(), lq["price"].clone());
    common.insert("right_price".into(), rq["price"].clone());
    common.insert(
        "left_price_kind".into(),
        lq.get("price_kind").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "right_price_kind".into(),
        rq.get("price_kind").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "left_quote".into(),
        lq.get("quote_ccy").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "right_quote".into(),
        rq.get("quote_ccy").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "fx_applied".into(),
        json!(lq.get("quote_ccy") != rq.get("quote_ccy")),
    );
    common.insert(
        "left_freshness".into(),
        lq.get("freshness").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "right_freshness".into(),
        rq.get("freshness").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "left_age_ms".into(),
        lq.get("age_ms").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "right_age_ms".into(),
        rq.get("age_ms").cloned().unwrap_or(Value::Null),
    );
    common.insert("left_funding_rate".into(), left_proj["rate"].clone());
    common.insert("right_funding_rate".into(), right_proj["rate"].clone());
    common.insert("left_next_funding_ms".into(), left_proj["next_ms"].clone());
    common.insert(
        "right_next_funding_ms".into(),
        right_proj["next_ms"].clone(),
    );
    common.insert(
        "left_interval_hours".into(),
        left_proj["interval_hours"].clone(),
    );
    common.insert(
        "right_interval_hours".into(),
        right_proj["interval_hours"].clone(),
    );
    common.insert("funding_known".into(), funding["known"].clone());
    common.insert("funding_scored".into(), funding["scored"].clone());
    common.insert(
        "funding_direction".into(),
        funding.get("direction").cloned().unwrap_or(Value::Null),
    );
    common.insert(
        "funding_note".into(),
        json!(funding.get("note").and_then(|v| v.as_str()).unwrap_or("")),
    );
    if is_locked_hl_okx(left, right) {
        let basis_hurdle = entry_threshold_bps(cfg, coin);
        let funding_hurdle = round_trip_hurdle_bps(cfg, Some(&Map::new())).unwrap_or(27.0);
        let basis_clears = spread.abs() + 1e-12 >= basis_hurdle;
        let (next_bps, funding_clears) = if funding["scored"].as_bool().unwrap_or(false)
            && funding.get("best_bps").and_then(json_f64).is_some()
        {
            let okx_side = if left == "okx" {
                &left_proj
            } else {
                &right_proj
            };
            let hl_side = if left == "hl" {
                &left_proj
            } else {
                &right_proj
            };
            let edge = known_edge_bps(
                now_ms,
                24 * HOUR_MS,
                okx_side.get("rate").and_then(json_f64),
                okx_side.get("next_ms").and_then(|v| v.as_i64()),
                okx_side.get("interval_hours").and_then(json_f64),
                hl_side.get("rate").and_then(json_f64),
                hl_side.get("next_ms").and_then(|v| v.as_i64()),
            );
            let clears = edge.best_bps + 1e-12 >= funding_hurdle && edge.best_bps > 0.0;
            (Some(edge.best_bps), Some(clears))
        } else {
            (None, None)
        };
        common.insert("spread_bps".into(), json!(spread));
        common.insert("next_known_funding_bps".into(), json!(next_bps));
        common.insert("plugin_intents_discarded".into(), json!(0));
        common.insert("basis_hurdle_bps".into(), json!(basis_hurdle));
        common.insert(
            "basis_hurdle_source".into(),
            json!("locked_entry_threshold"),
        );
        common.insert("basis_hurdle_formula".into(), json!(format!("config entry threshold {} bps (32 major / 40 alt). Not the cross-venue taker formula.", crate::timeutil::py_sig4(basis_hurdle))));
        common.insert(
            "distance_to_basis_hurdle_bps".into(),
            json!(distance(Some(basis_hurdle), Some(spread.abs()))),
        );
        common.insert("basis_clears".into(), json!(basis_clears));
        common.insert("funding_hurdle_bps".into(), json!(funding_hurdle));
        common.insert(
            "funding_hurdle_source".into(),
            json!("locked_round_trip_27"),
        );
        common.insert(
            "distance_to_funding_hurdle_bps".into(),
            json!(distance(Some(funding_hurdle), next_bps)),
        );
        common.insert("funding_clears".into(), json!(funding_clears));
        common.insert("plugin".into(), json!("locked_hl_okx_thresholds"));
        common.insert("hl_okx_basis_invoked".into(), json!(false));
        return row_base(common);
    }
    let Ok(cost) = get_venue(left).and_then(|left| pair_cost(left, get_venue(right)?, None, None))
    else {
        return skip(coin, left, right, "error", Some(json!("pair_cost")));
    };
    let hurdle = cost["entry_hurdle_bps"].as_f64().unwrap_or(0.0);
    let settlements = vec![
        VenueSettlement {
            venue: left.into(),
            rate: left_proj.get("rate").and_then(json_f64),
            next_ms: left_proj.get("next_ms").and_then(|v| v.as_i64()),
            interval_hours: left_proj.get("interval_hours").and_then(json_f64),
            interval_source: left_proj["interval_source"].as_str().unwrap_or("").into(),
        },
        VenueSettlement {
            venue: right.into(),
            rate: right_proj.get("rate").and_then(json_f64),
            next_ms: right_proj.get("next_ms").and_then(|v| v.as_i64()),
            interval_hours: right_proj.get("interval_hours").and_then(json_f64),
            interval_source: right_proj["interval_source"].as_str().unwrap_or("").into(),
        },
    ];
    let books = vec![
        BookView::candle(left, left_symbol, coin, left_px, now_ms),
        BookView::candle(right, right_symbol, coin, right_px, now_ms),
    ];
    let ctx = StrategyContext {
        now_ms,
        equity: cfg.capital_usd,
        positions: Vec::new(),
        books,
        funding: vec![FundingView {
            coin: coin.into(),
            settlements,
            ..FundingView::default()
        }],
        fx: None,
    };
    let tuned_b = cfg_for(cfg, "cross_venue_basis", coin, left, right);
    let tuned_f = cfg_for(cfg, "cross_venue_funding", coin, left, right);
    let basis_intents = create_strategy("cross_venue_basis", &tuned_b)
        .ok()
        .map(|mut s| {
            s.on_start(&ctx);
            let n = s.on_bar(&ctx);
            (n, s.diagnostics())
        });
    let carry_intents = create_strategy("cross_venue_funding", &tuned_f)
        .ok()
        .map(|mut s| {
            s.on_start(&ctx);
            let n = s.on_bar(&ctx);
            (n, s.diagnostics())
        });
    let discarded = basis_intents.as_ref().map(|(n, _)| n.len()).unwrap_or(0)
        + carry_intents.as_ref().map(|(n, _)| n.len()).unwrap_or(0);
    let bdiag = basis_intents
        .as_ref()
        .and_then(|(_, d)| d.clone())
        .unwrap_or(Value::Null);
    let fdiag = carry_intents
        .as_ref()
        .and_then(|(_, d)| d.clone())
        .unwrap_or(Value::Null);
    if let Some(plugin_spread) = bdiag.get("spread_bps").and_then(json_f64) {
        spread = plugin_spread;
    }
    let basis_clears = bdiag
        .get("enter")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let (next_bps, funding_clears) = if funding["scored"].as_bool().unwrap_or(false)
        && funding.get("best_bps").and_then(json_f64).is_some()
        && fdiag
            .get("funding_known")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        (
            fdiag.get("best_bps").and_then(json_f64),
            Some(
                fdiag
                    .get("enter")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            ),
        )
    } else {
        (None, None)
    };
    common.insert("spread_bps".into(), json!(spread));
    common.insert("basis_hurdle_bps".into(), json!(hurdle));
    common.insert("basis_hurdle_source".into(), json!("pair_cost"));
    common.insert("basis_hurdle_formula".into(), cost["formula"].clone());
    common.insert(
        "distance_to_basis_hurdle_bps".into(),
        json!(distance(Some(hurdle), Some(spread.abs()))),
    );
    common.insert("basis_clears".into(), json!(basis_clears));
    common.insert("funding_hurdle_bps".into(), json!(hurdle));
    common.insert("funding_hurdle_source".into(), json!("pair_cost"));
    common.insert(
        "distance_to_funding_hurdle_bps".into(),
        json!(distance(Some(hurdle), next_bps)),
    );
    common.insert("funding_clears".into(), json!(funding_clears));
    common.insert("next_known_funding_bps".into(), json!(next_bps));
    common.insert(
        "plugin".into(),
        json!("cross_venue_basis+cross_venue_funding"),
    );
    common.insert("plugin_intents_discarded".into(), json!(discarded));
    common.insert("copied_hl_okx_gates".into(), json!(false));
    let _ = carry_decision;
    row_base(common)
}
