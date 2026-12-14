//! SLA-56 acceptance tests: independent review before accepting
//! worker output. Out-of-scope diffs, unevaluated skill changes,
//! self-review, and failing or stale CI are rejected with actionable
//! revisions; a passing review alone never completes work.

use std::time::Duration;

use slate_agents::{EvaluationVerdict, ProposalId, SkillComparisonReport, SkillEvalMetrics};
use slate_app::dev_review::{
    ChangedFile, CiResult, CiStatus, CompletedWork, IntegrationEvidence, ReviewError,
    ReviewIndependence, ReviewOutcome, ReviewPolicy, ReviewRequest, ReviewSession,
    ReviewSessionState, ReviewVerdict, ReviewerContext, RevisionCategory, SkillEvaluationArtifact,
    SkillEvaluationStatus, WorkerContext, MAX_PATCH_SUMMARY_BYTES, MAX_PATH_BYTES,
};
use slate_app::dev_worktree::{DevModelRoute, DevRole, DevWorkPacket};
use slate_domain::{ContentHash, PinnedSkillRef, ProjectId};

const BASE_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const HEAD_SHA: &str = "89abcdef0123456789abcdef0123456789abcdef";
const OTHER_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MERGE_SHA: &str = "fedcba9876543210fedcba9876543210fedcba98";
const BRANCH: &str = "achmilenko58/sla-56-require-independent-review-before";

fn muse_route() -> DevModelRoute {
    DevModelRoute::new("muse", "muse-ember-1.1", "high").expect("muse route")
}

fn reviewer_route() -> DevModelRoute {
    DevModelRoute::new("antigravity", "gemini-4-neon", "high").expect("reviewer route")
}

fn packet_with(allowed: &[&str], role: DevRole) -> DevWorkPacket {
    DevWorkPacket {
        packet_id: "pkt-sla56".to_string(),
        issue_id: "SLA-56".to_string(),
        role,
        base_sha: BASE_SHA.to_string(),
        allowed_paths: allowed.iter().map(|s| (*s).to_string()).collect(),
        denied_tools: vec!["push".to_string()],
        verification_commands: vec!["./scripts/ci-offline.sh".to_string()],
        timeout: Duration::from_secs(60),
        max_log_bytes: 64 * 1024,
    }
}

fn worker() -> WorkerContext {
    WorkerContext::new("worker-1", "worker-session-1", muse_route())
}

fn reviewer() -> ReviewerContext {
    ReviewerContext::distinct_route("reviewer-1", "reviewer-session-1", reviewer_route())
}

fn ci_pass() -> CiResult {
    CiResult::passed(HEAD_SHA, "./scripts/ci-offline.sh")
}

/// A clean, approvable request: in-scope change, passing CI at head.
fn clean_request() -> ReviewRequest {
    ReviewRequest {
        packet: packet_with(&["app/"], DevRole::Implementation),
        worker: worker(),
        reviewer: reviewer(),
        head_sha: HEAD_SHA.to_string(),
        branch: BRANCH.to_string(),
        changed_files: vec![ChangedFile::modified("app/src/dev_review.rs")],
        patch_summary: "add the independent dev review module".to_string(),
        ci_results: vec![ci_pass()],
        skill_evaluations: Vec::new(),
        prior_review_rounds: 0,
    }
}

fn skill_request() -> ReviewRequest {
    let mut request = clean_request();
    request.packet = packet_with(&["skills/"], DevRole::Implementation);
    request.changed_files = vec![ChangedFile::modified("skills/creative-director/skill.json")];
    request.patch_summary = "update the creative-director skill package".to_string();
    request
}

fn passing_skill_artifact() -> SkillEvaluationArtifact {
    SkillEvaluationArtifact::passed(
        "slate.creative-director",
        "skills/creative-director/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-creative-director",
        3,
    )
}

fn has_directive(outcome: &ReviewOutcome, category: RevisionCategory, target: &str) -> bool {
    outcome
        .directives
        .iter()
        .any(|d| d.category == category && d.target == target)
}

fn evaluate(request: &ReviewRequest) -> ReviewOutcome {
    slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), request)
        .expect("review evaluates")
}

fn integration_evidence() -> IntegrationEvidence {
    IntegrationEvidence {
        reviewed_head_sha: HEAD_SHA.to_string(),
        integration_commit_sha: MERGE_SHA.to_string(),
        target_branch: "development".to_string(),
        verification_ref: "merge-record-sla56-1".to_string(),
        pr_ref: Some("pr-56".to_string()),
    }
}

