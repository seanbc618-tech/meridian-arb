use super::types::{Config, SymbolSpec};
use anyhow::{anyhow, bail, ensure, Result};

pub fn planned_notional(cfg: &Config) -> Result<f64> {
    for (key, value) in [
        ("capital_usd", cfg.capital_usd),
        ("leverage", cfg.leverage),
        ("leverage_cap", cfg.leverage_cap),
    ] {
        ensure!(
            value.is_finite() && value >= 0.0,
            "{key} must be finite and non-negative"
        );
    }
    if cfg.leverage > cfg.leverage_cap + 1e-12 {
        bail!("configured leverage exceeds hard cap");
    }
    let notional = (cfg.capital_usd / 2.0) * cfg.leverage;
    ensure!(notional.is_finite(), "planned notional must be finite");
    Ok(notional)
}

pub fn is_major(cfg: &Config, coin: &str) -> bool {
    cfg.majors.iter().any(|c| c == coin)
}

pub fn entry_threshold_bps(cfg: &Config, coin: &str) -> f64 {
    if is_major(cfg, coin) {
        cfg.fees.major_entry_threshold_bps
    } else {
        cfg.fees.alt_entry_threshold_bps
    }
}

pub fn stop_adverse_bps(cfg: &Config, coin: &str) -> f64 {
    if coin == "SOL" {
        return cfg.risk.stop_adverse_alt_bps;
    }
    if is_major(cfg, coin) {
        cfg.risk.stop_adverse_major_bps
    } else {
        cfg.risk.stop_adverse_alt_bps
    }
}

pub fn converge_bps(cfg: &Config, coin: &str) -> f64 {
    if coin == "SOL" || is_major(cfg, coin) {
        cfg.risk.take_profit_converge_major_bps
    } else {
        cfg.risk.take_profit_converge_alt_bps
    }
}

pub fn active_coins(cfg: &Config) -> Vec<String> {
    let mut coins = Vec::new();
    for c in cfg.majors.iter().chain(&cfg.secondaries) {
        if !coins.iter().any(|x| x == c) {
            coins.push(c.clone());
        }
    }
    coins
}

pub fn symbol_spec<'a>(cfg: &'a Config, coin: &str) -> Result<&'a SymbolSpec> {
    cfg.specs
        .get(coin)
        .ok_or_else(|| anyhow!("unknown symbol {coin}"))
}

pub fn venue_symbol(cfg: &Config, coin: &str, venue: &str) -> Result<String> {
    let spec = symbol_spec(cfg, coin)?;
    match venue {
        "okx" => Ok(spec.okx_inst_id.clone()),
        "hl" => Ok(spec.hl_coin.clone()),
        _ => bail!("unknown venue {venue} for linear symbol {coin}"),
    }
}

pub fn quote_freshness_ms(cfg: &Config) -> i64 {
    cfg.risk.quote_freshness_ms
}

pub fn ensure_coin_spec(cfg: &mut Config, coin: &str) {
    if cfg.specs.contains_key(coin) {
        return;
    }
    let bucket = if is_major(cfg, coin) { "major" } else { "alt" };
    cfg.specs.insert(
        coin.to_string(),
        SymbolSpec {
            okx_inst_id: format!("{coin}-USDT-SWAP"),
            hl_coin: coin.to_string(),
            okx_ct_val: 1.0,
            okx_min_sz_contracts: 0.01,
            min_base: 1e-8,
            hl_sz_decimals: 4,
            bucket: bucket.into(),
            enforce_2bps_depth_multiple: None,
        },
    );
}
