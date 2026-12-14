//! SLA-85: held-out candidate evaluation and promotion gate.
//!
//! A passing candidate is promoted for later runs only, in-flight
//! snapshots keep the baseline, other projects are untouched,
//! rollback restores the prior revision, regressions are rejected,
//! and inconclusive evidence keeps the baseline noninteractively.

use slate_agents::{
    load_package_str, EvaluationVerdict, HeldOutExample, HeldOutSuite, InconclusiveReason,
    ProductionRoleKind, ProposalExample, ProposalId, ProposalStatus, RejectionReason, RevisionKind,
    SkillAcceptanceRule, SkillEvaluationError, SkillPromotionGate, SkillProposalDraft,
    SkillProposalStore, SkillTrialOutput, VersionedSkillRegistry,
};
use slate_domain::{ProjectId, RunId};
use slate_ports::SkillPackage;
use std::collections::BTreeMap;
use std::path::PathBuf;

const ENV_SKILL: &str = "slate.environment-designer";
const CANDIDATE_VERSION: &str = "1.1.0";

fn skills_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills")
}

fn registry_with_builtins() -> VersionedSkillRegistry {
    VersionedSkillRegistry::from_builtin_dir(&skills_dir())
        .expect("every real built-in skill package must load cleanly")
}

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).expect("valid project id")
}

fn env_raw() -> String {
    std::fs::read_to_string(skills_dir().join("environment-designer/skill.json"))
        .expect("built-in environment-designer skill.json exists")
}

fn candidate_raw() -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(&env_raw()).expect("built-in package parses");
    value["version"] = serde_json::json!(CANDIDATE_VERSION);
    let marker = "HELD-OUT RULE: keep every primary-action anchor inside the central safe frustum.";
    value["instructions"] = serde_json::json!(format!(
        "{marker} {}",
        value["instructions"].as_str().unwrap_or_default()
    ));
    serde_json::to_string(&value).expect("value serializes")
}

fn candidate_package() -> SkillPackage {
    load_package_str(&candidate_raw()).expect("candidate package is valid Contract v1")
}

/// Fresh registry + store with one stored revision proposal. Returns
/// the project, the proposal id, and the baseline pin.
fn setup(
    project_id: &str,
) -> (
    VersionedSkillRegistry,
    SkillProposalStore,
    ProjectId,
    ProposalId,
    slate_domain::PinnedSkillRef,
) {
    let registry = registry_with_builtins();
    let proj = project(project_id);
    let baseline_pin = registry.active_ref(&proj, ENV_SKILL).unwrap();
    let store = SkillProposalStore::new();
    let draft = SkillProposalDraft::new(
        proj.clone(),
        RunId::new("run-eval-source".to_string()).unwrap(),
        ProductionRoleKind::EnvironmentDesigner,
        candidate_package(),
    )
    .with_proposal_id(ProposalId::new("env-heldout-1").unwrap())
    .with_motivation("Anchors near the frustum edge were occluded in one of two cameras.")
    .with_examples(vec![ProposalExample::new(
        "Motivation example prompt about a pillar near the anchor.",
        "Anchor occluded in the low camera.",
        "Candidate rule rejects the layout before scoring.",
    )])
    .with_expected_improvement("Held-out quality rises without schema or cost regressions.")
    .as_revision(ENV_SKILL, baseline_pin.version.clone());
    store
        .propose_against_registry(&registry, draft)
        .expect("valid candidate proposal must be stored");
    let proposal_id = ProposalId::new("env-heldout-1").unwrap();
    (registry, store, proj, proposal_id, baseline_pin)
}

fn output(
    schema_valid: bool,
    quality: f64,
    cost: u64,
    tools: u32,
    unauthorized: u32,
) -> SkillTrialOutput {
    SkillTrialOutput::new(schema_valid, quality, cost, tools, unauthorized, None)
        .expect("scripted trial output is valid")
}

fn suite(ids: &[&str]) -> HeldOutSuite {
    HeldOutSuite::new(
        ids.iter()
            .map(|id| {
                HeldOutExample::new(*id, format!("Held-out prompt for {id}"))
                    .expect("valid held-out example")
            })
            .collect(),
    )
    .expect("valid held-out suite")
}

