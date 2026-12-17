//! OpenCode Go 账号：Go 档必须粘贴 API Key， Secret 用 `token` 承载。
//! 来源：旧主仓 `account_store/opencode_accounts.rs` 的「带 Key」分支 + `commandcode/src/account.rs` 模板。
//! identity 取 sha256 前 16 位；normalize 只接受 manual / file_text；view 绝不回传完整 token。

use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};
use sha2::{Digest, Sha256};

use super::{emulation, errors};

/// 凭据字段：`token` 为 Go 档规范键，其余为兼容别名。
pub const KEY_FIELDS: &[&str] = &["token", "apiKey", "accessToken", "key"];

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

pub fn api_key(secret: &Value) -> Result<String> {
    let key = text(secret, KEY_FIELDS);
    if key.is_empty() {
        return Err(Error::http(
            401,
            "OpenCode Go 账号缺少 API Key，请重新粘贴 Key",
        ));
    }
    if key.len() > 8192 || key.chars().any(char::is_control) {
        return Err(Error::http(401, "OpenCode Go API Key 格式无效"));
    }
    Ok(key)
}

fn tail(key: &str) -> String {
    key.chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

/// 保留原生账号主键的 16 位摘要；换备注不应新建另一个账号。
pub fn identity(secret: &Value) -> Result<String> {
    let key = api_key(secret)?;
    Ok(format!(
        "opencode-go-{}",
        &format!("{:x}", Sha256::digest(key.as_bytes()))[..16]
    ))
}

/// 公开视图：只给尾号与布尔标志，不带完整 token。
pub fn view(secret: &Value) -> Value {
    let key = text(secret, KEY_FIELDS);
    let valid = !key.is_empty() && key.len() <= 8192;
    let display = text(secret, &["name"]);
    let display = if display.is_empty() || !key.is_empty() && display.contains(&key) {
        format!("OpenCode Go {}", tail(&key))
    } else {
        display
    };
    json!({ "name": display, "tokenTail": tail(&key), "hasApiKey": valid,
        "hasSession": valid, "longLived": true, "canRefresh": false })
}

fn normalize_key(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('\u{feff}')
        .trim()
        .trim_matches(['"', '\'', '`', ',', ';'])
        .trim()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect()
}

fn from_text(content: &str, depth: usize) -> Result<(String, String)> {
    if depth > 4 {
        return Err(Error::http(400, "OpenCode Go 凭据嵌套超过限制"));
    }
    let trimmed = content.trim().trim_start_matches('\u{feff}').trim();
    if trimmed.len() > 256 * 1024 {
        return Err(Error::http(400, "OpenCode Go 凭据文本超过大小限制"));
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => credentials(&value, depth),
        Err(_) if trimmed.starts_with(['{', '[']) => {
            Err(Error::http(400, "OpenCode Go 凭据 JSON 格式无效"))
        }
        Err(_) => Ok((trimmed.to_string(), String::new())),
    }
}

fn credentials(value: &Value, depth: usize) -> Result<(String, String)> {
    if depth > 4 {
        return Err(Error::http(400, "OpenCode Go 凭据嵌套超过限制"));
    }
    if let Some(raw) = value.as_str() {
        return from_text(raw, depth + 1);
    }
    if !value.is_object() {
        return Err(Error::http(
            400,
            "OpenCode Go 凭据必须是 API Key 或 JSON 对象",
        ));
    }
    let name = text(value, &["name"]);
    let key = text(value, KEY_FIELDS);
    if !key.is_empty() {
        return Ok((key, name));
    }
    if let Some(raw) = value["credentialJson"]
        .as_str()
        .filter(|raw| !raw.trim().is_empty())
    {
        let (key, inner) = from_text(raw, depth + 1)?;
        return Ok((key, if name.is_empty() { inner } else { name }));
    }
    for container in ["inputs", "pluginSecret", "secret", "auth"] {
        if value[container].is_object() {
            let (key, inner) = credentials(&value[container], depth + 1)?;
            return Ok((key, if name.is_empty() { inner } else { name }));
        }
    }
    Err(Error::http(
        400,
        "OpenCode Go 凭据 JSON 缺少 token 或 apiKey 字段",
    ))
}

/// 只做 best-effort 校验：明确 401 才判 Key 无效；网络与套餐类错误不挡导入。
fn validate(key: &str) -> Result<()> {
    let response = http::open_timeout(
        "GET",
        "https://opencode.ai/zen/go/v1/usage",
        json!({
            "Authorization": format!("Bearer {key}"),
            "Accept": "application/json",
            "User-Agent": emulation::USER_AGENT,
        }),
        None,
        5_000,
    );
    match response {
        Ok(response) if response.status == 401 => Err(Error::http(
            401,
            "OpenCode Go API Key 无效或已失效，请在 opencode.ai 重新获取",
        )),
        Err(error) if errors::host_failure(&error) && error.code.as_deref() != Some("timeout") => {
            Err(error)
        }
        _ => Ok(()),
    }
}

pub fn normalize(params: &Value) -> Result<Value> {
    let source = &params["source"];
    let (raw, mut name) = match source["kind"].as_str() {
        Some("manual") => credentials(&source["payload"], 0)?,
        Some("file_text") => from_text(source["content"].as_str().unwrap_or(""), 0)?,
        _ => return Err(Error::http(400, "请粘贴 OpenCode Go 的 API Key")),
    };
    if raw.len() > 8192 {
        return Err(Error::http(
            400,
            "粘贴的内容过长，请确认复制的是 API Key 本身",
        ));
    }
    let key = normalize_key(&raw);
    if key.is_empty() || key.len() > 8192 || key.chars().any(char::is_control) {
        return Err(Error::http(400, "OpenCode Go API Key 格式无效"));
    }
    validate(&key)?;
    let explicit_name = text(params, &["name"]);
    if !explicit_name.is_empty() {
        name = explicit_name;
    }
    if name.is_empty() {
        name = format!("OpenCode Go {}", tail(&key));
    }
    if name.chars().count() > 256 || name.chars().any(char::is_control) || name.contains(&key) {
        return Err(Error::http(400, "账号备注过长、包含控制字符或完整 API Key"));
    }
    let secret = json!({ "token": key, "name": name });
    Ok(
        json!({ "identity": identity(&secret)?, "public": view(&secret), "secret": secret, "desktop": false }),
    )
}

pub fn unchanged(before: &Value) -> Result<()> {
    let after = sdk::account()?;
    if ["id", "provider", "identity", "secret"]
        .iter()
        .any(|key| before[*key] != after[*key])
    {
        return Err(
            Error::http(409, "OpenCode Go 账号在操作期间已变化，请重新发起")
                .with_code("account_changed"),
        );
    }
    Ok(())
}

/// 静态 Key 不过期：ensure/refresh 都只回读同一 Key。
pub fn ensure() -> Result<String> {
    let record = sdk::account()?;
    let key = api_key(&record["secret"])?;
    unchanged(&record)?;
    Ok(key)
}

pub fn methods(locale: &str) -> Value {
    let (label, instructions) = match locale {
        "en" => (
            "Paste API Key",
            "Paste the API Key from your OpenCode Go subscription. A real Key is required.",
        ),
        "zh-Hant" => (
            "貼上 API Key",
            "請貼上 OpenCode Go 訂閱的 API Key，必須是真實 Key。",
        ),
        "ja" => (
            "API Key を貼り付け",
            "OpenCode Go サブスクリプションの API Key を貼り付けてください。",
        ),
        "ko" => (
            "API Key 붙여넣기",
            "OpenCode Go 구독의 API Key를 붙여넣으세요. 실제 Key가 필요합니다.",
        ),
        "pt-BR" => (
            "Colar API Key",
            "Cole a API Key da sua assinatura OpenCode Go. Uma Key real é obrigatória.",
        ),
        _ => (
            "粘贴 API Key",
            "粘贴 OpenCode Go 订阅的 API Key，Go 档必须填写真实 Key。",
        ),
    };
    json!({ "methods": [
        { "methodIndex": 0, "type": "api", "label": label, "prompts": [
            { "key": "token", "type": "text", "label": "API Key", "secret": true }
        ], "instructions": instructions }
    ] })
}
