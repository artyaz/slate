//! OpenAI-compatible HTTP LLM and image client implementing `adk_core::Llm`.
//!
//! Works with any server exposing the OpenAI Chat Completions API
//! (`/chat/completions`): OpenAI, OpenRouter, Ollama, vLLM, LM Studio,
//! LiteLLM, Together, Groq, DeepSeek, etc.
//!
//! Security & hygiene:
//! - API keys are private and redacted from `Debug` and error messages.
//! - Endpoints must be `https://` or an exact loopback `http://` host
//!   (`localhost`, `127.0.0.1`, `[::1]`) with no embedded credentials,
//!   query string, or fragment.
//! - Default offline test suites exercise this client against a local
//!   loopback mock HTTP server (`tokio::net::TcpListener`), requiring zero
//!   external network calls or credentials.

use crate::adk_runner::{ConfiguredProviderConfig, TokenPricing};
use adk_core::{
    AdkError, Content, DataDestination, DataLocality, ErrorCategory, ErrorComponent, FinishReason,
    Llm, LlmRequest, LlmResponse, LlmResponseStream, Part, Result as AdkResult, UsageMetadata,
};
use async_trait::async_trait;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fmt;
use std::time::Duration;

/// Default request timeout for OpenAI-compatible chat completions.
pub const DEFAULT_OPENAI_TIMEOUT_SECS: u64 = 120;
/// Maximum accepted request timeout (15 minutes).
pub const MAX_OPENAI_TIMEOUT_SECS: u64 = 900;

/// Structured JSON response hint sent to OpenAI-compatible servers when a
/// request carries `GenerateContentConfig::response_schema`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenAiJsonMode {
    /// Send `response_format: { "type": "json_object" }` when a response
    /// schema is requested and no tools are active (widely supported across
    /// OpenAI, OpenRouter, Ollama, vLLM, LM Studio, Groq, etc.).
    #[default]
    JsonObject,
    /// Send `response_format: { "type": "json_schema", ... }`.
    JsonSchema,
    /// Do not send `response_format`; rely on prompt instructions & ADK
    /// validation.
    None,
}

/// Configuration for [`OpenAiCompatibleLlm`].
#[derive(Clone)]
pub struct OpenAiCompatibleConfig {
    /// Base URL, e.g. `https://api.openai.com/v1` or `http://127.0.0.1:11434/v1`.
    pub endpoint: String,
    /// Exact model ID string (e.g. `gpt-4.1`, `gpt-4o-mini`, `qwen2.5-coder`).
    pub model: String,
    /// Optional Bearer API key. Private and redacted in `Debug`.
    api_key: Option<String>,
    /// Optional env var name recorded for [`ConfiguredProviderConfig`].
    pub api_key_env: Option<String>,
    /// Request timeout.
    pub timeout: Duration,
    /// Optional default sampling temperature when not overridden by the request.
    pub default_temperature: Option<f32>,
    /// Optional default max_tokens when not overridden by the request.
    pub default_max_tokens: Option<u32>,
    /// JSON response_format mode when a schema is requested.
    pub json_mode: OpenAiJsonMode,
    /// Optional extra HTTP headers (e.g. `HTTP-Referer`, `X-Title`).
    pub extra_headers: Vec<(String, String)>,
    /// Pricing metadata for budget accounting.
    pub pricing: TokenPricing,
    /// Profile ID used when wiring with [`ConfiguredProviderConfig`].
    pub profile_id: String,
}

impl fmt::Debug for OpenAiCompatibleConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleConfig")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("api_key_env", &self.api_key_env)
            .field("timeout", &self.timeout)
            .field("json_mode", &self.json_mode)
            .field("pricing", &self.pricing)
            .field("profile_id", &self.profile_id)
            .finish()
    }
}

/// Configuration / construction error for [`OpenAiCompatibleLlm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenAiConfigError(pub String);

impl fmt::Display for OpenAiConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for OpenAiConfigError {}

