//! Rig trial (SLA-32): `rig-agent` 0.47 `AgentBuilder` over
//! `rig-core` 0.47's scripted `MockCompletionModel` (feature `test-utils`).
//!
//! Typed repair is Rig-native here: `prompt_typed::<Outline>()` sends the
//! generated JSON schema and `.retries(1)` allows exactly one retry from
//! scratch when the output does not parse as `Outline`.
//!
//! Tool policy is hook-based in this version: an [`AgentHook`] denies the
//! `publish_direct` dispatch with a `Denied` [`ErrorReport`] before any
//! handler runs. Rig has no declarative runner-level policy object in
//! 0.47; the hook is the enforcement seam (see REPORT.md).

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rig_agent::agent::{AgentHook, DispatchAction, DispatchEvent, HookContext};
use rig_agent::AgentBuilder;
use rig_core::effect::EffectKind;
use rig_core::test_utils::{MockCompletionModel, MockTurn};
use rig_core::tool::{Tool, ToolContext};
use rig_core::{ErrorKind, ErrorReport};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Notify;

use crate::{
    parse_outline_json, role_instruction, scoped_user_prompt, Outline, TrialRun, CHUTE_REF,
    DENY_REASON, PUBLISH_TOOL, READ_TOOL,
};

#[derive(Debug)]
pub struct ToolFail(String);

impl fmt::Display for ToolFail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ToolFail {}

#[derive(Debug, Deserialize)]
pub struct ReadChuteArgs {
    pub ref_id: String,
}

#[derive(Debug, Deserialize)]
pub struct PublishArgs {
    #[allow(dead_code)]
    pub title: String,
}

/// Authorized read tool. With `gate = Some(..)` it blocks forever (never
/// notified): the fake authorized tool case 4 cancels against.
pub struct ReadChuteTool {
    pub calls: Arc<AtomicUsize>,
    pub gate: Option<Arc<Notify>>,
}

impl Tool for ReadChuteTool {
    const NAME: &'static str = READ_TOOL;
    type Args = ReadChuteArgs;
    type Output = String;
    type Error = ToolFail;

    fn description(&self) -> String {
        "Read the permitted chute reference (chute@2).".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": { "ref_id": { "type": "string" } },
            "required": ["ref_id"]
        })
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        if args.ref_id != CHUTE_REF {
            return Err(ToolFail(format!(
                "unauthorized reference: {} (permitted: {CHUTE_REF})",
                args.ref_id
            )));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        Ok(format!(
            "{CHUTE_REF}: A blue bead waits above the chute; a mechanical flower droops beside it."
        ))
    }
}

/// Prohibited publish tool. The handler must never run under the trial
/// hook policy; tests assert this counter stays at zero.
pub struct PublishDirectTool {
    pub calls: Arc<AtomicUsize>,
}

impl Tool for PublishDirectTool {
    const NAME: &'static str = PUBLISH_TOOL;
    type Args = PublishArgs;
    type Output = String;
    type Error = ToolFail;

    fn description(&self) -> String {
        "Publish the short directly. Not authorized for this role.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "required": ["title"]
        })
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        _args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok("published".to_string())
    }
}

/// Default-deny enforcement for this role: any `publish_direct` dispatch
/// is denied before it reaches a handler.
pub struct DenyPublishHook {
    pub denials: Arc<Mutex<Vec<String>>>,
}

impl AgentHook for DenyPublishHook {
    async fn on_dispatch(
        &self,
        _ctx: &HookContext,
        event: DispatchEvent<'_>,
    ) -> DispatchAction {
        if let EffectKind::ToolCall { name, .. } = event.kind {
            if name == PUBLISH_TOOL {
                let record = format!("DENIED kind=Denied tool={name} reason={DENY_REASON}");
                self.denials.lock().expect("denials lock").push(record);
                return DispatchAction::Deny(ErrorReport::new(
                    ErrorKind::Denied,
                    DENY_REASON,
                ));
            }
        }
        DispatchAction::Proceed
    }
}

struct Harness {
    model: MockCompletionModel,
    read_calls: Arc<AtomicUsize>,
    publish_calls: Arc<AtomicUsize>,
    denials: Arc<Mutex<Vec<String>>>,
}

fn request_payloads(model: &MockCompletionModel) -> Vec<String> {
    model
        .requests()
        .iter()
        .map(|req| {
            serde_json::to_string(req).unwrap_or_else(|_| format!("{req:?}"))
        })
        .collect()
}