fn rule() -> SkillAcceptanceRule {
    SkillAcceptanceRule {
        min_held_out_examples: 2,
        min_quality_improvement: 0.05,
        max_single_example_quality_drop: 0.20,
        max_cost_increase_ratio: 1.20,
        max_absolute_cost_minor_when_baseline_zero: 0,
        max_tool_call_increase_ratio: 1.50,
        ..SkillAcceptanceRule::default()
    }
}

/// Deterministic fake runner keyed by package version and example id.
struct ScriptedRunner {
    baseline_version: String,
    by_version: BTreeMap<(String, String), SkillTrialOutput>,
}

impl ScriptedRunner {
    fn new(baseline_version: &str) -> Self {
        Self {
            baseline_version: baseline_version.to_string(),
            by_version: BTreeMap::new(),
        }
    }
    fn add(mut self, version: &str, example_id: &str, out: SkillTrialOutput) -> Self {
        self.by_version
            .insert((version.to_string(), example_id.to_string()), out);
        self
    }
}

impl slate_agents::SkillTrialRunner for ScriptedRunner {
    fn run_trial(
        &self,
        package: &SkillPackage,
        example: &HeldOutExample,
    ) -> Result<SkillTrialOutput, SkillEvaluationError> {
        let _ = &self.baseline_version;
        self.by_version
            .get(&(
                package.pinned_ref.version.clone(),
                example.example_id.clone(),
            ))
            .cloned()
            .ok_or_else(|| SkillEvaluationError::TrialFailed {
                example_id: example.example_id.clone(),
                reason: format!(
                    "no scripted trial for version {}",
                    package.pinned_ref.version
                ),
            })
    }
}

fn passing_runner(baseline_version: &str) -> ScriptedRunner {
    ScriptedRunner::new(baseline_version)
        .add(baseline_version, "held-1", output(true, 0.50, 500, 2, 0))
        .add(baseline_version, "held-2", output(true, 0.50, 500, 2, 0))
        .add(CANDIDATE_VERSION, "held-1", output(true, 0.75, 550, 3, 0))
        .add(CANDIDATE_VERSION, "held-2", output(true, 0.75, 550, 3, 0))
}

