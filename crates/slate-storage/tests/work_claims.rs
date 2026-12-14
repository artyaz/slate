//! SLA-42 acceptance tests: two orchestrators racing on one issue
//! produce exactly one owner, a lost worker is reclaimed and its stale
//! result is fenced out, overlapping path scopes conflict while disjoint
//! work runs concurrently, and eligibility plus leases survive restart.

use slate_storage::work_claims::{
    ClaimOutcome, ClaimStatus, EligibilitySnapshot, PathScope, WorkClaimError, WorkClaimRequest,
    WorkClaimStore,
};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slate-work-claims-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn request(
    issue: &str,
    owner: &str,
    attempt: &str,
    paths: &[&str],
    ttl_ms: u64,
) -> WorkClaimRequest {
    WorkClaimRequest::new(
        issue.to_string(),
        owner.to_string(),
        attempt.to_string(),
        paths.iter().map(|p| p.to_string()).collect(),
        ttl_ms,
    )
    .unwrap()
}

fn eligible(issue: &str) -> EligibilitySnapshot {
    EligibilitySnapshot::eligible(issue.to_string())
}

#[test]
fn two_orchestrators_racing_on_one_issue_produce_exactly_one_owner() {
    for round in 0..5 {
        let dir = temp_dir(&format!("race-{round}"));
        let db = dir.join("claims.sqlite");
        let store_a = WorkClaimStore::open(&db).unwrap();
        let store_b = WorkClaimStore::open(&db).unwrap();
        let barrier = Arc::new(Barrier::new(2));

        let run = |store: WorkClaimStore,
                   barrier: Arc<Barrier>,
                   owner: &'static str,
                   attempt: &'static str| {
            let req = request(
                "SLA-99",
                owner,
                attempt,
                &["crates/slate-domain/src"],
                5_000,
            );
            barrier.wait();
            store
                .try_acquire_claim(&req, &eligible("SLA-99"), 1_000)
                .unwrap()
        };

        let barrier_a = barrier.clone();
        let handle_a =
            std::thread::spawn(move || run(store_a, barrier_a, "orchestrator-a", "attempt-a"));
        let barrier_b = barrier.clone();
        let handle_b =
            std::thread::spawn(move || run(store_b, barrier_b, "orchestrator-b", "attempt-b"));
        let outcomes = [handle_a.join().unwrap(), handle_b.join().unwrap()];

        let acquired = outcomes.iter().filter(|o| o.is_acquired()).count();
        let already = outcomes
            .iter()
            .filter(|o| matches!(o, ClaimOutcome::AlreadyClaimed { .. }))
            .count();
        assert_eq!(acquired, 1, "round {round}: outcomes {outcomes:?}");
        assert_eq!(already, 1, "round {round}: outcomes {outcomes:?}");

        let loser = outcomes
            .iter()
            .find(|o| matches!(o, ClaimOutcome::AlreadyClaimed { .. }))
            .unwrap();
        let winner = outcomes
            .iter()
            .find(|o| o.is_acquired())
            .unwrap()
            .lease()
            .unwrap();
        match loser {
            ClaimOutcome::AlreadyClaimed {
                holder_owner_id,
                holder_attempt_id,
                expires_at_ms,
            } => {
                assert_eq!(holder_owner_id, &winner.owner_id);
                assert_eq!(holder_attempt_id, &winner.attempt_id);
                assert_eq!(*expires_at_ms, 6_000);
            }
            _ => unreachable!(),
        }
        assert_eq!(winner.fence_epoch, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn lost_worker_is_reclaimed_and_stale_result_is_rejected() {
    let dir = temp_dir("reclaim");
    let db = dir.join("claims.sqlite");
    let store = WorkClaimStore::open(&db).unwrap();

    let req_a = request(
        "SLA-99",
        "orchestrator-a",
        "attempt-a",
        &["crates/slate-domain/src"],
        5_000,
    );
    let outcome_a = store
        .try_acquire_claim(&req_a, &eligible("SLA-99"), 1_000)
        .unwrap();
    let lease_a = outcome_a.lease().unwrap().clone();
    assert_eq!(lease_a.fence_epoch, 1);
    assert_eq!(lease_a.expires_at_ms, 6_000);

    // Clock advances past expiry: orchestrator B reclaims with epoch 2.
    let req_b = request(
        "SLA-99",
        "orchestrator-b",
        "attempt-b",
        &["crates/slate-domain/src"],
        5_000,
    );
    let outcome_b = store
        .try_acquire_claim(&req_b, &eligible("SLA-99"), 7_000)
        .unwrap();
    let lease_b = outcome_b.lease().unwrap().clone();
    assert_eq!(lease_b.fence_epoch, 2);
    assert_eq!(lease_b.expires_at_ms, 12_000);

    let old_a = store.get_claim_by_attempt("attempt-a").unwrap().unwrap();
    assert_eq!(old_a.status, ClaimStatus::Reclaimed);

    // Stale A can neither renew nor submit; both are fenced out.
    let renew_err = store
        .renew_lease("SLA-99", "orchestrator-a", "attempt-a", 1, 5_000, 7_500)
        .unwrap_err();
    assert!(
        matches!(renew_err, WorkClaimError::StaleLease { .. }),
        "{renew_err:?}"
    );
    let submit_err = store
        .submit_result(
            "SLA-99",
            "orchestrator-a",
            "attempt-a",
            1,
            "stale-hash",
            7_500,
        )
        .unwrap_err();
    assert!(
        matches!(submit_err, WorkClaimError::StaleLease { .. }),
        "{submit_err:?}"
    );

    // B's lease is intact and carries no stale output.
    let active = store.active_claim("SLA-99", 7_500).unwrap().unwrap();
    assert_eq!(active.owner_id, "orchestrator-b");
    assert_eq!(active.attempt_id, "attempt-b");
    assert_eq!(active.fence_epoch, 2);

    // B submits cleanly.
    let submitted = store
        .submit_result(
            "SLA-99",
            "orchestrator-b",
            "attempt-b",
            2,
            "winner-hash",
            8_000,
        )
        .unwrap();
    assert_eq!(submitted.lease.status, ClaimStatus::Completed);
    assert_eq!(submitted.result_hash(), Some("winner-hash"));
    // A stale submission after completion is still fenced out.
    assert!(matches!(
        store.submit_result(
            "SLA-99",
            "orchestrator-a",
            "attempt-a",
            1,
            "stale-hash",
            8_500
        ),
        Err(WorkClaimError::StaleLease { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn renew_extends_only_for_the_exact_holder() {
    let dir = temp_dir("renew");
    let store = WorkClaimStore::open(dir.join("claims.sqlite")).unwrap();
    let req = request(
        "SLA-98",
        "worker-1",
        "attempt-1",
        &["crates/slate-media/src"],
        5_000,
    );
    let lease = store
        .try_acquire_claim(&req, &eligible("SLA-98"), 1_000)
        .unwrap()
        .lease()
        .unwrap()
        .clone();

    // Wrong epoch, owner, and attempt are all stale.
    for (owner, attempt, epoch) in [
        ("worker-1", "attempt-1", 99_u64),
        ("worker-2", "attempt-1", 1),
        ("worker-1", "attempt-x", 1),
    ] {
        assert!(matches!(
            store.renew_lease("SLA-98", owner, attempt, epoch, 5_000, 2_000),
            Err(WorkClaimError::StaleLease { .. })
        ));
    }
    let renewed = store
        .renew_lease(
            "SLA-98",
            "worker-1",
            "attempt-1",
            lease.fence_epoch,
            10_000,
            2_000,
        )
        .unwrap();
    assert_eq!(renewed.expires_at_ms, 12_000);
    assert_eq!(renewed.fence_epoch, 1);
    // Not expired at the old deadline any more.
    assert!(store.active_claim("SLA-98", 7_000).unwrap().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn overlapping_scopes_conflict_and_disjoint_work_runs_concurrently() {
    // Segment-boundary overlap semantics.
    let domain = PathScope::new("crates/slate-domain").unwrap();
    assert!(domain.overlaps(&PathScope::new("crates/slate-domain/src/lib.rs").unwrap()));
    assert!(domain.overlaps(&PathScope::new("crates/slate-domain/src/").unwrap()));
    assert!(domain.overlaps(&PathScope::new("crates/slate-domain").unwrap()));
    assert!(!domain.overlaps(&PathScope::new("crates/slate-domain-extra").unwrap()));
    assert!(!domain.overlaps(&PathScope::new("crates/slate-media").unwrap()));

    let dir = temp_dir("overlap");
    let store = WorkClaimStore::open(dir.join("claims.sqlite")).unwrap();
    let t = 1_000;

    let req1 = request(
        "SLA-101",
        "worker-1",
        "attempt-101",
        &["crates/slate-domain/src"],
        60_000,
    );
    let lease1 = store
        .try_acquire_claim(&req1, &eligible("SLA-101"), t)
        .unwrap()
        .lease()
        .unwrap()
        .clone();

    // Overlapping child scope and overlapping parent scope both conflict.
    for (attempt, scope) in [
        ("attempt-102", "crates/slate-domain/src/lib.rs"),
        ("attempt-102b", "crates/slate-domain"),
    ] {
        let req = request("SLA-102", "worker-2", attempt, &[scope], 60_000);
        let outcome = store
            .try_acquire_claim(&req, &eligible("SLA-102"), t)
            .unwrap();
        match outcome {
            ClaimOutcome::PathConflict {
                conflicting_issue_id,
                conflicting_owner_id,
                conflicting_path,
            } => {
                assert_eq!(conflicting_issue_id, "SLA-101");
                assert_eq!(conflicting_owner_id, "worker-1");
                assert_eq!(conflicting_path, "crates/slate-domain/src");
            }
            other => panic!("expected PathConflict for {scope}, got {other:?}"),
        }
    }
    // No lease was created for SLA-102 by the rejected attempts.
    assert!(store.active_claim("SLA-102", t).unwrap().is_none());

    // Disjoint scope and sibling string-prefix scope run concurrently.
    let req3 = request(
        "SLA-103",
        "worker-3",
        "attempt-103",
        &["crates/slate-media/src"],
        60_000,
    );
    assert!(store
        .try_acquire_claim(&req3, &eligible("SLA-103"), t)
        .unwrap()
        .is_acquired());
    let req4 = request(
        "SLA-104",
        "worker-4",
        "attempt-104",
        &["crates/slate-domain-extra/src"],
        60_000,
    );
    assert!(store
        .try_acquire_claim(&req4, &eligible("SLA-104"), t)
        .unwrap()
        .is_acquired());
    assert_eq!(store.list_active_claims(t).unwrap().len(), 3);

    // Once worker 1 submits, worker 2 acquires cleanly.
    store
        .submit_result(
            "SLA-101",
            "worker-1",
            "attempt-101",
            lease1.fence_epoch,
            "hash-101",
            t + 1_000,
        )
        .unwrap();
    let req2 = request(
        "SLA-102",
        "worker-2",
        "attempt-102",
        &["crates/slate-domain/src/lib.rs"],
        60_000,
    );
    assert!(store
        .try_acquire_claim(&req2, &eligible("SLA-102"), t + 1_000)
        .unwrap()
        .is_acquired());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn eligibility_recheck_and_restart_persistence() {
    let dir = temp_dir("persist");
    let db = dir.join("claims.sqlite");
    let store = WorkClaimStore::open(&db).unwrap();

    // Ineligible snapshots are rejected before claiming.
    for snap in [
        EligibilitySnapshot {
            issue_id: "SLA-105".into(),
            is_ready: false,
            blockers_resolved: true,
            is_leaf: true,
            packet_valid: true,
        },
        EligibilitySnapshot {
            issue_id: "SLA-105".into(),
            is_ready: true,
            blockers_resolved: false,
            is_leaf: true,
            packet_valid: true,
        },
        EligibilitySnapshot {
            issue_id: "SLA-105".into(),
            is_ready: true,
            blockers_resolved: true,
            is_leaf: false,
            packet_valid: true,
        },
        EligibilitySnapshot {
            issue_id: "SLA-105".into(),
            is_ready: true,
            blockers_resolved: true,
            is_leaf: true,
            packet_valid: false,
        },
        EligibilitySnapshot::eligible("SLA-999"),
    ] {
        let req = request(
            "SLA-105",
            "worker-1",
            "attempt-105",
            &["crates/slate-domain/src"],
            60_000,
        );
        let outcome = store.try_acquire_claim(&req, &snap, 1_000).unwrap();
        assert!(
            matches!(outcome, ClaimOutcome::Ineligible { .. }),
            "{outcome:?}"
        );
        assert!(store.active_claim("SLA-105", 1_000).unwrap().is_none());
        assert!(store.get_claim_by_attempt("attempt-105").unwrap().is_none());
    }

    let req = request(
        "SLA-105",
        "worker-1",
        "attempt-105",
        &["crates/slate-domain/src"],
        60_000,
    );
    let lease = store
        .try_acquire_claim(&req, &eligible("SLA-105"), 1_000)
        .unwrap()
        .lease()
        .unwrap()
        .clone();
    drop(store);

    // Reopening preserves the active lease, its path lock, and fencing.
    let reopened = WorkClaimStore::open(&db).unwrap();
    let active = reopened.active_claim("SLA-105", 2_000).unwrap().unwrap();
    assert_eq!(active.attempt_id, "attempt-105");
    assert_eq!(active.fence_epoch, lease.fence_epoch);
    let conflict_req = request(
        "SLA-106",
        "worker-2",
        "attempt-106",
        &["crates/slate-domain/src/run_store.rs"],
        60_000,
    );
    assert!(matches!(
        reopened
            .try_acquire_claim(&conflict_req, &eligible("SLA-106"), 2_000)
            .unwrap(),
        ClaimOutcome::PathConflict { .. }
    ));

    let submitted = reopened
        .submit_result(
            "SLA-105",
            "worker-1",
            "attempt-105",
            lease.fence_epoch,
            "persisted-hash",
            3_000,
        )
        .unwrap();
    assert_eq!(submitted.result_hash(), Some("persisted-hash"));
    drop(reopened);

    // Completed results survive a second restart.
    let again = WorkClaimStore::open(&db).unwrap();
    let completed = again.get_claim_by_attempt("attempt-105").unwrap().unwrap();
    assert_eq!(completed.status, ClaimStatus::Completed);
    assert_eq!(completed.result_hash.as_deref(), Some("persisted-hash"));
    let history = again.claims_for_issue("SLA-105").unwrap();
    assert_eq!(history.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn release_frees_paths_and_expired_holder_is_fenced_without_reclaim() {
    let dir = temp_dir("release");
    let store = WorkClaimStore::open(dir.join("claims.sqlite")).unwrap();

    let req = request(
        "SLA-107",
        "worker-1",
        "attempt-107",
        &["crates/slate-media/src"],
        5_000,
    );
    let lease = store
        .try_acquire_claim(&req, &eligible("SLA-107"), 1_000)
        .unwrap()
        .lease()
        .unwrap()
        .clone();

    // Wrong owner cannot release.
    assert!(matches!(
        store.release_claim(
            "SLA-107",
            "worker-2",
            "attempt-107",
            lease.fence_epoch,
            2_000
        ),
        Err(WorkClaimError::StaleLease { .. })
    ));
    let released = store
        .release_claim(
            "SLA-107",
            "worker-1",
            "attempt-107",
            lease.fence_epoch,
            2_000,
        )
        .unwrap();
    assert_eq!(released.status, ClaimStatus::Released);
    // Overlapping work now proceeds.
    let req2 = request(
        "SLA-108",
        "worker-2",
        "attempt-108",
        &["crates/slate-media/src/engine.rs"],
        5_000,
    );
    assert!(store
        .try_acquire_claim(&req2, &eligible("SLA-108"), 2_000)
        .unwrap()
        .is_acquired());

    // Expired holder submitting without any reclaim is fenced out and
    // its row is marked Expired.
    let req3 = request(
        "SLA-109",
        "worker-3",
        "attempt-109",
        &["crates/slate-domain/src"],
        1_000,
    );
    let lease3 = store
        .try_acquire_claim(&req3, &eligible("SLA-109"), 2_000)
        .unwrap()
        .lease()
        .unwrap()
        .clone();
    assert!(matches!(
        store.submit_result(
            "SLA-109",
            "worker-3",
            "attempt-109",
            lease3.fence_epoch,
            "late-hash",
            3_500
        ),
        Err(WorkClaimError::StaleLease { .. })
    ));
    let row = store.get_claim_by_attempt("attempt-109").unwrap().unwrap();
    assert_eq!(row.status, ClaimStatus::Expired);
    assert_eq!(row.result_hash, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_inputs_are_rejected() {
    let dir = temp_dir("invalid");
    let store = WorkClaimStore::open(dir.join("claims.sqlite")).unwrap();

    // ttl must be positive.
    let zero_ttl = request(
        "SLA-110",
        "worker-1",
        "attempt-110",
        &["crates/slate-domain/src"],
        0,
    );
    assert!(matches!(
        store.try_acquire_claim(&zero_ttl, &eligible("SLA-110"), 1_000),
        Err(WorkClaimError::InvalidInput { .. })
    ));
    // Expiry overflow.
    let huge_ttl = request(
        "SLA-110",
        "worker-1",
        "attempt-110",
        &["crates/slate-domain/src"],
        u64::MAX,
    );
    assert!(matches!(
        store.try_acquire_claim(&huge_ttl, &eligible("SLA-110"), 1_000),
        Err(WorkClaimError::InvalidInput { .. })
    ));

    // Bad path scopes.
    for bad in [
        "",
        "../outside",
        "/absolute",
        "a//b",
        "a/./b",
        "a/../b",
        "a\\b",
        "a b",
        "a\u{2028}b",
        "a\0b",
        "/",
        ".",
        "a/*",
    ] {
        assert!(PathScope::new(bad).is_err(), "expected rejection: {bad:?}");
        assert!(
            WorkClaimRequest::new("SLA-110", "w", "a-1", vec![bad.to_string()], 1_000).is_err()
        );
    }
    // Trailing slash normalizes to the same scope.
    assert_eq!(
        PathScope::new("a/b/").unwrap().normalized(),
        PathScope::new("a/b").unwrap().normalized()
    );

    // Attempt ids are unique across history.
    let req = request(
        "SLA-111",
        "worker-1",
        "attempt-dup",
        &["crates/slate-domain/src"],
        5_000,
    );
    assert!(store
        .try_acquire_claim(&req, &eligible("SLA-111"), 1_000)
        .unwrap()
        .is_acquired());
    let dup = request(
        "SLA-112",
        "worker-2",
        "attempt-dup",
        &["crates/slate-media/src"],
        5_000,
    );
    assert!(matches!(
        store.try_acquire_claim(&dup, &eligible("SLA-112"), 1_000),
        Err(WorkClaimError::InvalidInput { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}
