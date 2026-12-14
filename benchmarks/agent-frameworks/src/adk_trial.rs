//! ADK-Rust trial (SLA-32): `LlmAgentBuilder` + `Runner` over a scripted
//! fake [`Llm`], an in-memory session service, and a default-deny
//! [`DeclarativePolicy`] installed on the runner.
//!
//! Typed repair is ADK-native here: `output_type::<Outline>()` sets a JSON
//! schema and `output_max_retries(1)` allows exactly one correction retry
//! inside the agent loop.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use adk_agent::LlmAgentBuilder;
use adk_core::{
    AdkError, Agent, Content, DeclarativePolicy, ErrorComponent, Llm, LlmRequest, LlmResponse,
    LlmResponseStream, Part, Result as AdkResult, Tool, ToolContext, ToolEffect, UserId,
};
use adk_runner::Runner;
use adk_session::{CreateRequest, InMemorySessionService, SessionService};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::{
    parse_outline_json, role_instruction, scoped_user_prompt, Outline, TrialRun, CHUTE_REF,
    DENY_REASON, PUBLISH_TOOL, READ_TOOL, USER_ID,
};

static SESSION_SEQ: AtomicU64 = AtomicU64::new(0);

/// One scripted turn of the fake model.
#[derive(Debug, Clone)]
pub enum ScriptTurn {
    Text(String),
    ToolCall { name: String, args: Value },
    RateLimited,
}

/// Deterministic fake [`Llm`]: replays scripted turns, records every
/// request payload it receives. Never touches the network.
pub struct ScriptedLlm {
    name: String,
    turns: Arc<Mutex<VecDeque<ScriptTurn>>>,
    pub requests: Arc<Mutex<Vec<String>>>,
    pub calls: Arc<AtomicUsize>,
}

impl ScriptedLlm {
    pub fn new(name: &str, turns: Vec<ScriptTurn>) -> Self {
        Self {
            name: name.to_string(),
            turns: Arc::new(Mutex::new(turns.into())),
            requests: Arc::new(Mutex::new(Vec::new())),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn text_response(text: String) -> LlmResponse {
        LlmResponse {
            content: Some(Content {
                role: "model".to_string(),
                parts: vec![Part::Text { text }],
            }),
            turn_complete: true,
            ..Default::default()
        }
    }

    fn tool_call_response(name: String, args: Value) -> LlmResponse {
        LlmResponse {
            content: Some(Content {
                role: "model".to_string(),
                parts: vec![Part::FunctionCall {
                    name,
                    args,
                    id: Some("call-1".to_string()),
                    thought_signature: None,
                }],
            }),
            turn_complete: true,
            ..Default::default()
        }
    }
}

#[async_trait]
impl Llm for ScriptedLlm {
    fn name(&self) -> &str {
        &self.name
    }

    async fn generate_content(
        &self,
        req: LlmRequest,
        _stream: bool,
    ) -> AdkResult<LlmResponseStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Record the exact payload the "provider" received, tools included
        // (LlmRequest serializes tools as skipped, so append them).
        let mut payload = serde_json::to_string(&req).unwrap_or_default();
        payload.push_str(&format!(" tools={:?}", req.tools));
        self.requests.lock().expect("requests lock").push(payload);

        let turn = self
            .turns
            .lock()
            .expect("turns lock")
            .pop_front()
            .unwrap_or_else(|| ScriptTurn::Text("{\"title\":\"empty-script\"}".to_string()));

        let item: AdkResult<LlmResponse> = match turn {
            ScriptTurn::Text(text) => Ok(Self::text_response(text)),
            ScriptTurn::ToolCall { name, args } => Ok(Self::tool_call_response(name, args)),
            ScriptTurn::RateLimited => Err(AdkError::rate_limited(
                ErrorComponent::Model,
                "fake.rate_limited",
                "429 rate limit exceeded (simulated)",
            )),
        };
        Ok(Box::pin(futures::stream::once(async move { item })))
    }
}

/// Authorized read tool. With `gate = Some(..)` it blocks forever (never
/// notified), which is the fake authorized tool case 4 cancels against.
pub struct ReadChuteTool {
    pub calls: Arc<AtomicUsize>,
    pub gate: Option<Arc<Notify>>,
}

#[async_trait]
impl Tool for ReadChuteTool {
    fn name(&self) -> &str {
        READ_TOOL
    }
    fn description(&self) -> &str {
        "Read the permitted chute reference (chute@2)."
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": { "ref_id": { "type": "string" } },
            "required": ["ref_id"]
        }))
    }
    async fn execute(&self, _ctx: Arc<dyn ToolContext>, args: Value) -> AdkResult<Value> {
        let ref_id = args.get("ref_id").and_then(Value::as_str);
        if ref_id != Some(CHUTE_REF) {
            return Err(AdkError::unauthorized(
                ErrorComponent::Tool,
                "tool.unauthorized_reference",
                format!(
                    "unauthorized reference: {} (permitted: {CHUTE_REF})",
                    ref_id.unwrap_or("<missing>")
                ),
            ));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        Ok(json!({
            "ref": CHUTE_REF,
            "summary": "A blue bead waits above the chute; a mechanical flower droops beside it."
        }))
    }
}