#[test]
fn passing_candidate_is_promoted_for_later_runs_and_rollback_restores_baseline() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let other = project("proj-other");
    let gate = SkillPromotionGate::new(rule()).unwrap();

    // In-flight run captured before evaluation: must keep baseline.
    let before_snapshot = registry.snapshot_for_run(&proj).unwrap();
    assert_eq!(before_snapshot.pin_for(ENV_SKILL), Some(&baseline_pin));

    let runner = passing_runner(&baseline_pin.version);
    let (report, verdict) = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &suite(&["held-1", "held-2"]),
            &runner,
        )
        .expect("passing candidate evaluates cleanly");

    assert_eq!(report.comparisons.len(), 2);
    assert!((report.quality_delta - 0.25).abs() < 1e-9);
    match &verdict {
        EvaluationVerdict::Promoted {
            promoted_version,
            promoted_pin,
            previous_pin,
            audit_record_index,
        } => {
            assert_eq!(promoted_version, CANDIDATE_VERSION);
            assert_eq!(promoted_pin.version, CANDIDATE_VERSION);
            assert_eq!(previous_pin, &baseline_pin);
            assert!(*audit_record_index >= 2);
        }
        other => panic!("expected Promoted, got {other:?}"),
    }
    let stored = store.get(&proj, &proposal_id).unwrap();
    assert_eq!(stored.status, ProposalStatus::Promoted);
    assert_eq!(
        registry.active_ref(&proj, ENV_SKILL).unwrap().version,
        CANDIDATE_VERSION
    );

    // The earlier snapshot still resolves the old baseline.
    assert_eq!(before_snapshot.pin_for(ENV_SKILL), Some(&baseline_pin));
    let before_pkg = before_snapshot.resolve(ENV_SKILL).unwrap();
    assert_eq!(before_pkg.pinned_ref, baseline_pin);

    // A later run resolves the promoted candidate.
    let after_snapshot = registry.snapshot_for_run(&proj).unwrap();
    assert_eq!(
        after_snapshot.pin_for(ENV_SKILL).unwrap().version,
        CANDIDATE_VERSION
    );
    assert_eq!(
        after_snapshot
            .resolve(ENV_SKILL)
            .unwrap()
            .pinned_ref
            .version,
        CANDIDATE_VERSION
    );

    // Another project still resolves its untouched baseline.
    let other_snapshot = registry.snapshot_for_run(&other).unwrap();
    assert_eq!(other_snapshot.pin_for(ENV_SKILL), Some(&baseline_pin));

    // Prior revision is retained in history alongside the candidate.
    let history = registry.history(&proj, ENV_SKILL).unwrap();
    assert!(history.iter().any(|r| r.pinned_ref == baseline_pin));
    assert!(history
        .iter()
        .any(|r| r.pinned_ref.version == CANDIDATE_VERSION && r.kind == RevisionKind::Override));

    // Rollback restores the baseline cleanly, appending an audit record
    // and deleting nothing: run-3 sees the baseline while run-2's
    // snapshot stays pinned to the promoted candidate.
    let rolled_back = registry
        .rollback_project_skill(&proj, ENV_SKILL, &baseline_pin)
        .expect("rollback to retained baseline succeeds");
    assert_eq!(rolled_back, baseline_pin);
    assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);

    let run3_snapshot = registry.snapshot_for_run(&proj).unwrap();
    assert_eq!(run3_snapshot.pin_for(ENV_SKILL), Some(&baseline_pin));
    assert_eq!(
        after_snapshot.pin_for(ENV_SKILL).unwrap().version,
        CANDIDATE_VERSION
    );
    assert_eq!(
        after_snapshot
            .resolve(ENV_SKILL)
            .unwrap()
            .pinned_ref
            .version,
        CANDIDATE_VERSION
    );

    let history_after = registry.history(&proj, ENV_SKILL).unwrap();
    assert!(
        history_after.len() > history.len(),
        "rollback appends an audit record"
    );
    assert_eq!(history_after.last().unwrap().kind, RevisionKind::Rollback);
    assert!(history_after
        .iter()
        .any(|r| r.pinned_ref.version == CANDIDATE_VERSION));
    // The promoted revision still resolves by exact pin for this project.
    let candidate_pin = after_snapshot.pin_for(ENV_SKILL).unwrap().clone();
    assert_eq!(
        registry
            .resolve_for_project(&proj, &candidate_pin)
            .unwrap()
            .pinned_ref,
        candidate_pin
    );
}

#[test]
fn gate_rollback_helper_restores_prior_revision() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let runner = passing_runner(&baseline_pin.version);
    let (_, verdict) = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &suite(&["held-1", "held-2"]),
            &runner,
        )
        .unwrap();
    assert!(matches!(verdict, EvaluationVerdict::Promoted { .. }));
    gate.rollback_promotion(&registry, &proj, ENV_SKILL, &baseline_pin)
        .expect("gate rollback succeeds");
    assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);
}

