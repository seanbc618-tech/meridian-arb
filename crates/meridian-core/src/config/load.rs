use super::{
    params::{integer, num},
    types::{Blacklist, Config, Fees, RiskCfg, SymbolSpec},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn req_f(obj: &Map<String, Value>, key: &str) -> Result<f64> {
    num(obj.get(key).ok_or_else(|| anyhow!("missing {key}"))?)
        .with_context(|| format!("invalid {key}: expected finite number"))
}

fn req_i(obj: &Map<String, Value>, key: &str) -> Result<i64> {
    integer(obj.get(key).ok_or_else(|| anyhow!("missing {key}"))?)
        .with_context(|| format!("invalid {key}: expected finite integer in i64 range"))
}

fn req_s(obj: &Map<String, Value>, key: &str) -> Result<String> {
    match obj.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(other) => Ok(other.to_string()),
        None => bail!("missing {key}"),
    }
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(xs)) => xs
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn as_map(v: &Value) -> Result<&Map<String, Value>> {
    v.as_object().ok_or_else(|| anyhow!("expected mapping"))
}

pub fn yaml_to_json(v: &serde_yaml::Value) -> Value {
    match v {
        serde_yaml::Value::Null => Value::Null,
        serde_yaml::Value::Bool(b) => Value::Bool(*b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                Value::Number(u.into())
            } else if let Some(f) = n.as_f64() {
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            }
        }
        serde_yaml::Value::String(s) => Value::String(s.clone()),
        serde_yaml::Value::Sequence(xs) => Value::Array(xs.iter().map(yaml_to_json).collect()),
        serde_yaml::Value::Mapping(m) => {
            let mut map = Map::new();
            for (k, val) in m {
                let key = match k {
                    serde_yaml::Value::String(s) => s.clone(),
                    other => {
                        let rendered = serde_yaml::to_string(other).unwrap_or_default();
                        rendered.trim().to_string()
                    }
                };
                map.insert(key, yaml_to_json(val));
            }
            Value::Object(map)
        }
        serde_yaml::Value::Tagged(t) => yaml_to_json(&t.value),
    }
}

pub(super) fn repo_root_from_config(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        if parent.file_name().and_then(|s| s.to_str()) == Some("paper") {
            if let Some(root) = parent.parent() {
                return if root.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    root.to_path_buf()
                };
            }
        }
    }
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn reject_non_finite_yaml(value: &serde_yaml::Value) -> Result<()> {
    use serde_yaml::Value as Yaml;
    match value {
        Yaml::Number(number) => ensure!(
            number.as_f64().is_none_or(f64::is_finite),
            "non-finite YAML number: {number}"
        ),
        Yaml::Sequence(values) => {
            for (index, value) in values.iter().enumerate() {
                reject_non_finite_yaml(value)
                    .with_context(|| format!("invalid YAML sequence item {index}"))?;
            }
        }
        Yaml::Mapping(values) => {
            for (key, value) in values {
                reject_non_finite_yaml(key)?;
                reject_non_finite_yaml(value)
                    .with_context(|| format!("invalid YAML field {key:?}"))?;
            }
        }
        Yaml::Tagged(value) => reject_non_finite_yaml(&value.value)?,
        _ => {}
    }
    Ok(())
}

pub fn load_config(path: Option<&Path>) -> Result<Config> {
    let path = match path {
        Some(p) => p.to_path_buf(),
        None => find_default_config()?,
    };
    let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let yaml: serde_yaml::Value = serde_yaml::from_str(&text).context("parse config yaml")?;
    reject_non_finite_yaml(&yaml)?;
    let json = yaml_to_json(&yaml);
    let obj = as_map(&json)?;
    parse_config(obj, path)
}

/// Locate the repository for the default configuration without parsing it.
pub fn default_repo_root() -> Result<PathBuf> {
    find_default_config().map(|path| repo_root_from_config(&path))
}

fn find_default_config() -> Result<PathBuf> {
    if let Ok(root) = std::env::var("HL_OKX_ROOT") {
        let p = PathBuf::from(root).join("paper/config.yaml");
        if p.exists() {
            return Ok(p);
        }
    }
    let mut cur = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    loop {
        let candidate = cur.join("paper/config.yaml");
        if candidate.exists() {
            return Ok(candidate);
        }
        if !cur.pop() {
            break;
        }
    }
    bail!("paper/config.yaml not found from the working directory; set HL_OKX_ROOT")
}

