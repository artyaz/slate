//! SLA-72 acceptance tests: editing one background invalidates only
//! its dependent shots and the composite; a shared-asset update
//! respects pinned revisions until a pin is explicitly advanced;
//! cycles, unknown parents and cross-project access fail closed.

use slate_domain::{ContentHash, ProjectId, Revision, RunId, ShortId};
use slate_storage::invalidation::{
    ArtifactKind, DependencyNode, DependencyNodeId, InputChange, InvalidationError,
    InvalidationGraph, PinnedAssetRef, UnpinPolicy,
};
use slate_storage::project_directory::{AssetSource, DirectoryAssetKind, UsagePermissions};
use slate_storage::run_manifest::SharedAssetRequest;
use slate_storage::{sha256_hex, DirectoryEntry, ProjectDirectoryStore, RunManifestStore};
use std::collections::BTreeSet;
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slate-selective-invalidation-{tag}-{}-{}",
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
fn nid(id: &str) -> DependencyNodeId {
    DependencyNodeId::new(id)
}

fn node(
    id: &str,
    proj: &ProjectId,
    kind: ArtifactKind,
    hash_seed: &str,
    deps: &[&str],
) -> DependencyNode {
    DependencyNode::new(id, proj.clone(), kind, hash_of(hash_seed))
        .with_dependencies(deps.iter().map(|dep| nid(dep)))
}

