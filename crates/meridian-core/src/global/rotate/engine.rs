use super::{
    GlobalRotateReport, RotateConfig, RotateObjective, RotationScheduleRow, SkippedSchedule,
};
use crate::global::{
    basis_carry::BasisCarryArchive,
    carry::points,
    friction::transfer::pair_transfer_hours,
    margin::{evaluate_margin, MarginAllocation, MarginPortfolio},
    walk_forward::{run_walk_forward_eval, InsufficientSpan, WalkForwardConfig, WalkForwardReport},
};
use anyhow::{ensure, Result};
use std::collections::BTreeMap;

impl RotationScheduleRow {
    fn ranking_score(&self, objective: RotateObjective) -> Option<f64> {
        match objective {
            RotateObjective::RormCalmar => self.rorm_calmar,
            RotateObjective::RormApr => self.return_on_margin_apr_pct,
            RotateObjective::NetApr => Some(self.net_oos_apr_pct),
            RotateObjective::Calmar => self.calmar,
        }
        // A missing ratio preserves capital only when net USD is nonnegative.
        // Unscored losses stay behind scored losses, ordered by net USD.
        .or_else(|| (self.net_oos_after_transfer_usd >= 0.).then_some(0.))
    }
}

fn summarize(walk: &WalkForwardReport, cfg: &RotateConfig) -> Result<RotationScheduleRow> {
    let capital = cfg.portfolio.capital_usd;
    let mut previous = BTreeMap::new();
    let mut drag = 0.;
    let mut margin_sum = 0.;
    let mut peak = 0_f64;
    let mut worst_liq: Option<f64> = None;
    let mut within = true;
    let transfer_cost = |delta: f64, long: &str, short: &str| -> Result<f64> {
        let hours = pair_transfer_hours(long, short)?;
        Ok(delta * (hours / 8760.) * (cfg.opportunity_apr_pct / 100.))
    };
    for fold in &walk.folds {
        let mut current = BTreeMap::new();
        let mut allocations = Vec::with_capacity(fold.pair_results.len());
        for p in &fold.pair_results {
            // A gated addition that never executed has no transfer or collateral.
            let amount = p.active_notional_usd.unwrap_or(p.notional_usd);
            if amount == 0. {
                continue;
            }
            let key = (&p.canonical_asset, &p.long_venue, &p.short_venue);
            let old = previous.remove(&key).unwrap_or(0.);
            drag += transfer_cost((amount - old).abs(), key.1, key.2)?;
            current.insert(key, amount);
            allocations.push(MarginAllocation {
                canonical_asset: p.canonical_asset.clone(),
                long_venue: p.long_venue.clone(),
                short_venue: p.short_venue.clone(),
                notional_usd: amount,
            });
        }
        // Remaining routes closed at this boundary. There is no extra post-OOS transfer.
        for ((_, long, short), amount) in previous {
            drag += transfer_cost(amount, long, short)?;
        }
        previous = current;
        let margin = evaluate_margin(
            &MarginPortfolio {
                capital_usd: capital,
                allocated_capital_usd: fold.allocated_capital_usd,
                allocations,
            },
            cfg.margin(),
        )?;
        margin_sum += margin.total_required_margin_usd;
        peak = peak.max(margin.total_required_margin_usd);
        if let Some(d) = margin.worst_liq_distance_pct {
            worst_liq = Some(worst_liq.map_or(d, |w| w.min(d)));
        }
        within &= margin.all_within_liq_buffer;
    }
    let avg = margin_sum / walk.folds_evaluated as f64;
    let net = walk.total_oos_combined_net_usd - drag;
    let annualize = |base| (net / base) * (365. / walk.oos_span_days) * 100.;
    let apr = if walk.oos_span_days > 0. {
        annualize(capital)
    } else {
        0.
    };
    let rorm = (avg > 0. && walk.oos_span_days > 0.).then(|| annualize(avg));
    let dd = (walk.worst_fold_oos_dd_bps > 0.).then_some(walk.worst_fold_oos_dd_bps / 100.);
    let calmar = dd.map(|d| apr / d);
    let rorm_calmar = rorm.zip(dd).map(|(r, d)| r / d);
    ensure!(
        [avg, peak, drag, net, apr, walk.worst_fold_oos_dd_bps]
            .into_iter()
            .all(f64::is_finite)
            && [rorm, calmar, rorm_calmar, worst_liq]
                .into_iter()
                .flatten()
                .all(f64::is_finite),
        "rotation accounting overflow"
    );
    Ok(RotationScheduleRow {
        cadence_days: walk.config.test_days,
        train_days: walk.config.train_days,
        min_regime: walk.config.portfolio.min_regime,
        folds_evaluated: walk.folds_evaluated,
        oos_span_days: walk.oos_span_days,
        raw_oos_net_usd: walk.total_oos_combined_net_usd,
        total_transfer_drag_usd: drag,
        net_oos_after_transfer_usd: net,
        net_oos_apr_pct: apr,
        worst_fold_oos_dd_bps: walk.worst_fold_oos_dd_bps,
        avg_required_margin_usd: avg,
        peak_required_margin_usd: peak,
        worst_liq_distance_pct: worst_liq,
        all_folds_within_liq_buffer: within,
        return_on_margin_apr_pct: rorm,
        calmar,
        rorm_calmar,
    })
}

