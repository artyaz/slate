//! ADK-Rust 3.0.0 typed role runner (SLA-46).
//!
//! [`AdkRoleRunner`] implements Slate's [`RoleRunner`] port on top of the
//! pinned modular ADK crates (`adk-core`, `adk-agent`, `adk-runner`,
//! `adk-session`, all `=3.0.0`, selected in SLA-32). The same production
//! role can run through this runner with any configured
//! [`adk_core::Llm`] provider, or fully offline through
//! [`RecordedLlm`], a deterministic scripted provider — the exact same
//! pre-dispatch checks, policy, repair bound, and publication gate apply
//! either way. Unit tests use `RecordedLlm` only: zero network, zero keys.
//!
//! Guarantees, in order, before any artifact is published:
//!
//! 1. `validate_scoped_request_with_store` authorizes the request against
//!    the authoritative run record and artifact grants (fails closed).
//! 2. The run lifecycle is re-verified (`load_run` still `Active`) right
//!    before model dispatch and again right before publication — closing
//!    the deferred SLA-35 TOCTOU lifecycle window.
//! 3. The pinned skill package is resolved by exact pin and validated;
//!    unsupported capabilities (including `publish`) are denied
//!    unconditionally by [`crate::validate_skill_package`].
//! 4. ADK's deny-by-default `DeclarativePolicy` allows only the role's
//!    requested, runner-allowlisted, read-only tools; every other
//!    registered tool is explicitly denied before execution.
//! 5. The request's cooperative [`CancellationToken`] is wired to ADK's
//!    `Runner::interrupt` while the run is in flight.
//! 6. Output must parse as the typed output `O`, satisfy ADK's generated
//!    JSON schema (`output_type`), and pass the caller-supplied Slate-side
//!    validator. There is ONE shared repair budget: ADK's inner
//!    `output_max_retries` is pinned to 0, and every schema or domain
//!    repair happens in the single outer loop capped at
//!    `max_repair_attempts` (default 1, so at most 2 provider calls —
//!    never 3 or 4 from stacked retry layers). Exhausted repair returns a
//!    typed [`RoleRunnerError::SchemaRejected`] with zero artifacts
//!    published. Only then is the validated output published to the
//!    [`ArtifactStore`] under a `(project_id, run_id)` grant and returned
//!    as [`RoleOutcome::Validated`], with cost computed from reported
//!    token usage via the configured [`TokenPricing`] (never silently 0
//!    for a paid provider that consumed tokens).
//!
//! Publication fencing: authoritative workflow publication/checkpoint
//! visibility is fenced by `RunStore`'s `DispatchLease` plus the `Active`
//! lifecycle CAS in `slate-workflow` — an artifact blob written here only
//! becomes visible once the workflow commits its checkpoint under that
//! lease. This runner additionally re-checks cancellation AND `Active`
//! lifecycle both immediately before `artifacts.put(...)` and again
//! immediately after it, before returning `Validated`, so a concurrent
//! cancellation landing during `put` fails closed with
//! [`RoleRunnerError::Cancelled`] instead of reporting success.

use adk_agent::LlmAgentBuilder;
use adk_core::{
    AdkError, Agent, Content, DeclarativePolicy, Llm, LlmRequest, LlmResponse, LlmResponseStream,
    Part, Result as AdkResult, Tool, ToolEffect, UsageMetadata, UserId,
};
use adk_runner::Runner;
use adk_session::{CreateRequest, InMemorySessionService, SessionService};
use async_trait::async_trait;
use futures::StreamExt;
use serde::de::DeserializeOwned;
use slate_domain::*;
use slate_ports::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::policy::enforce_default_deny;
use crate::skill_loader::validate_skill_package;

/// Hard ceiling for repair attempts, however the runner was configured.
/// Repair is always bounded; unlimited retries are impossible by
/// construction (default is exactly 1).
pub const MAX_REPAIR_ATTEMPTS_CAP: usize = 3;
/// Default bounded repair budget: one repair, i.e. at most two attempts.
pub const DEFAULT_MAX_REPAIR_ATTEMPTS: usize = 1;

const APP_NAME: &str = "slate-agents";
const USER_ID: &str = "slate-role-runner";
const DENY_REASON_PREFIX: &str = "SLATE_POLICY_DENY";

static SESSION_SEQ: AtomicU64 = AtomicU64::new(0);

/// Slate-side domain validator for a typed role output. Returns the
/// violation message on failure; that message is fed back into the bounded
/// repair prompt and, on exhaustion, into the typed failure.
pub type RoleOutputValidator<O> = Arc<dyn Fn(&O) -> Result<(), String> + Send + Sync>;

fn provider_unavailable(retryable: bool, reason: String) -> RoleRunnerError {
    RoleRunnerError::ProviderUnavailable { retryable, reason }
}

fn schema_rejected(violations: Vec<String>) -> RoleRunnerError {
    RoleRunnerError::SchemaRejected {
        violations,
        repairable: false,
    }
}

/// Token pricing for a configured provider: ISO 4217 minor units
/// (e.g. USD cents, via [`MinorUnits`]) per one million tokens. For
/// example `$3.00 / 1M tokens` is `300` minor units per 1M tokens, and
/// `$1.50 / 1M tokens` is `150`. Conversion to a total cost uses exact
/// ceiling integer arithmetic (see [`Self::cost_minor`]), so any
/// non-zero billable token usage at a non-zero combined price costs at
/// least one minor unit and never rounds down to 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenPricing {
    pub input_minor_per_1m_tokens: u64,
    pub output_minor_per_1m_tokens: u64,
}

fn ceil_div(numerator: u128, denominator: u128) -> u128 {
    numerator.div_ceil(denominator)
}

impl TokenPricing {
    /// Explicit free pricing for offline/recorded mode: reported usage
    /// still flows through, but the computed cost is exactly the
    /// configured free rate (0).
    pub fn free_offline() -> Self {
        Self {
            input_minor_per_1m_tokens: 0,
            output_minor_per_1m_tokens: 0,
        }
    }

    pub fn is_free(&self) -> bool {
        self.input_minor_per_1m_tokens == 0 && self.output_minor_per_1m_tokens == 0
    }

    /// Deterministic cost in ISO minor units:
    /// `ceil_div(input_tokens * input_minor_per_1m_tokens +
    ///  output_tokens * output_minor_per_1m_tokens, 1_000_000)`,
    /// computed in `u128` (saturating, with the result saturating at
    /// `u64::MAX`) so the multiplication cannot overflow for any
    /// realistic token counts. The rates are already minor units per
    /// 1M tokens, so no further unit conversion is applied: e.g.
    /// 1,000,000 input tokens at 300 minor units per 1M tokens cost
    /// exactly `300` minor units ($3.00), and 1,500 input tokens at
    /// that rate cost `ceil(450_000 / 1_000_000) = 1` minor unit.
    pub fn cost_minor(&self, input_tokens: u64, output_tokens: u64) -> MinorUnits {
        let numerator = u128::from(input_tokens)
            .saturating_mul(u128::from(self.input_minor_per_1m_tokens))
            .saturating_add(
                u128::from(output_tokens)
                    .saturating_mul(u128::from(self.output_minor_per_1m_tokens)),
            );
        let total = ceil_div(numerator, 1_000_000);
        MinorUnits::new(u64::try_from(total).unwrap_or(u64::MAX))
    }
}

/// One scripted turn for [`RecordedLlm`].
#[derive(Debug, Clone)]
pub enum RecordedTurn {
    /// The model answers with this text (normally a JSON document).
    Text(String),
    /// The model answers with this text and reports token usage.
    TextWithUsage {
        text: String,
        input_tokens: u64,
        output_tokens: u64,
    },
    /// The model asks to call a tool by name with these arguments.
    ToolCall {
        name: String,
        args: serde_json::Value,
    },
}