fn ids_in_order(graph_preview: &slate_storage::InvalidationPreview) -> Vec<String> {
    graph_preview
        .affected_ids_in_order()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn set_of(ids: &[&str]) -> BTreeSet<DependencyNodeId> {
    ids.iter().map(|id| nid(id)).collect()
}

/// Realistic short graph from the SLA-72 acceptance scenario.
fn short_graph(proj: &ProjectId) -> InvalidationGraph {
    // Deliberately unordered: from_nodes must sort out the DAG.
    InvalidationGraph::from_nodes(vec![
        node(
            "composite:final",
            proj,
            ArtifactKind::Composite,
            "composite-v1",
            &[
                "shot:01",
                "shot:02",
                "shot:03",
                "visual:title-card",
                "audio:mix",
            ],
        ),
        node(
            "shot:02",
            proj,
            ArtifactKind::Shot,
            "shot02-v1",
            &["bg:courtyard"],
        ),
        node(
            "bg:rooftop",
            proj,
            ArtifactKind::LocalInput,
            "bg-rooftop-v1",
            &[],
        ),
        node(
            "audio:mix",
            proj,
            ArtifactKind::AudioMix,
            "audio-mix-v1",
            &["narration:track"],
        ),
        node(
            "shot:01",
            proj,
            ArtifactKind::Shot,
            "shot01-v1",
            &["bg:courtyard"],
        ),
        node(
            "visual:title-card",
            proj,
            ArtifactKind::Visual,
            "title-card-v1",
            &[],
        ),
        node(
            "narration:track",
            proj,
            ArtifactKind::Narration,
            "narration-v1",
            &["script:narration"],
        ),
        node(
            "bg:courtyard",
            proj,
            ArtifactKind::LocalInput,
            "bg-courtyard-v1",
            &[],
        ),
        node(
            "shot:03",
            proj,
            ArtifactKind::Shot,
            "shot03-v1",
            &["bg:rooftop"],
        ),
        node(
            "script:narration",
            proj,
            ArtifactKind::Script,
            "script-v1",
            &[],
        ),
    ])
    .unwrap()
}

#[test]
fn background_edit_invalidates_only_dependent_shots_and_composite() {
    let proj = project("project-a");
    let mut graph = short_graph(&proj);

    let preview = graph
        .preview_invalidation(
            &proj,
            &[InputChange::local_input_updated(
                "bg:courtyard",
                hash_of("bg-courtyard-v2"),
            )],
        )
        .unwrap();

    assert_eq!(
        ids_in_order(&preview),
        vec!["bg:courtyard", "shot:01", "shot:02", "composite:final"]
    );
    assert_eq!(
        preview.affected_nodes(),
        &set_of(&["bg:courtyard", "shot:01", "shot:02", "composite:final"])
    );
    for unaffected in [
        "bg:rooftop",
        "shot:03",
        "visual:title-card",
        "script:narration",
        "narration:track",
        "audio:mix",
    ] {
        assert!(
            preview.unaffected_nodes().contains(&nid(unaffected)),
            "{unaffected} must be unaffected"
        );
    }
    assert!(preview.skipped_due_to_pinned_revision().is_empty());
    let composite_step = preview
        .affected_in_order()
        .iter()
        .find(|step| step.node_id == nid("composite:final"))
        .unwrap();
    assert!(composite_step.caused_by.contains(&nid("bg:courtyard")));

    // Preview is pure: nothing has mutated yet.
    for id in graph.node_ids(&proj) {
        assert_eq!(graph.current_version(&proj, &id).unwrap(), 1, "{id}");
    }
    assert_eq!(
        graph
            .get_node(&proj, &nid("bg:courtyard"))
            .unwrap()
            .content_hash,
        hash_of("bg-courtyard-v1")
    );

    let applied = graph.apply_rebuilds(&preview).unwrap();
    assert_eq!(applied.len(), 4);
    assert_eq!(applied[0].node_id, nid("bg:courtyard"));
    assert_eq!(applied[0].content_hash, hash_of("bg-courtyard-v2"));

    for rebuilt in ["bg:courtyard", "shot:01", "shot:02", "composite:final"] {
        assert_eq!(
            graph.current_version(&proj, &nid(rebuilt)).unwrap(),
            2,
            "{rebuilt} must advance to version 2"
        );
    }
    for kept in [
        "bg:rooftop",
        "shot:03",
        "visual:title-card",
        "script:narration",
        "narration:track",
        "audio:mix",
    ] {
        assert_eq!(
            graph.current_version(&proj, &nid(kept)).unwrap(),
            1,
            "{kept} must stay at version 1"
        );
    }

    // Previous versions are retained intact and readable.
    for (id, seed) in [
        ("bg:courtyard", "bg-courtyard-v1"),
        ("shot:01", "shot01-v1"),
        ("shot:02", "shot02-v1"),
        ("composite:final", "composite-v1"),
    ] {
        let v1 = graph.get_version(&proj, &nid(id), 1).unwrap();
        assert_eq!(v1.version, 1);
        assert_eq!(v1.content_hash, hash_of(seed), "{id} v1 hash retained");
        let versions = graph.list_versions(&proj, &nid(id)).unwrap();
        assert_eq!(versions.len(), 2, "{id} must retain both versions");
        assert_eq!(versions[0].version, 1);
        assert_eq!(versions[1].version, 2);
        assert_ne!(versions[1].content_hash, versions[0].content_hash);
    }
    assert_eq!(
        graph.list_versions(&proj, &nid("shot:03")).unwrap().len(),
        1
    );
    // The rebuilt shot records the new parent version it was built on.
    let shot_v2 = graph.get_version(&proj, &nid("shot:01"), 2).unwrap();
    assert_eq!(
        shot_v2.dependency_versions.get(&nid("bg:courtyard")),
        Some(&2)
    );

    // Re-applying the same preview is stale and writes nothing.
    let err = graph.apply_rebuilds(&preview).unwrap_err();
    assert!(
        matches!(err, InvalidationError::StalePreview { .. }),
        "{err:?}"
    );
    assert_eq!(graph.current_version(&proj, &nid("shot:01")).unwrap(), 2);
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
        content_hash: hash_of(hash_seed),
        created_at_ms: 1_700_000_000_000,
    }
}

