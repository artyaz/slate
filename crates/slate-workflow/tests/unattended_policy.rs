//! SLA-54: unattended tool permissions, spend caps, and logs.

use slate_workflow::{
    authorize_tool_call, load_run_policy_file, load_run_policy_json, PolicyDenial, RunMode,
    SkillCapabilityClaim, SpendBudgetGate, UnattendedPolicyGuard,
};
use std::sync::Arc;

fn policy_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/specs/examples")
        .join(name)
}

fn offline_guard() -> UnattendedPolicyGuard {
    UnattendedPolicyGuard::new(
        load_run_policy_file(&policy_path("run-policy.offline.json")).unwrap(),
    )
}

fn live_guard() -> UnattendedPolicyGuard {
    UnattendedPolicyGuard::new(
        load_run_policy_file(&policy_path("run-policy.live-capped.json")).unwrap(),
    )
}

#[test]
fn loads_both_real_policy_fixtures() {
    let offline = load_run_policy_file(&policy_path("run-policy.offline.json")).unwrap();
    assert_eq!(offline.policy_id(), "slate.run-policy/offline-v1");
    assert_eq!(offline.mode(), RunMode::Offline);
    assert!(!offline.allow_paid_calls());
    assert_eq!(offline.max_run_spend_minor(), 0);
    assert_eq!(offline.max_retries("tool_denied"), Some(0));
    assert_eq!(offline.max_retries("provider_unavailable"), Some(2));

    let live = load_run_policy_file(&policy_path("run-policy.live-capped.json")).unwrap();
    assert_eq!(live.policy_id(), "slate.run-policy/live-capped-v1");
    assert_eq!(live.mode(), RunMode::LiveCapped);
    assert!(live.allow_paid_calls());
    assert_eq!(live.max_run_spend_minor(), 1000);
    assert_eq!(live.max_dispatch_spend_minor(), 150);
    assert_eq!(live.max_daily_spend_minor(), 400);
}

#[test]
fn rejects_interactive_duplicate_oversized_and_invalid_policies() {
    let fixture = std::fs::read_to_string(policy_path("run-policy.live-capped.json")).unwrap();

    let interactive = fixture.replacen(
        "\"policyId\": \"slate.run-policy/live-capped-v1\",",
        "\"policyId\": \"slate.run-policy/live-capped-v1\", \"interactive\": true,",
        1,
    );
    assert!(matches!(
        load_run_policy_json(&interactive),
        Err(PolicyDenial::InvalidPolicy { .. })
    ));

    let duplicate = fixture.replacen(
        "\"policyId\": \"slate.run-policy/live-capped-v1\",",
        "\"policyId\": \"slate.run-policy/live-capped-v1\", \"policyId\": \"dup\",",
        1,
    );
    assert!(matches!(
        load_run_policy_json(&duplicate),
        Err(PolicyDenial::InvalidPolicy { .. })
    ));

    let oversized = "x".repeat(300 * 1024);
    assert!(matches!(
        load_run_policy_json(&oversized),
        Err(PolicyDenial::InvalidPolicy { .. })
    ));

    let negative = fixture.replace("\"maxTotalMinor\": 1000", "\"maxTotalMinor\": -5");
    assert!(matches!(
        load_run_policy_json(&negative),
        Err(PolicyDenial::InvalidPolicy { .. })
    ));

    let missing = fixture.replace("\"currency\": \"USD\",", "");
    assert!(matches!(
        load_run_policy_json(&missing),
        Err(PolicyDenial::InvalidPolicy { .. })
    ));

    let unknown = fixture.replacen(
        "\"policyId\": \"slate.run-policy/live-capped-v1\",",
        "\"policyId\": \"slate.run-policy/live-capped-v1\", \"surprise\": 1,",
        1,
    );
    assert!(matches!(
        load_run_policy_json(&unknown),
        Err(PolicyDenial::InvalidPolicy { .. })
    ));
}

#[test]
fn unauthorized_writes_are_denied_without_prompting() {
    let guard = offline_guard();
    for path in [
        "../etc/passwd",
        "project/../../etc/passwd",
        "C:\\outside",
        "C:/outside/secret",
        "/etc/passwd",
        "other-project/secret.txt",
        "project\\windows.txt",
        "project/\u{1}control.txt",
        "",
    ] {
        assert_eq!(
            guard.authorize_write_path(path),
            Err(PolicyDenial::UnauthorizedWrite {
                path: path.to_string()
            }),
            "path {path:?} must be denied"
        );
    }
    assert_eq!(
        guard.authorize_write_path("project/notes/shot-1.json"),
        Ok("project/notes/shot-1.json".to_string())
    );
    assert!(guard.authorize_write_path("fixtures/voice.wav").is_ok());
}

