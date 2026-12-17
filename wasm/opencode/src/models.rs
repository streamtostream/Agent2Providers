//! 来源：旧主仓 feat/opencode-provider 分支 `providers/opencode/models.rs` 的 Zen 档清单移植。
//! 用途：Zen 82 个模型的静态兜底（id/label/context/免费标记）+ 远程目录刷新与宿主 catalog 缓存。
//! 远程 GET https://opencode.ai/zen/v1/models 不返回 limit/free，按同一判据回填。

use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};
use std::collections::BTreeSet;

use super::{account, emulation, errors};

const MODELS_URL: &str = "https://opencode.ai/zen/v1/models";
const TTL_MS: i64 = 5 * 60 * 1000;
const MAX_MODELS: usize = 4096;

/// (id, label, context, output)，前 10 个为免费档。
const ZEN_MODELS: [(&str, &str, u64, u64); 82] = [
    ("big-pickle", "Big Pickle", 200000, 32000),
    ("ling-3.1-flash-free", "Ling 3.1 Flash Free", 262144, 32768),
    ("mimo-v2.6-flash-free", "MiMo V2.6 Flash Free", 200000, 32000),
    ("muse-spark-1.2-contributor-free", "Muse Spark 1.2 Contributor Free", 1048576, 131072),
    ("muse-spark-1.3-contributor-free", "Muse Spark 1.3 Contributor Free", 1048576, 131072),
    ("nemotron-3.5-lightning-free", "Nemotron 3.5 Lightning Free", 262144, 262144),
    ("jev-1.13-free", "Jev 1.13 Free", 131072, 8192),
    ("step-5-preview-free", "Step 5 Preview Free", 1000000, 65536),
    ("longcat-2.5-preview-free", "LongCat 2.5 Preview Free", 1000000, 131072),
    ("space-bunny-free", "Space Bunny Free", 1048576, 524288),
    ("claude-fable-5", "Claude Fable 5", 1000000, 128000),
    ("jev-1.13", "Jev 1.13", 131072, 8192),
    ("claude-fable-5-1", "Claude Fable 5.1", 1000000, 128000),
    ("claude-haiku-4-5", "Claude Haiku 4.5", 200000, 64000),
    ("claude-haiku-5-5", "Claude Haiku 5.5", 1000000, 128000),
    ("claude-opus-4-5", "Claude Opus 4.5", 200000, 64000),
    ("claude-opus-4-6", "Claude Opus 4.6", 1000000, 128000),
    ("claude-opus-4-7", "Claude Opus 4.7", 1000000, 128000),
    ("claude-opus-4-8", "Claude Opus 4.8", 1000000, 128000),
    ("claude-opus-5", "Claude Opus 5", 1000000, 128000),
    ("claude-opus-5-5", "Claude Opus 5.5", 1000000, 128000),
    ("claude-sonnet-4-5", "Claude Sonnet 4.5", 1000000, 64000),
    ("claude-sonnet-4-6", "Claude Sonnet 4.6", 1000000, 64000),
    ("claude-sonnet-5", "Claude Sonnet 5", 1000000, 128000),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5", 1000000, 128000),
    ("deepseek-v4-flash", "DeepSeek V4 Flash", 1000000, 384000),
    ("deepseek-v4.1-flash", "DeepSeek V4.1 Flash", 1000000, 384000),
    ("deepseek-v4-pro", "DeepSeek V4 Pro", 1000000, 384000),
    ("gemini-3-flash", "Gemini 3 Flash", 1048576, 65536),
    ("gemini-3.1-pro", "Gemini 3.1 Pro", 1048576, 65536),
    ("gemini-3.5-flash", "Gemini 3.5 Flash", 1048576, 65536),
    ("gemini-3.5-flash-lite", "Gemini 3.5 Flash Lite", 1048576, 65536),
    ("gemini-3.6-flash", "Gemini 3.6 Flash", 1048576, 65536),
    ("gemini-3.7-flash", "Gemini 3.7 Flash", 1048576, 65536),
    ("gemini-3.8-flash", "Gemini 3.8 Flash", 1048576, 65536),
    ("glm-5", "GLM 5", 204800, 131072),
    ("glm-5.1", "GLM 5.1", 204800, 131072),
    ("glm-5.2", "GLM 5.2", 1000000, 131072),
    ("glm-5.3", "GLM 5.3", 1000000, 131072),
    ("glm-5.3-flash", "GLM 5.3 Flash", 1000000, 131072),
    ("gpt-5", "GPT-5", 400000, 128000),
    ("gpt-5-codex", "GPT-5 Codex", 400000, 128000),
    ("gpt-5-nano", "GPT-5 Nano", 400000, 128000),
    ("gpt-5.1", "GPT-5.1", 400000, 128000),
    ("gpt-5.1-codex", "GPT-5.1 Codex", 400000, 128000),
    ("gpt-5.1-codex-max", "GPT-5.1 Codex Max", 400000, 128000),
    ("gpt-5.1-codex-mini", "GPT-5.1 Codex Mini", 400000, 128000),
    ("gpt-5.2", "GPT-5.2", 400000, 128000),
    ("gpt-5.2-codex", "GPT-5.2 Codex", 400000, 128000),
    ("gpt-5.3-codex", "GPT-5.3 Codex", 400000, 128000),
    ("gpt-5.3-codex-spark", "GPT-5.3 Codex Spark", 128000, 128000),
    ("gpt-5.4", "GPT-5.4", 1050000, 128000),
    ("gpt-5.4-mini", "GPT-5.4 Mini", 400000, 128000),
    ("gpt-5.4-nano", "GPT-5.4 Nano", 400000, 128000),
    ("gpt-5.4-pro", "GPT-5.4 Pro", 1050000, 128000),
    ("gpt-5.5", "GPT-5.5", 1050000, 128000),
    ("gpt-5.5-pro", "GPT-5.5 Pro", 1050000, 128000),
    ("gpt-5.6-luna", "GPT-5.6 Luna", 1050000, 128000),
    ("gpt-5.6-sol", "GPT-5.6 Sol", 1050000, 128000),
    ("gpt-6-astra", "GPT-6 Astra", 1050000, 128000),
    ("gpt-6-sol", "GPT-6 Sol", 1050000, 128000),
    ("gpt-6.1-sol", "GPT-6.1 Sol", 1050000, 128000),
    ("gpt-6-luna", "GPT-6 Luna", 1050000, 128000),
    ("gpt-5.6-terra", "GPT-5.6 Terra", 1050000, 128000),
    ("grok-4.5", "Grok 4.5", 500000, 500000),
    ("grok-4.6", "Grok 4.6", 500000, 500000),
    ("grok-4.7", "Grok 4.7", 500000, 500000),
    ("grok-build-0.1", "Grok Build 0.1", 256000, 256000),
    ("kimi-k2.5", "Kimi K2.5", 262144, 65536),
    ("kimi-k2.6", "Kimi K2.6", 262144, 65536),
    ("kimi-k2.7-code", "Kimi K2.7 Code", 262144, 262144),
    ("kimi-k3", "Kimi K3", 1048576, 131072),
    ("minimax-m2.5", "MiniMax M2.5", 204800, 131072),
    ("minimax-m2.7", "MiniMax M2.7", 204800, 131072),
    ("minimax-m3", "MiniMax M3", 512000, 128000),
    ("muse-spark-1.2", "Muse Spark 1.2", 1048576, 131072),
    ("muse-spark-1.3", "Muse Spark 1.3", 1048576, 131072),
    ("mistral-large-4", "Mistral Large 4", 524288, 262144),
    ("qwen3.5-plus", "Qwen 3.5 Plus", 262144, 65536),
    ("qwen3.6-plus", "Qwen 3.6 Plus", 262144, 65536),
    ("qwen3.8-flash", "Qwen 3.8 Flash", 1000000, 131072),
    ("qwen3.8-max", "Qwen 3.8 Max", 262144, 131072),
];

