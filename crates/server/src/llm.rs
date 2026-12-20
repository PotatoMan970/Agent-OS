//! Provider-neutral chat requests and real HTTP adapters.
//!
//! Neutral transcript messages use this shape:
//! - `{"role":"user","content":"..."}`
//! - `{"role":"assistant","content":"...", "tool_calls":[{"id","name","arguments"}], "tool_calls": [...]}`
//! - `{"role":"tool","tool_call_id":"...", "name":"...", "content":"<string>"}`

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::StreamExt;
use tokio::sync::Mutex as AsyncMutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::providers::ResolvedModel;
use crate::state::AppState;
use crate::util::truncate;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeutralToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ChatOutcome {
    pub content: Option<String>,
    pub thinking: Option<String>,
    pub tool_calls: Vec<NeutralToolCall>,
    pub finish_reason: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// One streamed piece of a model reply: answer text and/or reasoning text.
#[derive(Debug, Clone, Default)]
pub struct StreamDelta {
    pub content: String,
    pub thinking: String,
}

#[derive(Debug, Clone)]
pub struct LlmError {
    pub category: &'static str,
    pub message: String,
}

impl LlmError {
    pub fn new(category: &'static str, message: impl Into<String>) -> Self {
        Self {
            category,
            message: message.into(),
        }
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub fn wire_name(name: &str) -> String {
    name.replace('.', "__")
}

pub fn unwire_name(name: &str) -> String {
    name.replace("__", ".")
}

fn response_excerpt(body: &str) -> String {
    truncate(body.trim(), 300)
}

fn content_as_text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) => {
            if text.is_empty() {
                None
            } else {
                Some(text.clone())
            }
        }
        Some(Value::Array(parts)) => {
            let joined: String = parts
                .iter()
                .filter_map(|part| {
                    part.get("text")
                        .or_else(|| part.get("content"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
                .join("\n");
            if joined.is_empty() {
                None
            } else {
                Some(joined)
            }
        }
        _ => None,
    }
}

fn reasoning_as_text(value: &Value) -> Option<String> {
    for key in ["reasoning_content", "reasoning", "thinking"] {
        if let Some(text) = content_as_text(value.get(key)) {
            return Some(text);
        }
    }
    None
}

fn openai_messages(system: &str, messages: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len() + 1);
    if !system.is_empty() {
        out.push(json!({"role": "system", "content": system}));
    }
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        match role {
            "assistant" => {
                let mut item = json!({"role": "assistant"});
                item["content"] = message.get("content").cloned().unwrap_or(Value::Null);
                let calls = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !calls.is_empty() {
                    let wire: Vec<Value> = calls
                        .iter()
                        .filter_map(|call| {
                            let id = call.get("id")?.as_str()?;
                            let name = call.get("name")?.as_str()?;
                            let args = call.get("arguments").cloned().unwrap_or_else(|| json!({}));
                            Some(json!({
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": wire_name(name),
                                    "arguments": args.to_string(),
                                }
                            }))
                        })
                        .collect();
                    item["tool_calls"] = Value::Array(wire);
                }
                out.push(item);
            }
            "tool" => {
                out.push(json!({
                    "role": "tool",
                    "tool_call_id": message.get("tool_call_id").and_then(Value::as_str).unwrap_or(""),
                    "content": message.get("content").and_then(Value::as_str).unwrap_or(""),
                }));
            }
            _ => {
                out.push(json!({
                    "role": role,
                    "content": message.get("content").and_then(Value::as_str).unwrap_or(""),
                }));
            }
        }
    }
    out
}

fn openai_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name")?.as_str()?;
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let parameters = tool
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            Some(json!({
                "type": "function",
                "function": {
                    "name": wire_name(name),
                    "description": description,
                    "parameters": parameters,
                }
            }))
        })
        .collect()
}

fn openai_request_body(
    model: &ResolvedModel,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: i64,
    stream: bool,
) -> Value {
    let wire_tools = openai_tools(tools);
    let mut body = json!({
        "model": model.model_name,
        "messages": openai_messages(system, messages),
        "max_tokens": max_tokens.clamp(64, 32000),
        "temperature": 0.2,
    });
    if !wire_tools.is_empty() {
        body["tools"] = Value::Array(wire_tools);
        body["tool_choice"] = json!("auto");
    }
    if stream {
        body["stream"] = json!(true);
    }
    body
}

