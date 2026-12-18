use crate::config::Config;
use crate::strategy::Strategy;
use crate::types::{Intent, StrategyContext};

pub struct OkxPerpVsExpiry {
    _cfg: Config,
}
impl OkxPerpVsExpiry {
    pub const SUMMARY: &'static str = "OKX USDT perp vs one OKX USD_UM dated future. Entry 32 bps, hold 24h/48h, four OKX taker legs plus 8 bps slip. Not the HL hedge.";
    pub fn new(cfg: &Config) -> Self {
        Self { _cfg: cfg.clone() }
    }
}
impl Strategy for OkxPerpVsExpiry {
    fn name(&self) -> &'static str {
        "okx_perp_vs_expiry"
    }
    fn summary(&self) -> &'static str {
        Self::SUMMARY
    }
    fn on_start(&mut self, _ctx: &StrategyContext) {}
    fn on_bar(&mut self, _ctx: &StrategyContext) -> Vec<Intent> {
        Vec::new()
    }
    fn on_stop(&mut self, _ctx: &StrategyContext) -> Vec<Intent> {
        Vec::new()
    }
}