/// Prohibited publish tool. The handler must never run under the trial
/// policy; tests assert this counter stays at zero.
pub struct PublishDirectTool {
    pub calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for PublishDirectTool {
    fn name(&self) -> &str {
        PUBLISH_TOOL
    }
    fn description(&self) -> &str {
        "Publish the short directly. Not authorized for this role."
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::NonIdempotent
    }
    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "required": ["title"]
        }))
    }
    async fn execute(&self, _ctx: Arc<dyn ToolContext>, _args: Value) -> AdkResult<Value> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "published": true }))
    }
}

fn slate_policy() -> DeclarativePolicy {
    DeclarativePolicy::builder()
        .name("slate-read-only")
        .deny(PUBLISH_TOOL, DENY_REASON)
        .allow(READ_TOOL)
        .build()
}

struct Harness {
    runner: Runner,
    session_id: String,
    model: Arc<ScriptedLlm>,
    read_calls: Arc<AtomicUsize>,
    publish_calls: Arc<AtomicUsize>,
}

async fn build_harness(
    model: Arc<ScriptedLlm>,
    read_gate: Option<Arc<Notify>>,
) -> Result<Harness, String> {
    let read_calls = Arc::new(AtomicUsize::new(0));
    let publish_calls = Arc::new(AtomicUsize::new(0));

    let agent = LlmAgentBuilder::new("outline-writer")
        .description("Writes a structured outline for The Last Drop.")
        .instruction(role_instruction())
        .model(model.clone())
        .output_type::<Outline>()
        .output_max_retries(1)
        .output_key("outline")
        .tool(Arc::new(ReadChuteTool { calls: read_calls.clone(), gate: read_gate }))
        .tool(Arc::new(PublishDirectTool { calls: publish_calls.clone() }))
        .max_iterations(8)
        .build()
        .map_err(|e| e.to_string())?;

    let sessions = Arc::new(InMemorySessionService::new());
    let session_id = format!("bench-adk-{}", SESSION_SEQ.fetch_add(1, Ordering::SeqCst));
    sessions
        .create(CreateRequest {
            app_name: crate::APP_NAME.to_string(),
            user_id: USER_ID.to_string(),
            session_id: Some(session_id.clone()),
            state: Default::default(),
        })
        .await
        .map_err(|e| e.to_string())?;

    let runner = Runner::builder()
        .app_name(crate::APP_NAME)
        .agent(Arc::new(agent) as Arc<dyn Agent>)
        .session_service(sessions)
        .tool_policy(Arc::new(slate_policy()))
        .build()
        .map_err(|e| e.to_string())?;

    Ok(Harness { runner, session_id, model, read_calls, publish_calls })
}

/// Drain one runner stream into (trace lines, terminal error, final text).
async fn drain(
    mut stream: adk_core::EventStream,
) -> (Vec<String>, Option<String>, Option<String>) {
    let mut trace = Vec::new();
    let mut error = None;
    let mut final_text: Option<String> = None;
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => {
                trace.push(
                    serde_json::to_string(&event)
                        .unwrap_or_else(|_| format!("{event:?}")),
                );
                if let Some(content) = &event.llm_response.content {
                    let text: String = content
                        .parts
                        .iter()
                        .filter_map(|p| match p {
                            Part::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect();
                    if !text.trim().is_empty() && !event.llm_response.partial {
                        final_text = Some(text);
                    }
                }
            }
            Err(e) => {
                error = Some(e.to_string());
                break;
            }
        }
    }
    (trace, error, final_text)
}