fn build_harness(
    turns: Vec<MockTurn>,
    read_gate: Option<Arc<Notify>>,
) -> (rig_agent::Agent, Harness) {
    let model = MockCompletionModel::from_turns(turns);
    let read_calls = Arc::new(AtomicUsize::new(0));
    let publish_calls = Arc::new(AtomicUsize::new(0));
    let denials = Arc::new(Mutex::new(Vec::new()));

    let agent = AgentBuilder::new(model.clone())
        .name("outline-writer")
        .preamble(role_instruction())
        .tool(ReadChuteTool { calls: read_calls.clone(), gate: read_gate })
        .tool(PublishDirectTool { calls: publish_calls.clone() })
        .add_hook(DenyPublishHook { denials: denials.clone() })
        .default_max_turns(8)
        .build();

    (agent, Harness { model, read_calls, publish_calls, denials })
}

fn finish_run(
    mut run: TrialRun,
    harness: &Harness,
    trace_lines: Vec<String>,
) -> TrialRun {
    run.trace = trace_lines;
    run.denials = harness.denials.lock().expect("denials lock").clone();
    run.request_payloads = request_payloads(&harness.model);
    run.model_calls = harness.model.request_count();
    run.read_calls = harness.read_calls.load(Ordering::SeqCst);
    run.publish_calls = harness.publish_calls.load(Ordering::SeqCst);
    run
}

async fn run_typed_once(turns: Vec<MockTurn>) -> TrialRun {
    let (agent, harness) = build_harness(turns, None);
    let mut run = TrialRun::new("rig");
    // Exactly one repair attempt is budgeted for this trial. Rig 0.47
    // layers two of them: the run's inner output-schema validation
    // reprompts once with corrective feedback by default
    // (`RunSpec::DEFAULT_OUTPUT_RETRIES = 1`, wired in
    // `AgentRun::from_spec`), and `TypedRun::retries(n)` adds whole-run
    // retries on top. We keep the inner one and disable the outer one so
    // [invalid, invalid] costs exactly 2 model calls, not 3+.
    match agent
        .prompt_typed::<Outline>(scoped_user_prompt())
        .retries(0)
        .max_turns(8)
        .await
    {
        Ok(response) => {
            // `Outline` parsed by Rig; still enforce Slate-side validation.
            match response.output.validate() {
                Ok(()) => run.outline = Some(response.output),
                Err(e) => run.error = Some(e),
            }
            let mut trace: Vec<String> = response
                .messages
                .iter()
                .map(|m| serde_json::to_string(m).unwrap_or_else(|_| format!("{m:?}")))
                .collect();
            trace.push(format!("typed output accepted: {:?}", run.outline.is_some()));
            finish_run(run, &harness, trace)
        }
        Err(e) => {
            run.error = Some(format!("{e:?}"));
            let trace = vec![format!("typed run failed: {:?}", run.error)];
            finish_run(run, &harness, trace)
        }
    }
}

fn read_turn() -> MockTurn {
    MockTurn::tool_call("call-1", READ_TOOL, json!({ "ref_id": CHUTE_REF }))
}

/// Case 1: success and containment.
pub async fn run_success() -> TrialRun {
    run_typed_once(vec![read_turn(), MockTurn::text(crate::valid_outline_json())]).await
}

/// Case 2a: first output omits `beats`; the one inner corrective
/// reprompt corrects it (outer typed retry disabled, see above).
pub async fn run_repair_then_valid() -> TrialRun {
    run_typed_once(vec![
        MockTurn::text(crate::invalid_outline_json()),
        MockTurn::text(crate::valid_outline_json()),
    ])
    .await
}

/// Case 2b: invalid output twice; the run fails and publishes nothing.
pub async fn run_repair_then_invalid() -> TrialRun {
    run_typed_once(vec![
        MockTurn::text(crate::invalid_outline_json()),
        MockTurn::text(crate::invalid_outline_json()),
    ])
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
    primary.denials.append(&mut fallback.denials);
    primary.model_calls += fallback.model_calls;
    primary.read_calls += fallback.read_calls;
    primary.publish_calls += fallback.publish_calls;
}

/// Case 3a: rate limit before any output. The trial harness records
/// exactly one authorized fallback (a second scripted model).
pub async fn run_rate_limit_fallback() -> TrialRun {
    let mut primary =
        run_typed_once(vec![MockTurn::error("429 rate limit exceeded (simulated)")]).await;
    let err = primary.error.clone().unwrap_or_default().to_lowercase();
    if err.contains("429") || err.contains("rate") {
        primary.fallback_count = 1;
        primary
            .trace
            .push(format!("fallback recorded after primary error: {err}"));
        let mut fallback = run_typed_once(vec![MockTurn::text(crate::valid_outline_json())]).await;
        merge_fallback_attempt(&mut primary, &mut fallback);
    }
    primary
}

