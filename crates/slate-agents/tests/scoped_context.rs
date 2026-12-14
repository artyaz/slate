//! SLA-69: scoped, budgeted role context — writer scoping, missing
//! required facts, budget overflow without truncation, optional
//! trimming, and cross-project isolation. Fully offline.

use slate_agents::{
    build_scoped_context, estimate_tokens, ContextBudget, ContextBuildOutcome, ContextCatalog,
    ContextFact, ContextReductionReason, ContextRequest, FactKind, ProductionRoleKind,
    RoleContextProvider,
};
use slate_domain::{ArtifactRef, ContentHash, ProjectId, ShortId, StageId};

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).expect("valid project id")
}

fn artifact(hash_char: char) -> ArtifactRef {
    ArtifactRef {
        hash: ContentHash::new(hash_char.to_string().repeat(64)).expect("valid hash"),
        size_bytes: 42,
        media_type: "text/plain".to_string(),
        producing_stage: StageId::new("setup".to_string()).expect("valid stage"),
    }
}

/// Mirrors the provider's documented per-fact cost: id, text, and
/// subject estimated at one token per four characters.
fn fact_cost(fact: &ContextFact) -> u64 {
    estimate_tokens(&fact.id)
        + estimate_tokens(&fact.text)
        + estimate_tokens(fact.subject_id.as_deref().unwrap_or(""))
}

fn beat_fact(n: u32) -> ContextFact {
    ContextFact::new(
        format!("beat-{n}"),
        project("project-a"),
        FactKind::AssignedBeat,
        format!("Beat {n}: the bead tips over the chute lip and rolls."),
    )
    .with_chunk("chunk:2")
    .with_subject(format!("beat-{n}"))
}

/// Catalog mixing everything a writer may see with unrelated blobs,
/// other-chunk props, and a cross-project impostor speaker.
fn catalog() -> ContextCatalog {
    let a = project("project-a");
    let facts = vec![
        ContextFact::new(
            "story-outline",
            a.clone(),
            FactKind::ApprovedGlobalStoryBeat,
            "Approved global story: the bead falls, the flower opens.",
        ),
        ContextFact::new(
            "speaker-mira",
            a.clone(),
            FactKind::SpeakerIdentity,
            "Mira: ferryman, clipped sentences, never explains the bead.",
        )
        .with_subject("speaker:mira"),
        ContextFact::new(
            "speaker-fern",
            a.clone(),
            FactKind::SpeakerIdentity,
            "Fern: quiet gardener, speaks in short observations.",
        )
        .with_subject("speaker:fern"),
        ContextFact::new(
            "voice-mira",
            a.clone(),
            FactKind::VoiceBoundary,
            "Mira boundary: lines under six words, no exposition.",
        )
        .with_subject("speaker:mira"),
        beat_fact(1),
        beat_fact(2),
        beat_fact(3),
        beat_fact(4),
        beat_fact(5),
        beat_fact(6),
        ContextFact::new(
            "entry-state",
            a.clone(),
            FactKind::EntryState,
            "Entry: bead balanced above the chute at frame 120.",
        )
        .with_chunk("chunk:2"),
        ContextFact::new(
            "exit-state",
            a.clone(),
            FactKind::ExitState,
            "Exit: bead resting in the basin, flower half open.",
        )
        .with_chunk("chunk:2"),
        ContextFact::new(
            "prior-summary",
            a.clone(),
            FactKind::PriorSummary,
            "Prior chunk: Mira crossed the river twice before dawn.",
        )
        .with_chunk("chunk:2"),
        ContextFact::new(
            "mesh-blob",
            a.clone(),
            FactKind::MeshAsset,
            "UNRELATED-MESH vertex soup for the riverbank set piece.",
        ),
        ContextFact::new(
            "lighting-rig",
            a.clone(),
            FactKind::LightingRigAsset,
            "UNRELATED-LIGHTING-RIG three-point studio rig parameters.",
        ),
        ContextFact::new(
            "shader-blob",
            a.clone(),
            FactKind::ShaderAsset,
            "UNRELATED-SHADER water refraction fragment program.",
        ),
        ContextFact::new(
            "prop-chunk9",
            a.clone(),
            FactKind::PropCanon,
            "UNRELATED-PROP brass compass from chunk 9 only.",
        )
        .with_chunk("chunk:9"),
        ContextFact::new(
            "speaker-mira-b",
            project("project-b"),
            FactKind::SpeakerIdentity,
            "CROSS-PROJECT impostor Mira from project B.",
        )
        .with_subject("speaker:mira"),
        ContextFact::new(
            "dialogue-draft",
            a.clone(),
            FactKind::DialogueScript,
            "UNRELATED-DIALOGUE full transcript of chunk 7 lines.",
        )
        .with_chunk("chunk:7"),
    ];
    ContextCatalog::new(facts).expect("catalog facts are valid and unique")
}

