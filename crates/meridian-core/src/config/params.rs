use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::{Map, Value};

pub(super) fn num(v: &Value) -> Result<f64> {
    let number = match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| anyhow!("number out of range"))?,
        Value::String(s) => s.parse::<f64>().context("numeric string")?,
        other => bail!("expected number, got {other}"),
    };
    ensure!(number.is_finite(), "expected finite number, got {v}");
    Ok(number)
}

pub(super) fn integer(value: &Value) -> Result<i64> {
    if let Some(value) = value.as_i64() {
        return Ok(value);
    }
    if let Some(value) = value.as_u64() {
        return i64::try_from(value).context("integer out of i64 range");
    }
    if let Some(text) = value.as_str() {
        let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
        if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return text.parse::<i64>().context("integer out of i64 range");
        }
    }
    let number = num(value)?;
    // i64::MAX rounds up to 2^63 as f64, so this upper bound is exclusive.
    ensure!(
        number.fract() == 0.0 && (i64::MIN as f64..-(i64::MIN as f64)).contains(&number),
        "expected integer in i64 range, got {value}"
    );
    Ok(number as i64)
}

pub fn param_f64(params: &Map<String, Value>, key: &str) -> Option<f64> {
    params.get(key).and_then(|v| num(v).ok())
}

pub fn param_str(params: &Map<String, Value>, key: &str) -> Option<String> {
    match params.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

pub fn param_i64(params: &Map<String, Value>, key: &str) -> Option<i64> {
    params.get(key).and_then(|v| integer(v).ok())
}

pub fn param_present(params: &Map<String, Value>, key: &str) -> bool {
    params.get(key).is_some_and(|v| !v.is_null())
}
