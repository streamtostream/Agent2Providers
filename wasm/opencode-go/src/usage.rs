//! OpenCode Go 订阅用量：从旧 `providers/opencode/usage.rs` 移植 GET /zen/go/v1/usage。
//! 用途：把 `{"usage":{"<name>":{"status":"active","percent":42.5}}}` 转成 WASM 插件
//! `usage.query` 的 windows 格式；15s 命中 / 60s 空结果缓存用 `sdk::state` 实现。
//! 网络调用必须是 `sdk::http::open`，不引入 reqwest。

use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};

use super::{account, emulation, errors};

const USAGE_URL: &str = "https://opencode.ai/zen/go/v1/usage";
const CACHE_KEY: &str = "opencode-go-usage-v1";
const CACHE_SCHEMA: u32 = 1;
const TTL_HIT_MS: i64 = 15_000;
const TTL_MISS_MS: i64 = 60_000;

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .filter(|value| value.is_finite())
}

fn empty(result: &Value) -> bool {
    result["windows"]
        .as_array()
        .map_or(true, |windows| windows.is_empty())
}

fn cached() -> Option<Value> {
    let snapshot = sdk::state::get(sdk::state::Scope::Account, CACHE_KEY, CACHE_SCHEMA).ok()?;
    let value = snapshot.value;
    if !value.is_object() {
        return None;
    }
    let at = value["at"].as_i64().unwrap_or(0);
    let ttl = if empty(&value) { TTL_MISS_MS } else { TTL_HIT_MS };
    let age = sdk::now().saturating_sub(at);
    if age >= 0 && age < ttl {
        let mut result = value.clone();
        if let Some(object) = result.as_object_mut() {
            object.remove("at");
        }
        Some(result)
    } else {
        None
    }
}

fn store(result: &Value) {
    let revision = sdk::state::get(sdk::state::Scope::Account, CACHE_KEY, CACHE_SCHEMA)
        .ok()
        .map(|snapshot| snapshot.revision)
        .unwrap_or(0);
    let ttl = if empty(result) { TTL_MISS_MS } else { TTL_HIT_MS };
    let mut value = result.clone();
    value["at"] = json!(sdk::now());
    let _ = sdk::state::compare_exchange(
        sdk::state::Scope::Account,
        CACHE_KEY,
        CACHE_SCHEMA,
        revision,
        value,
        ttl,
    );
}

/// 上游百分比按「已用」口径呈现，剩余百分比 = 100 - percent。
fn convert(payload: &Value) -> Result<Value> {
    let usage = payload["usage"]
        .as_object()
        .or_else(|| payload.as_object())
        .ok_or_else(|| Error::http(502, "OpenCode Go 用量响应格式无法识别"))?;
    if let Some(code) = payload["error"].as_str().filter(|code| !code.is_empty()) {
        return Err(Error::http(502, format!("OpenCode Go 用量返回错误：{code}")));
    }
    let mut windows = Vec::new();
    for (name, entry) in usage {
        if name == "at" || name.len() > 128 || !entry.is_object() {
            continue;
        }
        let Some(percent) = number(&entry["percent"]).filter(|value| (0.0..=100.0).contains(value))
        else {
            continue;
        };
        let remaining = (100.0 - percent).clamp(0.0, 100.0);
        windows.push(json!({
            "label": name,
            "window": name,
            "key": name,
            "unit": "%",
            "amount": percent,
            "remaining": remaining,
            "limit": 100.0,
            "remainingPercent": remaining,
            "status": entry["status"].as_str().unwrap_or(""),
            "resetsAt": errors::timestamp(&entry["resetsAt"]),
        }));
    }
    if windows.is_empty() {
        // 没有可用读数时如实报错，不把缺失当成零余额。
        return Err(Error::http(502, "OpenCode Go 未返回可用额度读数，未假报零余额"));
    }
    Ok(json!({
        "provider": "opencode-go",
        "unit": "%",
        "windows": windows,
        "warnings": []
    }))
}

pub fn query() -> Result<Value> {
    if let Some(value) = cached() {
        return Ok(value);
    }
    let record = sdk::account()?;
    let key = account::api_key(&record["secret"])?;
    let response = http::open(
        "GET",
        USAGE_URL,
        json!({
            "Authorization": format!("Bearer {key}"),
            "Accept": "application/json",
            "User-Agent": emulation::USER_AGENT,
        }),
        None,
    )
    .map_err(|mut error| {
        errors::redact(&mut error, &key);
        error
    })?;
    let status = response.status;
    let bytes = response.bytes(1024 * 1024)?;
    let payload: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Error::http(502, "OpenCode Go 用量未返回有效 JSON"))?;
    if !(200..300).contains(&status) {
        let mut error = errors::http_error(status, &payload);
        errors::redact(&mut error, &key);
        return Err(error);
    }
    account::unchanged(&record)?;
    let result = convert(&payload)?;
    store(&result);
    Ok(result)
}