fn parse_config(obj: &Map<String, Value>, path: PathBuf) -> Result<Config> {
    let fees_v = as_map(obj.get("fees").ok_or_else(|| anyhow!("missing fees"))?)?;
    let risk_v = as_map(obj.get("risk").ok_or_else(|| anyhow!("missing risk"))?)?;
    let bl_v = obj
        .get("blacklist")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut specs = BTreeMap::new();
    if let Some(Value::Object(raw)) = obj.get("specs") {
        for (coin, spec) in raw {
            let m = as_map(spec)?;
            specs.insert(
                coin.clone(),
                SymbolSpec {
                    okx_inst_id: req_s(m, "okx_inst_id")
                        .unwrap_or_else(|_| format!("{coin}-USDT-SWAP")),
                    hl_coin: req_s(m, "hl_coin").unwrap_or_else(|_| coin.clone()),
                    okx_ct_val: m.get("okx_ct_val").map(num).transpose()?.unwrap_or(1.0),
                    okx_min_sz_contracts: m
                        .get("okx_min_sz_contracts")
                        .map(num)
                        .transpose()?
                        .unwrap_or(0.01),
                    min_base: m.get("min_base").map(num).transpose()?.unwrap_or(1e-8),
                    hl_sz_decimals: m.get("hl_sz_decimals").map(integer).transpose()
                        .with_context(|| format!("invalid specs.{coin}.hl_sz_decimals: expected integer in i64 range"))?.unwrap_or(4),
                    bucket: req_s(m, "bucket").unwrap_or_else(|_| "alt".into()),
                    enforce_2bps_depth_multiple: m
                        .get("enforce_2bps_depth_multiple")
                        .map(num)
                        .transpose()?,
                },
            );
        }
    }
    let mut strategy_params = BTreeMap::new();
    if let Some(value) = obj.get("strategy_params").filter(|value| !value.is_null()) {
        let raw = as_map(value).context("strategy_params must be a mapping")?;
        for (name, params) in raw {
            match params {
                Value::Object(m) => {
                    strategy_params.insert(name.clone(), m.clone());
                }
                Value::Null => {}
                _ => bail!("strategy_params.{name} must be a mapping"),
            }
        }
    }
    Ok(Config {
        strategy: req_s(obj, "strategy").unwrap_or_else(|_| "hl_okx_basis".into()),
        capital_usd: req_f(obj, "capital_usd")?,
        leverage: req_f(obj, "leverage")?,
        leverage_cap: req_f(obj, "leverage_cap")?,
        margin_mode: req_s(obj, "margin_mode").unwrap_or_else(|_| "isolated".into()),
        majors: str_list(obj.get("majors")),
        secondaries: str_list(obj.get("secondaries")),
        fees: Fees {
            okx_taker_bps: req_f(fees_v, "okx_taker_bps")?,
            hl_taker_bps: req_f(fees_v, "hl_taker_bps")?,
            min_slip_bps_per_leg: req_f(fees_v, "min_slip_bps_per_leg")?,
            major_slip_buffer_bps: req_f(fees_v, "major_slip_buffer_bps")?,
            alt_slip_buffer_bps: req_f(fees_v, "alt_slip_buffer_bps")?,
            extra_buffer_bps: req_f(fees_v, "extra_buffer_bps")?,
            major_entry_threshold_bps: req_f(fees_v, "major_entry_threshold_bps")?,
            alt_entry_threshold_bps: req_f(fees_v, "alt_entry_threshold_bps")?,
        },
        risk: RiskCfg {
            stop_adverse_major_bps: req_f(risk_v, "stop_adverse_major_bps")?,
            stop_adverse_alt_bps: req_f(risk_v, "stop_adverse_alt_bps")?,
            take_profit_converge_major_bps: req_f(risk_v, "take_profit_converge_major_bps")?,
            take_profit_converge_alt_bps: req_f(risk_v, "take_profit_converge_alt_bps")?,
            soft_drawdown_pct: req_f(risk_v, "soft_drawdown_pct")?,
            hard_drawdown_pct: req_f(risk_v, "hard_drawdown_pct")?,
            daily_loss_pct: req_f(risk_v, "daily_loss_pct")?,
            max_hold_hours: req_f(risk_v, "max_hold_hours")?,
            hard_hold_hours: req_f(risk_v, "hard_hold_hours")?,
            single_trade_loss_pct_of_capital: req_f(risk_v, "single_trade_loss_pct_of_capital")?,
            max_concurrent_symbols: req_i(risk_v, "max_concurrent_symbols")?,
            second_leg_send_deadline_ms: req_i(risk_v, "second_leg_send_deadline_ms")?,
            second_leg_fill_deadline_ms: req_i(risk_v, "second_leg_fill_deadline_ms")?,
            quote_freshness_ms: req_i(risk_v, "quote_freshness_ms")?,
            book_stale_ms: req_i(risk_v, "book_stale_ms")?,
            hl_meta_refresh_ms: req_i(risk_v, "hl_meta_refresh_ms")?,
            okx_tiers_refresh_ms: req_i(risk_v, "okx_tiers_refresh_ms")?,
            usdc_usdt_halt_bps: req_f(risk_v, "usdc_usdt_halt_bps")?,
            okx_funding_blackout_seconds: req_f(risk_v, "okx_funding_blackout_seconds")?,
            hl_funding_blackout_seconds: req_f(risk_v, "hl_funding_blackout_seconds")?,
            confirm_snapshots: req_i(risk_v, "confirm_snapshots")?,
            confirm_min_gap_ms: req_i(risk_v, "confirm_min_gap_ms")?,
            confirm_max_gap_ms: req_i(risk_v, "confirm_max_gap_ms")?,
            depth_multiple_general: req_f(risk_v, "depth_multiple_general")?,
            sol_depth_2bps_multiple: req_f(risk_v, "sol_depth_2bps_multiple")?,
            mmr_buffer_multiple: req_f(risk_v, "mmr_buffer_multiple")?,
            mark_mid_diverge_halt_bps: req_f(risk_v, "mark_mid_diverge_halt_bps")?,
            local_exec_conflict_abort_bps: req_f(risk_v, "local_exec_conflict_abort_bps")?,
            funding_reversal_8h_bps: req_f(risk_v, "funding_reversal_8h_bps")?,
        },
        blacklist: Blacklist {
            exact_tokens: str_list(bl_v.get("exact_tokens"))
                .into_iter()
                .map(|s| s.to_uppercase())
                .collect(),
            prefixes: str_list(bl_v.get("prefixes"))
                .into_iter()
                .map(|s| s.to_uppercase())
                .collect(),
        },
        specs,
        strategy_params,
        repo_root: repo_root_from_config(&path),
        config_path: path,
    })
}
