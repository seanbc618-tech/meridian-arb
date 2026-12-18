use super::{GlobalTreasuryReport, TreasuryConfig, TreasuryTransfer, VenueTreasuryRow};
use crate::global::{
    friction::{pair_transfer_hours, venue_transfer_hours},
    margin::{evaluate_margin, venue_margin_tier, MarginPortfolio},
    venue_settlement_quote,
};
use anyhow::{ensure, Context, Result};
use std::collections::{btree_map::Entry, BTreeMap};

const USD_TOLERANCE: f64 = 1e-6;

fn clean_zero(v: f64) -> f64 {
    if v.abs() < 1e-12 {
        0.0
    } else {
        v
    }
}

fn venue_key(venue: &str) -> String {
    venue.trim().to_ascii_lowercase()
}

fn venue_row(venue: &str, current_usd: f64) -> Result<VenueTreasuryRow> {
    ensure!(
        current_usd.is_finite() && current_usd >= 0.,
        "balance for {venue} must be finite and nonnegative"
    );
    let quote = venue_settlement_quote(venue)
        .with_context(|| format!("unknown treasury venue: {venue}"))?;
    let tier = venue_margin_tier(venue, 0.)?;
    venue_transfer_hours(venue)?;
    Ok(VenueTreasuryRow {
        venue: venue.into(),
        settlement_quote: quote.into(),
        is_spot: tier.is_spot,
        current_usd,
        post_transfer_usd: current_usd,
        ..Default::default()
    })
}

fn requirements(
    portfolio: &MarginPortfolio,
    balances: &BTreeMap<String, f64>,
    cfg: TreasuryConfig,
) -> Result<Vec<VenueTreasuryRow>> {
    let mut rows = BTreeMap::new();
    for (name, &usd) in balances {
        let venue = venue_key(name);
        let row = venue_row(&venue, usd)?;
        ensure!(
            rows.insert(venue, row).is_none(),
            "duplicate balance for {name}"
        );
    }
    // Validate even zero-sized legs skipped by evaluate_margin.
    for allocation in &portfolio.allocations {
        for name in [&allocation.long_venue, &allocation.short_venue] {
            if let Entry::Vacant(entry) = rows.entry(venue_key(name)) {
                let row = venue_row(entry.key(), 0.)?;
                entry.insert(row);
            }
        }
    }

    let mut positions = evaluate_margin(portfolio, cfg.margin_config())?.positions;
    // Each venue's margin at a given notional is fixed. Sum in canonical order.
    positions.sort_by(|a, b| a.notional_usd.total_cmp(&b.notional_usd));
    for p in positions {
        for (name, margin, is_spot) in [
            (p.long_venue, p.long_margin_usd, p.long_is_spot),
            (p.short_venue, p.short_margin_usd, false),
        ] {
            let row = rows
                .get_mut(&venue_key(&name))
                .context("missing margin venue")?;
            ensure!(row.is_spot == is_spot, "inconsistent venue type for {name}");
            row.required_margin_usd += margin;
        }
    }
    for row in rows.values_mut() {
        if !row.is_spot {
            row.reserve_buffer_usd = row.required_margin_usd * (cfg.perp_reserve_buffer_pct / 100.);
        }
        row.total_required_usd = row.required_margin_usd + row.reserve_buffer_usd;
        ensure!(
            row.total_required_usd.is_finite(),
            "treasury requirement overflow"
        );
        row.net_delta_usd = row.current_usd - row.total_required_usd;
        if row.net_delta_usd < 0. {
            row.remaining_deficit_usd = -row.net_delta_usd;
        }
    }
    Ok(rows.into_values().collect())
}

