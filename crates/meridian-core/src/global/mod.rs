//! Public global market data, scoring, and scan reports.

pub mod alerts;
pub mod basis_carry;
pub mod basis_matrix;
pub mod basis_portfolio;
pub mod calibrate;
pub mod carry;
pub mod carry_matrix;
pub mod catalog;
pub mod correlation;
pub mod cycle;
pub mod dashboard;
pub mod desk_brief;
pub mod doctor;
pub mod friction;
pub mod margin;
pub mod model;
pub mod notify;
pub mod portfolio;
pub mod preflight;
pub mod rebalance;
pub mod regime;
pub mod report;
pub mod risk;
pub mod rotate;
pub mod scan;
pub mod scorecard;
pub mod scoring;
pub mod shadow;
pub mod stress;
pub mod treasury;
pub mod venues;
pub mod walk_forward;
pub mod watch;

pub use model::*;

pub mod paper;
#[cfg(test)]
mod tests;
