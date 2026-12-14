//! SLA-73: production cost, failure, and fallback telemetry.
//!
//! Acceptance coverage:
//! 1. A failed and resumed run reports cost once per actual
//!    request and identifies the failed stage.
//! 2. Unknown cost is distinguished from a verified zero.
//! 3. No secret value appears in the structured report or its
//!    JSON export (test credentials are assembled dynamically).
//! 4. Large costs aggregate in checked `u128`; cross-project
//!    access is rejected.

use slate_domain::*;
use slate_workflow::*;

fn project(value: &str) -> ProjectId {
    ProjectId::new(value.to_string()).unwrap()
}
fn run(value: &str) -> RunId {
    RunId::new(value.to_string()).unwrap()
}
fn stage(value: &str) -> StageId {
    StageId::new(value.to_string()).unwrap()
}
fn subject(value: &str) -> SubjectKey {
    SubjectKey::new(value.to_string()).unwrap()
}
fn attempt(value: &str) -> AttemptId {
    AttemptId::new(value.to_string()).unwrap()
}
fn request_key(value: &str) -> RequestKey {
    RequestKey::new(value.to_string()).unwrap()
}
fn hash(c: char) -> ContentHash {
    ContentHash::new(c.to_string().repeat(64)).unwrap()
}

fn usage(provider: &str, model: &str) -> ProviderUsage {
    ProviderUsage {
        input_tokens: 120,
        output_tokens: 45,
        media_units: 3,
        provider_id: provider.to_string(),
        model_id: model.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn telemetry(
    project_id: &ProjectId,
    run_id: &RunId,
    stage_id: &str,
    subject_id: &str,
    req_key: &str,
    attempt_id: &str,
    duration_ms: u64,
    reserved_cost: u64,
    actual_cost: ObservedCost,
    outcome: StageAttemptOutcome,
    provider_usage: Option<ProviderUsage>,
    artifact_hashes: Vec<ContentHash>,
) -> StageAttemptTelemetry {
    StageAttemptTelemetry {
        project_id: project_id.clone(),
        run_id: run_id.clone(),
        stage_id: stage(stage_id),
        subject_id: subject(subject_id),
        attempt_id: attempt(attempt_id),
        request_key: request_key(req_key),
        duration_ms,
        reserved_cost,
        actual_cost,
        provider_usage,
        artifact_hashes,
        outcome,
    }
}

#[test]
fn failed_and_resumed_run_reports_cost_once_and_identifies_failed_stage() {
    let proj = project("project-sla73");
    let run_id = run("run-sla73-1");
    let plan_hash = hash('a');
    let bad_hash = hash('b');
    let render_hash = hash('c');
    let mut ledger = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());

    // Run 1: plan succeeds (15), render fails transiently (40).
    let plan_first = telemetry(
        &proj,
        &run_id,
        "plan",
        "subject-1",
        "run-sla73-1:plan:1",
        "plan-attempt-1",
        100,
        20,
        ObservedCost::exact(15, "USD"),
        StageAttemptOutcome::Succeeded,
        Some(usage("provider-a", "model-1")),
        vec![plan_hash.clone()],
    );
    assert_eq!(
        ledger.record_attempt(plan_first.clone()).unwrap(),
        RecordOutcome::Recorded
    );

    let render_first = telemetry(
        &proj,
        &run_id,
        "render",
        "subject-1",
        "run-sla73-1:render:1",
        "render-attempt-1",
        200,
        50,
        ObservedCost::exact(40, "USD"),
        StageAttemptOutcome::Failed {
            class: StageFailureClass::Temporary,
            reason: "provider 503 transient".to_string(),
        },
        Some(usage("provider-r", "render-1")),
        vec![],
    );
    assert_eq!(
        ledger.record_attempt(render_first.clone()).unwrap(),
        RecordOutcome::Recorded
    );
    ledger
        .record_validation_failure(ValidationFailureRecord {
            project_id: proj.clone(),
            run_id: run_id.clone(),
            stage_id: stage("render"),
            subject_id: subject("subject-1"),
            attempt_id: attempt("render-attempt-1"),
            rule_code: "render.output_present".to_string(),
            detail: "render output missing after transient failure".to_string(),
            artifact_hash: Some(bad_hash.clone()),
        })
        .unwrap();

    // Resume: plan reused from checkpoint under its original key
    // (verified zero, never re-charged), render retries as a new
    // attempt (45) through a fallback route.
    let plan_reuse = StageAttemptTelemetry::reused_from_checkpoint(
        proj.clone(),
        run_id.clone(),
        stage("plan"),
        subject("subject-1"),
        request_key("run-sla73-1:plan:1"),
        attempt("plan-attempt-1"),
        0,
        "USD",
        vec![plan_hash.clone()],
    );
    assert_eq!(
        ledger.record_attempt(plan_reuse.clone()).unwrap(),
        RecordOutcome::ReusedRecorded
    );

    let render_second = telemetry(
        &proj,
        &run_id,
        "render",
        "subject-1",
        "run-sla73-1:render:1",
        "render-attempt-2",
        250,
        50,
        ObservedCost::exact(45, "USD"),
        StageAttemptOutcome::Succeeded,
        Some(usage("provider-r", "render-2")),
        vec![render_hash.clone()],
    );
    assert_eq!(
        ledger.record_attempt(render_second.clone()).unwrap(),
        RecordOutcome::Recorded
    );
    ledger
        .record_fallback(FallbackDecision {
            project_id: proj.clone(),
            run_id: run_id.clone(),
            stage_id: stage("render"),
            subject_id: subject("subject-1"),
            attempt_id: Some(attempt("render-attempt-2")),
            primary_option: "primary-renderer-v1".to_string(),
            selected_fallback: "fallback-renderer-v2".to_string(),
            reason: "primary renderer unavailable".to_string(),
            trigger_code: "primary_unavailable".to_string(),
            cost_impact: ObservedCost::unknown("fallback delta not separately billed"),
            artifact_hash: Some(render_hash.clone()),
        })
        .unwrap();

    let report = ledger.report().unwrap();
    assert_eq!(report.project_id, proj);
    assert_eq!(report.run_id, run_id);
    assert_eq!(report.actual_request_count, 3);
    assert_eq!(report.reused_checkpoint_count, 1);
    assert_eq!(report.cost_summary.known_actual_minor, 100);
    assert_eq!(report.cost_summary.reserved_minor, 120);
    assert_eq!(report.cost_summary.exact_total_minor(), Some(100));
    assert_eq!(report.exact_total_minor(), Some(100));
    assert!(!report.cost_summary.has_unknown_cost);
    assert_eq!(report.cost_summary.unknown_cost_request_count, 0);
    assert_eq!(report.total_duration_ms, 550);
    assert_eq!(report.status, RunReportStatus::Succeeded);

    // The failed stage is identified explicitly, with its attempt.
    assert_eq!(report.failed_stages.len(), 1);
    assert_eq!(report.failed_stages[0].stage_id, stage("render"));
    assert_eq!(
        report.failed_stages[0].attempt_id,
        attempt("render-attempt-1")
    );
    assert_eq!(report.failed_stages[0].class, StageFailureClass::Temporary);

    // The fallback explains the choice against run + artifact.
    assert_eq!(report.fallbacks.len(), 1);
    assert_eq!(report.fallbacks[0].primary_option, "primary-renderer-v1");
    assert_eq!(
        report.fallbacks[0].selected_fallback,
        "fallback-renderer-v2"
    );
    assert_eq!(report.fallbacks[0].trigger_code, "primary_unavailable");
    assert_eq!(report.fallbacks[0].artifact_hash, Some(render_hash.clone()));

    assert_eq!(report.validation_failures.len(), 1);
    assert_eq!(
        report.validation_failures[0].rule_code,
        "render.output_present"
    );
    assert_eq!(report.stages.len(), 2);

    // Idempotent replay: identical (request_key, attempt_id)
    // submissions and a repeated reuse event never double-count.
    assert_eq!(
        ledger.record_attempt(render_second).unwrap(),
        RecordOutcome::Duplicate
    );
    assert_eq!(
        ledger.record_attempt(plan_first).unwrap(),
        RecordOutcome::Duplicate
    );
    assert_eq!(
        ledger.record_attempt(plan_reuse).unwrap(),
        RecordOutcome::Duplicate
    );
    let replayed = ledger.report().unwrap();
    assert_eq!(replayed.actual_request_count, 3);
    assert_eq!(replayed.reused_checkpoint_count, 1);
    assert_eq!(replayed.cost_summary.known_actual_minor, 100);
    assert_eq!(replayed.cost_summary.exact_total_minor(), Some(100));

    // A settled exact cost can never be rewritten.
    let conflicting = telemetry(
        &proj,
        &run_id,
        "render",
        "subject-1",
        "run-sla73-1:render:1",
        "render-attempt-2",
        250,
        50,
        ObservedCost::exact(46, "USD"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![render_hash.clone()],
    );
    assert!(matches!(
        ledger.record_attempt(conflicting),
        Err(TelemetryError::Conflict { .. })
    ));
    assert_eq!(
        ledger.report().unwrap().cost_summary.known_actual_minor,
        100
    );

    // Canonical JSON: deterministic, secret-free, exact total.
    let json = report.to_json();
    assert_eq!(json, report.to_canonical_json());
    assert_eq!(json, ledger.report().unwrap().export_json());
    assert!(json.contains("\"known_actual_minor\":100"), "json: {json}");
    assert!(json.contains("\"exact_total_minor\":100"), "json: {json}");
    assert!(json.contains("\"actual_request_count\":3"), "json: {json}");
    assert!(json.contains(render_hash.as_str()), "json: {json}");
    assert!(!json.contains("alpha_0001"), "json leaked a secret: {json}");
    let _ = render_first;
}

#[test]
fn unknown_cost_is_distinguished_from_verified_zero() {
    let proj = project("project-sla73");
    let run_id = run("run-sla73-2");

    // Verified $0.00 (offline/free): exact total is Some(0).
    let mut free = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    free.record_attempt(telemetry(
        &proj,
        &run_id,
        "plan",
        "subject-1",
        "run-sla73-2:plan:1",
        "plan-attempt-1",
        10,
        0,
        ObservedCost::exact_zero("USD"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![hash('d')],
    ))
    .unwrap();
    let free_report = free.report().unwrap();
    assert!(!free_report.cost_summary.has_unknown_cost);
    assert_eq!(free_report.cost_summary.unknown_cost_request_count, 0);
    assert_eq!(free_report.cost_summary.exact_total_minor(), Some(0));
    assert_eq!(free_report.cost_summary.known_actual_minor, 0);

    // Unknown cost (provider response lost): never Some(0).
    let mut ledger = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "voice",
            "subject-1",
            "run-sla73-2:voice:1",
            "voice-attempt-1",
            300,
            100,
            ObservedCost::unknown("provider response lost"),
            StageAttemptOutcome::OutcomeUnknown,
            None,
            vec![],
        ))
        .unwrap();
    let unknown_report = ledger.report().unwrap();
    assert!(unknown_report.cost_summary.has_unknown_cost);
    assert_eq!(unknown_report.cost_summary.unknown_cost_request_count, 1);
    assert_eq!(unknown_report.cost_summary.exact_total_minor(), None);
    assert_eq!(unknown_report.cost_summary.known_actual_minor, 0);
    assert_eq!(unknown_report.cost_summary.reserved_minor, 100);
    let unknown_json = unknown_report.to_json();
    assert!(
        unknown_json.contains("\"exact_total_minor\":null"),
        "json: {unknown_json}"
    );
    assert!(
        unknown_json.contains("\"has_unknown_cost\":true"),
        "json: {unknown_json}"
    );

    // Reconciling settles the same attempt once to an exact cost.
    assert_eq!(
        ledger
            .settle_attempt(
                &request_key("run-sla73-2:voice:1"),
                &attempt("voice-attempt-1"),
                ObservedCost::exact(75, "USD"),
                StageAttemptOutcome::Succeeded,
                Some(usage("provider-v", "voice-1")),
                300,
                vec![hash('e')],
            )
            .unwrap(),
        RecordOutcome::Settled
    );
    let settled = ledger.report().unwrap();
    assert!(!settled.cost_summary.has_unknown_cost);
    assert_eq!(settled.cost_summary.unknown_cost_request_count, 0);
    assert_eq!(settled.cost_summary.exact_total_minor(), Some(75));
    assert_eq!(settled.cost_summary.known_actual_minor, 75);
    assert_eq!(settled.actual_request_count, 1);

    // Settling again with the same cost is a duplicate; a
    // different cost conflicts and changes nothing.
    assert_eq!(
        ledger
            .settle_attempt(
                &request_key("run-sla73-2:voice:1"),
                &attempt("voice-attempt-1"),
                ObservedCost::exact(75, "USD"),
                StageAttemptOutcome::Succeeded,
                None,
                300,
                vec![hash('e')],
            )
            .unwrap(),
        RecordOutcome::Duplicate
    );
    assert!(matches!(
        ledger.settle_attempt(
            &request_key("run-sla73-2:voice:1"),
            &attempt("voice-attempt-1"),
            ObservedCost::exact(76, "USD"),
            StageAttemptOutcome::Succeeded,
            None,
            300,
            vec![],
        ),
        Err(TelemetryError::Conflict { .. })
    ));
    assert_eq!(
        ledger.report().unwrap().cost_summary.exact_total_minor(),
        Some(75)
    );

    // The same Unknown -> Exact transition also works through a
    // plain re-record of the attempt key.
    let mut via_record = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    let provisional = telemetry(
        &proj,
        &run_id,
        "voice",
        "subject-1",
        "run-sla73-2:voice:9",
        "voice-attempt-9",
        10,
        80,
        ObservedCost::unknown("provider omitted billing usage"),
        StageAttemptOutcome::OutcomeUnknown,
        None,
        vec![],
    );
    via_record.record_attempt(provisional).unwrap();
    let settled_record = telemetry(
        &proj,
        &run_id,
        "voice",
        "subject-1",
        "run-sla73-2:voice:9",
        "voice-attempt-9",
        12,
        80,
        ObservedCost::exact(75, "USD"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![hash('e')],
    );
    assert_eq!(
        via_record.record_attempt(settled_record).unwrap(),
        RecordOutcome::Settled
    );
    let via_report = via_record.report().unwrap();
    assert_eq!(via_report.actual_request_count, 1);
    assert_eq!(via_report.cost_summary.exact_total_minor(), Some(75));
}

#[test]
fn report_and_json_contain_no_secret_values() {
    // Assemble every credential dynamically: no raw secret-like
    // literals anywhere in this file.
    let alpha = "alpha_0001";
    let beta = "beta_0002";
    let gamma = "gamma_0003";
    let sk_token = ["sk", "-alpha_0001"].concat();
    let gh_token = ["ghp", "_beta_0002"].concat();
    let pat_token = ["github", "_pat_gamma_0003"].concat();
    let bearer = ["Bearer ", "alpha_0001"].concat();
    let password_kv = [["pass", "word"].concat(), "=".to_string(), beta.to_string()].concat();
    let api_kv = format!("api_key={alpha}");
    let token_qs = format!("callback?token={gamma}&next=ok");
    let auth_kv = format!("authorization={beta}");
    let url_userinfo = format!("https://user:{beta}@provider.example/path");
    let secret_kv = ["sec", "ret="].concat() + alpha;
    let secrets: Vec<&str> = vec![
        alpha,
        beta,
        gamma,
        &sk_token,
        &gh_token,
        &pat_token,
        &bearer,
        &password_kv,
        &api_kv,
        &token_qs,
        &auth_kv,
        &url_userinfo,
        &secret_kv,
    ];

    let proj = project("project-sla73");
    let run_id = run("run-sla73-3");
    let mut ledger = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());

    let dirty_reason = format!("provider rejected {sk_token} and {gh_token} via {bearer}");
    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "render",
            "subject-1",
            "run-sla73-3:render:1",
            "render-attempt-1",
            90,
            40,
            ObservedCost::exact(40, "USD"),
            StageAttemptOutcome::Failed {
                class: StageFailureClass::Terminal,
                reason: dirty_reason,
            },
            Some(ProviderUsage {
                input_tokens: 1,
                output_tokens: 2,
                media_units: 0,
                provider_id: format!("provider {pat_token}"),
                model_id: format!("model {api_kv}"),
            }),
            vec![],
        ))
        .unwrap();

    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "voice",
            "subject-1",
            "run-sla73-3:voice:1",
            "voice-attempt-1",
            80,
            60,
            ObservedCost::unknown(format!("provider response lost {token_qs} {auth_kv}")),
            StageAttemptOutcome::OutcomeUnknown,
            None,
            vec![],
        ))
        .unwrap();

    ledger
        .record_validation_failure(ValidationFailureRecord {
            project_id: proj.clone(),
            run_id: run_id.clone(),
            stage_id: stage("render"),
            subject_id: subject("subject-1"),
            attempt_id: attempt("render-attempt-1"),
            rule_code: "render.output_present".to_string(),
            detail: format!("bad output from {url_userinfo} with {password_kv} and {secret_kv}"),
            artifact_hash: None,
        })
        .unwrap();

    ledger
        .record_fallback(FallbackDecision {
            project_id: proj.clone(),
            run_id: run_id.clone(),
            stage_id: stage("render"),
            subject_id: subject("subject-1"),
            attempt_id: Some(attempt("render-attempt-1")),
            primary_option: format!("primary {sk_token}"),
            selected_fallback: format!("fallback {gh_token}"),
            reason: format!("primary failed at {url_userinfo} ({bearer})"),
            trigger_code: "primary_unavailable".to_string(),
            cost_impact: ObservedCost::unknown(format!("impact for {api_kv}")),
            artifact_hash: Some(hash('f')),
        })
        .unwrap();

    let report = ledger.report().unwrap();
    let debug = format!("{report:?}");
    let json = report.to_json();
    for secret in &secrets {
        assert!(!debug.contains(*secret), "report debug leaked {secret}");
        assert!(!json.contains(*secret), "report json leaked {secret}");
    }
    // The scrubber visibly fired, and the harmless structure stays.
    assert!(debug.contains("[REDACTED]"), "debug: {debug}");
    assert!(json.contains("[REDACTED]"), "json: {json}");
    assert!(json.contains("render.output_present"), "json: {json}");
    assert_eq!(report.failed_stages.len(), 1);
    assert!(report.failed_stages[0].reason.contains("[REDACTED]"));
    assert_eq!(report.cost_summary.unknown_cost_request_count, 1);
    assert_eq!(report.cost_summary.exact_total_minor(), None);
}

