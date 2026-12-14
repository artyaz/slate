//! SLA-53 acceptance tests: immutable artifacts with verified
//! write-then-publish, content deduplication, interrupted-write
//! isolation, transitive lineage across restart, cross-project
//! isolation, and credential hygiene for generator settings.

use slate_domain::*;
use slate_ports::*;
use slate_storage::provenance::{ArtifactProvenanceError, MAX_LINEAGE_DEPTH};
use slate_storage::{
    sha256_hex, ArtifactProvenanceStore, LocalArtifactStore, PublishWithProvenance,
};
use std::path::PathBuf;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slate-provenance-{tag}-{}-{}",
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

fn open_pair(root: &std::path::Path) -> ArtifactProvenanceStore {
    ArtifactProvenanceStore::open_at(root.join("artifacts"), root.join("provenance.sqlite"))
        .unwrap()
}

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).unwrap()
}
fn run(id: &str) -> RunId {
    RunId::new(id.to_string()).unwrap()
}
fn attempt(id: &str) -> AttemptId {
    AttemptId::new(id.to_string()).unwrap()
}
fn stage(id: &str) -> StageId {
    StageId::new(id.to_string()).unwrap()
}
fn hash_of(content: &[u8]) -> ContentHash {
    ContentHash::new(sha256_hex(content)).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn publish_req(
    content: &[u8],
    proj: &ProjectId,
    run_id: &str,
    stage_id: &str,
    attempt_id: &str,
    upstream_hashes: Vec<ContentHash>,
    upstream_refs: Vec<String>,
    settings: &str,
) -> PublishWithProvenance {
    PublishWithProvenance {
        content: content.to_vec(),
        media_type: "application/json".to_string(),
        project_id: proj.clone(),
        short_id: ShortId::new("short:last-drop".to_string()).unwrap(),
        run_id: run(run_id),
        stage: stage(stage_id),
        attempt_id: attempt(attempt_id),
        directory_rev: 3,
        short_rev: 2,
        upstream_artifact_hashes: upstream_hashes,
        upstream_refs,
        generator_settings_json: settings.to_string(),
    }
}

fn auth(proj: &ProjectId) -> ReadAuthorization {
    ReadAuthorization {
        project_id: proj.clone(),
        run_id: None,
    }
}

#[tokio::test]
async fn duplicate_content_reuses_single_blob_and_records_both_provenances() {
    let root = temp_root("duplicate");
    let store = open_pair(&root);
    let proj = project("proj-a");
    let content = b"identical setup bytes";

    let first = store
        .publish_with_provenance(publish_req(
            content,
            &proj,
            "run-1",
            "setup",
            "attempt-1",
            vec![],
            vec!["setup:chunk0@1".to_string()],
            r#"{"model":"m1","temperature":0}"#,
        ))
        .await
        .unwrap();
    assert_eq!(first.artifact_hash, hash_of(content));
    assert_eq!(first.size_bytes, content.len() as u64);

    let blob_path = root
        .join("artifacts/blobs")
        .join(first.artifact_hash.as_str());
    let inode_before = blob_inode(&blob_path);

    let second = store
        .publish_with_provenance(publish_req(
            content,
            &proj,
            "run-2",
            "setup",
            "attempt-2",
            vec![],
            vec!["setup:chunk0@1".to_string()],
            r#"{"model":"m1","temperature":0}"#,
        ))
        .await
        .unwrap();
    assert_eq!(second.artifact_hash, first.artifact_hash);
    assert_ne!(second.run_id, first.run_id);
    assert_ne!(second.attempt_id, first.attempt_id);

    // Exactly one blob file, same inode (reused, never rewritten).
    let mut blob_names: Vec<String> = std::fs::read_dir(root.join("artifacts/blobs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    blob_names.sort();
    assert_eq!(blob_names, vec![first.artifact_hash.as_str().to_string()]);
    assert_eq!(blob_inode(&blob_path), inode_before);

    // Both provenance records resolve cleanly.
    let all = store.trace_artifacts(&proj, &first.artifact_hash).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].attempt_id.as_str(), "attempt-1");
    assert_eq!(all[1].attempt_id.as_str(), "attempt-2");
    let traced = store.trace_artifact(&proj, &first.artifact_hash).unwrap();
    assert_eq!(traced, Some(second.clone()));

    // The stored bytes still read back through the artifact store.
    let bytes = store
        .artifacts()
        .read(&second.artifact_ref(), &auth(&proj))
        .await
        .unwrap();
    assert_eq!(bytes, content);

    let _ = std::fs::remove_dir_all(&root);
}

fn blob_inode(path: &std::path::Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).unwrap().ino()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0
    }
}

