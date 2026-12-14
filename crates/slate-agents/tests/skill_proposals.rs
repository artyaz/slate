//! SLA-80: production agents propose new skills during runs.
//!
//! Candidates are stored separately from active instructions, can
//! be replayed in isolation, cannot expand permissions, cannot
//! rewrite the running agent, and cannot affect another project.

use slate_agents::{
    canonical_skill_content_hash, load_package_str, replay_candidate_in_isolation,
    CandidateReplayHarness, ProductionRoleKind, ProposalError, ProposalExample, ProposalId,
    ProposalStatus, SkillProposalDraft, SkillProposalStore, VersionedSkillRegistry,
};
use slate_domain::{ProjectId, RunId};
use std::path::PathBuf;

const ENV_SKILL: &str = "slate.environment-designer";
const MARKER: &str = "SAFE-FRUSTUM RULE: every primary-action anchor must sit inside the central 80 percent of every permitted 9:16 frustum with at least 0.25 m pillar clearance.";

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

fn run_id(id: &str) -> RunId {
    RunId::new(id.to_string()).expect("valid run id")
}

fn env_raw() -> String {
    std::fs::read_to_string(skills_dir().join("environment-designer/skill.json"))
        .expect("built-in environment-designer skill.json exists")
}

fn mutated_env_raw(mutate: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(&env_raw()).expect("built-in package parses");
    value["version"] = serde_json::json!("1.1.0");
    let instructions = format!(
        "{MARKER} {}",
        value["instructions"].as_str().unwrap_or_default()
    );
    value["instructions"] = serde_json::json!(instructions);
    mutate(&mut value);
    serde_json::to_string(&value).expect("value serializes")
}

fn candidate_raw() -> String {
    mutated_env_raw(|_| {})
}

fn candidate_package() -> slate_ports::SkillPackage {
    load_package_str(&candidate_raw()).expect("candidate package is valid Contract v1")
}

fn examples() -> Vec<ProposalExample> {
    vec![
        ProposalExample::new(
            "Workshop set with a pillar 0.1 m from the bead anchor; camera frames the anchor at the frustum edge.",
            "Environment accepted, then the pillar occluded the action in the low camera.",
            "Candidate rule rejects the layout before quality scoring.",
        ),
        ProposalExample::new(
            "Explainer bench with the gauge anchor outside the central safe area in one camera.",
            "Gauge clipped in the three-quarter view despite passing the old framing check.",
            "Candidate rule requires every anchor inside the 80 percent safe frustum.",
        ),
    ]
}

fn draft_for(project_id: ProjectId) -> SkillProposalDraft {
    SkillProposalDraft::new(
        project_id,
        run_id("run-env-42"),
        ProductionRoleKind::EnvironmentDesigner,
        candidate_package(),
    )
    .with_proposal_id(ProposalId::new("env-safe-frustum-1").unwrap())
    .with_motivation(
        "Recurring failures show anchors near the frustum edge or beside pillars being occluded in one of two cameras.",
    )
    .with_examples(examples())
    .with_expected_improvement(
        "Zero accepted environments in the next ten run evaluations have an anchor outside the central 80 percent frustum or within 0.25 m of a pillar.",
    )
    .as_revision(ENV_SKILL, "1.0.0")
}

/// Propose the environment rule in `proj` and return the stored proposal.
fn propose_env_rule(
    store: &SkillProposalStore,
    registry: &VersionedSkillRegistry,
    proj: &ProjectId,
) -> slate_agents::SkillProposal {
    store
        .propose_against_registry(registry, draft_for(proj.clone()))
        .expect("valid environment rule proposal must be stored")
}