#[test]
fn shared_asset_update_respects_pinned_revision_until_pin_advances() {
    let dir = temp_dir("pinned");
    let proj = project("project-a");
    let short1 = short("short-1");
    let run1 = run("run-1");
    let run2 = run("run-2");
    let hero_v1 = hash_of("char-hero-v1");
    let hero_v2 = hash_of("char-hero-v2");

    let directory = ProjectDirectoryStore::open(dir.join("directory.sqlite")).unwrap();
    let manifests = RunManifestStore::open(dir.join("manifests.sqlite")).unwrap();
    directory
        .register(&directory_entry(
            &proj,
            "char:hero",
            DirectoryAssetKind::Character,
            1,
            "char-hero-v1",
        ))
        .unwrap();

    // run-1 pins char:hero at revision 1.
    let manifest1 = manifests
        .pin_run_manifest(
            &directory,
            &proj,
            &short1,
            &run1,
            &[SharedAssetRequest::pinned("char:hero", Revision::new(1))],
            &[],
            &[],
        )
        .unwrap();
    assert_eq!(manifest1.shared_entries.len(), 1);
    assert_eq!(manifest1.shared_entries[0].revision, Revision::new(1));
    assert_eq!(manifest1.shared_entries[0].content_hash, hero_v1);

    // char:hero revision 2 is published in the shared directory.
    directory
        .register(&directory_entry(
            &proj,
            "char:hero",
            DirectoryAssetKind::Character,
            2,
            "char-hero-v2",
        ))
        .unwrap();

    // A new run pins revision 2; run-1's manifest is untouched.
    let manifest2 = manifests
        .pin_run_manifest(
            &directory,
            &proj,
            &short1,
            &run2,
            &[SharedAssetRequest::pinned("char:hero", Revision::new(2))],
            &[],
            &[],
        )
        .unwrap();
    assert_eq!(manifest2.shared_entries[0].revision, Revision::new(2));
    let still_pinned = manifests.load_run_manifest(&proj, &run1).unwrap();
    assert_eq!(still_pinned.shared_entries[0].revision, Revision::new(1));

    // Build run-1's graph directly from its manifest + directory pins.
    let downstream = |proj: &ProjectId| {
        vec![
            node(
                "shot:hero",
                proj,
                ArtifactKind::Shot,
                "shot-hero-v1",
                &["char:hero"],
            ),
            node(
                "script:narration",
                proj,
                ArtifactKind::Script,
                "script-v1",
                &[],
            ),
            node(
                "narration:track",
                proj,
                ArtifactKind::Narration,
                "narration-v1",
                &["script:narration"],
            ),
            node(
                "audio:mix",
                proj,
                ArtifactKind::AudioMix,
                "audio-mix-v1",
                &["narration:track"],
            ),
            node(
                "composite:final",
                proj,
                ArtifactKind::Composite,
                "composite-v1",
                &["shot:hero", "audio:mix"],
            ),
        ]
    };
    let mut graph =
        InvalidationGraph::build_from_run_manifest(&manifest1, downstream(&proj)).unwrap();
    graph.verify_against_manifest(&manifest1).unwrap();
    graph.verify_against_directory(&directory, &proj).unwrap();
    // The run-2 branch graph resolves rev 2 from the same stores.
    let graph2 = InvalidationGraph::build_from_run_manifest(&manifest2, downstream(&proj)).unwrap();
    let hero_node2 = graph2.get_node(&proj, &nid("char:hero")).unwrap();
    assert_eq!(
        hero_node2.pinned_directory_asset.unwrap().revision,
        Revision::new(2)
    );

    // Directory rev 2 alone invalidates ZERO nodes pinned to rev 1.
    let preview = graph
        .preview_invalidation(
            &proj,
            &[InputChange::SharedAssetUpdated {
                asset_id: "char:hero".to_string(),
                new_revision: Revision::new(2),
                new_content_hash: hero_v2.clone(),
                unpin_policy: UnpinPolicy::RespectPinned,
            }],
        )
        .unwrap();
    assert!(preview.affected_in_order().is_empty());
    assert!(preview.affected_nodes().is_empty());
    assert_eq!(preview.unaffected_nodes().len(), 6);
    assert_eq!(preview.skipped_due_to_pinned_revision().len(), 1);
    let skip = &preview.skipped_due_to_pinned_revision()[0];
    assert_eq!(skip.node_id, nid("char:hero"));
    assert_eq!(skip.asset_id, "char:hero");
    assert_eq!(skip.pinned_revision, Revision::new(1));
    assert_eq!(skip.available_revision, Revision::new(2));
    assert_eq!(skip.pinned_content_hash, hero_v1);
    assert!(skip.reason.contains("char:hero@1"), "{}", skip.reason);
    // Still pure.
    assert_eq!(graph.current_version(&proj, &nid("char:hero")).unwrap(), 1);

    // Explicitly advancing the pin invalidates only its dependents.
    let (preview2, applied) = graph
        .schedule_and_record_rebuild(
            &proj,
            &[InputChange::pin_advanced(
                "char:hero",
                "char:hero",
                Revision::new(1),
                Revision::new(2),
                hero_v2.clone(),
            )],
        )
        .unwrap();
    assert_eq!(
        ids_in_order(&preview2),
        vec!["char:hero", "shot:hero", "composite:final"]
    );
    assert_eq!(applied.len(), 3);
    for unaffected in ["script:narration", "narration:track", "audio:mix"] {
        assert!(preview2.unaffected_nodes().contains(&nid(unaffected)));
        assert_eq!(graph.current_version(&proj, &nid(unaffected)).unwrap(), 1);
    }
    let hero_v2_node = graph.get_node(&proj, &nid("char:hero")).unwrap();
    assert_eq!(hero_v2_node.version, 2);
    assert_eq!(hero_v2_node.content_hash, hero_v2);
    assert_eq!(
        hero_v2_node.pinned_directory_asset.unwrap().revision,
        Revision::new(2)
    );
    // The rev-1 version remains readable with its original pin.
    let hero_v1_node = graph.get_version(&proj, &nid("char:hero"), 1).unwrap();
    assert_eq!(hero_v1_node.content_hash, hero_v1);
    assert_eq!(
        hero_v1_node.pinned_directory_asset.unwrap().revision,
        Revision::new(1)
    );
    assert_eq!(graph.current_version(&proj, &nid("shot:hero")).unwrap(), 2);
    assert_eq!(
        graph
            .current_version(&proj, &nid("composite:final"))
            .unwrap(),
        2
    );
}