#[test]
fn clean_in_scope_change_is_approved_pending_integration_only() {
    let outcome = evaluate(&clean_request());
    assert_eq!(outcome.verdict, ReviewVerdict::ApprovedPendingIntegration);
    assert!(outcome.is_approved_pending_integration());
    assert!(outcome.directives.is_empty());
    assert!(outcome.violating_paths.is_empty());
    assert_eq!(outcome.checked_paths, vec!["app/src/dev_review.rs"]);
    assert_eq!(outcome.head_sha, HEAD_SHA);
    assert_eq!(outcome.round, 1);
}

#[test]
fn out_of_scope_change_is_rejected_with_actionable_revision_naming_path() {
    let mut request = clean_request();
    request
        .changed_files
        .push(ChangedFile::modified("crates/evil.rs"));
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(outcome.violating_paths, vec!["crates/evil.rs"]);
    assert!(has_directive(
        &outcome,
        RevisionCategory::OutOfScopePath,
        "crates/evil.rs"
    ));
    let directive = outcome
        .directives
        .iter()
        .find(|d| d.target == "crates/evil.rs")
        .expect("directive names the violating path");
    assert!(directive
        .rationale
        .contains("outside the packet allowedPaths"));
    assert!(directive.action.contains("revert"));
    assert!(directive.action.contains("app/"));
    assert!(!directive.action.trim().is_empty());
}

#[test]
fn sibling_prefix_is_not_inside_allowed_directory() {
    let mut request = clean_request();
    request.packet = packet_with(&["app/src/"], DevRole::Implementation);
    request.changed_files = vec![ChangedFile::modified("app/src-extra/evil.rs")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(outcome.violating_paths, vec!["app/src-extra/evil.rs"]);
}

#[test]
fn exact_file_allowed_path_does_not_match_descendants() {
    let mut request = clean_request();
    request.packet = packet_with(&["app/config.toml"], DevRole::Implementation);

    request.changed_files = vec![ChangedFile::modified("app/config.toml")];
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );

    request.changed_files = vec![ChangedFile::modified("app/config.toml/extra")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(outcome.violating_paths, vec!["app/config.toml/extra"]);
    assert!(has_directive(
        &outcome,
        RevisionCategory::OutOfScopePath,
        "app/config.toml/extra"
    ));

    // A directory entry (trailing `/`) still permits descendants.
    request.packet = packet_with(&["app/"], DevRole::Implementation);
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );
}

#[test]
fn traversal_absolute_and_unnormalized_paths_are_rejected() {
    let mut request = clean_request();
    request.changed_files = vec![
        ChangedFile::modified("../outside.rs"),
        ChangedFile::modified("/abs.rs"),
        ChangedFile::modified("app/../crates/evil.rs"),
        ChangedFile::modified("app//file.rs"),
        ChangedFile::modified("app\\evil.rs"),
        ChangedFile::modified("C:/evil.rs"),
        ChangedFile::modified("./app/file.rs"),
    ];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    for raw in [
        "../outside.rs",
        "/abs.rs",
        "app/../crates/evil.rs",
        "app//file.rs",
        "app\\evil.rs",
        "C:/evil.rs",
        "./app/file.rs",
    ] {
        assert!(
            has_directive(&outcome, RevisionCategory::InvalidPath, raw),
            "missing InvalidPath directive for {raw:?}: {:?}",
            outcome.directives
        );
    }
    assert!(outcome.checked_paths.is_empty());
}

#[test]
fn rename_destination_out_of_scope_is_rejected() {
    let mut request = clean_request();
    request.changed_files = vec![ChangedFile::renamed("app/old.rs", "crates/new.rs")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(outcome.violating_paths, vec!["crates/new.rs"]);
    assert!(has_directive(
        &outcome,
        RevisionCategory::OutOfScopePath,
        "crates/new.rs"
    ));
}

#[test]
fn rename_within_scope_passes() {
    let mut request = clean_request();
    request.changed_files = vec![ChangedFile::renamed("app/old.rs", "app/new.rs")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::ApprovedPendingIntegration);
    assert_eq!(outcome.checked_paths, vec!["app/new.rs", "app/old.rs"]);
}

#[test]
fn allowed_glob_patterns_match_segment_aware() {
    let mut request = clean_request();
    request.packet = packet_with(&["docs/**/*.md", "app/src/dev_*.rs"], DevRole::Testing);
    request.changed_files = vec![
        ChangedFile::modified("docs/book/chapter.md"),
        ChangedFile::modified("app/src/dev_review.rs"),
    ];
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );

    request.changed_files = vec![ChangedFile::modified("docs/book/chapter.txt")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.violating_paths, vec!["docs/book/chapter.txt"]);
}

#[test]
fn empty_diff_is_revision_required() {
    let mut request = clean_request();
    request.changed_files = Vec::new();
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(&outcome, RevisionCategory::EmptyDiff, "diff"));
}

