//! Load `paper/config.yaml`. Paths resolve from the repository root.
//! Locked defaults stay in the YAML. This loader does not loosen them.

mod load;
mod params;
mod symbols;
mod types;

pub use load::{default_repo_root, load_config, yaml_to_json};
pub use params::{param_f64, param_i64, param_present, param_str};
pub use symbols::{
    active_coins, converge_bps, ensure_coin_spec, entry_threshold_bps, is_major, planned_notional,
    quote_freshness_ms, stop_adverse_bps, symbol_spec, venue_symbol,
};
pub use types::{Blacklist, Config, Fees, RiskCfg, SymbolSpec};

#[cfg(test)]
mod tests;
