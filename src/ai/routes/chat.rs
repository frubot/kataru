use axum::{
    Json,
    body::Body,
    extract::State,
    http::{HeaderValue, header},
    response::Response,
};
use serde_json::{Map, Value, json};

use crate::{
    AppState,
    error::{AppError, AppResult},
};

use super::{
    super::{anthropic, api_client::AiApiClient},
    common::{
        ai_api_client_for_selection, copy_if_present, is_reasoning_rejection, reasoning_effort,
        resolve_role_selection, successful_json_response, upstream_error,
    },
};

fn build_chat_body(
    input: &Value,
    api_client: &AiApiClient,
    model: &str,
    use_required_parameters: bool,
    use_response_format: bool,
    should_stream: bool,
    include_reasoning_effort: bool,
) -> AppResult<Value> {
    let input_messages = input
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::BadRequest("messages は配列である必要があります。".to_owned()))?;
    let mut messages = Vec::with_capacity(input_messages.len() + 1);
    if let Some(system_prompt) = input.get("systemPrompt").and_then(Value::as_str)
        && !system_prompt.is_empty()
    {
        messages.push(json!({ "role": "system", "content": system_prompt }));
    }
    messages.extend(input_messages.iter().cloned());

    let requested_response_format = input
        .get("responseFormat")
        .or_else(|| input.get("response_format"));
    let mut body = Map::new();
    body.insert("model".to_owned(), Value::String(model.to_owned()));
    body.insert("messages".to_owned(), Value::Array(messages));
    body.insert("stream".to_owned(), Value::Bool(should_stream));
    copy_if_present(&mut body, input, "maxTokens", "max_tokens");
    copy_if_present(&mut body, input, "temperature", "temperature");
    copy_if_present(&mut body, input, "topP", "top_p");
    copy_if_present(&mut body, input, "frequencyPenalty", "frequency_penalty");
    copy_if_present(&mut body, input, "presencePenalty", "presence_penalty");
    if use_response_format && let Some(response_format) = requested_response_format {
        body.insert("response_format".to_owned(), response_format.clone());
    }
    if api_client.supports_extended_sampling() {
        copy_if_present(&mut body, input, "topK", "top_k");
        copy_if_present(&mut body, input, "minP", "min_p");
        copy_if_present(&mut body, input, "repetitionPenalty", "repetition_penalty");
    }

    let requested_effort = include_reasoning_effort
        .then(|| reasoning_effort(input))
        .flatten();
    if api_client.is_openrouter() {
        if include_reasoning_effort {
            body.insert(
                "reasoning".to_owned(),
                json!({ "effort": requested_effort.unwrap_or("none") }),
            );
        }
        if should_stream {
            body.insert(
                "stream_options".to_owned(),
                json!({ "include_usage": true }),
            );
        }
        if use_response_format && requested_response_format.is_some() && use_required_parameters {
            body.insert("provider".to_owned(), json!({ "require_parameters": true }));
        }
    } else if (api_client.is_openai_compatible() || api_client.is_anthropic())
        && let Some(effort) = requested_effort
    {
        body.insert("reasoning_effort".to_owned(), json!(effort));
    }
    if api_client.is_anthropic() {
        copy_if_present(&mut body, input, "topK", "top_k");
    }
    Ok(Value::Object(body))
}

async fn send_chat_attempt(
    api_client: &AiApiClient,
    input: &Value,
    model: &str,
    use_required_parameters: bool,
    use_response_format: bool,
    should_stream: bool,
    include_reasoning_effort: bool,
) -> AppResult<reqwest::Response> {
    let body = build_chat_body(
        input,
        api_client,
        model,
        use_required_parameters,
        use_response_format,
        should_stream,
        include_reasoning_effort,
    )?;
    api_client.send_json("chat/completions", &body, 120).await
}

pub async fn chat(State(state): State<AppState>, Json(input): Json<Value>) -> AppResult<Response> {
    let selection = resolve_role_selection(&input, "model", "defaultChatModel")?;
    let api_client = ai_api_client_for_selection(&state, &input, &selection)?;
    let should_stream = input.get("stream").and_then(Value::as_bool) != Some(false);
    let has_response_format = input
        .get("responseFormat")
        .or_else(|| input.get("response_format"))
        .is_some_and(|value| !value.is_null());
    let require_parameters = has_response_format
        && input.get("requireParameters").and_then(Value::as_bool) == Some(true);

    let effort_requested = reasoning_effort(&input).is_some();
    let mut upstream = send_chat_attempt(
        &api_client,
        &input,
        &selection.model,
        require_parameters,
        has_response_format,
        should_stream,
        true,
    )
    .await?;

    if !upstream.status().is_success() {
        if api_client.is_openrouter() {
            if has_response_format && require_parameters {
                upstream = send_chat_attempt(
                    &api_client,
                    &input,
                    &selection.model,
                    false,
                    true,
                    should_stream,
                    true,
                )
                .await?;
            }
            if has_response_format && !upstream.status().is_success() {
                upstream = send_chat_attempt(
                    &api_client,
                    &input,
                    &selection.model,
                    false,
                    false,
                    should_stream,
                    true,
                )
                .await?;
            }
        } else {
            if effort_requested && is_reasoning_rejection(upstream.status()) {
                upstream = send_chat_attempt(
                    &api_client,
                    &input,
                    &selection.model,
                    false,
                    has_response_format,
                    should_stream,
                    false,
                )
                .await?;
            }
            let retry_without_format = !upstream.status().is_success()
                && has_response_format
                && (!api_client.is_anthropic()
                    || upstream.status() == axum::http::StatusCode::BAD_REQUEST);
            if retry_without_format {
                upstream = send_chat_attempt(
                    &api_client,
                    &input,
                    &selection.model,
                    false,
                    false,
                    should_stream,
                    effort_requested,
                )
                .await?;
                if !upstream.status().is_success()
                    && effort_requested
                    && is_reasoning_rejection(upstream.status())
                {
                    upstream = send_chat_attempt(
                        &api_client,
                        &input,
                        &selection.model,
                        false,
                        false,
                        should_stream,
                        false,
                    )
                    .await?;
                }
            }
        }
    }

    if !upstream.status().is_success() {
        return Err(upstream_error(upstream).await);
    }
    if !should_stream {
        return successful_json_response(&api_client, upstream).await;
    }

    let body = if api_client.is_anthropic() {
        anthropic::stream_body(upstream)
    } else {
        Body::from_stream(upstream.bytes_stream())
    };
    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    Ok(response)
}
