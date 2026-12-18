use super::*;
use crate::global::{margin::MarginAllocation, venues::VENUES};

fn portfolio() -> MarginPortfolio {
    MarginPortfolio {
        capital_usd: 10_000.,
        allocated_capital_usd: 3_000.,
        allocations: vec![MarginAllocation {
            canonical_asset: "BTC".into(),
            long_venue: "mexc_spot".into(),
            short_venue: "extended_perp".into(),
            notional_usd: 3_000.,
        }],
    }
}

#[test]
fn same_quote_before_faster_conversions_and_fastest_rails_first() -> Result<()> {
    let balances = BTreeMap::from([
        ("binance_spot".into(), 1_000.),
        ("gate_perp".into(), 1_500.),
        ("coinbase_spot".into(), 200.),
        ("hl_hip3_xyz".into(), 400.),
        ("hl_perp".into(), 600.),
        ("lighter".into(), 1_000.),
    ]);
    let r = plan_treasury(&portfolio(), &balances, TreasuryConfig::default())?;
    let routes: Vec<_> = r
        .transfers
        .iter()
        .map(|t| {
            (
                t.from_venue.as_str(),
                t.to_venue.as_str(),
                t.amount_usd,
                t.estimated_hours,
                t.cross_quote,
            )
        })
        .collect();
    assert_eq!(
        routes,
        [
            ("gate_perp", "mexc_spot", 1_500., 0.5, false),
            ("binance_spot", "mexc_spot", 1_000., 0.5, false),
            ("hl_hip3_xyz", "extended_perp", 400., 0.25, false),
            ("coinbase_spot", "extended_perp", 200., 24., false),
            ("hl_perp", "extended_perp", 600., 0.25, true),
            ("lighter", "mexc_spot", 500., 0.5, true),
        ]
    );
    assert!(r.fully_funded);
    assert_eq!(r.same_quote_transfer_usd, 3_100.);
    assert_eq!(r.cross_quote_transfer_usd, 1_100.);
    let dollar_hours = 3_000. * 0.5 + 1_000. * 0.25 + 200. * 24.;
    assert!(
        (r.weighted_avg_transfer_hours.context("missing hours")? - dollar_hours / 4200.).abs()
            < 1e-12
    );
    assert!((r.total_dead_capital_drag_usd - dollar_hours / 8760. * 0.06).abs() < 1e-12);
    Ok(())
}

#[test]
fn cross_quote_prefers_fast_rail_and_reports_exact_shortfall() -> Result<()> {
    let balances = BTreeMap::from([
        ("extended_perp".into(), 1_200.),
        ("coinbase_spot".into(), 900.),
        ("lighter".into(), 1_000.),
    ]);
    let r = plan_treasury(&portfolio(), &balances, TreasuryConfig::default())?;
    assert_eq!(r.transfers[0].from_venue, "lighter");
    assert_eq!(r.transfers[1].estimated_hours, 24.);
    assert_eq!(r.total_unfunded_deficit_usd, 1_100.);
    assert!(!r.fully_funded);
    Ok(())
}

#[test]
fn cash_spot_and_tiered_perp_reserve() -> Result<()> {
    let mut p = portfolio();
    p.allocations.push(MarginAllocation {
        canonical_asset: "ETH".into(),
        long_venue: "extended_perp".into(),
        short_venue: "hl_hip3_xyz".into(),
        notional_usd: 60_000.,
    });
    let cfg = TreasuryConfig {
        perp_leverage: 20.,
        perp_reserve_buffer_pct: 25.,
        ..Default::default()
    };
    let r = plan_treasury(&p, &BTreeMap::new(), cfg)?;
    let [perp, hip, spot] = r.venues.as_slice() else {
        anyhow::bail!("expected three venues")
    };
    assert!(spot.is_spot);
    assert_eq!(spot.required_margin_usd, 3_000.);
    assert_eq!(spot.reserve_buffer_usd, 0.);
    assert_eq!(perp.required_margin_usd, 150. + 6_000.);
    assert_eq!(perp.reserve_buffer_usd, 1_537.5);
    assert_eq!(hip.total_required_usd, 15_000.);
    assert_eq!(r.total_unfunded_deficit_usd, 25_687.5);
    assert_eq!(r.weighted_avg_transfer_hours, None);
    let md = r.markdown()?;
    assert!(!md.contains("-0.00"));
    assert!(!r.json()?.contains(": -0.0"));
    Ok(())
}

#[test]
fn minimum_includes_boundary_and_leaves_dust_unfunded() -> Result<()> {
    let balances = BTreeMap::from([
        ("extended_perp".into(), 1_200.),
        ("mexc_spot".into(), 2_925.),
        ("binance_spot".into(), 50.),
        ("hl_perp".into(), 500.),
    ]);
    let r = plan_treasury(&portfolio(), &balances, TreasuryConfig::default())?;
    assert_eq!(r.total_transfer_usd, 50.);
    assert_eq!(r.total_unfunded_deficit_usd, 25.);
    assert!(!r.fully_funded);
    Ok(())
}

#[test]
fn balance_formats_and_invalid_inputs() -> Result<()> {
    let cfg = TreasuryConfig::default();
    for json in [
        r#"{"balances":[{"venue":"mexc_spot","usd":35000}]}"#,
        r#"[{"venue":"mexc_spot","usd":35000}]"#,
        r#"{"mexc_spot":35000}"#,
    ] {
        let balances = serde_json::from_str::<VenueBalanceInput>(json)?.into_balances()?;
        let r = plan_treasury(&portfolio(), &balances, cfg)?;
        assert_eq!(r.total_current_treasury_usd, 35_000.);
        assert!(r.fully_funded);
    }
    assert!(serde_json::from_str::<VenueBalanceInput>(r#"{"balances":null}"#).is_err());
    for duplicate in [
        r#"{"mexc_spot":-10,"mexc_spot":10}"#,
        r#"[{"venue":"lighter","usd":5},{"venue":"lighter","usd":10}]"#,
        r#"{"balances":[{"venue":"lighter","usd":5},{"venue":"lighter","usd":10}]}"#,
    ] {
        assert!(serde_json::from_str::<VenueBalanceInput>(duplicate)?
            .into_balances()
            .is_err());
    }
    let all = VENUES.iter().map(|id| (id.as_str().into(), 0.)).collect();
    assert_eq!(plan_treasury(&portfolio(), &all, cfg)?.venues.len(), 42);
    for (venue, usd) in [
        ("unknown", 10.),
        ("mexc_spot", -1.),
        ("lighter", f64::NAN),
        ("hl_perp", f64::INFINITY),
    ] {
        assert!(plan_treasury(&portfolio(), &BTreeMap::from([(venue.into(), usd)]), cfg).is_err());
    }
    for bad in [
        TreasuryConfig {
            perp_leverage: 1.,
            ..cfg
        },
        TreasuryConfig {
            perp_reserve_buffer_pct: 201.,
            ..cfg
        },
        TreasuryConfig {
            opportunity_apr_pct: f64::NAN,
            ..cfg
        },
        TreasuryConfig {
            min_transfer_usd: -1.,
            ..cfg
        },
    ] {
        assert!(bad.validate().is_err());
    }
    Ok(())
}
