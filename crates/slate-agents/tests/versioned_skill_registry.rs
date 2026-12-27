//! SLA-70: versioned project skill registry — built-in loading, project
//! overrides, snapshot pinning, rollback history, cross-project isolation.

use slate_agents::{
    canonical_skill_content_hash, canonicalize_skill_package, load_package_file, load_package_str,
    RevisionKind, VersionedSkillRegistry, VersionedSkillRegistryError,
};
use slate_domain::{ContentHash, PinnedSkillRef, ProjectId};
use slate_ports::SkillRegistry;
use std::path::PathBuf;

const CREATIVE: &str = "slate.creative-director";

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

fn creative_director_raw() -> String {
    std::fs::read_to_string(skills_dir().join("creative-director/skill.json"))
        .expect("built-in creative-director skill.json exists")
}

/// A valid override of the built-in creative-director package: new version
/// plus a marker sentence in the instructions.
fn override_raw(version: &str, marker: &str) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(&creative_director_raw()).expect("built-in package parses");
    value["version"] = serde_json::json!(version);
    let instructions = format!("{marker} Translate the premise into one visible cause and effect.");
    value["instructions"] = serde_json::json!(instructions);
    serde_json::to_string(&value).expect("value serializes")
}

fn mutated_raw(mutate: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(&override_raw("1.3.0", "BROKEN CANDIDATE.")).expect("parses");
    mutate(&mut value);
    serde_json::to_string(&value).expect("serializes")
}

#[test]
fn loads_all_real_builtin_packages_with_deterministic_hashes() {
    let registry = registry_with_builtins();
    let mut ids = registry.builtin_skill_ids();
    ids.sort();
    assert_eq!(
        ids,
        [
            "slate.camera-operator",
            "slate.cast-designer",
            "slate.character-designer",
            "slate.choreographer",
            "slate.chunk-scriptwriter",
            "slate.creative-director",
            "slate.environment-designer",
            "slate.facial-acting",
            "slate.papercraft-model",
            "slate.pitch-critic",
            "slate.prop-director",
            "slate.terrain-designer",
            "slate.writer-experimental",
            "slate.writer-narrative",
            "slate.writer-visual",
        ]
    );
    let proj = project("proj-a");
    for skill_id in &ids {
        let package = registry
            .resolve_active(&proj, skill_id)
            .unwrap_or_else(|e| panic!("{skill_id} must resolve for a fresh project: {e}"));
        assert_eq!(&package.pinned_ref.skill_id, skill_id);
        assert_eq!(package.contract, 1);
        assert_eq!(
            canonical_skill_content_hash(&package),
            package.pinned_ref.content_hash,
            "{skill_id} pin hash must be the canonical content hash"
        );
        assert_eq!(package.pinned_ref.content_hash.as_str().len(), 64);
    }
    // Deterministic: reloading the same file yields the identical pin.
    let file = skills_dir().join("creative-director/skill.json");
    let first = load_package_file(&file).expect("loads");
    let second = load_package_file(&file).expect("loads again");
    assert_eq!(first.pinned_ref, second.pinned_ref);
    assert_eq!(first, second);
    // The Contract v1 reference fixture (with compatibility bounds) loads too.
    let reference =
        load_package_file(&skills_dir().join("contract/fixtures/valid/creative-director.v1.json"))
            .expect("reference fixture is a valid Contract 1 package");
    assert_eq!(reference.pinned_ref.skill_id, CREATIVE);
    assert_eq!(reference.contract, 1);
}

