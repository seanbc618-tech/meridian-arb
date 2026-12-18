use super::*;
use crate::{
    global::{
        basis_carry::{BasisCarryArchive, CandlePoint},
        carry::{CarryArchive, FundingPoint},
    },
    timeutil::{DAY_MS, HOUR_MS},
};

fn archive(asset: &str, long: &str, rates: &[f64]) -> BasisCarryArchive {
    let days = rates.len() as u32;
    let candles: Vec<_> = (0..24 * i64::from(days))
        .map(|h| CandlePoint {
            ts_ms: h * HOUR_MS,
            close: 100.,
        })
        .collect();
    BasisCarryArchive {
        carry: CarryArchive {
            canonical_asset: asset.into(),
            long_venue: long.into(),
            short_venue: "binance_perp".into(),
            long_symbol: asset.into(),
            short_symbol: asset.into(),
            start_ms: 0,
            end_ms: i64::from(days) * DAY_MS,
            days,
            long_taker_bps: 0.,
            short_taker_bps: 0.,
            long_funding: vec![],
            short_funding: rates
                .iter()
                .enumerate()
                .map(|(i, &rate)| FundingPoint {
                    ts_ms: i as i64 * DAY_MS + HOUR_MS,
                    rate,
                })
                .collect(),
        },
        long_candles: candles.clone(),
        short_candles: candles,
    }
}

fn daily() -> RotateConfig {
    RotateConfig {
        train_days: vec![1],
        cadence_days: vec![1],
        regime_grid: vec![None],
        ..Default::default()
    }
}

#[test]
fn grid_parsing_and_prevalidation() -> Result<()> {
    assert_eq!(parse_days("7, 3,7", "train-days")?, [3, 7]);
    for invalid in ["", "0", "-2", "3,", "2.5"] {
        assert!(parse_days(invalid, "cadence-days").is_err());
    }
    let defaults = RotateConfig::default();
    assert_eq!(
        parse_regime_grid("all,spiky,mean-reverting,persistent")?,
        defaults.regime_grid
    );
    assert_eq!(defaults.portfolio.rank_by, RankBy::FundingApr);
    assert!("sharpe".parse::<RotateObjective>().is_err());
    for invalid in ["", "all,", "negative"] {
        assert!(parse_regime_grid(invalid).is_err());
    }
    for bad in [
        RotateConfig {
            cadence_days: vec![],
            ..daily()
        },
        RotateConfig {
            train_days: vec![0],
            ..daily()
        },
        RotateConfig {
            regime_grid: vec![],
            ..daily()
        },
        RotateConfig {
            regime_grid: vec![Some(RegimeClass::Negative)],
            ..daily()
        },
        RotateConfig {
            perp_leverage: 1.,
            ..daily()
        },
        RotateConfig {
            min_liquidation_distance_pct: 100.,
            ..daily()
        },
        RotateConfig {
            opportunity_apr_pct: f64::NAN,
            ..daily()
        },
        RotateConfig {
            opportunity_apr_pct: -1.,
            ..daily()
        },
        RotateConfig {
            min_entry_basis_bps: Some(f64::INFINITY),
            ..daily()
        },
    ] {
        assert!(bad.normalized().is_err());
    }
    Ok(())
}

#[test]
fn drag_includes_disappearing_pairs_and_only_changed_notional() -> Result<()> {
    let mut cfg = daily();
    cfg.portfolio.max_pairs = 1;
    let archives = [
        archive("BTC", "coinbase_spot", &[0.01, 0.002, 0.002, 0.002]),
        archive("ETH", "hl_perp", &[0.002, 0.01, 0.01, 0.01]),
    ];
    let report = evaluate_rotation_grid(&archives, &cfg)?;
    let r = &report.schedules[0];
    // Day 1 selects BTC, day 2 switches to ETH, day 3 retains ETH.
    let wire = 25_000. * (24. / 8760.) * 0.06;
    let cex = 25_000. * (0.5 / 8760.) * 0.06;
    assert_eq!(r.folds_evaluated, 3);
    assert_eq!(r.total_transfer_drag_usd, wire + cex + wire);
    assert_eq!(
        r.net_oos_after_transfer_usd,
        r.raw_oos_net_usd - (wire + cex + wire)
    );
    assert!((r.peak_required_margin_usd - 100_000. / 3.).abs() < 1e-9);
    assert!((r.avg_required_margin_usd - 200_000. / 9.).abs() < 1e-9);
    Ok(())
}