/// Deterministic offline [`Llm`] provider: replays scripted turns, counts
/// calls, and records request payloads. It never touches the network and
/// needs no credentials, so the exact production role path (builder,
/// policy, runner, session service) runs offline in tests and rehearsals.
/// An exhausted script answers `{}` deterministically, which then fails
/// schema validation loudly on the repair path instead of passing silently.
pub struct RecordedLlm {
    name: String,
    turns: Arc<Mutex<VecDeque<RecordedTurn>>>,
    calls: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl RecordedLlm {
    pub fn new(name: &str, turns: Vec<RecordedTurn>) -> Self {
        Self {
            name: name.to_string(),
            turns: Arc::new(Mutex::new(turns.into())),
            calls: Arc::new(AtomicUsize::new(0)),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Shared call counter, so tests can assert the exact repair bound
    /// (provider calls made) after the runner has consumed the provider.
    pub fn call_counter(&self) -> Arc<AtomicUsize> {
        self.calls.clone()
    }

    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Serialized request payloads the provider received, in order.
    pub fn request_payloads(&self) -> Vec<String> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }

    fn text_response(text: String) -> LlmResponse {
        Self::text_response_with_usage(text, None)
    }

    fn text_response_with_usage(text: String, usage: Option<(u64, u64)>) -> LlmResponse {
        LlmResponse {
            content: Some(Content {
                role: "model".to_string(),
                parts: vec![Part::Text { text }],
            }),
            turn_complete: true,
            usage_metadata: usage.map(|(input_tokens, output_tokens)| UsageMetadata {
                prompt_token_count: i32::try_from(input_tokens).unwrap_or(i32::MAX),
                candidates_token_count: i32::try_from(output_tokens).unwrap_or(i32::MAX),
                total_token_count: i32::try_from(input_tokens + output_tokens).unwrap_or(i32::MAX),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn tool_call_response(name: String, args: serde_json::Value) -> LlmResponse {
        LlmResponse {
            content: Some(Content {
                role: "model".to_string(),
                parts: vec![Part::FunctionCall {
                    name,
                    args,
                    id: Some("recorded-call-1".to_string()),
                    thought_signature: None,
                }],
            }),
            turn_complete: true,
            ..Default::default()
        }
    }
}

#[async_trait]
impl Llm for RecordedLlm {
    fn name(&self) -> &str {
        &self.name
    }

    async fn generate_content(
        &self,
        req: LlmRequest,
        _stream: bool,
    ) -> AdkResult<LlmResponseStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut requests) = self.requests.lock() {
            let mut payload = serde_json::to_string(&req).unwrap_or_default();
            payload.push_str(&format!(" tools={:?}", req.tools));
            requests.push(payload);
        }
        let turn = self
            .turns
            .lock()
            .ok()
            .and_then(|mut turns| turns.pop_front())
            .unwrap_or(RecordedTurn::Text("{}".to_string()));
        let response = match turn {
            RecordedTurn::Text(text) => Self::text_response(text),
            RecordedTurn::TextWithUsage {
                text,
                input_tokens,
                output_tokens,
            } => Self::text_response_with_usage(text, Some((input_tokens, output_tokens))),
            RecordedTurn::ToolCall { name, args } => Self::tool_call_response(name, args),
        };
        Ok(Box::pin(futures::stream::once(async move { Ok(response) })))
    }
}

/// Credential-free configuration for a configured (live) provider.
///
/// The config names a provider/model profile and optionally an
/// OpenAI-compatible endpoint and the *name* of the environment variable
/// holding the credential. The credential value itself is never stored,
/// shown, or sent anywhere by this crate: a real provider is injected as
/// `Arc<dyn Llm>` by the wiring layer, and this config only proves — before
/// any dispatch — that the injected provider matches the request's
/// `ModelProfile`, that the endpoint carries no embedded credentials or
/// query string, and that the named credential variable is set when one is
/// configured. Default unit tests never construct a live provider.
#[derive(Clone, PartialEq, Eq)]
pub struct ConfiguredProviderConfig {
    pub profile_id: String,
    pub provider: String,
    pub model: String,
    /// Optional OpenAI-compatible base endpoint (for example
    /// `https://api.example.com/v1`). Plaintext `http://` is accepted
    /// only for an authority whose parsed host is exactly `localhost`,
    /// `127.0.0.1`, or `[::1]` (optional valid port) — lookalike hosts
    /// such as `localhost.attacker.example` are rejected.
    pub endpoint: Option<String>,
    /// Name (never value) of the env var holding the provider credential.
    pub api_key_env: Option<String>,
    /// Explicit token pricing. Required: a billable provider without
    /// pricing fails closed in [`Self::validate`]; offline/recorded runs
    /// configure [`TokenPricing::free_offline()`] explicitly so a reported
    /// cost of 0 is a declared fact, never a silent default.
    pub pricing: Option<TokenPricing>,
}

impl ConfiguredProviderConfig {
    pub fn new(
        profile_id: impl Into<String>,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            profile_id: profile_id.into(),
            provider: provider.into(),
            model: model.into(),
            endpoint: None,
            api_key_env: None,
            pricing: None,
        }
    }

    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    pub fn with_api_key_env(mut self, env_name: impl Into<String>) -> Self {
        self.api_key_env = Some(env_name.into());
        self
    }

    pub fn with_pricing(mut self, pricing: TokenPricing) -> Self {
        self.pricing = Some(pricing);
        self
    }

    /// True when a configured credential env var is present in the
    /// environment. The value is never read into any output.
    pub fn credential_configured(&self) -> bool {
        match &self.api_key_env {
            Some(name) => std::env::var_os(name).is_some(),
            None => false,
        }
    }

    fn validate_endpoint(endpoint: &str) -> Result<(), RoleRunnerError> {
        let denied = |reason: &str| RoleRunnerError::Denied {
            tool: None,
            reason: reason.to_string(),
        };
        // Reject control chars, whitespace, query, and fragment anywhere:
        // userinfo/query data can carry secrets into config and logs.
        if endpoint.is_empty()
            || endpoint
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || endpoint.contains('?')
            || endpoint.contains('#')
        {
            return Err(denied(
                "provider endpoint must not be empty or contain whitespace, control \
                 characters, a query string, or a fragment",
            ));
        }
        let (is_https, rest) = if let Some(rest) = endpoint.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = endpoint.strip_prefix("http://") {
            (false, rest)
        } else {
            return Err(denied("provider endpoint must be https (or loopback http)"));
        };
        // Authority runs to the first path delimiter.
        let authority = rest.split('/').next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err(denied(
                "provider endpoint must have a host and no embedded credentials",
            ));
        }
        // Parse host and optional port structurally (never by prefix):
        // bracketed IPv6 keeps its brackets; anything else may carry at
        // most one `:port` suffix with a valid u16 port in 1..=65535.
        let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
            let close = after_open
                .find(']')
                .ok_or_else(|| denied("provider endpoint has a malformed IPv6 host"))?;
            let inner = &after_open[..close];
            let tail = &after_open[close + 1..];
            let host = format!("[{inner}]");
            let port = if tail.is_empty() {
                None
            } else if let Some(p) = tail.strip_prefix(':') {
                Some(p)
            } else {
                return Err(denied("provider endpoint has a malformed authority"));
            };
            (host, port)
        } else if let Some((host, port)) = authority.rsplit_once(':') {
            if host.contains(':') {
                return Err(denied(
                    "provider endpoint IPv6 hosts must be bracketed, e.g. [::1]",
                ));
            }
            (host.to_string(), Some(port))
        } else {
            (authority.to_string(), None)
        };
        if host.is_empty() {
            return Err(denied("provider endpoint must have a host"));
        }
        if let Some(port) = port {
            let valid = !port.is_empty()
                && port.chars().all(|c| c.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|p| p >= 1);
            if !valid {
                return Err(denied(
                    "provider endpoint port must be a number in 1..=65535",
                ));
            }
        }
        if !is_https {
            let loopback =
                host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]";
            if !loopback {
                return Err(denied(
                    "plaintext provider endpoint is only allowed for an exact \
                     loopback host (localhost, 127.0.0.1, or [::1])",
                ));
            }
        }
        Ok(())
    }

    /// Validate the config on its own (wiring-time check).
    pub fn validate(&self) -> Result<(), RoleRunnerError> {
        if self.profile_id.trim().is_empty()
            || self.provider.trim().is_empty()
            || self.model.trim().is_empty()
        {
            return Err(RoleRunnerError::Denied {
                tool: None,
                reason: "provider config needs a profile_id, provider, and model".to_string(),
            });
        }
        if let Some(endpoint) = &self.endpoint {
            Self::validate_endpoint(endpoint)?;
        }
        // Fail closed without explicit pricing: a configured provider
        // must declare its token rates, or explicitly declare free
        // offline pricing, so reported cost is never a silent default 0.
        if self.pricing.is_none() {
            return Err(RoleRunnerError::Denied {
                tool: None,
                reason: "provider config requires explicit TokenPricing \
                         (use TokenPricing::free_offline() for offline/recorded runs)"
                    .to_string(),
            });
        }
        if let Some(env_name) = &self.api_key_env {
            // Env var *names* are conventional identifiers; rejecting odd
            // names keeps a pasted secret value out of this field.
            let valid = !env_name.is_empty()
                && env_name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if !valid {
                return Err(RoleRunnerError::Denied {
                    tool: None,
                    reason:
                        "api_key_env must be an environment variable NAME (uppercase, digits, underscores)"
                            .to_string(),
                });
            }
        }
        Ok(())
    }

    /// Validate against the request's model profile: the configured
    /// provider must be exactly the profile the role asked for.
    pub fn validate_against(&self, profile: &ModelProfile) -> Result<(), RoleRunnerError> {
        self.validate()?;
        if self.profile_id != profile.profile_id
            || self.provider != profile.provider
            || self.model != profile.model
        {
            return Err(RoleRunnerError::Denied {
                tool: None,
                reason: format!(
                    "provider config (profile={}, provider={}, model={}) does not match \
                     request model profile (profile={}, provider={}, model={})",
                    self.profile_id,
                    self.provider,
                    self.model,
                    profile.profile_id,
                    profile.provider,
                    profile.model
                ),
            });
        }
        Ok(())
    }
}

/// Render an endpoint safe for `Debug`: scheme + authority only (no
/// path, query, or fragment), with any userinfo in the authority
/// replaced by `<redacted>`. Applies even before `validate()` runs, so
/// a hand-built config carrying credentials can never leak them through
/// formatting.
fn redact_endpoint_for_debug(endpoint: &str) -> String {
    let cut = endpoint.find(['?', '#']).unwrap_or(endpoint.len());
    let bare = &endpoint[..cut];
    let Some((scheme, rest)) = bare.split_once("://") else {
        // No scheme: redact anything before an `@` rather than print it.
        return match bare.rsplit_once('@') {
            Some((_, host)) if !host.contains('/') => format!("<redacted>@{host}"),
            _ => bare.to_string(),
        };
    };
    let authority = rest.split('/').next().unwrap_or("");
    let safe_authority = match authority.rsplit_once('@') {
        Some((_, host)) => format!("<redacted>@{host}"),
        None => authority.to_string(),
    };
    format!("{scheme}://{safe_authority}")
}

impl std::fmt::Debug for ConfiguredProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print endpoint userinfo, query, or fragment, nor any
        // credential value: only the env var name (not secret) and a
        // redacted scheme+host endpoint.
        let endpoint = self.endpoint.as_deref().map(redact_endpoint_for_debug);
        f.debug_struct("ConfiguredProviderConfig")
            .field("profile_id", &self.profile_id)
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("endpoint", &endpoint)
            .field("api_key_env", &self.api_key_env)
            .field("pricing", &self.pricing)
            .finish()
    }
}

fn role_agent_name(role: RoleKind) -> &'static str {
    match role {
        RoleKind::PitchWriter => "slate-pitch-writer",
        RoleKind::Critic => "slate-critic",
        RoleKind::Director => "slate-director",
        RoleKind::ChunkWriter => "slate-chunk-writer",
        RoleKind::ArtDepartment => "slate-art-department",
        RoleKind::PreviewCritic => "slate-preview-critic",
    }
}

fn map_skill_error(error: SkillRegistryError) -> RoleRunnerError {
    match error {
        SkillRegistryError::CapabilityDenied { capability } => RoleRunnerError::Denied {
            tool: None,
            reason: format!("{DENY_REASON_PREFIX}: skill capability denied: {capability}"),
        },
        other => RoleRunnerError::Denied {
            tool: None,
            reason: format!("pinned skill could not be used: {other}"),
        },
    }
}

