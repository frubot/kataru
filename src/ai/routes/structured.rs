use std::time::Instant;

use axum::http::StatusCode;
use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};

use super::{
    super::api_client::{AiApiClient, map_request_error},
    common::{
        is_reasoning_rejection, read_upstream_json, reasoning_effort, take_reasoning_effort,
        upstream_error,
    },
};

fn response_format_for_schema(schema: Value) -> Value {
    if schema.get("type").and_then(Value::as_str) == Some("json_schema") {
        schema
    } else {
        json!({
            "type": "json_schema",
            "json_schema": schema,
        })
    }
}

/// Builds the upstream completion body. Request-only camelCase fields are
/// normalized, and the reasoning effort is written in the shape the selected
/// connection understands.
#[allow(clippy::too_many_arguments)]
fn build_completion_body(
    api_client: &AiApiClient,
    request: &Value,
    response_format: Option<&Value>,
    use_response_format: bool,
    require_parameters: bool,
    should_stream: bool,
    include_reasoning_effort: bool,
) -> AppResult<Value> {
    let mut body = request.as_object().cloned().ok_or_else(|| {
        AppError::BadRequest(
            "completion request はJSONオブジェクトである必要があります。".to_owned(),
        )
    })?;
    let mut requested_effort = take_reasoning_effort(&mut body);
    if !include_reasoning_effort {
        requested_effort = None;
    }
    if let Some(system_prompt) = body
        .remove("systemPrompt")
        .and_then(|value| value.as_str().map(ToOwned::to_owned))
        .filter(|value| !value.is_empty())
    {
        let mut messages = body
            .remove("messages")
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        messages.insert(
            0,
            json!({
                "role": "system",
                "content": system_prompt
            }),
        );
        body.insert("messages".to_owned(), Value::Array(messages));
    }
    for (camel_case, snake_case) in [
        ("maxTokens", "max_tokens"),
        ("topP", "top_p"),
        ("topK", "top_k"),
        ("minP", "min_p"),
        ("frequencyPenalty", "frequency_penalty"),
        ("presencePenalty", "presence_penalty"),
        ("repetitionPenalty", "repetition_penalty"),
    ] {
        if !body.contains_key(snake_case)
            && let Some(value) = body.remove(camel_case)
        {
            body.insert(snake_case.to_owned(), value);
        } else {
            body.remove(camel_case);
        }
    }
    body.remove("requireParameters");
    body.insert("stream".to_owned(), Value::Bool(should_stream));
    if let (true, Some(response_format)) = (use_response_format, response_format) {
        body.insert("response_format".to_owned(), response_format.clone());
    } else {
        body.remove("response_format");
    }
    if api_client.is_openrouter() {
        if include_reasoning_effort && !body.contains_key("reasoning") {
            let effort = requested_effort.unwrap_or("none");
            body.insert("reasoning".to_owned(), json!({ "effort": effort }));
        }
        let mut provider_options = body
            .get("provider")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if use_response_format && require_parameters {
            provider_options.insert("require_parameters".to_owned(), Value::Bool(true));
        } else {
            provider_options.remove("require_parameters");
        }
        if provider_options.is_empty() {
            body.remove("provider");
        } else {
            body.insert("provider".to_owned(), Value::Object(provider_options));
        }
    } else if api_client.is_openai_compatible() {
        body.remove("reasoning");
        if let Some(effort) = requested_effort {
            body.insert("reasoning_effort".to_owned(), json!(effort));
        }
        if !api_client.supports_extended_sampling() {
            body.remove("top_k");
            body.remove("min_p");
            body.remove("repetition_penalty");
        }
    } else {
        // Anthropic は `request_from_openai` が `reasoning_effort` を
        // thinking / output_config に変換する。
        body.remove("reasoning");
        if api_client.is_anthropic()
            && let Some(effort) = requested_effort
        {
            body.insert("reasoning_effort".to_owned(), json!(effort));
        }
    }
    // 使用量はストリーミングの終端チャンクでしか返さないサーバーが多い。
    // OpenRouter に限らず OpenAI 互換のローカルサーバーにも要求する。応答に
    // `usage` が無い場合は計測側がストリームの到着時刻から速度を求める。
    if should_stream && !api_client.is_anthropic() {
        body.insert(
            "stream_options".to_owned(),
            json!({ "include_usage": true }),
        );
    } else {
        body.remove("stream_options");
    }
    Ok(Value::Object(body))
}