/// Pure offline evaluation. Only the walk-forward engine selects and sizes routes.
pub fn evaluate_rotation_grid(
    archives: &[BasisCarryArchive],
    cfg: &RotateConfig,
) -> Result<GlobalRotateReport> {
    evaluate(archives, cfg.normalized()?)
}

pub(super) fn evaluate(
    archives: &[BasisCarryArchive],
    cfg: RotateConfig,
) -> Result<GlobalRotateReport> {
    // Walk-forward slices can omit trailing hours and unselected pairs. Validate
    // settlement timestamps and rates even in those unused parts of the input.
    for archive in archives {
        let c = &archive.carry;
        points(&c.long_funding, c.start_ms, c.end_ms)?;
        points(&c.short_funding, c.start_ms, c.end_ms)?;
    }
    let mut schedules = Vec::new();
    let mut skipped_schedules = Vec::new();
    for &cadence_days in &cfg.cadence_days {
        for &train_days in &cfg.train_days {
            for &min_regime in &cfg.regime_grid {
                let mut portfolio = cfg.portfolio.clone();
                portfolio.min_regime = min_regime;
                let options = WalkForwardConfig {
                    train_days,
                    test_days: cadence_days,
                    step_days: cadence_days,
                    carry_over: true,
                    portfolio,
                    min_entry_basis_bps: cfg.min_entry_basis_bps,
                };
                match run_walk_forward_eval(archives, &options) {
                    Ok(walk) => schedules.push(summarize(&walk, &cfg)?),
                    Err(e) if e.is::<InsufficientSpan>() => {
                        skipped_schedules.push(SkippedSchedule {
                            cadence_days,
                            train_days,
                            min_regime,
                            reason: e.to_string(),
                        })
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
    ensure!(
        !schedules.is_empty(),
        "insufficient common UTC span for any rotation schedule"
    );
    rank_schedules(&mut schedules, cfg.objective);
    Ok(GlobalRotateReport {
        orders_submitted: false,
        config: cfg,
        best_schedule: schedules.first().cloned(),
        schedules,
        skipped_schedules,
        report_dir: None,
        csv_path: None,
    })
}

pub(super) fn rank_schedules(schedules: &mut [RotationScheduleRow], objective: RotateObjective) {
    schedules.sort_by(|a, b| {
        b.ranking_score(objective)
            .partial_cmp(&a.ranking_score(objective))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.net_oos_after_transfer_usd
                    .partial_cmp(&a.net_oos_after_transfer_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.cadence_days.cmp(&b.cadence_days))
            .then_with(|| a.train_days.cmp(&b.train_days))
            .then_with(|| a.min_regime.cmp(&b.min_regime))
    });
}