#[test]
fn missing_patch_summary_is_revision_required() {
    let mut request = clean_request();
    request.patch_summary = "  ".to_string();
    let outcome = evaluate(&request);
    assert!(has_directive(
        &outcome,
        RevisionCategory::MissingPatchSummary,
        "patch-summary"
    ));
}

#[test]
fn oversized_patch_summary_is_typed_error() {
    let mut request = clean_request();
    request.patch_summary = "x".repeat(MAX_PATCH_SUMMARY_BYTES + 1);
    let err = slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), &request)
        .expect_err("oversized patch summary must fail");
    assert!(matches!(err, ReviewError::OversizedInput { .. }), "{err:?}");
}

#[test]
fn skill_change_missing_evaluation_is_rejected() {
    let outcome = evaluate(&skill_request());
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(
        outcome.touched_skill_roots,
        vec!["skills/creative-director"]
    );
    assert!(has_directive(
        &outcome,
        RevisionCategory::MissingSkillEvaluation,
        "skills/creative-director"
    ));
}

#[test]
fn skill_author_packet_without_evaluation_is_rejected() {
    let mut request = skill_request();
    request.packet.role = DevRole::SkillAuthor;
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::MissingSkillEvaluation,
        "skills/creative-director"
    ));
}

fn passing_pitch_critic_artifact() -> SkillEvaluationArtifact {
    SkillEvaluationArtifact::passed(
        "slate.pitch-critic",
        "skills/pitch-critic/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-pitch-critic",
        3,
    )
}

fn passing_other_skill_artifact() -> SkillEvaluationArtifact {
    SkillEvaluationArtifact::passed(
        "slate.other-skill",
        "skills/other-skill/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-other-skill",
        3,
    )
}

#[test]
fn skill_author_no_skills_path_and_no_skills_scope_fails_closed() {
    let mut request = clean_request();
    request.packet = packet_with(&["docs/"], DevRole::SkillAuthor);
    request.changed_files = vec![ChangedFile::modified("docs/guide.md")];
    request.patch_summary = "update the skill authoring guide".to_string();
    request.skill_evaluations = vec![passing_pitch_critic_artifact()];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(outcome.touched_skill_roots.is_empty());
    assert!(outcome.violating_paths.is_empty());
    assert!(has_directive(
        &outcome,
        RevisionCategory::SkillEvaluationMismatch,
        "skills"
    ));
    let directive = outcome
        .directives
        .iter()
        .find(|d| d.category == RevisionCategory::SkillEvaluationMismatch)
        .expect("mismatch directive names the unbound evaluation");
    assert!(
        directive
            .rationale
            .contains("declares no skills/<root> allowed path"),
        "rationale must fail closed on the missing skills scope: {}",
        directive.rationale
    );
    assert!(
        directive.rationale.contains("cannot be verified"),
        "rationale must explain the unverifiable authored skill: {}",
        directive.rationale
    );

    request.skill_evaluations = Vec::new();
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::MissingSkillEvaluation,
        "skills"
    ));
}

#[test]
fn skill_author_no_skills_path_requires_evaluation_for_allowed_root() {
    let mut request = clean_request();
    request.packet = packet_with(&["skills/pitch-critic/", "docs/"], DevRole::SkillAuthor);
    request.changed_files = vec![ChangedFile::modified("docs/guide.md")];
    request.patch_summary = "update the skill authoring guide".to_string();

    request.skill_evaluations = vec![passing_other_skill_artifact()];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::SkillEvaluationMismatch,
        "skills"
    ));
    let directive = outcome
        .directives
        .iter()
        .find(|d| d.category == RevisionCategory::SkillEvaluationMismatch)
        .expect("mismatch directive names the unbound evaluation");
    assert!(
        directive.rationale.contains("do not bind"),
        "rationale must name the unbound evaluation: {}",
        directive.rationale
    );
    assert!(
        directive.rationale.contains("skills/pitch-critic"),
        "rationale must name the allowed skill root: {}",
        directive.rationale
    );

    request.skill_evaluations = vec![passing_pitch_critic_artifact()];
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );
}

#[test]
fn skill_change_with_failing_evaluation_is_rejected() {
    let mut request = skill_request();
    request.skill_evaluations = vec![SkillEvaluationArtifact::failed(
        "slate.creative-director",
        "skills/creative-director/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-creative-director",
        3,
    )];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::FailedSkillEvaluation,
        "skills/creative-director"
    ));
}

#[test]
fn skill_change_with_inconclusive_evaluation_is_rejected() {
    let mut request = skill_request();
    request.skill_evaluations = vec![SkillEvaluationArtifact::inconclusive(
        "slate.creative-director",
        "skills/creative-director/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-creative-director",
        3,
    )];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::FailedSkillEvaluation,
        "skills/creative-director"
    ));
}