fn map_adk_error(error: AdkError) -> RoleRunnerError {
    let message = error.to_string();
    let lower = message.to_lowercase();
    if lower.contains("output schema validation failed") || error.code.contains("schema") {
        schema_rejected(vec![message])
    } else if lower.contains("429") || lower.contains("rate") || error.code.contains("rate") {
        RoleRunnerError::RateLimited {
            retry_after_hint: None,
        }
    } else if lower.contains("cancel") {
        RoleRunnerError::Cancelled
    } else if lower.contains("slate_policy_deny") {
        RoleRunnerError::Denied {
            tool: None,
            reason: message,
        }
    } else {
        provider_unavailable(true, message)
    }
}

async fn wait_until_cancelled(token: CancellationToken) {
    loop {
        if token.is_cancelled() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

struct AdkRunOutcome {
    final_text: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
}

/// A failed ADK attempt plus the billable token usage reported by the
/// provider before the failure. Usage is carried alongside the error so
/// a `SchemaRejected` attempt's tokens still count toward the run's
/// cumulative usage and cost when the repair loop continues.
struct AdkRunFailure {
    error: RoleRunnerError,
    input_tokens: u64,
    output_tokens: u64,
}

impl AdkRunFailure {
    fn new(error: RoleRunnerError, input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            error,
            input_tokens,
            output_tokens,
        }
    }
}

/// Production [`RoleRunner`] backed by ADK-Rust 3.0.0 (`LlmAgentBuilder` +
/// `Runner` + `InMemorySessionService` + `DeclarativePolicy`).
///
/// Generic over the run store, artifact store, skill registry, and the
/// typed output `O`. The same runner type serves live providers
/// (`Arc<dyn Llm>` from a configured provider) and offline work
/// ([`RecordedLlm`]); the callable surface for callers stays the port.
///
/// Publication fencing: authoritative workflow publication/checkpoint
/// visibility is fenced by `RunStore`'s `DispatchLease` plus the `Active`
/// lifecycle CAS in `slate-workflow` — a blob written here becomes
/// visible only when the workflow commits under that lease. This runner
/// additionally re-checks cancellation and `Active` lifecycle right
/// before `artifacts.put(...)` and again right after it, so a concurrent
/// cancellation during `put` fails closed instead of returning
/// `Validated` (no separate publish mutex is needed given the lease/CAS
/// fence plus the post-put re-check).
pub struct AdkRoleRunner<S, A, R, O>
where
    S: RunStore,
    A: ArtifactStore,
    R: SkillRegistry,
    O: Send + Sync + std::fmt::Debug + Clone,
{
    store: S,
    artifacts: A,
    skills: R,
    llm: Arc<dyn Llm>,
    validator: Option<RoleOutputValidator<O>>,
    tools: Vec<Arc<dyn Tool>>,
    allowed_tools: Vec<String>,
    allowed_capabilities: Vec<String>,
    max_repair_attempts: usize,
    provider_config: Option<ConfiguredProviderConfig>,
}

impl<S, A, R, O> std::fmt::Debug for AdkRoleRunner<S, A, R, O>
where
    S: RunStore,
    A: ArtifactStore,
    R: SkillRegistry,
    O: Send + Sync + std::fmt::Debug + Clone,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdkRoleRunner")
            .field("model", &self.llm.name())
            .field(
                "tools",
                &self
                    .tools
                    .iter()
                    .map(|t| t.name().to_string())
                    .collect::<Vec<_>>(),
            )
            .field("allowed_tools", &self.allowed_tools)
            .field("max_repair_attempts", &self.max_repair_attempts)
            .field("provider_config", &self.provider_config)
            .finish_non_exhaustive()
    }
}

