//! Strategy plugins. Each one implements on_start / on_bar / on_stop.
//! Shared risk is checked in the constructor and again by the host.
//! None of these plugins can bypass the wrapper, and none sends an order.

mod basis;
mod carry;
mod cross_venue;
mod directional;
mod expiry;

#[cfg(test)]
mod tests;

pub use basis::{ConfirmedHlOkxBasis, HlOkxBasis};
pub use carry::{FundingCarry, OverlapCarryScreen, PatientFundingCarry};
pub use cross_venue::{CrossVenueBasis, CrossVenueFunding};
pub use directional::{Grid, MaTrend};
pub use expiry::OkxPerpVsExpiry;

fn mid_spread_bps(okx: f64, hl: f64) -> Option<f64> {
    if !okx.is_finite() || !hl.is_finite() || okx <= 0.0 || hl <= 0.0 {
        return None;
    }
    let mid = (okx + hl) / 2.0;
    if !mid.is_finite() || mid == 0.0 {
        None
    } else {
        Some((okx - hl) / mid * 10000.0)
    }
}