#[test]
fn margin_return_uses_executed_size_and_worst_fold_drawdown() -> Result<()> {
    let archives = [archive("BTC", "hl_perp", &[0.005; 3])];
    let mut cfg = daily();
    cfg.min_liquidation_distance_pct = 50.;
    let report = evaluate_rotation_grid(&archives, &cfg)?;
    let r = &report.schedules[0];
    let rorm = r
        .return_on_margin_apr_pct
        .context("expected positive margin")?;
    assert!(r.net_oos_apr_pct > 0.);
    assert!((rorm - 6. * r.net_oos_apr_pct).abs() < 1e-9);
    assert_eq!(
        r.calmar,
        Some(r.net_oos_apr_pct / (r.worst_fold_oos_dd_bps / 100.))
    );
    assert_eq!(r.rorm_calmar, Some(rorm / (r.worst_fold_oos_dd_bps / 100.)));
    assert!(r.worst_liq_distance_pct.is_some_and(|d| d < 50.));
    assert!(!r.all_folds_within_liq_buffer);
    cfg.min_entry_basis_bps = Some(1.);
    let gated = evaluate_rotation_grid(&archives, &cfg)?;
    let flat = &gated.schedules[0];
    assert_eq!(
        (flat.total_transfer_drag_usd, flat.avg_required_margin_usd),
        (0., 0.)
    );
    assert_eq!(
        (flat.return_on_margin_apr_pct, flat.calmar, flat.rorm_calmar),
        (None, None, None)
    );
    Ok(())
}

#[test]
fn ranking_skips_only_short_spans_and_orders_ties() -> Result<()> {
    let archives = [archive("BTC", "hl_perp", &[0.004; 4])];
    let mut cfg = RotateConfig {
        cadence_days: vec![7, 2, 1, 2],
        train_days: vec![2, 1],
        regime_grid: vec![
            Some(RegimeClass::Persistent),
            Some(RegimeClass::Spiky),
            None,
        ],
        ..daily()
    };
    for objective in [
        RotateObjective::RormCalmar,
        RotateObjective::Calmar,
        RotateObjective::RormApr,
        RotateObjective::NetApr,
    ] {
        cfg.objective = objective;
        let report = evaluate_rotation_grid(&archives, &cfg)?;
        assert_eq!(report.skipped_schedules.len(), 6);
        assert_eq!(report.schedules.len(), 12);
        assert_eq!(report.best_schedule.as_ref(), report.schedules.first());
        assert_eq!(report.schedules[0].min_regime, None);
        assert_eq!(report.schedules[1].min_regime, Some(RegimeClass::Spiky));
        let flat: Vec<_> = report.schedules[8..]
            .iter()
            .map(|s| (s.cadence_days, s.train_days, s.min_regime))
            .collect();
        assert_eq!(
            flat,
            [(1, 1), (1, 2), (2, 1), (2, 2)].map(|(c, t)| (c, t, Some(RegimeClass::Persistent)))
        );
    }
    cfg.train_days = vec![5];
    assert!(evaluate_rotation_grid(&archives, &cfg).is_err());
    Ok(())
}

#[test]
fn blacklist_errors_are_never_skipped() {
    let bad = archive("SKHYNIX", "hl_perp", &[0.005; 3]);
    assert!(evaluate_rotation_grid(&[bad], &RotateConfig::default())
        .is_err_and(|e| e.to_string().contains("blacklisted")));
}

#[test]
fn cached_routes_cover_the_registry_without_requiring_download_adapters() -> Result<()> {
    for venue in crate::global::venues::VENUES {
        let mut a = archive("BTC", venue.as_str(), &[0.005; 2]);
        if a.carry.long_venue == "binance_perp" {
            a.carry.short_venue = "hl_perp".into();
        }
        if a.carry.long_venue == "bitfinex_spot" {
            a.carry.long_symbol = "tBTCUSD".into();
        }
        let result = evaluate_rotation_grid(&[a], &daily()).with_context(|| venue.as_str())?;
        assert!(
            result.schedules[0].avg_required_margin_usd > 0.,
            "{venue:?}"
        );
    }
    let unknown = archive("BTC", "unknown", &[0.005; 2]);
    assert!(evaluate_rotation_grid(&[unknown], &daily()).is_err());
    Ok(())
}

#[test]
fn positive_calmar_beats_idle_and_idle_beats_losses() -> Result<()> {
    let archive = archive("BTC", "hl_perp", &[0.005; 3]);
    let template = evaluate_rotation_grid(&[archive], &daily())?
        .schedules
        .remove(0);
    let row = |score, net, cadence| RotationScheduleRow {
        calmar: score,
        rorm_calmar: score,
        return_on_margin_apr_pct: score,
        net_oos_after_transfer_usd: net,
        cadence_days: cadence,
        ..template.clone()
    };
    for objective in [
        RotateObjective::Calmar,
        RotateObjective::RormCalmar,
        RotateObjective::RormApr,
    ] {
        let mut rows = [
            row(Some(-93.75), -10., 4),
            row(None, 0., 2),
            row(Some(1.), 5., 1),
            row(None, -20., 5),
            row(Some(0.), 0., 3),
        ];
        engine::rank_schedules(&mut rows, objective);
        assert_eq!(rows.map(|r| r.cadence_days), [1, 2, 3, 4, 5]);
    }
    Ok(())
}