#[test]
fn builtin_dir_with_one_broken_package_loads_nothing() {
    let dir = std::env::temp_dir().join(format!("slate-sla70-broken-{}", std::process::id()));
    let sub = dir.join("broken");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("skill.json"), "{not json").unwrap();
    let registry = VersionedSkillRegistry::new();
    let err = registry.load_builtin_dir(&dir).unwrap_err();
    assert!(
        matches!(err, VersionedSkillRegistryError::InvalidPackage { .. }),
        "got {err:?}"
    );
    assert!(registry.builtin_skill_ids().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn contract_fixtures_reject_with_expected_error_kinds() {
    let invalid = skills_dir().join("contract/fixtures/invalid");
    let contract =
        load_package_file(&invalid.join("incompatible-contract-version.json")).unwrap_err();
    assert!(
        matches!(
            contract,
            VersionedSkillRegistryError::IncompatibleContract { found: 99, .. }
        ),
        "got {contract:?}"
    );
    let capability = load_package_file(&invalid.join("unsupported-capability.json")).unwrap_err();
    assert!(
        matches!(&capability, VersionedSkillRegistryError::CapabilityDenied { capability } if capability == "publish"),
        "got {capability:?}"
    );
    let missing = load_package_file(&invalid.join("missing-evaluations.json")).unwrap_err();
    assert!(
        matches!(missing, VersionedSkillRegistryError::InvalidPackage { .. }),
        "got {missing:?}"
    );
    let descriptor = load_package_file(&invalid.join("invalid-schema-fps.json")).unwrap_err();
    assert!(
        matches!(
            descriptor,
            VersionedSkillRegistryError::InvalidPackage { .. }
        ),
        "got {descriptor:?}"
    );
}

#[test]
fn two_projects_use_different_revisions_of_one_skill_without_leakage() {
    let registry = registry_with_builtins();
    let proj_a = project("proj-a");
    let proj_b = project("proj-b");
    let proj_c = project("proj-c");

    let pin_a = registry
        .register_project_override(&proj_a, &override_raw("1.1.0", "PROJECT A DIRECTION."))
        .expect("A override valid");
    let pin_b = registry
        .register_project_override(&proj_b, &override_raw("1.2.0", "PROJECT B DIRECTION."))
        .expect("B override valid");
    assert_ne!(pin_a, pin_b);
    assert_eq!(pin_a.version, "1.1.0");
    assert_eq!(pin_b.version, "1.2.0");

    // Each project resolves its own revision simultaneously.
    let resolved_a = registry.resolve_active(&proj_a, CREATIVE).unwrap();
    let resolved_b = registry.resolve_active(&proj_b, CREATIVE).unwrap();
    assert!(resolved_a.instructions.starts_with("PROJECT A DIRECTION."));
    assert!(resolved_b.instructions.starts_with("PROJECT B DIRECTION."));
    assert_eq!(registry.active_ref(&proj_a, CREATIVE).unwrap(), pin_a);
    assert_eq!(registry.active_ref(&proj_b, CREATIVE).unwrap(), pin_b);

    // A fresh project still sees the built-in baseline, untouched.
    let builtin = registry.resolve_active(&proj_c, CREATIVE).unwrap();
    assert_eq!(builtin.pinned_ref.version, "1.0.0");
    assert!(!builtin.instructions.starts_with("PROJECT"));

    // Cross-project isolation: B cannot resolve or roll back to A's pin,
    // and A cannot resolve B's pin through the project-scoped path.
    assert!(matches!(
        registry.resolve_for_project(&proj_b, &pin_a),
        Err(VersionedSkillRegistryError::PinNotInProjectHistory { .. })
    ));
    assert!(matches!(
        registry.resolve_for_project(&proj_a, &pin_b),
        Err(VersionedSkillRegistryError::PinNotInProjectHistory { .. })
    ));
    assert!(matches!(
        registry.rollback_project_skill(&proj_b, CREATIVE, &pin_a),
        Err(VersionedSkillRegistryError::PinNotInProjectHistory { .. })
    ));
    assert_eq!(registry.active_ref(&proj_a, CREATIVE).unwrap(), pin_a);
    assert_eq!(registry.active_ref(&proj_b, CREATIVE).unwrap(), pin_b);

    // A project-only skill never appears in another project's snapshot.
    let custom = mutated_raw(|v| {
        v["id"] = serde_json::json!("slate.project-only");
        v["version"] = serde_json::json!("0.1.0");
    });
    let custom_pin = registry
        .register_project_override(&proj_a, &custom)
        .unwrap();
    assert_eq!(custom_pin.skill_id, "slate.project-only");
    let snapshot_a = registry.snapshot_for_run(&proj_a).unwrap();
    let snapshot_b = registry.snapshot_for_run(&proj_b).unwrap();
    assert!(snapshot_a.resolve("slate.project-only").is_ok());
    assert!(matches!(
        snapshot_b.resolve("slate.project-only"),
        Err(VersionedSkillRegistryError::SkillNotFound { .. })
    ));
    assert!(matches!(
        registry.active_ref(&proj_b, "slate.project-only"),
        Err(VersionedSkillRegistryError::SkillNotFound { .. })
    ));
}

#[test]
fn broken_overrides_are_rejected_and_leave_working_pin_intact() {
    let registry = registry_with_builtins();
    let proj_a = project("proj-a");
    let proj_b = project("proj-b");
    let working = registry
        .register_project_override(&proj_a, &override_raw("1.1.0", "WORKING DIRECTION."))
        .expect("working override valid");
    let history_before = registry.history(&proj_a, CREATIVE).unwrap();

    // Duplicate JSON keys (serde_json alone would silently keep the last).
    let valid_raw = override_raw("1.3.0", "BROKEN CANDIDATE.");
    let duplicate_raw = format!("{{\"version\":\"1.3.0\",{}", &valid_raw[1..]);
    // A hash mismatch: correct shape, wrong supplied content_hash.
    let hash_raw = mutated_raw(|v| {
        v["content_hash"] = serde_json::json!("0".repeat(64));
    });

    let cases: Vec<(&str, String)> = vec![
        ("malformed JSON", "{not json".to_string()),
        ("duplicate keys", duplicate_raw),
        (
            "unsupported publish capability",
            mutated_raw(|v| v["requires"] = serde_json::json!(["publish"])),
        ),
        (
            "unsupported arbitrary capability",
            mutated_raw(|v| v["requires"] = serde_json::json!(["shell.exec"])),
        ),
        (
            "missing required field",
            mutated_raw(|v| {
                v.as_object_mut().unwrap().remove("evaluations");
            }),
        ),
        (
            "contract v2",
            mutated_raw(|v| v["contract"] = serde_json::json!(2)),
        ),
        (
            "contract 99",
            mutated_raw(|v| v["contract"] = serde_json::json!(99)),
        ),
        (
            "malformed semver",
            mutated_raw(|v| v["version"] = serde_json::json!("1.0")),
        ),
        (
            "malformed id",
            mutated_raw(|v| v["id"] = serde_json::json!("Creative Director")),
        ),
        (
            "invalid descriptor token",
            mutated_raw(|v| v["input"]["fps"] = serde_json::json!("intish")),
        ),
        (
            "unknown top-level field",
            mutated_raw(|v| v["surprise"] = serde_json::json!(true)),
        ),
        ("hash mismatch", hash_raw),
    ];

    for (name, raw) in &cases {
        let err = registry
            .register_project_override(&proj_a, raw)
            .err()
            .unwrap_or_else(|| panic!("case {name} must be rejected"));
        assert_eq!(
            registry.active_ref(&proj_a, CREATIVE).unwrap(),
            working,
            "case {name}: active pin must survive a rejected override (error: {err:?})"
        );
        let resolved = registry.resolve_active(&proj_a, CREATIVE).unwrap();
        assert!(
            resolved.instructions.starts_with("WORKING DIRECTION."),
            "case {name}"
        );
        assert_eq!(
            registry.history(&proj_a, CREATIVE).unwrap(),
            history_before,
            "case {name}: rejected candidates append no history"
        );
    }

    // Typed-package path: tampered content under a stale pin hash.
    let mut tampered = load_package_str(&override_raw("1.4.0", "TAMPERED.")).unwrap();
    tampered.instructions = "Tampered after hashing.".to_string();
    assert!(matches!(
        registry.register_project_package(&proj_a, tampered),
        Err(VersionedSkillRegistryError::HashMismatch { .. })
    ));
    assert_eq!(registry.active_ref(&proj_a, CREATIVE).unwrap(), working);

    // The other project was never touched by any of A's broken candidates.
    assert_eq!(
        registry.active_ref(&proj_b, CREATIVE).unwrap().version,
        "1.0.0"
    );
}

#[test]
fn broken_override_error_kinds_are_typed() {
    let registry = registry_with_builtins();
    let proj = project("proj-a");
    let publish = mutated_raw(|v| v["requires"] = serde_json::json!(["publish"]));
    assert!(matches!(
        registry.register_project_override(&proj, &publish),
        Err(VersionedSkillRegistryError::CapabilityDenied { capability }) if capability == "publish"
    ));
    let v2 = mutated_raw(|v| v["contract"] = serde_json::json!(2));
    assert!(matches!(
        registry.register_project_override(&proj, &v2),
        Err(VersionedSkillRegistryError::IncompatibleContract { found: 2, .. })
    ));
    let hash = mutated_raw(|v| v["content_hash"] = serde_json::json!("f".repeat(64)));
    assert!(matches!(
        registry.register_project_override(&proj, &hash),
        Err(VersionedSkillRegistryError::HashMismatch { .. })
    ));
}

#[tokio::test]
async fn active_run_snapshot_is_immune_to_overrides_failures_and_rollback() {
    let registry = registry_with_builtins();
    let proj = project("proj-a");
    let builtin_pin = registry.builtin_ref(CREATIVE).unwrap();

    // Run 1 starts on the built-in revision.
    let run1 = registry.snapshot_for_run(&proj).unwrap();
    assert_eq!(run1.pin_for(CREATIVE), Some(&builtin_pin));

    // A newer valid override becomes the project's active revision...
    let pin110 = registry
        .register_project_override(&proj, &override_raw("1.1.0", "RUN TWO DIRECTION."))
        .unwrap();
    assert_eq!(registry.active_ref(&proj, CREATIVE).unwrap(), pin110);
    // ...but run 1 still resolves the exact pinned built-in package.
    let from_run1 = registry.resolve_for_snapshot(&run1, CREATIVE).unwrap();
    assert_eq!(from_run1.pinned_ref, builtin_pin);
    assert!(!from_run1.instructions.starts_with("RUN TWO"));
    assert_eq!(
        SkillRegistry::resolve(&registry, &builtin_pin)
            .await
            .unwrap(),
        from_run1
    );

    // A broken override attempt does not move run 1 or the active pin.
    let broken = mutated_raw(|v| v["requires"] = serde_json::json!(["publish"]));
    assert!(registry.register_project_override(&proj, &broken).is_err());
    assert_eq!(
        registry
            .resolve_for_snapshot(&run1, CREATIVE)
            .unwrap()
            .pinned_ref,
        builtin_pin
    );
    assert_eq!(registry.active_ref(&proj, CREATIVE).unwrap(), pin110);

    // Run 2 snapshots v1.1.0; run 3 would snapshot v1.2.0.
    let run2 = registry.snapshot_for_run(&proj).unwrap();
    let pin120 = registry
        .register_project_override(&proj, &override_raw("1.2.0", "RUN THREE DIRECTION."))
        .unwrap();
    assert_eq!(
        registry
            .resolve_for_snapshot(&run2, CREATIVE)
            .unwrap()
            .pinned_ref,
        pin110
    );
    let run3 = registry.snapshot_for_run(&proj).unwrap();
    assert_eq!(run3.pin_for(CREATIVE), Some(&pin120));

    // Rolling the project back changes the active pointer only.
    registry
        .rollback_project_skill(&proj, CREATIVE, &pin110)
        .unwrap();
    assert_eq!(registry.active_ref(&proj, CREATIVE).unwrap(), pin110);
    assert_eq!(
        registry
            .resolve_for_snapshot(&run3, CREATIVE)
            .unwrap()
            .pinned_ref,
        pin120
    );
    assert_eq!(
        registry
            .resolve_for_snapshot(&run1, CREATIVE)
            .unwrap()
            .pinned_ref,
        builtin_pin
    );
    // Exact-pin trait resolution still returns each snapshot's package.
    assert_eq!(
        SkillRegistry::resolve(&registry, &pin120)
            .await
            .unwrap()
            .instructions,
        registry
            .resolve_for_snapshot(&run3, CREATIVE)
            .unwrap()
            .instructions
    );
    assert_eq!(run1.project_id(), &proj);
    assert_eq!(run1.len(), 15);
}

#[test]
fn rollback_history_is_retained_and_prior_pins_stay_resolvable() {
    let registry = registry_with_builtins();
    let proj = project("proj-a");
    let proj_b = project("proj-b");
    let builtin_pin = registry.builtin_ref(CREATIVE).unwrap();

    let pin110 = registry
        .register_project_override(&proj, &override_raw("1.1.0", "FIRST OVERRIDE."))
        .unwrap();
    let pin120 = registry
        .register_project_override(&proj, &override_raw("1.2.0", "SECOND OVERRIDE."))
        .unwrap();
    let other_pin = registry
        .register_project_override(&proj_b, &override_raw("9.9.9", "OTHER PROJECT."))
        .unwrap();

    // Rollback to v1.1.0, then to the built-in baseline.
    assert_eq!(
        registry
            .rollback_project_skill(&proj, CREATIVE, &pin110)
            .unwrap(),
        pin110
    );
    assert_eq!(registry.active_ref(&proj, CREATIVE).unwrap(), pin110);
    assert_eq!(
        registry
            .rollback_project_skill(&proj, CREATIVE, &builtin_pin)
            .unwrap(),
        builtin_pin
    );
    assert_eq!(registry.active_ref(&proj, CREATIVE).unwrap(), builtin_pin);

    // Full audit history retained, in order, with nothing deleted.
    let history = registry.history(&proj, CREATIVE).unwrap();
    let kinds: Vec<RevisionKind> = history.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        [
            RevisionKind::Builtin,
            RevisionKind::Override,
            RevisionKind::Override,
            RevisionKind::Rollback,
            RevisionKind::Rollback,
        ]
    );
    let refs: Vec<PinnedSkillRef> = history.iter().map(|r| r.pinned_ref.clone()).collect();
    assert_eq!(
        refs,
        [
            builtin_pin.clone(),
            pin110.clone(),
            pin120.clone(),
            pin110.clone(),
            builtin_pin.clone()
        ]
    );
    let sequences: Vec<u64> = history.iter().map(|r| r.sequence).collect();
    assert_eq!(sequences, [1, 2, 3, 4, 5]);

    // Every prior immutable revision remains resolvable by exact pin.
    for (pin, marker) in [
        (&builtin_pin, None),
        (&pin110, Some("FIRST OVERRIDE.")),
        (&pin120, Some("SECOND OVERRIDE.")),
    ] {
        let package = registry.resolve_for_project(&proj, pin).unwrap();
        assert_eq!(&package.pinned_ref, pin);
        if let Some(marker) = marker {
            assert!(package.instructions.starts_with(marker));
        }
    }

    // Rejected rollbacks: another project's pin, a fabricated pin, and a
    // pin for the wrong skill. None of them moves the active pointer.
    let fabricated = PinnedSkillRef {
        skill_id: CREATIVE.to_string(),
        version: "3.0.0".to_string(),
        content_hash: ContentHash::new("a".repeat(64)).unwrap(),
    };
    for target in [&other_pin, &fabricated] {
        assert!(matches!(
            registry.rollback_project_skill(&proj, CREATIVE, target),
            Err(VersionedSkillRegistryError::PinNotInProjectHistory { .. })
        ));
    }
    assert!(registry
        .rollback_project_skill(&proj, "slate.pitch-critic", &pin110)
        .is_err());
    assert_eq!(registry.active_ref(&proj, CREATIVE).unwrap(), builtin_pin);
    assert_eq!(registry.history(&proj, CREATIVE).unwrap().len(), 5);

    // A fresh project with no overrides sees only the baseline record.
    let fresh = registry.history(&project("proj-fresh"), CREATIVE).unwrap();
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].kind, RevisionKind::Builtin);
    assert_eq!(fresh[0].pinned_ref, builtin_pin);
}

