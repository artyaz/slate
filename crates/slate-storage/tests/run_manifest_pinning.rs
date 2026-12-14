//! SLA-63 acceptance tests: a mid-run shared palette update never
//! changes an active run, a new run pins the new revision, a local
//! override never leaks into the directory or another run, skills stay
//! pinned across restart, and cross-project access is rejected.

use slate_domain::{ContentHash, PinnedSkillRef, ProjectId, Revision, RunId, ShortId};
use slate_storage::project_directory::{AssetSource, DirectoryAssetKind, UsagePermissions};
use slate_storage::run_manifest::{
    LocalOverride, ManifestError, ResolvedManifestAsset, SharedAssetRequest,
};
use slate_storage::{sha256_hex, DirectoryEntry, ProjectDirectoryStore, RunManifestStore};
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slate-run-manifest-{tag}-{}-{}",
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
fn hash_of(seed: &str) -> ContentHash {
    ContentHash::new(sha256_hex(seed.as_bytes())).unwrap()
}

fn entry(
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
        content_hash: hash_of(hash_seed),
        created_at_ms: 1_700_000_000_000,
    }
}

fn skills() -> Vec<PinnedSkillRef> {
    vec![
        PinnedSkillRef {
            skill_id: "slate.creative-director".to_string(),
            version: "1.0.0".to_string(),
            content_hash: hash_of("skill-creative-director-1.0.0"),
        },
        PinnedSkillRef {
            skill_id: "slate.prop-director".to_string(),
            version: "1.0.0".to_string(),
            content_hash: hash_of("skill-prop-director-1.0.0"),
        },
    ]
}

fn is_conflict(err: &ManifestError) -> bool {
    matches!(err, ManifestError::Conflict { .. })
}
fn is_not_found(err: &ManifestError) -> bool {
    matches!(err, ManifestError::NotFound { .. })
}

fn shared_hash(resolved: &ResolvedManifestAsset) -> ContentHash {
    resolved.content_hash().clone()
}