/// Shared completion sender: normalizes a Kataru request body for the upstream API and
/// optionally attaches a structured-output `response_format`.
#[allow(clippy::too_many_arguments)]
async fn completion_attempt(
    api_client: &AiApiClient,
    request: &Value,
    response_format: Option<&Value>,
    use_response_format: bool,
    require_parameters: bool,
    should_stream: bool,
    include_reasoning_effort: bool,
    timeout_secs: u64,
) -> AppResult<reqwest::Response> {
    let body = build_completion_body(
        api_client,
        request,
        response_format,
        use_response_format,
        require_parameters,
        should_stream,
        include_reasoning_effort,
    )?;
    api_client
        .send_json("chat/completions", &body, timeout_secs)
        .await
}

/// Sends a completion and retries when the upstream rejects an optional
/// feature: OpenRouter `require_parameters`, `response_format`, or the
/// reasoning/thinking parameters of OpenAI-compatible and Anthropic servers.
/// Returns the last response (success or error) for the caller to report.
#[allow(clippy::too_many_arguments)]
async fn completion_with_fallbacks(
    api_client: &AiApiClient,
    request: &Value,
    response_format: Option<&Value>,
    use_response_format: bool,
    require_parameters: bool,
    should_stream: bool,
    timeout_secs: u64,
) -> AppResult<reqwest::Response> {
    let effort_requested = reasoning_effort(request).is_some();
    let mut response = completion_attempt(
        api_client,
        request,
        response_format,
        use_response_format,
        require_parameters,
        should_stream,
        true,
        timeout_secs,
    )
    .await?;

    if response.status().is_success() {
        return Ok(response);
    }

    if api_client.is_openrouter() {
        if use_response_format && require_parameters {
            drop(response);
            response = completion_attempt(
                api_client,
                request,
                response_format,
                true,
                false,
                should_stream,
                true,
                timeout_secs,
            )
            .await?;
            if response.status().is_success() {
                return Ok(response);
            }
        }
        if use_response_format {
            drop(response);
            response = completion_attempt(
                api_client,
                request,
                response_format,
                false,
                false,
                should_stream,
                true,
                timeout_secs,
            )
            .await?;
        }
        return Ok(response);
    }

    // 構造化出力をなるべく維持するため、400/422 時はまず推論パラメータだけ外して
    // 再試行する。それでも失敗すれば response_format を外し、最後に両方外す。
    if effort_requested && is_reasoning_rejection(response.status()) {
        drop(response);
        response = completion_attempt(
            api_client,
            request,
            response_format,
            use_response_format,
            false,
            should_stream,
            false,
            timeout_secs,
        )
        .await?;
        if response.status().is_success() {
            return Ok(response);
        }
    }

    let retry_without_format = use_response_format
        && (!api_client.is_anthropic() || response.status() == StatusCode::BAD_REQUEST);
    if retry_without_format {
        drop(response);
        response = completion_attempt(
            api_client,
            request,
            response_format,
            false,
            false,
            should_stream,
            effort_requested,
            timeout_secs,
        )
        .await?;
        if response.status().is_success() {
            return Ok(response);
        }
        if effort_requested && is_reasoning_rejection(response.status()) {
            drop(response);
            response = completion_attempt(
                api_client,
                request,
                response_format,
                false,
                false,
                should_stream,
                false,
                timeout_secs,
            )
            .await?;
        }
    }
    Ok(response)
}

