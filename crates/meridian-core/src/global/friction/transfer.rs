//! Exhaustive conservative cross-venue transfer/settlement latency model.

use crate::global::{model::GlobalVenueId, venues::VENUES};
use anyhow::{bail, Result};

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

/// Conservative settlement/transfer latency in hours when rotating capital into or out of a venue.
pub fn venue_transfer_hours(venue: &str) -> Result<f64> {
    let Some(id) = resolve_venue_id(venue) else {
        bail!("unknown venue for transfer latency: {venue}");
    };
    use GlobalVenueId::*;
    Ok(match id {
        // Fiat USD spot venues involve wire/fiat settlement friction.
        CoinbaseSpot | KrakenSpot | BitfinexSpot | CryptocomSpot => 24.0,
        // On-chain L2 / DEX venues settle quickly over bridge/chain rails.
        HlPerp | HlHip3 | Lighter | ExtendedPerp | DydxPerp | BackpackPerp | Paradex | Aster
        | Ostium | OndoPerp | OndoSpot => 0.25,
        // Offshore CEX stablecoin withdrawal & confirmation window.
        BinanceSpot | BinancePerp | OkxSpot | OkxPerp | BybitSpot | BybitPerp | GateSpot
        | GatePerp | BitgetSpot | BitgetPerp | KucoinSpot | KucoinPerp | MexcSpot | MexcPerp
        | BingxSpot | BingxPerp | HtxSpot | HtxPerp | WooPerp | PoloniexSpot | XtSpot
        | CryptocomPerp | KrakenPerp | DeribitPerp | BitfinexPerp | WhitebitPerp | WeexPerp => 0.5,
    })
}

/// Bottleneck transfer delay in hours across the two legs of a pair.
pub fn pair_transfer_hours(long_venue: &str, short_venue: &str) -> Result<f64> {
    let l = venue_transfer_hours(long_venue)?;
    let s = venue_transfer_hours(short_venue)?;
    if long_venue.trim().eq_ignore_ascii_case(short_venue.trim()) {
        Ok(0.)
    } else {
        Ok(l.max(s))
    }
}
