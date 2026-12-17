//! 来源：仿照 wasm/commandcode/src/errors.rs，并按旧分支 opencode/adapter.rs 的分类口径改写。
//! 用途：Zen 档上游 OpenAI 形态错误分类 —— 401→TokenExpired、403 FreeTierError→Fatal、
//! 429→QuotaLimited；流内错误不转空成功。

use agent2api_wasm_sdk::{json, Error, Value};

fn message(body: &Value) -> String {
    body["error"]["message"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            body["message"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
        })
        .or_else(|| body["error"].as_str().filter(|value| !value.trim().is_empty()))
        .or_else(|| body.as_str().filter(|value| !value.trim().is_empty()))
        .unwrap_or("OpenCode 上游错误")
        .chars()
        .take(8192)
        .collect()
}

fn code(body: &Value) -> String {
    body["error"]["code"]
        .as_str()
        .or_else(|| body["code"].as_str())
        .or_else(|| body["error"]["type"].as_str())
        .or_else(|| body["type"].as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn numeric(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .filter(|value| value.is_finite())
}

pub fn authentication_failure(body: &Value) -> bool {
    matches!(
        code(body).as_str(),
        "unauthorized"
            | "authentication_error"
            | "invalid_api_key"
            | "invalid_token"
            | "autherror"
            | "auth_error"
    ) || [
        "invalid api key",
        "invalid token",
        "unauthorized",
        "not signed in",
    ]
    .iter()
    .any(|pattern| message(body).to_ascii_lowercase().contains(pattern))
}

fn free_tier(body: &Value) -> bool {
    code(body) == "freetiererror"
        || message(body)
            .to_ascii_lowercase()
            .contains("free tier can only be used from within opencode")
}

fn reset_at(body: &Value) -> Option<i64> {
    for value in [
        body.get("reset_at"),
        body.get("resetAt"),
        body["error"].get("reset_at"),
        body["error"].get("resetAt"),
    ] {
        if let Some(raw) = value.and_then(numeric).filter(|at| *at > 0.0) {
            let at = if raw < 1e12 {
                (raw * 1000.0) as i64
            } else {
                raw as i64
            };
            return Some(at);
        }
    }
    [
        body.get("retry_after"),
        body.get("retryAfter"),
        body["error"].get("retry_after"),
    ]
    .into_iter()
    .flatten()
    .find_map(numeric)
    .filter(|seconds| *seconds > 0.0 && *seconds <= 31_536_000.0)
    .map(|seconds| agent2api_wasm_sdk::now().saturating_add((seconds * 1000.0) as i64))
}

pub fn classify(status: u16, body: &Value) -> Value {
    let raw = message(body);
    let (kind, mapped) = if status == 401 || authentication_failure(body) {
        ("token_expired", 401)
    } else if status == 403 && free_tier(body) {
        // 伪装失效是确定性失败，重试无意义。
        ("fatal", 403)
    } else if status == 429 {
        ("quota_limited", 429)
    } else {
        (
            "fatal",
            match status {
                400 | 403 | 404 | 413 | 422 | 501 => status,
                _ => 502,
            },
        )
    };
    json!({
        "kind": kind,
        "status": mapped,
        "message": raw,
        "upstream_code": numeric(&body["error"]["upstream_code"]).map(|n| n as i64)
            .or_else(|| numeric(&body["upstreamCode"]).map(|n| n as i64)),
        "reset_at": reset_at(body),
    })
}

pub fn http_error(status: u16, body: &Value) -> Error {
    let class = classify(status, body);
    let mapped = class["status"].as_u64().unwrap_or(502) as u16;
    let reported = code(body);
    let safe = !reported.is_empty()
        && reported.len() <= 128
        && reported
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte));
    let fallback = match class["kind"].as_str() {
        Some("token_expired") => "authentication_error",
        Some("quota_limited") => "rate_limit_error",
        _ if mapped == 403 => "permission_denied",
        _ if mapped == 400 || mapped == 422 => "invalid_request_error",
        _ => "upstream_error",
    };
    let mut error = Error::http(
        mapped,
        class["message"].as_str().unwrap_or("OpenCode 上游错误"),
    )
    .with_code(if safe { reported.as_str() } else { fallback });
    error.upstream_code = class["upstream_code"].as_i64();
    error.reset_at = class["reset_at"].as_i64();
    error
}

fn event_status(value: &Value) -> Option<u16> {
    for candidate in [
        value.get("status"),
        value.get("statusCode"),
        value["error"].get("status"),
        value["error"].get("statusCode"),
    ] {
        if let Some(status) = candidate
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .filter(|status| (400..600).contains(status))
        {
            return Some(status);
        }
    }
    None
}

pub fn event_error(event: &Value) -> Error {
    let status = event_status(event).unwrap_or(502);
    http_error(status, event)
}

pub fn error_event(error: &Error) -> Value {
    let status = error.status.unwrap_or(502);
    let mut frame = json!({ "error": { "message": error.message, "status": status,
        "type": error.code, "code": error.code, "upstreamCode": error.upstream_code,
        "resetAt": error.reset_at } });
    if let Some(reset) = error.reset_at.filter(|at| *at > agent2api_wasm_sdk::now()) {
        frame["retry_after"] =
            json!((reset - agent2api_wasm_sdk::now()).saturating_add(999) / 1000);
    }
    frame
}

/// 宿主/运输层失败（不是上游业务错误），不应被吞成「目录刷新失败」的普通提示。
pub fn host_failure(error: &Error) -> bool {
    matches!(
        error.code.as_deref(),
        Some(
            "forbidden"
                | "aborted"
                | "ABORT_ERR"
                | "cancelled"
                | "timeout"
                | "plugin_unavailable"
                | "plugin_resource_limit"
                | "plugin_protocol_error"
                | "account_changed"
        )
    ) || error.status == Some(499)
}

pub fn redact_text(text: &str, key: &str) -> String {
    let input = if key.is_empty() || key == "public" {
        text.to_string()
    } else {
        text.replace(key, "[redacted]")
    };
    input.chars().take(4096).collect()
}

pub fn redact(error: &mut Error, key: &str) {
    error.message = redact_text(&error.message, key);
}