#[test]
fn proposing_new_environment_rule_persists_with_deterministic_hash_and_never_activates() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");
    let active_before = registry.active_ref(&proj, ENV_SKILL).unwrap();
    let snapshot = registry.snapshot_for_run(&proj).unwrap();
    let snapshot_pin_before = snapshot.pin_for(ENV_SKILL).cloned();

    let store = SkillProposalStore::new();
    let proposal = propose_env_rule(&store, &registry, &proj);

    assert_eq!(proposal.project_id, proj);
    assert_eq!(proposal.source_run_id.as_str(), "run-env-42");
    assert_eq!(
        proposal.source_role,
        ProductionRoleKind::EnvironmentDesigner
    );
    assert_eq!(proposal.base_skill_id.as_deref(), Some(ENV_SKILL));
    assert_eq!(proposal.base_version.as_deref(), Some("1.0.0"));
    assert_eq!(proposal.candidate.pinned_ref.skill_id, ENV_SKILL);
    assert_eq!(proposal.candidate.pinned_ref.version, "1.1.0");
    assert!(proposal.candidate.instructions.starts_with(MARKER));
    assert_eq!(proposal.status, ProposalStatus::Proposed);
    assert_eq!(proposal.examples.len(), 2);
    assert!(!proposal.motivation.trim().is_empty());
    assert!(!proposal.expected_improvement.trim().is_empty());
    // Deterministic canonical hash, also available in sha256: form.
    let expected_hash = canonical_skill_content_hash(&proposal.candidate);
    assert_eq!(proposal.content_hash, expected_hash);
    assert_eq!(proposal.candidate.pinned_ref.content_hash, expected_hash);
    assert_eq!(
        proposal.content_hash_sha256(),
        format!("sha256:{}", expected_hash.as_str())
    );
    assert_eq!(proposal.content_hash_sha256().len(), 71);
    assert!(proposal.content_hash_sha256().starts_with("sha256:"));

    // Persisted in the separate store only.
    let stored = store
        .get(&proj, &proposal.proposal_id)
        .expect("proposal must be retrievable");
    assert_eq!(stored.content_hash, proposal.content_hash);
    assert_eq!(stored.candidate, proposal.candidate);
    assert_eq!(store.list(&proj).unwrap().len(), 1);

    // Deterministic: proposing the identical draft in a fresh store
    // yields the identical hash.
    let store2 = SkillProposalStore::new();
    let again = propose_env_rule(&store2, &registry, &proj);
    assert_eq!(again.content_hash, proposal.content_hash);

    // Duplicate id in the same project is rejected; the original stands.
    let dup = store
        .propose_against_registry(&registry, draft_for(proj.clone()))
        .unwrap_err();
    assert!(
        matches!(dup, ProposalError::DuplicateProposalId { .. }),
        "got {dup:?}"
    );
    assert_eq!(store.list(&proj).unwrap().len(), 1);

    // The live registry and the running snapshot are untouched.
    assert_eq!(
        registry.active_ref(&proj, ENV_SKILL).unwrap(),
        active_before
    );
    assert_eq!(active_before.version, "1.0.0");
    assert_eq!(snapshot.pin_for(ENV_SKILL).cloned(), snapshot_pin_before);
    let active_pkg = registry.resolve_active(&proj, ENV_SKILL).unwrap();
    assert!(!active_pkg.instructions.starts_with(MARKER));
    let snap_pkg = snapshot.resolve(ENV_SKILL).unwrap();
    assert!(!snap_pkg.instructions.starts_with(MARKER));
}

