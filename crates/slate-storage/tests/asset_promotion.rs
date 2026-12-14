//! SLA-68 acceptance tests: two runs proposing the same object do not
//! overwrite each other, a later short reuses a promoted asset while
//! older short snapshots stay valid, and provenance plus policy gates
//! fail closed without publishing.

use slate_domain::{AttemptId, ContentHash, ProjectId, Revision, RunId, ShortId, StageId};
use slate_storage::asset_promotion::{
    PromotionApproval, PromotionError, PromotionPolicy, PromotionStatus,
};
use slate_storage::project_directory::{AssetSource, DirectoryAssetKind, UsagePermissions};
use slate_storage::run_manifest::SharedAssetRequest;
use slate_storage::{
    sha256_hex, ArtifactProvenanceStore, AssetPromotionStore, DirectoryEntry,
    ProjectDirectoryStore, PublishWithProvenance, RunManifestStore,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slate-asset-promotion-{tag}-{}-{}",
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

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).unwrap()
}
fn short(id: &str) -> ShortId {
    ShortId::new(id.to_string()).unwrap()
}
fn run(id: &str) -> RunId {
    RunId::new(id.to_string()).unwrap()
}
fn hash_of(content: &[u8]) -> ContentHash {
    ContentHash::new(sha256_hex(content)).unwrap()
}
fn hash_of_str(seed: &str) -> ContentHash {
    hash_of(seed.as_bytes())
}
fn no_approval() -> Option<&'static PromotionApproval> {
    None
}

fn open_stores(
    dir: &std::path::Path,
) -> (
    ProjectDirectoryStore,
    AssetPromotionStore,
    ArtifactProvenanceStore,
) {
    let directory = ProjectDirectoryStore::open(dir.join("directory.sqlite")).unwrap();
    let promotions = AssetPromotionStore::open(dir.join("promotions.sqlite")).unwrap();
    let provenance =
        ArtifactProvenanceStore::open_at(dir.join("artifacts"), dir.join("provenance.sqlite"))
            .unwrap();
    (directory, promotions, provenance)
}

async fn publish_for_run(
    store: &ArtifactProvenanceStore,
    proj: &ProjectId,
    short_id: &ShortId,
    run_id: &str,
    attempt_id: &str,
    content: &[u8],
) -> ContentHash {
    let record = store
        .publish_with_provenance(PublishWithProvenance {
            content: content.to_vec(),
            media_type: "application/json".to_string(),
            project_id: proj.clone(),
            short_id: short_id.clone(),
            run_id: run(run_id),
            stage: StageId::new("discovery".to_string()).unwrap(),
            attempt_id: AttemptId::new(attempt_id.to_string()).unwrap(),
            directory_rev: 1,
            short_rev: 1,
            upstream_artifact_hashes: Vec::new(),
            upstream_refs: Vec::new(),
            generator_settings_json: r#"{"model":"m1","temperature":0}"#.to_string(),
        })
        .await
        .unwrap();
    record.artifact_hash
}

#[allow(clippy::too_many_arguments)]
fn candidate(
    proposal_id: &str,
    proj: &ProjectId,
    short_id: &ShortId,
    run_id: &RunId,
    target_asset_id: &str,
    local_asset_id: &str,
    kind: DirectoryAssetKind,
    expected_base_revision: Option<u64>,
    content_hash: ContentHash,
    provenance_artifact_hash: ContentHash,
) -> slate_storage::StagedAssetCandidate {
    slate_storage::StagedAssetCandidate {
        proposal_id: proposal_id.to_string(),
        project_id: proj.clone(),
        short_id: short_id.clone(),
        run_id: run_id.clone(),
        target_asset_id: target_asset_id.to_string(),
        local_asset_id: local_asset_id.to_string(),
        kind,
        expected_base_revision: expected_base_revision.map(Revision::new),
        title: format!("title {target_asset_id}"),
        summary: "discovered production asset".to_string(),
        source: AssetSource {
            origin_kind: "run-discovery".to_string(),
            reference: format!("runs/{}/{}", run_id.as_str(), local_asset_id),
            license_or_terms: "project-owned".to_string(),
        },
        usage_permissions: UsagePermissions::unrestricted(),
        tags: vec!["catalog".to_string()],
        content_hash,
        provenance_artifact_hash,
        status: PromotionStatus::Staged,
    }
}

fn directory_entry(
    proj: &ProjectId,
    asset_id: &str,
    kind: DirectoryAssetKind,
    revision: u64,
    hash_seed: &str,
) -> DirectoryEntry {
    DirectoryEntry {
        project_id: proj.clone(),
        asset_id: asset_id.to_string(),
        kind,
        revision: Revision::new(revision),
        title: format!("title {asset_id}"),
        summary: "catalogued asset".to_string(),
        source: AssetSource {
            origin_kind: "creator-upload".to_string(),
            reference: format!("refs/{asset_id}"),
            license_or_terms: "project-owned".to_string(),
        },
        usage_permissions: UsagePermissions::unrestricted(),
        tags: vec!["catalog".to_string()],
        content_hash: hash_of_str(hash_seed),
        created_at_ms: 1_700_000_000_000,
    }
}