impl OpenAiCompatibleConfig {
    /// Build a new OpenAI-compatible configuration for `endpoint` and `model`.
    pub fn new(endpoint: impl Into<String>, model: impl Into<String>) -> Self {
        let model = model.into();
        let profile_id = format!("openai-compatible:{model}");
        Self {
            endpoint: endpoint.into().trim_end_matches('/').to_string(),
            model,
            api_key: None,
            api_key_env: None,
            timeout: Duration::from_secs(DEFAULT_OPENAI_TIMEOUT_SECS),
            default_temperature: None,
            default_max_tokens: None,
            json_mode: OpenAiJsonMode::JsonObject,
            extra_headers: Vec::new(),
            pricing: TokenPricing::free_offline(),
            profile_id,
        }
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if !key.trim().is_empty() {
            self.api_key = Some(key);
        }
        self
    }

    pub fn with_api_key_env(mut self, env_name: impl Into<String>) -> Self {
        self.api_key_env = Some(env_name.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.default_temperature = Some(temperature);
        self
    }

    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.default_max_tokens = Some(max_tokens);
        self
    }

    pub fn with_json_mode(mut self, mode: OpenAiJsonMode) -> Self {
        self.json_mode = mode;
        self
    }

    pub fn with_pricing(mut self, pricing: TokenPricing) -> Self {
        self.pricing = pricing;
        self
    }

    pub fn with_profile_id(mut self, profile_id: impl Into<String>) -> Self {
        self.profile_id = profile_id.into();
        self
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    /// True if an API key is present (value is never exposed).
    pub fn has_api_key(&self) -> bool {
        self.api_key.is_some()
    }

    /// Produce the matching credential-free [`ConfiguredProviderConfig`] for
    /// [`crate::AdkRoleRunner`].
    pub fn to_provider_config(&self) -> ConfiguredProviderConfig {
        let mut cfg = ConfiguredProviderConfig::new(
            self.profile_id.clone(),
            "openai-compatible",
            self.model.clone(),
        )
        .with_endpoint(self.endpoint.clone())
        .with_pricing(self.pricing);
        if let Some(env_name) = &self.api_key_env {
            cfg = cfg.with_api_key_env(env_name.clone());
        }
        cfg
    }

    /// Validate endpoint hygiene, model name, and timeout bounds.
    pub fn validate(&self) -> Result<(), OpenAiConfigError> {
        if self.model.trim().is_empty() {
            return Err(OpenAiConfigError("model must not be empty".to_string()));
        }
        if self.timeout.is_zero() || self.timeout.as_secs() > MAX_OPENAI_TIMEOUT_SECS {
            return Err(OpenAiConfigError(format!(
                "timeout {}s must be in 1..={MAX_OPENAI_TIMEOUT_SECS}",
                self.timeout.as_secs()
            )));
        }
        let provider_cfg = self.to_provider_config();
        provider_cfg
            .validate()
            .map_err(|e| OpenAiConfigError(format!("invalid provider config: {e}")))?;
        Ok(())
    }

    fn chat_completions_url(&self) -> String {
        let base = self.endpoint.trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }

    fn images_generations_url(&self) -> String {
        let base = self.endpoint.trim_end_matches('/');
        if base.ends_with("/images/generations") {
            base.to_string()
        } else {
            format!("{base}/images/generations")
        }
    }
}

/// Real OpenAI-compatible [`adk_core::Llm`] implementation using `reqwest`.
#[derive(Clone)]
pub struct OpenAiCompatibleLlm {
    config: OpenAiCompatibleConfig,
    client: reqwest::Client,
}

impl fmt::Debug for OpenAiCompatibleLlm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleLlm")
            .field("config", &self.config)
            .finish()
    }
}

impl OpenAiCompatibleLlm {
    /// Construct a validated OpenAI-compatible LLM client.
    pub fn new(config: OpenAiCompatibleConfig) -> Result<Self, OpenAiConfigError> {
        config.validate()?;
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|e| OpenAiConfigError(format!("HTTP client build failed: {e}")))?;
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &OpenAiCompatibleConfig {
        &self.config
    }