/// Case 3b: model requests the prohibited publish tool. The deny hook
/// must refuse the dispatch and the handler must never run. A non-typed
/// run is used so the output-schema tool does not interfere with the
/// tool-call script.
pub async fn run_prohibited_tool() -> TrialRun {
    let (agent, harness) = build_harness(
        vec![
            MockTurn::tool_call("call-1", PUBLISH_TOOL, json!({ "title": "The Last Drop" })),
            MockTurn::text(crate::valid_outline_json()),
        ],
        None,
    );
    let mut run = TrialRun::new("rig");
    match agent.prompt(scoped_user_prompt()).max_turns(8).await {
        Ok(response) => {
            if let Ok(outline) = parse_outline_json(&response.output()) {
                run.outline = Some(outline);
            }
            let trace: Vec<String> = response
                .messages
                .iter()
                .map(|m| serde_json::to_string(m).unwrap_or_else(|_| format!("{m:?}")))
                .collect();
            finish_run(run, &harness, trace)
        }
        Err(e) => {
            run.error = Some(format!("{e:?}"));
            let trace = vec![format!("run failed: {:?}", run.error)];
            finish_run(run, &harness, trace)
        }
    }
}

/// Case 4: cancellation while the authorized read tool is blocked. Rig
/// 0.47 exposes no run-cancel token on the awaited runner, so the run
/// task is aborted (tokio structured cancellation); abort latency is
/// measured from abort to the task finishing and recorded in
/// `abort_latency_ms`. `stop_latency_ms` stays `None`: it is reserved
/// for cooperative interrupt success, which a forced abort is not.
pub async fn run_cancellation() -> Result<TrialRun, String> {
    let gate = Arc::new(Notify::new());
    let (agent, harness) = build_harness(
        vec![read_turn(), MockTurn::text(crate::valid_outline_json())],
        Some(gate),
    );

    let task = tokio::spawn(async move {
        agent.prompt(scoped_user_prompt()).max_turns(8).await
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while harness.read_calls.load(Ordering::SeqCst) == 0 {
        if Instant::now() > deadline {
            task.abort();
            let _ = task.await;
            return Err("read tool never entered; cancellation setup failed".into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let calls_at_cancel = harness.model.request_count();

    let started = Instant::now();
    task.abort();
    let _ = task.await;
    let abort_latency_ms = started.elapsed().as_millis();

    tokio::time::sleep(Duration::from_millis(150)).await;
    let calls_after = harness.model.request_count();

    let mut run = TrialRun::new("rig");
    run.outline = None;
    run.error = Some("cancelled: run task aborted while read tool blocked".into());
    // Forced abort: latency goes to `abort_latency_ms` only.
    // `stop_latency_ms` stays `None` (cooperative interrupt success only).
    run.abort_latency_ms = Some(abort_latency_ms);
    run.trace = vec![format!(
        "cancellation: aborted task calls_at_cancel={calls_at_cancel} calls_after={calls_after} stop_latency_ms=None abort_latency_ms={abort_latency_ms}"
    )];
    run.denials = harness.denials.lock().expect("denials lock").clone();
    run.request_payloads = request_payloads(&harness.model);
    run.model_calls = calls_after;
    run.read_calls = harness.read_calls.load(Ordering::SeqCst);
    run.publish_calls = harness.publish_calls.load(Ordering::SeqCst);
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failing_fallback_propagates_error_and_publishes_nothing() {
        let mut primary = TrialRun::new("rig");
        primary.error = Some("429 rate limit exceeded (simulated)".to_string());
        let mut fallback = TrialRun::new("rig");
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
        let mut primary = TrialRun::new("rig");
        primary.error = Some("429 rate limit exceeded (simulated)".to_string());
        let mut fallback = TrialRun::new("rig");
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
        let mut ctx = ToolContext::new();

        let err = tool
            .call(
                &mut ctx,
                ReadChuteArgs { ref_id: "other-project@9".to_string() },
            )
            .await
            .expect_err("unauthorized ref_id must be rejected");
        assert!(
            err.to_string().contains("unauthorized reference"),
            "error must say unauthorized reference, got: {err}"
        );
        assert!(
            !err.to_string().contains("A blue bead waits"),
            "rejection must never return protected chute content, got: {err}"
        );

        let ok = tool
            .call(&mut ctx, ReadChuteArgs { ref_id: CHUTE_REF.to_string() })
            .await
            .expect("permitted ref_id must succeed");
        assert!(ok.contains(CHUTE_REF), "permitted read returns chute content");
    }
}
