use super::*;
use crate::global::paper::PaperLegObservation;

fn session(aprs: &[f64]) -> Vec<CalibrateSample> {
    aprs.iter()
        .enumerate()
        .map(|(i, &apr)| CalibrateSample {
            schema_version: 1,
            ts_ms: i as i64 * 1000,
            poll_index: i as u64 + 1,
            orders_submitted: false,
            targets: vec![],
            observations: vec![PaperLegObservation {
                canonical_asset: "BTC".into(),
                long_venue: "binance_spot".into(),
                short_venue: "hl_perp".into(),
                ready: true,
                l2_verified: true,
                long_entry_vwap: Some(100.1),
                long_exit_vwap: Some(100.),
                short_exit_vwap: Some(100.05),
                short_entry_vwap: Some(100.),
                live_exec_spread_bps: Some(i as f64),
                live_funding_apr_pct: Some(apr),
                long_fee_bps: None,
                short_fee_bps: None,
                warnings: vec!["quote_currency_mismatch".into()],
                issues: vec![],
            }],
            preflight_errors: vec![],
        })
        .collect()
}

#[test]
fn paired_bounce_and_independent_leg_coverage() -> Result<()> {
    let mut rows = session(&[-1., 0.]);
    let second = &mut rows[1].observations[0];
    second.long_entry_vwap = Some(0.);
    second.short_exit_vwap = Some(99.);
    second.ready = false;
    second.l2_verified = false;
    second.live_exec_spread_bps = Some(-10.);
    let r = calibrate_sessions(&[rows], CalibrateConfig::default())?;
    let route = &r.routes[0];
    for (q, expected) in [
        (&route.long_bid_ask_bounce_bps, 10.),
        (&route.short_bid_ask_bounce_bps, 5.),
        (&route.round_trip_l2_bounce_bps, 15.),
    ] {
        assert!((q.max.unwrap() - expected).abs() < 1e-9);
    }
    assert_eq!(route.round_trip_l2_bounce_bps.count, 1);
    assert_eq!(route.short_bid_ask_bounce_bps.count, 2);
    assert_eq!(route.comparability_hazard_count, 0);
    assert_eq!(route.exec_spread_bps.p50, Some(-5.));
    assert_eq!(route.live_funding_apr_pct.p50, Some(-0.5));
    assert_eq!(r.venues[0].ready_pct, 50.);
    assert_eq!(r.venues[1].l2_verified_pct, 50.);
    assert!((r.venues[1].median_leg_bounce_bps.unwrap() - 2.5).abs() < 1e-9);
    assert_eq!(r.recommendations.recommended_extra_slip_bps, 2.);
    Ok(())
}

#[test]
fn session_boundaries_reset_sign_streaks_and_basis_range() -> Result<()> {
    let mut last = session(&[0., -1., -2.]);
    last[0].observations[0].live_exec_spread_bps = Some(100.);
    let r = calibrate_sessions(
        &[session(&[0., -1., -1.]), session(&[-1., -2.]), last],
        CalibrateConfig::default(),
    )?;
    let route = &r.routes[0];
    assert_eq!(route.funding_sign_flips, 2);
    assert_eq!(route.max_negative_funding_streak, 2);
    assert_eq!(route.intraday_basis_range_bps, Some(99.));
    assert_eq!(r.recommendations.recommended_exit_confirm_polls, 2);
    assert_eq!(r.recommendations.recommended_max_hold_dd_bps, 150.);
    Ok(())
}

#[test]
fn recovered_glitches_and_missing_polls() -> Result<()> {
    for (length, expected) in [(0, 2), (1, 3), (2, 3), (3, 5), (4, 5), (5, 6)] {
        for hazard in [false, true] {
            let mut rows = session(&[1.; 6]);
            for row in &mut rows[..length] {
                if hazard {
                    row.observations[0]
                        .warnings
                        .push("missing_reference_price".into());
                } else {
                    row.observations[0].live_funding_apr_pct = Some(-1.);
                }
            }
            let r = calibrate_sessions(&[rows], CalibrateConfig::default())?;
            assert_eq!(
                r.routes[0].comparability_hazard_count,
                if hazard { length } else { 0 }
            );
            assert_eq!(r.recommendations.recommended_exit_confirm_polls, expected);
        }
    }
    let mut rows = session(&[-1., -1., -1., -1., 0., -1., 0.]);
    rows[2].observations.clear();
    rows[5].observations[0].live_funding_apr_pct = None;
    let r = calibrate_sessions(&[rows], CalibrateConfig::default())?;
    assert_eq!(r.routes[0].max_negative_funding_streak, 2);
    assert_eq!(r.routes[0].funding_sign_flips, 1);
    assert_eq!(r.recommendations.recommended_exit_confirm_polls, 3);
    Ok(())
}