#[tokio::test]
async fn trait_resolve_and_list_versions_cover_every_validated_revision() {
    let registry = registry_with_builtins();
    let proj = project("proj-a");
    let builtin_pin = registry.builtin_ref(CREATIVE).unwrap();
    let pin110 = registry
        .register_project_override(&proj, &override_raw("1.1.0", "LISTED OVERRIDE."))
        .unwrap();

    // The unscoped trait listing exposes built-ins only: the
    // project-private override must not leak through it. The explicit
    // project-scoped listing does include proj-a's own override.
    let versions = registry.list_versions(CREATIVE).await.unwrap();
    assert_eq!(versions, vec![builtin_pin.clone()]);
    assert!(!versions.contains(&pin110));
    let proj_b = project("proj-b");
    assert!(registry.list_for_project(&proj).unwrap().contains(&pin110));
    assert!(!registry
        .list_for_project(&proj_b)
        .unwrap()
        .contains(&pin110));
    assert_eq!(
        registry.list_versions_for_project(&proj, CREATIVE).unwrap(),
        [builtin_pin.clone(), pin110.clone()]
    );

    // Exact-pin resolution returns the pinned content, never "latest".
    let resolved = registry.resolve(&builtin_pin).await.unwrap();
    assert_eq!(resolved.pinned_ref, builtin_pin);
    assert!(!resolved.instructions.starts_with("LISTED OVERRIDE."));
    assert_eq!(registry.resolve(&pin110).await.unwrap().pinned_ref, pin110);

    // Unknown pins and skills fail closed.
    let unknown = PinnedSkillRef {
        skill_id: CREATIVE.to_string(),
        version: "8.8.8".to_string(),
        content_hash: ContentHash::new("b".repeat(64)).unwrap(),
    };
    assert!(registry.resolve(&unknown).await.is_err());
    assert!(registry
        .list_versions("slate.does-not-exist")
        .await
        .unwrap()
        .is_empty());
}

