//! OpenCode Zen 独立 WASM 插件：从旧主仓 feat/opencode-provider 分支移植的 Zen 档实现。
//! 匿名 `Bearer public` / 手动 Token，OpenAI 兼容流式对话、静态+远程模型目录；
//! Zen 档无余额接口、无自动续期，伪装成官方 CLI 的逻辑见 emulation.rs。

mod account;
mod chat;
mod emulation;
mod errors;
mod models;
mod usage;

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};

sdk::export_provider!(handle);

fn metadata() -> Value {
    use sdk::error_rules::attach;
    let meta = json!({
        "id": "opencode", "label": "OpenCode Zen", "order": 34,
        "capabilities": {
            "chat": true, "stateful": false, "refresh": false, "model_refresh": true,
            "usage": false, "checkin": false, "claims": false, "web_login": false,
            "sse_model_rewrite": false, "sse_strip_newline_chunks": false,
            "anonymous_default_session": false, "system_proxy_when_unset": false,
            "refresh_uses_account": false, "supports_default_model": false,
            "env_credentials": false
        },
        "login_methods": [
            { "kind": "token", "label": "匿名（公开档）",
              "placeholder": "无需 Token，留空即使用公开档", "extra_fields": [] },
            { "kind": "token", "label": "API Token",
              "placeholder": "粘贴 OpenCode API Token（可选）", "extra_fields": [] }
        ],
        "account_features": { "identifier": ["id"], "long_lived": true, "usage": false },
        "default_models": models::fallback_models(),
    });
    attach(meta, vec![], vec![])
}

fn handle(method: &str, params: Value) -> Result<Value> {
    match method {
        "init" => Ok(json!([metadata()])),
        "ping" => Ok(json!(true)),
        "provider.info" => Ok(metadata()),
        "admin.action" if params["action"] == "auth.methods" => Ok(account::methods(
            params["payload"]["locale"].as_str().unwrap_or("zh-CN"),
        )),
        "admin.action" if params["action"] == "quota.sources" => Ok(json!([])),
        "account.normalize" => account::normalize(&params),
        "account.view" => Ok(account::view(&params["secret"])),
        "account.identity" => Ok(json!(account::identity(&params["secret"])?)),
        // Zen 的 Key 不过期，也没有 refresh token；ensure 只重新读取已保存的 token。
        "token.ensure" | "token.refresh" => Ok(json!(account::ensure()?)),
        "token.expiring" => Ok(json!(false)),
        "models.list" => models::cached(),
        "models.refresh" => models::refresh(&params),
        "usage.query" => usage::query(),
        "conversation" => {
            chat::forward(&params)?;
            Ok(Value::Null)
        }
        "classify" => Ok(errors::classify(
            params["status"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(502),
            &params["body"],
        )),
        "is_error_response" => Ok(json!(
            params["status"].as_u64().unwrap_or(502) >= 400
                || params["body"]["type"] == "error"
                || params["body"]
                    .get("error")
                    .is_some_and(|value| !value.is_null())
        )),
        "error.policy" => Ok(json!({ "stop": false })),
        "retry.decision" => Ok(json!({ "action": "default" })),
        "retry_advice" => Ok(Value::Null),
        "cooldown_models" => Ok(json!({ "models": [] })),
        "reasoning_patch" => {
            Ok(json!({ "action": "skip", "reason": "保留 OpenCode Zen 上游原生的思考参数" }))
        }
        "images.capabilities" => Ok(json!({ "generation": false, "editing": false })),
        _ => Err(Error::unsupported()),
    }
}
