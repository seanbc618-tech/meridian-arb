use super::*;
use crate::{global::venues::VENUES, types::Level};

#[test]
fn all_42_venues_have_valid_transfer_latency() -> Result<()> {
    assert_eq!(VENUES.len(), 42);
    for id in VENUES {
        let h = venue_transfer_hours(id.as_str())?;
        assert!(h > 0. && h <= 24.);
    }
    assert_eq!(venue_transfer_hours("coinbase_spot")?, 24.);
    assert_eq!(venue_transfer_hours("lighter")?, 0.25);
    assert_eq!(venue_transfer_hours("binance_spot")?, 0.5);
    assert_eq!(pair_transfer_hours("hl_perp", "hl_perp")?, 0.);
    assert_eq!(pair_transfer_hours("coinbase_spot", "lighter")?, 24.);
    assert!(venue_transfer_hours("unknown_venue").is_err());
    Ok(())
}

#[test]
fn impact_ladder_is_monotonic_and_computes_exact_capacity() -> Result<()> {
    let input = PairBookInput {
        canonical_asset: "BTC".into(),
        long_venue: "mexc_spot".into(),
        short_venue: "lighter".into(),
        long_fee_bps: 5.,
        short_fee_bps: 0.,
        live_funding_apr_pct: Some(8.),
        long_ask_levels_usd: vec![
            Level {
                px: 100.,
                sz_base: 100.,
            }, // $10,000 @ 100.00
            Level {
                px: 100.10,
                sz_base: 200.,
            }, // $20,020 @ 100.10 (+10 bps)
            Level {
                px: 100.50,
                sz_base: 500.,
            }, // $50,250 @ 100.50 (+50 bps)
        ],
        short_bid_levels_usd: vec![
            Level {
                px: 100.,
                sz_base: 100.,
            }, // $10,000 @ 100.00
            Level {
                px: 99.90,
                sz_base: 200.,
            }, // $19,980 @ 99.90 (-10 bps)
            Level {
                px: 99.50,
                sz_base: 500.,
            }, // $49,750 @ 99.50 (-50 bps)
        ],
    };
    let r = evaluate_pair_impact(&input, &[1_000., 10_000., 25_000., 100_000.], 10., 30.)?;
    assert_eq!(r.top_spread_bps, Some(0.));
    assert_eq!(r.rungs[0].market_impact_bps, Some(0.));
    assert_eq!(r.rungs[1].market_impact_bps, Some(0.));
    assert!(r.rungs[2].filled && r.rungs[2].market_impact_bps.unwrap_or(0.) > 10.);
    assert!(!r.rungs[3].filled);
    assert_eq!(r.max_capacity_within_impact_usd, 10_000.);
    assert!(r.max_profitable_capacity_usd >= 10_000.);
    Ok(())
}

#[test]
fn transfer_drag_reconciles_exact_dead_capital_cost() -> Result<()> {
    let input = RebalanceFrictionInput {
        instructions: vec![
            RebalanceTradeRow {
                canonical_asset: "BTC".into(),
                long_venue: "coinbase_spot".into(),
                short_venue: "lighter".into(),
                action: "open".into(),
                delta_notional_usd: 25_000.,
                estimated_cost_usd: 50.,
            },
            RebalanceTradeRow {
                canonical_asset: "ETH".into(),
                long_venue: "mexc_spot".into(),
                short_venue: "extended_perp".into(),
                action: "open".into(),
                delta_notional_usd: 25_000.,
                estimated_cost_usd: 18.75,
            },
        ],
    };
    let r = evaluate_transfer_drag(&input, FrictionConfig::default())?;
    let expected_cb_drag = 25_000. * (24. / 8760.) * 0.06;
    let expected_mexc_drag = 25_000. * (0.5 / 8760.) * 0.06;
    assert!((r.transfer_rows[0].dead_capital_drag_usd - expected_cb_drag).abs() < 1e-12);
    assert!((r.transfer_rows[1].dead_capital_drag_usd - expected_mexc_drag).abs() < 1e-12);
    assert!(
        (r.total_all_in_cost_usd - (68.75 + expected_cb_drag + expected_mexc_drag)).abs() < 1e-12
    );
    assert!((r.weighted_avg_transfer_hours.unwrap_or(0.) - 12.25).abs() < 1e-12);
    Ok(())
}