#[test]
fn schema_quality_cost_tool_and_unauthorized_regressions_are_rejected() {
    // Each scenario: (name, candidate held-1 output, candidate held-2 output, expected predicate)
    let scenarios: [(&str, SkillTrialOutput, SkillTrialOutput); 5] = [
        (
            "schema",
            output(false, 0.75, 550, 3, 0),
            output(true, 0.75, 550, 3, 0),
        ),
        (
            "quality",
            output(true, 0.40, 550, 3, 0),
            output(true, 0.40, 550, 3, 0),
        ),
        (
            "cost",
            output(true, 0.75, 5000, 3, 0),
            output(true, 0.75, 5000, 3, 0),
        ),
        (
            "tools",
            output(true, 0.75, 550, 50, 0),
            output(true, 0.75, 550, 50, 0),
        ),
        (
            "unauthorized",
            output(true, 0.75, 550, 3, 1),
            output(true, 0.75, 550, 3, 0),
        ),
    ];
    for (name, cand1, cand2) in scenarios {
        let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
        let gate = SkillPromotionGate::new(rule()).unwrap();
        let runner = ScriptedRunner::new(&baseline_pin.version)
            .add(
                &baseline_pin.version,
                "held-1",
                output(true, 0.50, 500, 2, 0),
            )
            .add(
                &baseline_pin.version,
                "held-2",
                output(true, 0.50, 500, 2, 0),
            )
            .add(CANDIDATE_VERSION, "held-1", cand1)
            .add(CANDIDATE_VERSION, "held-2", cand2);
        let (_, verdict) = gate
            .evaluate_and_apply(
                &registry,
                &store,
                &proj,
                &proposal_id,
                &suite(&["held-1", "held-2"]),
                &runner,
            )
            .unwrap_or_else(|e| panic!("{name} scenario must evaluate, got {e}"));
        match &verdict {
            EvaluationVerdict::Rejected { reasons } => {
                assert!(!reasons.is_empty(), "{name} scenario must carry reasons");
                let expected = match name {
                    "schema" => reasons
                        .iter()
                        .any(|r| matches!(r, RejectionReason::SchemaRegression { .. })),
                    "quality" => reasons.iter().any(|r| {
                        matches!(
                            r,
                            RejectionReason::QualityRegression { .. }
                                | RejectionReason::SingleExampleQualityDrop { .. }
                        )
                    }),
                    "cost" => reasons
                        .iter()
                        .any(|r| matches!(r, RejectionReason::CostCeilingExceeded { .. })),
                    "tools" => reasons
                        .iter()
                        .any(|r| matches!(r, RejectionReason::ToolCallCeilingExceeded { .. })),
                    "unauthorized" => reasons
                        .iter()
                        .any(|r| matches!(r, RejectionReason::UnauthorizedToolAttempt { .. })),
                    _ => false,
                };
                assert!(expected, "{name} scenario reasons: {reasons:?}");
            }
            other => panic!("{name} scenario expected Rejected, got {other:?}"),
        }
        assert_eq!(
            registry.active_ref(&proj, ENV_SKILL).unwrap(),
            baseline_pin,
            "{name} must not move the pin"
        );
        let stored = store.get(&proj, &proposal_id).unwrap();
        assert_eq!(
            stored.status,
            ProposalStatus::Rejected,
            "{name} proposal must be Rejected"
        );
        assert_ne!(stored.status, ProposalStatus::Promoted);
    }
}

#[test]
fn sub_threshold_improvement_is_inconclusive_and_keeps_baseline() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let runner = ScriptedRunner::new(&baseline_pin.version)
        .add(
            &baseline_pin.version,
            "held-1",
            output(true, 0.50, 500, 2, 0),
        )
        .add(
            &baseline_pin.version,
            "held-2",
            output(true, 0.50, 500, 2, 0),
        )
        .add(CANDIDATE_VERSION, "held-1", output(true, 0.51, 500, 2, 0))
        .add(CANDIDATE_VERSION, "held-2", output(true, 0.51, 500, 2, 0));
    let (_, verdict) = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &suite(&["held-1", "held-2"]),
            &runner,
        )
        .unwrap();
    match &verdict {
        EvaluationVerdict::Inconclusive { reasons } => {
            assert!(
                reasons.iter().any(|r| matches!(
                    r,
                    InconclusiveReason::QualityImprovementBelowMinimum { .. }
                )),
                "reasons: {reasons:?}"
            );
        }
        other => panic!("expected Inconclusive, got {other:?}"),
    }
    assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);
    assert_eq!(
        store.get(&proj, &proposal_id).unwrap().status,
        ProposalStatus::Evaluated
    );
}