fn parse_openai_outcome(parsed: &Value) -> Result<ChatOutcome, LlmError> {
    let choice = parsed
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| LlmError::new("provider_response", "Model response has no choices."))?;
    let message = choice
        .get("message")
        .ok_or_else(|| LlmError::new("provider_response", "Model response has no message."))?;
    let content = content_as_text(message.get("content"));
    let thinking = reasoning_as_text(message);
    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (index, call) in calls.iter().enumerate() {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{index}"));
            let function = call.get("function").cloned().unwrap_or(Value::Null);
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    LlmError::new(
                        "provider_response",
                        "Tool call is missing its function name.",
                    )
                })?;
            let arguments = match function.get("arguments") {
                Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).map_err(|_| {
                    LlmError::new(
                        "provider_response",
                        "Model returned malformed JSON for tool arguments.",
                    )
                })?,
                Some(value @ Value::Object(_)) => value.clone(),
                _ => json!({}),
            };
            tool_calls.push(NeutralToolCall {
                id,
                name: unwire_name(name),
                arguments,
            });
        }
    }
    let usage = parsed.get("usage").cloned().unwrap_or(Value::Null);
    let input_tokens = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output_tokens = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if content.is_none() && tool_calls.is_empty() {
        return Err(LlmError::new(
            "provider_response",
            "Model returned an empty message and no tool calls.",
        ));
    }
    Ok(ChatOutcome {
        content,
        thinking,
        tool_calls,
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        input_tokens,
        output_tokens,
    })
}

async fn sse_stream<F>(response: reqwest::Response, mut on_event: F) -> Result<(), LlmError>
where
    F: FnMut(Value),
{
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut done = false;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|error| {
            LlmError::new(
                "connection",
                format!("Model stream was interrupted: {}", error.without_url()),
            )
        })?;
        buffer.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(position) = buffer.find('\n') {
            let line = buffer[..position].trim_end_matches('\r').to_owned();
            buffer.drain(..=position);
            if let Some(data) = line.strip_prefix("data:") {
                let data = data.trim();
                if data == "[DONE]" {
                    done = true;
                    break;
                }
                if !data.is_empty()
                    && let Ok(value) = serde_json::from_str::<Value>(data)
                {
                    on_event(value);
                }
            }
        }
        if done {
            break;
        }
    }
    if !done
        && !buffer.trim().is_empty()
        && let Some(data) = buffer.trim().strip_prefix("data:")
    {
        let data = data.trim();
        if data != "[DONE]"
            && !data.is_empty()
            && let Ok(value) = serde_json::from_str::<Value>(data)
        {
            on_event(value);
        }
    }
    Ok(())
}

#[derive(Default)]
struct OpenAiStream {
    content: String,
    thinking: String,
    finish_reason: Option<String>,
    input_tokens: i64,
    output_tokens: i64,
    tool_calls: BTreeMap<usize, (String, String, String)>,
    error: Option<String>,
}

impl OpenAiStream {
    fn finish(self) -> Result<ChatOutcome, LlmError> {
        let mut tool_calls = Vec::new();
        for (index, (id, name, raw_args)) in self.tool_calls {
            if name.is_empty() {
                continue;
            }
            let arguments = if raw_args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&raw_args).map_err(|_| {
                    LlmError::new(
                        "provider_response",
                        "Model returned malformed JSON for tool arguments.",
                    )
                })?
            };
            tool_calls.push(NeutralToolCall {
                id: if id.is_empty() {
                    format!("call_{index}")
                } else {
                    id
                },
                name: unwire_name(&name),
                arguments,
            });
        }
        let content = if self.content.is_empty() {
            None
        } else {
            Some(self.content)
        };
        let thinking = if self.thinking.trim().is_empty() {
            None
        } else {
            Some(self.thinking)
        };
        if content.is_none() && tool_calls.is_empty() {
            return Err(LlmError::new(
                "provider_response",
                "Model returned an empty message and no tool calls.",
            ));
        }
        Ok(ChatOutcome {
            content,
            thinking,
            tool_calls,
            finish_reason: self.finish_reason,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
        })
    }
}

