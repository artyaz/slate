//! SLA-37 acceptance tests: a category, a blocked leaf, a claimed leaf,
//! and a review handoff are excluded while only the ready leaf is
//! selected; completing a prerequisite, reconciling a canceled one, or
//! letting a claim expire updates eligibility.

use slate_storage::issue_selector::{
    select_ready_issues, IneligibilityReason, LinearIssueNode, LinearIssueStatus,
    LinearProjectSnapshot, ReconciledPrerequisite, SelectionResult, WorkPacketFields,
};
use slate_storage::work_claims::{
    ClaimOutcome, EligibilitySnapshot, WorkClaimRequest, WorkClaimStore,
};
use std::path::PathBuf;

const PROJECT: &str = "project-1";
const NOW_MS: u64 = 1_000;

fn temp_store(tag: &str) -> (WorkClaimStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "slate-issue-selector-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = WorkClaimStore::open(dir.join("claims.sqlite")).unwrap();
    (store, dir)
}

fn packet(path: &str) -> WorkPacketFields {
    WorkPacketFields::new(
        "implementation",
        vec!["the stated acceptance criterion holds".to_string()],
        vec![path.to_string()],
        "developer",
        vec!["cargo test -p slate-storage".to_string()],
    )
}

fn leaf(id: &str, status: LinearIssueStatus, path: &str, blocked_by: &[&str]) -> LinearIssueNode {
    LinearIssueNode::new(id, PROJECT, id, status)
        .with_parent_id("SLA-10")
        .with_blocked_by(blocked_by.iter().copied())
        .with_work_packet(packet(path))
}

/// Category parent, in-progress prerequisite, done prerequisite, blocked
/// leaf, claimed leaf, review handoff, and one ready leaf.
fn canonical_snapshot() -> LinearProjectSnapshot {
    let category = LinearIssueNode::new("SLA-10", PROJECT, "category", LinearIssueStatus::Todo)
        .mark_organizational_parent()
        .with_work_packet(packet("crates/category"));

    let issues = vec![
        category,
        leaf(
            "SLA-90",
            LinearIssueStatus::Done,
            "crates/done-prerequisite",
            &[],
        ),
        leaf(
            "SLA-100",
            LinearIssueStatus::InProgress,
            "crates/blocker",
            &[],
        ),
        leaf(
            "SLA-101",
            LinearIssueStatus::Todo,
            "crates/blocked-leaf",
            &["SLA-100"],
        ),
        leaf(
            "SLA-102",
            LinearIssueStatus::Todo,
            "crates/claimed-leaf",
            &[],
        ),
        LinearIssueNode::new(
            "SLA-103",
            PROJECT,
            "review handoff",
            LinearIssueStatus::InReview,
        )
        .with_parent_id("SLA-10")
        .mark_review_handoff()
        .with_work_packet(packet("crates/review-leaf")),
        leaf(
            "SLA-104",
            LinearIssueStatus::Todo,
            "crates/ready-leaf",
            &["SLA-90"],
        ),
    ];
    LinearProjectSnapshot::new(PROJECT, issues)
}

fn canonical_store() -> (WorkClaimStore, PathBuf) {
    let (store, dir) = temp_store("canonical");
    let request = WorkClaimRequest::new(
        "SLA-102",
        "orchestrator-a",
        "attempt-102",
        vec!["crates/claimed-leaf".to_string()],
        5_000,
    )
    .unwrap();
    let outcome = store
        .try_acquire_claim(&request, &EligibilitySnapshot::eligible("SLA-102"), NOW_MS)
        .unwrap();
    assert!(outcome.is_acquired(), "{outcome:?}");
    (store, dir)
}

fn reasons<'a>(result: &'a SelectionResult, issue_id: &str) -> &'a [IneligibilityReason] {
    &result
        .excluded_issue(issue_id)
        .unwrap_or_else(|| panic!("{issue_id} should be excluded"))
        .reasons
}

