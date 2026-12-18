use super::*;
use crate::global::venues::VENUES;

fn sample_portfolio() -> MarginPortfolio {
    MarginPortfolio {
        capital_usd: 100_000.,
        allocated_capital_usd: 60_000.,
        allocations: vec![
            MarginAllocation {
                canonical_asset: "BTC".into(),
                long_venue: "mexc_spot".into(),
                short_venue: "lighter".into(),
                notional_usd: 40_000.,
            },
            MarginAllocation {
                canonical_asset: "NVDA".into(),
                long_venue: "gate_perp".into(),
                short_venue: "hl_hip3_xyz".into(),
                notional_usd: 20_000.,
            },
        ],
    }
}

#[test]
fn all_42_venues_have_valid_tiers_and_spot_is_1x() -> Result<()> {
    assert_eq!(VENUES.len(), 42);
    for id in VENUES {
        let t = venue_margin_tier(id.as_str(), 10_000.)?;
        assert!(t.initial_margin_rate > 0. && t.initial_margin_rate <= 1.);
        assert!(
            t.maintenance_margin_rate >= 0. && t.maintenance_margin_rate < t.initial_margin_rate
        );
        if is_spot_venue(id.as_str()) {
            assert!(t.is_spot && t.initial_margin_rate == 1. && t.maintenance_margin_rate == 0.);
        }
    }
    assert!(venue_margin_tier("hl_hip3_xyz", 10_000.)?.tier == 1);
    assert!(venue_margin_tier("unknown_venue", 10_000.).is_err());
    Ok(())
}

#[test]
fn exact_liquidation_formulas_and_spot_asymmetry() -> Result<()> {
    let report = evaluate_margin(&sample_portfolio(), MarginConfig::default())?;
    assert!(!report.orders_submitted);
    assert_eq!(report.positions.len(), 2);

    // Spot-Perp: long = 100% cash ($40k), short = 3x perp ($13,333.33), mmr = 0.5%
    let btc = &report.positions[0];
    assert!(btc.long_is_spot);
    assert_eq!(btc.long_margin_usd, 40_000.);
    assert_eq!(btc.long_liq_distance_pct, None);
    let expected_short_liq = ((1. / 3. - 0.005) / (1. + 0.005)) * 100.;
    assert!((btc.short_liq_distance_pct.unwrap_or(0.) - expected_short_liq).abs() < 1e-10);
    assert!((btc.capital_efficiency_ratio - 0.75).abs() < 1e-12);

    // Perp-Perp: long = 3x gate_perp (mmr 0.5%), short = 3x hl_hip3_xyz (mmr 2.0%)
    let nvda = &report.positions[1];
    assert!(!nvda.long_is_spot);
    let expected_long_liq = ((1. / 3. - 0.005) / (1. - 0.005)) * 100.;
    let expected_rwa_short_liq = ((1. / 3. - 0.02) / (1. + 0.02)) * 100.;
    assert!((nvda.long_liq_distance_pct.unwrap_or(0.) - expected_long_liq).abs() < 1e-10);
    assert!((nvda.short_liq_distance_pct.unwrap_or(0.) - expected_rwa_short_liq).abs() < 1e-10);
    assert!(report.all_within_liq_buffer);
    Ok(())
}

#[test]
fn rally_shock_triggers_short_liquidation_and_crash_spares_spot() -> Result<()> {
    let report = evaluate_margin(&sample_portfolio(), MarginConfig::default())?;
    let rally_20 = &report.directional_shocks[0];
    let rally_35 = &report.directional_shocks[1];
    let rally_50 = &report.directional_shocks[2];
    assert_eq!(rally_20.legs_liquidated, 0);
    assert_eq!(rally_35.legs_liquidated, 2);
    assert_eq!(rally_50.legs_liquidated, 2);
    assert!(rally_50.maintenance_deficit_usd > rally_35.maintenance_deficit_usd);
    assert!(rally_35.initial_topup_usd > rally_20.initial_topup_usd);

    // Crash -50%: only the 1 long-perp leg (NVDA gate_perp) liquidates; BTC spot is immune.
    let crash_50 = &report.directional_shocks[5];
    assert_eq!(crash_50.legs_liquidated, 1);
    Ok(())
}

#[test]
fn rejects_spot_short_and_invalid_config() {
    let mut bad = sample_portfolio();
    bad.allocations[0].short_venue = "binance_spot".into();
    assert!(evaluate_margin(&bad, MarginConfig::default()).is_err());
    assert!(evaluate_margin(
        &sample_portfolio(),
        MarginConfig {
            perp_target_leverage: 1.,
            ..Default::default()
        }
    )
    .is_err());
    assert!(evaluate_margin(
        &sample_portfolio(),
        MarginConfig {
            rally_shock_pcts: [30., 20., 50.],
            ..Default::default()
        }
    )
    .is_err());
}