#[test]
fn too_few_held_out_examples_is_inconclusive_and_keeps_baseline() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let runner = passing_runner(&baseline_pin.version);
    let (report, verdict) = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &suite(&["held-1"]),
            &runner,
        )
        .unwrap();
    assert_eq!(report.comparisons.len(), 1);
    match &verdict {
        EvaluationVerdict::Inconclusive { reasons } => {
            assert!(
                reasons.iter().any(|r| matches!(
                    r,
                    InconclusiveReason::InsufficientHeldOutExamples {
                        completed: 1,
                        required: 2
                    }
                )),
                "reasons: {reasons:?}"
            );
        }
        other => panic!("expected Inconclusive, got {other:?}"),
    }
    assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);
}

#[test]
fn dry_run_compare_never_moves_pin_or_status() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let runner = passing_runner(&baseline_pin.version);
    let report = gate
        .compare(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &suite(&["held-1", "held-2"]),
            &runner,
        )
        .unwrap();
    assert_eq!(report.baseline_metrics.examples_compared, 2);
    assert!((report.candidate_metrics.mean_quality_score - 0.75).abs() < 1e-9);
    assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);
    assert_eq!(
        store.get(&proj, &proposal_id).unwrap().status,
        ProposalStatus::Proposed
    );
}

#[test]
fn cross_project_evaluation_is_rejected() {
    let (registry, store, _proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let runner = passing_runner(&baseline_pin.version);
    let err = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &project("proj-other"),
            &proposal_id,
            &suite(&["held-1", "held-2"]),
            &runner,
        )
        .expect_err("cross-project evaluation must fail");
    assert!(
        matches!(err, SkillEvaluationError::Proposal(_)),
        "got {err:?}"
    );
}

#[test]
fn invalid_rules_and_nan_scores_are_rejected_fail_closed() {
    // NaN threshold.
    let mut nan_rule = rule();
    nan_rule.min_quality_improvement = f64::NAN;
    assert!(matches!(
        nan_rule.validate(),
        Err(SkillEvaluationError::InvalidAcceptanceRule { .. })
    ));
    assert!(SkillPromotionGate::new(nan_rule).is_err());

    // Infinite cost ratio.
    let mut inf_rule = rule();
    inf_rule.max_cost_increase_ratio = f64::INFINITY;
    assert!(matches!(
        inf_rule.validate(),
        Err(SkillEvaluationError::InvalidAcceptanceRule { .. })
    ));

    // Ratio below 1.0.
    let mut low_rule = rule();
    low_rule.max_tool_call_increase_ratio = 0.5;
    assert!(low_rule.validate().is_err());

    // NaN, infinite, and out-of-range trial scores cannot be constructed.
    assert!(matches!(
        SkillTrialOutput::new(true, f64::NAN, 1, 1, 0, None),
        Err(SkillEvaluationError::InvalidTrialOutput { .. })
    ));
    assert!(SkillTrialOutput::new(true, f64::INFINITY, 1, 1, 0, None).is_err());
    assert!(SkillTrialOutput::new(true, 1.5, 1, 1, 0, None).is_err());
    assert!(SkillTrialOutput::new(true, -0.1, 1, 1, 0, None).is_err());

    // A NaN score smuggled through the pub fields is caught by the
    // gate: baseline stays, nothing is promoted.
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let mut poisoned = output(true, 0.75, 550, 3, 0);
    poisoned.quality_score = f64::NAN;
    let runner = ScriptedRunner::new(&baseline_pin.version)
        .add(
            &baseline_pin.version,
            "held-1",
            output(true, 0.50, 500, 2, 0),
        )
        .add(
            &baseline_pin.version,
            "held-2",
            output(true, 0.50, 500, 2, 0),
        )
        .add(CANDIDATE_VERSION, "held-1", poisoned)
        .add(CANDIDATE_VERSION, "held-2", output(true, 0.75, 550, 3, 0));
    let (_, verdict) = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &suite(&["held-1", "held-2"]),
            &runner,
        )
        .unwrap();
    assert!(
        !matches!(verdict, EvaluationVerdict::Promoted { .. }),
        "got {verdict:?}"
    );
    assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);
}

