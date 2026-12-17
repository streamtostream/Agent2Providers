//! 来源：旧主仓 feat/opencode-provider 分支中「Zen 档无 /v1/usage 接口」的约定。
//! 用途：明确返回未支持，不把空读数伪装成零余额（只有 Go 档才提供订阅用量）。

use agent2api_wasm_sdk::{Error, Result, Value};

pub fn query() -> Result<Value> {
    Err(Error::http(501, "OpenCode Zen 档不提供用量接口").with_code("unsupported"))
}