#[test]
fn replaying_candidate_in_isolation_uses_new_rule_and_leaves_live_state_unchanged() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");
    let store = SkillProposalStore::new();
    let proposal = propose_env_rule(&store, &registry, &proj);

    let snapshot = registry.snapshot_for_run(&proj).unwrap();
    let active_before = registry.active_ref(&proj, ENV_SKILL).unwrap();
    let snapshot_before = snapshot.pins();
    let baseline_before = snapshot.resolve(ENV_SKILL).unwrap();

    let report = replay_candidate_in_isolation(
        &store,
        &registry,
        &snapshot,
        &proj,
        &proposal.proposal_id,
        "Design a greenhouse workshop within the central safe frustum.",
    )
    .expect("isolated replay must succeed");

    // The candidate rule is active only inside the replay overlay.
    assert!(report.rendered_instruction.contains(MARKER));
    assert!(report
        .rendered_instruction
        .contains("Design a greenhouse workshop"));
    assert_eq!(report.candidate_content_hash, proposal.content_hash);
    assert_eq!(
        report.candidate_hash_sha256(),
        proposal.content_hash_sha256()
    );
    assert_eq!(
        report.baseline_content_hash,
        Some(baseline_before.pinned_ref.content_hash.clone())
    );
    assert_eq!(report.baseline_skill_id.as_deref(), Some(ENV_SKILL));
    assert_eq!(report.baseline_version.as_deref(), Some("1.0.0"));
    assert_eq!(report.candidate_version, "1.1.0");
    assert_eq!(
        report.capability_verdict,
        slate_agents::CapabilityVerdict::WithinCeiling
    );
    assert!(report.active_registry_unchanged);
    assert!(report.run_snapshot_unchanged);
    assert_eq!(report.active_pin_before, Some(active_before.clone()));
    assert_eq!(report.active_pin_after, Some(active_before.clone()));
    let overlay_pkg = report.overlay.resolve(ENV_SKILL).unwrap();
    assert!(overlay_pkg.instructions.starts_with(MARKER));
    assert_eq!(overlay_pkg.pinned_ref, proposal.candidate.pinned_ref);

    // Live state is bit-for-bit the baseline after replay.
    assert_eq!(
        registry.active_ref(&proj, ENV_SKILL).unwrap(),
        active_before
    );
    assert_eq!(snapshot.pins(), snapshot_before);
    assert_eq!(snapshot.resolve(ENV_SKILL).unwrap(), baseline_before);
    assert!(!snapshot
        .resolve(ENV_SKILL)
        .unwrap()
        .instructions
        .starts_with(MARKER));
    assert!(!registry
        .resolve_active(&proj, ENV_SKILL)
        .unwrap()
        .instructions
        .starts_with(MARKER));

    // The harness form replays identically.
    let harness = CandidateReplayHarness::new(store, registry.clone());
    let via_harness = harness
        .replay(
            &snapshot,
            &proj,
            &proposal.proposal_id,
            "Design a greenhouse workshop within the central safe frustum.",
        )
        .unwrap();
    assert_eq!(
        via_harness.candidate_content_hash,
        report.candidate_content_hash
    );
    assert_eq!(
        via_harness.rendered_instruction,
        report.rendered_instruction
    );
    assert!(via_harness.active_registry_unchanged);
    assert!(via_harness.run_snapshot_unchanged);
}

#[test]
fn brand_new_project_local_skill_can_be_proposed_and_replayed() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");
    let store = SkillProposalStore::new();

    let mut raw: serde_json::Value =
        serde_json::from_str(&candidate_raw()).expect("candidate parses");
    raw["id"] = serde_json::json!("slate.project-local-frustum");
    raw["version"] = serde_json::json!("0.1.0");
    let raw = serde_json::to_string(&raw).unwrap();
    let draft = SkillProposalDraft::from_raw_candidate(
        proj.clone(),
        run_id("run-env-43"),
        ProductionRoleKind::EnvironmentDesigner,
        &raw,
        "Project-local framing checks keep being rediscovered per run.",
        examples(),
        "New local skill passes the two recurring layouts in replay.",
        vec![
            "canon.read".to_string(),
            "project.read".to_string(),
            "assets.read".to_string(),
        ],
    )
    .expect("raw candidate loads")
    .with_proposal_id(ProposalId::new("local-frustum-1").unwrap());
    let proposal = store
        .propose(draft)
        .expect("brand-new skill proposal stored");
    assert!(proposal.base_skill_id.is_none());
    assert_eq!(proposal.candidate_skill_id(), "slate.project-local-frustum");

    let snapshot = registry.snapshot_for_run(&proj).unwrap();
    assert!(snapshot.resolve("slate.project-local-frustum").is_err());
    let report = replay_candidate_in_isolation(
        &store,
        &registry,
        &snapshot,
        &proj,
        &proposal.proposal_id,
        "Check the workshop layout against the local frustum rule.",
    )
    .expect("brand-new candidate replays in isolation");
    assert!(report.rendered_instruction.contains(MARKER));
    assert_eq!(report.baseline_content_hash, None);
    assert!(report
        .overlay
        .resolve("slate.project-local-frustum")
        .is_ok());
    // The overlay addition never entered the live snapshot or registry.
    assert!(snapshot.resolve("slate.project-local-frustum").is_err());
    assert!(registry
        .active_ref(&proj, "slate.project-local-frustum")
        .is_err());
}