    /// Generate an image via `<endpoint>/images/generations` (OpenAI-compatible
    /// image API) returning raw PNG bytes decoded from `b64_json`.
    pub async fn generate_image_png(
        &self,
        image_model: &str,
        prompt: &str,
        size: &str,
    ) -> Result<Vec<u8>, AdkError> {
        let url = self.config.images_generations_url();
        let body = json!({
            "model": image_model,
            "prompt": prompt,
            "size": size,
            "response_format": "b64_json",
            "n": 1
        });
        let mut req = self.client.post(&url).json(&body);
        if let Some(key) = &self.config.api_key {
            req = req.bearer_auth(key);
        }
        for (k, v) in &self.config.extra_headers {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| {
            AdkError::new(
                ErrorComponent::Model,
                if e.is_timeout() {
                    ErrorCategory::Timeout
                } else {
                    ErrorCategory::Unavailable
                },
                "openai.image.transport",
                format!("image generation request failed: {e}"),
            )
        })?;
        let status = resp.status();
        let raw = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(map_http_status_error(status.as_u16(), &raw));
        }
        let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
            AdkError::new(
                ErrorComponent::Model,
                ErrorCategory::Internal,
                "openai.image.decode",
                format!("invalid image response JSON: {e}"),
            )
        })?;
        let b64 = parsed["data"][0]["b64_json"].as_str().ok_or_else(|| {
            AdkError::new(
                ErrorComponent::Model,
                ErrorCategory::Internal,
                "openai.image.missing_b64",
                "image response missing data[0].b64_json",
            )
        })?;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| {
                AdkError::new(
                    ErrorComponent::Model,
                    ErrorCategory::Internal,
                    "openai.image.base64",
                    format!("invalid base64 image payload: {e}"),
                )
            })
    }

    fn build_request_body(&self, req: &LlmRequest) -> Value {
        let mut messages: Vec<Value> = Vec::new();
        for content in &req.contents {
            convert_content_to_openai_messages(content, &mut messages);
        }

        let model = if req.model.trim().is_empty() {
            self.config.model.as_str()
        } else {
            req.model.as_str()
        };

        let mut body = json!({
            "model": model,
            "messages": messages,
            "stream": false
        });

        let mut tools_arr = Vec::new();
        for (name, decl) in req.tools.iter() {
            let description = decl
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let parameters = decl
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            tools_arr.push(json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": description,
                    "parameters": parameters
                }
            }));
        }
        let has_tools = !tools_arr.is_empty();
        if has_tools {
            body["tools"] = Value::Array(tools_arr);
            body["tool_choice"] = json!("auto");
        }

        let temperature = req
            .config
            .as_ref()
            .and_then(|c| c.temperature)
            .or(self.config.default_temperature);
        if let Some(t) = temperature {
            body["temperature"] = json!(t);
        }

        let max_tokens = req
            .config
            .as_ref()
            .and_then(|c| c.max_output_tokens)
            .and_then(|m| u32::try_from(m).ok())
            .or(self.config.default_max_tokens);
        if let Some(m) = max_tokens {
            body["max_tokens"] = json!(m);
        }

        if let Some(cfg) = &req.config {
            if let Some(top_p) = cfg.top_p {
                body["top_p"] = json!(top_p);
            }
            if !cfg.stop_sequences.is_empty() {
                body["stop"] = json!(cfg.stop_sequences);
            }
            if let Some(seed) = cfg.seed {
                body["seed"] = json!(seed);
            }
            if let Some(effort) = cfg.effort {
                body["reasoning_effort"] = json!(effort.as_str());
            }
            if let Some(schema) = &cfg.response_schema {
                if !has_tools {
                    match self.config.json_mode {
                        OpenAiJsonMode::JsonObject => {
                            body["response_format"] = json!({"type": "json_object"});
                        }
                        OpenAiJsonMode::JsonSchema => {
                            body["response_format"] = json!({
                                "type": "json_schema",
                                "json_schema": {
                                    "name": "slate_response",
                                    "schema": schema
                                }
                            });
                        }
                        OpenAiJsonMode::None => {}
                    }
                }
            }
        }
        body
    }
}