fn match_phase(
    rows: &mut [VenueTreasuryRow],
    cross_quote: bool,
    cfg: TreasuryConfig,
    transfers: &mut Vec<TreasuryTransfer>,
) -> Result<()> {
    // Rows are in venue order, so the index is also the final lexical tie-breaker.
    let mut deficits: Vec<_> = (0..rows.len())
        .filter(|&i| rows[i].remaining_deficit_usd > 0.)
        .collect();
    deficits.sort_by(|&a, &b| {
        rows[b]
            .remaining_deficit_usd
            .total_cmp(&rows[a].remaining_deficit_usd)
            .then(a.cmp(&b))
    });
    for to in deficits {
        let mut sources = Vec::new();
        for (from, row) in rows.iter().enumerate() {
            let surplus = row.post_transfer_usd - row.total_required_usd;
            if surplus > 0. && (row.settlement_quote != rows[to].settlement_quote) == cross_quote {
                let hours = pair_transfer_hours(&row.venue, &rows[to].venue)?;
                sources.push((from, hours, surplus));
            }
        }
        sources.sort_by(|&(a, ha, sa), &(b, hb, sb)| {
            let by_time = ha.total_cmp(&hb);
            if cross_quote {
                by_time.then(a.cmp(&b))
            } else {
                by_time.then(sb.total_cmp(&sa)).then(a.cmp(&b))
            }
        });
        for (from, hours, surplus) in sources {
            let deficit = rows[to].remaining_deficit_usd;
            if deficit <= 0. || deficit < cfg.min_transfer_usd {
                break;
            }
            let amount = surplus.min(deficit);
            if amount < cfg.min_transfer_usd {
                continue;
            }
            transfers.push(TreasuryTransfer {
                from_venue: rows[from].venue.clone(),
                from_quote: rows[from].settlement_quote.clone(),
                to_venue: rows[to].venue.clone(),
                to_quote: rows[to].settlement_quote.clone(),
                amount_usd: amount,
                cross_quote,
                estimated_hours: hours,
                dead_capital_drag_usd: amount * (hours / 8760.) * (cfg.opportunity_apr_pct / 100.),
            });
            // Set exhausted endpoints exactly to target to avoid recycling rounding dust.
            rows[from].post_transfer_usd = if amount == surplus {
                rows[from].total_required_usd
            } else {
                rows[from].post_transfer_usd - amount
            };
            rows[to].post_transfer_usd = if amount == deficit {
                rows[to].total_required_usd
            } else {
                rows[to].post_transfer_usd + amount
            };
            rows[to].remaining_deficit_usd =
                rows[to].total_required_usd - rows[to].post_transfer_usd;
        }
    }
    Ok(())
}

/// Compute a deterministic two-pass plan using only the supplied portfolio and cash.
pub fn plan_treasury(
    portfolio: &MarginPortfolio,
    balances: &BTreeMap<String, f64>,
    cfg: TreasuryConfig,
) -> Result<GlobalTreasuryReport> {
    cfg.validate()?;
    let mut venues = requirements(portfolio, balances, cfg)?;
    let mut transfers = Vec::new();
    match_phase(&mut venues, false, cfg, &mut transfers)?;
    match_phase(&mut venues, true, cfg, &mut transfers)?;

    let current: f64 = venues.iter().map(|v| v.current_usd).sum();
    let post: f64 = venues.iter().map(|v| v.post_transfer_usd).sum();
    let margin: f64 = venues.iter().map(|v| v.required_margin_usd).sum();
    let reserve: f64 = venues.iter().map(|v| v.reserve_buffer_usd).sum();
    let unfunded: f64 = venues.iter().map(|v| v.remaining_deficit_usd).sum();
    ensure!(
        (margin + reserve).is_finite() && unfunded.is_finite(),
        "treasury totals overflow"
    );
    ensure!(
        (post - current).abs() <= USD_TOLERANCE,
        "treasury cash conservation failed"
    );

    let same: f64 = transfers
        .iter()
        .filter(|t| !t.cross_quote)
        .map(|t| t.amount_usd)
        .sum();
    let cross: f64 = transfers
        .iter()
        .filter(|t| t.cross_quote)
        .map(|t| t.amount_usd)
        .sum();
    let total = same + cross;
    let transferred: f64 = transfers.iter().map(|t| t.amount_usd).sum();
    ensure!(
        (total - transferred).abs() <= USD_TOLERANCE,
        "treasury transfer split mismatch"
    );
    let drag: f64 = transfers.iter().map(|t| t.dead_capital_drag_usd).sum();
    ensure!(drag.is_finite(), "transfer opportunity cost overflow");
    let weighted_avg_transfer_hours = (total > 0.).then(|| {
        transfers
            .iter()
            .map(|t| (t.amount_usd / total) * t.estimated_hours)
            .sum()
    });

    Ok(GlobalTreasuryReport {
        orders_submitted: false,
        config: cfg,
        total_current_treasury_usd: clean_zero(current),
        total_required_margin_usd: clean_zero(margin),
        total_reserve_buffer_usd: clean_zero(reserve),
        total_required_with_buffer_usd: clean_zero(margin + reserve),
        fully_funded: unfunded <= USD_TOLERANCE,
        total_unfunded_deficit_usd: clean_zero(unfunded),
        total_transfer_usd: clean_zero(total),
        same_quote_transfer_usd: clean_zero(same),
        cross_quote_transfer_usd: clean_zero(cross),
        weighted_avg_transfer_hours: weighted_avg_transfer_hours.map(clean_zero),
        total_dead_capital_drag_usd: clean_zero(drag),
        venues,
        transfers,
    })
}
