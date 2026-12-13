//! Exhaustive conservative venue margin tiers across all registered venues.

use crate::global::{
    model::{is_spot_venue, GlobalVenueId},
    venues::VENUES,
};
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};

/// Modeled initial and maintenance margin schedule for one venue leg.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct VenueMarginTier {
    pub initial_margin_rate: f64,
    pub maintenance_margin_rate: f64,
    pub max_leverage: f64,
    pub is_spot: bool,
    pub tier: u8,
    pub notes: &'static str,
}

fn resolve_venue_id(venue: &str) -> Option<GlobalVenueId> {
    let lower = venue.trim().to_ascii_lowercase();
    if lower
        .strip_prefix("hl_hip3_")
        .is_some_and(|dex| !dex.is_empty())
    {
        return Some(GlobalVenueId::HlHip3);
    }
    VENUES.iter().copied().find(|id| id.as_str() == lower)
}

/// Return conservative tiered initial/maintenance margin rates for a venue and notional.
pub fn venue_margin_tier(venue: &str, notional_usd: f64) -> Result<VenueMarginTier> {
    ensure!(
        notional_usd.is_finite() && notional_usd >= 0.,
        "invalid notional for margin tier"
    );
    let Some(id) = resolve_venue_id(venue) else {
        bail!("unknown venue for margin tier: {venue}");
    };
    if is_spot_venue(id.as_str()) {
        return Ok(VenueMarginTier {
            initial_margin_rate: 1.,
            maintenance_margin_rate: 0.,
            max_leverage: 1.,
            is_spot: true,
            tier: 1,
            notes: "Cash-funded spot (1x collateral, no liquidation)",
        });
    }
    use GlobalVenueId::*;
    let is_rwa_or_oracle = matches!(id, OndoPerp | HlHip3 | Ostium);
    let is_crypto_perp = matches!(
        id,
        BinancePerp
            | OkxPerp
            | BybitPerp
            | BitgetPerp
            | GatePerp
            | KucoinPerp
            | MexcPerp
            | BingxPerp
            | HtxPerp
            | CryptocomPerp
            | WooPerp
            | KrakenPerp
            | DeribitPerp
            | BitfinexPerp
            | WhitebitPerp
            | WeexPerp
            | HlPerp
            | Lighter
            | ExtendedPerp
            | DydxPerp
            | BackpackPerp
            | Paradex
            | Aster
    );
    ensure!(
        is_rwa_or_oracle || is_crypto_perp,
        "unclassified perpetual venue {venue}"
    );
    let (tier, imr, mmr, max_lev, notes) = if is_rwa_or_oracle {
        if notional_usd <= 50_000. {
            (
                1,
                0.10,
                0.02,
                10.,
                "Conservative RWA/oracle perp tier 1 (<= $50k)",
            )
        } else if notional_usd <= 250_000. {
            (
                2,
                0.20,
                0.04,
                5.,
                "Conservative RWA/oracle perp tier 2 (<= $250k)",
            )
        } else {
            (
                3,
                1. / 3.,
                0.08,
                3.,
                "Conservative RWA/oracle perp tier 3 (> $250k)",
            )
        }
    } else if notional_usd <= 50_000. {
        (
            1,
            0.05,
            0.005,
            20.,
            "Conservative crypto perp tier 1 (<= $50k)",
        )
    } else if notional_usd <= 250_000. {
        (
            2,
            0.10,
            0.01,
            10.,
            "Conservative crypto perp tier 2 (<= $250k)",
        )
    } else {
        (
            3,
            0.20,
            0.025,
            5.,
            "Conservative crypto perp tier 3 (> $250k)",
        )
    };
    Ok(VenueMarginTier {
        initial_margin_rate: imr,
        maintenance_margin_rate: mmr,
        max_leverage: max_lev,
        is_spot: false,
        tier,
        notes,
    })
}