pub(crate) async fn structured_completion(
    api_client: &AiApiClient,
    request: Value,
    schema: Value,
    timeout_secs: u64,
) -> AppResult<Value> {
    let response_format = response_format_for_schema(schema);
    let response = completion_with_fallbacks(
        api_client,
        &request,
        Some(&response_format),
        true,
        true,
        false,
        timeout_secs,
    )
    .await?;
    read_upstream_json(api_client, response).await
}

fn stream_event_end(buffer: &[u8]) -> Option<(usize, usize)> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| (index, 4))
        .or_else(|| {
            buffer
                .windows(2)
                .position(|window| window == b"\n\n")
                .map(|index| (index, 2))
        })
}

fn stream_event_data(event: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(event);
    let data = text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n");
    (!data.is_empty()).then_some(data)
}

#[derive(Default)]
struct StructuredStreamResult {
    id: String,
    model: String,
    content: String,
    reasoning: String,
    usage: Option<Value>,
    finish_reason: Value,
    anthropic_input_tokens: u64,
    /// 要求を投げた時刻。最初のトークンまでの時間（TTFT）を測る基準。
    started_at: Option<Instant>,
    first_token_at: Option<Instant>,
    last_token_at: Option<Instant>,
    chunks: u32,
    /// llama.cpp などが返すサーバー側の実測値。
    provider_timings: Option<Value>,
    /// LM Studio などが返すサーバー側の実測値。
    provider_stats: Option<Value>,
}

impl StructuredStreamResult {
    /// 本文か推論の断片が届くたびに呼ぶ。デコード区間は最初と最後の断片で挟む。
    fn record_token(&mut self, at: Instant) {
        if self.first_token_at.is_none() {
            self.first_token_at = Some(at);
        }
        self.last_token_at = Some(at);
        self.chunks = self.chunks.saturating_add(1);
    }

    fn apply_event<F>(
        &mut self,
        event: &str,
        is_anthropic: bool,
        on_content: &mut F,
    ) -> AppResult<()>
    where
        F: FnMut(&str),
    {
        if event == "[DONE]" {
            return Ok(());
        }
        let value = serde_json::from_str::<Value>(event).map_err(|error| {
            AppError::Upstream(
                format!("ストリーミング応答のJSONを解析できませんでした: {error}"),
                StatusCode::BAD_GATEWAY,
            )
        })?;
        if let Some(error) = value.get("error") {
            return Err(AppError::Upstream(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| error.to_string()),
                StatusCode::BAD_GATEWAY,
            ));
        }

        if is_anthropic {
            match value.get("type").and_then(Value::as_str) {
                Some("message_start") => {
                    let message = value.get("message").unwrap_or(&Value::Null);
                    self.id = message
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    self.model = message
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let usage = message.get("usage").unwrap_or(&Value::Null);
                    self.anthropic_input_tokens = usage
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        + usage
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                        + usage
                            .get("cache_read_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                }
                Some("content_block_start")
                    if value.pointer("/content_block/type").and_then(Value::as_str)
                        == Some("thinking") =>
                {
                    if let Some(thinking) = value
                        .pointer("/content_block/thinking")
                        .and_then(Value::as_str)
                    {
                        self.reasoning.push_str(thinking);
                    }
                }
                Some("content_block_delta")
                    if value.pointer("/delta/type").and_then(Value::as_str)
                        == Some("text_delta") =>
                {
                    let delta = value
                        .pointer("/delta/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    self.content.push_str(delta);
                    on_content(&self.content);
                }
                Some("content_block_delta")
                    if value.pointer("/delta/type").and_then(Value::as_str)
                        == Some("thinking_delta") =>
                {
                    let delta = value
                        .pointer("/delta/thinking")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    self.reasoning.push_str(delta);
                }
                Some("message_delta") => {
                    let completion_tokens = value
                        .pointer("/usage/output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    self.usage = Some(json!({
                        "prompt_tokens": self.anthropic_input_tokens,
                        "completion_tokens": completion_tokens,
                        "total_tokens": self.anthropic_input_tokens + completion_tokens,
                    }));
                    self.finish_reason =
                        match value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                            Some("max_tokens" | "model_context_window_exceeded") => {
                                Value::String("length".to_owned())
                            }
                            Some("tool_use") => Value::String("tool_calls".to_owned()),
                            Some(_) => Value::String("stop".to_owned()),
                            None => Value::Null,
                        };
                }
                _ => {}
            }
            return Ok(());
        }