#[test]
fn duplicate_and_empty_held_out_ids_are_rejected() {
    let err = HeldOutSuite::new(vec![
        HeldOutExample::new("held-1", "first prompt").unwrap(),
        HeldOutExample::new("held-1", "second prompt").unwrap(),
    ])
    .expect_err("duplicate ids must be rejected");
    assert!(
        matches!(err, SkillEvaluationError::DuplicateExampleId { .. }),
        "got {err:?}"
    );

    let err = HeldOutSuite::new(vec![]).expect_err("empty suite must be rejected");
    assert!(matches!(
        err,
        SkillEvaluationError::InvalidHeldOutSuite { .. }
    ));

    assert!(HeldOutExample::new("", "prompt").is_err());
    assert!(HeldOutExample::new("held-1", "  ").is_err());
}

#[test]
fn held_out_suite_overlapping_motivation_examples_is_rejected() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let runner = passing_runner(&baseline_pin.version);
    let overlapping = HeldOutSuite::new(vec![
        HeldOutExample::new(
            "held-1",
            "Motivation example prompt about a pillar near the anchor.",
        )
        .unwrap(),
        HeldOutExample::new("held-2", "Held-out prompt for held-2").unwrap(),
    ])
    .unwrap();
    let err = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &overlapping,
            &runner,
        )
        .expect_err("overlap with motivation examples must be rejected");
    assert!(
        matches!(err, SkillEvaluationError::HeldOutOverlap { .. }),
        "got {err:?}"
    );
    assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);
}

fn interrupter_package() -> SkillPackage {
    let mut value: serde_json::Value =
        serde_json::from_str(&env_raw()).expect("built-in package parses");
    value["version"] = serde_json::json!("1.2.0");
    let marker = "INTERRUPTER RULE: a newer pin installed after evaluation began.";
    value["instructions"] = serde_json::json!(format!(
        "{marker} {}",
        value["instructions"].as_str().unwrap_or_default()
    ));
    load_package_str(&serde_json::to_string(&value).expect("value serializes"))
        .expect("interrupter package is valid Contract v1")
}

/// Runner that installs a different active pin mid-evaluation: on the
/// first candidate trial it registers the interrupter package for the
/// same project and skill, simulating a promotion or override that
/// lands between the baseline capture in `run_trials` and the
/// promotion apply step.
struct PinChangingRunner {
    inner: ScriptedRunner,
    registry: VersionedSkillRegistry,
    proj: ProjectId,
    interrupt: SkillPackage,
    fired: std::sync::atomic::AtomicBool,
}

impl slate_agents::SkillTrialRunner for PinChangingRunner {
    fn run_trial(
        &self,
        package: &SkillPackage,
        example: &HeldOutExample,
    ) -> Result<SkillTrialOutput, SkillEvaluationError> {
        if package.pinned_ref.version == CANDIDATE_VERSION
            && !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.registry
                .register_project_package(&self.proj, self.interrupt.clone())
                .expect("interrupter pin registers cleanly");
        }
        self.inner.run_trial(package, example)
    }
}

#[test]
fn promotion_fails_cleanly_when_active_pin_changes_after_evaluation() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let interrupt = interrupter_package();
    let interrupter_pin = interrupt.pinned_ref.clone();
    let runner = PinChangingRunner {
        inner: passing_runner(&baseline_pin.version),
        registry: registry.clone(),
        proj: proj.clone(),
        interrupt,
        fired: std::sync::atomic::AtomicBool::new(false),
    };
    let err = gate
        .evaluate_and_apply(
            &registry,
            &store,
            &proj,
            &proposal_id,
            &suite(&["held-1", "held-2"]),
            &runner,
        )
        .expect_err("promotion against a stale baseline must fail");
    match &err {
        SkillEvaluationError::StaleBaseline(conflict) => {
            assert_eq!(&conflict.project_id, &proj);
            assert_eq!(conflict.skill_id, ENV_SKILL);
            assert_eq!(conflict.expected_active.as_ref(), Some(&baseline_pin));
            assert_eq!(conflict.actual_active.as_ref(), Some(&interrupter_pin));
        }
        other => panic!("expected StaleBaseline, got {other:?}"),
    }
    // The newer pin installed mid-evaluation is NOT overwritten by the
    // candidate, and the proposal is not marked promoted or rejected.
    assert_eq!(
        registry.active_ref(&proj, ENV_SKILL).unwrap(),
        interrupter_pin
    );
    assert_ne!(
        registry.active_ref(&proj, ENV_SKILL).unwrap().version,
        CANDIDATE_VERSION
    );
    assert_eq!(
        store.get(&proj, &proposal_id).unwrap().status,
        ProposalStatus::Evaluated
    );
}