/// 免费档判据（与旧实现一致）：`big-pickle` + `-free` 后缀，大小写敏感。
pub fn is_free(id: &str) -> bool {
    id == "big-pickle" || id.ends_with("-free")
}

/// 静态条目 → 兼容宿主 catalog 的模型对象（含旧实现的 limit/free 字段）。
fn model(id: &str, label: &str, context: u64, output: u64) -> Value {
    json!({
        "id": id,
        "name": label,
        "label": label,
        "object": "model",
        "owned_by": "opencode",
        "created": 0,
        "context": context,
        "maxInputTokens": context,
        "maxOutputTokens": output,
        "limit": { "context": context, "output": output },
        "free": is_free(id),
        "supportsToolCall": true,
        "supportsReasoning": true,
        "supportsImages": false,
    })
}

pub fn fallback_models() -> Vec<Value> {
    ZEN_MODELS
        .iter()
        .map(|(id, label, context, output)| model(id, label, *context, *output))
        .collect()
}

fn limit_of(id: &str) -> Option<(u64, u64)> {
    ZEN_MODELS
        .iter()
        .find(|(model_id, _, _, _)| *model_id == id)
        .map(|(_, _, context, output)| (*context, *output))
}

/// 远程条目回填静态兜底里的 limit 与 free（两者上游都不返回），只补缺失不覆盖。
fn merge_limits(models: &[Value]) -> Vec<Value> {
    models
        .iter()
        .map(|item| {
            let id = item.get("id").and_then(Value::as_str).unwrap_or("");
            let mut entry = item.clone();
            if let Some(object) = entry.as_object_mut() {
                if !object.contains_key("limit") || !object.contains_key("free") {
                    let (free, limit) = limit_of(id)
                        .map(|(context, output)| {
                            (is_free(id), json!({ "context": context, "output": output }))
                        })
                        .unwrap_or_else(|| (is_free(id), Value::Null));
                    if !object.contains_key("limit") && !limit.is_null() {
                        object.insert("limit".to_string(), limit);
                    }
                    if !object.contains_key("free") {
                        object.insert("free".to_string(), json!(free));
                    }
                    if !object.contains_key("maxInputTokens") {
                        if let Some(context) = object["limit"]["context"].as_u64() {
                            object.insert("maxInputTokens".to_string(), json!(context));
                        }
                    }
                    if !object.contains_key("supportsToolCall") {
                        object.insert("supportsToolCall".to_string(), json!(true));
                    }
                }
            }
            entry
        })
        .collect()
}

