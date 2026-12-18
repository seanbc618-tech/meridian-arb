//! Pure zero-IO dashboard view-model data structures.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Ok,
    Warn,
    Critical,
    Neutral,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KpiCard {
    pub label: String,
    pub value: String,
    pub subtitle: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlertRow {
    pub code: String,
    pub severity: String,
    pub pillar: String,
    pub observed: f64,
    pub threshold: f64,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CurvePoint {
    pub label: String,
    pub equity_usd: f64,
    pub drawdown_pct: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FoldBar {
    pub fold_index: usize,
    pub oos_net_usd: f64,
    pub oos_net_apr_pct: f64,
    pub oos_max_dd_bps: f64,
    pub selected_pairs: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AllocationRow {
    pub canonical_asset: String,
    pub long_venue: String,
    pub short_venue: String,
    pub notional_usd: f64,
    pub net_apr_pct: Option<f64>,
    pub funding_apr_pct: Option<f64>,
    pub max_dd_bps: Option<f64>,
    pub required_margin_usd: Option<f64>,
    pub liq_distance_pct: Option<f64>,
    pub long_is_spot: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CorrMatrix {
    pub labels: Vec<String>,
    pub matrix: Vec<Vec<f64>>,
    pub effective_independent_bets: f64,
    pub redundancy_threshold: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShockBar {
    pub id: String,
    pub category: String,
    pub pnl_usd: f64,
    pub within_limit: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrictionCapacityRow {
    pub canonical_asset: String,
    pub route: String,
    pub live_funding_apr_pct: Option<f64>,
    pub max_capacity_within_impact_usd: f64,
    pub max_profitable_capacity_usd: f64,
    pub impact_25k_bps: Option<f64>,
    pub impact_100k_bps: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaperPairRow {
    pub pair: String,
    pub opens: u64,
    pub closes: u64,
    pub blocked: u64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub unrealized_spread_usd: f64,
    pub realized_spread_usd: f64,
    pub funding_usd: f64,
    pub fees_usd: f64,
    pub net_realized_pnl_usd: f64,
    pub ending_open_notional_usd: f64,
}

fn is_zero_f64(value: &f64) -> bool {
    *value == 0.
}

/// Missing checkpoint or report fields are unknown, not measured zeroes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PaperSummary {
    pub initial_equity_usd: Option<f64>,
    pub final_equity_usd: Option<f64>,
    pub return_pct: Option<f64>,
    pub max_drawdown_pct: Option<f64>,
    pub hard_drawdown_pct: Option<f64>,
    pub gross_alpha_usd: Option<f64>,
    pub realized_spread_usd: Option<f64>,
    pub unrealized_spread_usd: Option<f64>,
    pub realized_funding_usd: Option<f64>,
    pub total_fees_usd: Option<f64>,
    pub polls_completed: Option<u64>,
    pub poll_errors: Option<u64>,
    pub hard_circuit: Option<bool>,
    pub soft_circuit_triggers: Option<u64>,
    pub deployed_notional_usd: Option<f64>,
    pub stop_reason: Option<String>,
    pub start_ts_ms: Option<i64>,
    pub end_ts_ms: Option<i64>,
    pub missing_position_marks: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComparisonRow {
    pub label: String,
    pub kind: String,
    pub primary_metric: String,
    pub secondary_metric: String,
    pub max_dd_pct: Option<f64>,
    pub status_tone: Tone,
    pub numeric_return_pct: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DashboardBundle {
    #[serde(default)]
    pub refresh_secs: Option<u64>,
    #[serde(default)]
    pub comparisons: Vec<ComparisonRow>,
    pub title: String,
    pub mode: String,
    pub orders_submitted: bool,
    pub kpis: Vec<KpiCard>,
    pub alerts: Vec<AlertRow>,
    pub equity_curve: Vec<CurvePoint>,
    #[serde(default)]
    pub paper_equity_curve: Vec<CurvePoint>,
    pub oos_folds: Vec<FoldBar>,
    pub allocations: Vec<AllocationRow>,
    pub correlation: Option<CorrMatrix>,
    pub stress_shocks: Vec<ShockBar>,
    pub friction_rows: Vec<FrictionCapacityRow>,
    pub paper_pairs: Vec<PaperPairRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paper_summary: Option<PaperSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_capital_usd: Option<f64>,
}
