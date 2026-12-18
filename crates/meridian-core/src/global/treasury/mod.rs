//! Offline collateral requirements and proposed transfers. No orders or withdrawals.

mod planner;
#[cfg(test)]
mod tests;

use super::margin::{MarginConfig, MarginPortfolio};
use crate::{download::report_directory, venues::paths::resolve_output_dir};
use anyhow::{ensure, Context, Result};
pub use planner::plan_treasury;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Write, fs, path::Path};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct TreasuryConfig {
    pub perp_leverage: f64,
    pub perp_reserve_buffer_pct: f64,
    pub opportunity_apr_pct: f64,
    pub min_transfer_usd: f64,
}

impl Default for TreasuryConfig {
    fn default() -> Self {
        Self {
            perp_leverage: 3.,
            perp_reserve_buffer_pct: 20.,
            opportunity_apr_pct: 6.,
            min_transfer_usd: 50.,
        }
    }
}

impl TreasuryConfig {
    fn margin_config(self) -> MarginConfig {
        MarginConfig {
            perp_target_leverage: self.perp_leverage,
            ..Default::default()
        }
    }

    pub fn validate(self) -> Result<()> {
        self.margin_config().validate()?;
        ensure!(
            (0.0..=200.0).contains(&self.perp_reserve_buffer_pct),
            "perp-reserve-buffer-pct must be in [0, 200]"
        );
        ensure!(
            self.opportunity_apr_pct.is_finite() && self.opportunity_apr_pct >= 0.,
            "opportunity-apr-pct must be finite and nonnegative"
        );
        ensure!(
            self.min_transfer_usd.is_finite() && self.min_transfer_usd >= 0.,
            "min-transfer-usd must be finite and nonnegative"
        );
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
pub struct VenueBalance {
    pub venue: String,
    pub usd: f64,
}

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum VenueBalanceInput {
    Wrapped { balances: Vec<VenueBalance> },
    Rows(Vec<VenueBalance>),
    Map(#[serde(deserialize_with = "balance_entries")] Vec<VenueBalance>),
}

// Preserve every object entry until validation. Deserializing straight into a
// BTreeMap would silently overwrite duplicate keys, including invalid amounts.
fn balance_entries<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Vec<VenueBalance>, D::Error> {
    struct Entries;
    impl<'de> serde::de::Visitor<'de> for Entries {
        type Value = Vec<VenueBalance>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of venue names to USD balances")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut entries = Vec::new();
            while let Some((venue, usd)) = map.next_entry()? {
                entries.push(VenueBalance { venue, usd });
            }
            Ok(entries)
        }
    }
    input.deserialize_map(Entries)
}

impl VenueBalanceInput {
    pub fn into_balances(self) -> Result<BTreeMap<String, f64>> {
        let rows = match self {
            Self::Wrapped { balances } | Self::Rows(balances) | Self::Map(balances) => balances,
        };
        let mut map = BTreeMap::new();
        for row in rows {
            ensure!(
                map.insert(row.venue.clone(), row.usd).is_none(),
                "duplicate balance for {}",
                row.venue
            );
        }
        Ok(map)
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct VenueTreasuryRow {
    pub venue: String,
    pub settlement_quote: String,
    pub is_spot: bool,
    pub current_usd: f64,
    pub required_margin_usd: f64,
    pub reserve_buffer_usd: f64,
    pub total_required_usd: f64,
    pub net_delta_usd: f64,
    pub post_transfer_usd: f64,
    pub remaining_deficit_usd: f64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct TreasuryTransfer {
    pub from_venue: String,
    pub from_quote: String,
    pub to_venue: String,
    pub to_quote: String,
    pub amount_usd: f64,
    pub cross_quote: bool,
    pub estimated_hours: f64,
    pub dead_capital_drag_usd: f64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct GlobalTreasuryReport {
    pub orders_submitted: bool,
    pub config: TreasuryConfig,
    pub total_current_treasury_usd: f64,
    pub total_required_margin_usd: f64,
    pub total_reserve_buffer_usd: f64,
    pub total_required_with_buffer_usd: f64,
    pub fully_funded: bool,
    pub total_unfunded_deficit_usd: f64,
    pub total_transfer_usd: f64,
    pub same_quote_transfer_usd: f64,
    pub cross_quote_transfer_usd: f64,
    pub weighted_avg_transfer_hours: Option<f64>,
    pub total_dead_capital_drag_usd: f64,
    pub venues: Vec<VenueTreasuryRow>,
    pub transfers: Vec<TreasuryTransfer>,
}

impl GlobalTreasuryReport {
    pub fn json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn markdown(&self) -> Result<String> {
        let mut out = format!(
            "# Global treasury and collateral plan\n\n\
             Offline estimate only. No orders or transfers submitted. Amounts in USD.\n\n\
             Perp leverage {:.2}× · Reserve {:.2}% · Opportunity APR {:.2}% · Minimum transfer {:.2}\n\n\
             Cash {:.2} · Margin {:.2} · Reserve {:.2} · Required {:.2} · Unfunded {:.6} · Fully funded {}\n\n\
             | Venue | Quote | Type | Current | Margin | Reserve | Required | Surplus (+) / deficit (−) | After transfers | Unfunded |\n\
             |---|---|---|---:|---:|---:|---:|---:|---:|---:|\n",
            self.config.perp_leverage, self.config.perp_reserve_buffer_pct,
            self.config.opportunity_apr_pct, self.config.min_transfer_usd,
            self.total_current_treasury_usd, self.total_required_margin_usd,
            self.total_reserve_buffer_usd, self.total_required_with_buffer_usd,
            self.total_unfunded_deficit_usd, self.fully_funded
        );
        for v in &self.venues {
            writeln!(
                out,
                "| {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:+.2} | {:.2} | {:.6} |",
                v.venue,
                v.settlement_quote,
                if v.is_spot { "spot" } else { "perp" },
                v.current_usd,
                v.required_margin_usd,
                v.reserve_buffer_usd,
                v.total_required_usd,
                v.net_delta_usd,
                v.post_transfer_usd,
                v.remaining_deficit_usd
            )?;
        }
        writeln!(out, "\n## Proposed transfers\n\n\
            Total {:.2} · Same quote {:.2} · Cross quote {:.2} · Weighted mean hours {} · Opportunity cost {:.6}\n\n\
            | From | To | Amount | Cross quote | Hours | Opportunity cost |\n\
            |---|---|---:|---|---:|---:|",
            self.total_transfer_usd, self.same_quote_transfer_usd, self.cross_quote_transfer_usd,
            self.weighted_avg_transfer_hours.map_or_else(|| "—".into(), |h| format!("{h:.2}")),
            self.total_dead_capital_drag_usd)?;
        for t in &self.transfers {
            writeln!(
                out,
                "| {} ({}) | {} ({}) | {:.2} | {} | {:.2} | {:.6} |",
                t.from_venue,
                t.from_quote,
                t.to_venue,
                t.to_quote,
                t.amount_usd,
                t.cross_quote,
                t.estimated_hours,
                t.dead_capital_drag_usd
            )?;
        }
        Ok(out)
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))
}

pub fn run_treasury(
    portfolio_path: &Path,
    balances_path: Option<&Path>,
    cfg: TreasuryConfig,
    repo_root: &Path,
    reports_dir: Option<&Path>,
) -> Result<GlobalTreasuryReport> {
    cfg.validate()?;
    let portfolio: MarginPortfolio = read_json(portfolio_path)?;
    let balances = match balances_path {
        Some(path) => read_json::<VenueBalanceInput>(path)?.into_balances()?,
        None => BTreeMap::new(),
    };
    let report = plan_treasury(&portfolio, &balances, cfg)?;
    if let Some(dir) = reports_dir {
        let dest = resolve_output_dir(repo_root, dir, false)?;
        let json = report.json()?;
        let markdown = report.markdown()?;
        let out = report_directory(&dest)?;
        fs::write(out.join("global_treasury.json"), json)?;
        fs::write(out.join("global_treasury.md"), markdown)?;
    }
    Ok(report)
}
