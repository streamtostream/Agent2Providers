//! 来源：旧主仓 feat/opencode-provider 分支 `providers/opencode/{adapter,stream}.rs` 的 Zen 档对话转发移植。
//! 用途：深拷贝请求体 → 会话/桩工具/伪装头 → POST /zen/v1/chat/completions；
//! 上游 OpenAI Chat SSE 经 SseDecoder 解析后转发标准 chat.completion.chunk 帧，最后 [DONE]。

use agent2api_wasm_sdk::{self as sdk, http, json, sse::SseDecoder, Error, Result, Value};

use super::{account, emulation, errors};

const CHAT_URL: &str = "https://opencode.ai/zen/v1/chat/completions";
const DEFAULT_MODEL: &str = "big-pickle";
const MAX_PENDING: usize = 64 * 1024;

struct Output {
    id: String,
    model: String,
    created: i64,
    pending: Vec<Vec<u8>>,
    pending_size: usize,
    started: bool,
    complete: bool,
    saw_finish: bool,
    meaningful: bool,
}

impl Output {
    fn new(model: String) -> Self {
        Self {
            id: format!("chatcmpl-{}", emulation::random_hex(16)),
            model,
            created: sdk::now() / 1000,
            pending: Vec::new(),
            pending_size: 0,
            started: false,
            complete: false,
            saw_finish: false,
            meaningful: false,
        }
    }

    fn frame(&self, choices: Value, usage: Option<Value>) -> Value {
        let mut frame = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": choices,
        });
        if let Some(usage) = usage {
            frame["usage"] = usage;
        }
        frame
    }

    fn start(&mut self) -> Result<()> {
        if !self.started {
            sdk::stream_head(200)?;
            self.started = true;
            for bytes in self.pending.drain(..) {
                sdk::stream_bytes(&bytes)?;
            }
            self.pending_size = 0;
        }
        Ok(())
    }

    /// 处理一个 SSE `data:` 事件；首个有意义帧之前先缓冲，避免错误时误发 HTTP 200。
    fn event(&mut self, data: &str) -> Result<()> {
        if self.complete {
            return Ok(());
        }
        if data.trim() == "[DONE]" {
            if !self.meaningful && !self.saw_finish {
                return Err(Error::http(502, "OpenCode 未返回有效内容、工具调用或结束信号")
                    .with_code("protocol_error"));
            }
            self.start()?;
            sdk::stream_bytes(b"data: [DONE]\n\n")?;
            self.complete = true;
            return Ok(());
        }
        let value: Value = serde_json::from_str(data)
            .map_err(|_| Error::http(502, "OpenCode 流式事件不是有效 JSON"))?;
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(errors::event_error(&value));
        }
        let choices = value["choices"]
            .as_array()
            .ok_or_else(|| Error::http(502, "OpenCode 流式事件缺少 choices"))?;
        let mut decisive = false;
        let mut finish_reason: Option<String> = None;
        for choice in choices {
            let delta = &choice["delta"];
            if let Some(content) = delta["content"].as_str() {
                decisive |= !content.is_empty();
            }
            decisive |= delta["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty())
                || delta["reasoning_content"].as_str().is_some_and(|text| !text.is_empty())
                || delta["reasoning"].as_str().is_some_and(|text| !text.is_empty());
            if let Some(reason) = choice["finish_reason"].as_str() {
                if matches!(reason, "content_filter" | "safety") {
                    return Err(errors::http_error(
                        403,
                        &json!({ "error": { "code": "content_filter", "message": reason } }),
                    ));
                }
                finish_reason = Some(reason.to_string());
            }
        }
        self.meaningful |= decisive;
        if finish_reason.is_some() {
            self.saw_finish = true;
        }
        let frame = self.frame(
            Value::Array(choices.to_vec()),
            value.get("usage").filter(|usage| !usage.is_null()).cloned(),
        );
        let bytes = format!("data: {frame}\n\n").into_bytes();
        if self.started {
            sdk::stream_bytes(&bytes)?;
            return Ok(());
        }
        self.pending_size = self.pending_size.saturating_add(bytes.len());
        self.pending.push(bytes);
        if decisive || self.saw_finish || self.pending_size > MAX_PENDING {
            self.start()?;
        }
        Ok(())
    }

    fn json_response(&mut self, value: &Value) -> Result<()> {
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(errors::event_error(value));
        }
        let choices = value["choices"]
            .as_array()
            .ok_or_else(|| Error::http(502, "OpenCode 响应缺少 choices"))?;
        let choices: Vec<Value> = choices
            .iter()
            .map(|choice| {
                let mut choice = choice.clone();
                choice["delta"] = choice["message"].clone();
                if let Some(object) = choice.as_object_mut() {
                    object.remove("message");
                }
                choice
            })
            .collect();
        let frame = self.frame(Value::Array(choices), value.get("usage").cloned());
        self.event(&frame.to_string())?;
        self.event("[DONE]")
    }

    fn consume(&mut self, mut response: http::Response) -> Result<()> {
        let content_type = response.headers["content-type"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.contains("text/html") {
            return Err(Error::http(502, "OpenCode 返回了网页而不是模型回答"));
        }
        if content_type.contains("application/json") {
            let bytes = response.bytes(4 * 1024 * 1024)?;
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| Error::http(502, "OpenCode 响应不是有效 JSON"))?;
            return self.json_response(&value);
        }
        let mut decoder = SseDecoder::default();
        while let Some(bytes) = response.read()? {
            for event in decoder.push(&bytes)? {
                self.event(&event)?;
            }
            if self.complete {
                return Ok(());
            }
        }
        if !self.complete {
            return Err(
                Error::http(502, "OpenCode 上游流提前中断，未收到 [DONE]")
                    .with_code("runtime_stream_interrupted"),
            );
        }
        Ok(())
    }
}