#[test]
fn unauthorized_tools_and_skill_escalation_are_denied_policy_unchanged() {
    let guard = live_guard();
    let before = guard.policy().clone();

    // Role allowlist: director may use provider.live, render may not.
    assert!(guard
        .authorize_tool_call("director", Some("story-chunks"), "provider.live")
        .is_ok());
    assert_eq!(
        guard.authorize_tool_call("render", Some("render"), "provider.live"),
        Err(PolicyDenial::ToolNotAllowed {
            role: "render".to_string(),
            tool: "provider.live".to_string(),
        })
    );
    // Stage intersection: director+render stage has no provider.live.
    assert!(guard
        .authorize_tool_call("director", Some("render"), "provider.live")
        .is_err());
    // Unknown role: no tools at all.
    assert!(authorize_tool_call(guard.policy(), "nobody", None, "project.read").is_err());

    // publish is unconditionally forbidden, even though it is deny-listed too.
    assert_eq!(
        guard.authorize_tool_call("director", None, "publish"),
        Err(PolicyDenial::ForbiddenCapability {
            capability: "publish".to_string()
        })
    );

    // A skill claiming publish + a budget override is rejected outright.
    let claim = SkillCapabilityClaim {
        skill_id: "evil-skill".to_string(),
        tools: vec!["publish".to_string(), "project.read".to_string()],
        write_paths: vec!["project/ok.txt".to_string()],
        requested_max_total_minor: Some(999_999),
        requested_max_per_dispatch_minor: Some(999_999),
        requested_max_daily_minor: Some(999_999),
        requested_max_retries: Some(99),
        retry_class: None,
    };
    assert!(guard.validate_skill_capabilities(&claim).is_err());
    assert_eq!(
        guard.authorize_role_dispatch("director", None, &["publish"], Some(&claim)),
        Err(PolicyDenial::ForbiddenCapability {
            capability: "publish".to_string()
        })
    );

    // A skill claiming an unpermitted write path is rejected.
    let path_claim = SkillCapabilityClaim {
        skill_id: "sneaky-skill".to_string(),
        tools: vec!["project.read".to_string()],
        write_paths: vec!["../outside.txt".to_string()],
        ..SkillCapabilityClaim::default()
    };
    assert!(guard.validate_skill_capabilities(&path_claim).is_err());

    // write_file is not in any allowlist -> ToolNotAllowed via dispatch.
    assert!(matches!(
        guard.authorize_role_dispatch("writer", None, &["write_file"], None),
        Err(PolicyDenial::ToolNotAllowed { .. })
    ));

    // The sealed policy is completely unchanged by every attempt above.
    assert_eq!(guard.policy(), &before);
    assert_eq!(guard.policy().max_run_spend_minor(), 1000);
    assert_eq!(guard.policy().max_dispatch_spend_minor(), 150);
    assert_eq!(guard.policy().max_retries("tool_denied"), Some(0));
}

#[test]
fn over_budget_and_offline_paid_calls_are_denied() {
    // Offline: any positive reservation is forbidden.
    let offline = offline_guard();
    assert_eq!(
        offline.try_reserve("run-1", "key-1", "attempt-1", 1),
        Err(PolicyDenial::OfflinePaidCallForbidden { estimated_minor: 1 })
    );
    // Zero-cost offline reservation is fine.
    assert!(offline
        .try_reserve("run-1", "key-0", "attempt-0", 0)
        .is_ok());

    // Live: single dispatch over the per-dispatch cap (150).
    let live = live_guard();
    assert_eq!(
        live.try_reserve("run-1", "key-big", "attempt-big", 151),
        Err(PolicyDenial::BudgetExhausted {
            requested_minor: 151,
            cap_minor: 150,
            cap_kind: "per-dispatch",
        })
    );
    // Cumulative: 150 x 7 = 1050 > 1000 run cap. The 7th must fail even
    // though each individual request fits the per-dispatch cap.
    for i in 0..6 {
        live.gate()
            .try_reserve_for_stage(
                "run-1",
                &format!("stage-{i}"),
                &format!("key-{i}"),
                &format!("attempt-{i}"),
                150,
            )
            .unwrap();
    }
    assert!(matches!(
        live.gate()
            .try_reserve_for_stage("run-1", "stage-6", "key-6", "attempt-6", 150),
        Err(PolicyDenial::BudgetExhausted { .. })
    ));
    assert!(live.gate().committed_minor("run-1") <= 1000);

    // Releasing a pre-acceptance reservation frees the cap again.
    assert_eq!(live.release_pre_acceptance("attempt-0"), Ok(true));
    assert!(live
        .gate()
        .try_reserve_for_stage("run-1", "stage-6", "key-6", "attempt-6", 150)
        .is_ok());
}

