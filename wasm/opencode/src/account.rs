//! 来源：旧主仓 feat/opencode-provider 分支 `account_store/opencode_accounts.rs` 与 credentials.rs 的 Zen 档口径移植。
//! 用途：匿名（token="public"）与手动 Token 两种凭据；identity 用 sha256 16 位前缀，
//! 匿名账号用随机 id 避免所有 public 撞车；view 不泄露 token。

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};
use sha2::{Digest, Sha256};

use super::emulation;

const ANONYMOUS_TOKEN: &str = "public";
const KEY_FIELDS: &[&str] = &["token", "apiKey", "accessToken", "key", "api_key"];
const MAX_TOKEN_LENGTH: usize = 8192;

pub fn text(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| {
            value[*key]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("")
        .to_string()
}

/// 账号是否匿名：token 为空或显式 `public`。
pub fn is_anonymous(secret: &Value) -> bool {
    let token = text(secret, KEY_FIELDS);
    token.is_empty() || token == ANONYMOUS_TOKEN
}

/// 取转发用的 Bearer 凭证：匿名统一返回 `public`。
pub fn api_key(secret: &Value) -> Result<String> {
    let token = text(secret, KEY_FIELDS);
    if token.is_empty() || token == ANONYMOUS_TOKEN {
        return Ok(ANONYMOUS_TOKEN.to_string());
    }
    if token.len() > MAX_TOKEN_LENGTH || token.chars().any(char::is_control) {
        return Err(Error::http(400, "OpenCode Token 长度或格式无效"));
    }
    Ok(token)
}

fn tail(token: &str) -> String {
    if token.is_empty() || token == ANONYMOUS_TOKEN {
        return "public".to_string();
    }
    token
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

/// 账号身份：带 Token 的按 sha256 取 16 位前缀（换备注不新建账号）；
/// 匿名的用随机 id（凭证恒为 public，固定指纹会让第二条被合并）。
pub fn identity(secret: &Value) -> Result<String> {
    let token = api_key(secret)?;
    if token == ANONYMOUS_TOKEN {
        return Ok(format!("opencode-anon-{}", emulation::random_hex(8)));
    }
    Ok(format!(
        "opencode-token-{}",
        &format!("{:x}", Sha256::digest(token.as_bytes()))[..16]
    ))
}

/// 公开形态：只给尾部与能力标记，绝不返回完整 token。
pub fn view(secret: &Value) -> Value {
    let token = text(secret, KEY_FIELDS);
    let anonymous = is_anonymous(secret);
    let display = text(secret, &["name"]);
    let display = if display.is_empty() || !anonymous && display.contains(&token) {
        format!("OpenCode Zen {}", tail(&token))
    } else {
        display
    };
    json!({
        "name": display,
        "tokenTail": tail(&token),
        "anonymous": anonymous,
        "hasToken": !anonymous,
        "hasSession": true,
        "longLived": true,
        "canRefresh": false,
    })
}

/// 从任意文本提取 token：纯文本（含 JSON 字符串）或 JSON 对象的 token 字段。
fn from_text(raw: &str) -> Result<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches('\u{feff}')
        .trim()
        .trim_matches(['"', '\'', '`', ',', ';'])
        .trim();
    if trimmed.len() > 256 * 1024 {
        return Err(Error::http(400, "OpenCode 凭据文本超过大小限制"));
    }
    if trimmed.is_empty() {
        return Ok(ANONYMOUS_TOKEN.to_string());
    }
    if trimmed.starts_with(['{', '[']) {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|_| Error::http(400, "OpenCode 凭据 JSON 格式无效"))?;
        let token = text(&value, KEY_FIELDS);
        return if token.is_empty() {
            Ok(ANONYMOUS_TOKEN.to_string())
        } else {
            Ok(token)
        };
    }
    Ok(trimmed.chars().filter(|ch| !ch.is_whitespace()).collect())
}