/// Route a provider request through the billion-context proxy when it is active.
fn request_url(state: &AppState, model: &ResolvedModel, path: &str) -> String {
    let upstream = format!("{}{}", model.base_url.trim_end_matches('/'), path);
    match &state.context_proxy {
        Some(proxy) => format!("{}/bili/{}", proxy.trim_end_matches('/'), upstream),
        None => upstream,
    }
}

async fn openai_compatible_chat_stream<F>(
    state: &AppState,
    model: &ResolvedModel,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: i64,
    session_id: Option<&str>,
    mut on_delta: F,
) -> Result<ChatOutcome, LlmError>
where
    F: FnMut(StreamDelta),
{
    let url = request_url(state, model, "/chat/completions");
    let body = openai_request_body(model, system, messages, tools, max_tokens, true);
    let mut request = state.http.post(&url).json(&body);
    if let Some(key) = &model.api_key {
        request = request.bearer_auth(key);
    }
    if let Some(session) = session_id
        && state.context_proxy.is_some()
    {
        request = request.header("x-acp-session", session);
    }
    let response = request.send().await.map_err(|error| {
        LlmError::new(
            "connection",
            format!(
                "Could not reach the model provider: {}",
                error.without_url()
            ),
        )
    })?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(LlmError::new(
            "provider_http",
            format!(
                "Model provider returned HTTP {}. {}",
                status.as_u16(),
                response_excerpt(&text)
            ),
        ));
    }
    let event_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("text/event-stream");
    if !event_stream {
        // Some local providers return a normal JSON response even with stream=true.
        let text = response.text().await.map_err(|error| {
            LlmError::new(
                "connection",
                format!("Could not read the model response: {}", error.without_url()),
            )
        })?;
        let parsed: Value = serde_json::from_str(&text).map_err(|_| {
            LlmError::new("provider_response", "Model provider returned invalid JSON.")
        })?;
        return parse_openai_outcome(&parsed);
    }

    let mut acc = OpenAiStream::default();
    sse_stream(response, |event| {
        if let Some(error) = event.get("error") {
            acc.error = Some(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("stream error")
                    .to_owned(),
            );
            return;
        }
        if let Some(usage) = event.get("usage") {
            if let Some(value) = usage
                .get("prompt_tokens")
                .or_else(|| usage.get("input_tokens"))
                .and_then(Value::as_i64)
            {
                acc.input_tokens = value;
            }
            if let Some(value) = usage
                .get("completion_tokens")
                .or_else(|| usage.get("output_tokens"))
                .and_then(Value::as_i64)
            {
                acc.output_tokens = value;
            }
        }
        let Some(choice) = event
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return;
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str)
            && !reason.is_empty()
        {
            acc.finish_reason = Some(reason.to_owned());
        }
        let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else {
            return;
        };
        if let Some(text) = content_as_text(delta.get("content"))
            && !text.is_empty()
        {
            acc.content.push_str(&text);
            on_delta(StreamDelta {
                content: text,
                thinking: String::new(),
            });
        }
        if let Some(text) = reasoning_as_text(delta)
            && !text.is_empty()
        {
            acc.thinking.push_str(&text);
            on_delta(StreamDelta {
                content: String::new(),
                thinking: text,
            });
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (position, call) in calls.iter().enumerate() {
                let index = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize)
                    .unwrap_or(position);
                let entry = acc
                    .tool_calls
                    .entry(index)
                    .or_insert_with(|| (String::new(), String::new(), String::new()));
                if let Some(id) = call.get("id").and_then(Value::as_str)
                    && !id.is_empty()
                {
                    entry.0 = id.to_owned();
                }
                let function = call.get("function").cloned().unwrap_or(Value::Null);
                if let Some(name) = function.get("name").and_then(Value::as_str)
                    && !name.is_empty()
                {
                    entry.1 = name.to_owned();
                }
                match function.get("arguments") {
                    Some(Value::String(raw)) => entry.2.push_str(raw),
                    Some(value @ Value::Object(_)) => entry.2.push_str(&value.to_string()),
                    _ => {}
                }
            }
        }
    })
    .await?;
    if let Some(error) = acc.error.take() {
        return Err(LlmError::new(
            "provider_response",
            format!("Model provider stream error: {error}"),
        ));
    }
    acc.finish()
}