pub fn cached() -> Result<Value> {
    let cached = sdk::catalog::cached()?;
    if cached["models"].is_array() && cached["meta"].is_object() {
        // 远程成功的空目录是有效快照，不能偷偷回滚到静态清单。
        Ok(json!({ "models": cached["models"], "meta": cached["meta"] }))
    } else {
        Ok(json!({
            "models": fallback_models(),
            "meta": { "remote": false, "refreshed_at": 0 }
        }))
    }
}

fn fetch() -> Result<Vec<Value>> {
    let response = http::open_timeout(
        "GET",
        MODELS_URL,
        json!({ "accept": "application/json", "user-agent": emulation::USER_AGENT }),
        None,
        10_000,
    )?;
    let status = response.status;
    let bytes = response.bytes(4 * 1024 * 1024)?;
    let payload: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Error::http(502, "OpenCode 模型目录未返回有效 JSON"))?;
    if !(200..300).contains(&status) {
        return Err(errors::http_error(status, &payload));
    }
    if payload.get("error").is_some_and(|error| !error.is_null()) {
        return Err(errors::http_error(502, &payload));
    }
    let rows = payload["data"]
        .as_array()
        .or_else(|| payload.as_array())
        .ok_or_else(|| Error::http(502, "OpenCode 模型目录格式无法识别"))?;
    if rows.len() > MAX_MODELS {
        return Err(Error::http(502, "OpenCode 模型目录超过条目限制"));
    }
    let mut seen = BTreeSet::new();
    let mut models = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
            .ok_or_else(|| Error::http(502, "OpenCode 模型条目缺少合法标识"))?;
        if !seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let mut entry = row.clone();
        if entry.get("name").is_none_or(|name| !name.is_string()) {
            let label = ZEN_MODELS
                .iter()
                .find(|(model_id, _, _, _)| *model_id == id)
                .map(|(_, label, _, _)| *label)
                .unwrap_or(id);
            entry["name"] = json!(label);
            entry["label"] = json!(label);
        }
        entry["object"] = json!("model");
        models.push(entry);
    }
    let models = merge_limits(&models);
    let list = json!({ "models": models });
    if list.to_string().len() > 256 * 1024 {
        return Err(Error::http(502, "OpenCode 模型目录超过快照大小限制"));
    }
    Ok(models)
}

pub fn refresh(params: &Value) -> Result<Value> {
    let previous = cached()?;
    if !params["force"].as_bool().unwrap_or(false) {
        let age = sdk::now().saturating_sub(previous["meta"]["refreshed_at"].as_i64().unwrap_or(0));
        if previous["meta"]["remote"] == true && (0..TTL_MS).contains(&age) {
            let count = previous["models"].as_array().map(Vec::len).unwrap_or(0);
            return Ok(sdk::catalog::unchanged(count));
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
        Ok(models) => Ok(sdk::catalog::refreshed(models)),
        Err(error) if errors::host_failure(&error) => Err(error),
        Err(error) => Ok(sdk::catalog::failed(&errors::redact_text(&error.message, ""))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zen_static_list_has_82_models_with_limits() {
        assert_eq!(ZEN_MODELS.len(), 82);
        assert!(ZEN_MODELS
            .iter()
            .all(|(_, _, context, output)| *context > 0 && *output > 0));
    }

    #[test]
    fn first_ten_are_free() {
        let free = ZEN_MODELS.iter().filter(|(id, _, _, _)| is_free(id)).count();
        assert_eq!(free, 10);
        assert!(is_free("big-pickle"));
        assert!(is_free("mimo-v2.6-flash-free"));
        assert!(!is_free("mimo-v2.6-flash"));
    }

    #[test]
    fn fallback_entries_carry_limit_and_free() {
        let models = fallback_models();
        assert_eq!(models.len(), 82);
        assert_eq!(models[0]["id"], "big-pickle");
        assert_eq!(models[0]["free"], true);
        assert_eq!(models[0]["limit"]["context"], 200000);
        assert_eq!(models[0]["name"], "Big Pickle");
    }

    #[test]
    fn merge_limits_backfills_missing_fields() {
        let remote = vec![json!({ "id": "claude-sonnet-5" })];
        let merged = merge_limits(&remote);
        assert_eq!(merged[0]["limit"]["context"], 1000000);
        assert_eq!(merged[0]["free"], false);
        assert_eq!(merged[0]["name"], "Claude Sonnet 5");
    }
}