#[test]
fn mid_run_palette_update_keeps_run1_new_run_pins_rev2() {
    let dir = temp_dir("midrun");
    let dir_db = dir.join("directory.sqlite");
    let manifest_db = dir.join("manifests.sqlite");
    let proj_a = project("project-a");
    let short1 = short("short-1");
    let short2 = short("short-2");
    let run1 = run("run-1");
    let run2 = run("run-2");
    let hash_v1 = hash_of("palette-main-v1");
    let hash_v2 = hash_of("palette-main-v2");
    let hash_mara = hash_of("char-mara-v1");

    {
        let directory = ProjectDirectoryStore::open(&dir_db).unwrap();
        directory
            .register(&entry(
                &proj_a,
                "palette-main",
                DirectoryAssetKind::VisualReference,
                1,
                "palette-main-v1",
            ))
            .unwrap();
        directory
            .register(&entry(
                &proj_a,
                "char-mara",
                DirectoryAssetKind::Character,
                1,
                "char-mara-v1",
            ))
            .unwrap();
        let manifests = RunManifestStore::open(&manifest_db).unwrap();
        let pinned = manifests
            .pin_run_manifest(
                &directory,
                &proj_a,
                &short1,
                &run1,
                &[
                    SharedAssetRequest::latest("palette-main"),
                    SharedAssetRequest::pinned("char-mara", Revision::new(1)),
                ],
                &[LocalOverride::new(
                    "local:palette-storm@1",
                    Some("palette-main".to_string()),
                    DirectoryAssetKind::VisualReference,
                    hash_of("palette-storm-local"),
                    "short-local storm palette".to_string(),
                )],
                &skills(),
            )
            .unwrap();
        assert_eq!(pinned.shared_entries.len(), 2);
        let palette = pinned
            .shared_entries
            .iter()
            .find(|e| e.asset_id == "palette-main")
            .unwrap();
        assert_eq!(palette.revision, Revision::new(1));
        assert_eq!(palette.content_hash, hash_v1);
        assert_eq!(pinned.skills, skills());

        // Local override wins inside run-1 only.
        let resolved = manifests
            .resolve_manifest_asset(&proj_a, &run1, "palette-main")
            .unwrap();
        assert!(matches!(resolved, ResolvedManifestAsset::LocalOverride(_)));
        assert_eq!(shared_hash(&resolved), hash_of("palette-storm-local"));
        let mara = manifests
            .resolve_manifest_asset(&proj_a, &run1, "char-mara")
            .unwrap();
        assert_eq!(mara.revision(), Some(Revision::new(1)));
        assert_eq!(shared_hash(&mara), hash_mara);

        // Mid-run: append palette rev 2 in the shared directory.
        directory
            .register(&entry(
                &proj_a,
                "palette-main",
                DirectoryAssetKind::VisualReference,
                2,
                "palette-main-v2",
            ))
            .unwrap();
        assert_eq!(
            directory
                .get_latest(&proj_a, "palette-main")
                .unwrap()
                .content_hash,
            hash_v2
        );
        // The directory has no local override entry at all.
        assert!(matches!(
            directory.get_latest(&proj_a, "local:palette-storm@1"),
            Err(slate_storage::DirectoryError::NotFound { .. })
        ));
    }

    // Reopen both stores (restart): run-1 must still pin rev 1 inputs.
    {
        let directory = ProjectDirectoryStore::open(&dir_db).unwrap();
        let manifests = RunManifestStore::open(&manifest_db).unwrap();
        let loaded = manifests.load_run_manifest(&proj_a, &run1).unwrap();
        assert_eq!(loaded.short_id, short1);
        assert_eq!(loaded.skills, skills());
        let palette = loaded
            .shared_entries
            .iter()
            .find(|e| e.asset_id == "palette-main")
            .unwrap();
        assert_eq!(palette.revision, Revision::new(1));
        assert_eq!(palette.content_hash, hash_v1);
        assert_eq!(loaded.local_overrides.len(), 1);
        assert!(!loaded.local_overrides[0].persists_to_directory);
        assert_eq!(loaded.local_overrides[0].local_id, "local:palette-storm@1");
        let resolved = manifests
            .resolve_manifest_asset(&proj_a, &run1, "palette-main")
            .unwrap();
        assert_eq!(shared_hash(&resolved), hash_of("palette-storm-local"));

        // Idempotent re-pin with explicit rev 1 succeeds; differing fails.
        let repinned = manifests
            .pin_run_manifest(
                &directory,
                &proj_a,
                &short1,
                &run1,
                &[
                    SharedAssetRequest::pinned("palette-main", Revision::new(1)),
                    SharedAssetRequest::pinned("char-mara", Revision::new(1)),
                ],
                &[LocalOverride::new(
                    "local:palette-storm@1",
                    Some("palette-main".to_string()),
                    DirectoryAssetKind::VisualReference,
                    hash_of("palette-storm-local"),
                    "short-local storm palette".to_string(),
                )],
                &skills(),
            )
            .unwrap();
        assert_eq!(repinned.shared_entries, loaded.shared_entries);

        let conflict = manifests.pin_run_manifest(
            &directory,
            &proj_a,
            &short1,
            &run1,
            &[SharedAssetRequest::pinned("palette-main", Revision::new(2))],
            &[],
            &skills(),
        );
        assert!(is_conflict(conflict.as_ref().unwrap_err()));

        let skill_conflict = manifests.pin_run_manifest(
            &directory,
            &proj_a,
            &short1,
            &run1,
            &[
                SharedAssetRequest::pinned("palette-main", Revision::new(1)),
                SharedAssetRequest::pinned("char-mara", Revision::new(1)),
            ],
            &[LocalOverride::new(
                "local:palette-storm@1",
                Some("palette-main".to_string()),
                DirectoryAssetKind::VisualReference,
                hash_of("palette-storm-local"),
                "short-local storm palette".to_string(),
            )],
            &[PinnedSkillRef {
                skill_id: "slate.creative-director".to_string(),
                version: "2.0.0".to_string(),
                content_hash: hash_of("skill-creative-director-2.0.0"),
            }],
        );
        assert!(is_conflict(skill_conflict.as_ref().unwrap_err()));

        // A new short and run started afterward pins rev 2, no leak.
        let pinned2 = manifests
            .pin_run_manifest(
                &directory,
                &proj_a,
                &short2,
                &run2,
                &[
                    SharedAssetRequest::latest("palette-main"),
                    SharedAssetRequest::latest("char-mara"),
                ],
                &[],
                &skills(),
            )
            .unwrap();
        assert!(pinned2.local_overrides.is_empty());
        let palette2 = pinned2
            .shared_entries
            .iter()
            .find(|e| e.asset_id == "palette-main")
            .unwrap();
        assert_eq!(palette2.revision, Revision::new(2));
        assert_eq!(palette2.content_hash, hash_v2);
        let resolved2 = manifests
            .resolve_manifest_asset(&proj_a, &run2, "palette-main")
            .unwrap();
        assert!(matches!(resolved2, ResolvedManifestAsset::Shared(_)));
        assert_eq!(shared_hash(&resolved2), hash_v2);
        assert_eq!(resolved2.revision(), Some(Revision::new(2)));
        assert_eq!(pinned2.skills, skills());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cross_project_pinning_and_loading_rejected() {
    let dir = temp_dir("cross");
    let dir_db = dir.join("directory.sqlite");
    let manifest_db = dir.join("manifests.sqlite");
    let proj_a = project("project-a");
    let proj_b = project("project-b");
    let short1 = short("short-1");
    let run1 = run("run-1");

    let directory = ProjectDirectoryStore::open(&dir_db).unwrap();
    directory
        .register(&entry(
            &proj_b,
            "palette-main",
            DirectoryAssetKind::VisualReference,
            1,
            "palette-b-v1",
        ))
        .unwrap();
    let manifests = RunManifestStore::open(&manifest_db).unwrap();

    // project-b asset cannot be pinned into project-a run.
    let err = manifests
        .pin_run_manifest(
            &directory,
            &proj_a,
            &short1,
            &run1,
            &[SharedAssetRequest::latest("palette-main")],
            &[],
            &skills(),
        )
        .unwrap_err();
    assert!(is_not_found(&err), "expected NotFound, got {err}");

    // Pin properly under project-b, then project-a cannot load it.
    manifests
        .pin_run_manifest(
            &directory,
            &proj_b,
            &short1,
            &run1,
            &[SharedAssetRequest::latest("palette-main")],
            &[],
            &skills(),
        )
        .unwrap();
    let load_err = manifests.load_run_manifest(&proj_a, &run1).unwrap_err();
    assert!(is_not_found(&load_err), "expected NotFound, got {load_err}");
    let resolve_err = manifests
        .resolve_manifest_asset(&proj_a, &run1, "palette-main")
        .unwrap_err();
    assert!(is_not_found(&resolve_err));
    // Unknown asset on a valid manifest is NotFound too.
    let unknown = manifests
        .resolve_manifest_asset(&proj_b, &run1, "no-such-asset")
        .unwrap_err();
    assert!(is_not_found(&unknown));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explicit_revision_and_persisting_override_rejected() {
    let manifests = RunManifestStore::open_in_memory().unwrap();
    let directory = ProjectDirectoryStore::open_in_memory().unwrap();
    let proj = project("project-a");
    directory
        .register(&entry(
            &proj,
            "palette-main",
            DirectoryAssetKind::VisualReference,
            1,
            "palette-main-v1",
        ))
        .unwrap();
    directory
        .register(&entry(
            &proj,
            "palette-main",
            DirectoryAssetKind::VisualReference,
            2,
            "palette-main-v2",
        ))
        .unwrap();
    // Explicit rev 1 pin stays rev 1 even though latest is rev 2.
    let pinned = manifests
        .pin_run_manifest(
            &directory,
            &proj,
            &short("short-1"),
            &run("run-1"),
            &[SharedAssetRequest::pinned("palette-main", Revision::new(1))],
            &[],
            &[],
        )
        .unwrap();
    assert_eq!(pinned.shared_entries[0].revision, Revision::new(1));
    assert_eq!(
        pinned.shared_entries[0].content_hash,
        hash_of("palette-main-v1")
    );

    let mut persisting = LocalOverride::new(
        "local:palette-rain@1",
        Some("palette-main".to_string()),
        DirectoryAssetKind::VisualReference,
        hash_of("palette-rain-local"),
        "rain palette".to_string(),
    );
    persisting.persists_to_directory = true;
    let err = manifests
        .pin_run_manifest(
            &directory,
            &proj,
            &short("short-2"),
            &run("run-2"),
            &[SharedAssetRequest::latest("palette-main")],
            &[persisting],
            &[],
        )
        .unwrap_err();
    assert!(
        matches!(err, ManifestError::InvalidInput { .. }),
        "got {err}"
    );
    // The rejected pin wrote nothing.
    assert!(is_not_found(
        &manifests
            .load_run_manifest(&proj, &run("run-2"))
            .unwrap_err()
    ));
}