#[test]
fn canonical_fixture_selects_only_the_ready_leaf() {
    let snapshot = canonical_snapshot();
    let (store, dir) = canonical_store();

    let result = select_ready_issues(&snapshot, PROJECT, Some(&store), NOW_MS).unwrap();

    assert_eq!(result.ready_issue_ids(), vec!["SLA-104"]);
    assert_eq!(
        reasons(&result, "SLA-10"),
        [IneligibilityReason::OrganizationalParent]
    );
    assert_eq!(
        reasons(&result, "SLA-101"),
        [IneligibilityReason::UnresolvedBlocker {
            blocker_id: "SLA-100".to_string(),
            blocker_status: LinearIssueStatus::InProgress,
        }]
    );
    assert_eq!(
        reasons(&result, "SLA-102"),
        [IneligibilityReason::ActiveClaimExists]
    );
    assert_eq!(
        reasons(&result, "SLA-103"),
        [IneligibilityReason::ReviewHandoff]
    );

    // Deterministic: a second run produces an identical result.
    let again = select_ready_issues(&snapshot, PROJECT, Some(&store), NOW_MS).unwrap();
    assert_eq!(result, again);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn completing_a_prerequisite_updates_eligibility() {
    let mut snapshot = canonical_snapshot();
    let (store, dir) = canonical_store();

    let before = select_ready_issues(&snapshot, PROJECT, Some(&store), NOW_MS).unwrap();
    assert!(!before.is_ready("SLA-101"));

    for issue in &mut snapshot.issues {
        if issue.issue_id == "SLA-100" {
            issue.status = LinearIssueStatus::Done;
        }
    }
    let after = select_ready_issues(&snapshot, PROJECT, Some(&store), NOW_MS).unwrap();
    assert_eq!(after.ready_issue_ids(), vec!["SLA-101", "SLA-104"]);
    assert_eq!(
        reasons(&after, "SLA-100"),
        [IneligibilityReason::NotInReadyStatus {
            status: LinearIssueStatus::Done,
        }]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn canceled_prerequisite_stays_unresolved_until_explicitly_reconciled() {
    let canceled = LinearIssueNode::new(
        "SLA-99",
        PROJECT,
        "canceled prerequisite",
        LinearIssueStatus::Canceled,
    )
    .with_work_packet(packet("crates/canceled"));
    let leaf105 = LinearIssueNode::new(
        "SLA-105",
        PROJECT,
        "blocked by canceled",
        LinearIssueStatus::Todo,
    )
    .with_blocked_by(["SLA-99"])
    .with_work_packet(packet("crates/leaf-105"));
    let mut snapshot = LinearProjectSnapshot::new(PROJECT, vec![canceled, leaf105]);

    let before = select_ready_issues(&snapshot, PROJECT, None, NOW_MS).unwrap();
    assert!(!before.is_ready("SLA-105"));
    assert_eq!(
        reasons(&before, "SLA-105"),
        [IneligibilityReason::CanceledBlockerUnreconciled {
            blocker_id: "SLA-99".to_string(),
        }]
    );

    // A blank reconciliation record reconciles nothing (fail closed).
    snapshot
        .reconciled_prerequisites
        .push(ReconciledPrerequisite::new(
            "SLA-105",
            "SLA-99",
            "operator-a",
            "   ",
        ));
    let still = select_ready_issues(&snapshot, PROJECT, None, NOW_MS).unwrap();
    assert!(!still.is_ready("SLA-105"), "{still:?}");

    snapshot
        .reconciled_prerequisites
        .push(ReconciledPrerequisite::new(
            "SLA-105",
            "SLA-99",
            "operator-a",
            "canceled by product decision; prerequisite no longer required",
        ));
    let after = select_ready_issues(&snapshot, PROJECT, None, NOW_MS).unwrap();
    assert_eq!(after.ready_issue_ids(), vec!["SLA-105"]);
}

#[test]
fn expired_claim_makes_the_claimed_leaf_eligible_again() {
    let snapshot = canonical_snapshot();
    let (store, dir) = canonical_store();
    // SLA-102's lease was acquired at 1_000 with a 5_000 ms TTL (expiry 6_000).
    let result = select_ready_issues(&snapshot, PROJECT, Some(&store), 7_000).unwrap();
    assert_eq!(result.ready_issue_ids(), vec!["SLA-102", "SLA-104"]);
    assert!(!reasons(&result, "SLA-101").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_or_invalid_work_packet_fields_exclude_leaves() {
    let mut empty_paths = packet("crates/empty-paths");
    empty_paths.allowed_paths = Vec::new();
    let mut no_acceptance = packet("crates/no-acceptance");
    no_acceptance.acceptance_criteria = Vec::new();
    let traversal = packet("../escape");
    let no_packet = LinearIssueNode::todo("SLA-204", PROJECT);

    let mk = |id: &str, pkt: WorkPacketFields| {
        LinearIssueNode::new(id, PROJECT, id, LinearIssueStatus::Todo).with_work_packet(pkt)
    };
    let snapshot = LinearProjectSnapshot::new(
        PROJECT,
        vec![
            mk("SLA-201", empty_paths),
            mk("SLA-202", no_acceptance),
            mk("SLA-203", traversal),
            no_packet,
            mk("SLA-205", packet("crates/valid")),
        ],
    );

    let result = select_ready_issues(&snapshot, PROJECT, None, NOW_MS).unwrap();
    assert_eq!(result.ready_issue_ids(), vec!["SLA-205"]);

    let has_field = |id: &str, field: &str| {
        reasons(&result, id).iter().any(
            |r| matches!(r, IneligibilityReason::MissingWorkPacketField { field: f } if f == field),
        )
    };
    assert!(has_field("SLA-201", "allowed_paths"), "{result:?}");
    assert!(has_field("SLA-202", "acceptance_criteria"), "{result:?}");
    assert!(has_field("SLA-203", "allowed_paths"), "{result:?}");
    for field in [
        "work_type",
        "acceptance_criteria",
        "allowed_paths",
        "role",
        "verification_commands",
    ] {
        assert!(has_field("SLA-204", field), "{result:?}");
    }
}

#[test]
fn eligibility_snapshot_bridges_into_work_claim_store() {
    let snapshot = canonical_snapshot();
    let (store, dir) = canonical_store();
    let result = select_ready_issues(&snapshot, PROJECT, Some(&store), NOW_MS).unwrap();

    // The ready leaf's snapshot is accepted and acquires a lease.
    let ready = result.ready_issue("SLA-104").unwrap();
    let request = ready
        .claim_request("orchestrator-b", "attempt-bridge-104", 5_000)
        .unwrap();
    let outcome = store
        .try_acquire_claim(&request, &result.to_eligibility_snapshot("SLA-104"), NOW_MS)
        .unwrap();
    assert!(outcome.is_acquired(), "{outcome:?}");

    // The blocked leaf's snapshot is rejected before any lease is created.
    let blocked_request = WorkClaimRequest::new(
        "SLA-101",
        "orchestrator-b",
        "attempt-bridge-101",
        vec!["crates/blocked-leaf".to_string()],
        5_000,
    )
    .unwrap();
    let blocked_outcome = store
        .try_acquire_claim(
            &blocked_request,
            &result.to_eligibility_snapshot("SLA-101"),
            NOW_MS,
        )
        .unwrap();
    assert!(
        matches!(blocked_outcome, ClaimOutcome::Ineligible { .. }),
        "{blocked_outcome:?}"
    );
    assert!(store.active_claim("SLA-101", NOW_MS).unwrap().is_none());

    // An unknown issue fails closed too.
    let unknown = result.to_eligibility_snapshot("SLA-999");
    assert!(!unknown.is_ready && !unknown.blockers_resolved);
    assert!(result.report_for("SLA-999").is_none());
    assert!(result.report_for("SLA-104").unwrap().is_eligible);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn other_fail_closed_rules_are_enforced() {
    // Ready-queue states: only Backlog and Todo dispatch.
    assert!(LinearIssueStatus::Backlog.is_ready_queue_state());
    assert!(LinearIssueStatus::Todo.is_ready_queue_state());
    for status in [
        LinearIssueStatus::InProgress,
        LinearIssueStatus::InReview,
        LinearIssueStatus::Done,
        LinearIssueStatus::Canceled,
    ] {
        assert!(!status.is_ready_queue_state(), "{status}");
    }

    // An unflagged parent referenced by a child is still organizational.
    let implicit_parent =
        LinearIssueNode::new("SLA-300", PROJECT, "parent", LinearIssueStatus::Todo)
            .with_work_packet(packet("crates/parent"));
    let unknown_blocker = LinearIssueNode::new(
        "SLA-301",
        PROJECT,
        "unknown blocker",
        LinearIssueStatus::Todo,
    )
    .with_blocked_by(["SLA-999"])
    .with_work_packet(packet("crates/unknown-blocker"));
    let external = LinearIssueNode::new(
        "SLA-302",
        PROJECT,
        "externally claimed",
        LinearIssueStatus::Todo,
    )
    .with_work_packet(packet("crates/external"));
    let cross_project = LinearIssueNode::new(
        "SLA-303",
        "other-project",
        "cross project",
        LinearIssueStatus::Todo,
    )
    .with_work_packet(packet("crates/cross"));
    let in_progress = LinearIssueNode::new(
        "SLA-304",
        PROJECT,
        "in progress",
        LinearIssueStatus::InProgress,
    )
    .with_work_packet(packet("crates/in-progress"));
    let conflicted =
        LinearIssueNode::new("SLA-311", PROJECT, "path conflict", LinearIssueStatus::Todo)
            .with_work_packet(packet("crates/shared/sub"));
    let ready_leaf = LinearIssueNode::new("SLA-312", PROJECT, "ready", LinearIssueStatus::Backlog)
        .with_parent_id("SLA-300")
        .with_work_packet(packet("crates/ready-other"));

    let snapshot = LinearProjectSnapshot::new(
        PROJECT,
        vec![
            implicit_parent,
            unknown_blocker,
            external,
            cross_project,
            in_progress,
            conflicted,
            ready_leaf,
        ],
    )
    .with_external_active_claims(["SLA-302".to_string()]);

    // A live claim on SLA-310 over crates/shared conflicts with SLA-311.
    let (store, dir) = temp_store("conflict");
    let lease_request = WorkClaimRequest::new(
        "SLA-310",
        "orchestrator-a",
        "attempt-310",
        vec!["crates/shared".to_string()],
        60_000,
    )
    .unwrap();
    assert!(store
        .try_acquire_claim(
            &lease_request,
            &EligibilitySnapshot::eligible("SLA-310"),
            NOW_MS,
        )
        .unwrap()
        .is_acquired());

    let result = select_ready_issues(&snapshot, PROJECT, Some(&store), NOW_MS).unwrap();
    assert_eq!(result.ready_issue_ids(), vec!["SLA-312"]);
    assert!(reasons(&result, "SLA-300").contains(&IneligibilityReason::OrganizationalParent));
    assert_eq!(
        reasons(&result, "SLA-301"),
        [IneligibilityReason::UnknownBlocker {
            blocker_id: "SLA-999".to_string(),
        }]
    );
    assert_eq!(
        reasons(&result, "SLA-302"),
        [IneligibilityReason::ActiveClaimExists]
    );
    assert_eq!(
        reasons(&result, "SLA-303"),
        [IneligibilityReason::CrossProject {
            project_id: "other-project".to_string(),
        }]
    );
    assert!(
        reasons(&result, "SLA-304").contains(&IneligibilityReason::NotInReadyStatus {
            status: LinearIssueStatus::InProgress,
        })
    );
    assert!(reasons(&result, "SLA-311").iter().any(|r| matches!(
        r,
        IneligibilityReason::PathConflictWithActiveClaim { conflicting_issue_id, .. }
            if conflicting_issue_id == "SLA-310"
    )));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicate_issue_ids_are_an_input_error() {
    let snapshot = LinearProjectSnapshot::new(
        PROJECT,
        vec![
            LinearIssueNode::todo("SLA-401", PROJECT),
            LinearIssueNode::todo("SLA-401", PROJECT),
        ],
    );
    assert!(select_ready_issues(&snapshot, PROJECT, None, NOW_MS).is_err());
    assert!(select_ready_issues(&snapshot, "", None, NOW_MS).is_err());
}
