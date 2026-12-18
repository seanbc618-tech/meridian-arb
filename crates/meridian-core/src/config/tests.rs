use super::{load::repo_root_from_config, *};
use anyhow::Result;
use serde_json::json;
use serde_yaml::Value as Yaml;
use std::{fs, path::Path};

#[test]
fn default_config_and_linear_helpers() -> Result<()> {
    let mut cfg = load_config(None)?;
    assert_eq!(cfg.config_path, cfg.repo_root.join("paper/config.yaml"));
    assert!(cfg.repo_root.join("Cargo.toml").is_file());
    assert_eq!(
        repo_root_from_config(Path::new("paper/config.yaml")),
        Path::new(".")
    );
    assert_eq!(
        repo_root_from_config(Path::new("config.yaml")),
        Path::new(".")
    );
    assert_eq!(planned_notional(&cfg)?, 10_000.0);
    for (coin, entry, stop, converge) in [
        ("BTC", 32., 15., 4.),
        ("SOL", 32., 20., 4.),
        ("DOGE", 40., 20., 6.),
    ] {
        assert_eq!(entry_threshold_bps(&cfg, coin), entry);
        assert_eq!(stop_adverse_bps(&cfg, coin), stop);
        assert_eq!(converge_bps(&cfg, coin), converge);
    }
    cfg.majors.extend(["BTC".into(), "XRP".into()]);
    cfg.secondaries = ["SOL", "DOGE", "ETH", "DOGE", "SUI"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        active_coins(&cfg),
        ["BTC", "ETH", "SOL", "XRP", "DOGE", "SUI"]
    );
    ensure_coin_spec(&mut cfg, "BTC");
    assert_eq!(symbol_spec(&cfg, "BTC")?.okx_ct_val, 0.01);
    ensure_coin_spec(&mut cfg, "XRP");
    ensure_coin_spec(&mut cfg, "DOGE");
    assert_eq!(symbol_spec(&cfg, "XRP")?.bucket, "major");
    assert_eq!(symbol_spec(&cfg, "DOGE")?.bucket, "alt");
    cfg.majors.push("DOGE".into());
    ensure_coin_spec(&mut cfg, "DOGE");
    assert_eq!(symbol_spec(&cfg, "DOGE")?.bucket, "alt");
    assert_eq!(venue_symbol(&cfg, "DOGE", "okx")?, "DOGE-USDT-SWAP");
    assert_eq!(venue_symbol(&cfg, "DOGE", "hl")?, "DOGE");
    assert!(venue_symbol(&cfg, "UNLISTED", "hl").is_err());
    assert!(venue_symbol(&cfg, "DOGE", "unknown").is_err());
    Ok(())
}