        if let Some(id) = value.get("id").and_then(Value::as_str) {
            self.id = id.to_owned();
        }
        if let Some(model) = value.get("model").and_then(Value::as_str) {
            self.model = model.to_owned();
        }
        if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
            self.usage = Some(usage.clone());
        }
        if let Some(timings) = value.get("timings").filter(|timings| timings.is_object()) {
            self.provider_timings = Some(timings.clone());
        }
        if let Some(stats) = value.get("stats").filter(|stats| stats.is_object()) {
            self.provider_stats = Some(stats.clone());
        }
        if let Some(reason) = value
            .pointer("/choices/0/finish_reason")
            .filter(|reason| !reason.is_null())
        {
            self.finish_reason = reason.clone();
        }
        let delta = value
            .pointer("/choices/0/delta/content")
            .map(extract_content_text)
            .filter(|content| !content.is_empty())
            .or_else(|| {
                value
                    .pointer("/choices/0/message/content")
                    .map(extract_content_text)
                    .filter(|content| !content.is_empty())
            });
        let reasoning_delta = extract_reasoning_delta(value.pointer("/choices/0/delta"))
            .or_else(|| extract_reasoning_delta(value.pointer("/choices/0/message")));
        if delta.is_some() || reasoning_delta.is_some() {
            self.record_token(Instant::now());
        }
        if let Some(delta) = delta {
            self.content.push_str(&delta);
            on_content(&self.content);
        }
        if let Some(reasoning) = reasoning_delta {
            self.reasoning.push_str(&reasoning);
        }
        Ok(())
    }

    fn into_response(self) -> Value {
        let mut message = json!({ "role": "assistant", "content": self.content });
        if !self.reasoning.is_empty() {
            message["reasoning"] = Value::String(self.reasoning);
        }
        let mut response = json!({
            "id": self.id,
            "object": "chat.completion",
            "model": self.model,
            "choices": [{
                "index": 0,
                "message": message,
                "finish_reason": self.finish_reason,
            }],
        });
        if let Some(usage) = self.usage {
            response["usage"] = usage;
        }
        if let Some(started_at) = self.started_at {
            let first_token_ms = self
                .first_token_at
                .map(|first| first.duration_since(started_at).as_millis() as u64);
            let decode_ms = self
                .first_token_at
                .zip(self.last_token_at)
                .map(|(first, last)| last.duration_since(first).as_millis() as u64);
            response["kataruTimings"] = json!({
                "firstTokenMs": first_token_ms,
                "decodeMs": decode_ms,
                "chunks": self.chunks,
                "contentChars": self.content.chars().count(),
            });
        }
        if let Some(timings) = self.provider_timings {
            response["timings"] = timings;
        }
        if let Some(stats) = self.provider_stats {
            response["stats"] = stats;
        }
        response
    }
}

async fn read_structured_stream<F>(
    api_client: &AiApiClient,
    response: reqwest::Response,
    on_content: &mut F,
    started_at: Instant,
) -> AppResult<Value>
where
    F: FnMut(&str),
{
    if !response.status().is_success() {
        return Err(upstream_error(response).await);
    }
    let mut result = StructuredStreamResult {
        started_at: Some(started_at),
        ..Default::default()
    };
    let mut buffer = Vec::new();
    let mut upstream = response.bytes_stream();
    while let Some(chunk) = upstream.next().await {
        buffer.extend_from_slice(&chunk.map_err(map_request_error)?);
        while let Some((index, delimiter_len)) = stream_event_end(&buffer) {
            let event = buffer[..index].to_vec();
            buffer.drain(..index + delimiter_len);
            if let Some(data) = stream_event_data(&event) {
                result.apply_event(&data, api_client.is_anthropic(), on_content)?;
            }
        }
    }
    if !buffer.is_empty()
        && let Some(data) = stream_event_data(&buffer)
    {
        result.apply_event(&data, api_client.is_anthropic(), on_content)?;
    }
    Ok(result.into_response())
}

