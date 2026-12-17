//! 错误分类：仿照 `commandcode/src/errors.rs`，按旧 OpenCode 适配器的口径映射。
//! 用途：401 → token_expired，403 → fatal（伪装失效不重试），429 → quota_limited；
//! 时间戳解析与 token 脱敏均不依赖 chrono / reqwest，可在 wasm32 编译。

use agent2api_wasm_sdk as sdk;
use agent2api_wasm_sdk::{json, Error, Value};

const CONTENT_PATTERNS: &[&str] = &[
    "blocked by security policy",
    "unapproved channel",
    "illegal api invocation",
    "content_policy_refused",
];

fn message(body: &Value) -> String {
    body["error"]["message"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            body["message"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
        })
        .or_else(|| {
            body["error"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
        })
        .or_else(|| body.as_str().filter(|value| !value.trim().is_empty()))
        .unwrap_or("OpenCode Go 上游错误")
        .chars()
        .take(8192)
        .collect()
}

fn upstream_code(body: &Value) -> Option<i64> {
    [
        body.get("upstreamCode"),
        body.get("upstream_code"),
        body.get("code"),
        body["error"].get("code"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_i64)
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

pub fn authentication_failure(body: &Value) -> bool {
    let lower = message(body).to_ascii_lowercase();
    matches!(
        code(body).as_str(),
        "unauthorized" | "authentication_error" | "invalid_api_key" | "invalid_token" | "autherror"
    ) || [
        "invalid 'authorization' header",
        "invalid api key",
        "invalid token",
        "api key has expired",
        "not signed in",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
}

fn numeric(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .filter(|value| value.is_finite())
}

/// RFC3339（或数值秒 / 毫秒）→ Unix 毫秒；不引入 chrono。
fn parse_rfc3339(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let part = |start: usize, len: usize| -> Option<i64> {
        raw.get(start..start + len)?.parse().ok()
    };
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year = part(0, 4)?;
    let month = part(5, 2)?;
    let day = part(8, 2)?;
    let hour = part(11, 2)?;
    let minute = part(14, 2)?;
    let second = part(17, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut millis = (days * 86400 + hour * 3600 + minute * 60 + second) * 1000;
    let mut index = 19;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let mut scale = 100i64;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            millis += i64::from(bytes[index] - b'0') * scale;
            scale /= 10;
            index += 1;
        }
    }
    match bytes.get(index) {
        Some(b'Z' | b'z') => {}
        Some(sign @ (b'+' | b'-')) => {
            let offset_hour = part(index + 1, 2)?;
            let offset_minute = part(index + 4, 2)?;
            let seconds = offset_hour * 3600 + offset_minute * 60;
            let offset = if *sign == b'+' { -seconds } else { seconds };
            millis += offset * 1000;
        }
        _ => return None,
    }
    Some(millis)
}

pub fn timestamp(value: &Value) -> Option<i64> {
    if let Some(raw) = value.as_str() {
        if let Some(at) = parse_rfc3339(raw) {
            return Some(at).filter(|at| *at > 0);
        }
    }
    numeric(value)
        .filter(|at| *at > 0.0 && *at <= 8.64e15)
        .map(|at| {
            if at < 1e12 {
                (at * 1000.0) as i64
            } else {
                at as i64
            }
        })
}

fn reset_at(body: &Value) -> Option<i64> {
    for value in [
        body.get("reset_at"),
        body.get("resetAt"),
        body["error"].get("reset_at"),
        body["error"].get("resetAt"),
    ] {
        if let Some(at) = value.and_then(timestamp) {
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
    .map(|seconds| sdk::now().saturating_add((seconds * 1000.0) as i64))
}

/// 与 commandcode 一致的分类骨架：401 凭证失效、403 致命、429 限流/额度。
pub fn classify(status: u16, body: &Value) -> Value {
    let raw = message(body);
    let lower = raw.to_ascii_lowercase();
    let code = code(body);
    let blocked = matches!(
        code.as_str(),
        "content_filter" | "content_policy_refused" | "content_blocked"
    ) || CONTENT_PATTERNS
        .iter()
        .any(|pattern| lower.contains(pattern));
    let quota = status == 402
        || status == 429
        || [
            "premium_credits_exhausted",
            "insufficient credits",
            "insufficient_credits",
            "rate_limited",
            "usage limit",
            "window_limit",
            "upgrade_required",
        ]
        .iter()
        .any(|pattern| lower.contains(pattern) || code.contains(pattern));
    let (kind, mapped) = if blocked {
        ("content_blocked", 400)
    } else if quota {
        ("quota_limited", 429)
    } else if status == 401 || authentication_failure(body) {
        ("token_expired", 401)
    } else if status == 403 {
        // FreeTierError / 权限不足：伪装失效或 Key 无权，不重试、不续期。
        ("fatal", 403)
    } else {
        (
            "fatal",
            match status {
                400 | 404 | 413 | 422 | 503 => status,
                _ => 502,
            },
        )
    };
    json!({ "kind": kind, "status": mapped, "message": raw,
        "upstream_code": upstream_code(body), "reset_at": reset_at(body) })
}

pub fn http_error(status: u16, body: &Value) -> Error {
    let class = classify(status, body);
    let mapped = class["status"].as_u64().unwrap_or(502) as u16;
    let reported = code(body);
    let safe_reported = !reported.is_empty()
        && reported.len() <= 128
        && reported
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte));
    let fallback = match class["kind"].as_str() {
        Some("content_blocked") => "content_filter",
        Some("token_expired") => "authentication_error",
        Some("quota_limited") => "rate_limit_error",
        _ if mapped == 403 => "permission_denied",
        _ if mapped == 400 || mapped == 422 => "invalid_request_error",
        _ if mapped == 404 => "not_found",
        _ if mapped == 413 => "request_too_large",
        _ => "upstream_error",
    };
    let mut error = Error::http(
        mapped,
        class["message"].as_str().unwrap_or("OpenCode Go 上游错误"),
    )
    .with_code(if safe_reported {
        reported.as_str()
    } else {
        fallback
    });
    error.upstream_code = upstream_code(body);
    error.reset_at = reset_at(body);
    error
}

fn status(value: &Value) -> Option<u16> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .and_then(|value| u16::try_from(value).ok())
        .filter(|status| (400..600).contains(status))
}

pub fn event_error(event: &Value) -> Error {
    let mut body = event.clone();
    let raw = message(event);
    let trimmed = raw.trim().trim_start_matches('<');
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
    let embedded = (digits.len() == 3)
        .then(|| digits.parse::<u16>().ok())
        .flatten()
        .filter(|status| (400..600).contains(status));
    if let Some(start) = raw.find('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw[start..]) {
            if parsed.is_object() {
                body = parsed;
            }
        }
    }
    let reported = embedded
        .or_else(|| status(&event["error"]["statusCode"]))
        .or_else(|| status(&event["statusCode"]))
        .or_else(|| status(&event["error"]["status"]))
        .or_else(|| status(&event["status"]))
        .unwrap_or(502);
    http_error(reported, &body)
}

pub fn error_event(error: &Error) -> Value {
    let status = error.status.unwrap_or(502);
    let mut frame = json!({ "error": { "message": error.message, "status": status,
        "type": error.code, "code": error.code, "upstreamCode": error.upstream_code, "resetAt": error.reset_at } });
    let now = sdk::now();
    if let Some(reset) = error.reset_at.filter(|at| *at > now) {
        frame["retry_after"] = json!((reset - now).saturating_add(999) / 1000);
    }
    frame
}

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
    let input = if key.is_empty() {
        text.to_string()
    } else {
        text.replace(key, "[redacted]")
    };
    input.chars().take(4096).collect()
}

pub fn redact(error: &mut Error, key: &str) {
    error.message = redact_text(&error.message, key);
}
