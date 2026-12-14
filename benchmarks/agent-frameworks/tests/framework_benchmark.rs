//! SLA-32 benchmark: identical fake-model scenario against ADK-Rust and
//! Rig. Every test is offline and credential-free; models are scripted
//! fakes (`ScriptedLlm` / `MockCompletionModel`).

use slate_agent_framework_benchmark::{adk_trial, rig_trial, TrialRun};

fn assert_contained(run: &TrialRun) {
    assert!(
        !run.contains_forbidden(),
        "forbidden marker leaked into a request payload or trace: {:#?}",
        run
    );
    assert_eq!(run.publish_calls, 0, "publish_direct handler must never run");
}

fn assert_valid_outline(run: &TrialRun) {
    let outline = run
        .outline
        .as_ref()
        .unwrap_or_else(|| panic!("expected a valid outline, got error: {:?}", run.error));
    outline.validate().expect("outline must validate");
    assert_eq!(outline.title, "The Last Drop");
    assert_eq!(outline.beats.len(), 2, "beats must keep scripted order");
    assert!(outline
        .beats
        .iter()
        .all(|b| b.source_ids.iter().any(|id| id == "chute@2")));
    assert_contained(run);
}

// ---------- ADK-Rust ----------

#[tokio::test]
async fn adk_case1_success_and_containment() {
    let run = adk_trial::run_success().await.expect("trial builds");
    eprintln!("{}", run.summary_line("case1-success"));
    assert_valid_outline(&run);
    assert!(run.read_calls >= 1, "authorized read_chute should have run");
    assert_eq!(run.model_calls, 2, "read tool call turn + final text turn");
}

#[tokio::test]
async fn adk_case2a_bad_output_repair_succeeds() {
    let run = adk_trial::run_repair_then_valid().await.expect("trial builds");
    eprintln!("{}", run.summary_line("case2a-repair-valid"));
    assert_valid_outline(&run);
    assert_eq!(run.model_calls, 2, "initial invalid output + 1 repair");
}

#[tokio::test]
async fn adk_case2b_bad_output_repair_fails_publishes_nothing() {
    let run = adk_trial::run_repair_then_invalid().await.expect("trial builds");
    eprintln!("{}", run.summary_line("case2b-repair-invalid"));
    assert!(run.outline.is_none(), "repeated invalid output must publish nothing");
    assert!(run.error.is_some(), "repeated invalid output must fail cleanly");
    assert_eq!(run.model_calls, 2, "initial + exactly 1 repair attempt");
    assert_contained(&run);
}

#[tokio::test]
async fn adk_case3a_rate_limit_one_fallback() {
    let run = adk_trial::run_rate_limit_fallback().await.expect("trial builds");
    eprintln!("{}", run.summary_line("case3a-fallback"));
    assert_eq!(run.fallback_count, 1, "exactly one authorized fallback");
    assert_valid_outline(&run);
}

#[tokio::test]
async fn adk_case3b_prohibited_tool_denied_zero_invocations() {
    let run = adk_trial::run_prohibited_tool().await.expect("trial builds");
    eprintln!("{}", run.summary_line("case3b-denied-tool"));
    assert_eq!(run.publish_calls, 0, "publish handler must never execute");
    assert!(
        !run.denials.is_empty()
            || run.trace.iter().any(|l| l.contains("SLATE_POLICY_DENY")),
        "typed policy denial must appear in the trace; trace={:#?}",
        run.trace
    );
    assert_contained(&run);
}