#[test]
fn recommendations_track_cost_and_basis_with_caps() -> Result<()> {
    let mut rows = session(&[0.; 5]);
    for (i, row) in rows.iter_mut().enumerate() {
        let o = &mut row.observations[0];
        o.long_entry_vwap = Some(if i == 4 { 103. } else { 100. });
        o.short_exit_vwap = Some(100.);
        o.live_exec_spread_bps = Some(if i == 4 { 500. } else { 10. });
    }
    let sessions = [rows];
    let mut previous_slip = 0.;
    let mut previous_spread = 2.;
    for (quantile_pct, expected) in [(50., 2.), (76.05, 6.5), (90., 25.), (99.9, 25.)] {
        let cfg = CalibrateConfig {
            quantile_pct,
            ..Default::default()
        };
        let rec = calibrate_sessions(&sessions, cfg)?.recommendations;
        assert!(rec.recommended_extra_slip_bps >= previous_slip);
        assert!(rec.recommended_min_live_exec_spread_bps <= previous_spread);
        assert_eq!(rec.recommended_extra_slip_bps, expected);
        assert_eq!(rec.recommended_max_hold_dd_bps, 400.);
        previous_slip = rec.recommended_extra_slip_bps;
        previous_spread = rec.recommended_min_live_exec_spread_bps;
    }
    assert_eq!(previous_spread, -10.);
    Ok(())
}

#[test]
fn equal_route_weights_for_slip_and_pooled_spreads() -> Result<()> {
    let mut rows = session(&[0.; 10]);
    for (i, row) in rows.iter_mut().enumerate() {
        let obs = &mut row.observations[0];
        obs.long_entry_vwap = Some(100.);
        obs.short_exit_vwap = Some(100.);
        obs.live_exec_spread_bps = Some(4.);
        if i < 5 {
            let mut other = obs.clone();
            other.canonical_asset = "ETH".into();
            other.long_entry_vwap = Some(100.21);
            other.live_exec_spread_bps = Some(40.);
            row.observations.push(other);
        }
    }
    let r = calibrate_sessions(&[rows], CalibrateConfig::default())?;
    let rec = r.recommendations;
    // The two half-costs are 0 and 10.5. Their p90 is 9.45 before rounding.
    assert_eq!(rec.recommended_extra_slip_bps, 9.5);
    assert!((rec.recommended_min_live_exec_spread_bps + 5.45).abs() < 1e-9);
    assert_eq!(rec.recommended_max_hold_dd_bps, 100.);
    assert_eq!(r.venues[0].total_observations, 15);
    Ok(())
}

#[test]
fn refuses_corruption_unsafe_and_empty_inputs_before_output() -> Result<()> {
    let dir = report_directory(&std::env::temp_dir())?;
    let path = dir.join("snapshots.jsonl");
    let dest = dir.join("output");
    let cfg = CalibrateConfig::default();
    let valid = serde_json::to_string(&session(&[1.])[0])?;
    let mut bad = session(&[1., 2.]);
    bad[1].orders_submitted = true;
    let unsafe_line = serde_json::to_string(&bad[1])?;
    bad[1].orders_submitted = false;
    bad[1].schema_version = 2;
    for line in [
        "{".into(),
        String::new(),
        unsafe_line,
        serde_json::to_string(&bad[1])?,
    ] {
        fs::write(&path, format!("{valid}\n{line}\n"))?;
        assert!(run_calibrate(std::slice::from_ref(&path), cfg, Some(&dest)).is_err());
        assert!(!dest.exists());
    }
    fs::write(&path, "")?;
    assert!(run_calibrate(std::slice::from_ref(&path), cfg, Some(&dest)).is_err());
    assert!(!dest.exists());
    fs::remove_dir_all(dir)?;
    Ok(())
}
