//! Deterministic aggregation in journal order, without filesystem or clock access.
use super::{
    validate_sample, CalibrateConfig, CalibrateSample, CalibrationRecommendations,
    GlobalCalibrateReport, QuantileSummary, RouteCalibration, VenueHealthCalibration,
};
use crate::{
    global::{
        paper::PaperLegObservation,
        rebalance::{key, PairKey},
        risk::has_hard_comparability_hazard,
    },
    stats::percentile,
};
use anyhow::{ensure, Context, Result};
use std::collections::BTreeMap;

fn summary(values: &mut [f64]) -> QuantileSummary {
    values.sort_by(f64::total_cmp);
    let count = values.len();
    let mean = (!values.is_empty()).then(|| values.iter().sum::<f64>() / count as f64);
    QuantileSummary {
        count,
        mean: mean.filter(|v| v.is_finite()),
        p50: percentile(values, 0.5),
        p90: percentile(values, 0.9),
        p95: percentile(values, 0.95),
        max: values.last().copied(),
    }
}

fn bounce(ask: Option<f64>, bid: Option<f64>) -> Option<f64> {
    let positive = |v: &f64| v.is_finite() && *v > 0.;
    let cost = (ask.filter(positive)? / bid.filter(positive)? - 1.) * 10_000.;
    cost.is_finite().then_some(cost.max(0.))
}

fn pct(count: usize, total: usize) -> f64 {
    count as f64 * 100. / total as f64
}

#[derive(Default)]
struct Health {
    count: usize,
    ready: usize,
    verified: usize,
}

impl Health {
    fn record(&mut self, obs: &PaperLegObservation) {
        self.count += 1;
        self.ready += usize::from(obs.ready);
        self.verified += usize::from(obs.l2_verified);
    }
}

#[derive(Default)]
struct Venue {
    health: Health,
    bounce: Vec<f64>,
}

impl Venue {
    fn finish(mut self, venue: String) -> VenueHealthCalibration {
        self.bounce.sort_by(f64::total_cmp);
        let h = self.health;
        VenueHealthCalibration {
            venue,
            total_observations: h.count,
            ready_pct: pct(h.ready, h.count),
            l2_verified_pct: pct(h.verified, h.count),
            median_leg_bounce_bps: percentile(&self.bounce, 0.5),
            p90_leg_bounce_bps: percentile(&self.bounce, 0.9),
        }
    }
}

#[derive(Default)]
struct Route {
    health: Health,
    long: Vec<f64>,
    short: Vec<f64>,
    round_trip: Vec<f64>,
    spreads: Vec<f64>,
    funding: Vec<f64>,
    hazards: usize,
    flips: usize,
    max_negative: usize,
    max_recovered: usize,
    max_range: Option<f64>,
}

/// A streak only qualifies as transient when a subsequent poll shows recovery.
#[derive(Default)]
struct Streaks {
    previous_negative: Option<bool>,
    negative: usize,
    hazard: usize,
}

#[derive(Default)]
struct SessionRoute {
    last_poll: u64,
    streaks: Streaks,
    spread_bounds: Option<(f64, f64)>,
}