#[test]
fn rejects_self_loop_and_multihop_cycles() {
    let proj = project("project-a");

    // Direct self-dependency on insertion.
    let mut graph = InvalidationGraph::new();
    let err = graph
        .add_node(
            DependencyNode::new("node:a", proj.clone(), ArtifactKind::Shot, hash_of("a"))
                .depends_on("node:a"),
        )
        .unwrap_err();
    assert!(
        matches!(err, InvalidationError::SelfDependency { .. }),
        "{err:?}"
    );

    // Multi-hop cycle A -> B -> C -> A through add_dependency. The
    // chain is built at construction (from_nodes); add_dependency is
    // then only attempted on node:c, which has no downstream
    // dependents, so the cycle check is what rejects it.
    let mut graph = InvalidationGraph::from_nodes(vec![
        node("node:a", &proj, ArtifactKind::Shot, "a", &["node:b"]),
        node("node:b", &proj, ArtifactKind::Shot, "b", &["node:c"]),
        node("node:c", &proj, ArtifactKind::Shot, "c", &[]),
    ])
    .unwrap();
    let err = graph
        .add_dependency(&proj, &nid("node:c"), &nid("node:a"))
        .unwrap_err();
    assert!(matches!(err, InvalidationError::Cycle { .. }), "{err:?}");
    // Self-loop through add_dependency too.
    let err = graph
        .add_dependency(&proj, &nid("node:a"), &nid("node:a"))
        .unwrap_err();
    assert!(
        matches!(err, InvalidationError::SelfDependency { .. }),
        "{err:?}"
    );

    // Multi-hop cycle inside a from_nodes batch.
    let err = InvalidationGraph::from_nodes(vec![
        node("x", &proj, ArtifactKind::Shot, "x-v1", &["y"]),
        node("y", &proj, ArtifactKind::Shot, "y-v1", &["z"]),
        node("z", &proj, ArtifactKind::Shot, "z-v1", &["x"]),
    ])
    .unwrap_err();
    assert!(matches!(err, InvalidationError::Cycle { .. }), "{err:?}");
}

#[test]
fn rejects_unknown_parents_and_duplicate_nodes() {
    let proj = project("project-a");
    let mut graph = InvalidationGraph::new();

    let err = graph
        .add_node(node(
            "shot:01",
            &proj,
            ArtifactKind::Shot,
            "s1",
            &["bg:missing"],
        ))
        .unwrap_err();
    assert!(
        matches!(err, InvalidationError::UnknownDependency { .. }),
        "{err:?}"
    );

    let err = InvalidationGraph::from_nodes(vec![node(
        "shot:01",
        &proj,
        ArtifactKind::Shot,
        "s1",
        &["bg:missing"],
    )])
    .unwrap_err();
    assert!(
        matches!(err, InvalidationError::UnknownDependency { .. }),
        "{err:?}"
    );

    graph
        .add_node(node("bg:x", &proj, ArtifactKind::LocalInput, "bg", &[]))
        .unwrap();
    let err = graph
        .add_node(node("bg:x", &proj, ArtifactKind::LocalInput, "bg", &[]))
        .unwrap_err();
    assert!(matches!(err, InvalidationError::Conflict { .. }), "{err:?}");

    let err = graph
        .add_dependency(&proj, &nid("bg:x"), &nid("nope"))
        .unwrap_err();
    assert!(
        matches!(err, InvalidationError::UnknownDependency { .. }),
        "{err:?}"
    );
}