impl<S, A, R, O> AdkRoleRunner<S, A, R, O>
where
    S: RunStore,
    A: ArtifactStore,
    R: SkillRegistry,
    O: Send
        + Sync
        + std::fmt::Debug
        + Clone
        + serde::Serialize
        + DeserializeOwned
        + schemars::JsonSchema,
{
    pub fn new(store: S, artifacts: A, skills: R, llm: Arc<dyn Llm>) -> Self {
        Self {
            store,
            artifacts,
            skills,
            llm,
            validator: None,
            tools: Vec::new(),
            allowed_tools: Vec::new(),
            allowed_capabilities: crate::skill_loader::SUPPORTED_CAPABILITIES
                .iter()
                .map(|c| c.to_string())
                .collect(),
            max_repair_attempts: DEFAULT_MAX_REPAIR_ATTEMPTS,
            provider_config: None,
        }
    }

    /// Slate-side domain validation applied to the parsed output before
    /// anything is published, on top of ADK's JSON-schema enforcement.
    pub fn with_validator<F>(mut self, validator: F) -> Self
    where
        F: Fn(&O) -> Result<(), String> + Send + Sync + 'static,
    {
        self.validator = Some(Arc::new(validator));
        self
    }

    /// Register a tool the model may call. Registration alone grants
    /// nothing: the per-request `DeclarativePolicy` allows a tool only
    /// when it is also in the request's `allowed_tools`, on this runner's
    /// allowlist, and read-only (`ToolEffect::ReadOnly`).
    pub fn with_tool(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.push(tool);
        self
    }

    pub fn with_tools(mut self, tools: Vec<Arc<dyn Tool>>) -> Self {
        self.tools.extend(tools);
        self
    }

    /// Runner-side tool allowlist (default-deny): every tool named in a
    /// request must appear here, or dispatch fails before any model call.
    pub fn with_allowed_tools(mut self, tools: Vec<String>) -> Self {
        self.allowed_tools = tools;
        self
    }

    /// Capabilities the run policy authorizes for skill packages. This can
    /// only narrow the runtime-supported set: unsupported capabilities
    /// (including `publish`) are always denied, even if listed here.
    pub fn with_allowed_capabilities(mut self, capabilities: Vec<String>) -> Self {
        self.allowed_capabilities = capabilities;
        self
    }

    /// Bounded repair budget: how many malformed-output repairs may follow
    /// the first attempt (default [`DEFAULT_MAX_REPAIR_ATTEMPTS`]). The
    /// value is clamped to [`MAX_REPAIR_ATTEMPTS_CAP`] so repair can never
    /// become unlimited, however the runner was configured.
    pub fn with_max_repair_attempts(mut self, attempts: usize) -> Self {
        self.max_repair_attempts = attempts.min(MAX_REPAIR_ATTEMPTS_CAP);
        self
    }

    /// Attach credential-free provider configuration, validated against
    /// each request's `ModelProfile` before dispatch. The injected
    /// `Arc<dyn Llm>` remains the actual provider; this config proves the
    /// deployment matches what the role asked for, without secrets.
    pub fn with_provider_config(mut self, config: ConfiguredProviderConfig) -> Self {
        self.provider_config = Some(config);
        self
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn artifacts(&self) -> &A {
        &self.artifacts
    }

    pub fn model_name(&self) -> &str {
        self.llm.name()
    }

    /// Re-verify, from the authoritative store, that the run is still
    /// `Active`. Called right before model dispatch and right before
    /// publishing any artifact, so a lifecycle flipped to `Cancelled`
    /// mid-run (the deferred SLA-35 TOCTOU window) publishes nothing.
    async fn assert_run_active(&self, run_id: &RunId) -> Result<(), RoleRunnerError> {
        match self.store.load_run(run_id).await {
            Ok(record)
                if record.run_id() == run_id && record.lifecycle() == RunLifecycle::Active =>
            {
                Ok(())
            }
            Ok(_) => Err(RoleRunnerError::UnauthorizedContext {
                reason: "run lifecycle is no longer Active (cancelled after dispatch checks); \
                         refusing to dispatch or publish"
                    .to_string(),
            }),
            Err(_) => Err(RoleRunnerError::UnauthorizedContext {
                reason: "authoritative run record could not be reloaded for lifecycle re-check"
                    .to_string(),
            }),
        }
    }

    fn build_policy(&self, request: &RoleRequest) -> DeclarativePolicy {
        let mut builder = DeclarativePolicy::builder().name("slate-adk-read-only");
        for tool in &self.tools {
            let name = tool.name().to_string();
            let permitted = request.allowed_tools.tools.contains(&name)
                && self.allowed_tools.contains(&name)
                && tool.effect() == ToolEffect::ReadOnly;
            if permitted {
                builder = builder.allow(name);
            } else {
                builder = builder.deny(
                    name.clone(),
                    format!(
                        "{DENY_REASON_PREFIX}: {name} is not a permitted read-only tool \
                         for this role request"
                    ),
                );
            }
        }
        builder.build()
    }

    fn scoped_instruction(&self, request: &RoleRequest, package: &SkillPackage) -> String {
        let mut pins = String::new();
        for pin in &request.context.allowed_refs {
            pins.push_str(&format!(
                "- {} ({} bytes, {}, stage {})\n",
                pin.hash, pin.size_bytes, pin.media_type, pin.producing_stage
            ));
        }
        format!(
            "{}\n\nYou are the Slate {:?} role for one pinned short. Premise: {}\n\
             Audience: {}\nPermitted pinned references (cite only these):\n{}\
             Return exactly one JSON object matching the output schema. \
             Tool names you may call: {}. Never publish.",
            package.instructions,
            request.role,
            request.context.premise,
            request.context.audience,
            pins,
            request.allowed_tools.tools.join(", ")
        )
    }

    fn user_prompt(&self, request: &RoleRequest, violations: &[String]) -> String {
        let mut prompt = format!(
            "stage={} subject={} input_revision={:?}\n\
             Premise: {}\nAudience: {}\n\
             Write the role output now as one JSON object.",
            request.stage,
            request.subject,
            request.input_revision,
            request.context.premise,
            request.context.audience
        );
        if !violations.is_empty() {
            prompt.push_str(&format!(
                "\nREPAIR: the previous response was rejected: {}. \
                 Return a corrected JSON object matching the schema exactly.",
                violations.join("; ")
            ));
        }
        prompt
    }

    async fn run_adk_once(
        &self,
        runner: &Runner,
        session_id: &str,
        prompt: String,
        token: &CancellationToken,
    ) -> Result<AdkRunOutcome, AdkRunFailure> {
        if token.is_cancelled() {
            return Err(AdkRunFailure::new(RoleRunnerError::Cancelled, 0, 0));
        }
        let user = UserId::try_from(USER_ID).map_err(|e| {
            AdkRunFailure::new(
                provider_unavailable(false, format!("invalid runner user id: {e}")),
                0,
                0,
            )
        })?;
        let session = adk_core::SessionId::try_from(session_id).map_err(|e| {
            AdkRunFailure::new(
                provider_unavailable(false, format!("invalid session id: {e}")),
                0,
                0,
            )
        })?;
        let content = Content {
            role: "user".to_string(),
            parts: vec![Part::Text { text: prompt }],
        };
        let mut stream = runner
            .run(user, session, content)
            .await
            .map_err(|e| AdkRunFailure::new(map_adk_error(e), 0, 0))?;
        let mut outcome = AdkRunOutcome {
            final_text: None,
            input_tokens: 0,
            output_tokens: 0,
        };
        let mut cancel_fut = Box::pin(wait_until_cancelled(token.clone()));
        loop {
            tokio::select! {
                biased;
                _ = &mut cancel_fut => {
                    // Cooperative cancellation: tell ADK to interrupt the
                    // in-flight run (blocked tool/model call included).
                    runner.interrupt(session_id);
                    return Err(AdkRunFailure::new(
                        RoleRunnerError::Cancelled,
                        outcome.input_tokens,
                        outcome.output_tokens,
                    ));
                }
                item = stream.next() => {
                    match item {
                        None => break,
                        Some(Ok(event)) => {
                            if let Some(usage) = &event.llm_response.usage_metadata {
                                outcome.input_tokens += u64::try_from(usage.prompt_token_count).unwrap_or(0);
                                outcome.output_tokens += u64::try_from(usage.candidates_token_count).unwrap_or(0);
                            }
                            if let Some(content) = &event.llm_response.content {
                                let text: String = content.parts.iter().filter_map(|p| match p {
                                    Part::Text { text } => Some(text.as_str()),
                                    _ => None,
                                }).collect();
                                if !text.trim().is_empty() && !event.llm_response.partial {
                                    outcome.final_text = Some(text);
                                }
                            }
                        }
                        Some(Err(error)) => {
                            // Carry the usage accumulated from events
                            // before this failure: a schema rejection
                            // after a billable provider call must not
                            // lose that call's tokens.
                            if token.is_cancelled() {
                                return Err(AdkRunFailure::new(
                                    RoleRunnerError::Cancelled,
                                    outcome.input_tokens,
                                    outcome.output_tokens,
                                ));
                            }
                            return Err(AdkRunFailure::new(
                                map_adk_error(error),
                                outcome.input_tokens,
                                outcome.output_tokens,
                            ));
                        }
                    }
                }
            }
        }
        Ok(outcome)
    }
}

#[allow(async_fn_in_trait)]
impl<S, A, R, O> RoleRunner<O> for AdkRoleRunner<S, A, R, O>
where
    S: RunStore,
    A: ArtifactStore,
    R: SkillRegistry,
    O: Send
        + Sync
        + std::fmt::Debug
        + Clone
        + serde::Serialize
        + DeserializeOwned
        + schemars::JsonSchema,
{
    async fn run_role(&self, request: RoleRequest) -> Result<RoleOutcome<O>, RoleRunnerError> {
        let token = request.cancellation.clone();
        if token.is_cancelled() {
            return Err(RoleRunnerError::Cancelled);
        }
        // 1. Authoritative scoped-context check (loads the run record from
        //    the store itself; verifies Active lifecycle, project/short,
        //    pinned skill, and every artifact grant + blob integrity).
        validate_scoped_request_with_store(&self.store, &self.artifacts, &request).await?;
        if token.is_cancelled() {
            return Err(RoleRunnerError::Cancelled);
        }
        // 2. Default-deny tool gate before any skill/model work.
        enforce_default_deny(&self.allowed_tools, &request.allowed_tools)?;
        // 3. Configured-provider gate: profile match, endpoint hygiene,
        //    and (when configured) a present credential env var — the
        //    value is never read into an output.
        if let Some(config) = &self.provider_config {
            config.validate_against(&request.model_profile)?;
            if config.api_key_env.is_some() && !config.credential_configured() {
                return Err(provider_unavailable(
                    false,
                    "configured provider credential env var is not set".to_string(),
                ));
            }
        }
        // 3b. Bind the injected provider to the configured model: the
        //     `Arc<dyn Llm>` handed to the ADK builder must actually be
        //     the model the profile/config names. `validate_against`
        //     already ties `config.model` to `request.model_profile.model`
        //     when a config is present, so checking the configured model
        //     (falling back to the request profile model without one)
        //     fails closed before any dispatch if a mismatched `Llm`
        //     would otherwise execute — and be priced — under another
        //     model's name.
        let expected_model = self
            .provider_config
            .as_ref()
            .map(|config| config.model.as_str())
            .unwrap_or(request.model_profile.model.as_str());
        if self.llm.name() != expected_model {
            return Err(RoleRunnerError::Denied {
                tool: None,
                reason: format!(
                    "injected Llm model {:?} does not match configured model {:?} \
                     (request profile model {:?}); refusing to dispatch under a mismatched \
                     model profile",
                    self.llm.name(),
                    expected_model,
                    request.model_profile.model
                ),
            });
        }
        // 4. Pinned skill: exact-pin resolve + contract/capability
        //    validation. `publish` (and any unsupported capability) is
        //    denied unconditionally inside validate_skill_package.
        let package = self
            .skills
            .resolve(&request.skill)
            .await
            .map_err(map_skill_error)?;
        validate_skill_package(&package, &self.allowed_capabilities).map_err(map_skill_error)?;
        if token.is_cancelled() {
            return Err(RoleRunnerError::Cancelled);
        }

        // 5. Build the ADK agent/runner/session for this request. ONE
        //    shared repair budget: ADK's inner `output_max_retries` is
        //    pinned to 0 (its schema check still runs, but a schema
        //    failure surfaces immediately as a typed error), and ALL
        //    schema + domain repair happens in the single outer loop
        //    below capped at `max_repair_attempts`. With
        //    `max_repair_attempts = 1` that is at most 1 repair call
        //    (2 provider invocations total) — never 3 or 4 from stacked
        //    retry layers.
        let policy = self.build_policy(&request);
        let mut builder = LlmAgentBuilder::new(role_agent_name(request.role))
            .description("Slate typed production role (ADK-Rust 3.0.0).")
            .instruction(self.scoped_instruction(&request, &package))
            .model(self.llm.clone())
            .output_type::<O>()
            .output_max_retries(0)
            .output_key("output")
            .max_iterations(8);
        for tool in &self.tools {
            builder = builder.tool(tool.clone());
        }
        let agent = builder
            .build()
            .map_err(|e| provider_unavailable(false, format!("ADK agent build failed: {e}")))?;
        let sessions = Arc::new(InMemorySessionService::new());
        let session_id = format!(
            "slate-{}-{}",
            request.request_key,
            SESSION_SEQ.fetch_add(1, Ordering::SeqCst)
        );
        sessions
            .create(CreateRequest {
                app_name: APP_NAME.to_string(),
                user_id: USER_ID.to_string(),
                session_id: Some(session_id.clone()),
                state: Default::default(),
            })
            .await
            .map_err(|e| provider_unavailable(false, format!("ADK session create failed: {e}")))?;
        let runner = Runner::builder()
            .app_name(APP_NAME)
            .agent(Arc::new(agent) as Arc<dyn Agent>)
            .session_service(sessions)
            .tool_policy(Arc::new(policy))
            .build()
            .map_err(|e| provider_unavailable(false, format!("ADK runner build failed: {e}")))?;

        let mut total_input_tokens: u64 = 0;
        let mut total_output_tokens: u64 = 0;
        let mut last_violations: Vec<String> = Vec::new();

        // The single shared repair budget loop: attempt 0 is the first
        // dispatch; each further iteration is one repair, capped at
        // `max_repair_attempts` TOTAL across schema and domain failures
        // alike. ADK schema failures (inner retries pinned to 0) surface
        // from run_adk_once as SchemaRejected and are converted into
        // outer-loop violations here — they consume the same budget, so
        // `max_repair_attempts = 1` means at most 2 provider calls.
        // Nothing is published inside the loop until an output has
        // parsed AND passed Slate validation.
        for attempt in 0..=self.max_repair_attempts {
            if token.is_cancelled() {
                return Err(RoleRunnerError::Cancelled);
            }
            // Pre-dispatch lifecycle re-verification (TOCTOU close).
            self.assert_run_active(&request.run_id).await?;

            let prompt = self.user_prompt(&request, &last_violations);
            let outcome = match self
                .run_adk_once(&runner, &session_id, prompt, &token)
                .await
            {
                Ok(outcome) => outcome,
                Err(AdkRunFailure {
                    error: RoleRunnerError::SchemaRejected { violations, .. },
                    input_tokens: rejected_input_tokens,
                    output_tokens: rejected_output_tokens,
                }) => {
                    // The rejected provider call was still billable:
                    // fold its reported usage into the cumulative
                    // totals BEFORE the repair attempt, so final
                    // `usage` and `cost.amount_minor` include every
                    // call in the repair loop.
                    total_input_tokens = total_input_tokens.saturating_add(rejected_input_tokens);
                    total_output_tokens =
                        total_output_tokens.saturating_add(rejected_output_tokens);
                    last_violations = violations;
                    if attempt < self.max_repair_attempts {
                        continue;
                    }
                    return Err(schema_rejected(last_violations));
                }
                Err(failure) => return Err(failure.error),
            };
            total_input_tokens = total_input_tokens.saturating_add(outcome.input_tokens);
            total_output_tokens = total_output_tokens.saturating_add(outcome.output_tokens);

            let Some(final_text) = outcome.final_text else {
                last_violations = vec!["model returned no text output".to_string()];
                if attempt < self.max_repair_attempts {
                    continue;
                }
                return Err(schema_rejected(last_violations));
            };
            let parsed: Result<O, serde_json::Error> =
                serde_json::from_str(final_text.trim().trim_matches('`').trim());
            let output = match parsed {
                Ok(output) => output,
                Err(error) => {
                    last_violations = vec![format!("output JSON parse failed: {error}")];
                    if attempt < self.max_repair_attempts {
                        continue;
                    }
                    return Err(schema_rejected(last_violations));
                }
            };
            if let Some(validator) = &self.validator {
                if let Err(violation) = validator(&output) {
                    last_violations = vec![violation];
                    if attempt < self.max_repair_attempts {
                        continue;
                    }
                    return Err(schema_rejected(last_violations));
                }
            }

            // Validated. Close the TOCTOU window: re-check cancellation
            // AND Active lifecycle right before publishing. Either
            // failure publishes nothing.
            if token.is_cancelled() {
                return Err(RoleRunnerError::Cancelled);
            }
            self.assert_run_active(&request.run_id).await?;
            if token.is_cancelled() {
                return Err(RoleRunnerError::Cancelled);
            }
            let bytes = serde_json::to_vec(&output).map_err(|e| {
                provider_unavailable(false, format!("validated output serialization failed: {e}"))
            })?;
            let transcript_ref = self
                .artifacts
                .put(PutArtifact {
                    content: bytes,
                    media_type: "application/json".to_string(),
                    grant: NewArtifactGrant {
                        project_id: request.context.project_id.clone(),
                        run_id: Some(request.run_id.clone()),
                        producing_stage: request.stage.clone(),
                    },
                })
                .await
                .map_err(|e| {
                    provider_unavailable(false, format!("artifact publication failed: {e}"))
                })?;
            // Re-check BOTH again right after put, before returning
            // Validated: a concurrent cancellation/lifecycle transition
            // that landed during put must fail closed here rather than
            // report success. (The blob written above only becomes
            // visible to the workflow under its DispatchLease +
            // checkpoint commit in slate-workflow; this runner never
            // reports Validated for a run cancelled mid-publication.)
            if token.is_cancelled() {
                return Err(RoleRunnerError::Cancelled);
            }
            self.assert_run_active(&request.run_id).await?;
            if token.is_cancelled() {
                return Err(RoleRunnerError::Cancelled);
            }
            // Real cost from reported tokens × configured pricing
            // (ceiling arithmetic: paid usage never rounds to 0).
            // Without a provider config this is the offline path, which
            // is free by the same default pricing.
            let pricing = self
                .provider_config
                .as_ref()
                .and_then(|c| c.pricing)
                .unwrap_or_default();
            let amount_minor = pricing.cost_minor(total_input_tokens, total_output_tokens);
            return Ok(RoleOutcome::Validated {
                output,
                usage: RoleUsage {
                    input_tokens: total_input_tokens,
                    output_tokens: total_output_tokens,
                    cost: CostEstimate {
                        amount_minor,
                        currency: request.model_profile.max_cost.currency.clone(),
                    },
                    provider_job_id: None,
                    model_used: self.llm.name().to_string(),
                },
                transcript_ref,
            });
        }
        Err(schema_rejected(last_violations))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::role_runner::OfflineRecordedRoleRunner;
    use crate::skill_loader::{canonicalize_skill_package, InMemorySkillRegistry};
    use adk_core::ToolContext;
    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};
    use std::collections::HashMap;
    use tokio::sync::Notify;

    /// Typed output standing in for the production role output
    /// (same shape discipline as the workflow smoke output: non-empty
    /// title, ordered beats, exact frame count — enforced Slate-side).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    struct TestOutput {
        title: String,
        ordered_beat_ids: Vec<String>,
        frame_count: u32,
    }

    fn valid_output() -> TestOutput {
        TestOutput {
            title: "The Last Drop".to_string(),
            ordered_beat_ids: vec![
                "beat-1".to_string(),
                "beat-2".to_string(),
                "beat-3".to_string(),
            ],
            frame_count: 360,
        }
    }

    fn valid_json() -> String {
        serde_json::to_string(&valid_output()).expect("serializes")
    }

    fn domain_invalid_json() -> String {
        // Schema-valid JSON, Slate-invalid domain output (wrong frames).
        let mut bad = valid_output();
        bad.frame_count = 999;
        serde_json::to_string(&bad).expect("serializes")
    }

    fn validate_test_output(output: &TestOutput) -> Result<(), String> {
        if output.title.trim().is_empty() {
            return Err("title is empty".to_string());
        }
        if output.ordered_beat_ids.is_empty() {
            return Err("ordered_beat_ids is empty".to_string());
        }
        if output.frame_count != 360 {
            return Err(format!("frame_count {} != 360", output.frame_count));
        }
        Ok(())
    }

    #[derive(Clone, Default)]
    struct FakeRunStore {
        record: Arc<Mutex<Option<RunRecord>>>,
        load_count: Arc<AtomicUsize>,
        flip_on_load: Arc<Mutex<usize>>,
    }

    fn with_lifecycle(record: &RunRecord, lifecycle: RunLifecycle) -> RunRecord {
        RunRecord::new(
            record.run_id().clone(),
            record.project_id().clone(),
            record.short_id().clone(),
            record.short_revision(),
            record.pinned_directory_revision(),
            record.revision(),
            record.status(),
            lifecycle,
            record.pinned_skill_refs().to_vec(),
            record.policy_ref().to_string(),
        )
    }

    #[allow(clippy::result_large_err)]
    fn stub<T>(why: &str) -> Result<T, RunStoreError> {
        Err(RunStoreError::StorageFailed {
            reason: why.to_string(),
        })
    }

    #[allow(async_fn_in_trait)]
    impl RunStore for FakeRunStore {
        async fn create_run(&self, _run: NewRun) -> Result<RunRecord, RunStoreError> {
            stub("unused")
        }
        async fn load_run(&self, _run_id: &RunId) -> Result<RunRecord, RunStoreError> {
            let n = self.load_count.fetch_add(1, Ordering::SeqCst) + 1;
            let flip = *self.flip_on_load.lock().unwrap();
            let mut guard = self.record.lock().unwrap();
            let record = guard.clone().ok_or_else(|| RunStoreError::StorageFailed {
                reason: "no record".to_string(),
            })?;
            if flip > 0 && n >= flip {
                let flipped = with_lifecycle(&record, RunLifecycle::Cancelled);
                *guard = Some(flipped.clone());
                return Ok(flipped);
            }
            Ok(record)
        }
        async fn transition_run_lifecycle(
            &self,
            _r: &RunId,
            _e: Revision,
            _n: RunLifecycle,
        ) -> Result<RunRecord, RunStoreError> {
            stub("unused")
        }
        async fn commit_checkpoint(
            &self,
            _c: CheckpointCommit,
        ) -> Result<CommittedCheckpoint, RunStoreError> {
            stub("unused")
        }
        async fn load_checkpoint(
            &self,
            _r: &RunId,
            _s: &StageId,
            _u: &SubjectKey,
        ) -> Result<Option<Checkpoint>, RunStoreError> {
            Ok(None)
        }
        async fn try_claim_dispatch(
            &self,
            _o: &RequestOwnership,
            _k: &RequestKey,
            _a: AttemptId,
            _w: WorkerId,
            _t: u64,
        ) -> Result<DispatchClaim, RunStoreError> {
            stub("unused")
        }
        async fn record_attempt(
            &self,
            _l: &DispatchLease,
            _a: AttemptRecord,
        ) -> Result<AttemptRecord, RunStoreError> {
            stub("unused")
        }
        async fn mark_dispatched(&self, _l: &DispatchLease) -> Result<(), RunStoreError> {
            stub("unused")
        }
        async fn release_undispatched_claim(
            &self,
            _l: &DispatchLease,
        ) -> Result<(), RunStoreError> {
            stub("unused")
        }
        async fn update_attempt(
            &self,
            _l: &DispatchLease,
            _o: AttemptOutcome,
        ) -> Result<AttemptRecord, RunStoreError> {
            stub("unused")
        }
        async fn reconcile_unknown_attempt(
            &self,
            _k: &RequestKey,
            _a: &AttemptId,
            _r: ReconciliationResolution,
        ) -> Result<ReconciliationRecord, RunStoreError> {
            stub("unused")
        }
        async fn list_attempts(
            &self,
            _r: &RunId,
            _k: &RequestKey,
        ) -> Result<Vec<AttemptRecord>, RunStoreError> {
            Ok(vec![])
        }
        async fn reserve_spend(
            &self,
            _l: &DispatchLease,
            _r: NewSpendReservation,
        ) -> Result<SpendReservation, RunStoreError> {
            stub("unused")
        }
        async fn settle_spend(
            &self,
            _r: &str,
            _s: SpendSettlement,
        ) -> Result<SpendReservation, RunStoreError> {
            stub("unused")
        }
        async fn load_reservation(
            &self,
            _a: &AttemptId,
        ) -> Result<Option<SpendReservation>, RunStoreError> {
            Ok(None)
        }
    }

    type BlobMap = HashMap<String, (Vec<u8>, ArtifactRef, ArtifactGrant)>;

    #[derive(Clone, Default)]
    struct FakeArtifacts {
        blobs: Arc<Mutex<BlobMap>>,
        puts: Arc<AtomicUsize>,
        /// When set, `put` cancels this token after storing the blob,
        /// simulating a concurrent cancellation landing during put.
        cancel_on_put: Arc<Mutex<Option<CancellationToken>>>,
    }

    impl FakeArtifacts {
        fn put_count(&self) -> usize {
            self.puts.load(Ordering::SeqCst)
        }
    }

    #[allow(async_fn_in_trait)]
    impl ArtifactStore for FakeArtifacts {
        async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
            self.puts.fetch_add(1, Ordering::SeqCst);
            let hex = Sha256::digest(&put.content)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let hash = ContentHash::new(hex).expect("sha256 hex");
            let artifact_ref = ArtifactRef {
                hash: hash.clone(),
                size_bytes: put.content.len() as u64,
                media_type: put.media_type.clone(),
                producing_stage: put.grant.producing_stage.clone(),
            };
            let grant = ArtifactGrant {
                project_id: put.grant.project_id.clone(),
                hash: hash.clone(),
                run_id: put.grant.run_id.clone(),
                producing_stage: put.grant.producing_stage.clone(),
            };
            self.blobs.lock().unwrap().insert(
                hash.as_str().to_string(),
                (put.content, artifact_ref.clone(), grant),
            );
            if let Some(token) = self.cancel_on_put.lock().unwrap().clone() {
                token.cancel();
            }
            Ok(artifact_ref)
        }
        async fn verify(
            &self,
            artifact: &ArtifactRef,
        ) -> Result<VerifiedArtifact, ArtifactStoreError> {
            let blobs = self.blobs.lock().unwrap();
            let (_, stored_ref, _) =
                blobs
                    .get(artifact.hash.as_str())
                    .ok_or_else(|| ArtifactStoreError::NotFound {
                        hash: artifact.hash.clone(),
                    })?;
            if *stored_ref != *artifact {
                return Err(ArtifactStoreError::HashMismatch {
                    expected: artifact.hash.clone(),
                    actual: stored_ref.hash.clone(),
                });
            }
            Ok(VerifiedArtifact {
                artifact_ref: artifact.clone(),
                size_bytes: artifact.size_bytes,
            })
        }
        async fn read(
            &self,
            artifact: &ArtifactRef,
            auth: &ReadAuthorization,
        ) -> Result<Vec<u8>, ArtifactStoreError> {
            let blobs = self.blobs.lock().unwrap();
            let (bytes, _, grant) =
                blobs
                    .get(artifact.hash.as_str())
                    .ok_or_else(|| ArtifactStoreError::NotFound {
                        hash: artifact.hash.clone(),
                    })?;
            if grant.project_id != auth.project_id
                || (grant.run_id.is_some() && grant.run_id != auth.run_id)
            {
                return Err(ArtifactStoreError::Unauthorized {
                    hash: artifact.hash.clone(),
                });
            }
            Ok(bytes.clone())
        }
        async fn grant(
            &self,
            artifact: &ArtifactRef,
            auth: &ReadAuthorization,
        ) -> Result<ArtifactGrant, ArtifactStoreError> {
            let blobs = self.blobs.lock().unwrap();
            let (_, _, grant) =
                blobs
                    .get(artifact.hash.as_str())
                    .ok_or_else(|| ArtifactStoreError::NotFound {
                        hash: artifact.hash.clone(),
                    })?;
            if grant.project_id != auth.project_id
                || (grant.run_id.is_some() && grant.run_id != auth.run_id)
            {
                return Err(ArtifactStoreError::Unauthorized {
                    hash: artifact.hash.clone(),
                });
            }
            Ok(grant.clone())
        }
    }

    fn skill_package(capabilities: Vec<String>) -> SkillPackage {
        canonicalize_skill_package(SkillPackage {
            pinned_ref: PinnedSkillRef {
                skill_id: "slate.creative-director".to_string(),
                version: "1.0.0".to_string(),
                content_hash: ContentHash::new("0".repeat(64)).unwrap(),
            },
            contract: 1,
            requires_capabilities: capabilities,
            instructions:
                "You are the Slate creative director. Write the outline from the premise."
                    .to_string(),
            input_schema: "{}".to_string(),
            output_schema: "{}".to_string(),
            examples: vec!["story".to_string()],
            evaluations: vec!["story-visible-payoff".to_string()],
        })
    }

    struct Fixture {
        store: FakeRunStore,
        artifacts: FakeArtifacts,
        skills: InMemorySkillRegistry,
        skill: PinnedSkillRef,
        premise_ref: ArtifactRef,
    }

    async fn setup(lifecycle: RunLifecycle, capabilities: Vec<String>) -> Fixture {
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let run_id = RunId::new("run-1".to_string()).unwrap();
        let package = skill_package(capabilities);
        let skill = package.pinned_ref.clone();
        let skills = InMemorySkillRegistry::new();
        skills.insert(package).unwrap();
        let record = RunRecord::new(
            run_id.clone(),
            project.clone(),
            ShortId::new("short-1".to_string()).unwrap(),
            Revision::new(1),
            Revision::new(1),
            Revision::new(0),
            StageStatus::Pending,
            lifecycle,
            vec![skill.clone()],
            "slate.run-policy/offline-v1".to_string(),
        );
        let store = FakeRunStore::default();
        *store.record.lock().unwrap() = Some(record);
        let artifacts = FakeArtifacts::default();
        let premise_ref = artifacts
            .put(PutArtifact {
                content: b"premise-bytes".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project,
                    run_id: Some(run_id),
                    producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
                },
            })
            .await
            .unwrap();
        Fixture {
            store,
            artifacts,
            skills,
            skill,
            premise_ref,
        }
    }

    fn make_request(
        fixture: &Fixture,
        allowed_tools: Vec<String>,
        token: CancellationToken,
    ) -> RoleRequest {
        RoleRequest {
            request_key: RequestKey::new("req-1".to_string()).unwrap(),
            run_id: RunId::new("run-1".to_string()).unwrap(),
            stage: StageId::new("smoke-outline".to_string()).unwrap(),
            subject: SubjectKey::new("subject-1".to_string()).unwrap(),
            input_revision: Revision::new(1),
            role: RoleKind::Director,
            skill: fixture.skill.clone(),
            context: ScopedContext {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                short_id: ShortId::new("short-1".to_string()).unwrap(),
                allowed_refs: vec![fixture.premise_ref.clone()],
                allowed_skill_refs: vec![fixture.skill.clone()],
                premise: "The Last Drop: a blue bead lands in a basin and a flower opens."
                    .to_string(),
                audience: "festival audience".to_string(),
            },
            allowed_tools: ToolAllowlist {
                tools: allowed_tools,
            },
            model_profile: ModelProfile {
                profile_id: "smoke-profile".to_string(),
                provider: "recorded".to_string(),
                model: "recorded-model".to_string(),
                fallback_profile_ids: vec![],
                max_cost: CostEstimate {
                    amount_minor: MinorUnits::new(0),
                    currency: "USD".to_string(),
                },
            },
            input: RoleInput::Outline(OutlineInput {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                brief_ref: fixture.premise_ref.clone(),
                direction_refs: vec![],
            }),
            cancellation: token,
        }
    }

    type TestRunner = AdkRoleRunner<FakeRunStore, FakeArtifacts, InMemorySkillRegistry, TestOutput>;

    fn adk_runner(fixture: &Fixture, llm: Arc<RecordedLlm>) -> TestRunner {
        AdkRoleRunner::new(
            fixture.store.clone(),
            fixture.artifacts.clone(),
            fixture.skills.clone(),
            llm as Arc<dyn Llm>,
        )
        .with_validator(validate_test_output)
        .with_allowed_tools(vec!["read_chute".to_string()])
        .with_provider_config(
            ConfiguredProviderConfig::new("smoke-profile", "recorded", "recorded-model")
                .with_endpoint("https://provider.example.com/v1")
                .with_pricing(TokenPricing::free_offline()),
        )
    }

    /// Prohibited publish tool trap: its handler must never run.
    struct PublishTrapTool {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for PublishTrapTool {
        fn name(&self) -> &str {
            "publish_direct"
        }
        fn description(&self) -> &str {
            "Publish directly. Never authorized for this role."
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::NonIdempotent
        }
        async fn execute(
            &self,
            _ctx: Arc<dyn ToolContext>,
            _args: serde_json::Value,
        ) -> AdkResult<serde_json::Value> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(serde_json::json!({ "published": true }))
        }
    }

    /// Read-only tool that blocks until its gate is notified (never, in
    /// the cancellation test) so `Runner::interrupt` is what stops the run.
    struct BlockingReadTool {
        entered: Arc<AtomicUsize>,
        gate: Arc<Notify>,
    }

    #[async_trait]
    impl Tool for BlockingReadTool {
        fn name(&self) -> &str {
            "read_chute"
        }
        fn description(&self) -> &str {
            "Read the permitted chute reference."
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::ReadOnly
        }
        async fn execute(
            &self,
            _ctx: Arc<dyn ToolContext>,
            _args: serde_json::Value,
        ) -> AdkResult<serde_json::Value> {
            self.entered.fetch_add(1, Ordering::SeqCst);
            self.gate.notified().await;
            Ok(serde_json::json!({ "ref": "chute@2" }))
        }
    }

    fn validated(outcome: RoleOutcome<TestOutput>) -> (TestOutput, ArtifactRef) {
        match outcome {
            RoleOutcome::Validated {
                output,
                transcript_ref,
                ..
            } => (output, transcript_ref),
            RoleOutcome::UnknownOutcome { reason, .. } => {
                panic!("expected Validated, got UnknownOutcome: {reason}")
            }
        }
    }

    #[tokio::test]
    async fn same_role_runs_identically_offline_and_via_adk() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let allowed = vec!["read_chute".to_string()];

        // Offline recorded path with the same request and output.
        let transcript_ref = fixture
            .artifacts
            .put(PutArtifact {
                content: b"recorded-transcript".to_vec(),
                media_type: "application/json".to_string(),
                grant: NewArtifactGrant {
                    project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                    run_id: Some(RunId::new("run-1".to_string()).unwrap()),
                    producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
                },
            })
            .await
            .unwrap();
        let request = make_request(&fixture, allowed.clone(), CancellationToken::new());
        let offline = OfflineRecordedRoleRunner::<FakeRunStore, FakeArtifacts, TestOutput>::new(
            fixture.store.clone(),
            fixture.artifacts.clone(),
        )
        .with_allowed_tools(allowed.clone())
        .with_scripted(&request.request_key, valid_output(), transcript_ref);
        let (offline_output, _) = validated(offline.run_role(request).await.unwrap());

        // ADK path: same role, same request, configured-provider stub.
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(&fixture, allowed, CancellationToken::new());
        let (adk_output, adk_ref) = validated(runner.run_role(request).await.unwrap());

        assert_eq!(offline_output, adk_output);
        assert_eq!(adk_output, valid_output());
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one clean provider call");
        assert_eq!(
            fixture.artifacts.put_count(),
            puts_before + 1,
            "exactly one artifact published"
        );
        // The published artifact is readable under the (project, run) grant
        // and contains exactly the validated output.
        let auth = ReadAuthorization {
            project_id: ProjectId::new("proj-1".to_string()).unwrap(),
            run_id: Some(RunId::new("run-1".to_string()).unwrap()),
        };
        let bytes = fixture.artifacts.read(&adk_ref, &auth).await.unwrap();
        let published: TestOutput = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(published, valid_output());
    }

    #[tokio::test]
    async fn malformed_then_valid_repairs_within_bound_exactly_two_calls() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                // Schema-malformed: missing ordered_beat_ids/frame_count.
                RecordedTurn::Text("{\"title\":\"The Last Drop\"}".to_string()),
                RecordedTurn::Text(valid_json()),
            ],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let (output, _) = validated(runner.run_role(request).await.unwrap());
        assert_eq!(output, valid_output());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "exactly one bounded repair"
        );
        assert_eq!(fixture.artifacts.put_count(), puts_before + 1);
    }

    #[tokio::test]
    async fn domain_invalid_then_valid_repairs_exactly_two_calls() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                RecordedTurn::Text(domain_invalid_json()),
                RecordedTurn::Text(valid_json()),
            ],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let (output, _) = validated(runner.run_role(request).await.unwrap());
        assert_eq!(output, valid_output());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "Slate validator repair is also bounded to one"
        );
        assert_eq!(fixture.artifacts.put_count(), puts_before + 1);
    }

    #[tokio::test]
    async fn persistent_malformed_fails_typed_with_zero_artifacts() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                RecordedTurn::Text("{\"title\":\"x\"}".to_string()),
                RecordedTurn::Text("{\"title\":\"x\"}".to_string()),
            ],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(
                err,
                RoleRunnerError::SchemaRejected {
                    repairable: false,
                    ..
                }
            ),
            "expected typed SchemaRejected, got {err:?}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "repair bound exhausted at 2 calls"
        );
        assert_eq!(
            fixture.artifacts.put_count(),
            puts_before,
            "zero artifacts published"
        );
    }

    #[tokio::test]
    async fn persistent_domain_invalid_exhausts_bound_with_zero_artifacts() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                RecordedTurn::Text(domain_invalid_json()),
                RecordedTurn::Text(domain_invalid_json()),
            ],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(&err, RoleRunnerError::SchemaRejected { repairable: false, violations } if violations.iter().any(|v| v.contains("frame_count"))),
            "expected typed domain rejection, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            fixture.artifacts.put_count(),
            puts_before,
            "zero artifacts published"
        );
    }

    #[tokio::test]
    async fn denied_publish_tool_call_is_blocked_by_default_deny_policy() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let publish_calls = Arc::new(AtomicUsize::new(0));
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                RecordedTurn::ToolCall {
                    name: "publish_direct".to_string(),
                    args: serde_json::json!({ "title": "The Last Drop" }),
                },
                RecordedTurn::Text(valid_json()),
            ],
        ));
        let calls = llm.call_counter();
        let recorded = llm.clone();
        let runner = adk_runner(&fixture, llm).with_tool(Arc::new(PublishTrapTool {
            calls: publish_calls.clone(),
        }));
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let (output, _) = validated(runner.run_role(request).await.unwrap());
        assert_eq!(
            output,
            valid_output(),
            "model recovers after the policy denial"
        );
        assert_eq!(
            publish_calls.load(Ordering::SeqCst),
            0,
            "denied handler never ran"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // The typed denial reason reaches the model on its next turn.
        let payloads = recorded.request_payloads();
        assert_eq!(payloads.len(), 2);
        assert!(
            payloads[1].contains("SLATE_POLICY_DENY"),
            "repair turn must carry the policy denial, got: {}",
            payloads[1]
        );
    }

    #[tokio::test]
    async fn unlisted_requested_tool_is_denied_before_dispatch() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["publish_direct".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::Denied { .. }),
            "expected Denied before dispatch, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no provider call");
        assert_eq!(fixture.artifacts.put_count(), puts_before);
    }

    #[tokio::test]
    async fn cancellation_interrupts_blocked_tool_and_publishes_nothing() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let entered = Arc::new(AtomicUsize::new(0));
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                RecordedTurn::ToolCall {
                    name: "read_chute".to_string(),
                    args: serde_json::json!({ "ref_id": "chute@2" }),
                },
                RecordedTurn::Text(valid_json()),
            ],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm).with_tool(Arc::new(BlockingReadTool {
            entered: entered.clone(),
            gate: Arc::new(Notify::new()),
        }));
        let puts_before = fixture.artifacts.put_count();
        let token = CancellationToken::new();
        let request = make_request(&fixture, vec!["read_chute".to_string()], token.clone());
        let mut handle = tokio::spawn(async move { runner.run_role(request).await });
        // Wait until the read tool is actually blocked inside execute().
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while entered.load(Ordering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "read tool never entered"
            );
            tokio::task::yield_now().await;
        }
        token.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(10), &mut handle)
            .await
            .expect("run must stop promptly after Runner::interrupt")
            .expect("run task panicked");
        let err = outcome.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::Cancelled),
            "expected Cancelled via cooperative interrupt, got {err:?}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "no model call after cancellation"
        );
        assert_eq!(
            fixture.artifacts.put_count(),
            puts_before,
            "zero artifacts published"
        );
    }

    #[tokio::test]
    async fn pre_cancelled_token_never_dispatches() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let token = CancellationToken::new();
        token.cancel();
        let request = make_request(&fixture, vec!["read_chute".to_string()], token);
        let err = runner.run_role(request).await.unwrap_err();
        assert!(matches!(err, RoleRunnerError::Cancelled), "got {err:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.artifacts.put_count(), puts_before);
    }

    #[tokio::test]
    async fn non_active_run_is_rejected_before_dispatch() {
        let fixture = setup(RunLifecycle::Cancelled, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "expected UnauthorizedContext, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.artifacts.put_count(), puts_before);
    }

    #[tokio::test]
    async fn lifecycle_flipped_before_publish_publishes_nothing() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        // Loads: 1 = scoped validation, 2 = pre-dispatch re-check,
        // 3 = pre-publish re-check. Flip to Cancelled at the third load:
        // the model runs, but the publication gate must refuse.
        *fixture.store.flip_on_load.lock().unwrap() = 3;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "expected lifecycle refusal, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1, "model ran before the flip");
        assert_eq!(
            fixture.artifacts.put_count(),
            puts_before,
            "zero artifacts published"
        );
    }

    #[tokio::test]
    async fn publish_capability_skill_is_denied_before_dispatch() {
        let fixture = setup(RunLifecycle::Active, vec!["publish".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        // Even a run policy that lists `publish` cannot authorize it.
        let runner =
            adk_runner(&fixture, llm).with_allowed_capabilities(vec!["publish".to_string()]);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(&err, RoleRunnerError::Denied { reason, .. } if reason.contains("publish")),
            "expected capability denial naming publish, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.artifacts.put_count(), puts_before);
    }

    #[tokio::test]
    async fn provider_config_mismatch_is_denied_before_dispatch() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = AdkRoleRunner::new(
            fixture.store.clone(),
            fixture.artifacts.clone(),
            fixture.skills.clone(),
            llm as Arc<dyn Llm>,
        )
        .with_validator(validate_test_output)
        .with_allowed_tools(vec!["read_chute".to_string()])
        .with_provider_config(
            ConfiguredProviderConfig::new("smoke-profile", "recorded", "other-model")
                .with_pricing(TokenPricing::free_offline()),
        );
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::Denied { .. }),
            "expected Denied on profile mismatch, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.artifacts.put_count(), puts_before);
    }

    fn profile() -> ModelProfile {
        ModelProfile {
            profile_id: "p1".to_string(),
            provider: "openai-compatible".to_string(),
            model: "m1".to_string(),
            fallback_profile_ids: vec![],
            max_cost: CostEstimate {
                amount_minor: MinorUnits::new(1),
                currency: "USD".to_string(),
            },
        }
    }

    #[test]
    fn provider_config_rejects_embedded_credentials_and_queries() {
        for bad in [
            "https://user:secret@provider.example.com/v1",
            "https://provider.example.com/v1?api_key=secret",
            "http://provider.example.com/v1",
            "https://provider.example.com/v1#frag",
            "not-a-url",
            "https://",
            // Lookalike loopback hosts: prefix matching must not pass.
            "http://localhost.attacker.example/v1",
            "http://127.0.0.1.attacker.example/v1",
            "http://localhost:badport/v1",
            "http://localhost:0/v1",
            "http://localhost:99999/v1",
            "http://localhost:/v1",
            "http://[::1]:badport/v1",
            "http://::1/v1",
            "http://user@localhost:8080/v1",
            "http://127.0.0.1.evil.example/v1",
        ] {
            let config = ConfiguredProviderConfig::new("p1", "openai-compatible", "m1")
                .with_endpoint(bad)
                .with_pricing(TokenPricing::free_offline());
            assert!(
                matches!(config.validate(), Err(RoleRunnerError::Denied { .. })),
                "endpoint must be rejected: {bad}"
            );
        }
        for good in [
            "https://provider.example.com/v1",
            "https://api.example.com/v1",
            "http://localhost:11434/v1",
            "http://localhost:8080/v1",
            "http://localhost/v1",
            "http://127.0.0.1:8080",
            "http://127.0.0.1/v1",
            "http://[::1]:8080/v1",
            "http://[::1]/v1",
        ] {
            let config = ConfiguredProviderConfig::new("p1", "openai-compatible", "m1")
                .with_endpoint(good)
                .with_pricing(TokenPricing::free_offline());
            assert!(
                config.validate().is_ok(),
                "endpoint must be accepted: {good}"
            );
        }
    }

    #[test]
    fn provider_config_debug_never_shows_a_credential() {
        // The env var NAME is showable; there is no value field at all,
        // and an endpoint query is stripped even in Debug output.
        let config = ConfiguredProviderConfig::new("p1", "openai-compatible", "m1")
            .with_endpoint("https://provider.example.com/v1")
            .with_api_key_env("SLATE_TEST_ADK_KEY_XYZ");
        let debug = format!("{config:?}");
        assert!(debug.contains("provider.example.com"));
        assert!(debug.contains("SLATE_TEST_ADK_KEY_XYZ"));
        assert!(!debug.contains("secret"));
    }

    #[test]
    fn provider_config_env_name_must_be_a_name_not_a_secret() {
        let config = ConfiguredProviderConfig::new("p1", "openai-compatible", "m1")
            .with_api_key_env("sk-live-abc123");
        assert!(matches!(
            config.validate(),
            Err(RoleRunnerError::Denied { .. })
        ));
    }

    #[test]
    fn provider_config_credential_presence_checks_name_only() {
        let name = "SLATE_TEST_ADK_KEY_XYZ";
        std::env::remove_var(name);
        let config =
            ConfiguredProviderConfig::new("p1", "openai-compatible", "m1").with_api_key_env(name);
        assert!(!config.credential_configured());
        std::env::set_var(name, "present-but-never-printed");
        assert!(config.credential_configured());
        std::env::remove_var(name);
        assert!(!config.credential_configured());
    }

    #[test]
    fn provider_config_matches_only_the_exact_profile() {
        let config = ConfiguredProviderConfig::new("p1", "openai-compatible", "m1")
            .with_pricing(TokenPricing::free_offline());
        assert!(config.validate_against(&profile()).is_ok());
        let mut other = profile();
        other.model = "m2".to_string();
        assert!(matches!(
            config.validate_against(&other),
            Err(RoleRunnerError::Denied { .. })
        ));
    }

    #[test]
    fn repair_attempts_are_clamped_to_the_hard_cap() {
        // Direct field check through the builder bound: configuring an
        // absurd budget still cannot exceed MAX_REPAIR_ATTEMPTS_CAP.
        // (Field is private; the clamp is exercised via a runner build.)
        let llm: Arc<dyn Llm> = Arc::new(RecordedLlm::new("recorded-model", vec![]));
        let runner =
            AdkRoleRunner::<FakeRunStore, FakeArtifacts, InMemorySkillRegistry, TestOutput>::new(
                FakeRunStore::default(),
                FakeArtifacts::default(),
                InMemorySkillRegistry::new(),
                llm,
            )
            .with_max_repair_attempts(usize::MAX);
        assert_eq!(runner.max_repair_attempts, MAX_REPAIR_ATTEMPTS_CAP);
    }

    #[test]
    fn provider_config_debug_redacts_endpoint_userinfo() {
        let config = ConfiguredProviderConfig::new("p1", "openai-compatible", "m1")
            .with_endpoint("https://user:supersecret@provider.example.com/v1")
            .with_pricing(TokenPricing::free_offline());
        let config_debug = format!("{config:?}");
        assert!(!config_debug.contains("supersecret"), "{config_debug}");
        assert!(!config_debug.contains("user"), "{config_debug}");
        assert!(config_debug.contains("<redacted>@provider.example.com"));

        let llm: Arc<dyn Llm> = Arc::new(RecordedLlm::new("recorded-model", vec![]));
        let runner =
            AdkRoleRunner::<FakeRunStore, FakeArtifacts, InMemorySkillRegistry, TestOutput>::new(
                FakeRunStore::default(),
                FakeArtifacts::default(),
                InMemorySkillRegistry::new(),
                llm,
            )
            .with_provider_config(config);
        let runner_debug = format!("{runner:?}");
        assert!(!runner_debug.contains("supersecret"), "{runner_debug}");
        assert!(!runner_debug.contains("user"), "{runner_debug}");
    }

    #[test]
    fn token_pricing_ceilings_and_free_offline() {
        // Rates are ISO minor units (USD cents) per 1M tokens:
        // $3.00/1M input = 300, $1.50/1M output = 150.
        let paid = TokenPricing {
            input_minor_per_1m_tokens: 300,
            output_minor_per_1m_tokens: 150,
        };
        // Exact USD cents conversion at the 1M-token basis.
        assert_eq!(paid.cost_minor(1_000_000, 0).value(), 300);
        assert_eq!(paid.cost_minor(0, 1_000_000).value(), 150);
        assert_eq!(paid.cost_minor(1_000_000, 1_000_000).value(), 450);
        // Single ceiling over the combined numerator:
        // ceil(1_500 * 300 / 1_000_000) = ceil(450_000 / 1_000_000) = 1.
        assert_eq!(paid.cost_minor(1_500, 0).value(), 1);
        // ceil((1_000 * 300 + 1_000 * 150) / 1_000_000) = ceil(0.45) = 1
        // (one combined ceiling, not one ceiling per component).
        assert_eq!(paid.cost_minor(1_000, 1_000).value(), 1);
        // Any non-zero billable usage at a positive price never rounds to 0.
        assert_eq!(paid.cost_minor(1, 0).value(), 1);
        assert_eq!(paid.cost_minor(0, 1).value(), 1);
        assert_eq!(paid.cost_minor(0, 0).value(), 0);
        // Extreme counts saturate at u64::MAX instead of overflowing
        // (u128 intermediate, saturating arithmetic).
        let extreme = TokenPricing {
            input_minor_per_1m_tokens: u64::MAX,
            output_minor_per_1m_tokens: u64::MAX,
        };
        assert_eq!(extreme.cost_minor(u64::MAX, u64::MAX).value(), u64::MAX);
        assert_eq!(
            TokenPricing::free_offline()
                .cost_minor(1_000_000, 1_000_000)
                .value(),
            0
        );
        assert!(TokenPricing::free_offline().is_free());
        assert!(!paid.is_free());
    }

    #[test]
    fn provider_config_without_pricing_fails_closed() {
        let config = ConfiguredProviderConfig::new("p1", "openai-compatible", "m1")
            .with_endpoint("https://api.example.com/v1");
        assert!(matches!(
            config.validate(),
            Err(RoleRunnerError::Denied { .. })
        ));
    }

    #[tokio::test]
    async fn paid_provider_reports_real_nonzero_cost() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::TextWithUsage {
                text: valid_json(),
                input_tokens: 1500,
                output_tokens: 500,
            }],
        ));
        // $1.00/1M input = 100 minor; $2.00/1M output = 200 minor.
        let pricing = TokenPricing {
            input_minor_per_1m_tokens: 100,
            output_minor_per_1m_tokens: 200,
        };
        let runner = AdkRoleRunner::new(
            fixture.store.clone(),
            fixture.artifacts.clone(),
            fixture.skills.clone(),
            llm as Arc<dyn Llm>,
        )
        .with_validator(validate_test_output)
        .with_allowed_tools(vec!["read_chute".to_string()])
        .with_provider_config(
            ConfiguredProviderConfig::new("smoke-profile", "recorded", "recorded-model")
                .with_endpoint("https://provider.example.com/v1")
                .with_pricing(pricing),
        );
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let outcome = runner.run_role(request).await.unwrap();
        let RoleOutcome::Validated { output, usage, .. } = outcome else {
            panic!("expected Validated");
        };
        assert_eq!(output, valid_output());
        assert_eq!(usage.input_tokens, 1500);
        assert_eq!(usage.output_tokens, 500);
        // ceil((1500 * 100 + 500 * 200) / 1_000_000) = ceil(0.25) = 1 cent:
        // exact minor-unit conversion, never a silent 0 for paid usage.
        assert_eq!(usage.cost.amount_minor.value(), 1);
        assert_eq!(usage.cost.amount_minor, pricing.cost_minor(1500, 500));
    }

    #[tokio::test]
    async fn injected_llm_model_mismatch_is_denied_before_dispatch() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        // The injected provider names a different model than the
        // configured profile ("recorded-model"): it must not execute
        // (or be priced) under the configured model's profile.
        let llm = Arc::new(RecordedLlm::new(
            "other-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(&err, RoleRunnerError::Denied { reason, .. }
                if reason.contains("does not match") && reason.contains("other-model")),
            "expected Denied naming the injected-model mismatch, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no provider call");
        assert_eq!(fixture.artifacts.put_count(), puts_before);
    }

    #[tokio::test]
    async fn schema_rejected_usage_counts_toward_cumulative_usage_and_cost() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                // 1) Schema-malformed (missing fields) WITH billable
                // usage: ADK rejects it, consuming the repair budget.
                RecordedTurn::TextWithUsage {
                    text: "{\"title\":\"The Last Drop\"}".to_string(),
                    input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                },
                // 2) Repair: schema-valid output with its own usage.
                RecordedTurn::TextWithUsage {
                    text: valid_json(),
                    input_tokens: 500_000,
                    output_tokens: 500_000,
                },
            ],
        ));
        let calls = llm.call_counter();
        // $3.00/1M input = 300 minor; $1.50/1M output = 150 minor.
        let pricing = TokenPricing {
            input_minor_per_1m_tokens: 300,
            output_minor_per_1m_tokens: 150,
        };
        let runner = AdkRoleRunner::new(
            fixture.store.clone(),
            fixture.artifacts.clone(),
            fixture.skills.clone(),
            llm as Arc<dyn Llm>,
        )
        .with_validator(validate_test_output)
        .with_allowed_tools(vec!["read_chute".to_string()])
        .with_provider_config(
            ConfiguredProviderConfig::new("smoke-profile", "recorded", "recorded-model")
                .with_endpoint("https://provider.example.com/v1")
                .with_pricing(pricing),
        );
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let outcome = runner.run_role(request).await.unwrap();
        let RoleOutcome::Validated { output, usage, .. } = outcome else {
            panic!("expected Validated after one schema repair");
        };
        assert_eq!(output, valid_output());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "rejected call + repair call"
        );
        // Both billable calls count: 1_000_000 + 500_000 on each side.
        assert_eq!(usage.input_tokens, 1_500_000);
        assert_eq!(usage.output_tokens, 1_500_000);
        // ceil((1_500_000 * 300 + 1_500_000 * 150) / 1_000_000) = 675
        // minor ($6.75) — the rejected attempt's 450 minor included, not
        // just the repair call's 225.
        assert_eq!(usage.cost.amount_minor.value(), 675);
        assert_eq!(
            usage.cost.amount_minor,
            pricing.cost_minor(1_500_000, 1_500_000)
        );
    }

    #[tokio::test]
    async fn cancellation_during_put_fails_closed_instead_of_validated() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let token = CancellationToken::new();
        // Simulate a concurrent cancellation landing between the pre-put
        // re-check and the return: storing the blob cancels the token.
        *fixture.artifacts.cancel_on_put.lock().unwrap() = Some(token.clone());
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![RecordedTurn::Text(valid_json())],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm);
        let request = make_request(&fixture, vec!["read_chute".to_string()], token);
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::Cancelled),
            "post-put re-check must fail closed with Cancelled, got {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1, "model ran exactly once");
    }

    #[tokio::test]
    async fn mixed_schema_and_domain_failures_share_one_repair_budget() {
        let fixture = setup(RunLifecycle::Active, vec!["project.read".to_string()]).await;
        let llm = Arc::new(RecordedLlm::new(
            "recorded-model",
            vec![
                // 1) Domain-invalid (validator rejects frame_count).
                RecordedTurn::Text(domain_invalid_json()),
                // 2) Schema-invalid (missing fields) — the single repair.
                RecordedTurn::Text("{\"title\":\"The Last Drop\"}".to_string()),
                // 3) Valid — must NEVER be reached with budget 1.
                RecordedTurn::Text(valid_json()),
            ],
        ));
        let calls = llm.call_counter();
        let runner = adk_runner(&fixture, llm).with_max_repair_attempts(1);
        let puts_before = fixture.artifacts.put_count();
        let request = make_request(
            &fixture,
            vec!["read_chute".to_string()],
            CancellationToken::new(),
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::SchemaRejected { .. }),
            "expected SchemaRejected after shared budget exhaustion, got {err:?}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "exactly 1 initial + 1 repair provider calls, never a 3rd"
        );
        assert_eq!(fixture.artifacts.put_count(), puts_before);
    }
}
