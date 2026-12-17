//! OpenCode Go 无状态会话：从 `params["body"]` 深拷贝后做 CLI 形态伪装，
//! POST https://opencode.ai/zen/go/v1/chat/completions，再把标准 chat chunk SSE 帧与 [DONE] 转发。
//! 首帧前失败交宿主分类/换号；输出后失败补错误帧，不伪造 finish_reason 或零计量。

use agent2api_wasm_sdk::{self as sdk, http, json, sse::SseDecoder, Error, Result, Value};

use super::{account, emulation, errors};

const CHAT_URL: &str = "https://opencode.ai/zen/go/v1/chat/completions";
const MAX_FRAME_BYTES: usize = 1024 * 1024;

#[derive(Default)]
struct Output {
    started: bool,
    meaningful: bool,
    finished: bool,
    done: bool,
}

impl Output {
    fn start(&mut self) -> Result<()> {
        if !self.started {
            sdk::stream_head(200)?;
            self.started = true;
        }
        Ok(())
    }

    fn event(&mut self, data: &str) -> Result<()> {
        if self.done {
            return Ok(());
        }
        if data.trim() == "[DONE]" {
            if !self.meaningful && !self.finished {
                return Err(Error::http(502, "OpenCode Go 未返回有效回答或结束原因"));
            }
            self.start()?;
            sdk::stream_bytes(b"data: [DONE]\n\n")?;
            self.done = true;
            return Ok(());
        }
        let value: Value = serde_json::from_str(data)
            .map_err(|_| Error::http(502, "OpenCode Go 流式事件不是有效 JSON"))?;
        if !value.is_object() {
            return Err(Error::http(502, "OpenCode Go 流式事件缺少对象结构"));
        }
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(errors::event_error(&value));
        }
        let choices = value["choices"]
            .as_array()
            .ok_or_else(|| Error::http(502, "OpenCode Go 流式事件缺少 choices"))?;
        if choices.is_empty() && !value["usage"].is_object() {
            return Err(Error::http(502, "OpenCode Go 流式事件既无回答也无有效计量"));
        }
        for choice in choices {
            if !choice.is_object() {
                return Err(Error::http(502, "OpenCode Go 流式回答格式异常"));
            }
            let delta = &choice["delta"];
            if !delta.is_null() && !delta.is_object() {
                return Err(Error::http(502, "OpenCode Go 流式增量格式异常"));
            }
            self.meaningful |= delta["content"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
                || delta["tool_calls"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
                || delta["function_call"].is_object()
                || delta["reasoning_content"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty())
                || delta["reasoning"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty());
            if choice["finish_reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty())
            {
                self.finished = true;
            }
        }
        let bytes = format!("data: {value}\n\n").into_bytes();
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(Error::http(502, "OpenCode Go 单个流式帧超过大小限制"));
        }
        self.start()?;
        sdk::stream_bytes(&bytes)
    }
}

pub fn forward(params: &Value) -> Result<()> {
    let record = sdk::account()?;
    let key = account::api_key(&record["secret"])?;
    // 深拷贝：伪装桩工具与强制 stream 不能改写入站请求树。
    let mut body = params["body"].clone();
    if !body.is_object() {
        return Err(Error::http(400, "OpenCode Go 对话请求体必须是 JSON 对象"));
    }
    emulation::ensure_agent_shape(&mut body);
    let seed = emulation::conversation_seed(&body);
    let session = emulation::session_id(&seed);
    let mut headers = json!({
        "Content-Type": "application/json",
        "Accept": "text/event-stream"
    });
    emulation::apply_headers(&mut headers, &key, &session);

    let mut response = http::open("POST", CHAT_URL, headers, Some(&body))
        .map_err(|mut error| {
            errors::redact(&mut error, &key);
            error
        })?;
    account::unchanged(&record)?;
    if !(200..300).contains(&response.status) {
        let status = response.status;
        let bytes = response.bytes(1024 * 1024)?;
        let payload: Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        let mut error = errors::http_error(status, &payload);
        errors::redact(&mut error, &key);
        return Err(error);
    }
    let content_type = response.headers["content-type"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("text/html") {
        return Err(Error::http(502, "OpenCode Go 返回了网页而不是模型回答"));
    }

    let mut output = Output::default();
    let mut decoder = SseDecoder::default();
    let result = (|| -> Result<()> {
        while let Some(bytes) = response.read()? {
            account::unchanged(&record)?;
            for data in decoder.push(&bytes)? {
                output.event(&data)?;
            }
            if output.done {
                return Ok(());
            }
        }
        account::unchanged(&record)?;
        // 上游按约定发 [DONE]；只收到结束原因时由本地补上终态标记。
        if !output.done && output.finished {
            output.event("[DONE]")?;
        }
        if !output.done {
            return Err(Error::http(502, "OpenCode Go 上游流提前中断，未收到完整结束标记"));
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(()),
        Err(mut error) => {
            errors::redact(&mut error, &key);
            if error.status.is_none() {
                error.status = match error.code.as_deref() {
                    Some("forbidden") => None,
                    Some("timeout" | "network_timeout" | "upstream_timeout") => Some(504),
                    Some("aborted" | "ABORT_ERR" | "cancelled") => Some(499),
                    _ => Some(502),
                };
            }
            if output.started && !output.done {
                sdk::stream_event(&errors::error_event(&error))?;
            }
            Err(error)
        }
    }
}
