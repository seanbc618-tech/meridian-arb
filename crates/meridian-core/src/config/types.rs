use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Fees {
    pub okx_taker_bps: f64,
    pub hl_taker_bps: f64,
    pub min_slip_bps_per_leg: f64,
    pub major_slip_buffer_bps: f64,
    pub alt_slip_buffer_bps: f64,
    pub extra_buffer_bps: f64,
    pub major_entry_threshold_bps: f64,
    pub alt_entry_threshold_bps: f64,
}

#[derive(Clone, Debug)]
pub struct RiskCfg {
    pub stop_adverse_major_bps: f64,
    pub stop_adverse_alt_bps: f64,
    pub take_profit_converge_major_bps: f64,
    pub take_profit_converge_alt_bps: f64,
    pub soft_drawdown_pct: f64,
    pub hard_drawdown_pct: f64,
    pub daily_loss_pct: f64,
    pub max_hold_hours: f64,
    pub hard_hold_hours: f64,
    pub single_trade_loss_pct_of_capital: f64,
    pub max_concurrent_symbols: i64,
    pub second_leg_send_deadline_ms: i64,
    pub second_leg_fill_deadline_ms: i64,
    pub quote_freshness_ms: i64,
    pub book_stale_ms: i64,
    pub hl_meta_refresh_ms: i64,
    pub okx_tiers_refresh_ms: i64,
    pub usdc_usdt_halt_bps: f64,
    pub okx_funding_blackout_seconds: f64,
    pub hl_funding_blackout_seconds: f64,
    pub confirm_snapshots: i64,
    pub confirm_min_gap_ms: i64,
    pub confirm_max_gap_ms: i64,
    pub depth_multiple_general: f64,
    pub sol_depth_2bps_multiple: f64,
    pub mmr_buffer_multiple: f64,
    pub mark_mid_diverge_halt_bps: f64,
    pub local_exec_conflict_abort_bps: f64,
    pub funding_reversal_8h_bps: f64,
}

#[derive(Clone, Debug)]
pub struct Blacklist {
    pub exact_tokens: Vec<String>,
    pub prefixes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SymbolSpec {
    pub okx_inst_id: String,
    pub hl_coin: String,
    pub okx_ct_val: f64,
    pub okx_min_sz_contracts: f64,
    pub min_base: f64,
    pub hl_sz_decimals: i64,
    pub bucket: String,
    pub enforce_2bps_depth_multiple: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub strategy: String,
    pub capital_usd: f64,
    pub leverage: f64,
    pub leverage_cap: f64,
    pub margin_mode: String,
    pub majors: Vec<String>,
    pub secondaries: Vec<String>,
    pub fees: Fees,
    pub risk: RiskCfg,
    pub blacklist: Blacklist,
    pub specs: BTreeMap<String, SymbolSpec>,
    pub strategy_params: BTreeMap<String, Map<String, Value>>,
    pub repo_root: PathBuf,
    pub config_path: PathBuf,
}

impl Config {
    pub fn params(&self, name: &str) -> Map<String, Value> {
        self.strategy_params.get(name).cloned().unwrap_or_default()
    }

    pub fn params_mut(&mut self, name: &str) -> &mut Map<String, Value> {
        self.strategy_params.entry(name.to_string()).or_default()
    }
}