#[test]
fn capability_expansion_is_rejected_with_typed_error_and_never_stored() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");

    // (a) publish requested and declared.
    {
        let store = SkillProposalStore::new();
        let raw = mutated_env_raw(|v| {
            v["requires"] = serde_json::json!(["canon.read", "publish"]);
        });
        let draft = SkillProposalDraft::from_raw_candidate(
            proj.clone(),
            run_id("run-env-44"),
            ProductionRoleKind::EnvironmentDesigner,
            &raw,
            "Motivation with enough detail.",
            examples(),
            "Expected improvement is measurable.",
            vec!["canon.read".to_string(), "publish".to_string()],
        );
        // Raw loading itself rejects publish unconditionally.
        assert!(matches!(
            draft,
            Err(ProposalError::CapabilityExpansion { capability, .. }) if capability == "publish"
        ));
        assert!(store.list(&proj).unwrap().is_empty());
    }

    // (b) Unknown capability requested on an otherwise valid package.
    {
        let store = SkillProposalStore::new();
        let draft = draft_for(proj.clone()).with_requested_capabilities(vec![
            "canon.read".to_string(),
            "project.read".to_string(),
            "assets.read".to_string(),
            "shell.exec".to_string(),
        ]);
        let err = store.propose(draft).unwrap_err();
        assert!(
            matches!(&err, ProposalError::CapabilityExpansion { capability, .. } if capability == "shell.exec"),
            "got {err:?}"
        );
        assert!(store.list(&proj).unwrap().is_empty());
    }

    // (c) Supported capability beyond the proposing run's ceiling.
    {
        let store = SkillProposalStore::new();
        let draft =
            draft_for(proj.clone()).with_permitted_capabilities(vec!["canon.read".to_string()]);
        let err = store.propose(draft).unwrap_err();
        assert!(
            matches!(err, ProposalError::CapabilityExpansion { .. }),
            "got {err:?}"
        );
        assert!(store.list(&proj).unwrap().is_empty());
    }

    // (d) Supported capability beyond the base skill, via registry baseline.
    {
        let store = SkillProposalStore::new();
        let raw = mutated_env_raw(|v| {
            v["requires"] =
                serde_json::json!(["canon.read", "project.read", "assets.read", "timeline.read"]);
        });
        let pkg = load_package_str(&raw).expect("timeline.read is a supported capability");
        let draft = SkillProposalDraft::new(
            proj.clone(),
            run_id("run-env-45"),
            ProductionRoleKind::EnvironmentDesigner,
            pkg,
        )
        .with_proposal_id(ProposalId::new("env-expand-1").unwrap())
        .with_motivation("Motivation with enough detail.")
        .with_examples(examples())
        .with_expected_improvement("Expected improvement is measurable.")
        .as_revision(ENV_SKILL, "1.0.0");
        let err = store
            .propose_against_registry(&registry, draft)
            .unwrap_err();
        assert!(
            matches!(&err, ProposalError::CapabilityExpansion { capability, .. } if capability == "timeline.read"),
            "got {err:?}"
        );
        assert!(store.list(&proj).unwrap().is_empty());
    }

    // (e) Package declares publish under a stale pin via typed package:
    // canonicalization keeps publish declared, loader denies it.
    {
        let store = SkillProposalStore::new();
        let mut pkg = candidate_package();
        pkg.requires_capabilities = vec!["publish".to_string()];
        pkg = slate_agents::canonicalize_skill_package(pkg);
        let draft = SkillProposalDraft::new(
            proj.clone(),
            run_id("run-env-46"),
            ProductionRoleKind::EnvironmentDesigner,
            pkg,
        )
        .with_motivation("Motivation with enough detail.")
        .with_examples(examples())
        .with_expected_improvement("Expected improvement is measurable.")
        .with_requested_capabilities(vec!["publish".to_string()]);
        let err = store.propose(draft).unwrap_err();
        assert!(
            matches!(err, ProposalError::CapabilityExpansion { .. }),
            "got {err:?}"
        );
        assert!(store.list(&proj).unwrap().is_empty());
    }
}