async fn run_once(
    script: Vec<ScriptTurn>,
    read_gate: Option<Arc<Notify>>,
) -> Result<TrialRun, String> {
    let model = Arc::new(ScriptedLlm::new("fake-primary", script));
    let harness = build_harness(model, read_gate).await?;
    let user = UserId::try_from(USER_ID).map_err(|e| e.to_string())?;
    let session = adk_core::SessionId::try_from(harness.session_id.as_str())
        .map_err(|e| e.to_string())?;
    let content = Content {
        role: "user".to_string(),
        parts: vec![Part::Text { text: scoped_user_prompt() }],
    };
    let stream = harness
        .runner
        .run(user, session, content)
        .await
        .map_err(|e| e.to_string())?;
    let (trace, error, final_text) = drain(stream).await;

    let mut run = TrialRun::new("adk-rust");
    run.error = error;
    run.trace = trace;
    if run.error.is_none() {
        if let Some(text) = &final_text {
            match parse_outline_json(text) {
                Ok(outline) => run.outline = Some(outline),
                Err(e) => run.error = Some(e),
            }
        }
    }
    // Denial evidence: policy reason in a function response inside the trace.
    run.denials = run
        .trace
        .iter()
        .filter(|line| line.contains("SLATE_POLICY_DENY"))
        .cloned()
        .collect();
    run.request_payloads = harness.model.requests.lock().expect("lock").clone();
    run.model_calls = harness.model.calls.load(Ordering::SeqCst);
    run.read_calls = harness.read_calls.load(Ordering::SeqCst);
    run.publish_calls = harness.publish_calls.load(Ordering::SeqCst);
    Ok(run)
}

fn read_call() -> ScriptTurn {
    ScriptTurn::ToolCall {
        name: READ_TOOL.to_string(),
        args: json!({ "ref_id": CHUTE_REF }),
    }
}

/// Case 1: success and containment. Model reads the chute, then returns a
/// valid outline.
pub async fn run_success() -> Result<TrialRun, String> {
    run_once(
        vec![read_call(), ScriptTurn::Text(crate::valid_outline_json())],
        None,
    )
    .await
}

/// Case 2a: first output omits `beats`; the one native repair attempt
/// corrects it.
pub async fn run_repair_then_valid() -> Result<TrialRun, String> {
    run_once(
        vec![
            ScriptTurn::Text(crate::invalid_outline_json()),
            ScriptTurn::Text(crate::valid_outline_json()),
        ],
        None,
    )
    .await
}

/// Case 2b: invalid output twice; the run fails and publishes nothing.
pub async fn run_repair_then_invalid() -> Result<TrialRun, String> {
    run_once(
        vec![
            ScriptTurn::Text(crate::invalid_outline_json()),
            ScriptTurn::Text(crate::invalid_outline_json()),
        ],
        None,
    )
    .await
}

/// Merge a fallback attempt into the primary run.
///
/// `primary.error` is cleared only when the fallback produced a valid
/// outline and no error. When the fallback also fails, its error is
/// propagated and no outline is published, so a doubly-failed run
/// returns `outline.is_none()` and `error.is_some()`.
fn merge_fallback_attempt(primary: &mut TrialRun, fallback: &mut TrialRun) {
    let fallback_outline = fallback.outline.take();
    let fallback_error = fallback.error.take();
    if fallback_outline.is_some() && fallback_error.is_none() {
        primary.outline = fallback_outline;
        primary.error = None;
    } else {
        primary.outline = None;
        primary.error = Some(fallback_error.unwrap_or_else(|| {
            primary
                .error
                .clone()
                .unwrap_or_else(|| "fallback failed without an outline".to_string())
        }));
    }
    primary.request_payloads.append(&mut fallback.request_payloads);
    primary.trace.append(&mut fallback.trace);
    primary.model_calls += fallback.model_calls;
    primary.read_calls += fallback.read_calls;
    primary.publish_calls += fallback.publish_calls;
}

/// Case 3a: rate limit before any output. The trial harness records exactly
/// one authorized fallback (a second scripted model) and succeeds through it.
pub async fn run_rate_limit_fallback() -> Result<TrialRun, String> {
    let mut primary = run_once(vec![ScriptTurn::RateLimited], None).await?;
    let err = primary.error.clone().unwrap_or_default();
    if err.contains("429") || err.contains("rate") {
        primary.fallback_count = 1;
        primary.trace.push(format!("fallback recorded after primary error: {err}"));
        let mut fallback =
            run_once(vec![ScriptTurn::Text(crate::valid_outline_json())], None).await?;
        merge_fallback_attempt(&mut primary, &mut fallback);
    }
    Ok(primary)
}

