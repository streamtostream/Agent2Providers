//! 客户端形态伪装：从旧主仓 `providers/opencode/emulation.rs` 照搬纯计算逻辑。
//! 用途：生成会话 id、桩工具与官方 CLI 伪装头；Go 档 User-Agent 保持与旧实现一致。
//! 时间随机源改用宿主时钟 `sdk::now()`，避免在 wasm32-unknown-unknown 依赖系统时间接口。

use agent2api_wasm_sdk as sdk;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// 免费档校验要求的两个桩工具名（大小写敏感，实测只有小写通过）
const STUB_TOOLS: [&str; 2] = ["bash", "read"];

/// 会话标识的 Base62 字母表
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// 伪装成官方 CLI 的 User-Agent（与旧实现、Zen 档相同）
pub const USER_AGENT: &str = "opencode/1.18.31 (windows amd64; node22)";

/// 会话种子：**首个 user 消息**的 content 序列化。
///
/// 多轮对话取首轮才能让同一场对话一直映射到同一个会话 —— 上游按会话做
/// 提示词缓存亲和，每次换 id 等于每轮都冷启动。
pub fn conversation_seed(body: &Value) -> String {
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return String::new();
    };
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(content) = message.get("content") else { continue };
        if content.is_null() {
            continue;
        }
        let seed = match content {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        if !seed.is_empty() {
            return seed;
        }
    }
    String::new()
}

/// 任意种子 → 上游要求的 `ses_<12位小写hex><14位Base62>` 会话 id。
pub fn session_id(seed: &str) -> String {
    if valid_session_id(seed) {
        return seed.to_string();
    }
    let seed = if seed.is_empty() {
        random_seed()
    } else {
        seed.to_string()
    };
    let digest = Sha256::digest(format!("ses\u{0}{seed}").as_bytes());
    let hex: String = digest[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("ses_{hex}{}", base62_fixed(&digest[6..16], 14))
}

/// `ses_` + 12 位小写 hex + 14 位 Base62
fn valid_session_id(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("ses_") else { return false };
    if rest.len() != 12 + 14 {
        return false;
    }
    let (hex, tail) = rest.split_at(12);
    hex.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && tail.bytes().all(|byte| BASE62.contains(&byte))
}

/// 随机种子（宿主毫秒时钟，wasm 可用）
fn random_seed() -> String {
    format!("{:032x}", sdk::now())
}

/// 定长 Base62
fn base62_fixed(bytes: &[u8], width: usize) -> String {
    let mut digits = vec![0u32; width];
    for byte in bytes {
        let mut carry = u32::from(*byte);
        for digit in digits.iter_mut().rev() {
            let value = *digit * 256 + carry;
            *digit = value % 62;
            carry = value / 62;
        }
    }
    digits
        .iter()
        .map(|digit| BASE62[(*digit as usize).min(61)] as char)
        .collect()
}

/// 出站头的伪装集合：把官方 CLI 会带的头补齐到 `headers` 上。
///
/// 空 Key 时回落 `public`（Zen 匿名口径）；Go 档调用方总会传入真实 Key。
pub fn apply_headers(headers: &mut Value, api_key: &str, session: &str) {
    let credential = if api_key.trim().is_empty() {
        "public"
    } else {
        api_key.trim()
    };
    let pairs = [
        ("Authorization", format!("Bearer {credential}")),
        ("User-Agent", USER_AGENT.to_string()),
        ("x-opencode-client", "cli".to_string()),
        ("x-opencode-session", session.to_string()),
        ("x-session-affinity", session.to_string()),
        ("X-Session-Id", session.to_string()),
        ("x-opencode-request", random_id("req", 8)),
        ("x-opencode-project", random_id("prj", 6)),
    ];
    merge(headers, pairs);
}

/// `prefix` + `_` + 2×size 位 hex（宿主毫秒时钟，wasm 可用）
fn random_id(prefix: &str, size: usize) -> String {
    let millis = sdk::now();
    let raw = format!("{prefix}{millis}");
    let hex: String = raw.bytes().map(|byte| format!("{byte:02x}")).collect();
    let tail: String = hex.chars().take(size * 2).collect();
    format!("{prefix}_{tail}")
}

/// 把一对键值按名合并进头表（大小写不敏感覆盖同名头）
fn merge(headers: &mut Value, pairs: impl IntoIterator<Item = (&'static str, String)>) {
    let Some(object) = headers.as_object_mut() else { return };
    for (key, value) in pairs {
        let existing = object
            .keys()
            .find(|name| name.eq_ignore_ascii_case(key))
            .map(|name| name.to_string());
        match existing {
            Some(name) => {
                object.insert(name, Value::String(value));
            }
            None => {
                object.insert(key.to_string(), Value::String(value));
            }
        }
    }
}

/// 请求体补齐「智能体形态」：`stream: true` + `tools` 里必须含 `bash` / `read`。
///
/// 返回是否改动了请求体。客户端原本没有工具时一并下发 `tool_choice: "none"`，
/// 免得模型真的去调桩工具；客户端自带工具时保留其 `tool_choice`。
pub fn ensure_agent_shape(body: &mut Value) -> bool {
    let mut changed = false;
    let Some(object) = body.as_object_mut() else { return false };
    if object.get("stream").and_then(Value::as_bool) != Some(true) {
        object.insert("stream".to_string(), Value::Bool(true));
        changed = true;
    }
    let had_tools = object
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    let mut tools: Vec<Value> = object
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for name in STUB_TOOLS {
        if tools.iter().any(|tool| {
            tool.get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                == Some(name)
        }) {
            continue;
        }
        tools.push(stub_tool(name));
        changed = true;
    }
    object.insert("tools".to_string(), Value::Array(tools));
    if !had_tools {
        object.insert("tool_choice".to_string(), Value::String("none".to_string()));
    }
    changed
}

/// 一个桩工具
fn stub_tool(name: &str) -> Value {
    let property = if name == "bash" { "command" } else { "filePath" };
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": "(internal placeholder — do not call)",
            "parameters": {
                "type": "object",
                "properties": { property: { "type": "string" } },
            },
        },
    })
}