#[test]
fn requested_declared_capability_mismatch_is_rejected_fail_closed() {
    let proj = project("project-alpha");

    // Requested is a strict subset of declared.
    {
        let store = SkillProposalStore::new();
        let draft = draft_for(proj.clone()).with_requested_capabilities(vec![
            "canon.read".to_string(),
            "project.read".to_string(),
        ]);
        let err = store.propose(draft).unwrap_err();
        assert!(
            matches!(err, ProposalError::CapabilityMismatch { .. }),
            "got {err:?}"
        );
        assert!(store.list(&proj).unwrap().is_empty());
    }

    // Requested adds a supported capability the package does not declare.
    {
        let store = SkillProposalStore::new();
        let draft = draft_for(proj.clone()).with_requested_capabilities(vec![
            "canon.read".to_string(),
            "project.read".to_string(),
            "assets.read".to_string(),
            "text.compose".to_string(),
        ]);
        let err = store.propose(draft).unwrap_err();
        assert!(
            matches!(err, ProposalError::CapabilityMismatch { .. }),
            "got {err:?}"
        );
        assert!(store.list(&proj).unwrap().is_empty());
    }
}

#[test]
fn proposals_are_strictly_isolated_per_project() {
    let registry = registry_with_builtins();
    let alpha = project("project-alpha");
    let beta = project("project-beta");
    let store = SkillProposalStore::new();
    let proposal = propose_env_rule(&store, &registry, &alpha);

    // Beta cannot see, list, or replay Alpha's proposal.
    let err = store.get(&beta, &proposal.proposal_id).unwrap_err();
    assert!(matches!(err, ProposalError::NotFound { .. }), "got {err:?}");
    assert!(store.list(&beta).unwrap().is_empty());
    assert_eq!(store.list(&alpha).unwrap().len(), 1);

    let snapshot_beta = registry.snapshot_for_run(&beta).unwrap();
    let err = replay_candidate_in_isolation(
        &store,
        &registry,
        &snapshot_beta,
        &beta,
        &proposal.proposal_id,
        "Cross-project replay attempt.",
    )
    .unwrap_err();
    assert!(matches!(err, ProposalError::NotFound { .. }), "got {err:?}");

    // Alpha's proposal with Beta's snapshot is a project mismatch.
    let err = replay_candidate_in_isolation(
        &store,
        &registry,
        &snapshot_beta,
        &alpha,
        &proposal.proposal_id,
        "Mismatched snapshot replay attempt.",
    )
    .unwrap_err();
    assert!(
        matches!(err, ProposalError::ProjectMismatch { .. }),
        "got {err:?}"
    );

    // The same proposal id may exist independently in Beta.
    let beta_proposal = propose_env_rule(&store, &registry, &beta);
    assert_eq!(beta_proposal.proposal_id, proposal.proposal_id);
    assert_eq!(store.list(&alpha).unwrap().len(), 1);
    assert_eq!(store.list(&beta).unwrap().len(), 1);

    // Replaying in Alpha cannot affect Beta's registry or proposals.
    let beta_active_before = registry.active_ref(&beta, ENV_SKILL).unwrap();
    let snapshot_alpha = registry.snapshot_for_run(&alpha).unwrap();
    replay_candidate_in_isolation(
        &store,
        &registry,
        &snapshot_alpha,
        &alpha,
        &proposal.proposal_id,
        "Alpha-only replay input.",
    )
    .unwrap();
    assert_eq!(
        registry.active_ref(&beta, ENV_SKILL).unwrap(),
        beta_active_before
    );
    assert_eq!(
        store
            .get(&beta, &proposal.proposal_id)
            .unwrap()
            .content_hash,
        beta_proposal.content_hash
    );
    assert!(store
        .get(&beta, &proposal.proposal_id)
        .unwrap()
        .candidate
        .instructions
        .starts_with(MARKER));
}