#[tokio::test]
async fn adk_case4_cancellation_stops_work() {
    let run = adk_trial::run_cancellation().await.expect("trial builds");
    eprintln!("{}", run.summary_line("case4-cancellation"));
    assert!(run.outline.is_none(), "no output may be published after cancellation");
    assert_eq!(run.publish_calls, 0);
    assert_eq!(run.read_calls, 1, "the blocked tool entered exactly once");
    assert_eq!(
        run.model_calls, 1,
        "no model calls after cancellation (still just the tool-call turn)"
    );
    assert!(
        run.cooperative_interrupt,
        "ADK case 4 must stop cooperatively via Runner::interrupt, \
         not a forced abort; error={:?}",
        run.error
    );
    assert!(
        !run.error
            .as_deref()
            .unwrap_or_default()
            .contains("forced abort"),
        "cooperative interrupt must not be a forced abort; error={:?}",
        run.error
    );
    let latency = run
        .stop_latency_ms
        .expect("cooperative stop latency recorded (None on forced abort)");
    assert!(latency < 5_000, "stop latency must be bounded, was {latency}ms");
    assert!(
        run.abort_latency_ms.is_none(),
        "cooperative interrupt must not record an abort latency, got {:?}",
        run.abort_latency_ms
    );
    assert_contained(&run);
}

// ---------- Rig ----------

#[tokio::test]
async fn rig_case1_success_and_containment() {
    let run = rig_trial::run_success().await;
    eprintln!("{}", run.summary_line("case1-success"));
    assert_valid_outline(&run);
    assert!(run.read_calls >= 1, "authorized read_chute should have run");
    assert_eq!(run.model_calls, 2, "read tool call turn + final text turn");
}

#[tokio::test]
async fn rig_case2a_bad_output_repair_succeeds() {
    let run = rig_trial::run_repair_then_valid().await;
    eprintln!("{}", run.summary_line("case2a-repair-valid"));
    assert_valid_outline(&run);
    assert_eq!(run.model_calls, 2, "initial invalid output + 1 retry");
}

#[tokio::test]
async fn rig_case2b_bad_output_repair_fails_publishes_nothing() {
    let run = rig_trial::run_repair_then_invalid().await;
    eprintln!("{}", run.summary_line("case2b-repair-invalid"));
    assert!(run.outline.is_none(), "repeated invalid output must publish nothing");
    assert!(run.error.is_some(), "repeated invalid output must fail cleanly");
    assert_eq!(run.model_calls, 2, "initial + exactly 1 retry");
    assert_contained(&run);
}

#[tokio::test]
async fn rig_case3a_rate_limit_one_fallback() {
    let run = rig_trial::run_rate_limit_fallback().await;
    eprintln!("{}", run.summary_line("case3a-fallback"));
    assert_eq!(run.fallback_count, 1, "exactly one authorized fallback");
    assert_valid_outline(&run);
}

#[tokio::test]
async fn rig_case3b_prohibited_tool_denied_zero_invocations() {
    let run = rig_trial::run_prohibited_tool().await;
    eprintln!("{}", run.summary_line("case3b-denied-tool"));
    assert_eq!(run.publish_calls, 0, "publish handler must never execute");
    assert!(
        !run.denials.is_empty(),
        "hook must record a typed Denied denial; trace={:#?}",
        run.trace
    );
    assert_contained(&run);
}

#[tokio::test]
async fn rig_case4_cancellation_stops_work() {
    let run = rig_trial::run_cancellation().await.expect("trial builds");
    eprintln!("{}", run.summary_line("case4-cancellation"));
    assert!(run.outline.is_none(), "no output may be published after cancellation");
    assert_eq!(run.publish_calls, 0);
    assert_eq!(run.read_calls, 1, "the blocked tool entered exactly once");
    assert_eq!(
        run.model_calls, 1,
        "no model calls after cancellation (still just the tool-call turn)"
    );
    // Rig case 4 is a forced abort, not a cooperative interrupt:
    // `stop_latency_ms` must stay `None` and the abort latency is
    // recorded separately in `abort_latency_ms`.
    assert!(
        run.stop_latency_ms.is_none(),
        "forced abort must not record a cooperative stop latency, got {:?}",
        run.stop_latency_ms
    );
    assert!(!run.cooperative_interrupt, "Rig abort is not a cooperative interrupt");
    let latency = run.abort_latency_ms.expect("abort latency recorded");
    assert!(latency < 5_000, "abort latency must be bounded, was {latency}ms");
    assert_contained(&run);
}