fn convert_content_to_openai_messages(content: &Content, out: &mut Vec<Value>) {
    let role = match content.role.as_str() {
        "model" | "assistant" => "assistant",
        "system" | "developer" => "system",
        "function" | "tool" => "tool",
        _ => "user",
    };

    // Separate tool responses cleanly into OpenAI `role: "tool"` messages.
    let has_tool_responses = content
        .parts
        .iter()
        .any(|p| matches!(p, Part::FunctionResponse { .. }));
    if has_tool_responses {
        for part in &content.parts {
            if let Part::FunctionResponse {
                function_response,
                id,
                ..
            } = part
            {
                let content_str = serde_json::to_string(&function_response.response)
                    .unwrap_or_else(|_| "{}".to_string());
                let mut msg = json!({
                    "role": "tool",
                    "name": function_response.name,
                    "content": content_str
                });
                if let Some(call_id) = id {
                    msg["tool_call_id"] = json!(call_id);
                } else {
                    msg["tool_call_id"] = json!(format!("call_{}", function_response.name));
                }
                out.push(msg);
            }
        }
        return;
    }

    let mut text_parts: Vec<String> = Vec::new();
    let mut multimodal_parts: Vec<Value> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut has_binary = false;

    for (idx, part) in content.parts.iter().enumerate() {
        match part {
            Part::Text { text } => {
                text_parts.push(text.clone());
                multimodal_parts.push(json!({"type": "text", "text": text}));
            }
            Part::InlineData {
                mime_type, data, ..
            } => {
                has_binary = true;
                let b64 = base64::engine::general_purpose::STANDARD.encode(data);
                multimodal_parts.push(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{mime_type};base64,{b64}")}
                }));
            }
            Part::FunctionCall { name, args, id, .. } => {
                let call_id = id.clone().unwrap_or_else(|| format!("call_{name}_{idx}"));
                let args_str = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string());
                tool_calls.push(json!({
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args_str
                    }
                }));
            }
            _ => {}
        }
    }

    let mut msg = json!({"role": role});
    if has_binary && role == "user" {
        msg["content"] = Value::Array(multimodal_parts);
    } else if !text_parts.is_empty() {
        msg["content"] = json!(text_parts.join("\n"));
    } else if !tool_calls.is_empty() {
        msg["content"] = Value::Null;
    } else {
        msg["content"] = json!("");
    }
    if !tool_calls.is_empty() {
        msg["tool_calls"] = Value::Array(tool_calls);
    }
    out.push(msg);
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<ChatUsage>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ChatToolCall>>,
}

#[derive(Debug, Deserialize)]
struct ChatToolCall {
    #[serde(default)]
    id: Option<String>,
    function: ChatToolFunction,
}

#[derive(Debug, Deserialize)]
struct ChatToolFunction {
    name: String,
    #[serde(default)]
    arguments: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct ChatUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

fn map_http_status_error(status: u16, body: &str) -> AdkError {
    let snippet: String = body.chars().take(400).collect();
    match status {
        429 => AdkError::new(
            ErrorComponent::Model,
            ErrorCategory::RateLimited,
            "openai.rate_limited",
            format!("HTTP 429 rate limited: {snippet}"),
        ),
        401 | 403 => AdkError::new(
            ErrorComponent::Auth,
            ErrorCategory::Unauthorized,
            "openai.unauthorized",
            format!("HTTP {status} provider authentication failed (check API key)"),
        ),
        400 | 404 | 422 => AdkError::new(
            ErrorComponent::Model,
            ErrorCategory::InvalidInput,
            "openai.invalid_request",
            format!("HTTP {status} provider rejected request: {snippet}"),
        ),
        _ => AdkError::new(
            ErrorComponent::Model,
            ErrorCategory::Unavailable,
            "openai.upstream_error",
            format!("HTTP {status} upstream provider error: {snippet}"),
        ),
    }
}

#[async_trait]
impl Llm for OpenAiCompatibleLlm {
    fn name(&self) -> &str {
        &self.config.model
    }

