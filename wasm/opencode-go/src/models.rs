//! OpenCode Go 模型目录：从旧 `providers/opencode/models.rs` 的 Go 档 38 项静态清单转成常量。
//! 用途：`fallback_models()` 提供静态兜底；远程走 `sdk::http` 拉 `/zen/go/v1/models`，
//! 结果以 `models.refresh` 返回值交给宿主 catalog 缓存（`sdk::catalog::cached()` 读回）。

use std::collections::BTreeSet;

use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};

use super::{account, emulation, errors};

const MODELS_URL: &str = "https://opencode.ai/zen/go/v1/models";
const TTL_MS: i64 = 5 * 60 * 1000;

/// Go 档静态兜底清单（38 个，全部付费）：(id, context, output)
static GO_MODELS: &[(&str, u64, u64)] = &[
    ("deepseek-v4-flash", 1_000_000, 384_000),
    ("deepseek-v4-flash-vision-exp", 1_000_000, 384_000),
    ("deepseek-flash", 131_072, 8_192),
    ("deepseek-v4.1-flash", 1_000_000, 384_000),
    ("deepseek-v4-pro", 1_000_000, 384_000),
    ("glm-5.1", 204_800, 131_072),
    ("glm-5.2", 1_000_000, 131_072),
    ("glm-5.3", 1_000_000, 131_072),
    ("grok-4.6", 500_000, 500_000),
    ("grok-4.7", 500_000, 500_000),
    ("muse-spark-1.2-contributor", 1_048_576, 131_072),
    ("muse-spark-1.3-contributor", 1_048_576, 131_072),
    ("glm-5.3-flash", 1_000_000, 131_072),
    ("omen-alpha", 131_072, 8_192),
    ("gpt-5.6-luna", 1_050_000, 128_000),
    ("gpt-6-luna", 1_050_000, 128_000),
    ("claude-haiku-5-5", 1_000_000, 128_000),
    ("hy3", 256_000, 128_000),
    ("hy4-preview", 1_024_000, 64_000),
    ("kimi-k2.6", 262_144, 65_536),
    ("kimi-k2.7-code", 262_144, 262_144),
    ("kimi-k3", 1_048_576, 131_072),
    ("mimo-v2.5", 1_000_000, 128_000),
    ("mimo-v2.6-flash", 1_048_576, 131_072),
    ("mimo-v2.5-pro", 1_048_576, 128_000),
    ("mimo-v2.6-pro", 1_048_576, 131_072),
    ("minimax-m2.5", 204_800, 131_072),
    ("minimax-m2.7", 204_800, 131_072),
    ("minimax-m3", 1_000_000, 131_072),
    ("space-bunny", 1_048_576, 524_288),
    ("longcat-2.0", 1_000_000, 131_072),
    ("longcat-2.5-preview-free", 1_000_000, 131_072),
    ("step-5-preview-free", 1_000_000, 65_536),
    ("qwen3.6-plus", 1_000_000, 65_536),
    ("qwen3.7-max", 1_000_000, 65_536),
    ("qwen3.8-max", 1_000_000, 131_072),
    ("qwen3.8-flash", 1_000_000, 131_072),
    ("qwen3.7-plus", 1_000_000, 65_536),
];

/// 免费档判据（与旧实现一致）：只认 `-free` 后缀。
fn is_free(id: &str) -> bool {
    id.ends_with("-free")
}

fn model(id: &str, context: u64, output: u64) -> Value {
    let lower = id.to_ascii_lowercase();
    // 图片能力沿用已知系列，未知模型不凭空标记支持。
    let images = lower.starts_with("claude-")
        || lower.starts_with("gpt-")
        || lower.contains("gemini")
        || lower.contains("kimi")
        || lower.starts_with("mimo-")
        || lower.contains("vision")
        || lower == "space-bunny";
    json!({
        "id": id, "name": id, "object": "model", "created": 0, "owned_by": "opencode",
        "limit": { "context": context, "output": output }, "free": is_free(id),
        "maxInputTokens": context, "maxOutputTokens": output,
        "supportsToolCall": true, "supportsReasoning": true, "supportsImages": images,
        "kind": "chat"
    })
}

pub fn fallback_models() -> Vec<Value> {
    GO_MODELS
        .iter()
        .map(|(id, context, output)| model(id, *context, *output))
        .collect()
}