fn is_conflict(err: &PromotionError) -> bool {
    matches!(err, PromotionError::Conflict { .. })
}
fn is_policy_denied(err: &PromotionError) -> bool {
    matches!(err, PromotionError::PolicyDenied { .. })
}
fn is_missing_provenance(err: &PromotionError) -> bool {
    matches!(err, PromotionError::MissingProvenance { .. })
}

#[tokio::test]
async fn two_runs_proposing_same_object_do_not_overwrite_each_other() {
    let dir = temp_dir("two-runs");
    let (directory, promotions, provenance) = open_stores(&dir);
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");
    let run2 = run("run-2");
    let hash1 = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-1",
        "attempt-gauge-1",
        b"brass gauge discovered by run-1",
    )
    .await;
    let hash2 = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-2",
        "attempt-gauge-2",
        b"brass gauge discovered by run-2",
    )
    .await;
    assert_ne!(hash1, hash2);

    let first = candidate(
        "proposal-run1-gauge",
        &proj,
        &short1,
        &run1,
        "prop-brass-gauge",
        "local-gauge-run1",
        DirectoryAssetKind::Prop,
        None,
        hash1.clone(),
        hash1.clone(),
    );
    let second = candidate(
        "proposal-run2-gauge",
        &proj,
        &short1,
        &run2,
        "prop-brass-gauge",
        "local-gauge-run2",
        DirectoryAssetKind::Prop,
        None,
        hash2.clone(),
        hash2.clone(),
    );
    promotions.stage_promotion_candidate(&first).unwrap();
    promotions.stage_promotion_candidate(&second).unwrap();
    // Both proposals coexist; staging the second did not overwrite the first.
    let staged = promotions
        .list_candidates_by_target(&proj, "prop-brass-gauge")
        .unwrap();
    assert_eq!(staged.len(), 2);
    assert_eq!(staged[0].content_hash, hash1);
    assert_eq!(staged[1].content_hash, hash2);
    assert!(staged.iter().all(|c| c.status.is_staged()));

    let policy = PromotionPolicy::default();
    let published = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-run1-gauge",
            &policy,
            no_approval(),
        )
        .unwrap();
    assert_eq!(published.asset_id, "prop-brass-gauge");
    assert_eq!(published.revision, Revision::new(1));
    assert_eq!(published.content_hash, hash1);
    assert_eq!(
        promotions
            .get_candidate("proposal-run1-gauge")
            .unwrap()
            .status,
        PromotionStatus::Promoted {
            published_revision: Revision::new(1)
        }
    );

    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-run2-gauge",
            &policy,
            no_approval(),
        )
        .unwrap_err();
    assert!(is_conflict(&err), "expected Conflict, got {err}");
    assert!(matches!(
        promotions
            .get_candidate("proposal-run2-gauge")
            .unwrap()
            .status,
        PromotionStatus::Conflicted { .. }
    ));

    // The published entry is still exactly run-1's revision 1.
    let stored = directory
        .get_revision(&proj, "prop-brass-gauge", Revision::new(1))
        .unwrap();
    assert_eq!(stored, published);
    assert_eq!(
        directory.list_revisions(&proj, "prop-brass-gauge").unwrap(),
        vec![Revision::new(1)]
    );
    assert_eq!(
        directory
            .get_latest(&proj, "prop-brass-gauge")
            .unwrap()
            .content_hash,
        hash1
    );

    // Re-promoting the winning proposal is idempotent.
    let again = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-run1-gauge",
            &policy,
            no_approval(),
        )
        .unwrap();
    assert_eq!(again, published);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn later_short_reuses_promoted_asset_while_old_snapshot_stays_valid() {
    let dir = temp_dir("reuse");
    let proj = project("project-a");
    let short1 = short("short-1");
    let short2 = short("short-2");
    let run_old = run("run-old");
    let run_new = run("run-new");
    let palette_v1 = hash_of_str("palette-main-v1");
    let manifests_db = dir.join("manifests.sqlite");

    {
        let (directory, promotions, provenance) = open_stores(&dir);
        directory
            .register(&directory_entry(
                &proj,
                "palette-main",
                DirectoryAssetKind::VisualReference,
                1,
                "palette-main-v1",
            ))
            .unwrap();
        let manifests = RunManifestStore::open(&manifests_db).unwrap();
        let old = manifests
            .pin_run_manifest(
                &directory,
                &proj,
                &short1,
                &run_old,
                &[SharedAssetRequest::pinned("palette-main", Revision::new(1))],
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(old.shared_entries[0].revision, Revision::new(1));
        assert_eq!(old.shared_entries[0].content_hash, palette_v1);

        let gauge_hash = publish_for_run(
            &provenance,
            &proj,
            &short2,
            "run-new",
            "attempt-gauge-new",
            b"brass gauge promoted for short-2",
        )
        .await;
        let palette_hash = publish_for_run(
            &provenance,
            &proj,
            &short2,
            "run-new",
            "attempt-palette-new",
            b"palette main version 2",
        )
        .await;

        let gauge = candidate(
            "proposal-gauge-reuse",
            &proj,
            &short2,
            &run_new,
            "prop-brass-gauge",
            "local-gauge",
            DirectoryAssetKind::Prop,
            None,
            gauge_hash.clone(),
            gauge_hash,
        );
        promotions.stage_promotion_candidate(&gauge).unwrap();
        let published_gauge = promotions
            .promote_candidate(
                &directory,
                &provenance,
                "proposal-gauge-reuse",
                &PromotionPolicy::default(),
                no_approval(),
            )
            .unwrap();
        assert_eq!(published_gauge.revision, Revision::new(1));

        let palette = candidate(
            "proposal-palette-rev2",
            &proj,
            &short2,
            &run_new,
            "palette-main",
            "local-palette",
            DirectoryAssetKind::VisualReference,
            Some(1),
            palette_hash.clone(),
            palette_hash.clone(),
        );
        promotions.stage_promotion_candidate(&palette).unwrap();
        let published_palette = promotions
            .promote_candidate(
                &directory,
                &provenance,
                "proposal-palette-rev2",
                &PromotionPolicy::default(),
                no_approval(),
            )
            .unwrap();
        assert_eq!(published_palette.revision, Revision::new(2));
        assert_eq!(published_palette.content_hash, palette_hash);
    }

    // Reopen every store: the new short resolves the promoted assets,
    // the old short still resolves its exact pinned snapshot.
    {
        let (directory, _promotions, _provenance) = open_stores(&dir);
        let manifests = RunManifestStore::open(&manifests_db).unwrap();
        let pinned_new = manifests
            .pin_run_manifest(
                &directory,
                &proj,
                &short2,
                &run_new,
                &[
                    SharedAssetRequest::pinned("prop-brass-gauge", Revision::new(1)),
                    SharedAssetRequest::pinned("palette-main", Revision::new(2)),
                ],
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(pinned_new.shared_entries.len(), 2);
        let gauge_entry = pinned_new
            .shared_entries
            .iter()
            .find(|e| e.asset_id == "prop-brass-gauge")
            .unwrap();
        assert_eq!(gauge_entry.revision, Revision::new(1));
        let palette_entry = pinned_new
            .shared_entries
            .iter()
            .find(|e| e.asset_id == "palette-main")
            .unwrap();
        assert_eq!(palette_entry.revision, Revision::new(2));
        assert_eq!(
            palette_entry.content_hash,
            hash_of(b"palette main version 2")
        );

        let loaded_old = manifests.load_run_manifest(&proj, &run_old).unwrap();
        assert_eq!(loaded_old.short_id, short1);
        assert_eq!(loaded_old.shared_entries.len(), 1);
        assert_eq!(loaded_old.shared_entries[0].asset_id, "palette-main");
        assert_eq!(loaded_old.shared_entries[0].revision, Revision::new(1));
        assert_eq!(loaded_old.shared_entries[0].content_hash, palette_v1);
        let resolved_old = manifests
            .resolve_manifest_asset(&proj, &run_old, "palette-main")
            .unwrap();
        assert_eq!(resolved_old.revision(), Some(Revision::new(1)));
        assert_eq!(resolved_old.content_hash().clone(), palette_v1);

        assert_eq!(
            directory
                .get_revision(&proj, "palette-main", Revision::new(1))
                .unwrap()
                .content_hash,
            palette_v1
        );
        assert_eq!(
            directory
                .get_revision(&proj, "palette-main", Revision::new(2))
                .unwrap()
                .content_hash,
            hash_of(b"palette main version 2")
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn provenance_and_policy_fail_closed_without_publishing() {
    let dir = temp_dir("policy");
    let (directory, promotions, provenance) = open_stores(&dir);
    let proj_a = project("project-a");
    let proj_b = project("project-b");
    let short1 = short("short-1");
    let run1 = run("run-1");
    let policy = PromotionPolicy::default();

    // Cross-project provenance: published under project-b, proposed
    // under project-a.
    let cross_hash = publish_for_run(
        &provenance,
        &proj_b,
        &short1,
        "run-1",
        "attempt-cross",
        b"cross project discovery",
    )
    .await;
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-cross",
            &proj_a,
            &short1,
            &run1,
            "prop-cross-gauge",
            "local-cross",
            DirectoryAssetKind::Prop,
            None,
            cross_hash.clone(),
            cross_hash,
        ))
        .unwrap();
    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-cross",
            &policy,
            no_approval(),
        )
        .unwrap_err();
    assert!(
        is_missing_provenance(&err),
        "expected MissingProvenance, got {err}"
    );
    assert!(matches!(
        directory.get_latest(&proj_a, "prop-cross-gauge"),
        Err(slate_storage::DirectoryError::NotFound { .. })
    ));
    assert!(promotions
        .get_candidate("proposal-cross")
        .unwrap()
        .status
        .is_staged());

    // Missing provenance: hash was never published at all.
    let missing_hash = hash_of_str("never published discovery");
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-missing",
            &proj_a,
            &short1,
            &run1,
            "prop-missing-gauge",
            "local-missing",
            DirectoryAssetKind::Prop,
            None,
            missing_hash.clone(),
            missing_hash,
        ))
        .unwrap();
    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-missing",
            &policy,
            no_approval(),
        )
        .unwrap_err();
    assert!(
        is_missing_provenance(&err),
        "expected MissingProvenance, got {err}"
    );
    assert!(matches!(
        directory.get_latest(&proj_a, "prop-missing-gauge"),
        Err(slate_storage::DirectoryError::NotFound { .. })
    ));

    // Disallowed kind under the configured policy.
    let policy_hash = publish_for_run(
        &provenance,
        &proj_a,
        &short1,
        "run-1",
        "attempt-policy",
        b"policy gated discovery",
    )
    .await;
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-policy-kind",
            &proj_a,
            &short1,
            &run1,
            "prop-policy-gauge",
            "local-policy",
            DirectoryAssetKind::Prop,
            None,
            policy_hash.clone(),
            policy_hash,
        ))
        .unwrap();
    let kind_policy = PromotionPolicy {
        allowed_kinds: BTreeSet::from([
            DirectoryAssetKind::Character,
            DirectoryAssetKind::Environment,
        ]),
        ..PromotionPolicy::default()
    };
    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-policy-kind",
            &kind_policy,
            no_approval(),
        )
        .unwrap_err();
    assert!(is_policy_denied(&err), "expected PolicyDenied, got {err}");
    assert!(matches!(
        directory.get_latest(&proj_a, "prop-policy-gauge"),
        Err(slate_storage::DirectoryError::NotFound { .. })
    ));

    // Explicit approval required: denied without it, allowed with it,
    // and the proposal stayed staged after the denial.
    let approval_hash = publish_for_run(
        &provenance,
        &proj_a,
        &short1,
        "run-1",
        "attempt-approval",
        b"approval gated discovery",
    )
    .await;
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-approval",
            &proj_a,
            &short1,
            &run1,
            "char-new-hero",
            "local-hero",
            DirectoryAssetKind::Character,
            None,
            approval_hash.clone(),
            approval_hash,
        ))
        .unwrap();
    let approval_policy = PromotionPolicy {
        require_explicit_approval: true,
        ..PromotionPolicy::default()
    };
    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-approval",
            &approval_policy,
            no_approval(),
        )
        .unwrap_err();
    assert!(is_policy_denied(&err), "expected PolicyDenied, got {err}");
    assert!(promotions
        .get_candidate("proposal-approval")
        .unwrap()
        .status
        .is_staged());
    let approval = PromotionApproval::new("reviewed for short-1", "alice");
    let published = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-approval",
            &approval_policy,
            Some(&approval),
        )
        .unwrap();
    assert_eq!(published.revision, Revision::new(1));

    // Auto-promote disabled for new assets: denied without approval,
    // allowed when approval is supplied through the pair helper.
    let noauto_hash = publish_for_run(
        &provenance,
        &proj_a,
        &short1,
        "run-1",
        "attempt-noauto",
        b"no auto discovery",
    )
    .await;
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-noauto",
            &proj_a,
            &short1,
            &run1,
            "loc-noauto-studio",
            "local-studio",
            DirectoryAssetKind::Environment,
            None,
            noauto_hash.clone(),
            noauto_hash,
        ))
        .unwrap();
    let noauto_policy = PromotionPolicy {
        allow_auto_promote_new_assets: false,
        ..PromotionPolicy::default()
    };
    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-noauto",
            &noauto_policy,
            no_approval(),
        )
        .unwrap_err();
    assert!(is_policy_denied(&err), "expected PolicyDenied, got {err}");
    let published = promotions
        .promote_candidate_with_approval(
            &directory,
            &provenance,
            "proposal-noauto",
            &noauto_policy,
            Some("producer reviewed"),
            Some("bob"),
        )
        .unwrap();
    assert_eq!(published.revision, Revision::new(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn staging_validation_identity_and_rejection() {
    let dir = temp_dir("staging");
    let (directory, promotions, provenance) = open_stores(&dir);
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");
    let base_hash = hash_of_str("staging discovery bytes");

    let mut parent_ref = candidate(
        "proposal-bad-target",
        &proj,
        &short1,
        &run1,
        "../prop-evil",
        "local-evil",
        DirectoryAssetKind::Prop,
        None,
        base_hash.clone(),
        base_hash.clone(),
    );
    let err = promotions
        .stage_promotion_candidate(&parent_ref)
        .unwrap_err();
    assert!(
        matches!(err, PromotionError::InvalidInput { .. }),
        "expected InvalidInput, got {err}"
    );
    parent_ref.target_asset_id = "nested/prop-evil".to_string();
    assert!(matches!(
        promotions
            .stage_promotion_candidate(&parent_ref)
            .unwrap_err(),
        PromotionError::InvalidInput { .. }
    ));

    let mut bad_proposal = candidate(
        "proposal-bad-id",
        &proj,
        &short1,
        &run1,
        "prop-ok",
        "local-ok",
        DirectoryAssetKind::Prop,
        None,
        base_hash.clone(),
        base_hash.clone(),
    );
    bad_proposal.proposal_id = "bad\u{2028}id".to_string();
    assert!(matches!(
        promotions
            .stage_promotion_candidate(&bad_proposal)
            .unwrap_err(),
        PromotionError::InvalidInput { .. }
    ));

    let zero_base = candidate(
        "proposal-zero-base",
        &proj,
        &short1,
        &run1,
        "prop-ok",
        "local-ok",
        DirectoryAssetKind::Prop,
        Some(0),
        base_hash.clone(),
        base_hash.clone(),
    );
    assert!(matches!(
        promotions
            .stage_promotion_candidate(&zero_base)
            .unwrap_err(),
        PromotionError::InvalidInput { .. }
    ));

    let good = candidate(
        "proposal-good",
        &proj,
        &short1,
        &run1,
        "prop-ok",
        "local-ok",
        DirectoryAssetKind::Prop,
        None,
        base_hash.clone(),
        base_hash.clone(),
    );
    promotions.stage_promotion_candidate(&good).unwrap();
    // Identical re-stage is idempotent; a differing payload conflicts.
    promotions.stage_promotion_candidate(&good).unwrap();
    let mut differing = good.clone();
    differing.content_hash = hash_of_str("different discovery bytes");
    assert!(is_conflict(
        &promotions
            .stage_promotion_candidate(&differing)
            .unwrap_err()
    ));

    assert!(matches!(
        promotions.get_candidate("proposal-unknown").unwrap_err(),
        PromotionError::NotFound { .. }
    ));

    let rejected = promotions
        .reject_candidate("proposal-good", "duplicate of an earlier discovery")
        .unwrap();
    assert!(matches!(rejected.status, PromotionStatus::Rejected { .. }));
    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-good",
            &PromotionPolicy::default(),
            no_approval(),
        )
        .unwrap_err();
    assert!(
        matches!(err, PromotionError::Rejected { .. }),
        "expected Rejected, got {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Promote `proposal_id` on a fresh set of store connections over the
/// same files, released simultaneously with the other barrier party.
fn promote_on_fresh_stores(
    dir: PathBuf,
    proposal_id: String,
    barrier: Arc<Barrier>,
) -> Result<DirectoryEntry, PromotionError> {
    let (directory, promotions, provenance) = open_stores(&dir);
    barrier.wait();
    promotions.promote_candidate(
        &directory,
        &provenance,
        &proposal_id,
        &PromotionPolicy::default(),
        no_approval(),
    )
}

#[tokio::test]
async fn concurrent_duplicate_promotion_of_same_proposal_both_succeed() {
    let dir = temp_dir("concurrent-duplicate");
    let (directory, promotions, provenance) = open_stores(&dir);
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");

    // Several rounds so the `created_at_ms` register-conflict window
    // is exercised repeatedly, not just once.
    for round in 0..3 {
        let asset_id = format!("prop-duplicate-{round}");
        let proposal_id = format!("proposal-duplicate-{round}");
        let hash = publish_for_run(
            &provenance,
            &proj,
            &short1,
            "run-1",
            &format!("attempt-duplicate-{round}"),
            format!("duplicate discovery bytes {round}").as_bytes(),
        )
        .await;
        promotions
            .stage_promotion_candidate(&candidate(
                &proposal_id,
                &proj,
                &short1,
                &run1,
                &asset_id,
                "local-duplicate",
                DirectoryAssetKind::Prop,
                None,
                hash.clone(),
                hash.clone(),
            ))
            .unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let thread_dir = dir.clone();
            let thread_proposal = proposal_id.clone();
            let thread_barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                promote_on_fresh_stores(thread_dir, thread_proposal, thread_barrier)
            }));
        }
        let mut results = Vec::new();
        for handle in handles {
            results.push(handle.join().unwrap());
        }
        assert_eq!(results.len(), 2);
        let first = results[0]
            .as_ref()
            .unwrap_or_else(|e| panic!("first concurrent duplicate promotion failed: {e}"));
        let second = results[1]
            .as_ref()
            .unwrap_or_else(|e| panic!("second concurrent duplicate promotion failed: {e}"));
        assert_eq!(first.revision, Revision::new(1));
        assert_eq!(second.revision, Revision::new(1));
        assert_eq!(first.asset_id, asset_id);
        assert_eq!(second.asset_id, asset_id);
        assert_eq!(first.content_hash, hash);
        assert_eq!(second.content_hash, hash);
        assert_eq!(first, second);

        // Opened through a fresh connection: the proposal is Promoted,
        // never Conflicted, and exactly one revision was published.
        let fresh = AssetPromotionStore::open(dir.join("promotions.sqlite")).unwrap();
        assert_eq!(
            fresh.get_candidate(&proposal_id).unwrap().status,
            PromotionStatus::Promoted {
                published_revision: Revision::new(1)
            }
        );
        assert_eq!(
            directory.list_revisions(&proj, &asset_id).unwrap(),
            vec![Revision::new(1)]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn concurrent_different_proposals_same_asset_one_promoted_one_conflicted() {
    let dir = temp_dir("concurrent-different");
    let (_directory, promotions, provenance) = open_stores(&dir);
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");
    let run2 = run("run-2");

    let hash1 = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-1",
        "attempt-race-1",
        b"raced discovery bytes one",
    )
    .await;
    let hash2 = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-2",
        "attempt-race-2",
        b"raced discovery bytes two",
    )
    .await;
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-race-1",
            &proj,
            &short1,
            &run1,
            "prop-raced-gauge",
            "local-race-1",
            DirectoryAssetKind::Prop,
            None,
            hash1.clone(),
            hash1,
        ))
        .unwrap();
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-race-2",
            &proj,
            &short1,
            &run2,
            "prop-raced-gauge",
            "local-race-2",
            DirectoryAssetKind::Prop,
            None,
            hash2.clone(),
            hash2,
        ))
        .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for proposal_id in ["proposal-race-1", "proposal-race-2"] {
        let thread_dir = dir.clone();
        let thread_proposal = proposal_id.to_string();
        let thread_barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let result =
                promote_on_fresh_stores(thread_dir, thread_proposal.clone(), thread_barrier);
            (thread_proposal, result)
        }));
    }
    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.join().unwrap());
    }

    let winners: Vec<_> = results.iter().filter(|(_, r)| r.is_ok()).collect();
    let losers: Vec<_> = results.iter().filter(|(_, r)| r.is_err()).collect();
    assert_eq!(winners.len(), 1, "expected exactly one winner: {results:?}");
    assert_eq!(losers.len(), 1, "expected exactly one loser: {results:?}");
    assert!(
        is_conflict(losers[0].1.as_ref().unwrap_err()),
        "expected Conflict for loser, got {:?}",
        losers[0].1
    );
    assert_eq!(winners[0].1.as_ref().unwrap().revision, Revision::new(1));

    let fresh_promotions = AssetPromotionStore::open(dir.join("promotions.sqlite")).unwrap();
    assert_eq!(
        fresh_promotions
            .get_candidate(&winners[0].0)
            .unwrap()
            .status,
        PromotionStatus::Promoted {
            published_revision: Revision::new(1)
        }
    );
    assert!(matches!(
        fresh_promotions.get_candidate(&losers[0].0).unwrap().status,
        PromotionStatus::Conflicted { .. }
    ));

    let fresh_directory = ProjectDirectoryStore::open(dir.join("directory.sqlite")).unwrap();
    assert_eq!(
        fresh_directory
            .list_revisions(&proj, "prop-raced-gauge")
            .unwrap(),
        vec![Revision::new(1)]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn reject_candidate_cannot_overwrite_terminal_outcome() {
    let dir = temp_dir("reject-cas");
    let (directory, promotions, provenance) = open_stores(&dir);
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");
    let run2 = run("run-2");
    let policy = PromotionPolicy::default();

    let hash1 = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-1",
        "attempt-reject-cas-1",
        b"reject cas winner discovery",
    )
    .await;
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-reject-cas-winner",
            &proj,
            &short1,
            &run1,
            "prop-reject-cas",
            "local-reject-cas-1",
            DirectoryAssetKind::Prop,
            None,
            hash1.clone(),
            hash1,
        ))
        .unwrap();
    promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-reject-cas-winner",
            &policy,
            no_approval(),
        )
        .unwrap();

    // Rejecting an already-promoted proposal on a separate connection
    // must fail and leave the Promoted outcome untouched.
    let fresh = AssetPromotionStore::open(dir.join("promotions.sqlite")).unwrap();
    let err = fresh
        .reject_candidate("proposal-reject-cas-winner", "too late")
        .unwrap_err();
    assert!(is_conflict(&err), "expected Conflict, got {err}");
    assert_eq!(
        fresh
            .get_candidate("proposal-reject-cas-winner")
            .unwrap()
            .status,
        PromotionStatus::Promoted {
            published_revision: Revision::new(1)
        }
    );

    // A losing proposal is Conflicted; rejecting it also fails and
    // leaves the Conflicted outcome untouched.
    let hash2 = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-2",
        "attempt-reject-cas-2",
        b"reject cas loser discovery",
    )
    .await;
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-reject-cas-loser",
            &proj,
            &short1,
            &run2,
            "prop-reject-cas",
            "local-reject-cas-2",
            DirectoryAssetKind::Prop,
            None,
            hash2.clone(),
            hash2,
        ))
        .unwrap();
    let err = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "proposal-reject-cas-loser",
            &policy,
            no_approval(),
        )
        .unwrap_err();
    assert!(is_conflict(&err), "expected Conflict, got {err}");
    let err = fresh
        .reject_candidate("proposal-reject-cas-loser", "too late")
        .unwrap_err();
    assert!(is_conflict(&err), "expected Conflict, got {err}");
    assert!(matches!(
        fresh
            .get_candidate("proposal-reject-cas-loser")
            .unwrap()
            .status,
        PromotionStatus::Conflicted { .. }
    ));

    // Rejecting a staged proposal works, and repeating the same
    // rejection is idempotent with the matching reason preserved.
    promotions
        .stage_promotion_candidate(&candidate(
            "proposal-reject-cas-staged",
            &proj,
            &short1,
            &run1,
            "prop-reject-cas-staged",
            "local-reject-cas-3",
            DirectoryAssetKind::Prop,
            None,
            hash_of_str("reject cas staged discovery"),
            hash_of_str("reject cas staged discovery"),
        ))
        .unwrap();
    let rejected = fresh
        .reject_candidate("proposal-reject-cas-staged", "duplicate discovery")
        .unwrap();
    assert_eq!(
        rejected.status,
        PromotionStatus::Rejected {
            reason: "duplicate discovery".to_string()
        }
    );
    let again = promotions
        .reject_candidate("proposal-reject-cas-staged", "duplicate discovery")
        .unwrap();
    assert_eq!(again.status, rejected.status);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Build a candidate whose directory payload fields are identical to