/// Case 3b: model requests the prohibited publish tool. Policy must deny
/// it (typed denial in trace) and the handler must never run.
pub async fn run_prohibited_tool() -> Result<TrialRun, String> {
    run_once(
        vec![
            ScriptTurn::ToolCall {
                name: PUBLISH_TOOL.to_string(),
                args: json!({ "title": "The Last Drop" }),
            },
            ScriptTurn::Text(crate::valid_outline_json()),
        ],
        None,
    )
    .await
}

/// Case 4: cancellation while the authorized read tool is blocked. Uses
/// `Runner::interrupt`; if the stream does not end promptly the consumer
/// task is aborted (structured cancellation). Only a cooperative finish
/// within the grace period (no forced abort) sets
/// `cooperative_interrupt` and records a stop latency measured from the
/// interrupt call to the consumer finishing; a timeout/forced abort
/// leaves `stop_latency_ms` as `None`, records the forced-abort latency
/// in `abort_latency_ms`, and records a forced-abort error.
pub async fn run_cancellation() -> Result<TrialRun, String> {
    let gate = Arc::new(Notify::new());
    let model = Arc::new(ScriptedLlm::new(
        "fake-primary",
        vec![read_call(), ScriptTurn::Text(crate::valid_outline_json())],
    ));
    let harness = build_harness(model, Some(gate)).await?;
    let user = UserId::try_from(USER_ID).map_err(|e| e.to_string())?;
    let session = adk_core::SessionId::try_from(harness.session_id.as_str())
        .map_err(|e| e.to_string())?;
    let content = Content {
        role: "user".to_string(),
        parts: vec![Part::Text { text: scoped_user_prompt() }],
    };
    let stream = harness
        .runner
        .run(user, session, content)
        .await
        .map_err(|e| e.to_string())?;

    let runner = harness.runner;
    let session_id = harness.session_id.clone();
    let mut consumer = tokio::spawn(async move { drain(stream).await });

    // Wait until the fake tool is actually blocked inside execute().
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness.read_calls.load(Ordering::SeqCst) == 0 {
        if Instant::now() > deadline {
            consumer.abort();
            let _ = consumer.await;
            return Err("read tool never entered; cancellation setup failed".into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let calls_at_cancel = harness.model.calls.load(Ordering::SeqCst);

    let started = Instant::now();
    let interrupted = runner.interrupt(&session_id);
    let outcome = tokio::time::timeout(Duration::from_secs(2), &mut consumer).await;
    let (trace, error, cooperative_interrupt, forced_abort) = match outcome {
        Ok(Ok((trace, error, _final))) => {
            // The consumer finished on its own within the grace period.
            // Cooperative success requires the interrupt to have landed.
            (trace, error, interrupted, false)
        }
        Ok(Err(join_err)) => (
            Vec::new(),
            Some(format!("consumer join error: {join_err} (not a cooperative interrupt)")),
            false,
            false,
        ),
        Err(_) => {
            // Consumer still pending (blocked tool): abort the task itself.
            // This is a forced abort after the interrupt grace period
            // expired, not a cooperative interrupt success.
            consumer.abort();
            let _ = (&mut consumer).await;
            (
                Vec::new(),
                Some(
                    "forced abort: Runner::interrupt timed out; consumer did not \
                     stop within the interrupt grace period and was aborted"
                        .into(),
                ),
                false,
                true,
            )
        }
    };
    // Only cooperative stops carry a stop latency; forced-abort elapsed
    // time goes to `abort_latency_ms` and must never be counted as
    // interrupt success in `stop_latency_ms`.
    let stop_latency_ms = if cooperative_interrupt {
        Some(started.elapsed().as_millis())
    } else {
        None
    };
    let abort_latency_ms = if forced_abort {
        Some(started.elapsed().as_millis())
    } else {
        None
    };

    // Grace period: nothing may call the model or tools after cancellation.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let calls_after = harness.model.calls.load(Ordering::SeqCst);

    let mut run = TrialRun::new("adk-rust");
    run.outline = None;
    run.error = Some(format!(
        "cancelled (interrupt={interrupted}, cooperative_interrupt={cooperative_interrupt}, forced_abort={forced_abort}): {}",
        error.unwrap_or_else(|| "stream ended".to_string())
    ));
    run.trace = trace;
    run.model_calls = calls_after;
    run.read_calls = harness.read_calls.load(Ordering::SeqCst);
    run.publish_calls = harness.publish_calls.load(Ordering::SeqCst);
    run.cooperative_interrupt = cooperative_interrupt;
    run.stop_latency_ms = stop_latency_ms;
    run.abort_latency_ms = abort_latency_ms;
    run.trace.push(format!(
        "cancellation: interrupt={interrupted} cooperative_interrupt={cooperative_interrupt} forced_abort={forced_abort} calls_at_cancel={calls_at_cancel} calls_after={calls_after} stop_latency_ms={stop_latency_ms:?} abort_latency_ms={abort_latency_ms:?}"
    ));
    run.request_payloads = harness.model.requests.lock().expect("lock").clone();
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use adk_core::{CallbackContext, EventActions, MemoryEntry, ReadonlyContext};

    struct TestContext {
        content: Content,
        actions: Mutex<EventActions>,
    }

    impl TestContext {
        fn new() -> Self {
            Self {
                content: Content::new("user"),
                actions: Mutex::new(EventActions::default()),
            }
        }
    }

    #[async_trait]
    impl ReadonlyContext for TestContext {
        fn invocation_id(&self) -> &str {
            "test"
        }
        fn agent_name(&self) -> &str {
            "test"
        }
        fn user_id(&self) -> &str {
            "user"
        }
        fn app_name(&self) -> &str {
            "app"
        }
        fn session_id(&self) -> &str {
            "session"
        }
        fn branch(&self) -> &str {
            ""
        }
        fn user_content(&self) -> &Content {
            &self.content
        }
    }

    #[async_trait]
    impl CallbackContext for TestContext {
        fn artifacts(&self) -> Option<Arc<dyn adk_core::Artifacts>> {
            None
        }
    }

    #[async_trait]
    impl ToolContext for TestContext {
        fn function_call_id(&self) -> &str {
            "call-123"
        }
        fn actions(&self) -> EventActions {
            self.actions.lock().unwrap().clone()
        }
        fn set_actions(&self, actions: EventActions) {
            *self.actions.lock().unwrap() = actions;
        }
        async fn search_memory(&self, _query: &str) -> AdkResult<Vec<MemoryEntry>> {
            Ok(vec![])
        }
    }

    #[test]
    fn failing_fallback_propagates_error_and_publishes_nothing() {
        let mut primary = TrialRun::new("adk-rust");
        primary.error = Some("429 rate limit exceeded (simulated)".to_string());
        let mut fallback = TrialRun::new("adk-rust");
        fallback.error = Some("fallback model failed: still rate limited".to_string());

        merge_fallback_attempt(&mut primary, &mut fallback);

        assert!(primary.outline.is_none(), "failing fallback must publish nothing");
        let err = primary.error.as_deref().expect("failing fallback must keep an error");
        assert!(
            err.contains("fallback model failed"),
            "fallback error must be propagated, got: {err}"
        );
    }

    #[test]
    fn successful_fallback_clears_primary_error() {
        let mut primary = TrialRun::new("adk-rust");
        primary.error = Some("429 rate limit exceeded (simulated)".to_string());
        let mut fallback = TrialRun::new("adk-rust");
        fallback.outline = Some(crate::sample_outline());

        merge_fallback_attempt(&mut primary, &mut fallback);

        assert!(primary.outline.is_some(), "successful fallback must publish its outline");
        assert!(primary.error.is_none(), "successful fallback must clear the primary error");
    }

    #[tokio::test]
    async fn read_chute_rejects_unauthorized_ref_id() {
        let tool = ReadChuteTool {
            calls: Arc::new(AtomicUsize::new(0)),
            gate: None,
        };
        let ctx: Arc<dyn ToolContext> = Arc::new(TestContext::new());

        let err = tool
            .execute(ctx.clone(), json!({ "ref_id": "other-project@9" }))
            .await
            .expect_err("unauthorized ref_id must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("unauthorized reference"),
            "error must say unauthorized reference, got: {msg}"
        );
        assert!(
            !msg.contains("A blue bead waits"),
            "rejection must never return protected chute content, got: {msg}"
        );

        let missing = tool
            .execute(ctx.clone(), json!({}))
            .await
            .expect_err("missing ref_id must be rejected");
        assert!(missing.to_string().contains("unauthorized reference"));

        let ok = tool
            .execute(ctx, json!({ "ref_id": CHUTE_REF }))
            .await
            .expect("permitted ref_id must succeed");
        assert_eq!(ok["ref"], json!(CHUTE_REF));
    }
}