fn anthropic_messages(messages: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        match role {
            "assistant" => {
                let mut blocks: Vec<Value> = Vec::new();
                if let Some(text) = message.get("content").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    blocks.push(json!({"type": "text", "text": text}));
                }
                for call in message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(id) = call.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(name) = call.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": wire_name(name),
                        "input": call.get("arguments").cloned().unwrap_or_else(|| json!({})),
                    }));
                }
                if !blocks.is_empty() {
                    out.push(json!({"role": "assistant", "content": blocks}));
                }
            }
            "tool" => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": message.get("tool_call_id").and_then(Value::as_str).unwrap_or(""),
                    "content": message.get("content").and_then(Value::as_str).unwrap_or(""),
                });
                let merge = out.last().is_some_and(|last| {
                    last.get("role").and_then(Value::as_str) == Some("user")
                        && last
                            .get("content")
                            .and_then(Value::as_array)
                            .is_some_and(|blocks| {
                                blocks.iter().all(|b| {
                                    b.get("type").and_then(Value::as_str) == Some("tool_result")
                                })
                            })
                });
                if merge {
                    if let Some(blocks) = out
                        .last_mut()
                        .and_then(|last| last.get_mut("content"))
                        .and_then(Value::as_array_mut)
                    {
                        blocks.push(block);
                    }
                } else {
                    out.push(json!({"role": "user", "content": [block]}));
                }
            }
            _ => {
                out.push(json!({
                    "role": "user",
                    "content": [{"type": "text", "text": message.get("content").and_then(Value::as_str).unwrap_or("")}],
                }));
            }
        }
    }
    out
}

fn anthropic_request_body(
    model: &ResolvedModel,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: i64,
    stream: bool,
) -> Value {
    let wire_tools: Vec<Value> = tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name")?.as_str()?;
            Some(json!({
                "name": wire_name(name),
                "description": tool.get("description").and_then(Value::as_str).unwrap_or(""),
                "input_schema": tool.get("parameters").cloned().unwrap_or_else(|| json!({"type":"object","properties":{}})),
            }))
        })
        .collect();
    let mut body = json!({
        "model": model.model_name,
        "max_tokens": max_tokens.clamp(64, 32000),
        "system": system,
        "messages": anthropic_messages(messages),
    });
    if !wire_tools.is_empty() {
        body["tools"] = Value::Array(wire_tools);
    }
    if stream {
        body["stream"] = json!(true);
    }
    body
}