impl SessionRoute {
    fn observe(&mut self, route: &mut Route, poll: u64, obs: &PaperLegObservation) -> Result<()> {
        ensure!(self.last_poll != poll, "duplicate paper observation");
        if self.last_poll + 1 != poll {
            self.streaks = Streaks::default();
        }
        self.last_poll = poll;
        let streak = &mut self.streaks;
        if has_hard_comparability_hazard(&obs.warnings) {
            route.hazards += 1;
            streak.hazard += 1;
        } else {
            route.max_recovered = route.max_recovered.max(streak.hazard);
            streak.hazard = 0;
        }
        if let Some(apr) = obs.live_funding_apr_pct.filter(|v| v.is_finite()) {
            route.funding.push(apr);
            let negative = apr < 0.;
            if streak
                .previous_negative
                .replace(negative)
                .is_some_and(|prev| prev != negative)
            {
                route.flips += 1;
            }
            if negative {
                streak.negative += 1;
                route.max_negative = route.max_negative.max(streak.negative);
            } else {
                route.max_recovered = route.max_recovered.max(streak.negative);
                streak.negative = 0;
            }
        } else {
            streak.previous_negative = None;
            streak.negative = 0;
        }
        if let Some(spread) = obs.live_exec_spread_bps.filter(|v| v.is_finite()) {
            route.spreads.push(spread);
            let (lo, hi) = self.spread_bounds.get_or_insert((spread, spread));
            *lo = lo.min(spread);
            *hi = hi.max(spread);
            let range = *hi - *lo;
            ensure!(range.is_finite(), "basis range overflow");
            route.max_range = Some(route.max_range.unwrap_or(0.).max(range));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Evidence {
    half_costs: Vec<f64>,
    spreads: Vec<f64>,
    max_range: f64,
    eligible_routes: usize,
    max_recovered: usize,
}

impl Route {
    fn finish(
        mut self,
        k: PairKey,
        cfg: CalibrateConfig,
        evidence: &mut Evidence,
    ) -> RouteCalibration {
        let h = self.health;
        let round_trip_l2_bounce_bps = summary(&mut self.round_trip);
        let min = cfg.min_samples_per_route;
        if self.round_trip.len() >= min {
            if let Some(cost) = percentile(&self.round_trip, cfg.quantile_pct / 100.) {
                evidence.half_costs.push(cost / 2.);
            }
        }
        if self.spreads.len() >= min {
            evidence.spreads.extend_from_slice(&self.spreads);
            evidence.max_range = evidence.max_range.max(self.max_range.unwrap_or(0.));
        }
        if h.count >= min {
            evidence.eligible_routes += 1;
            evidence.max_recovered = evidence.max_recovered.max(self.max_recovered);
        }
        RouteCalibration {
            canonical_asset: k.0,
            long_venue: k.1,
            short_venue: k.2,
            observations: h.count,
            ready_pct: pct(h.ready, h.count),
            l2_verified_pct: pct(h.verified, h.count),
            comparability_hazard_count: self.hazards,
            long_bid_ask_bounce_bps: summary(&mut self.long),
            short_bid_ask_bounce_bps: summary(&mut self.short),
            round_trip_l2_bounce_bps,
            exec_spread_bps: summary(&mut self.spreads),
            intraday_basis_range_bps: self.max_range,
            live_funding_apr_pct: summary(&mut self.funding),
            funding_sign_flips: self.flips,
            max_negative_funding_streak: self.max_negative,
        }
    }
}

impl Evidence {
    fn recommendations(mut self, cfg: CalibrateConfig) -> CalibrationRecommendations {
        self.half_costs.sort_by(f64::total_cmp);
        self.spreads.sort_by(f64::total_cmp);
        let buffer = percentile(&self.half_costs, 0.9);
        let median = percentile(&self.spreads, 0.5);
        let slip = ((buffer.unwrap_or(2.) * 2.).ceil() / 2.).clamp(2., 25.);
        let dd = ((self.max_range * 1.5 / 25.).ceil() * 25.).clamp(100., 400.);
        let polls = match self.max_recovered {
            0 => 2,
            1..=2 => 3,
            3..=4 => 5,
            _ => 6,
        };
        let spread = median
            .zip(buffer)
            .map_or(-3., |(m, b)| (m - b).clamp(-10., 2.));
        let cost_reason = match buffer {
            Some(v) => format!(
                "Across {} routes, p90 of half the per-route p{} round-trip bounce is {v:.4} bps. Round up to 0.5 bps within [2, 25].",
                self.half_costs.len(), cfg.quantile_pct
            ),
            None => "Insufficient paired fills. Using 2 bps extra slip.".into(),
        };
        let dd_reason = if self.spreads.is_empty() {
            "Insufficient spreads. Using the 100 bps drawdown floor.".into()
        } else {
            format!("Largest eligible session basis range is {:.4} bps. Multiply by 1.5 and round up to 25 bps within [100, 400].", self.max_range)
        };
        let polls_reason = format!(
            "Across {} eligible routes, the longest recovered negative funding or comparability hazard streak lasted {} polls. Use {polls} confirmation polls.",
            self.eligible_routes, self.max_recovered
        );
        let spread_reason = match median.zip(buffer) {
            Some((m,b)) => format!(
                "Median of {} executable spreads is {m:.4} bps. Subtract {b:.4} bps for half the bounce and clamp to [-10, 2].",
                self.spreads.len()
            ),
            None => "Insufficient spread or bounce data. Using the paper default of -3 bps.".into(),
        };
        CalibrationRecommendations {
            recommended_extra_slip_bps: slip,
            recommended_max_hold_dd_bps: dd,
            recommended_exit_confirm_polls: polls,
            recommended_min_live_exec_spread_bps: spread,
            rationale: vec![cost_reason, dd_reason, polls_reason, spread_reason],
        }
    }
}

/// Each input is one complete paper session. Diagnostics include sparse routes.
pub fn calibrate_sessions(
    sessions: &[Vec<CalibrateSample>],
    cfg: CalibrateConfig,
) -> Result<GlobalCalibrateReport> {
    cfg.validate()?;
    ensure!(!sessions.is_empty(), "at least one input is required");
    let mut routes = BTreeMap::<PairKey, Route>::new();
    let mut venues = BTreeMap::<String, Venue>::new();
    let mut polls = 0;
    let mut errors = 0;
    for (i, session) in sessions.iter().enumerate() {
        ensure!(!session.is_empty(), "empty session {}", i + 1);
        let mut tracking = BTreeMap::<PairKey, SessionRoute>::new();
        let mut last_ts = None;
        for (index, sample) in session.iter().enumerate() {
            let context = || format!("session {} line {}", i + 1, index + 1);
            validate_sample(sample, index, last_ts).with_context(context)?;
            last_ts = Some(sample.ts_ms);
            polls += 1;
            errors += usize::from(!sample.preflight_errors.is_empty());
            for obs in &sample.observations {
                let k = key(&obs.canonical_asset, &obs.long_venue, &obs.short_venue)
                    .with_context(context)?;
                ensure!(k.1 != k.2, "{}: identical route venues", context());
                let r = routes.entry(k.clone()).or_default();
                tracking
                    .entry(k.clone())
                    .or_default()
                    .observe(r, sample.poll_index, obs)
                    .with_context(context)?;
                r.health.record(obs);
                let long = bounce(obs.long_entry_vwap, obs.long_exit_vwap);
                let short = bounce(obs.short_exit_vwap, obs.short_entry_vwap);
                r.long.extend(long);
                r.short.extend(short);
                if let (Some(a), Some(b)) = (long, short) {
                    ensure!((a + b).is_finite(), "{}: bounce overflow", context());
                    r.round_trip.push(a + b);
                }
                for (name, cost) in [(k.1, long), (k.2, short)] {
                    let venue = venues.entry(name).or_default();
                    venue.health.record(obs);
                    venue.bounce.extend(cost);
                }
            }
        }
    }
    let mut evidence = Evidence::default();
    let routes = routes
        .into_iter()
        .map(|(k, r)| r.finish(k, cfg, &mut evidence))
        .collect();
    Ok(GlobalCalibrateReport {
        orders_submitted: false,
        sessions_read: sessions.len(),
        polls_read: polls,
        poll_error_rate_pct: pct(errors, polls),
        config: cfg,
        recommendations: evidence.recommendations(cfg),
        venues: venues.into_iter().map(|(name, v)| v.finish(name)).collect(),
        routes,
    })
}