#[test]
fn yaml_loading_rejects_invalid_numeric_fields_and_sections() -> Result<()> {
    let cfg = load_config(None)?;
    let original: Yaml = serde_yaml::from_str(&fs::read_to_string(cfg.config_path)?)?;
    let root = crate::download::report_directory(&std::env::temp_dir())?;
    let path = root.join("config.yaml");
    let load = |doc: &Yaml| -> Result<Config> {
        fs::write(&path, serde_yaml::to_string(doc)?)?;
        load_config(Some(&path))
    };
    for key in ["fees", "risk", "capital_usd"] {
        let mut doc = original.clone();
        doc.as_mapping_mut().unwrap().remove(Yaml::from(key));
        assert!(load(&doc)
            .unwrap_err()
            .to_string()
            .contains(&format!("missing {key}")));
    }
    for raw in [
        "\"NaN\"",
        "\"inf\"",
        "\"-inf\"",
        "\"infinity\"",
        ".nan",
        ".inf",
    ] {
        let mut doc = original.clone();
        doc["capital_usd"] = serde_yaml::from_str(raw)?;
        let error = format!("{:#}", load(&doc).unwrap_err());
        assert!(
            error.contains("capital_usd") && error.contains("finite"),
            "{error}"
        );
    }
    for raw in ["2.5", "1e80", "9223372036854775808", "\"NaN\""] {
        let mut doc = original.clone();
        doc["risk"]["confirm_snapshots"] = serde_yaml::from_str(raw)?;
        assert!(format!("{:#}", load(&doc).unwrap_err()).contains("confirm_snapshots"));
    }
    let mut doc = original.clone();
    doc["specs"]["BTC"]["hl_sz_decimals"] = serde_yaml::from_str("2.5")?;
    assert!(load(&doc)
        .unwrap_err()
        .to_string()
        .contains("hl_sz_decimals"));
    doc = original;
    doc["strategy_params"]["grid"] = Yaml::Bool(true);
    assert!(load(&doc)
        .unwrap_err()
        .to_string()
        .contains("strategy_params.grid"));
    doc["strategy_params"]["grid"] = Yaml::Null;
    doc["risk"]["confirm_snapshots"] = serde_yaml::from_str("2.0")?;
    doc["blacklist"] = serde_yaml::from_str("{exact_tokens: [skhy, skhx], prefixes: [skhynix]}")?;
    let edited = load(&doc)?;
    assert_eq!(edited.risk.confirm_snapshots, 2);
    assert!(!edited.strategy_params.contains_key("grid"));
    assert_eq!(edited.blacklist.exact_tokens, ["SKHY", "SKHX"]);
    assert_eq!(edited.blacklist.prefixes, ["SKHYNIX"]);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn yaml_conversion_and_parameter_boundaries() -> Result<()> {
    let yaml = serde_yaml::from_str("root: [true, null, {7: !custom value}, [1, false]]")?;
    assert_eq!(
        yaml_to_json(&yaml),
        json!({"root":[true,null,{"7":"value"},[1,false]]})
    );
    let params = json!({"nan":"NaN","inf":"inf","fractional":2.5,"whole":2.0,"numeric":"12",
        "max":i64::MAX,"min":i64::MIN,"max_string":"9223372036854775807","overflow":1e50,
        "upper_float":9223372036854775808.0,"below_min":"-9223372036854775809","negative_overflow":-1e50,"nil":null,"flag":true});
    let p = params.as_object().unwrap();
    for key in ["nan", "inf", "nil", "flag", "missing"] {
        assert_eq!(param_f64(p, key), None);
    }
    for key in [
        "fractional",
        "overflow",
        "negative_overflow",
        "upper_float",
        "below_min",
        "nan",
        "missing",
    ] {
        assert_eq!(param_i64(p, key), None, "{key}");
    }
    assert_eq!(param_f64(p, "numeric"), Some(12.0));
    assert_eq!(param_i64(p, "whole"), Some(2));
    assert_eq!(param_i64(p, "max"), Some(i64::MAX));
    assert_eq!(param_i64(p, "min"), Some(i64::MIN));
    assert_eq!(param_i64(p, "max_string"), Some(i64::MAX));
    assert_eq!(param_str(p, "numeric").as_deref(), Some("12"));
    assert_eq!(param_str(p, "flag").as_deref(), Some("true"));
    assert_eq!(param_str(p, "nil"), None);
    assert_eq!(param_str(p, "missing"), None);
    assert!(param_present(p, "flag"));
    assert!(!param_present(p, "nil") && !param_present(p, "missing"));
    Ok(())
}

#[test]
fn planned_notional_enforces_valid_inputs_and_cap() -> Result<()> {
    let cfg = load_config(None)?;
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        for field in ["capital_usd", "leverage", "leverage_cap"] {
            let mut modified = cfg.clone();
            match field {
                "capital_usd" => modified.capital_usd = invalid,
                "leverage" => modified.leverage = invalid,
                _ => modified.leverage_cap = invalid,
            }
            assert!(planned_notional(&modified)
                .unwrap_err()
                .to_string()
                .contains(field));
        }
    }
    let mut cfg = cfg;
    cfg.leverage = cfg.leverage_cap + 5e-13;
    assert!(planned_notional(&cfg).is_ok());
    cfg.leverage = cfg.leverage_cap + 2e-12;
    assert!(planned_notional(&cfg).is_err());
    cfg.leverage = cfg.leverage_cap;
    assert_eq!(planned_notional(&cfg)?, 15_000.0);
    cfg.capital_usd = f64::MAX;
    assert!(planned_notional(&cfg).is_err());
    Ok(())
}