#[test]
fn overflowing_aggregate_trial_metrics_fail_closed() {
    let cost_overflow = SkillTrialOutput::new(true, 0.75, u64::MAX / 2 + 10, 3, 0, None).unwrap();
    let tool_overflow = SkillTrialOutput::new(true, 0.75, 550, u32::MAX / 2 + 10, 0, None).unwrap();
    let unauthorized_overflow =
        SkillTrialOutput::new(true, 0.75, 550, 3, u32::MAX / 2 + 10, None).unwrap();
    let scenarios: [(&str, SkillTrialOutput, &str); 3] = [
        ("cost_minor", cost_overflow, "cost_minor"),
        ("tool_calls", tool_overflow, "tool_calls"),
        (
            "unauthorized_tool_attempts",
            unauthorized_overflow,
            "unauthorized_tool_attempts",
        ),
    ];
    for (name, candidate_out, field) in scenarios {
        let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
        let gate = SkillPromotionGate::new(rule()).unwrap();
        let runner = ScriptedRunner::new(&baseline_pin.version)
            .add(
                &baseline_pin.version,
                "held-1",
                output(true, 0.50, 500, 2, 0),
            )
            .add(
                &baseline_pin.version,
                "held-2",
                output(true, 0.50, 500, 2, 0),
            )
            .add(CANDIDATE_VERSION, "held-1", candidate_out.clone())
            .add(CANDIDATE_VERSION, "held-2", candidate_out);
        let err = gate
            .evaluate_and_apply(
                &registry,
                &store,
                &proj,
                &proposal_id,
                &suite(&["held-1", "held-2"]),
                &runner,
            )
            .expect_err(&format!("{name} overflow must error"));
        assert!(
            matches!(
                &err,
                SkillEvaluationError::MetricOverflow { field: f } if f == field
            ),
            "{name} scenario expected MetricOverflow({field}), got {err:?}"
        );
        assert_eq!(
            registry.active_ref(&proj, ENV_SKILL).unwrap(),
            baseline_pin,
            "{name} overflow must not move the pin"
        );
        assert_eq!(
            store.get(&proj, &proposal_id).unwrap().status,
            ProposalStatus::Proposed,
            "{name} overflow must not finalize the proposal"
        );
    }
}

#[test]
fn repeated_inconclusive_evaluation_succeeds_twice() {
    let (registry, store, proj, proposal_id, baseline_pin) = setup("project-alpha");
    let gate = SkillPromotionGate::new(rule()).unwrap();
    let runner = ScriptedRunner::new(&baseline_pin.version)
        .add(
            &baseline_pin.version,
            "held-1",
            output(true, 0.50, 500, 2, 0),
        )
        .add(
            &baseline_pin.version,
            "held-2",
            output(true, 0.50, 500, 2, 0),
        )
        .add(CANDIDATE_VERSION, "held-1", output(true, 0.51, 500, 2, 0))
        .add(CANDIDATE_VERSION, "held-2", output(true, 0.51, 500, 2, 0));
    for _ in 0..2 {
        let (_, verdict) = gate
            .evaluate_and_apply(
                &registry,
                &store,
                &proj,
                &proposal_id,
                &suite(&["held-1", "held-2"]),
                &runner,
            )
            .expect("repeated inconclusive evaluation must succeed");
        assert!(
            matches!(verdict, EvaluationVerdict::Inconclusive { .. }),
            "got {verdict:?}"
        );
        assert_eq!(registry.active_ref(&proj, ENV_SKILL).unwrap(), baseline_pin);
        assert_eq!(
            store.get(&proj, &proposal_id).unwrap().status,
            ProposalStatus::Evaluated
        );
    }
}
