//! Pure zero-IO non-linear L2 order-book impact & capacity ladder evaluator.

use crate::{global::venues::util::vwap_fill_price, types::Level};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_LADDER_USD: [f64; 7] = [
    1_000., 5_000., 10_000., 25_000., 50_000., 100_000., 250_000.,
];

#[derive(Clone, Debug)]
pub struct PairBookInput {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub long_fee_bps: f64,
    pub short_fee_bps: f64,
    pub live_funding_apr_pct: Option<f64>,
    pub long_ask_levels_usd: Vec<Level>,
    pub short_bid_levels_usd: Vec<Level>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ImpactRung {
    pub notional_usd: f64,
    pub filled: bool,
    pub long_vwap: Option<f64>,
    pub short_vwap: Option<f64>,
    pub exec_spread_bps: Option<f64>,
    pub market_impact_bps: Option<f64>,
    pub round_trip_all_in_bps: Option<f64>,
    pub capacity_net_apr_pct: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PairCapacityReport {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub long_fee_bps: f64,
    pub short_fee_bps: f64,
    pub live_funding_apr_pct: Option<f64>,
    pub top_spread_bps: Option<f64>,
    pub long_visible_depth_usd: f64,
    pub short_visible_depth_usd: f64,
    pub max_capacity_within_impact_usd: f64,
    pub max_profitable_capacity_usd: f64,
    pub rungs: Vec<ImpactRung>,
}

fn visible_depth(levels: &[Level]) -> f64 {
    levels
        .iter()
        .filter(|l| l.px.is_finite() && l.sz_base.is_finite() && l.px > 0. && l.sz_base > 0.)
        .map(|l| l.px * l.sz_base)
        .sum()
}

/// Evaluate exact non-linear L2 VWAP impact across a strictly increasing notional ladder.
pub fn evaluate_pair_impact(
    input: &PairBookInput,
    ladder_usd: &[f64],
    max_impact_bps: f64,
    hold_days: f64,
) -> Result<PairCapacityReport> {
    ensure!(!ladder_usd.is_empty(), "ladder must not be empty");
    ensure!(
        ladder_usd.iter().all(|n| n.is_finite() && *n > 0.)
            && ladder_usd.windows(2).all(|w| w[0] < w[1]),
        "ladder notionals must be strictly increasing and positive"
    );
    ensure!(
        max_impact_bps.is_finite() && max_impact_bps >= 0.,
        "max-impact-bps must be finite and nonnegative"
    );
    ensure!(
        hold_days.is_finite() && hold_days > 0.,
        "hold-days must be finite and positive"
    );
    ensure!(
        input.long_fee_bps.is_finite()
            && input.long_fee_bps >= 0.
            && input.short_fee_bps.is_finite()
            && input.short_fee_bps >= 0.,
        "fees must be finite and nonnegative"
    );

    let top_long = input.long_ask_levels_usd.first().map(|l| l.px);
    let top_short = input.short_bid_levels_usd.first().map(|l| l.px);
    let top_spread_bps = match (top_long, top_short) {
        (Some(la), Some(sb)) if la > 0. && sb > 0. => Some((sb / la - 1.) * 10_000.),
        _ => None,
    };

    let mut max_within_impact = 0.;
    let mut max_profitable = 0.;
    let mut rungs = Vec::with_capacity(ladder_usd.len());

    for &notional in ladder_usd {
        let long_fill = vwap_fill_price(&input.long_ask_levels_usd, notional);
        let short_fill = vwap_fill_price(&input.short_bid_levels_usd, notional);
        if let (Some(lf), Some(sf), Some(top)) = (long_fill, short_fill, top_spread_bps) {
            let exec_spread = (sf.average_price / lf.average_price - 1.) * 10_000.;
            let raw_impact = (top - exec_spread).max(0.);
            let impact = if raw_impact < 1e-12 { 0. } else { raw_impact };
            let rt_bps = 2. * (input.long_fee_bps + input.short_fee_bps) + 2. * impact;
            let net_apr = input
                .live_funding_apr_pct
                .filter(|v| v.is_finite())
                .map(|apr| apr - (rt_bps / 100.) * (365. / hold_days));
            if impact <= max_impact_bps + 1e-12 {
                max_within_impact = notional;
            }
            if net_apr.is_some_and(|v| v > 0.) {
                max_profitable = notional;
            }
            rungs.push(ImpactRung {
                notional_usd: notional,
                filled: true,
                long_vwap: Some(lf.average_price),
                short_vwap: Some(sf.average_price),
                exec_spread_bps: Some(exec_spread),
                market_impact_bps: Some(impact),
                round_trip_all_in_bps: Some(rt_bps),
                capacity_net_apr_pct: net_apr,
            });
        } else {
            rungs.push(ImpactRung {
                notional_usd: notional,
                filled: false,
                long_vwap: None,
                short_vwap: None,
                exec_spread_bps: None,
                market_impact_bps: None,
                round_trip_all_in_bps: None,
                capacity_net_apr_pct: None,
            });
        }
    }

    Ok(PairCapacityReport {
        canonical_asset: input.canonical_asset.clone(),
        long_venue: input.long_venue.clone(),
        short_venue: input.short_venue.clone(),
        long_fee_bps: input.long_fee_bps,
        short_fee_bps: input.short_fee_bps,
        live_funding_apr_pct: input.live_funding_apr_pct,
        top_spread_bps,
        long_visible_depth_usd: visible_depth(&input.long_ask_levels_usd),
        short_visible_depth_usd: visible_depth(&input.short_bid_levels_usd),
        max_capacity_within_impact_usd: max_within_impact,
        max_profitable_capacity_usd: max_profitable,
        rungs,
    })
}