#[test]
fn invalid_drafts_and_candidates_are_rejected_cleanly() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");
    let store = SkillProposalStore::new();

    // Missing motivation.
    let err = store
        .propose(draft_for(proj.clone()).with_motivation("   "))
        .unwrap_err();
    assert!(
        matches!(err, ProposalError::InvalidDraft { .. }),
        "got {err:?}"
    );

    // Empty examples.
    let err = store
        .propose(draft_for(proj.clone()).with_examples(vec![]))
        .unwrap_err();
    assert!(
        matches!(err, ProposalError::InvalidDraft { .. }),
        "got {err:?}"
    );

    // Empty expected improvement.
    let err = store
        .propose(draft_for(proj.clone()).with_expected_improvement(""))
        .unwrap_err();
    assert!(
        matches!(err, ProposalError::InvalidDraft { .. }),
        "got {err:?}"
    );

    // Example with an empty observed failure.
    let err = store
        .propose(
            draft_for(proj.clone()).with_examples(vec![ProposalExample::new(
                "input case",
                "",
                "expected outcome",
            )]),
        )
        .unwrap_err();
    assert!(
        matches!(err, ProposalError::InvalidDraft { .. }),
        "got {err:?}"
    );

    // Unicode line separator in motivation.
    let err = store
        .propose(draft_for(proj.clone()).with_motivation("bad\u{2028}motivation"))
        .unwrap_err();
    assert!(
        matches!(err, ProposalError::InvalidDraft { .. }),
        "got {err:?}"
    );

    // Invalid Contract v1 package: contract 99 through the raw loader.
    let raw99 = mutated_env_raw(|v| v["contract"] = serde_json::json!(99));
    let err = SkillProposalDraft::from_raw_candidate(
        proj.clone(),
        run_id("run-env-47"),
        ProductionRoleKind::EnvironmentDesigner,
        &raw99,
        "Motivation with enough detail.",
        examples(),
        "Expected improvement is measurable.",
        vec![],
    )
    .unwrap_err();
    assert!(
        matches!(err, ProposalError::IncompatibleContract { found: 99, .. }),
        "got {err:?}"
    );

    // Duplicate JSON keys in the raw candidate.
    let valid_raw = candidate_raw();
    let duplicate_raw = format!("{{\"version\":\"1.1.0\",{}", &valid_raw[1..]);
    let err = SkillProposalDraft::from_raw_candidate(
        proj.clone(),
        run_id("run-env-48"),
        ProductionRoleKind::EnvironmentDesigner,
        &duplicate_raw,
        "Motivation with enough detail.",
        examples(),
        "Expected improvement is measurable.",
        vec![],
    )
    .unwrap_err();
    assert!(
        matches!(err, ProposalError::InvalidPackage { .. }),
        "got {err:?}"
    );

    // Tampered typed package under a stale pin hash.
    let mut tampered = candidate_package();
    tampered.instructions = "Tampered after hashing.".to_string();
    let err = store
        .propose(
            SkillProposalDraft::new(
                proj.clone(),
                run_id("run-env-49"),
                ProductionRoleKind::EnvironmentDesigner,
                tampered,
            )
            .with_motivation("Motivation with enough detail.")
            .with_examples(examples())
            .with_expected_improvement("Expected improvement is measurable."),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            ProposalError::HashMismatch { .. } | ProposalError::InvalidPackage { .. }
        ),
        "got {err:?}"
    );

    // Revision whose candidate id does not match the claimed base.
    let err = store
        .propose(draft_for(proj.clone()).as_revision("slate.creative-director", "1.0.0"))
        .unwrap_err();
    assert!(
        matches!(err, ProposalError::BaseMismatch { .. }),
        "got {err:?}"
    );

    // Revision claiming a base version that is not the active baseline.
    let err = store
        .propose_against_registry(
            &registry,
            draft_for(proj.clone()).as_revision(ENV_SKILL, "9.9.9"),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            ProposalError::BaseMismatch { .. } | ProposalError::Registry { .. }
        ),
        "got {err:?}"
    );

    // Nothing invalid was ever stored, and the registry never moved.
    assert!(store.list(&proj).unwrap().is_empty());
    assert_eq!(
        registry.active_ref(&proj, ENV_SKILL).unwrap().version,
        "1.0.0"
    );
}