#[test]
fn skill_change_with_mismatched_evaluation_is_rejected() {
    let mut request = skill_request();
    request.skill_evaluations = vec![SkillEvaluationArtifact::passed(
        "slate.pitch-critic",
        "skills/pitch-critic/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-pitch-critic",
        3,
    )];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::SkillEvaluationMismatch,
        "skills/creative-director"
    ));
}

#[test]
fn skill_change_with_stale_evaluation_is_rejected() {
    let mut request = skill_request();
    request.skill_evaluations = vec![{
        let mut artifact = passing_skill_artifact();
        artifact.head_sha = OTHER_SHA.to_string();
        artifact
    }];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::StaleSkillEvaluation,
        "skills/creative-director"
    ));
}

#[test]
fn skill_change_with_zero_example_evaluation_is_rejected() {
    let mut request = skill_request();
    request.skill_evaluations = vec![SkillEvaluationArtifact::passed(
        "slate.creative-director",
        "skills/creative-director/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-creative-director",
        0,
    )];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::FailedSkillEvaluation,
        "skills/creative-director"
    ));
}

#[test]
fn skill_change_with_passing_evaluation_at_head_passes() {
    let mut request = skill_request();
    request.skill_evaluations = vec![passing_skill_artifact()];
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );
}

#[test]
fn skill_evaluation_from_promotion_report_passes_review() {
    let baseline_pin = PinnedSkillRef {
        skill_id: "slate.creative-director".to_string(),
        version: "1.0.0".to_string(),
        content_hash: ContentHash::new("b".repeat(64)).expect("hash"),
    };
    let candidate_pin = PinnedSkillRef {
        skill_id: "slate.creative-director".to_string(),
        version: "1.1.0".to_string(),
        content_hash: ContentHash::new("a".repeat(64)).expect("hash"),
    };
    let metrics = SkillEvalMetrics {
        examples_compared: 3,
        schema_valid_count: 3,
        schema_pass_rate: 1.0,
        mean_quality_score: 0.9,
        total_cost_minor: 0,
        total_tool_calls: 0,
        total_unauthorized_tool_attempts: 0,
    };
    let report = SkillComparisonReport {
        project_id: ProjectId::new("proj-1".to_string()).expect("project"),
        proposal_id: ProposalId::new("proposal-1").expect("proposal"),
        skill_id: "slate.creative-director".to_string(),
        baseline_pin: baseline_pin.clone(),
        candidate_pin: candidate_pin.clone(),
        baseline_metrics: metrics.clone(),
        candidate_metrics: metrics,
        quality_delta: 0.1,
        comparisons: Vec::new(),
        invalid_trials: 0,
    };
    let verdict = EvaluationVerdict::Promoted {
        promoted_version: "1.1.0".to_string(),
        promoted_pin: candidate_pin.clone(),
        previous_pin: baseline_pin,
        audit_record_index: 2,
    };
    let artifact = SkillEvaluationArtifact::from_comparison_report(
        &report,
        &verdict,
        "skills/creative-director/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-creative-director",
    );
    assert_eq!(artifact.status, SkillEvaluationStatus::Promoted);
    assert_eq!(artifact.examples_compared, 3);
    assert_eq!(
        artifact.content_hash.as_deref(),
        Some(candidate_pin.content_hash.as_str())
    );
    assert_eq!(
        artifact.skill_root().as_deref(),
        Some("skills/creative-director")
    );
    artifact.validate().expect("artifact is well formed");

    let mut request = skill_request();
    request.skill_evaluations = vec![artifact];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::ApprovedPendingIntegration);
}

#[test]
fn worker_self_review_by_identity_is_rejected() {
    let mut request = clean_request();
    request.reviewer =
        ReviewerContext::distinct_route("worker-1", "reviewer-session-1", reviewer_route());
    let err = slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), &request)
        .expect_err("self-review must fail");
    assert!(matches!(err, ReviewError::SelfReview { .. }), "{err:?}");
}

#[test]
fn worker_self_review_by_session_is_rejected() {
    let mut request = clean_request();
    request.reviewer =
        ReviewerContext::distinct_route("reviewer-1", "worker-session-1", reviewer_route());
    let err = slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), &request)
        .expect_err("shared session must fail");
    assert!(matches!(err, ReviewError::SelfReview { .. }), "{err:?}");
}

#[test]
fn distinct_route_reviewer_on_author_route_is_not_isolated() {
    let mut request = clean_request();
    request.reviewer =
        ReviewerContext::distinct_route("reviewer-1", "reviewer-session-1", muse_route());
    let err = slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), &request)
        .expect_err("identical route must fail");
    assert!(
        matches!(err, ReviewError::ContextNotIsolated { .. }),
        "{err:?}"
    );
}

