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