fn parse_anthropic_outcome(parsed: &Value) -> Result<ChatOutcome, LlmError> {
    let mut text_parts: Vec<String> = Vec::new();
    let mut thinking_parts: Vec<String> = Vec::new();
    let mut tool_calls = Vec::new();
    if let Some(blocks) = parsed.get("content").and_then(Value::as_array) {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = block.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        text_parts.push(text.to_owned());
                    }
                }
                Some("thinking") => {
                    if let Some(text) = block.get("thinking").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        thinking_parts.push(text.to_owned());
                    }
                }
                Some("tool_use") => {
                    let Some(id) = block.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(name) = block.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    tool_calls.push(NeutralToolCall {
                        id: id.to_owned(),
                        name: unwire_name(name),
                        arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
                    });
                }
                _ => {}
            }
        }
    }
    let content = if text_parts.is_empty() {
        None
    } else {
        Some(text_parts.join("\n"))
    };
    let thinking = if thinking_parts.is_empty() {
        None
    } else {
        Some(thinking_parts.join("\n"))
    };
    if content.is_none() && tool_calls.is_empty() {
        return Err(LlmError::new(
            "provider_response",
            "Model returned no text and no tool calls.",
        ));
    }
    let usage = parsed.get("usage").cloned().unwrap_or(Value::Null);
    Ok(ChatOutcome {
        content,
        thinking,
        tool_calls,
        finish_reason: parsed
            .get("stop_reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        input_tokens: usage
            .get("input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        output_tokens: usage
            .get("output_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    })
}

#[derive(Default)]
struct AnthropicToolBlock {
    id: String,
    name: String,
    input: String,
}

#[derive(Default)]
struct AnthropicStream {
    content: String,
    thinking: String,
    tool_blocks: BTreeMap<usize, AnthropicToolBlock>,
    finish_reason: Option<String>,
    input_tokens: i64,
    output_tokens: i64,
    error: Option<String>,
}

impl AnthropicStream {
    fn finish(self) -> Result<ChatOutcome, LlmError> {
        let mut tool_calls = Vec::new();
        for (index, block) in self.tool_blocks {
            if block.name.is_empty() {
                continue;
            }
            let arguments = if block.input.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&block.input).map_err(|_| {
                    LlmError::new(
                        "provider_response",
                        "Model returned malformed JSON for tool arguments.",
                    )
                })?
            };
            tool_calls.push(NeutralToolCall {
                id: if block.id.is_empty() {
                    format!("call_{index}")
                } else {
                    block.id
                },
                name: unwire_name(&block.name),
                arguments,
            });
        }
        let content = if self.content.is_empty() {
            None
        } else {
            Some(self.content)
        };
        let thinking = if self.thinking.trim().is_empty() {
            None
        } else {
            Some(self.thinking)
        };
        if content.is_none() && tool_calls.is_empty() {
            return Err(LlmError::new(
                "provider_response",
                "Model returned no text and no tool calls.",
            ));
        }
        Ok(ChatOutcome {
            content,
            thinking,
            tool_calls,
            finish_reason: self.finish_reason,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
        })
    }
}

async fn anthropic_chat_stream<F>(
    state: &AppState,
    model: &ResolvedModel,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: i64,
    session_id: Option<&str>,
    mut on_delta: F,
) -> Result<ChatOutcome, LlmError>
where
    F: FnMut(StreamDelta),
{
    let key = model
        .api_key
        .as_deref()
        .ok_or_else(|| LlmError::new("configuration", "Anthropic provider has no API key."))?;
    let url = request_url(state, model, "/messages");
    let body = anthropic_request_body(model, system, messages, tools, max_tokens, true);
    let mut request = state
        .http
        .post(&url)
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01")
        .json(&body);
    if let Some(session) = session_id
        && state.context_proxy.is_some()
    {
        request = request.header("x-acp-session", session);
    }
    let response = request.send().await.map_err(|error| {
        LlmError::new(
            "connection",
            format!(
                "Could not reach the model provider: {}",
                error.without_url()
            ),
        )
    })?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(LlmError::new(
            "provider_http",
            format!(
                "Model provider returned HTTP {}. {}",
                status.as_u16(),
                response_excerpt(&text)
            ),
        ));
    }
    let event_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("text/event-stream");
    if !event_stream {
        let text = response.text().await.map_err(|error| {
            LlmError::new(
                "connection",
                format!("Could not read the model response: {}", error.without_url()),
            )
        })?;
        let parsed: Value = serde_json::from_str(&text).map_err(|_| {
            LlmError::new("provider_response", "Model provider returned invalid JSON.")
        })?;
        return parse_anthropic_outcome(&parsed);
    }

    let mut acc = AnthropicStream::default();
    sse_stream(response, |event| {
        match event.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_start" => {
                if let Some(value) = event
                    .pointer("/message/usage/input_tokens")
                    .and_then(Value::as_i64)
                {
                    acc.input_tokens = value;
                }
            }
            "content_block_start" => {
                let index = event.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let block = event.get("content_block").cloned().unwrap_or(Value::Null);
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => {
                        acc.tool_blocks.insert(
                            index,
                            AnthropicToolBlock {
                                id: block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                name: block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                input: String::new(),
                            },
                        );
                    }
                    Some("thinking") => {
                        if let Some(text) = block.get("thinking").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            acc.thinking.push_str(text);
                            on_delta(StreamDelta {
                                content: String::new(),
                                thinking: text.to_owned(),
                            });
                        }
                    }
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            acc.content.push_str(text);
                            on_delta(StreamDelta {
                                content: text.to_owned(),
                                thinking: String::new(),
                            });
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let index = event.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            acc.content.push_str(text);
                            on_delta(StreamDelta {
                                content: text.to_owned(),
                                thinking: String::new(),
                            });
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta.get("thinking").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            acc.thinking.push_str(text);
                            on_delta(StreamDelta {
                                content: String::new(),
                                thinking: text.to_owned(),
                            });
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            acc.tool_blocks
                                .entry(index)
                                .or_default()
                                .input
                                .push_str(partial);
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(reason) = event.pointer("/delta/stop_reason").and_then(Value::as_str)
                    && !reason.is_empty()
                {
                    acc.finish_reason = Some(reason.to_owned());
                }
                if let Some(value) = event
                    .pointer("/usage/output_tokens")
                    .and_then(Value::as_i64)
                {
                    acc.output_tokens = value;
                }
            }
            "error" => {
                acc.error = Some(
                    event
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("stream error")
                        .to_owned(),
                );
            }
            _ => {}
        }
    })
    .await?;
    if let Some(error) = acc.error.take() {
        return Err(LlmError::new(
            "provider_response",
            format!("Model provider stream error: {error}"),
        ));
    }
    acc.finish()
}