fn writer_request(max_tokens: u64) -> ContextRequest {
    ContextRequest::new(
        project("project-a"),
        ProductionRoleKind::ChunkScriptwriter,
        ContextBudget::new(max_tokens),
    )
    .with_chunk("chunk:2")
    .with_assigned_beats((1..=6).map(|n| format!("beat-{n}")).collect())
    .with_speakers(vec!["speaker:mira".to_string(), "speaker:fern".to_string()])
    .with_boundary(vec![
        "entry-state".to_string(),
        "exit-state".to_string(),
        "prior-summary".to_string(),
    ])
}

fn ready_bundle(outcome: &ContextBuildOutcome) -> &slate_agents::ScopedContextBundle {
    outcome
        .bundle()
        .expect("expected a ready bundle, got a reduction directive")
}

#[test]
fn writer_receives_speakers_and_boundaries_without_unrelated_assets() {
    let outcome = RoleContextProvider::new().build(&catalog(), &writer_request(10_000));
    let bundle = ready_bundle(&outcome);
    let block = bundle.to_adk_instruction_block();

    for required in [
        "speaker-mira",
        "speaker-fern",
        "voice-mira",
        "entry-state",
        "exit-state",
        "prior-summary",
        "beat-1",
        "beat-6",
        "story-outline",
    ] {
        assert!(bundle.contains_id(required), "missing {required}");
        assert!(
            block.contains(required),
            "instruction block missing {required}"
        );
    }
    for unrelated in [
        "UNRELATED-MESH",
        "UNRELATED-LIGHTING-RIG",
        "UNRELATED-SHADER",
    ] {
        assert!(!block.contains(unrelated), "leaked: {unrelated}");
    }
    assert!(!bundle.contains_id("mesh-blob"));
    assert!(!bundle.contains_id("lighting-rig"));
    assert!(!bundle.contains_id("shader-blob"));
    assert!(
        !bundle.contains_id("prop-chunk9"),
        "other-chunk prop leaked"
    );
    assert!(
        !bundle.contains_id("dialogue-draft"),
        "other-chunk dialogue leaked"
    );
    assert!(bundle.total_tokens <= bundle.max_tokens);
}

#[test]
fn missing_required_speaker_yields_smaller_work_request() {
    let request = writer_request(10_000).with_speakers(vec![
        "speaker:mira".to_string(),
        "speaker:ghost".to_string(),
    ]);
    let outcome = build_scoped_context(&catalog(), &request);
    assert!(
        outcome.bundle().is_none(),
        "partial prompt must never be produced"
    );
    let directive = outcome.directive().expect("reduction directive");
    assert_eq!(
        directive.reason,
        ContextReductionReason::MissingRequiredFacts {
            missing_ids: vec!["speaker:ghost".to_string()],
        }
    );
    assert!(directive.suggested_action.contains("speaker:ghost"));
}

#[test]
fn missing_boundary_fact_yields_smaller_work_request() {
    let request = ContextRequest::new(
        project("project-a"),
        ProductionRoleKind::ChunkScriptwriter,
        ContextBudget::new(10_000),
    )
    .with_chunk("chunk:2")
    .with_assigned_beats(vec!["beat-1".to_string()])
    .with_boundary(vec![
        "entry-state".to_string(),
        "exit-state-absent".to_string(),
    ]);
    let outcome = build_scoped_context(&catalog(), &request);
    let directive = outcome.directive().expect("reduction directive");
    assert_eq!(
        directive.reason,
        ContextReductionReason::MissingRequiredFacts {
            missing_ids: vec!["exit-state-absent".to_string()],
        }
    );
}