fn header_value(pairs: &[(String, String)]) -> Value {
    let mut object = serde_json::Map::new();
    for (name, value) in pairs {
        object.insert(name.clone(), Value::String(value.clone()));
    }
    Value::Object(object)
}

pub fn forward(params: &Value) -> Result<()> {
    let record = sdk::account()?;
    let token = account::api_key(&record["secret"])?;
    account::unchanged(&record)?;

    // 深拷贝：请求体要补桩工具与 stream/会话头，不能改写入站参数。
    let mut body = params["body"].clone();
    if !body.is_object() {
        return Err(Error::http(400, "OpenCode 请求体必须是 JSON 对象"));
    }
    let model = body["model"]
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or(DEFAULT_MODEL)
        .to_string();

    let seed = emulation::conversation_seed(&body);
    let session = emulation::session_id(&seed);
    emulation::ensure_agent_shape(&mut body);

    let mut pairs = vec![
        ("content-type".to_string(), "application/json".to_string()),
        ("accept".to_string(), "text/event-stream".to_string()),
    ];
    emulation::apply_headers(&mut pairs, &token, &session);
    let headers = header_value(&pairs);

    let response = http::open("POST", CHAT_URL, headers, Some(&body))?;
    account::unchanged(&record)?;
    if !(200..300).contains(&response.status) {
        let status = response.status;
        let bytes = response.bytes(1024 * 1024)?;
        let payload: Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        let mut error = errors::http_error(status, &payload);
        errors::redact(&mut error, &token);
        return Err(error);
    }

    let mut output = Output::new(model);
    match output.consume(response) {
        Ok(()) => Ok(()),
        Err(mut error) => {
            errors::redact(&mut error, &token);
            // 已经开始输出后只补错误帧，不伪造 finish_reason / usage / [DONE]。
            if output.started && !output.complete {
                sdk::stream_event(&errors::error_event(&error))?;
            }
            Err(error)
        }
    }
}