#[test]
fn reviewer_sharing_mutable_worker_state_is_rejected() {
    let mut request = clean_request();
    request.reviewer.shared_mutable_state_with_worker = true;
    let err = slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), &request)
        .expect_err("shared mutable state must fail");
    assert!(
        matches!(err, ReviewError::ContextNotIsolated { .. }),
        "{err:?}"
    );
}

#[test]
fn independent_step_on_author_route_with_safeguards_passes() {
    let mut request = clean_request();
    request.reviewer =
        ReviewerContext::independent_step("reviewer-1", "reviewer-session-1", muse_route());
    request.reviewer.independence = ReviewIndependence::IndependentStep {
        fresh_session: true,
        no_author_context_carryover: true,
    };
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::ApprovedPendingIntegration);
}

#[test]
fn independent_step_without_safeguards_is_rejected() {
    let mut request = clean_request();
    request.reviewer =
        ReviewerContext::independent_step("reviewer-1", "reviewer-session-1", muse_route());
    request.reviewer.independence = ReviewIndependence::IndependentStep {
        fresh_session: true,
        no_author_context_carryover: false,
    };
    let err = slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), &request)
        .expect_err("missing carryover safeguard must fail");
    assert!(
        matches!(err, ReviewError::ContextNotIsolated { .. }),
        "{err:?}"
    );
}

#[test]
fn failing_ci_blocks_approval() {
    let mut request = clean_request();
    request.ci_results = vec![CiResult::failed(HEAD_SHA, "./scripts/ci-offline.sh")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::CiFailed,
        "./scripts/ci-offline.sh"
    ));
}

#[test]
fn missing_ci_blocks_approval() {
    let mut request = clean_request();
    request.ci_results = Vec::new();
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::CiMissingOrSkipped,
        "ci-offline.sh"
    ));
}

#[test]
fn skipped_ci_blocks_approval() {
    let mut request = clean_request();
    request.ci_results = vec![CiResult::skipped(HEAD_SHA, "./scripts/ci-offline.sh")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::CiMissingOrSkipped,
        "./scripts/ci-offline.sh"
    ));
}

#[test]
fn pending_ci_blocks_approval() {
    let mut request = clean_request();
    request.ci_results = vec![CiResult::new(
        HEAD_SHA,
        CiStatus::Pending,
        "./scripts/ci-offline.sh",
    )];
    let outcome = evaluate(&request);
    assert!(has_directive(
        &outcome,
        RevisionCategory::CiMissingOrSkipped,
        "./scripts/ci-offline.sh"
    ));
}

#[test]
fn stale_head_ci_blocks_approval() {
    let mut request = clean_request();
    request.ci_results = vec![CiResult::passed(OTHER_SHA, "./scripts/ci-offline.sh")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::CiHeadMismatch,
        OTHER_SHA
    ));
}