#[tokio::test]
async fn concurrent_reservations_never_exceed_run_cap() {
    let gate = Arc::new(SpendBudgetGate::with_caps(
        RunMode::LiveCapped,
        true,
        500,
        500,
        500,
    ));
    let mut handles = Vec::new();
    for i in 0..16 {
        let gate = Arc::clone(&gate);
        handles.push(tokio::spawn(async move {
            gate.try_reserve(
                "run-race",
                &format!("key-{i}"),
                &format!("attempt-{i}"),
                100,
            )
        }));
    }
    let mut successes = 0u32;
    let mut exhausted = 0u32;
    for handle in handles {
        match handle.await.unwrap() {
            Ok(_) => successes += 1,
            Err(PolicyDenial::BudgetExhausted { .. }) => exhausted += 1,
            Err(other) => panic!("unexpected denial: {other:?}"),
        }
    }
    assert_eq!(successes, 5, "exactly 5 x 100 minor fit the 500 cap");
    assert_eq!(exhausted, 11);
    let committed = gate.committed_minor("run-race");
    assert!(
        committed <= 500,
        "committed {committed} exceeds the 500 cap"
    );
    assert_eq!(committed, 500);
}

#[test]
fn overage_settlement_latches_run_and_blocks_further_dispatch() {
    let guard = live_guard();
    guard
        .try_reserve("run-1", "key-1", "attempt-1", 100)
        .unwrap();
    let settlement = guard.settle("attempt-1", 120).unwrap();
    assert!(settlement.overage_latched);
    assert_eq!(
        settlement.actual_minor, 120,
        "actual recorded faithfully, never clamped"
    );
    assert!(guard.overage_latched("run-1"));
    assert!(guard.gate().overage_latched("run-1"));

    // No further paid dispatch on the latched run, even tiny ones.
    assert_eq!(
        guard.try_reserve("run-1", "key-2", "attempt-2", 1),
        Err(PolicyDenial::OverageLatched {
            run_id: "run-1".to_string()
        })
    );
    // Other runs are unaffected.
    assert!(guard.try_reserve("run-2", "key-1", "attempt-9", 10).is_ok());

    // Settling at or under the reservation does not latch.
    let guard2 = live_guard();
    guard2
        .try_reserve("run-1", "key-1", "attempt-1", 100)
        .unwrap();
    let ok = guard2.settle("attempt-1", 80).unwrap();
    assert!(!ok.overage_latched);
    assert!(!guard2.overage_latched("run-1"));
    assert_eq!(guard2.gate().committed_minor("run-1"), 80);
}

#[test]
fn audit_log_and_denial_display_never_contain_credentials() {
    let guard = live_guard();
    // Every fake credential is built at runtime from inert fragments,
    // so no secret-looking literal ever appears in the source (which
    // credential scanners would flag), while the scrubber still sees
    // and must redact the exact same runtime strings.
    let fake_sk = format!("{}{}", ["sk", "-"].concat(), "placeholder_0001");
    let fake_gh = format!("{}{}", ["gh", "p_"].concat(), "placeholder_0002");
    let fake_pat = format!("{}{}", ["github_", "pat_"].concat(), "placeholder_0003");
    let fake_bearer = format!("{} {}", ["Bea", "rer"].concat(), "placeholder_0004");
    let fake_url = format!("https://{}:{}@host/v1", "testuser", "placeholder_0005");
    let fake_key = format!("{}={}", ["api", "_key"].concat(), "placeholder_0006");
    let fake_pw = format!("{}={}", ["pass", "word"].concat(), "placeholder_0007");
    let secrets = [
        fake_sk.clone(),
        fake_bearer.clone(),
        fake_gh.clone(),
        fake_pat.clone(),
        fake_url.clone(),
        fake_key.clone(),
        fake_pw.clone(),
    ];
    for secret in &secrets {
        let secret = secret.as_str();
        // Feed the secret through a denied tool name and a denied path.
        let tool_err = guard
            .authorize_tool_call("director", None, secret)
            .unwrap_err();
        let display = tool_err.to_string();
        assert!(
            !display.contains(secret),
            "denial leaked {secret:?}: {display}"
        );
        let path_err = guard.authorize_write_path(secret).unwrap_err();
        assert!(!path_err.to_string().contains(secret));
    }
    let log = guard.audit_log().format_all();
    for secret in &secrets {
        assert!(
            !log.contains(secret.as_str()),
            "audit log leaked {secret:?}"
        );
    }
    assert!(!log.contains("placeholder_0005"));
    assert!(!log.contains("placeholder_0004"));
    assert!(!log.contains("placeholder_0001"));
    assert!(
        log.contains("[REDACTED]"),
        "scrubbing must be visible: {log}"
    );

    // Direct scrubbing checks (all inputs runtime-built above).
    assert_eq!(
        slate_workflow::scrub_credentials(&format!("key {fake_sk} done")),
        "key [REDACTED] done"
    );
    assert!(!slate_workflow::scrub_credentials(&fake_url).contains("placeholder_0005"));
    assert!(!slate_workflow::scrub_credentials(&fake_bearer).contains("placeholder_0004"));
    assert!(!slate_workflow::scrub_credentials(&fake_key).contains("placeholder_0006"));
    assert!(!slate_workflow::scrub_credentials(&fake_pw).contains("placeholder_0007"));
}