/// Call the resolved model through the adapter for its provider kind.
pub async fn chat(
    state: &AppState,
    model: &ResolvedModel,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: i64,
) -> Result<ChatOutcome, LlmError> {
    chat_streaming(
        state,
        model,
        system,
        messages,
        tools,
        max_tokens,
        None,
        |_| {},
    )
    .await
}

/// One request queue per provider base URL. Runs against the same provider
/// (for example one local llama.cpp server) stay serialized, while different
/// providers can answer in parallel.
fn provider_queue(base_url: &str) -> Arc<AsyncMutex<()>> {
    static QUEUES: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    let map = QUEUES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    map.entry(base_url.to_owned())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

/// Call the model with streaming enabled and forward each answer or reasoning
/// delta to `on_delta` as it arrives. Every request waits in a single queue.
pub async fn chat_streaming<F>(
    state: &AppState,
    model: &ResolvedModel,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: i64,
    session_id: Option<&str>,
    mut on_delta: F,
) -> Result<ChatOutcome, LlmError>
where
    F: FnMut(StreamDelta),
{
    let queue = provider_queue(&model.base_url);
    let _queue_slot = queue.lock().await;
    match model.kind.as_str() {
        "anthropic" => {
            anthropic_chat_stream(
                state,
                model,
                system,
                messages,
                tools,
                max_tokens,
                session_id,
                &mut on_delta,
            )
            .await
        }
        "openai" | "openrouter" | "openai_compatible" | "ollama" | "llama_cpp" => {
            openai_compatible_chat_stream(
                state,
                model,
                system,
                messages,
                tools,
                max_tokens,
                session_id,
                &mut on_delta,
            )
            .await
        }
        other => Err(LlmError::new(
            "configuration",
            format!("No adapter exists for provider kind {other}."),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_round_trip_dotted_tool_ids() {
        assert_eq!(wire_name("task.delegate"), "task__delegate");
        assert_eq!(unwire_name("task__delegate"), "task.delegate");
    }

    #[test]
    fn openai_conversion_encodes_tool_calls_and_results() {
        let messages = vec![
            json!({"role":"user","content":"hi"}),
            json!({"role":"assistant","content":null,"tool_calls":[{"id":"c1","name":"task.delegate","arguments":{"title":"x"}}]}),
            json!({"role":"tool","tool_call_id":"c1","name":"task.delegate","content":"{\"ok\":true}"}),
        ];
        let converted = openai_messages("system", &messages);
        assert_eq!(converted.len(), 4);
        assert_eq!(
            converted[2]["tool_calls"][0]["function"]["name"],
            "task__delegate"
        );
        assert_eq!(
            converted[2]["tool_calls"][0]["function"]["arguments"],
            "{\"title\":\"x\"}"
        );
        assert_eq!(converted[3]["role"], "tool");
        assert_eq!(converted[3]["tool_call_id"], "c1");
    }

    #[test]
    fn anthropic_conversion_merges_tool_results() {
        let messages = vec![
            json!({"role":"assistant","content":"checking","tool_calls":[{"id":"a","name":"task.get","arguments":{}},{"id":"b","name":"task.get","arguments":{}}]}),
            json!({"role":"tool","tool_call_id":"a","content":"one"}),
            json!({"role":"tool","tool_call_id":"b","content":"two"}),
        ];
        let converted = anthropic_messages(&messages);
        assert_eq!(converted.len(), 2);
        assert_eq!(converted[1]["content"].as_array().unwrap().len(), 2);
    }
}