pub(crate) async fn structured_completion_streaming<F>(
    api_client: &AiApiClient,
    request: Value,
    schema: Value,
    timeout_secs: u64,
    mut on_content: F,
) -> AppResult<Value>
where
    F: FnMut(&str),
{
    let started_at = Instant::now();
    let response_format = response_format_for_schema(schema);
    let response = completion_with_fallbacks(
        api_client,
        &request,
        Some(&response_format),
        true,
        true,
        true,
        timeout_secs,
    )
    .await?;
    read_structured_stream(api_client, response, &mut on_content, started_at).await
}

/// 構造化出力を使わない完了。`response_format` を送らないため、OpenRouter の
/// `require_parameters` によるプロバイダ制限も掛からない。
pub(crate) async fn plain_text_completion(
    api_client: &AiApiClient,
    request: Value,
    timeout_secs: u64,
) -> AppResult<Value> {
    let response = completion_with_fallbacks(
        api_client,
        &request,
        None,
        false,
        false,
        false,
        timeout_secs,
    )
    .await?;
    read_upstream_json(api_client, response).await
}

/// 平文完了のストリーミング版。受け取った本文の断片をそのまま `on_content` へ渡す。
pub(crate) async fn plain_text_completion_streaming<F>(
    api_client: &AiApiClient,
    request: Value,
    timeout_secs: u64,
    mut on_content: F,
) -> AppResult<Value>
where
    F: FnMut(&str),
{
    let started_at = Instant::now();
    let response =
        completion_with_fallbacks(api_client, &request, None, false, false, true, timeout_secs)
            .await?;
    read_structured_stream(api_client, response, &mut on_content, started_at).await
}

fn extract_content_text(content: &Value) -> String {
    match content {
        Value::String(value) => value.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| match part {
                Value::String(value) => Some(value.as_str()),
                Value::Object(record) => record
                    .get("text")
                    .or_else(|| record.get("content"))
                    .and_then(Value::as_str),
                _ => None,
            })
            .collect(),
        _ => String::new(),
    }
}

pub(crate) fn extract_message_text(data: &Value) -> String {
    data.pointer("/choices/0/message/content")
        .map(extract_content_text)
        .unwrap_or_else(|| extract_content_text(data))
}