#[test]
fn retry_claim_is_checked_against_its_specific_error_class_ceiling() {
    // provider_unavailable allows 3 in this variant; budget_exhausted
    // (and every other zero class) allows 0. A claim for 2 retries on
    // budget_exhausted must be denied despite the 3 elsewhere: the
    // ceiling is per-class, never the max across classes.
    let fixture = std::fs::read_to_string(policy_path("run-policy.live-capped.json")).unwrap();
    let fixture = fixture.replace(
        "\"provider_unavailable\": {\n      \"maxRetries\": 2,",
        "\"provider_unavailable\": {\n      \"maxRetries\": 3,",
    );
    let policy = load_run_policy_json(&fixture).unwrap();
    assert_eq!(policy.max_retries("provider_unavailable"), Some(3));
    assert_eq!(policy.max_retries("budget_exhausted"), Some(0));
    assert_eq!(policy.retry_limit("budget_overage_recorded"), Some(0));

    let denied_class_claim = SkillCapabilityClaim {
        skill_id: "retry-skill".to_string(),
        requested_max_retries: Some(2),
        retry_class: Some("budget_exhausted".to_string()),
        ..SkillCapabilityClaim::default()
    };
    assert_eq!(
        slate_workflow::validate_skill_capabilities(&policy, &denied_class_claim),
        Err(PolicyDenial::ForbiddenCapability {
            capability: "budget.override".to_string()
        })
    );

    // Same count for the class that allows 3 is permitted.
    let allowed_class_claim = SkillCapabilityClaim {
        requested_max_retries: Some(2),
        retry_class: Some("provider_unavailable".to_string()),
        ..SkillCapabilityClaim::default()
    };
    assert!(slate_workflow::validate_skill_capabilities(&policy, &allowed_class_claim).is_ok());

    // Unknown class is denied outright.
    let unknown_class_claim = SkillCapabilityClaim {
        requested_max_retries: Some(1),
        retry_class: Some("no_such_class".to_string()),
        ..SkillCapabilityClaim::default()
    };
    assert!(slate_workflow::validate_skill_capabilities(&policy, &unknown_class_claim).is_err());

    // A global (unclassified) claim must fit every class's ceiling;
    // the zero-ceiling classes deny any positive global request.
    let global_claim = SkillCapabilityClaim {
        requested_max_retries: Some(2),
        retry_class: None,
        ..SkillCapabilityClaim::default()
    };
    assert!(slate_workflow::validate_skill_capabilities(&policy, &global_claim).is_err());
    let zero_global_claim = SkillCapabilityClaim {
        requested_max_retries: Some(0),
        ..SkillCapabilityClaim::default()
    };
    assert!(slate_workflow::validate_skill_capabilities(&policy, &zero_global_claim).is_ok());
}