#[test]
fn cross_project_queries_fail_closed_and_never_leak() {
    let proj_a = project("project-a");
    let proj_b = project("project-b");
    // Same node id in both projects: rebuilds must stay isolated.
    let mut graph = InvalidationGraph::from_nodes(vec![
        node("bg:x", &proj_a, ArtifactKind::LocalInput, "bg-a-v1", &[]),
        node(
            "shot:01",
            &proj_a,
            ArtifactKind::Shot,
            "shot-a-v1",
            &["bg:x"],
        ),
        node("bg:x", &proj_b, ArtifactKind::LocalInput, "bg-b-v1", &[]),
        node(
            "shot:01",
            &proj_b,
            ArtifactKind::Shot,
            "shot-b-v1",
            &["bg:x"],
        ),
    ])
    .unwrap();

    // Project B cannot see project A's nodes by querying under B for
    // an A-only id — and cannot invalidate A's graph from B.
    let err = graph.get_node(&proj_b, &nid("shot:only-in-a")).unwrap_err();
    assert!(matches!(err, InvalidationError::NotFound { .. }), "{err:?}");
    let err = graph
        .preview_invalidation(
            &proj_b,
            &[InputChange::local_input_updated(
                "shot:only-in-a",
                hash_of("x"),
            )],
        )
        .unwrap_err();
    assert!(matches!(err, InvalidationError::NotFound { .. }), "{err:?}");
    let err = graph
        .get_version(&proj_b, &nid("shot:only-in-a"), 1)
        .unwrap_err();
    assert!(matches!(err, InvalidationError::NotFound { .. }), "{err:?}");

    // Editing A's background rebuilds only A's graph.
    graph
        .schedule_and_record_rebuild(
            &proj_a,
            &[InputChange::local_input_updated("bg:x", hash_of("bg-a-v2"))],
        )
        .unwrap();
    assert_eq!(graph.current_version(&proj_a, &nid("bg:x")).unwrap(), 2);
    assert_eq!(graph.current_version(&proj_b, &nid("bg:x")).unwrap(), 1);
    assert_eq!(
        graph.get_node(&proj_b, &nid("bg:x")).unwrap().content_hash,
        hash_of("bg-b-v1")
    );
    assert_eq!(graph.current_version(&proj_b, &nid("shot:01")).unwrap(), 1);
}

#[test]
fn no_op_edit_preview_is_empty() {
    let proj = project("project-a");
    let graph = short_graph(&proj);

    // Identical hash: zero affected nodes, everything unaffected.
    let preview = graph
        .preview_invalidation(
            &proj,
            &[InputChange::local_input_updated(
                "bg:courtyard",
                hash_of("bg-courtyard-v1"),
            )],
        )
        .unwrap();
    assert!(preview.affected_in_order().is_empty());
    assert_eq!(preview.unaffected_nodes().len(), 10);

    // Empty change list is also a no-op preview.
    let preview = graph.preview_invalidation(&proj, &[]).unwrap();
    assert!(preview.is_empty());
}

fn pinned_graph(proj: &ProjectId) -> InvalidationGraph {
    InvalidationGraph::from_nodes(vec![
        DependencyNode::new(
            "char:hero",
            proj.clone(),
            ArtifactKind::SharedAsset,
            hash_of("char-hero-v1"),
        )
        .with_pinned_asset(PinnedAssetRef::new(
            "char:hero",
            Revision::new(1),
            hash_of("char-hero-v1"),
        )),
        node(
            "shot:hero",
            proj,
            ArtifactKind::Shot,
            "shot-hero-v1",
            &["char:hero"],
        ),
    ])
    .unwrap()
}

#[test]
fn local_input_updated_on_shared_pinned_node_is_rejected() {
    let proj = project("project-a");
    let graph = pinned_graph(&proj);

    // Kind SharedAsset + pinned: a local hash change would desync the
    // node from its exact pinned directory revision.
    let err = graph
        .preview_invalidation(
            &proj,
            &[InputChange::local_input_updated(
                "char:hero",
                hash_of("char-hero-forged"),
            )],
        )
        .unwrap_err();
    assert!(
        matches!(err, InvalidationError::InvalidInput { .. }),
        "{err:?}"
    );
    assert!(err.to_string().contains("PinAdvanced"), "{err}");

    // Any node carrying a pin is rejected too, whatever its kind.
    let graph2 = InvalidationGraph::from_nodes(vec![DependencyNode::new(
        "bg:pinned-local",
        proj.clone(),
        ArtifactKind::LocalInput,
        hash_of("bg-pinned-v1"),
    )
    .with_pinned_asset(PinnedAssetRef::new(
        "char:hero",
        Revision::new(1),
        hash_of("char-hero-v1"),
    ))])
    .unwrap();
    let err = graph2
        .preview_invalidation(
            &proj,
            &[InputChange::local_input_updated(
                "bg:pinned-local",
                hash_of("bg-pinned-forged"),
            )],
        )
        .unwrap_err();
    assert!(
        matches!(err, InvalidationError::InvalidInput { .. }),
        "{err:?}"
    );
    assert_eq!(
        graph2
            .current_version(&proj, &nid("bg:pinned-local"))
            .unwrap(),
        1
    );
}