#[test]
fn required_overflow_yields_smaller_work_request_without_truncation() {
    let cat = catalog();
    let probe = build_scoped_context(&cat, &writer_request(10_000));
    let required_tokens = ready_bundle(&probe).required_tokens;
    assert!(required_tokens > 0);
    let max_tokens = required_tokens - 1;

    let outcome = build_scoped_context(&cat, &writer_request(max_tokens));
    assert!(
        outcome.bundle().is_none(),
        "overflow must not produce a truncated bundle"
    );
    let directive = outcome.directive().expect("reduction directive");
    match &directive.reason {
        ContextReductionReason::BudgetOverflow {
            required_tokens: reported,
            max_tokens: reported_max,
            suggested_max_beats,
        } => {
            assert_eq!(*reported, required_tokens);
            assert_eq!(*reported_max, max_tokens);
            assert!(
                *suggested_max_beats < 6,
                "suggestion must shrink the 6-beat chunk"
            );
            assert!(directive.suggested_action.contains("split"));
        }
        other => panic!("expected BudgetOverflow, got {other:?}"),
    }
}

#[test]
fn tight_budget_drops_optional_facts_explicitly_and_keeps_required_intact() {
    let a = project("project-a");
    let high = ContextFact::new(
        "story-extra-high",
        a.clone(),
        FactKind::ApprovedGlobalStoryBeat,
        "Extra approved beat: dawn light on the river.",
    )
    .with_priority(10);
    let low = ContextFact::new(
        "story-extra-low",
        a.clone(),
        FactKind::ApprovedGlobalStoryBeat,
        "Background".repeat(60),
    )
    .with_priority(1);
    let mut facts = catalog().facts().to_vec();
    let required_before = facts
        .iter()
        .filter(|f| {
            [
                "beat-1",
                "beat-2",
                "beat-3",
                "beat-4",
                "beat-5",
                "beat-6",
                "speaker-mira",
                "speaker-fern",
                "voice-mira",
                "story-outline",
                "entry-state",
                "exit-state",
                "prior-summary",
            ]
            .contains(&f.id.as_str())
        })
        .map(fact_cost)
        .sum::<u64>();
    facts.push(high.clone());
    facts.push(low.clone());
    let cat = ContextCatalog::new(facts).expect("valid catalog");
    // Budget fits required facts plus the high-priority optional only.
    let max_tokens = required_before + fact_cost(&high);
    let request = writer_request(max_tokens)
        .with_required_ids(vec!["voice-mira".to_string(), "story-outline".to_string()]);
    let outcome = build_scoped_context(&cat, &request);
    let bundle = ready_bundle(&outcome);

    assert!(bundle.contains_id("story-extra-high"));
    assert_eq!(
        bundle.dropped_optional_ids,
        vec!["story-extra-low".to_string()]
    );
    assert!(bundle.total_tokens <= max_tokens);
    for n in 1..=6 {
        let id = format!("beat-{n}");
        let fact = bundle
            .facts
            .iter()
            .find(|f| f.id == id)
            .expect("required beat kept");
        assert_eq!(
            fact.text,
            beat_fact(n).text,
            "required fact must stay intact"
        );
    }
    assert!(bundle.contains_id("speaker-mira"));
    assert!(bundle.contains_id("entry-state"));
    assert!(!bundle
        .to_adk_instruction_block()
        .contains(&"Background".repeat(10)));
}

#[test]
fn cross_project_fact_is_excluded_and_required_cross_project_is_missing() {
    let outcome = build_scoped_context(&catalog(), &writer_request(10_000));
    let bundle = ready_bundle(&outcome);
    assert!(!bundle.contains_id("speaker-mira-b"));
    assert!(!bundle.to_adk_instruction_block().contains("CROSS-PROJECT"));
    assert!(bundle
        .excluded_cross_project_ids
        .contains(&"speaker-mira-b".to_string()));

    let request = writer_request(10_000).with_required_ids(vec!["speaker-mira-b".to_string()]);
    let outcome = build_scoped_context(&catalog(), &request);
    let directive = outcome
        .directive()
        .expect("cross-project required fact is missing");
    assert_eq!(
        directive.reason,
        ContextReductionReason::MissingRequiredFacts {
            missing_ids: vec!["speaker-mira-b".to_string()],
        }
    );
}