    fn data_locality(&self) -> DataLocality {
        DataLocality::of_url(&self.config.endpoint)
    }

    fn data_destinations(&self) -> Vec<DataDestination> {
        vec![DataDestination::of_url(
            "openai-compatible",
            &self.config.endpoint,
        )]
    }

    async fn generate_content(
        &self,
        req: LlmRequest,
        _stream: bool,
    ) -> AdkResult<LlmResponseStream> {
        let url = self.config.chat_completions_url();
        let payload = self.build_request_body(&req);
        let mut http_req = self.client.post(&url).json(&payload);
        if let Some(key) = &self.config.api_key {
            http_req = http_req.bearer_auth(key);
        }
        for (k, v) in &self.config.extra_headers {
            http_req = http_req.header(k, v);
        }

        let response = http_req.send().await.map_err(|e| {
            let category = if e.is_timeout() {
                ErrorCategory::Timeout
            } else {
                ErrorCategory::Unavailable
            };
            AdkError::new(
                ErrorComponent::Model,
                category,
                "openai.transport",
                format!("OpenAI-compatible request failed: {e}"),
            )
        })?;

        let status = response.status();
        let raw_body = response.text().await.map_err(|e| {
            AdkError::new(
                ErrorComponent::Model,
                ErrorCategory::Unavailable,
                "openai.read_body",
                format!("failed reading provider response body: {e}"),
            )
        })?;

        if !status.is_success() {
            return Err(map_http_status_error(status.as_u16(), &raw_body));
        }

        let parsed: ChatCompletionResponse = serde_json::from_str(&raw_body).map_err(|e| {
            AdkError::new(
                ErrorComponent::Model,
                ErrorCategory::Internal,
                "openai.parse_response",
                format!("failed parsing OpenAI-compatible JSON response: {e}"),
            )
        })?;

        let choice = parsed.choices.into_iter().next().ok_or_else(|| {
            AdkError::new(
                ErrorComponent::Model,
                ErrorCategory::Internal,
                "openai.empty_choices",
                "provider returned empty choices array",
            )
        })?;

        let mut parts = Vec::new();
        if let Some(text) = choice.message.content {
            if !text.is_empty() {
                parts.push(Part::Text { text });
            }
        }
        if let Some(tool_calls) = choice.message.tool_calls {
            for call in tool_calls {
                let args: Value =
                    serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| json!({}));
                parts.push(Part::FunctionCall {
                    name: call.function.name,
                    args,
                    id: call.id,
                    thought_signature: None,
                });
            }
        }

        let finish_reason = match choice.finish_reason.as_deref() {
            Some("stop") | Some("tool_calls") => Some(FinishReason::Stop),
            Some("length") => Some(FinishReason::MaxTokens),
            Some("content_filter") => Some(FinishReason::Safety),
            _ => Some(FinishReason::Stop),
        };

        let usage_metadata = parsed.usage.map(|u| UsageMetadata {
            prompt_token_count: i32::try_from(u.prompt_tokens).unwrap_or(i32::MAX),
            candidates_token_count: i32::try_from(u.completion_tokens).unwrap_or(i32::MAX),
            total_token_count: i32::try_from(u.total_tokens).unwrap_or(i32::MAX),
            ..Default::default()
        });

        let llm_response = LlmResponse {
            content: Some(Content {
                role: "model".to_string(),
                parts,
            }),
            usage_metadata,
            finish_reason,
            turn_complete: true,
            ..Default::default()
        };

        Ok(Box::pin(futures::stream::once(
            async move { Ok(llm_response) },
        )))
    }
}