fn static_limits(id: &str) -> Option<(u64, u64)> {
    GO_MODELS
        .iter()
        .find(|(model, _, _)| *model == id)
        .map(|(_, context, output)| (*context, *output))
}

pub fn cached() -> Result<Value> {
    let cached = sdk::catalog::cached()?;
    if cached["models"].is_array() && cached["meta"].is_object() {
        // 远程成功的空目录是有效快照，不偷偷回滚到静态清单。
        Ok(json!({ "models": cached["models"], "meta": cached["meta"] }))
    } else {
        Ok(json!({
            "models": fallback_models(),
            "meta": { "remote": false, "refreshed_at": 0 }
        }))
    }
}

fn outcome(mut list: Value, refreshed: bool, message: Option<String>) -> Value {
    list["refreshed"] = json!(refreshed);
    list["count"] = json!(list["models"].as_array().map(Vec::len).unwrap_or(0));
    if let Some(message) = message {
        list["message"] = json!(message);
    }
    list
}

/// GET https://opencode.ai/zen/go/v1/models ；上游不返回 limit 时按静态清单回填。
fn fetch() -> Result<Value> {
    let response = http::open_timeout(
        "GET",
        MODELS_URL,
        json!({ "Accept": "application/json", "User-Agent": emulation::USER_AGENT }),
        None,
        10_000,
    )?;
    let status = response.status;
    let bytes = response.bytes(4 * 1024 * 1024)?;
    let payload: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Error::http(502, "OpenCode Go 模型目录未返回有效 JSON"))?;
    if !(200..300).contains(&status) {
        return Err(errors::http_error(status, &payload));
    }
    if payload.get("error").is_some_and(|error| !error.is_null()) || payload["success"] == false {
        return Err(errors::http_error(502, &payload));
    }
    let rows = payload["data"]
        .as_array()
        .or_else(|| payload.as_array())
        .ok_or_else(|| Error::http(502, "OpenCode Go 模型目录格式无法识别"))?;
    if rows.len() > 4096 {
        return Err(Error::http(502, "OpenCode Go 模型目录超过条目限制"));
    }
    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    for row in rows {
        let id = row["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
            .ok_or_else(|| Error::http(502, "OpenCode Go 模型条目缺少合法标识"))?;
        if !seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let limits = static_limits(id);
        let (context, output) = limits.unwrap_or((0, 0));
        let mut entry = model(id, context, output);
        if limits.is_none() {
            if let Some(object) = entry.as_object_mut() {
                object.remove("limit");
                object.remove("maxInputTokens");
                object.remove("maxOutputTokens");
            }
        }
        if let Some(name) = row["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty() && name.len() <= 512)
        {
            entry["name"] = json!(name);
        }
        if let Some(limit) = row.get("limit").filter(|value| value.is_object()) {
            entry["limit"] = limit.clone();
        }
        models.push(entry);
    }
    let list = json!({
        "models": models,
        "meta": { "remote": true, "refreshed_at": sdk::now() }
    });
    if list.to_string().len() > 256 * 1024 {
        return Err(Error::http(502, "OpenCode Go 模型目录超过快照大小限制"));
    }
    Ok(list)
}

pub fn refresh(params: &Value) -> Result<Value> {
    let previous = cached()?;
    if !params["force"].as_bool().unwrap_or(false) && previous["meta"]["remote"] == true {
        let age = sdk::now().saturating_sub(previous["meta"]["refreshed_at"].as_i64().unwrap_or(0));
        if (0..TTL_MS).contains(&age) {
            return Ok(outcome(previous, false, None));
        }
    }
    let record = if params["account"].as_str().is_some_and(|id| !id.is_empty()) {
        Some(sdk::account()?)
    } else {
        None
    };
    let result = fetch();
    if let Some(record) = &record {
        account::unchanged(record)?;
    }
    match result {
        Ok(list) => Ok(outcome(list, true, None)),
        Err(error) if errors::host_failure(&error) => Err(error),
        Err(error) => Ok(outcome(
            previous,
            false,
            Some(format!(
                "OpenCode Go 目录未能刷新，已保留当前清单：{}",
                errors::redact_text(&error.message, "")
            )),
        )),
    }
}