#[test]
fn revisions_returned_within_cap_and_exceeding_cap_stops() {
    let policy = ReviewPolicy::new(2).expect("policy");
    let mut request = clean_request();
    request.changed_files = vec![ChangedFile::modified("crates/evil.rs")];

    let first =
        slate_app::dev_review::evaluate_review(&policy, &request).expect("round 1 evaluates");
    assert_eq!(first.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(first.round, 1);
    assert!(!first.directives.is_empty());

    request.prior_review_rounds = 1;
    let second =
        slate_app::dev_review::evaluate_review(&policy, &request).expect("round 2 evaluates");
    assert_eq!(second.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(second.round, 2);

    request.prior_review_rounds = 2;
    let third =
        slate_app::dev_review::evaluate_review(&policy, &request).expect("round 3 evaluates");
    assert_eq!(third.verdict, ReviewVerdict::StoppedAtCap);
    assert!(third.is_stopped_at_cap());
    assert_eq!(third.round, 3);
    assert!(has_directive(
        &third,
        RevisionCategory::OutOfScopePath,
        "crates/evil.rs"
    ));
}

#[test]
fn zero_revision_cap_policy_is_rejected() {
    let err = ReviewPolicy::new(0).expect_err("zero cap must fail");
    assert!(matches!(err, ReviewError::InvalidPolicy { .. }), "{err:?}");
}

#[test]
fn session_counts_rounds_and_stops_at_cap() {
    let policy = ReviewPolicy::new(2).expect("policy");
    let mut session = ReviewSession::new(
        packet_with(&["app/"], DevRole::Implementation),
        worker(),
        reviewer(),
        policy,
    )
    .expect("session");
    assert!(matches!(session.state(), ReviewSessionState::PendingReview));

    let bad = vec![ChangedFile::modified("crates/evil.rs")];
    let first = session
        .submit(
            HEAD_SHA,
            BRANCH,
            bad.clone(),
            "touch an outside file",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect("first submit");
    assert_eq!(first.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(session.revision_rounds_issued(), 1);

    let second = session
        .submit(
            HEAD_SHA,
            BRANCH,
            bad.clone(),
            "touch an outside file again",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect("second submit");
    assert_eq!(second.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(session.revision_rounds_issued(), 2);

    let third = session
        .submit(
            HEAD_SHA,
            BRANCH,
            bad,
            "touch an outside file a third time",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect("third submit escalates");
    assert_eq!(third.verdict, ReviewVerdict::StoppedAtCap);
    assert!(matches!(
        session.state(),
        ReviewSessionState::StoppedAtCap { .. }
    ));

    let err = session
        .submit(
            HEAD_SHA,
            BRANCH,
            vec![ChangedFile::modified("app/src/dev_review.rs")],
            "now in scope",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect_err("stopped session is terminal");
    assert!(matches!(err, ReviewError::StoppedAtCap { .. }), "{err:?}");
}

#[test]
fn session_revision_then_clean_submit_approves() {
    let mut session = ReviewSession::new(
        packet_with(&["app/"], DevRole::Implementation),
        worker(),
        reviewer(),
        ReviewPolicy::default(),
    )
    .expect("session");
    session
        .submit(
            HEAD_SHA,
            BRANCH,
            vec![ChangedFile::modified("crates/evil.rs")],
            "outside file",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect("bad submit");
    let outcome = session
        .submit(
            HEAD_SHA,
            BRANCH,
            vec![ChangedFile::modified("app/src/dev_review.rs")],
            "fixed scope",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect("clean submit");
    assert_eq!(outcome.verdict, ReviewVerdict::ApprovedPendingIntegration);
    assert_eq!(outcome.round, 2);
    assert_eq!(session.revision_rounds_issued(), 1);
    assert!(matches!(
        session.state(),
        ReviewSessionState::ApprovedPendingIntegration { .. }
    ));
}

#[test]
fn passing_review_alone_does_not_complete_work() {
    let outcome = evaluate(&clean_request());
    assert_eq!(outcome.verdict, ReviewVerdict::ApprovedPendingIntegration);
    let err = outcome
        .complete_with_integration_evidence(None)
        .expect_err("review alone must not complete");
    assert!(
        matches!(err, ReviewError::MissingIntegrationEvidence { .. }),
        "{err:?}"
    );

    let mut session = ReviewSession::new(
        packet_with(&["app/"], DevRole::Implementation),
        worker(),
        reviewer(),
        ReviewPolicy::default(),
    )
    .expect("session");
    session
        .submit(
            HEAD_SHA,
            BRANCH,
            vec![ChangedFile::modified("app/src/dev_review.rs")],
            "clean",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect("clean submit approves");
    let err = session
        .mark_complete(None)
        .expect_err("session must not complete on review alone");
    assert!(
        matches!(err, ReviewError::MissingIntegrationEvidence { .. }),
        "{err:?}"
    );
    assert!(matches!(
        session.state(),
        ReviewSessionState::ApprovedPendingIntegration { .. }
    ));
}

#[test]
fn passing_review_plus_integration_evidence_completes_work() {
    let outcome = evaluate(&clean_request());
    let completed: CompletedWork = outcome
        .complete(&integration_evidence())
        .expect("approved head with evidence completes");
    assert!(completed.is_complete());
    assert_eq!(completed.reviewed_head_sha, HEAD_SHA);
    assert_eq!(completed.integration_commit_sha, MERGE_SHA);
    assert_eq!(completed.target_branch, "development");
    assert_eq!(completed.verification_ref, "merge-record-sla56-1");

    let mut session = ReviewSession::new(
        packet_with(&["app/"], DevRole::Implementation),
        worker(),
        reviewer(),
        ReviewPolicy::default(),
    )
    .expect("session");
    session
        .submit(
            HEAD_SHA,
            BRANCH,
            vec![ChangedFile::modified("app/src/dev_review.rs")],
            "clean",
            vec![ci_pass()],
            Vec::new(),
        )
        .expect("clean submit approves");
    let completed = session
        .mark_complete(Some(&integration_evidence()))
        .expect("evidence completes the session");
    assert_eq!(completed.integration_commit_sha, MERGE_SHA);
    match session.state() {
        ReviewSessionState::Complete { completed } => {
            assert_eq!(completed.integration_commit_sha, MERGE_SHA);
        }
        other => panic!("expected complete state, got {other:?}"),
    }
    let err = session
        .mark_complete(Some(&integration_evidence()))
        .expect_err("double completion must fail");
    assert!(
        matches!(err, ReviewError::AlreadyComplete { .. }),
        "{err:?}"
    );
}

#[test]
fn completion_with_mismatched_reviewed_head_is_rejected() {
    let outcome = evaluate(&clean_request());
    let mut evidence = integration_evidence();
    evidence.reviewed_head_sha = OTHER_SHA.to_string();
    let err = outcome
        .complete(&evidence)
        .expect_err("mismatched reviewed head must fail");
    assert!(
        matches!(err, ReviewError::IntegrationHeadMismatch { .. }),
        "{err:?}"
    );
}

#[test]
fn completion_with_malformed_integration_sha_is_rejected() {
    let outcome = evaluate(&clean_request());
    let mut evidence = integration_evidence();
    evidence.integration_commit_sha = "not-a-sha".to_string();
    let err = outcome
        .complete(&evidence)
        .expect_err("malformed integration sha must fail");
    assert!(matches!(err, ReviewError::InvalidInput { .. }), "{err:?}");
}

#[test]
fn completing_unapproved_work_is_rejected_even_with_evidence() {
    let mut request = clean_request();
    request.changed_files = vec![ChangedFile::modified("crates/evil.rs")];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    let err = outcome
        .complete(&integration_evidence())
        .expect_err("unapproved work must not complete");
    assert!(
        matches!(err, ReviewError::NotApprovedPendingIntegration { .. }),
        "{err:?}"
    );

    let mut session = ReviewSession::new(
        packet_with(&["app/"], DevRole::Implementation),
        worker(),
        reviewer(),
        ReviewPolicy::default(),
    )
    .expect("session");
    let err = session
        .mark_complete(Some(&integration_evidence()))
        .expect_err("pending session must not complete");
    assert!(
        matches!(err, ReviewError::NotApprovedPendingIntegration { .. }),
        "{err:?}"
    );
}

fn comparison_evidence(skill_id: &str) -> (SkillComparisonReport, EvaluationVerdict) {
    let baseline_pin = PinnedSkillRef {
        skill_id: skill_id.to_string(),
        version: "1.0.0".to_string(),
        content_hash: ContentHash::new("b".repeat(64)).expect("hash"),
    };
    let candidate_pin = PinnedSkillRef {
        skill_id: skill_id.to_string(),
        version: "1.1.0".to_string(),
        content_hash: ContentHash::new("a".repeat(64)).expect("hash"),
    };
    let metrics = SkillEvalMetrics {
        examples_compared: 3,
        schema_valid_count: 3,
        schema_pass_rate: 1.0,
        mean_quality_score: 0.9,
        total_cost_minor: 0,
        total_tool_calls: 0,
        total_unauthorized_tool_attempts: 0,
    };
    let report = SkillComparisonReport {
        project_id: ProjectId::new("proj-1".to_string()).expect("project"),
        proposal_id: ProposalId::new("proposal-1").expect("proposal"),
        skill_id: skill_id.to_string(),
        baseline_pin: baseline_pin.clone(),
        candidate_pin: candidate_pin.clone(),
        baseline_metrics: metrics.clone(),
        candidate_metrics: metrics,
        quality_delta: 0.1,
        comparisons: Vec::new(),
        invalid_trials: 0,
    };
    let verdict = EvaluationVerdict::Promoted {
        promoted_version: "1.1.0".to_string(),
        promoted_pin: candidate_pin,
        previous_pin: baseline_pin,
        audit_record_index: 2,
    };
    (report, verdict)
}

fn pitch_critic_request() -> ReviewRequest {
    let mut request = clean_request();
    request.packet = packet_with(&["skills/"], DevRole::Implementation);
    request.changed_files = vec![ChangedFile::modified("skills/pitch-critic/skill.json")];
    request.patch_summary = "update the pitch-critic skill package".to_string();
    request
}

#[test]
fn relabeled_skill_evaluation_cannot_approve_different_skill() {
    for (skill_id, package_path) in [
        ("other-skill", "skills/pitch-critic"),
        ("bar", "skills/pitch-critic/SKILL.md"),
        ("slate.other-skill", "skills/pitch-critic/skill.json"),
    ] {
        let artifact = SkillEvaluationArtifact::passed(
            skill_id,
            package_path,
            HEAD_SHA,
            "evidence/skill-eval-other",
            3,
        );
        let err = artifact
            .validate()
            .expect_err("relabeled skill evaluation must fail validation");
        assert!(matches!(err, ReviewError::InvalidInput { .. }), "{err:?}");

        let mut request = pitch_critic_request();
        request.skill_evaluations = vec![artifact];
        let outcome = evaluate(&request);
        assert_eq!(
            outcome.verdict,
            ReviewVerdict::RevisionRequired,
            "skill_id {skill_id:?} relabeled onto {package_path:?} must not approve"
        );
        assert!(has_directive(
            &outcome,
            RevisionCategory::FailedSkillEvaluation,
            "skills/pitch-critic"
        ));
        let directive = outcome
            .directives
            .iter()
            .find(|d| d.target == "skills/pitch-critic")
            .expect("directive names the touched skill root");
        assert!(
            directive.rationale.contains("does not match"),
            "rationale must name the skill-id mismatch: {}",
            directive.rationale
        );
    }
}

#[test]
fn relabeled_comparison_report_cannot_approve_different_skill() {
    let (report, verdict) = comparison_evidence("other-skill");
    let artifact = SkillEvaluationArtifact::from_comparison_report(
        &report,
        &verdict,
        "skills/pitch-critic",
        HEAD_SHA,
        "evidence/skill-eval-other",
    );
    assert_eq!(
        artifact.status,
        SkillEvaluationStatus::Failed,
        "a report for other-skill relabeled onto skills/pitch-critic must fail closed"
    );
    assert!(
        artifact.validate().is_err(),
        "relabeled comparison-report artifact must not validate"
    );

    let mut request = pitch_critic_request();
    request.skill_evaluations = vec![artifact];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
}

#[test]
fn bare_skill_id_matching_package_directory_approves() {
    let mut request = pitch_critic_request();
    request.skill_evaluations = vec![SkillEvaluationArtifact::passed(
        "pitch-critic",
        "skills/pitch-critic",
        HEAD_SHA,
        "evidence/skill-eval-pitch-critic",
        3,
    )];
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );
}

#[test]
fn writers_room_subskill_evaluation_approves_only_its_subskill() {
    let mut request = clean_request();
    request.packet = packet_with(&["skills/"], DevRole::Implementation);
    request.changed_files = vec![ChangedFile::modified(
        "skills/writers-room/narrative-pitch/skill.json",
    )];
    request.patch_summary = "update the narrative writer skill".to_string();
    request.skill_evaluations = vec![SkillEvaluationArtifact::passed(
        "slate.writer-narrative",
        "skills/writers-room/narrative-pitch/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-writer-narrative",
        3,
    )];
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );

    request.skill_evaluations = vec![SkillEvaluationArtifact::passed(
        "slate.writer-visual",
        "skills/writers-room/visual-pitch/skill.json",
        HEAD_SHA,
        "evidence/skill-eval-writer-visual",
        3,
    )];
    let outcome = evaluate(&request);
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert!(has_directive(
        &outcome,
        RevisionCategory::SkillEvaluationMismatch,
        "skills/writers-room"
    ));
}

#[test]
fn pathological_double_star_glob_returns_quickly() {
    let deep_path = format!("docs/{}/file.md", vec!["a"; 24].join("/"));

    let mut request = clean_request();
    let miss_pattern = format!("docs/{}/zzz-nomatch.txt", ["**"; 12].join("/"));
    request.packet = packet_with(&[miss_pattern.as_str()], DevRole::Testing);
    request.changed_files = vec![ChangedFile::modified(deep_path.clone())];
    let started = std::time::Instant::now();
    let outcome = evaluate(&request);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "many-** glob against a deep non-matching path must return instantly"
    );
    assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(outcome.violating_paths, vec![deep_path.clone()]);

    let hit_pattern = format!("docs/{}/file.md", ["**"; 12].join("/"));
    request.packet = packet_with(&[hit_pattern.as_str()], DevRole::Testing);
    let outcome = evaluate(&request);
    assert_eq!(
        outcome.verdict,
        ReviewVerdict::ApprovedPendingIntegration,
        "{:?}",
        outcome.directives
    );
}

#[test]
fn oversized_package_path_with_trailing_slashes_is_rejected() {
    let package_path = format!("skills/foo/{}", "/".repeat(MAX_PATH_BYTES));
    assert!(package_path.len() > MAX_PATH_BYTES);
    let artifact = SkillEvaluationArtifact::passed(
        "slate.foo",
        package_path.clone(),
        HEAD_SHA,
        "evidence/skill-eval-foo",
        3,
    );
    let err = artifact
        .validate()
        .expect_err("raw oversized package_path must fail validation");
    assert!(matches!(err, ReviewError::OversizedInput { .. }), "{err:?}");

    let mut request = clean_request();
    request.packet = packet_with(&["skills/"], DevRole::Implementation);
    request.changed_files = vec![ChangedFile::modified("skills/foo/skill.json")];
    request.patch_summary = "update the foo skill package".to_string();
    request.skill_evaluations = vec![artifact];
    let err = slate_app::dev_review::evaluate_review(&ReviewPolicy::default(), &request)
        .expect_err("raw oversized package_path must be a typed error");
    assert!(matches!(err, ReviewError::OversizedInput { .. }), "{err:?}");
}