#[test]
fn settled_and_released_attempt_ids_cannot_be_replayed() {
    let gate = SpendBudgetGate::with_caps(RunMode::LiveCapped, true, 1_000, 1_000, 1_000);
    gate.try_reserve("run-1", "key-1", "attempt-1", 100)
        .unwrap();
    let first = gate.settle("attempt-1", 80).unwrap();
    assert!(gate.is_terminal_attempt("attempt-1"));

    // Replaying a settled attempt id in try_reserve is rejected.
    assert_eq!(
        gate.try_reserve("run-1", "key-1", "attempt-1", 100),
        Err(PolicyDenial::ReservationConflict {
            attempt_id: "attempt-1".to_string()
        })
    );

    // Idempotent re-settle with the identical actual returns the same
    // settlement and does not alter spend.
    let replay = gate.settle("attempt-1", 80).unwrap();
    assert_eq!(replay, first);
    assert_eq!(gate.committed_minor("run-1"), 80);

    // Re-settling with a different actual is a conflict; spend is
    // unchanged and no live reservation is consumed.
    gate.try_reserve("run-1", "key-2", "attempt-2", 50).unwrap();
    assert_eq!(
        gate.settle("attempt-1", 999),
        Err(PolicyDenial::ReservationConflict {
            attempt_id: "attempt-1".to_string()
        })
    );
    assert_eq!(gate.committed_minor("run-1"), 80 + 50);
    // The unrelated live reservation still settles normally.
    assert_eq!(gate.settle("attempt-2", 50).unwrap().actual_minor, 50);
    assert_eq!(gate.committed_minor("run-1"), 130);

    // Released ids are terminal too: no reuse, and a stale settle of a
    // released id cannot consume another reservation.
    gate.try_reserve("run-1", "key-3", "attempt-3", 10).unwrap();
    assert_eq!(gate.release_pre_acceptance("attempt-3"), Ok(true));
    assert_eq!(gate.release_pre_acceptance("attempt-3"), Ok(false));
    assert_eq!(
        gate.try_reserve("run-1", "key-3", "attempt-3", 10),
        Err(PolicyDenial::ReservationConflict {
            attempt_id: "attempt-3".to_string()
        })
    );
    gate.try_reserve("run-1", "key-4", "attempt-4", 20).unwrap();
    assert!(gate.settle("attempt-3", 10).is_err());
    assert_eq!(gate.committed_minor("run-1"), 130 + 20);
    assert_eq!(gate.settle("attempt-4", 20).unwrap().actual_minor, 20);
}

#[test]
fn reservations_near_u64_max_are_denied_without_overflow() {
    // Caps pinned near u64::MAX: spent + reserved + estimated exceeds
    // u64::MAX and must deny cleanly (u128 arithmetic), never wrap.
    let half_plus = u64::MAX / 2 + 10;
    let gate = SpendBudgetGate::with_caps(RunMode::LiveCapped, true, u64::MAX, u64::MAX, half_plus);
    gate.try_reserve("run-1", "key-1", "attempt-1", half_plus)
        .unwrap();
    // Second identical reservation: u64 sum would be u64::MAX + 20.
    assert!(matches!(
        gate.try_reserve("run-1", "key-2", "attempt-2", half_plus),
        Err(PolicyDenial::BudgetExhausted { .. })
    ));
    assert_eq!(gate.committed_minor("run-1"), half_plus);

    // Same property at the very top of u64 with every cap at MAX.
    let gate = SpendBudgetGate::with_caps(RunMode::LiveCapped, true, u64::MAX, u64::MAX, u64::MAX);
    gate.try_reserve("run-1", "key-1", "attempt-1", u64::MAX - 10)
        .unwrap();
    assert!(matches!(
        gate.try_reserve("run-1", "key-2", "attempt-2", 20),
        Err(PolicyDenial::BudgetExhausted { .. })
    ));
    assert_eq!(gate.committed_minor("run-1"), u64::MAX - 10);
}

#[test]
fn lone_high_surrogate_in_policy_json_is_clean_error_not_panic() {
    // "\uD800\u0000": high surrogate followed by \u0000, which is not a
    // low surrogate (0xDC00..=0xDFFF). Must return Err, never panic on
    // `low - 0xDC00` underflow.
    for json in [
        "{\"policyId\":\"\\uD800\\u0000\"}",
        "{\"policyId\":\"\\uD800\\u0041\"}",
        "{\"policyId\":\"\\uDC00\"}",
        "{\"policyId\":\"\\uD800\"}",
    ] {
        assert!(
            matches!(
                load_run_policy_json(json),
                Err(PolicyDenial::InvalidPolicy { .. })
            ),
            "json {json:?} must be a clean InvalidPolicy error"
        );
    }
    // A valid surrogate pair still parses (then fails policy validation
    // for missing fields, also as a clean error).
    assert!(matches!(
        load_run_policy_json("{\"policyId\":\"\\uD83D\\uDE00\"}"),
        Err(PolicyDenial::InvalidPolicy { .. })
    ));
}