#[test]
fn typed_registration_rejects_malformed_schema_and_entries() {
    let proj = project("proj-a");

    // A well-formed typed package (straight from the raw loader) passes
    // both typed registration APIs.
    let valid = canonicalize_skill_package(
        load_package_str(&override_raw("1.5.0", "TYPED VALID.")).unwrap(),
    );
    let registry = VersionedSkillRegistry::new();
    registry
        .register_project_package(&proj, valid.clone())
        .expect("valid typed override must register");
    let registry = VersionedSkillRegistry::new();
    registry
        .register_builtin_package(valid)
        .expect("valid typed builtin must register");

    // Malformed input_schema descriptor, re-hashed so the pin hash is
    // correct: structural validation must still reject it on both APIs.
    for mutate in [
        |pkg: &mut slate_ports::SkillPackage| {
            pkg.input_schema = r#"{"fps":"intish"}"#.to_string();
        },
        |pkg: &mut slate_ports::SkillPackage| {
            pkg.output_schema = "not json".to_string();
        },
        |pkg: &mut slate_ports::SkillPackage| {
            pkg.input_schema = r#"["text"]"#.to_string();
        },
        |pkg: &mut slate_ports::SkillPackage| {
            pkg.examples = vec!["story".to_string()];
        },
        |pkg: &mut slate_ports::SkillPackage| {
            pkg.evaluations = vec![r#"{"id":"ok-id","given":"g","expect":"e"}"#.to_string()];
            pkg.evaluations.push(pkg.evaluations[0].clone());
        },
        |pkg: &mut slate_ports::SkillPackage| {
            pkg.examples.clear();
        },
    ] {
        let base = load_package_str(&override_raw("1.5.0", "TYPED BAD.")).unwrap();
        let mut bad = base;
        mutate(&mut bad);
        let bad = canonicalize_skill_package(bad);
        let registry = VersionedSkillRegistry::new();
        assert!(
            matches!(
                registry.register_project_package(&proj, bad.clone()),
                Err(VersionedSkillRegistryError::InvalidPackage { .. })
            ),
            "typed override with malformed structure must be rejected"
        );
        assert!(
            matches!(
                registry.register_builtin_package(bad),
                Err(VersionedSkillRegistryError::InvalidPackage { .. })
            ),
            "typed builtin with malformed structure must be rejected"
        );
        assert!(registry.builtin_skill_ids().is_empty());
    }
}

#[test]
fn rollback_rejects_older_unactivated_builtin_but_allows_baseline_and_prior_override() {
    let registry = registry_with_builtins();
    let proj = project("proj-a");

    // Register an older and a newer built-in revision of the creative
    // director on a fresh registry: only the newer (2.0.0) is the current
    // active baseline; 1.0.0 is an older unactivated built-in revision.
    let fresh = VersionedSkillRegistry::new();
    let older = canonicalize_skill_package(
        load_package_str(&override_raw("1.0.0", "OLD BUILTIN.")).unwrap(),
    );
    let older_pin = fresh.register_builtin_package(older).unwrap();
    let baseline = canonicalize_skill_package(
        load_package_str(&override_raw("2.0.0", "NEW BUILTIN.")).unwrap(),
    );
    let baseline_pin = fresh.register_builtin_package(baseline).unwrap();
    assert_eq!(fresh.builtin_ref(CREATIVE), Some(baseline_pin.clone()));

    let override_pin = fresh
        .register_project_override(&proj, &override_raw("2.1.0", "PROJECT OVERRIDE."))
        .unwrap();
    assert_eq!(fresh.active_ref(&proj, CREATIVE).unwrap(), override_pin);

    // Rolling back to the older non-baseline built-in is rejected and
    // leaves the active override untouched.
    assert!(
        matches!(
            fresh.rollback_project_skill(&proj, CREATIVE, &older_pin),
            Err(VersionedSkillRegistryError::PinNotInProjectHistory { .. })
        ),
        "older unactivated builtin revision must not be a rollback target"
    );
    assert_eq!(fresh.active_ref(&proj, CREATIVE).unwrap(), override_pin);
    // The project-scoped resolve path rejects it too.
    assert!(matches!(
        fresh.resolve_for_project(&proj, &older_pin),
        Err(VersionedSkillRegistryError::PinNotInProjectHistory { .. })
    ));

    // Rolling back to the current active built-in baseline succeeds...
    assert_eq!(
        fresh
            .rollback_project_skill(&proj, CREATIVE, &baseline_pin)
            .unwrap(),
        baseline_pin
    );
    assert_eq!(fresh.active_ref(&proj, CREATIVE).unwrap(), baseline_pin);

    // ...and rolling back to the prior project override also succeeds.
    assert_eq!(
        fresh
            .rollback_project_skill(&proj, CREATIVE, &override_pin)
            .unwrap(),
        override_pin
    );
    assert_eq!(fresh.active_ref(&proj, CREATIVE).unwrap(), override_pin);

    // The registry loaded from disk is unaffected by this scenario.
    let proj_b = project("proj-b");
    assert_eq!(
        registry.active_ref(&proj_b, CREATIVE).unwrap().version,
        "1.0.0"
    );
}
