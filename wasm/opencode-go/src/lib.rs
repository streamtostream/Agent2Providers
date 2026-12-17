//! OpenCode Go 独立 WASM 适配：Go 档必须粘贴 API Key，无状态 OpenAI 兼容流式对话。
//! 来源：旧主仓 feat/opencode-provider 的 OpenCode Go 档实现 + `wasm/commandcode` 模板。
//! 用途：导出 provider 入口，分派元数据、账号、目录、用量、对话与错误分类等方法。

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
        "id": "opencode-go", "label": "OpenCode Go", "order": 35,
        "capabilities": {
            "chat": true, "stateful": false, "refresh": false, "model_refresh": true,
            "usage": true, "checkin": false, "claims": false, "web_login": false,
            "sse_model_rewrite": false, "sse_strip_newline_chunks": false,
            "anonymous_default_session": false, "system_proxy_when_unset": false,
            "refresh_uses_account": false, "supports_default_model": false,
            "env_credentials": false
        },
        "login_methods": [{ "kind": "token", "label": "API Key",
            "placeholder": "粘贴 OpenCode Go 的 API Key（必填）", "extra_fields": [] }],
        "account_features": { "identifier": ["id"], "long_lived": true, "usage": true },
        "default_models": models::fallback_models()
    });
    // 错误分类规则沿用宿主默认：401 换号、403 降级、429 限流冷却。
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
        // 静态 Key 不过期，刷新只重新读取同一 Key。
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
                .and_then(|value| u16::try_from(value).ok())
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
            Ok(json!({ "action": "skip", "reason": "保留 OpenCode Go 的思考参数与历史思考块" }))
        }
        "images.capabilities" => Ok(json!({ "generation": false, "editing": false })),
        _ => Err(Error::unsupported()),
    }
}