#[test]
fn shared_asset_updated_same_revision_different_hash_rejected_under_advance_all_pins() {
    let proj = project("project-a");
    let graph = pinned_graph(&proj);

    // Immutable revision 1 already pinned with a different hash: no
    // policy, including AdvanceAllPins, may accept conflicting content.
    for policy in [UnpinPolicy::AdvanceAllPins, UnpinPolicy::RespectPinned] {
        let err = graph
            .preview_invalidation(
                &proj,
                &[InputChange::SharedAssetUpdated {
                    asset_id: "char:hero".to_string(),
                    new_revision: Revision::new(1),
                    new_content_hash: hash_of("char-hero-conflicting"),
                    unpin_policy: policy,
                }],
            )
            .unwrap_err();
        assert!(
            matches!(err, InvalidationError::Conflict { .. }),
            "{policy:?} {err:?}"
        );
    }
    assert_eq!(graph.current_version(&proj, &nid("char:hero")).unwrap(), 1);
}

#[test]
fn stale_preview_after_graph_mutation_is_rejected() {
    let proj = project("project-a");
    let mut graph = short_graph(&proj);

    let preview = graph
        .preview_invalidation(
            &proj,
            &[InputChange::local_input_updated(
                "bg:courtyard",
                hash_of("bg-courtyard-v2"),
            )],
        )
        .unwrap();

    // Mutating the graph after previewing makes the preview stale:
    // apply re-derives it from its stored changes and fails closed.
    graph
        .add_node(node(
            "visual:extra",
            &proj,
            ArtifactKind::Visual,
            "extra-v1",
            &[],
        ))
        .unwrap();
    let err = graph.apply_rebuilds(&preview).unwrap_err();
    assert!(
        matches!(err, InvalidationError::StalePreview { .. }),
        "{err:?}"
    );
    for id in graph.node_ids(&proj) {
        assert_eq!(graph.current_version(&proj, &id).unwrap(), 1, "{id}");
    }
}

#[test]
fn add_dependency_on_node_with_downstream_dependents_is_rejected() {
    let proj = project("project-a");
    let mut graph = InvalidationGraph::from_nodes(vec![
        node("bg:a", &proj, ArtifactKind::LocalInput, "a-v1", &[]),
        node("bg:b", &proj, ArtifactKind::LocalInput, "b-v1", &[]),
        node("shot:01", &proj, ArtifactKind::Shot, "s1-v1", &["bg:a"]),
        node(
            "composite:final",
            &proj,
            ArtifactKind::Composite,
            "c-v1",
            &["shot:01"],
        ),
    ])
    .unwrap();

    // bg:a already has downstream dependents (shot:01, and transitively
    // composite:final): mutating its dependencies would leave their
    // dependency_versions stale, so insertion is rejected.
    let err = graph
        .add_dependency(&proj, &nid("bg:a"), &nid("bg:b"))
        .unwrap_err();
    assert!(matches!(err, InvalidationError::Conflict { .. }), "{err:?}");
    assert!(err.to_string().contains("downstream dependents"), "{err}");
    let bg_a = graph.get_node(&proj, &nid("bg:a")).unwrap();
    assert_eq!(bg_a.version, 1);
    assert!(bg_a.dependencies.is_empty());

    // A leaf with no downstream dependents still accepts a new edge.
    graph
        .add_node(node("bg:c", &proj, ArtifactKind::LocalInput, "c-v1", &[]))
        .unwrap();
    let updated = graph
        .add_dependency(&proj, &nid("bg:b"), &nid("bg:c"))
        .unwrap();
    assert!(updated.dependencies.contains(&nid("bg:c")));
}