pub fn normalize(params: &Value) -> Result<Value> {
    let source = &params["source"];
    let (raw, mut name) = match source["kind"].as_str() {
        Some("manual") => {
            let payload = &source["payload"];
            if payload
                .get("methodIndex")
                .is_some_and(|index| !matches!(index.as_u64(), Some(0 | 1)))
            {
                return Err(Error::http(400, "OpenCode 凭据导入方式无效"));
            }
            let token = text(payload, KEY_FIELDS);
            let token = if token.is_empty() {
                // methodIndex 0 是匿名档；methodIndex 1 留空也按匿名处理。
                ANONYMOUS_TOKEN.to_string()
            } else {
                token
            };
            (token, text(payload, &["name"]))
        }
        Some("file_text") => (from_text(source["content"].as_str().unwrap_or(""))?, String::new()),
        Some("file_base64") => {
            return Err(Error::http(
                400,
                "OpenCode 不支持二进制文件导入，请粘贴 Token 或留空使用公开档",
            ))
        }
        _ => {
            return Err(Error::http(
                400,
                "请粘贴 OpenCode Token，或留空使用匿名公开档",
            ))
        }
    };
    let token = if raw.is_empty() {
        ANONYMOUS_TOKEN.to_string()
    } else {
        raw
    };
    if token.len() > MAX_TOKEN_LENGTH {
        return Err(Error::http(400, "粘贴的 Token 过长，请复制 Token 本身"));
    }
    let explicit = text(params, &["name"]);
    if !explicit.is_empty() {
        name = explicit;
    }
    let anonymous = token == ANONYMOUS_TOKEN;
    if name.is_empty() {
        name = format!("OpenCode Zen {}", tail(&token));
    }
    if name.chars().count() > 256
        || name.chars().any(char::is_control)
        || !anonymous && name.contains(&token)
    {
        return Err(Error::http(400, "账号备注过长、包含控制字符或完整 Token"));
    }
    let secret = json!({ "token": token, "name": name });
    Ok(json!({
        "identity": identity(&secret)?,
        "public": view(&secret),
        "secret": secret,
        "desktop": false,
    }))
}

/// 账号在操作期间是否未变化（读-改-写的乐观校验）。
pub fn unchanged(before: &Value) -> Result<()> {
    let after = sdk::account()?;
    if ["id", "provider", "identity", "secret"]
        .iter()
        .any(|key| before[*key] != after[*key])
    {
        return Err(Error::http(409, "OpenCode 账号在操作期间已变化，请重新发起")
            .with_code("account_changed"));
    }
    Ok(())
}

pub fn ensure() -> Result<String> {
    let record = sdk::account()?;
    let token = api_key(&record["secret"])?;
    unchanged(&record)?;
    Ok(token)
}

pub fn methods(locale: &str) -> Value {
    let labels = match locale {
        "en" => [
            "Anonymous (public)",
            "Leave the token empty to use the public OpenCode Zen tier.",
            "Paste Token",
            "Paste an OpenCode API Token (optional; leave empty for the public tier).",
        ],
        "zh-Hant" => [
            "匿名（公開檔）",
            "留空即使用 OpenCode Zen 公開檔，无需 Token。",
            "貼上 Token",
            "貼上 OpenCode API Token（可選；留空使用公開檔）。",
        ],
        _ => [
            "匿名（公开档）",
            "留空即使用 OpenCode Zen 公开档，无需 Token。",
            "粘贴 Token",
            "粘贴 OpenCode API Token（可选；留空使用公开档）。",
        ],
    };
    json!({ "methods": [
        {
            "methodIndex": 0,
            "type": "api",
            "label": labels[0],
            "prompts": [],
            "instructions": labels[1],
        },
        {
            "methodIndex": 1,
            "type": "api",
            "label": labels[2],
            "prompts": [
                { "key": "token", "type": "text", "label": "Token", "secret": true }
            ],
            "instructions": labels[3],
        },
    ] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_secret_uses_public_bearer() {
        let secret = json!({ "token": "", "name": "匿名" });
        assert!(is_anonymous(&secret));
        assert_eq!(api_key(&secret).unwrap(), "public");
        let view = view(&secret);
        assert_eq!(view["anonymous"], true);
        assert!(view.to_string().find("public").is_some());
    }

    #[test]
    fn identity_is_sha256_prefixed_and_stable() {
        let secret = json!({ "token": "sk-opencode-123" });
        let id = identity(&secret).unwrap();
        assert!(id.starts_with("opencode-token-"));
        assert_eq!(id.len(), "opencode-token-".len() + 16);
        assert_eq!(id, identity(&secret).unwrap());
    }

    #[test]
    fn anonymous_identity_never_collides_on_public() {
        let a = identity(&json!({ "token": "public" })).unwrap();
        let b = identity(&json!({ "token": "public" })).unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with("opencode-anon-"));
    }

    #[test]
    fn normalize_accepts_manual_and_file_text() {
        let manual = json!({
            "source": { "kind": "manual", "payload": { "methodIndex": 1, "token": "abc123" } }
        });
        let result = normalize(&manual).unwrap();
        assert_eq!(result["secret"]["token"], "abc123");
        assert_eq!(result["public"]["anonymous"], false);
        let file = json!({
            "source": { "kind": "file_text", "content": "{\"apiKey\":\"xyz\"}" }
        });
        assert_eq!(normalize(&file).unwrap()["secret"]["token"], "xyz");
    }

    #[test]
    fn view_never_leaks_full_token() {
        let secret = json!({ "token": "super-secret-token-value", "name": "X" });
        let rendered = view(&secret).to_string();
        assert!(!rendered.contains("super-secret-token-value"));
    }
}