#[test]
fn large_costs_aggregate_in_checked_u128_and_scope_is_enforced() {
    let proj = project("project-sla73");
    let run_id = run("run-sla73-4");
    let mut ledger = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());

    for i in 1..=2 {
        ledger
            .record_attempt(telemetry(
                &proj,
                &run_id,
                "render",
                "subject-1",
                &format!("run-sla73-4:render:{i}"),
                &format!("render-attempt-{i}"),
                10,
                u64::MAX,
                ObservedCost::exact(u64::MAX, "USD"),
                StageAttemptOutcome::Succeeded,
                None,
                vec![],
            ))
            .unwrap();
    }
    let report = ledger.report().unwrap();
    let expected = u128::from(u64::MAX) * 2;
    assert_eq!(report.cost_summary.known_actual_minor, expected);
    assert_eq!(report.cost_summary.reserved_minor, expected);
    assert_eq!(report.cost_summary.exact_total_minor(), Some(expected));

    // Cross-project write fails closed.
    let other_project = project("project-other");
    let foreign = telemetry(
        &other_project,
        &run_id,
        "render",
        "subject-1",
        "run-sla73-4:render:9",
        "render-attempt-9",
        10,
        1,
        ObservedCost::exact(1, "USD"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![],
    );
    assert!(matches!(
        ledger.record_attempt(foreign),
        Err(TelemetryError::CrossProject { .. })
    ));

    // Cross-run write fails closed.
    let foreign_run = telemetry(
        &proj,
        &run("run-other"),
        "render",
        "subject-1",
        "run-other:render:1",
        "render-attempt-1",
        10,
        1,
        ObservedCost::exact(1, "USD"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![],
    );
    assert!(matches!(
        ledger.record_attempt(foreign_run),
        Err(TelemetryError::RunMismatch { .. })
    ));

    // Cross-project / cross-run queries and side records fail too.
    assert!(matches!(
        ledger.report_for(&other_project, &run_id),
        Err(TelemetryError::CrossProject { .. })
    ));
    assert!(matches!(
        ledger.report_for(&proj, &run("run-other")),
        Err(TelemetryError::RunMismatch { .. })
    ));
    assert!(matches!(
        ledger.record_validation_failure(ValidationFailureRecord {
            project_id: other_project.clone(),
            run_id: run_id.clone(),
            stage_id: stage("render"),
            subject_id: subject("subject-1"),
            attempt_id: attempt("render-attempt-1"),
            rule_code: "r".to_string(),
            detail: "d".to_string(),
            artifact_hash: None,
        }),
        Err(TelemetryError::CrossProject { .. })
    ));
    assert!(matches!(
        ledger.record_fallback(FallbackDecision {
            project_id: proj.clone(),
            run_id: run("run-other"),
            stage_id: stage("render"),
            subject_id: subject("subject-1"),
            attempt_id: None,
            primary_option: "p".to_string(),
            selected_fallback: "f".to_string(),
            reason: "r".to_string(),
            trigger_code: "t".to_string(),
            cost_impact: ObservedCost::exact_zero("USD"),
            artifact_hash: None,
        }),
        Err(TelemetryError::RunMismatch { .. })
    ));

    // Nothing foreign was recorded.
    let after = ledger.report().unwrap();
    assert_eq!(after.actual_request_count, 2);
    assert_eq!(after.cost_summary.known_actual_minor, expected);
    assert!(after.validation_failures.is_empty());
    assert!(after.fallbacks.is_empty());

    // Duration overflow is a checked error, never a wrap.
    let mut slow = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    for i in 1..=2 {
        slow.record_attempt(telemetry(
            &proj,
            &run_id,
            "render",
            "subject-1",
            &format!("run-sla73-4:slow:{i}"),
            &format!("slow-attempt-{i}"),
            u64::MAX,
            0,
            ObservedCost::exact_zero("USD"),
            StageAttemptOutcome::Succeeded,
            None,
            vec![],
        ))
        .unwrap();
    }
    assert_eq!(slow.report(), Err(TelemetryError::Overflow));
}

#[test]
fn unknown_cost_settlement_with_mismatched_identity_conflicts() {
    let proj = project("project-sla73");
    let run_id = run("run-sla73-5");
    let mut ledger = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "voice",
            "subject-1",
            "run-sla73-5:voice:1",
            "voice-attempt-1",
            10,
            80,
            ObservedCost::unknown("provider response lost"),
            StageAttemptOutcome::OutcomeUnknown,
            None,
            vec![],
        ))
        .unwrap();

    // Same (request_key, attempt_id) but a different stage: the
    // settlement must conflict instead of charging the new stage.
    let wrong_stage = telemetry(
        &proj,
        &run_id,
        "render",
        "subject-1",
        "run-sla73-5:voice:1",
        "voice-attempt-1",
        12,
        80,
        ObservedCost::exact(75, "USD"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![hash('e')],
    );
    assert!(matches!(
        ledger.record_attempt(wrong_stage),
        Err(TelemetryError::Conflict { .. })
    ));

    // Same key but a different subject: also a conflict.
    let wrong_subject = telemetry(
        &proj,
        &run_id,
        "voice",
        "subject-2",
        "run-sla73-5:voice:1",
        "voice-attempt-1",
        12,
        80,
        ObservedCost::exact(75, "USD"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![hash('e')],
    );
    assert!(matches!(
        ledger.record_attempt(wrong_subject),
        Err(TelemetryError::Conflict { .. })
    ));

    // An unknown-to-unknown update under a different stage conflicts too.
    let wrong_stage_unknown = telemetry(
        &proj,
        &run_id,
        "render",
        "subject-1",
        "run-sla73-5:voice:1",
        "voice-attempt-1",
        12,
        80,
        ObservedCost::unknown("still lost"),
        StageAttemptOutcome::OutcomeUnknown,
        None,
        vec![],
    );
    assert!(matches!(
        ledger.record_attempt(wrong_stage_unknown),
        Err(TelemetryError::Conflict { .. })
    ));

    // Nothing settled: the original attempt is still unknown-cost.
    let report = ledger.report().unwrap();
    assert_eq!(report.cost_summary.unknown_cost_request_count, 1);
    assert_eq!(report.cost_summary.exact_total_minor(), None);
    assert_eq!(report.stages.len(), 1);
    assert_eq!(report.stages[0].stage_id, stage("voice"));
}

#[test]
fn mixed_currencies_in_one_run_are_rejected() {
    let proj = project("project-sla73");
    let run_id = run("run-sla73-6");
    let mut ledger = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "plan",
            "subject-1",
            "run-sla73-6:plan:1",
            "plan-attempt-1",
            10,
            100,
            ObservedCost::exact(100, "USD"),
            StageAttemptOutcome::Succeeded,
            None,
            vec![],
        ))
        .unwrap();
    assert_eq!(ledger.summary().unwrap().currency, Some("USD".to_string()));

    // 100 JPY cannot be added to 100 USD in the same run.
    let yen = telemetry(
        &proj,
        &run_id,
        "render",
        "subject-1",
        "run-sla73-6:render:1",
        "render-attempt-1",
        10,
        100,
        ObservedCost::exact(100, "JPY"),
        StageAttemptOutcome::Succeeded,
        None,
        vec![],
    );
    assert!(matches!(
        ledger.record_attempt(yen),
        Err(TelemetryError::CurrencyMismatch { .. })
    ));
    let report = ledger.report().unwrap();
    assert_eq!(report.cost_summary.currency, Some("USD".to_string()));
    assert_eq!(report.cost_summary.known_actual_minor, 100);
    assert!(report.to_json().contains("\"currency\":\"USD\""));

    // Settling an unknown-cost attempt into a second currency fails too.
    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "voice",
            "subject-1",
            "run-sla73-6:voice:1",
            "voice-attempt-1",
            10,
            10,
            ObservedCost::unknown("provider response lost"),
            StageAttemptOutcome::OutcomeUnknown,
            None,
            vec![],
        ))
        .unwrap();
    assert!(matches!(
        ledger.settle_attempt(
            &request_key("run-sla73-6:voice:1"),
            &attempt("voice-attempt-1"),
            ObservedCost::exact(100, "JPY"),
            StageAttemptOutcome::Succeeded,
            None,
            10,
            vec![],
        ),
        Err(TelemetryError::CurrencyMismatch { .. })
    ));
    // The same settlement in the run currency succeeds.
    assert_eq!(
        ledger
            .settle_attempt(
                &request_key("run-sla73-6:voice:1"),
                &attempt("voice-attempt-1"),
                ObservedCost::exact(50, "USD"),
                StageAttemptOutcome::Succeeded,
                None,
                10,
                vec![],
            )
            .unwrap(),
        RecordOutcome::Settled
    );
    assert_eq!(
        ledger.report().unwrap().cost_summary.exact_total_minor(),
        Some(150)
    );
}