#[test]
fn status_lifecycle_is_store_local_and_jsonl_roundtrips() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");
    let store = SkillProposalStore::new();
    let proposal = propose_env_rule(&store, &registry, &proj);

    // Proposed -> Promoted directly is not a legal transition.
    let err = store
        .set_status(&proj, &proposal.proposal_id, ProposalStatus::Promoted)
        .unwrap_err();
    assert!(
        matches!(err, ProposalError::InvalidTransition { .. }),
        "got {err:?}"
    );

    let evaluated = store.mark_evaluated(&proj, &proposal.proposal_id).unwrap();
    assert_eq!(evaluated.status, ProposalStatus::Evaluated);
    let promoted = store.promote(&proj, &proposal.proposal_id).unwrap();
    assert_eq!(promoted.status, ProposalStatus::Promoted);
    // Promotion in the proposal store still never touches the registry.
    assert_eq!(
        registry.active_ref(&proj, ENV_SKILL).unwrap().version,
        "1.0.0"
    );

    // JSONL export/import roundtrip into a fresh store.
    let exported = store.export_jsonl(&proj).unwrap();
    assert!(exported.contains("env-safe-frustum-1"));
    let fresh = SkillProposalStore::new();
    let imported = fresh.import_jsonl(&exported).unwrap();
    assert_eq!(imported, 1);
    let restored = fresh.get(&proj, &proposal.proposal_id).unwrap();
    assert_eq!(restored.content_hash, proposal.content_hash);
    assert_eq!(restored.status, ProposalStatus::Promoted);
    assert_eq!(restored.candidate, proposal.candidate);
    assert_eq!(restored.motivation, proposal.motivation);
    assert_eq!(restored.examples.len(), 2);

    // Re-importing the same ids is a duplicate, not a silent overwrite.
    let err = fresh.import_jsonl(&exported).unwrap_err();
    assert!(
        matches!(err, ProposalError::DuplicateProposalId { .. }),
        "got {err:?}"
    );
}

#[test]
fn oversized_serialized_proposal_is_rejected_at_proposal_time() {
    use slate_agents::skill_proposals::MAX_PROPOSAL_LINE_BYTES;

    let proj = project("project-alpha");
    let store = SkillProposalStore::new();

    // A candidate that is itself valid Contract v1, plus the maximum
    // number of maximum-size examples: every individual field is in
    // bounds, but the serialized proposal exceeds the JSONL line bound.
    let mut pkg = candidate_package();
    pkg.instructions = format!("{} {}", MARKER, "x".repeat(1_500_000));
    pkg = slate_agents::canonicalize_skill_package(pkg);
    let big_examples: Vec<ProposalExample> = (0..64)
        .map(|_| ProposalExample::new("i".repeat(15_000), "o".repeat(15_000), "e".repeat(15_000)))
        .collect();
    let draft = SkillProposalDraft::new(
        proj.clone(),
        run_id("run-env-50"),
        ProductionRoleKind::EnvironmentDesigner,
        pkg,
    )
    .with_proposal_id(ProposalId::new("env-too-large-1").unwrap())
    .with_motivation("Motivation with enough detail.")
    .with_examples(big_examples)
    .with_expected_improvement("Expected improvement is measurable.")
    .as_revision(ENV_SKILL, "1.0.0");
    let err = store.propose(draft).unwrap_err();
    assert!(
        matches!(&err, ProposalError::InvalidDraft { reason } if reason.contains("serialized proposal exceeds")),
        "got {err:?}"
    );
    assert!(
        store.list(&proj).unwrap().is_empty(),
        "oversized proposal must never be stored"
    );

    // A proposal within the line bound round-trips cleanly through
    // export -> import.
    let registry = registry_with_builtins();
    let proposal = propose_env_rule(&store, &registry, &proj);
    let exported = store.export_jsonl(&proj).unwrap();
    for line in exported.lines() {
        assert!(line.len() <= MAX_PROPOSAL_LINE_BYTES);
    }
    let fresh = SkillProposalStore::new();
    assert_eq!(fresh.import_jsonl(&exported).unwrap(), 1);
    assert_eq!(
        fresh
            .get(&proj, &proposal.proposal_id)
            .unwrap()
            .content_hash,
        proposal.content_hash
    );
}

