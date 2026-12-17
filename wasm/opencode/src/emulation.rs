//! 来源：旧主仓 feat/opencode-provider 分支 `providers/opencode/emulation.rs` 的纯计算逻辑移植。
//! 用途：Zen 免费档伪装成官方 CLI —— 会话种子/id、桩工具注入、请求头合并。
//! 随机源改为宿主 clock + 进程内计数（wasm32-unknown-unknown 可用），不使用 SystemTime/进程环境。

use agent2api_wasm_sdk as sdk;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::Cell;

/// 免费档校验要求的两个桩工具名（大小写敏感，实测只有小写通过）
const STUB_TOOLS: [&str; 2] = ["bash", "read"];

/// 会话标识的 Base62 字母表
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// 伪装成官方 CLI 的 User-Agent（与旧实现逐字一致）
pub const USER_AGENT: &str = "opencode/1.18.31 (windows amd64; node22)";

thread_local! {
    /// wasm 单线程内的单调计数，配合宿主时钟提供每次不同的随机材料。
    static NONCE: Cell<u64> = const { Cell::new(0) };
}

/// wasm 安全的随机十六进制串：宿主时钟 + 单调计数经 SHA-256 派生。
pub fn random_hex(length: usize) -> String {
    let nonce = NONCE.with(|cell| {
        let next = cell.get().wrapping_add(1);
        cell.set(next);
        next
    });
    let seed = format!("{:016x}{:016x}", sdk::now() as u64, nonce);
    let digest = Sha256::digest(seed.as_bytes());
    let target = length.saturating_mul(2);
    let mut out = String::with_capacity(target);
    let mut index = 0usize;
    while out.len() < target {
        out.push_str(&format!("{:02x}", digest[index % digest.len()]));
        index += 1;
    }
    out
}

/// 空种子时的随机材料（替换旧实现里的 SystemTime::now）。
fn random_seed() -> String {
    random_hex(16)
}

/// 会话种子：**首个 user 消息**的 content 序列化。
///
/// 取首轮而不是最新一轮：多轮对话里历史不断增长，只有首轮稳定才能让同一场对话
/// 始终映射到同一个会话，保住上游按会话做提示词缓存的亲和性。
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

/// `ses_` + 12 位小写 hex + 14 位 Base62 的合法性校验
pub fn valid_session_id(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("ses_") else { return false };
    if rest.len() != 12 + 14 {
        return false;
    }
    let (hex, tail) = rest.split_at(12);
    hex.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && tail.bytes().all(|byte| BASE62.contains(&byte))
}

/// 定长 Base62：把任意字节序列按大端进位写成 width 位数字。
pub fn base62_fixed(bytes: &[u8], width: usize) -> String {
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

/// `prefix` + `_` + 2×size 位 hex
fn random_id(prefix: &str, size: usize) -> String {
    format!("{prefix}_{}", &random_hex(size)[..size.saturating_mul(2)])
}

/// 出站头的伪装集合：把官方 CLI 会带的头补齐到 headers 上。
pub fn apply_headers(headers: &mut Vec<(String, String)>, api_key: &str, session: &str) {
    let credential = if api_key.trim().is_empty() {
        "public"
    } else {
        api_key.trim()
    };
    let pairs = [
        ("Authorization".to_string(), format!("Bearer {credential}")),
        ("User-Agent".to_string(), USER_AGENT.to_string()),
        ("x-opencode-client".to_string(), "cli".to_string()),
        ("x-opencode-session".to_string(), session.to_string()),
        ("x-session-affinity".to_string(), session.to_string()),
        ("X-Session-Id".to_string(), session.to_string()),
        ("x-opencode-request".to_string(), random_id("req", 8)),
        ("x-opencode-project".to_string(), random_id("prj", 6)),
    ];
    merge(headers, pairs);
}

/// 把一对键值按名（大小写不敏感）合并进头表。
pub fn merge(
    headers: &mut Vec<(String, String)>,
    pairs: impl IntoIterator<Item = (String, String)>,
) {
    for (key, value) in pairs {
        match headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(&key))
        {
            Some(slot) => slot.1 = value,
            None => headers.push((key, value)),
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

/// 一个桩工具（上游校验的产物，不是给模型用的）
pub fn stub_tool(name: &str) -> Value {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_id_format_is_valid() {
        let id = session_id("hello");
        assert!(valid_session_id(&id));
        assert!(id.starts_with("ses_"));
        assert_eq!(id.len(), 4 + 12 + 14);
    }

    #[test]
    fn session_id_is_stable_for_same_seed() {
        assert_eq!(session_id("test-seed"), session_id("test-seed"));
    }

    #[test]
    fn session_id_passes_through_valid() {
        let valid = "ses_0123456789ab0123456789abcd";
        assert!(valid_session_id(valid));
        assert_eq!(session_id(valid), valid);
    }

    #[test]
    fn ensure_agent_shape_adds_stream_and_tools() {
        let mut body = json!({"model": "test", "messages": []});
        assert!(ensure_agent_shape(&mut body));
        assert_eq!(body["stream"], true);
        assert_eq!(body["tools"].as_array().unwrap().len(), 2);
        assert_eq!(body["tool_choice"], "none");
    }

    #[test]
    fn ensure_agent_shape_preserves_client_tools() {
        let mut body = json!({
            "model": "test",
            "messages": [],
            "tools": [{"type": "function", "function": {"name": "my_tool"}}],
            "tool_choice": "auto"
        });
        assert!(ensure_agent_shape(&mut body));
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["tools"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn apply_headers_uses_public_or_key() {
        let mut headers = Vec::new();
        apply_headers(&mut headers, "", "ses_abc");
        let auth = headers
            .iter()
            .find(|(key, _)| key == "Authorization")
            .map(|(_, value)| value.as_str());
        assert_eq!(auth, Some("Bearer public"));
        assert!(headers.iter().any(|(key, value)| key == "User-Agent"
            && value == USER_AGENT));
        let mut headers = Vec::new();
        apply_headers(&mut headers, "my-key", "ses_abc");
        let auth = headers
            .iter()
            .find(|(key, _)| key == "Authorization")
            .map(|(_, value)| value.as_str());
        assert_eq!(auth, Some("Bearer my-key"));
    }
}