/// Reads the reasoning text carried on a single message or stream delta:
/// `reasoning` / `reasoning_content` strings, falling back to the text and
/// summary entries of `reasoning_details` (encrypted entries are skipped).
fn extract_reasoning_delta(delta: Option<&Value>) -> Option<String> {
    let delta = delta?;
    for key in ["reasoning", "reasoning_content"] {
        if let Some(text) = delta.get(key).and_then(Value::as_str)
            && !text.is_empty()
        {
            return Some(text.to_owned());
        }
    }
    let details = delta.get("reasoning_details")?.as_array()?;
    let text = details
        .iter()
        .filter_map(|detail| {
            detail
                .get("text")
                .or_else(|| detail.get("summary"))
                .and_then(Value::as_str)
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

/// Extracts the reasoning a model attached to a chat completion message so
/// debug logs can show it separately from the visible output.
pub(crate) fn extract_message_reasoning(data: &Value) -> Option<String> {
    extract_reasoning_delta(data.pointer("/choices/0/message"))
        .or_else(|| extract_reasoning_delta(Some(data)))
        .filter(|text| !text.trim().is_empty())
}

pub(super) async fn plain_completion(
    api_client: &AiApiClient,
    body: Value,
    timeout_secs: u64,
) -> AppResult<Value> {
    let response =
        completion_with_fallbacks(api_client, &body, None, false, false, false, timeout_secs)
            .await?;
    read_upstream_json(api_client, response).await
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use crate::ai_config::{
        ConnectionKind, DEFAULT_ANTHROPIC_BASE_URL, DEFAULT_OPENAI_BASE_URL, EffectiveAiConfig,
        EffectiveConnection,
    };

    use super::*;

    fn test_client(kind: ConnectionKind, base_url: &str) -> AiApiClient {
        let id = kind.builtin_id();
        let connection = EffectiveConnection {
            id: id.to_owned(),
            name: kind.label().to_owned(),
            kind,
            base_url: base_url.to_owned(),
            api_key: Some("test-secret".to_owned()),
            source: Some(crate::ai_config::ConfigSource::Stored),
            builtin: true,
            editable: true,
            deletable: false,
            base_url_editable: true,
            listed: true,
            embeddings_enabled: false,
            image_generation_enabled: false,
            tts_enabled: false,
            ignored_providers: Vec::new(),
        };
        AiApiClient::resolve_for(
            reqwest::Client::new(),
            "http://127.0.0.1:37371",
            &EffectiveAiConfig {
                connections: vec![connection],
            },
            None,
            Some(id),
        )
        .unwrap()
    }

    fn body_for(client: &AiApiClient, effort: &str) -> Value {
        build_completion_body(
            client,
            &json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "hi"}],
                "reasoningEffort": effort,
            }),
            None,
            false,
            false,
            false,
            true,
        )
        .unwrap()
    }

    #[test]
    fn openrouter_sends_effort_in_the_reasoning_object() {
        let client = test_client(ConnectionKind::OpenRouter, "https://openrouter.ai/api/v1");
        for effort in ["none", "low", "medium", "high"] {
            let body = body_for(&client, effort);
            assert_eq!(body["reasoning"]["effort"], effort);
            assert!(body.get("reasoningEffort").is_none());
            assert!(body.get("reasoning_effort").is_none());
        }
    }

    #[test]
    fn openrouter_default_effort_is_none() {
        let client = test_client(ConnectionKind::OpenRouter, "https://openrouter.ai/api/v1");
        let body = build_completion_body(
            &client,
            &json!({"model": "m", "messages": []}),
            None,
            false,
            false,
            false,
            true,
        )
        .unwrap();
        assert_eq!(body["reasoning"]["effort"], "none");
    }

    #[test]
    fn openai_compatible_sends_the_standard_reasoning_effort_field() {
        let client = test_client(ConnectionKind::OpenAiCompatible, DEFAULT_OPENAI_BASE_URL);
        for effort in ["none", "low", "medium", "high"] {
            let body = body_for(&client, effort);
            assert_eq!(body["reasoning_effort"], effort);
            assert!(body.get("reasoning").is_none());
            assert!(body.get("reasoningEffort").is_none());
        }
    }

    #[test]
    fn anthropic_receives_reasoning_effort_for_conversion() {
        let client = test_client(ConnectionKind::Anthropic, DEFAULT_ANTHROPIC_BASE_URL);
        for effort in ["none", "low", "medium", "high"] {
            let body = body_for(&client, effort);
            assert_eq!(body["reasoning_effort"], effort);
            assert!(body.get("reasoning").is_none());
            assert!(body.get("reasoningEffort").is_none());
        }
    }

    #[test]
    fn omitted_effort_is_not_sent_on_non_openrouter_connections() {
        for (kind, base_url) in [
            (ConnectionKind::OpenAiCompatible, DEFAULT_OPENAI_BASE_URL),
            (ConnectionKind::Anthropic, DEFAULT_ANTHROPIC_BASE_URL),
        ] {
            let client = test_client(kind, base_url);
            let body = build_completion_body(
                &client,
                &json!({"model": "m", "messages": [], "reasoningEffort": "high"}),
                None,
                false,
                false,
                false,
                false,
            )
            .unwrap();
            assert!(body.get("reasoning_effort").is_none());
            assert!(body.get("reasoning").is_none());
            assert!(body.get("reasoningEffort").is_none());
        }
    }

    #[test]
    fn openrouter_keeps_memory_extraction_explicit_low_effort() {
        let client = test_client(ConnectionKind::OpenRouter, "https://openrouter.ai/api/v1");
        let body = build_completion_body(
            &client,
            &json!({"model": "m", "messages": [], "reasoningEffort": "low"}),
            Some(&json!({
                "type": "json_schema",
                "json_schema": {"name": "memory_save_updates", "schema": {"type": "object"}}
            })),
            true,
            true,
            false,
            true,
        )
        .unwrap();
        assert_eq!(body["reasoning"]["effort"], "low");
    }

    #[tokio::test]
    async fn openai_compatible_retries_without_effort_while_keeping_response_format() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let last_had_format = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let counter = attempts.clone();
        let format_flag = last_had_format.clone();
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let counter = counter.clone();
                let format_flag = format_flag.clone();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    if body.get("reasoning_effort").is_some() {
                        (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({"error": {"message": "unsupported parameter"}})),
                        )
                    } else {
                        format_flag.store(body.get("response_format").is_some(), Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "choices": [{"message": {"role": "assistant", "content": "ok"}}]
                            })),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = test_client(
            ConnectionKind::OpenAiCompatible,
            &format!("http://{addr}/v1"),
        );
        let data = structured_completion(
            &client,
            json!({
                "model": "local-model",
                "messages": [{"role": "user", "content": "hi"}],
                "reasoningEffort": "high",
            }),
            json!({"type": "object", "properties": {}}),
            5,
        )
        .await
        .unwrap();

        assert_eq!(extract_message_text(&data), "ok");
        // format + effort → format のみ（構造化出力を維持したまま2回目で成功）
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert!(last_had_format.load(Ordering::SeqCst));
    }

    #[test]
    fn accumulates_openai_structured_stream_content_and_usage() {
        let mut result = StructuredStreamResult::default();
        let mut snapshots = Vec::new();
        let mut capture = |content: &str| snapshots.push(content.to_owned());

        result
            .apply_event(
                r#"{"id":"chat-1","model":"model-1","choices":[{"delta":{"content":"{\"message\":\"こん"},"finish_reason":null}]}"#,
                false,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"choices":[{"delta":{"content":"にちは\"}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}"#,
                false,
                &mut capture,
            )
            .unwrap();

        assert_eq!(
            snapshots,
            [r#"{"message":"こん"#, r#"{"message":"こんにちは"}"#]
        );
        let response = result.into_response();
        assert_eq!(
            extract_message_text(&response),
            r#"{"message":"こんにちは"}"#
        );
        assert_eq!(response["usage"]["total_tokens"], 14);
    }

    #[test]
    fn records_stream_timings_and_provider_timings() {
        let mut result = StructuredStreamResult {
            started_at: Some(Instant::now()),
            ..Default::default()
        };
        let mut capture = |_: &str| {};

        result
            .apply_event(
                r#"{"choices":[{"delta":{"content":"{\"message\":\"こん"}}]}"#,
                false,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"choices":[{"delta":{"content":"にちは\"}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14},"timings":{"prompt_n":10,"prompt_per_second":100.0,"predicted_n":4,"predicted_per_second":50.0}}"#,
                false,
                &mut capture,
            )
            .unwrap();

        let response = result.into_response();

        assert_eq!(response["kataruTimings"]["chunks"], 2);
        assert!(response["kataruTimings"]["firstTokenMs"].as_u64().is_some());
        assert!(response["kataruTimings"]["decodeMs"].as_u64().is_some());
        // llama.cpp の実測値はそのまま後段へ渡す。
        assert_eq!(response["timings"]["predicted_per_second"], 50.0);
    }

    #[test]
    fn accumulates_anthropic_structured_stream_content_and_usage() {
        let mut result = StructuredStreamResult::default();
        let mut snapshots = Vec::new();
        let mut capture = |content: &str| snapshots.push(content.to_owned());

        result
            .apply_event(
                r#"{"type":"message_start","message":{"id":"msg-1","model":"claude","usage":{"input_tokens":8}}}"#,
                true,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"{\"message\":\"やあ\"}"}}"#,
                true,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}"#,
                true,
                &mut capture,
            )
            .unwrap();

        assert_eq!(snapshots, [r#"{"message":"やあ"}"#]);
        let response = result.into_response();
        assert_eq!(response["usage"]["prompt_tokens"], 8);
        assert_eq!(response["usage"]["completion_tokens"], 3);
        assert_eq!(response["choices"][0]["finish_reason"], "stop");
    }

    #[test]
    fn accumulates_openai_stream_reasoning_into_the_message() {
        let mut result = StructuredStreamResult::default();
        let mut capture = |_: &str| {};

        result
            .apply_event(
                r#"{"choices":[{"delta":{"reasoning":"考え"},"finish_reason":null}]}"#,
                false,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"choices":[{"delta":{"reasoning":"中"},"finish_reason":null}]}"#,
                false,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"choices":[{"delta":{"content":"{\"message\":\"hi\"}"},"finish_reason":"stop"}]}"#,
                false,
                &mut capture,
            )
            .unwrap();

        let response = result.into_response();
        assert_eq!(
            extract_message_reasoning(&response),
            Some("考え中".to_owned())
        );
        assert_eq!(extract_message_text(&response), r#"{"message":"hi"}"#);
    }

    #[test]
    fn accumulates_reasoning_details_and_reasoning_content() {
        let mut result = StructuredStreamResult::default();
        let mut capture = |_: &str| {};

        result
            .apply_event(
                r#"{"choices":[{"delta":{"reasoning_content":"深い"},"finish_reason":null}]}"#,
                false,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"思考"}]},"finish_reason":null}]}"#,
                false,
                &mut capture,
            )
            .unwrap();

        let response = result.into_response();
        assert_eq!(
            extract_message_reasoning(&response),
            Some("深い思考".to_owned())
        );
    }

    #[test]
    fn accumulates_anthropic_thinking_blocks() {
        let mut result = StructuredStreamResult::default();
        let mut capture = |_: &str| {};

        result
            .apply_event(
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
                true,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"考え中"}}"#,
                true,
                &mut capture,
            )
            .unwrap();
        result
            .apply_event(
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"{\"message\":\"hi\"}"}}"#,
                true,
                &mut capture,
            )
            .unwrap();

        let response = result.into_response();
        assert_eq!(
            extract_message_reasoning(&response),
            Some("考え中".to_owned())
        );
    }

    #[test]
    fn extracts_reasoning_from_non_streamed_messages() {
        let with_string = json!({
            "choices": [{"message": {"role": "assistant", "content": "hi", "reasoning": "考えた"}}]
        });
        let with_details = json!({
            "choices": [{"message": {"role": "assistant", "content": "hi",
                "reasoning_details": [
                    {"type": "reasoning.text", "text": "一段目"},
                    {"type": "reasoning.summary", "summary": "要約"},
                    {"type": "reasoning.encrypted", "data": "opaque"}
                ]}}]
        });
        let without = json!({
            "choices": [{"message": {"role": "assistant", "content": "hi"}}]
        });

        assert_eq!(
            extract_message_reasoning(&with_string),
            Some("考えた".to_owned())
        );
        assert_eq!(
            extract_message_reasoning(&with_details),
            Some("一段目\n要約".to_owned())
        );
        assert_eq!(extract_message_reasoning(&without), None);
    }
}