#[tokio::test]
async fn run_scoped_grant_is_not_reused_as_project_wide_grant() {
    let root = temp_root("runscopedreuse");
    let store = open_pair(&root);
    let proj = project("proj-a");
    let content = b"run private bytes";

    // An ordinary run-scoped put owns the only grant for this hash.
    let artifact_ref = store
        .artifacts()
        .put(PutArtifact {
            content: content.to_vec(),
            media_type: "application/json".to_string(),
            grant: NewArtifactGrant {
                project_id: proj.clone(),
                run_id: Some(run("run-a")),
                producing_stage: stage("script"),
            },
        })
        .await
        .unwrap();

    // A provenance publish (which records a project-wide grant) must
    // not reuse that run-scoped grant as a project-wide one.
    let result = store
        .publish_with_provenance(publish_req(
            content,
            &proj,
            "run-b",
            "script",
            "attempt-1",
            vec![],
            vec![],
            r#"{"model":"m1"}"#,
        ))
        .await;
    assert!(
        matches!(result, Err(ArtifactProvenanceError::Unauthorized { .. })),
        "expected Unauthorized, got {result:?}"
    );
    // No provenance row was recorded, and the grant was not widened:
    // run-a can still read, other runs and project-wide auth cannot.
    let hash = hash_of(content);
    assert_eq!(store.trace_artifact(&proj, &hash).unwrap(), None);
    let auth_a = ReadAuthorization {
        project_id: proj.clone(),
        run_id: Some(run("run-a")),
    };
    assert_eq!(
        store
            .artifacts()
            .read(&artifact_ref, &auth_a)
            .await
            .unwrap(),
        content
    );
    assert!(matches!(
        store.artifacts().read(&artifact_ref, &auth(&proj)).await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn interrupted_write_never_appears_complete() {
    let root = temp_root("interrupted");
    let store = open_pair(&root);
    let proj = project("proj-a");
    let content = b"partial chunk bytes that never finished";
    let expected_hash = hash_of(content);
    let artifact_ref = ArtifactRef {
        hash: expected_hash.clone(),
        size_bytes: content.len() as u64,
        media_type: "application/json".to_string(),
        producing_stage: stage("script"),
    };

    // Simulate a crash mid-stage: a torn temp file sits in staging/ and
    // no blob, grant, or provenance record was ever published.
    let staging = store.staging_dir();
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(
        staging.join(format!(".tmp-{expected_hash}-999-0")),
        &content[..content.len() / 2],
    )
    .unwrap();

    assert!(matches!(
        store.artifacts().verify(&artifact_ref).await,
        Err(ArtifactStoreError::NotFound { .. })
    ));
    assert!(matches!(
        store.artifacts().read(&artifact_ref, &auth(&proj)).await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));
    assert!(matches!(
        store.artifacts().grant(&artifact_ref, &auth(&proj)).await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));
    assert_eq!(store.trace_artifact(&proj, &expected_hash).unwrap(), None);
    assert!(matches!(
        store.trace_lineage(&proj, &expected_hash),
        Err(ArtifactProvenanceError::NotFound { .. })
    ));
    assert!(!root
        .join("artifacts/blobs")
        .join(expected_hash.as_str())
        .exists());

    // A failing pre-publish hook aborts before the blob publish commit:
    // afterwards verify/grant/trace all still reject the artifact.
    let hook_content = b"hook aborted content";
    let hook_hash = hash_of(hook_content);
    let hook_ref = ArtifactRef {
        hash: hook_hash.clone(),
        size_bytes: hook_content.len() as u64,
        media_type: "application/json".to_string(),
        producing_stage: stage("script"),
    };
    let result = store
        .publish_with_provenance_hook(
            publish_req(
                hook_content,
                &proj,
                "run-1",
                "script",
                "attempt-9",
                vec![],
                vec![],
                r#"{"model":"m1"}"#,
            ),
            Some(|| {
                Err(ArtifactProvenanceError::StorageFailed {
                    reason: "simulated crash before publish".to_string(),
                })
            }),
        )
        .await;
    assert!(result.is_err());
    assert!(matches!(
        store.artifacts().verify(&hook_ref).await,
        Err(ArtifactStoreError::NotFound { .. })
    ));
    assert!(matches!(
        store.artifacts().grant(&hook_ref, &auth(&proj)).await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));
    assert_eq!(store.trace_artifact(&proj, &hook_hash).unwrap(), None);
    assert!(!root
        .join("artifacts/blobs")
        .join(hook_hash.as_str())
        .exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn transitive_lineage_survives_restart_with_all_inputs() {
    let root = temp_root("lineage");
    let proj = project("proj-a");
    let (setup, script, shot) = {
        let store = open_pair(&root);

        let setup = store
            .publish_with_provenance(publish_req(
                b"chunk0 setup payload",
                &proj,
                "run-1",
                "setup",
                "attempt-0",
                vec![],
                vec!["setup:last-drop-chunk0@1".to_string()],
                r#"{"skill":"cast-design","version":"1"}"#,
            ))
            .await
            .unwrap();

        let script = store
            .publish_with_provenance(publish_req(
                b"script chunk1 payload",
                &proj,
                "run-1",
                "script",
                "attempt-1",
                vec![setup.artifact_hash.clone()],
                vec![
                    "setup:last-drop-chunk0@1".to_string(),
                    "beat:contact-click".to_string(),
                ],
                r#"{"model":"text-model","temperature":0.2,"max_tokens":2048}"#,
            ))
            .await
            .unwrap();

        let shot = store
            .publish_with_provenance(publish_req(
                b"shot1 frame0 payload",
                &proj,
                "run-1",
                "render",
                "attempt-2",
                vec![script.artifact_hash.clone()],
                vec!["shot:1".to_string()],
                r#"{"renderer":"blender","samples":64,"fps":24}"#,
            ))
            .await
            .unwrap();

        assert_eq!(
            script.upstream_artifact_hashes,
            vec![setup.artifact_hash.clone()]
        );
        assert_eq!(shot.upstream_revisions(), (3, 2));
        (setup, script, shot)
    };

    // Drop and reopen both stores: identical provenance and lineage.
    let reopened = open_pair(&root);
    let traced = reopened
        .trace_artifact(&proj, &shot.artifact_hash)
        .unwrap()
        .unwrap();
    assert_eq!(traced, shot);

    let lineage = reopened.trace_lineage(&proj, &shot.artifact_hash).unwrap();
    assert_eq!(lineage.artifact, shot);
    assert_eq!(
        lineage.hashes(),
        vec![
            shot.artifact_hash.clone(),
            script.artifact_hash.clone(),
            setup.artifact_hash.clone()
        ]
    );
    assert_eq!(lineage.records.len(), 3);
    assert_eq!(lineage.upstream.len(), 2);

    let script_record = &lineage.records[1];
    assert_eq!(script_record.attempt_id.as_str(), "attempt-1");
    assert_eq!(script_record.stage.as_str(), "script");
    assert_eq!(script_record.directory_rev, 3);
    assert_eq!(script_record.short_rev, 2);
    assert_eq!(
        script_record.upstream_refs,
        vec![
            "setup:last-drop-chunk0@1".to_string(),
            "beat:contact-click".to_string()
        ]
    );
    // Settings are stored canonically (sorted keys, compact).
    assert_eq!(
        script_record.generator_settings_json,
        r#"{"max_tokens":2048,"model":"text-model","temperature":0.2}"#
    );

    let setup_record = &lineage.records[2];
    assert_eq!(setup_record.attempt_id.as_str(), "attempt-0");
    assert_eq!(setup_record.stage.as_str(), "setup");
    assert_eq!(
        setup_record.generator_settings_json,
        r#"{"skill":"cast-design","version":"1"}"#
    );
    assert!(lineage.contains(&setup.artifact_hash));

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn cross_project_trace_never_leaks_provenance() {
    let root = temp_root("crossproject");
    let store = open_pair(&root);
    let proj_a = project("proj-a");
    let proj_b = project("proj-b");

    let record = store
        .publish_with_provenance(publish_req(
            b"project a only payload",
            &proj_a,
            "run-1",
            "setup",
            "attempt-1",
            vec![],
            vec![],
            r#"{"model":"m1"}"#,
        ))
        .await
        .unwrap();

    assert!(matches!(
        store.trace_lineage(&proj_b, &record.artifact_hash),
        Err(ArtifactProvenanceError::NotFound { .. })
            | Err(ArtifactProvenanceError::Unauthorized { .. })
    ));
    assert_eq!(
        store
            .trace_artifact(&proj_b, &record.artifact_hash)
            .unwrap(),
        None
    );
    assert!(store
        .trace_artifacts(&proj_b, &record.artifact_hash)
        .unwrap()
        .is_empty());

    // Project B also cannot read or grant the blob.
    assert!(matches!(
        store
            .artifacts()
            .read(&record.artifact_ref(), &auth(&proj_b))
            .await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn credential_keys_in_generator_settings_are_rejected() {
    let root = temp_root("credentials");
    let store = open_pair(&root);
    let proj = project("proj-a");

    for (tag, settings) in [
        ("api_key", r#"{"model":"m1","api_key":"sk-live-123"}"#),
        ("authorization", r#"{"Authorization":"Bearer abc"}"#),
        ("password", r#"{"model":"m1","password":"hunter2"}"#),
        ("nested secret", r#"{"renderer":{"client_secret":"shh"}}"#),
        ("bare token", r#"{"access_token":"tok"}"#),
        ("malformed", r#"{"model": }"#),
    ] {
        let content = format!("credential test {tag} payload");
        let result = store
            .publish_with_provenance(publish_req(
                content.as_bytes(),
                &proj,
                "run-1",
                "script",
                "attempt-1",
                vec![],
                vec![],
                settings,
            ))
            .await;
        assert!(
            matches!(result, Err(ArtifactProvenanceError::InvalidSettings { .. })),
            "{tag}: expected InvalidSettings, got {result:?}"
        );
        // Rejected before any write: no blob and no provenance.
        let hash = hash_of(content.as_bytes());
        assert_eq!(store.trace_artifact(&proj, &hash).unwrap(), None, "{tag}");
        assert!(
            !root.join("artifacts/blobs").join(hash.as_str()).exists(),
            "{tag}"
        );
    }

    // A clean settings object without credential keys still publishes,
    // including a `max_tokens` model limit that is not a credential.
    let ok = store
        .publish_with_provenance(publish_req(
            b"clean settings payload",
            &proj,
            "run-1",
            "script",
            "attempt-2",
            vec![],
            vec![],
            r#"{"model":"m1","max_tokens":1024}"#,
        ))
        .await
        .unwrap();
    assert_eq!(
        ok.generator_settings_json,
        r#"{"max_tokens":1024,"model":"m1"}"#
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reopened_blob_store_reads_published_artifact() {
    let root = temp_root("reopenread");
    let proj = project("proj-a");
    let content = b"durable bytes over restart";
    {
        let store = open_pair(&root);
        store
            .publish_with_provenance(publish_req(
                content,
                &proj,
                "run-7",
                "render",
                "attempt-3",
                vec![],
                vec!["shot:2".to_string()],
                r#"{"renderer":"blender"}"#,
            ))
            .await
            .unwrap();
    }
    let reopened_artifacts = LocalArtifactStore::new(root.join("artifacts")).unwrap();
    let artifact_ref = ArtifactRef {
        hash: hash_of(content),
        size_bytes: content.len() as u64,
        media_type: "application/json".to_string(),
        producing_stage: stage("render"),
    };
    assert_eq!(
        reopened_artifacts
            .read(&artifact_ref, &auth(&proj))
            .await
            .unwrap(),
        content
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn overflowing_directory_rev_fails_before_any_grant() {
    let root = temp_root("rev-overflow");
    let store = open_pair(&root);
    let proj = project("proj-a");
    let content = b"rev overflow payload";
    let hash = hash_of(content);
    let mut req = publish_req(
        content,
        &proj,
        "run-1",
        "script",
        "attempt-1",
        vec![],
        vec![],
        r#"{"model":"m1"}"#,
    );
    req.directory_rev = u64::MAX;
    let result = store.publish_with_provenance(req).await;
    assert!(
        result.is_err(),
        "directory_rev=u64::MAX must fail, got {result:?}"
    );
    // No stray project grant and no provenance row were left behind.
    let artifact_ref = ArtifactRef {
        hash: hash.clone(),
        size_bytes: content.len() as u64,
        media_type: "application/json".to_string(),
        producing_stage: stage("script"),
    };
    assert!(matches!(
        store.artifacts().grant(&artifact_ref, &auth(&proj)).await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));
    assert!(matches!(
        store.artifacts().read(&artifact_ref, &auth(&proj)).await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));
    assert_eq!(store.trace_artifact(&proj, &hash).unwrap(), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn equal_number_spellings_retry_idempotently() {
    let root = temp_root("number-retry");
    let store = open_pair(&root);
    let proj = project("proj-a");
    let content = b"temperature retry payload";
    let first = store
        .publish_with_provenance(publish_req(
            content,
            &proj,
            "run-1",
            "script",
            "attempt-1",
            vec![],
            vec![],
            r#"{"temperature":1}"#,
        ))
        .await
        .unwrap();
    // Same run/attempt/content, settings spelled 1.0 instead of 1:
    // identical after canonicalization, so the retry succeeds.
    let second = store
        .publish_with_provenance(publish_req(
            content,
            &proj,
            "run-1",
            "script",
            "attempt-1",
            vec![],
            vec![],
            r#"{"temperature":1.0}"#,
        ))
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(
        store
            .trace_artifacts(&proj, &first.artifact_hash)
            .unwrap()
            .len(),
        1
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn cookie_and_bearer_settings_are_rejected_before_publish() {
    let root = temp_root("cookie-bearer");
    let store = open_pair(&root);
    let proj = project("proj-a");
    for (tag, settings) in [
        ("cookie", r#"{"cookie":"session=secret"}"#),
        ("bearer", r#"{"bearer":"xyz"}"#),
    ] {
        let content = format!("{tag} payload");
        let result = store
            .publish_with_provenance(publish_req(
                content.as_bytes(),
                &proj,
                "run-1",
                "script",
                "attempt-1",
                vec![],
                vec![],
                settings,
            ))
            .await;
        assert!(
            matches!(result, Err(ArtifactProvenanceError::InvalidSettings { .. })),
            "{tag}: got {result:?}"
        );
        let hash = hash_of(content.as_bytes());
        assert_eq!(store.trace_artifact(&proj, &hash).unwrap(), None, "{tag}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn lineage_at_exact_max_depth_succeeds_and_beyond_fails() {
    let root = temp_root("lineage-depth");
    let store = open_pair(&root);
    let proj = project("proj-a");

    // Build a chain of `edges + 1` nodes: node i has node i-1 upstream.
    async fn build_chain(
        store: &ArtifactProvenanceStore,
        proj: &ProjectId,
        edges: usize,
        tag: &str,
    ) -> ContentHash {
        let mut upstream: Vec<ContentHash> = Vec::new();
        let mut last_hash = None;
        for i in 0..=edges {
            let content = format!("{tag} node {i} payload");
            let record = store
                .publish_with_provenance(publish_req(
                    content.as_bytes(),
                    proj,
                    "run-1",
                    "stage",
                    &format!("attempt-{tag}-{i}"),
                    upstream,
                    vec![],
                    r#"{"model":"m1"}"#,
                ))
                .await
                .unwrap();
            upstream = vec![record.artifact_hash.clone()];
            last_hash = Some(record.artifact_hash);
        }
        last_hash.unwrap()
    }

    // Exactly MAX_LINEAGE_DEPTH edges, terminal node at that depth.
    let root32 = build_chain(&store, &proj, MAX_LINEAGE_DEPTH, "exact").await;
    let lineage = store.trace_lineage(&proj, &root32).unwrap();
    assert_eq!(lineage.records.len(), MAX_LINEAGE_DEPTH + 1);
    assert_eq!(lineage.upstream.len(), MAX_LINEAGE_DEPTH);

    // One edge beyond the maximum depth must fail.
    let root33 = build_chain(&store, &proj, MAX_LINEAGE_DEPTH + 1, "over").await;
    let result = store.trace_lineage(&proj, &root33);
    assert!(
        matches!(result, Err(ArtifactProvenanceError::StorageFailed { .. })),
        "33-edge chain must fail, got {:#?}",
        result.as_ref().map(|l| l.records.len())
    );
    let _ = std::fs::remove_dir_all(&root);
}