#[test]
fn latest_attempt_for_stage_subject_determines_derived_status() {
    let proj = project("project-sla73");

    // Succeeded recorded first, later Failed: status is Failed.
    // The failed attempt's ids sort first lexicographically, so
    // this also proves latest means latest-recorded, not last-sorted.
    let run_id = run("run-sla73-7");
    let mut ledger = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "render",
            "subject-1",
            "run-sla73-7:render:2",
            "render-attempt-2",
            10,
            10,
            ObservedCost::exact(10, "USD"),
            StageAttemptOutcome::Succeeded,
            None,
            vec![],
        ))
        .unwrap();
    ledger
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "render",
            "subject-1",
            "run-sla73-7:render:1",
            "render-attempt-1",
            10,
            10,
            ObservedCost::exact(10, "USD"),
            StageAttemptOutcome::Failed {
                class: StageFailureClass::Temporary,
                reason: "provider 503 transient".to_string(),
            },
            None,
            vec![],
        ))
        .unwrap();
    assert_eq!(ledger.report().unwrap().status, RunReportStatus::Failed);

    // Failed recorded first, later retry Succeeded: status is Succeeded.
    let run_id = run("run-sla73-8");
    let mut retry = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    retry
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "render",
            "subject-1",
            "run-sla73-8:render:1",
            "render-attempt-1",
            10,
            10,
            ObservedCost::exact(10, "USD"),
            StageAttemptOutcome::Failed {
                class: StageFailureClass::Temporary,
                reason: "provider 503 transient".to_string(),
            },
            None,
            vec![],
        ))
        .unwrap();
    retry
        .record_attempt(telemetry(
            &proj,
            &run_id,
            "render",
            "subject-1",
            "run-sla73-8:render:2",
            "render-attempt-2",
            10,
            10,
            ObservedCost::exact(10, "USD"),
            StageAttemptOutcome::Succeeded,
            None,
            vec![],
        ))
        .unwrap();
    // A checkpoint reuse after the success keeps the status Succeeded.
    retry
        .record_attempt(StageAttemptTelemetry::reused_from_checkpoint(
            proj.clone(),
            run_id.clone(),
            stage("render"),
            subject("subject-1"),
            request_key("run-sla73-8:render:3"),
            attempt("render-attempt-3"),
            0,
            "USD",
            vec![hash('c')],
        ))
        .unwrap();
    assert_eq!(retry.report().unwrap().status, RunReportStatus::Succeeded);
}