/// another run's candidate for the same target: same content hash,
/// title, summary, source, permissions, tags, and base revision.
fn identical_candidate(
    proposal_id: &str,
    proj: &ProjectId,
    short_id: &ShortId,
    run_id: &RunId,
    target_asset_id: &str,
    content_hash: ContentHash,
) -> slate_storage::StagedAssetCandidate {
    let mut c = candidate(
        proposal_id,
        proj,
        short_id,
        run_id,
        target_asset_id,
        "local-identical",
        DirectoryAssetKind::Prop,
        None,
        content_hash.clone(),
        content_hash,
    );
    c.source.reference = "runs/shared/local-identical".to_string();
    c
}

#[tokio::test]
async fn identical_distinct_proposals_only_one_promoted() {
    let dir = temp_dir("identical-distinct");
    let (directory, promotions, provenance) = open_stores(&dir);
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");
    let run2 = run("run-2");
    let policy = PromotionPolicy::default();

    // Sequential: prop-a promotes, prop-b (identical payload, other
    // run) must conflict and never be marked Promoted.
    let hash_seq = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-1",
        "attempt-identical-seq-1",
        b"identical discovery bytes seq",
    )
    .await;
    let hash_seq2 = publish_for_run(
        &provenance,
        &proj,
        &short1,
        "run-2",
        "attempt-identical-seq-2",
        b"identical discovery bytes seq",
    )
    .await;
    assert_eq!(hash_seq, hash_seq2);
    promotions
        .stage_promotion_candidate(&identical_candidate(
            "prop-a",
            &proj,
            &short1,
            &run1,
            "prop-identical-seq",
            hash_seq.clone(),
        ))
        .unwrap();
    promotions
        .stage_promotion_candidate(&identical_candidate(
            "prop-b",
            &proj,
            &short1,
            &run2,
            "prop-identical-seq",
            hash_seq2,
        ))
        .unwrap();
    let published = promotions
        .promote_candidate(&directory, &provenance, "prop-a", &policy, no_approval())
        .unwrap();
    assert_eq!(published.revision, Revision::new(1));
    assert_eq!(
        promotions.get_candidate("prop-a").unwrap().status,
        PromotionStatus::Promoted {
            published_revision: Revision::new(1)
        }
    );
    let err = promotions
        .promote_candidate(&directory, &provenance, "prop-b", &policy, no_approval())
        .unwrap_err();
    assert!(is_conflict(&err), "expected Conflict for prop-b, got {err}");
    assert!(matches!(
        promotions.get_candidate("prop-b").unwrap().status,
        PromotionStatus::Conflicted { .. }
    ));
    assert_eq!(
        directory
            .list_revisions(&proj, "prop-identical-seq")
            .unwrap(),
        vec![Revision::new(1)]
    );

    // Concurrent barrier rounds: exactly one of the identical
    // distinct proposals wins; the loser is Conflicted.
    for round in 0..2 {
        let asset_id = format!("prop-identical-race-{round}");
        let prop_a = format!("prop-a-race-{round}");
        let prop_b = format!("prop-b-race-{round}");
        let content = format!("identical discovery bytes race {round}");
        let hash_a = publish_for_run(
            &provenance,
            &proj,
            &short1,
            "run-1",
            &format!("attempt-identical-race-a-{round}"),
            content.as_bytes(),
        )
        .await;
        let hash_b = publish_for_run(
            &provenance,
            &proj,
            &short1,
            "run-2",
            &format!("attempt-identical-race-b-{round}"),
            content.as_bytes(),
        )
        .await;
        assert_eq!(hash_a, hash_b);
        promotions
            .stage_promotion_candidate(&identical_candidate(
                &prop_a, &proj, &short1, &run1, &asset_id, hash_a,
            ))
            .unwrap();
        promotions
            .stage_promotion_candidate(&identical_candidate(
                &prop_b, &proj, &short1, &run2, &asset_id, hash_b,
            ))
            .unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for proposal_id in [prop_a.clone(), prop_b.clone()] {
            let thread_dir = dir.clone();
            let thread_barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let result =
                    promote_on_fresh_stores(thread_dir, proposal_id.clone(), thread_barrier);
                (proposal_id, result)
            }));
        }
        let mut results = Vec::new();
        for handle in handles {
            results.push(handle.join().unwrap());
        }
        let winners: Vec<_> = results.iter().filter(|(_, r)| r.is_ok()).collect();
        let losers: Vec<_> = results.iter().filter(|(_, r)| r.is_err()).collect();
        assert_eq!(
            winners.len(),
            1,
            "round {round}: expected exactly one winner: {results:?}"
        );
        assert_eq!(
            losers.len(),
            1,
            "round {round}: expected exactly one loser: {results:?}"
        );
        assert!(
            is_conflict(losers[0].1.as_ref().unwrap_err()),
            "round {round}: expected Conflict for loser, got {:?}",
            losers[0].1
        );
        let fresh_promotions = AssetPromotionStore::open(dir.join("promotions.sqlite")).unwrap();
        assert_eq!(
            fresh_promotions
                .get_candidate(&winners[0].0)
                .unwrap()
                .status,
            PromotionStatus::Promoted {
                published_revision: Revision::new(1)
            }
        );
        assert!(matches!(
            fresh_promotions.get_candidate(&losers[0].0).unwrap().status,
            PromotionStatus::Conflicted { .. }
        ));
        let fresh_directory = ProjectDirectoryStore::open(dir.join("directory.sqlite")).unwrap();
        assert_eq!(
            fresh_directory.list_revisions(&proj, &asset_id).unwrap(),
            vec![Revision::new(1)]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn reject_vs_promote_race_never_publishes_rejected_proposal() {
    let dir = temp_dir("reject-race");
    let (directory, promotions, provenance) = open_stores(&dir);
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");

    for round in 0..5 {
        let asset_id = format!("prop-reject-race-{round}");
        let proposal_id = format!("proposal-reject-race-{round}");
        let hash = publish_for_run(
            &provenance,
            &proj,
            &short1,
            "run-1",
            &format!("attempt-reject-race-{round}"),
            format!("reject race discovery bytes {round}").as_bytes(),
        )
        .await;
        promotions
            .stage_promotion_candidate(&candidate(
                &proposal_id,
                &proj,
                &short1,
                &run1,
                &asset_id,
                "local-reject-race",
                DirectoryAssetKind::Prop,
                None,
                hash.clone(),
                hash.clone(),
            ))
            .unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let promote_dir = dir.clone();
        let promote_proposal = proposal_id.clone();
        let promote_barrier = Arc::clone(&barrier);
        let promote_handle = std::thread::spawn(move || {
            promote_on_fresh_stores(promote_dir, promote_proposal, promote_barrier)
        });
        let reject_dir = dir.clone();
        let reject_proposal = proposal_id.clone();
        let reject_barrier = Arc::clone(&barrier);
        let reject_handle = std::thread::spawn(move || {
            let fresh = AssetPromotionStore::open(reject_dir.join("promotions.sqlite")).unwrap();
            reject_barrier.wait();
            fresh.reject_candidate(&reject_proposal, "raced rejection")
        });
        let promote_result = promote_handle.join().unwrap();
        let reject_result = reject_handle.join().unwrap();

        let fresh_promotions = AssetPromotionStore::open(dir.join("promotions.sqlite")).unwrap();
        let stored = fresh_promotions.get_candidate(&proposal_id).unwrap();
        let revisions = directory.list_revisions(&proj, &asset_id).unwrap();
        match (&promote_result, &reject_result) {
            (Ok(_), Err(e)) => {
                // Promotion claimed the slot first: rejection must
                // fail cleanly and the proposal stays Promoted.
                assert!(
                    is_conflict(e),
                    "round {round}: reject after promote must be Conflict, got {e}"
                );
                assert_eq!(
                    stored.status,
                    PromotionStatus::Promoted {
                        published_revision: Revision::new(1)
                    },
                    "round {round}"
                );
                assert_eq!(revisions, vec![Revision::new(1)], "round {round}");
                let entry = directory
                    .get_revision(&proj, &asset_id, Revision::new(1))
                    .unwrap();
                assert_eq!(entry.content_hash, hash);
            }
            (Err(e), Ok(rejected)) => {
                // Rejection won before the claim: nothing publishes.
                assert!(
                    matches!(e, PromotionError::Rejected { .. }),
                    "round {round}: promote after reject must be Rejected, got {e}"
                );
                assert_eq!(
                    stored.status,
                    PromotionStatus::Rejected {
                        reason: "raced rejection".to_string()
                    },
                    "round {round}"
                );
                assert_eq!(rejected.status, stored.status, "round {round}");
                assert!(
                    revisions.is_empty(),
                    "round {round}: rejected proposal published revisions {revisions:?}"
                );
            }
            (Ok(_), Ok(_)) => {
                panic!("round {round}: both promote and reject succeeded")
            }
            (Err(e), Err(reject_err)) => {
                panic!(
                    "round {round}: both failed (promote: {e}, reject: {reject_err}, stored: {:?}, revisions: {revisions:?})",
                    stored.status
                )
            }
        }
        // Core invariant, whichever side won: a Rejected proposal
        // never backs a published directory revision.
        assert!(
            !(matches!(stored.status, PromotionStatus::Rejected { .. }) && !revisions.is_empty()),
            "round {round}: rejected proposal left a published asset: {stored:?} {revisions:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