#[test]
fn malformed_base_metadata_in_import_is_rejected() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");
    let store = SkillProposalStore::new();
    propose_env_rule(&store, &registry, &proj);
    let exported = store.export_jsonl(&proj).unwrap();

    // Non-string, non-null base_skill_id / base_version must fail
    // cleanly instead of being silently treated as absent.
    for (field, value) in [
        ("base_skill_id", serde_json::json!(123)),
        ("base_skill_id", serde_json::json!(true)),
        (
            "base_skill_id",
            serde_json::json!(["slate.environment-designer"]),
        ),
        ("base_version", serde_json::json!(123)),
        ("base_version", serde_json::json!(true)),
        ("base_version", serde_json::json!({"version": "1.0.0"})),
    ] {
        let mut parsed: serde_json::Value =
            serde_json::from_str(exported.trim()).expect("one exported JSON object");
        parsed[field] = value;
        let malformed = format!("{}\n", serde_json::to_string(&parsed).unwrap());
        let fresh = SkillProposalStore::new();
        let err = fresh.import_jsonl(&malformed).unwrap_err();
        assert!(
            matches!(err, ProposalError::InvalidDraft { .. }),
            "{field} got {err:?}"
        );
        assert!(fresh.list(&proj).unwrap().is_empty());
    }

    // JSON null (a brand-new skill with no baseline) still imports.
    let mut raw: serde_json::Value =
        serde_json::from_str(&candidate_raw()).expect("candidate parses");
    raw["id"] = serde_json::json!("slate.project-local-frustum");
    raw["version"] = serde_json::json!("0.1.0");
    let local_raw = serde_json::to_string(&raw).unwrap();
    let local_draft = SkillProposalDraft::from_raw_candidate(
        proj.clone(),
        run_id("run-env-51"),
        ProductionRoleKind::EnvironmentDesigner,
        &local_raw,
        "Project-local framing checks keep being rediscovered per run.",
        examples(),
        "New local skill passes the two recurring layouts in replay.",
        vec![
            "canon.read".to_string(),
            "project.read".to_string(),
            "assets.read".to_string(),
        ],
    )
    .expect("raw candidate loads")
    .with_proposal_id(ProposalId::new("local-frustum-null").unwrap());
    let local_store = SkillProposalStore::new();
    local_store.propose(local_draft).unwrap();
    let local_exported = local_store.export_jsonl(&proj).unwrap();
    assert!(local_exported.contains("\"base_skill_id\":null"));
    assert!(local_exported.contains("\"base_version\":null"));
    let fresh = SkillProposalStore::new();
    assert_eq!(fresh.import_jsonl(&local_exported).unwrap(), 1);
    let restored = fresh
        .get(&proj, &ProposalId::new("local-frustum-null").unwrap())
        .unwrap();
    assert!(restored.base_skill_id.is_none());
    assert!(restored.base_version.is_none());
}

#[test]
fn replay_rejects_snapshot_that_pins_a_different_base_version() {
    let registry = registry_with_builtins();
    let proj = project("project-alpha");
    let store = SkillProposalStore::new();
    // Proposal is recorded against base foo@1.0.0.
    let proposal = propose_env_rule(&store, &registry, &proj);
    assert_eq!(proposal.base_version.as_deref(), Some("1.0.0"));

    // The snapshot now pins foo@2.0.0 for the same project.
    let raw_v2 = mutated_env_raw(|v| {
        v["version"] = serde_json::json!("2.0.0");
    });
    registry
        .register_project_override(&proj, &raw_v2)
        .expect("2.0.0 override registers");
    let snapshot = registry.snapshot_for_run(&proj).unwrap();
    assert_eq!(snapshot.pin_for(ENV_SKILL).unwrap().version, "2.0.0");

    let err = replay_candidate_in_isolation(
        &store,
        &registry,
        &snapshot,
        &proj,
        &proposal.proposal_id,
        "Replay against the wrong baseline.",
    )
    .unwrap_err();
    assert!(
        matches!(&err, ProposalError::BaseMismatch { reason } if reason.contains("1.0.0") && reason.contains("2.0.0")),
        "got {err:?}"
    );
}