#[test]
fn canonical_json_is_invariant_to_tied_insertion_order() {
    let proj = project("project-sla73");
    let run_id = run("run-sla73-9");

    let fallback = |reason: &str, minor: u64, artifact: char| FallbackDecision {
        project_id: proj.clone(),
        run_id: run_id.clone(),
        stage_id: stage("render"),
        subject_id: subject("subject-1"),
        attempt_id: Some(attempt("render-attempt-1")),
        primary_option: "primary-renderer-v1".to_string(),
        selected_fallback: "fallback-renderer-v2".to_string(),
        reason: reason.to_string(),
        trigger_code: "primary_unavailable".to_string(),
        cost_impact: ObservedCost::exact(minor, "USD"),
        artifact_hash: Some(hash(artifact)),
    };
    let failure = |detail: &str, artifact: char| ValidationFailureRecord {
        project_id: proj.clone(),
        run_id: run_id.clone(),
        stage_id: stage("render"),
        subject_id: subject("subject-1"),
        attempt_id: attempt("render-attempt-1"),
        rule_code: "render.output_present".to_string(),
        detail: detail.to_string(),
        artifact_hash: Some(hash(artifact)),
    };
    // The two fallbacks (and failures) tie on every leading sort key;
    // only later fields differ.
    let fallbacks = [
        fallback("alpha reason", 20, 'a'),
        fallback("beta reason", 10, 'b'),
    ];
    let failures = [failure("alpha detail", 'a'), failure("beta detail", 'b')];

    let mut forward = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    for decision in &fallbacks {
        forward.record_fallback(decision.clone()).unwrap();
    }
    for record in &failures {
        forward.record_validation_failure(record.clone()).unwrap();
    }

    let mut reverse = ProductionTelemetryLedger::new(proj.clone(), run_id.clone());
    for decision in fallbacks.iter().rev() {
        reverse.record_fallback(decision.clone()).unwrap();
    }
    for record in failures.iter().rev() {
        reverse.record_validation_failure(record.clone()).unwrap();
    }

    assert_eq!(
        forward.report().unwrap().to_json(),
        reverse.report().unwrap().to_json()
    );
}