#[test]
fn prop_and_environment_roles_exclude_dialogue_and_speaker_facts() {
    let a = project("project-a");
    let facts = vec![
        ContextFact::new(
            "prop-canon-bead",
            a.clone(),
            FactKind::PropCanon,
            "Bead canon: glass, 2cm, balanced above the chute.",
        ),
        ContextFact::new(
            "env-canon-riverbank",
            a.clone(),
            FactKind::EnvironmentCanon,
            "Riverbank anchor bounds: x in [-1, 1], y in [-0.7, 0.7].",
        ),
        ContextFact::new(
            "light-anchor-dawn",
            a.clone(),
            FactKind::LightingAnchor,
            "Dawn key light from camera-left, low angle.",
        ),
        ContextFact::new(
            "speaker-mira",
            a.clone(),
            FactKind::SpeakerIdentity,
            "Mira: ferryman.",
        )
        .with_subject("speaker:mira"),
        ContextFact::new(
            "voice-mira",
            a.clone(),
            FactKind::VoiceBoundary,
            "Mira boundary: short lines only.",
        )
        .with_subject("speaker:mira"),
        ContextFact::new(
            "dialogue-draft",
            a.clone(),
            FactKind::DialogueScript,
            "Full dialogue transcript with every line.",
        ),
    ];
    let cat = ContextCatalog::new(facts).expect("valid catalog");

    let prop = build_scoped_context(
        &cat,
        &ContextRequest::new(
            a.clone(),
            ProductionRoleKind::PropDirector,
            ContextBudget::new(10_000),
        ),
    );
    let prop = ready_bundle(&prop);
    assert!(prop.contains_id("prop-canon-bead"));
    assert!(prop.contains_id("env-canon-riverbank"));
    assert!(!prop.contains_id("speaker-mira"));
    assert!(!prop.contains_id("voice-mira"));
    assert!(!prop.contains_id("dialogue-draft"));
    assert!(!prop
        .to_adk_instruction_block()
        .contains("dialogue transcript"));

    let env = build_scoped_context(
        &cat,
        &ContextRequest::new(
            a,
            ProductionRoleKind::EnvironmentDesigner,
            ContextBudget::new(10_000),
        ),
    );
    let env = ready_bundle(&env);
    assert!(env.contains_id("env-canon-riverbank"));
    assert!(env.contains_id("light-anchor-dawn"));
    assert!(!env.contains_id("speaker-mira"));
    assert!(!env.contains_id("dialogue-draft"));
}

#[test]
fn bundle_adapts_to_adk_block_allowed_refs_and_port_context() {
    let a = project("project-a");
    let pinned = artifact('c');
    let facts = vec![
        ContextFact::new(
            "story-outline",
            a.clone(),
            FactKind::ApprovedGlobalStoryBeat,
            "Approved outline pin.",
        )
        .with_artifact(pinned.clone()),
        ContextFact::new(
            "mesh-blob",
            a,
            FactKind::MeshAsset,
            "UNRELATED-MESH blob must not be pinned.",
        )
        .with_artifact(artifact('d')),
    ];
    let cat = ContextCatalog::new(facts).expect("valid catalog");
    let request = ContextRequest::new(
        project("project-a"),
        ProductionRoleKind::ChunkScriptwriter,
        ContextBudget::new(10_000),
    )
    .with_required_ids(vec!["story-outline".to_string()]);
    let outcome = build_scoped_context(&cat, &request);
    let bundle = ready_bundle(&outcome);

    assert_eq!(bundle.allowed_refs(), vec![pinned]);
    let port = bundle.to_port_scoped_context(
        ShortId::new("short-a".to_string()).expect("valid short"),
        vec![],
        "family audience",
    );
    assert_eq!(port.project_id.as_str(), "project-a");
    assert_eq!(port.allowed_refs, vec![artifact('c')]);
    assert!(port.premise.contains("Approved outline pin."));
    assert!(!port.premise.contains("UNRELATED-MESH"));
}

#[test]
fn token_estimator_is_deterministic() {
    assert_eq!(estimate_tokens(""), 0);
    assert_eq!(estimate_tokens("abcd"), 1);
    assert_eq!(estimate_tokens("abcde"), 2);
    assert_eq!(estimate_tokens("a".repeat(400).as_str()), 100);
}

#[test]
fn catalog_rejects_duplicate_fact_ids() {
    let a = project("project-a");
    let facts = vec![
        ContextFact::new("dup", a.clone(), FactKind::ExtendedNote, "one"),
        ContextFact::new("dup", a, FactKind::ExtendedNote, "two"),
    ];
    assert!(ContextCatalog::new(facts).is_err());
}
