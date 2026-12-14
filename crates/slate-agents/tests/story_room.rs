//! SLA-81: global story room — director -> independent writers ->
//! pitch critic -> one versioned outline, replayed offline from
//! recorded outputs with the real pinned built-in skills.

use slate_agents::{
    run_story_room, validate_global_outline, ClaimCitation, CriticEvaluation, CriticScore,
    DirectorBriefOutput, NarrativeFact, OutlineBeat, PinnedSkillRefRecord,
    RecordedStoryRoomBackend, ShortFormat, StoryBrief, StoryRoomError, StoryRoomStage,
    StoryRoomStore, VerifiedFact, VersionedSkillRegistry, CRITIC_SKILL_ID, DIRECTOR_SKILL_ID,
    WRITER_SKILL_IDS,
};
use slate_domain::{ProjectId, RunId, ShortId};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn skills_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills")
}
fn registry() -> VersionedSkillRegistry {
    VersionedSkillRegistry::from_builtin_dir(&skills_dir())
        .expect("every real built-in skill package must load cleanly")
}
fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).expect("valid project id")
}
fn short(id: &str) -> ShortId {
    ShortId::new(id.to_string()).expect("valid short id")
}
fn run(id: &str) -> RunId {
    RunId::new(id.to_string()).expect("valid run id")
}
fn snapshot(reg: &VersionedSkillRegistry, p: &ProjectId) -> slate_agents::RunSkillSnapshot {
    reg.snapshot_for_run(p)
        .expect("snapshot captures built-in pins")
}
fn ref_for(snap: &slate_agents::RunSkillSnapshot, skill_id: &str) -> PinnedSkillRefRecord {
    PinnedSkillRefRecord::from_pinned(snap.pin_for(skill_id).expect("pin present"))
}

const ENDING_A: &str = "The flower opens slowly and holds its bloom.";
const ENDING_B: &str = "The five amber petals open fully and hold.";
const ENDING_C: &str = "Time reverses to the poised bead, then blooms.";

fn beat(id: &str, order: u32, summary: &str, dur: u32, outcome: &str) -> OutlineBeat {
    OutlineBeat {
        beat_id: id.to_string(),
        order,
        summary: summary.to_string(),
        duration_seconds: dur,
        outcome: outcome.to_string(),
        fact_ids: Vec::new(),
        claims: Vec::new(),
    }
}
fn fact(id: &str, key: &str, statement: &str) -> NarrativeFact {
    NarrativeFact {
        fact_id: id.to_string(),
        key: key.to_string(),
        statement: statement.to_string(),
        contradicts_fact_id: None,
    }
}
fn last_drop_cast() -> Vec<String> {
    vec!["cobalt bead".to_string(), "mechanical flower".to_string()]
}
fn last_drop_facts(prefix: &str) -> Vec<NarrativeFact> {
    vec![
        fact(
            &format!("{prefix}-bead"),
            "bead.start",
            "The cobalt bead balances above the chute.",
        ),
        fact(
            &format!("{prefix}-flower"),
            "flower.state",
            "The mechanical flower is closed.",
        ),
    ]
}

/// Three independent Last-Drop pitches; pitch-b (visual) is selected.
fn last_drop_pitches(snap: &slate_agents::RunSkillSnapshot) -> Vec<slate_agents::WriterPitch> {
    use slate_agents::WriterPitch;
    let mk = |pitch_id: &str,
              skill: &str,
              premise: &str,
              summary: &str,
              ending: &str,
              prefix: &str|
     -> WriterPitch {
        WriterPitch {
            pitch_id: pitch_id.to_string(),
            writer_skill_ref: ref_for(snap, skill),
            premise: premise.to_string(),
            summary: summary.to_string(),
            beats: vec![
                beat(
                    "b1",
                    1,
                    "Locked opening tableau; bead poised, flower closed.",
                    5,
                    "Bead poised above the chute; flower still closed.",
                ),
                beat(
                    "b2",
                    2,
                    "Bead rolls left-to-right into the basin with a click.",
                    5,
                    "Bead rests in the basin after contact.",
                ),
                beat(
                    &format!("{prefix}-b3"),
                    3,
                    "Response beat after contact.",
                    5,
                    ending,
                ),
            ],
            beat_order: vec!["b1".to_string(), "b2".to_string(), format!("{prefix}-b3")],
            narrative_facts: last_drop_facts(prefix),
            recurring_cast: last_drop_cast(),
            ending: ending.to_string(),
            alternate_endings: Vec::new(),
            duration_seconds: 15,
            claims: Vec::new(),
        }
    };
    vec![
        mk(
            "pitch-a",
            WRITER_SKILL_IDS[0],
            "The Last Drop as a quiet anticipation arc.",
            "NARRATIVE-SIBLING-MARKER-A",
            ENDING_A,
            "a",
        ),
        mk(
            "pitch-b",
            WRITER_SKILL_IDS[1],
            "The Last Drop as pure kinetic composition.",
            "VISUAL-SIBLING-MARKER-B",
            ENDING_B,
            "b",
        ),
        mk(
            "pitch-c",
            WRITER_SKILL_IDS[2],
            "The Last Drop told backwards from the bloom.",
            "EXPERIMENTAL-SIBLING-MARKER-C",
            ENDING_C,
            "c",
        ),
    ]
}

fn score(weighted: f64) -> CriticScore {
    CriticScore {
        clarity: 4,
        originality: 4,
        visual_storytelling: 4,
        feasibility: 4,
        continuity: 4,
        weighted_total: weighted,
    }
}
fn critic(selecting: &str) -> CriticEvaluation {
    let mut scores = BTreeMap::new();
    scores.insert("pitch-a".to_string(), score(3.0));
    scores.insert("pitch-b".to_string(), score(4.8));
    scores.insert("pitch-c".to_string(), score(2.5));
    let mut reasons = BTreeMap::new();
    reasons.insert(
        "pitch-a".to_string(),
        "Anticipation arc buries the contact beat.".to_string(),
    );
    reasons.insert(
        "pitch-c".to_string(),
        "Reversed structure risks hiding the causal payoff.".to_string(),
    );
    CriticEvaluation {
        selected_pitch_id: selecting.to_string(),
        rationale: "pitch-b stages cause, contact, and payoff most clearly within budget."
            .to_string(),
        scores,
        rejection_reasons: reasons,
        unsupported_claim_ids: Vec::new(),
        flagged_contradictions: Vec::new(),
    }
}
fn director(budget: u32) -> DirectorBriefOutput {
    DirectorBriefOutput {
        intent: "One small arrival wakes the flower in a single wordless arc.".to_string(),
        premise_constraints: vec![
            "Preserve left-to-right motion until basin contact.".to_string(),
            "Show the payoff visibly; never narrate it.".to_string(),
        ],
        duration_budget_seconds: budget,
        recurring_cast: last_drop_cast(),
        verified_facts: Vec::new(),
    }
}
fn narrative_brief() -> StoryBrief {
    StoryBrief {
        project_id: project("proj-last-drop"),
        short_id: short("short-last-drop"),
        run_id: run("run-1"),
        format: ShortFormat::NarrativeStory,
        premise: "The Last Drop: a cobalt bead rolls into a basin and wakes a mechanical flower."
            .to_string(),
        audience: "Viewers who enjoy concise tactile visual stories.".to_string(),
        duration_budget_seconds: 60,
        fps: 24,
        canon_refs: vec!["set:workshop-chute@1".to_string(), "bead@3".to_string()],
        verified_facts: Vec::new(),
    }
}
fn recorded_narrative(
    snap: &slate_agents::RunSkillSnapshot,
    pitches: Vec<slate_agents::WriterPitch>,
    evaluation: CriticEvaluation,
) -> RecordedStoryRoomBackend {
    let mut backend = RecordedStoryRoomBackend::new();
    backend.with_director(director(60));
    for (skill_id, pitch) in WRITER_SKILL_IDS.iter().zip(pitches) {
        backend.with_writer(skill_id, pitch);
    }
    backend.with_critic(evaluation);
    let _ = snap;
    backend
}

#[test]
fn narrative_replay_selects_one_outline_and_persists_rejections() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let pitches = last_drop_pitches(&snap);
    let selected_premise = pitches[1].premise.clone();
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();

    let artifact = run_story_room(&brief, &snap, &mut backend, &store)
        .expect("recorded narrative replay must succeed");

    // Exactly one selected premise, ending, and beat order.
    let outline = &artifact.outline;
    assert_eq!(outline.selected_pitch_id, "pitch-b");
    assert_eq!(outline.premise, selected_premise);
    assert_eq!(outline.ending, ENDING_B);
    assert_eq!(outline.beat_order, ["b1", "b2", "b-b3"]);
    assert_eq!(outline.duration_seconds, 15);
    assert!(
        outline.duration_seconds <= 60,
        "within brief budget (and the 300s ceiling)"
    );
    assert_eq!(outline.recurring_cast, last_drop_cast());
    assert_eq!(outline.narrative_facts.len(), 2);
    assert_eq!(outline.outline_version, 1);
    assert!(outline.content_hash.starts_with("sha256:") && outline.content_hash.len() == 71);
    assert_eq!(outline.content_hash, outline.compute_content_hash());
    assert_eq!(artifact.content_hash, artifact.compute_content_hash());
    assert_eq!(artifact.pinned_skill_refs.len(), 5);

    // Both non-winning pitches preserved with explicit rationale.
    assert_eq!(artifact.rejected_alternatives.len(), 2);
    let rejected_ids: Vec<&str> = artifact
        .rejected_alternatives
        .iter()
        .map(|r| r.pitch_id.as_str())
        .collect();
    assert_eq!(rejected_ids, ["pitch-a", "pitch-c"]);
    for rejected in &artifact.rejected_alternatives {
        assert!(!rejected.rejection_reason.trim().is_empty());
        assert!(!rejected.summary.trim().is_empty());
    }
    assert_eq!(
        artifact.rejected_alternatives[0].writer_skill_ref.skill_id,
        WRITER_SKILL_IDS[0]
    );
    assert_eq!(
        artifact.rejected_alternatives[1].writer_skill_ref.skill_id,
        WRITER_SKILL_IDS[2]
    );

    // Writer isolation: no writer prompt mentions a sibling pitch,
    // and every writer saw only the director output plus its own skill.
    let sibling_markers = [
        ("pitch-a", "NARRATIVE-SIBLING-MARKER-A"),
        ("pitch-b", "VISUAL-SIBLING-MARKER-B"),
        ("pitch-c", "EXPERIMENTAL-SIBLING-MARKER-C"),
    ];
    for (index, skill_id) in WRITER_SKILL_IDS.iter().enumerate() {
        let requests = backend.requests_for(StoryRoomStage::IndependentWriters, skill_id);
        assert_eq!(requests.len(), 1, "{skill_id} must run exactly once");
        let prompt = &requests[0].prompt;
        assert!(
            prompt.contains("One small arrival wakes the flower"),
            "director intent reaches {skill_id}"
        );
        for (marker_index, (pitch_id, marker)) in sibling_markers.iter().enumerate() {
            if marker_index != index {
                assert!(
                    !prompt.contains(pitch_id),
                    "{skill_id} prompt leaked {pitch_id}"
                );
                assert!(
                    !prompt.contains(marker),
                    "{skill_id} prompt leaked sibling pitch {pitch_id}"
                );
            }
        }
        let package = snap.resolve(skill_id).expect("pinned writer package");
        assert_eq!(requests[0].skill_instructions, package.instructions);
        assert_eq!(requests[0].skill_ref.skill_id, *skill_id);
    }
    // Director and critic ran with their exact pinned skills; the
    // critic prompt strips writer identity.
    let director_req = backend.requests_for(StoryRoomStage::CreativeDirector, DIRECTOR_SKILL_ID);
    assert_eq!(director_req.len(), 1);
    assert_eq!(
        director_req[0].skill_instructions,
        snap.resolve(DIRECTOR_SKILL_ID)
            .expect("director package")
            .instructions
    );
    let critic_req = backend.requests_for(StoryRoomStage::PitchCritic, CRITIC_SKILL_ID);
    assert_eq!(critic_req.len(), 1);
    assert!(critic_req[0].prompt.contains("pitch-b"));
    assert!(!critic_req[0].prompt.contains("slate.writer-visual"));

    // Persistence: JSONL and file round-trips reload the same artifact.
    let exported = store.export_jsonl(&brief.project_id).expect("export");
    let store2 = StoryRoomStore::new();
    assert_eq!(store2.import_jsonl(&exported).expect("import"), 1);
    assert_eq!(
        store2
            .get(&brief.project_id, &brief.short_id, &brief.run_id)
            .expect("reload"),
        artifact
    );
    let path = std::env::temp_dir().join(format!(
        "slate81-story-{}-{:?}.jsonl",
        std::process::id(),
        artifact.content_hash.len()
    ));
    store
        .save_to_file(&path, &brief.project_id)
        .expect("save file");
    let store3 = StoryRoomStore::new();
    assert_eq!(store3.load_from_file(&path).expect("load file"), 1);
    let _ = std::fs::remove_file(&path);

    // Handoff exposes exactly one versioned outline, no rejected endings.
    let handoff = store3
        .get_handoff(&brief.project_id, &brief.short_id, &brief.run_id)
        .expect("handoff");
    assert_eq!(handoff.outlines().len(), 1);
    assert_eq!(handoff.outline_version, 1);
    assert_eq!(handoff.content_hash, outline.content_hash);
    assert_eq!(handoff.ending(), ENDING_B);
    let handoff_json = serde_json::to_string(&handoff).expect("handoff serializes");
    assert!(
        !handoff_json.contains(ENDING_A),
        "rejected ending A must not reach local writers"
    );
    assert!(
        !handoff_json.contains(ENDING_C),
        "rejected ending C must not reach local writers"
    );
    assert!(!handoff_json.contains("rejected_alternatives"));
    validate_global_outline(&brief, &handoff.outline).expect("persisted outline revalidates");
}

#[test]
fn narrative_replay_hash_is_deterministic_across_runs() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut hashes = Vec::new();
    for _ in 0..2 {
        let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
        let store = StoryRoomStore::new();
        let artifact =
            run_story_room(&brief, &snap, &mut backend, &store).expect("replay succeeds");
        hashes.push((
            artifact.content_hash.clone(),
            artifact.outline.content_hash.clone(),
        ));
    }
    assert_eq!(
        hashes[0], hashes[1],
        "same recorded inputs must hash identically"
    );
}

fn explainer_facts() -> Vec<VerifiedFact> {
    vec![
        VerifiedFact {
            fact_id: "vf-input".into(),
            statement: "The cobalt bead is the input.".into(),
        },
        VerifiedFact {
            fact_id: "vf-contact".into(),
            statement: "Basin contact triggers the output.".into(),
        },
        VerifiedFact {
            fact_id: "vf-light".into(),
            statement: "One gauge segment lights after contact.".into(),
        },
    ]
}
fn explainer_brief() -> StoryBrief {
    StoryBrief {
        project_id: project("proj-gauge"),
        short_id: short("short-gauge"),
        run_id: run("run-1"),
        format: ShortFormat::Explainer,
        premise: "Input-to-Output Gauge: basin contact lights one gauge segment.".to_string(),
        audience: "First-time viewers.".to_string(),
        duration_budget_seconds: 60,
        fps: 24,
        canon_refs: vec!["bead@3".to_string(), "basin@1".to_string()],
        verified_facts: explainer_facts(),
    }
}
fn explainer_pitches(snap: &slate_agents::RunSkillSnapshot) -> Vec<slate_agents::WriterPitch> {
    let mut pitches = last_drop_pitches(snap);
    // pitch-a becomes the cited explainer winner.
    pitches[0].claims = vec![
        ClaimCitation {
            claim_id: "claim-input".into(),
            text: "The bead is the input.".into(),
            fact_id: Some("vf-input".into()),
        },
        ClaimCitation {
            claim_id: "claim-contact".into(),
            text: "Contact triggers output.".into(),
            fact_id: Some("vf-contact".into()),
        },
        ClaimCitation {
            claim_id: "claim-light".into(),
            text: "One segment lights.".into(),
            fact_id: Some("vf-light".into()),
        },
    ];
    pitches[0].beats[2].claims = vec![ClaimCitation {
        claim_id: "claim-beat-light".into(),
        text: "The segment lights after contact.".into(),
        fact_id: Some("vf-light".into()),
    }];
    pitches
}
fn recorded_explainer(
    snap: &slate_agents::RunSkillSnapshot,
    pitches: Vec<slate_agents::WriterPitch>,
) -> RecordedStoryRoomBackend {
    let mut backend = RecordedStoryRoomBackend::new();
    let mut d = director(60);
    d.verified_facts = explainer_facts();
    backend.with_director(d);
    for (skill_id, pitch) in WRITER_SKILL_IDS.iter().zip(pitches) {
        backend.with_writer(skill_id, pitch);
    }
    backend.with_critic(critic("pitch-a"));
    let _ = snap;
    backend
}

#[test]
fn explainer_replay_with_cited_claims_succeeds() {
    let reg = registry();
    let brief = explainer_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_explainer(&snap, explainer_pitches(&snap));
    let store = StoryRoomStore::new();
    let artifact = run_story_room(&brief, &snap, &mut backend, &store)
        .expect("fully cited explainer must succeed");
    assert_eq!(artifact.format, ShortFormat::Explainer);
    assert_eq!(artifact.outline.selected_pitch_id, "pitch-a");
    assert_eq!(artifact.outline.claims.len(), 3);
    assert_eq!(artifact.rejected_alternatives.len(), 2);
    validate_global_outline(&brief, &artifact.outline).expect("cited outline validates");
}

#[test]
fn explainer_unsupported_claims_fail_closed() {
    let reg = registry();
    let brief = explainer_brief();
    let snap = snapshot(&reg, &brief.project_id);

    // Missing citation on the selected pitch.
    let mut pitches = explainer_pitches(&snap);
    pitches[0].claims[0].fact_id = None;
    let mut backend = recorded_explainer(&snap, pitches);
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("uncited explainer claim must be rejected");
    assert!(
        matches!(err, StoryRoomError::UnsupportedClaim { ref claim_id, .. } if claim_id == "claim-input"),
        "unexpected error: {err}"
    );
    assert!(
        store.is_empty().expect("store readable"),
        "failed room must persist nothing"
    );

    // Unknown verified fact id on the selected pitch.
    let mut pitches = explainer_pitches(&snap);
    pitches[0].claims[1].fact_id = Some("vf-invented".to_string());
    let mut backend = recorded_explainer(&snap, pitches);
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("unknown-source explainer claim must be rejected");
    assert!(
        matches!(err, StoryRoomError::UnsupportedClaim { ref claim_id, .. } if claim_id == "claim-contact"),
        "unexpected error: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn contradictory_endings_fail_closed() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);

    // Ending contradicts the final beat outcome.
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].ending = "The flower stays shut forever.".to_string();
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("ending contradicting the final beat must be rejected");
    assert!(
        matches!(err, StoryRoomError::ContradictoryEnding { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));

    // Selected pitch smuggles in alternate endings.
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].alternate_endings = vec!["Or the bead rolls away instead.".to_string()];
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("alternate endings on the winner must be rejected");
    assert!(
        matches!(err, StoryRoomError::ContradictoryEnding { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn conflicting_narrative_facts_fail_closed() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);

    // Same fact key, different statements, inside the selected pitch.
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].narrative_facts.push(fact(
        "b-flower-2",
        "flower.state",
        "The mechanical flower is open.",
    ));
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("conflicting fact key must be rejected");
    assert!(
        matches!(err, StoryRoomError::ConflictingNarrativeFact { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));

    // Explicit contradicts_fact_id naming a fact in the same outline.
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].narrative_facts[1].contradicts_fact_id = Some("b-bead".to_string());
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("explicit fact contradiction must be rejected");
    assert!(
        matches!(err, StoryRoomError::ConflictingNarrativeFact { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn duration_budget_and_ceiling_fail_closed() {
    let reg = registry();
    let snap = snapshot(&reg, &project("proj-last-drop"));

    // Beats exceed the 60s brief budget.
    let brief = narrative_brief();
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].beats[0].duration_seconds = 20;
    pitches[1].beats[1].duration_seconds = 20;
    pitches[1].beats[2].duration_seconds = 21;
    pitches[1].duration_seconds = 61;
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("61s outline must exceed the 60s brief budget");
    assert!(
        matches!(
            err,
            StoryRoomError::DurationBudgetExceeded {
                total_seconds: 61,
                budget_seconds: 60
            }
        ),
        "unexpected: {err}"
    );

    // Beats exceed the 300s ceiling even with a 300s brief budget.
    let mut brief300 = narrative_brief();
    brief300.duration_budget_seconds = 300;
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].beats[0].duration_seconds = 100;
    pitches[1].beats[1].duration_seconds = 100;
    pitches[1].beats[2].duration_seconds = 101;
    pitches[1].duration_seconds = 301;
    let mut backend = RecordedStoryRoomBackend::new();
    backend.with_director(director(300));
    for (skill_id, pitch) in WRITER_SKILL_IDS.iter().zip(pitches) {
        backend.with_writer(skill_id, pitch);
    }
    backend.with_critic(critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief300, &snap, &mut backend, &store)
        .expect_err("301s outline must exceed the 300s ceiling");
    assert!(
        matches!(
            err,
            StoryRoomError::DurationBudgetExceeded {
                total_seconds: 301,
                budget_seconds: 300
            }
        ),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn missing_pin_and_cross_project_fail_closed() {
    // Snapshot missing the experimental writer pin.
    let dir = skills_dir();
    let partial = VersionedSkillRegistry::new();
    for rel in [
        "creative-director/skill.json",
        "writers-room/narrative-pitch/skill.json",
        "writers-room/visual-pitch/skill.json",
        "pitch-critic/skill.json",
    ] {
        partial
            .load_builtin_package_file(&dir.join(rel))
            .expect("subset packages load");
    }
    let brief = narrative_brief();
    let snap = snapshot(&partial, &brief.project_id);
    // Pitches are built against the full registry; the run must fail
    // at snapshot resolution before the backend is ever called.
    let full_snap = snapshot(&registry(), &brief.project_id);
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&full_snap), critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("snapshot without slate.writer-experimental must be rejected");
    assert!(
        matches!(err, StoryRoomError::MissingPinnedSkill { ref skill_id } if skill_id == WRITER_SKILL_IDS[2]),
        "unexpected: {err}"
    );

    // Snapshot captured for another project.
    let reg = registry();
    let foreign = snapshot(&reg, &project("proj-other"));
    let mut backend = recorded_narrative(&foreign, last_drop_pitches(&foreign), critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &foreign, &mut backend, &store)
        .expect_err("cross-project snapshot must be rejected");
    assert!(
        matches!(err, StoryRoomError::ProjectMismatch { .. }),
        "unexpected: {err}"
    );

    // Cross-project store lookup finds nothing.
    let snap2 = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_narrative(&snap2, last_drop_pitches(&snap2), critic("pitch-b"));
    let artifact =
        run_story_room(&brief, &snap2, &mut backend, &store).expect("owner run succeeds");
    let miss = store.get(&project("proj-other"), &brief.short_id, &brief.run_id);
    assert!(matches!(miss, Err(StoryRoomError::ArtifactNotFound { .. })));
    assert_eq!(
        store
            .get(&brief.project_id, &brief.short_id, &brief.run_id)
            .expect("owner lookup"),
        artifact
    );
}

#[test]
fn invalid_critic_scores_fail_closed() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);

    // NaN weighted total on the selected pitch.
    let mut evaluation = critic("pitch-b");
    evaluation
        .scores
        .get_mut("pitch-b")
        .expect("score")
        .weighted_total = f64::NAN;
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), evaluation);
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("NaN score must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidCritic { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));

    // Critic selects a pitch that does not exist.
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-z"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("unknown selected pitch must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidCritic { .. }),
        "unexpected: {err}"
    );
}

#[test]
fn store_import_rejects_duplicate_keys_and_tampered_hashes() {
    let store = StoryRoomStore::new();
    let err = store
        .import_jsonl("{\"project_id\":\"p\",\"project_id\":\"q\"}\n")
        .expect_err("duplicate JSON keys must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidArtifact { .. }),
        "unexpected: {err}"
    );

    // A tampered artifact (ending rewritten, hash stale) is rejected.
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
    let good = StoryRoomStore::new();
    run_story_room(&brief, &snap, &mut backend, &good).expect("seed artifact");
    let exported = good.export_jsonl(&brief.project_id).expect("export");
    let tampered = exported.replace(ENDING_B, "A completely different ending.");
    assert_ne!(tampered, exported);
    let err = store
        .import_jsonl(&tampered)
        .expect_err("tampered artifact hash must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidArtifact { .. }),
        "unexpected: {err}"
    );
    // The untampered export still imports cleanly.
    assert_eq!(store.import_jsonl(&exported).expect("clean import"), 1);
}

#[test]
fn writer_pitch_structural_validation_rejects_bad_beats() {
    let reg = registry();
    let snap = snapshot(&reg, &project("proj-last-drop"));
    let mut pitches = last_drop_pitches(&snap);

    // Duplicate beat orders.
    pitches[0].beats[1].order = 1;
    let err = slate_agents::validate_writer_pitch(&pitches[0], WRITER_SKILL_IDS[0])
        .expect_err("duplicate beat order must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidBeatOrder { .. }),
        "unexpected: {err}"
    );

    // Beat order list disagrees with the order fields.
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].beat_order = vec!["b2".to_string(), "b1".to_string(), "b-b3".to_string()];
    let err = slate_agents::validate_writer_pitch(&pitches[1], WRITER_SKILL_IDS[1])
        .expect_err("mismatched beat_order must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidBeatOrder { .. }),
        "unexpected: {err}"
    );

    // Pitch submitted under the wrong writer skill.
    let pitches = last_drop_pitches(&snap);
    let err = slate_agents::validate_writer_pitch(&pitches[0], WRITER_SKILL_IDS[1])
        .expect_err("wrong writer skill must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidPitch { .. }),
        "unexpected: {err}"
    );
}

#[test]
fn director_invented_verified_fact_is_rejected_and_cannot_support_claims() {
    let reg = registry();
    let brief = explainer_brief();
    let snap = snapshot(&reg, &brief.project_id);

    // Director invents a verified fact and the winning writer cites it.
    let mut pitches = explainer_pitches(&snap);
    pitches[0].claims[0].fact_id = Some("vf-invented".to_string());
    let mut d = director(60);
    d.verified_facts = explainer_facts();
    d.verified_facts.push(VerifiedFact {
        fact_id: "vf-invented".to_string(),
        statement: "The director made this up.".to_string(),
    });
    let mut backend = RecordedStoryRoomBackend::new();
    backend.with_director(d);
    for (skill_id, pitch) in WRITER_SKILL_IDS.iter().zip(pitches) {
        backend.with_writer(skill_id, pitch);
    }
    backend.with_critic(critic("pitch-a"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("director-invented verified fact must be rejected cleanly");
    assert!(
        matches!(err, StoryRoomError::InvalidDirectorBrief { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));

    // Altering a brief fact's statement is likewise rejected.
    let mut pitches = explainer_pitches(&snap);
    pitches[0].claims[0].fact_id = Some("vf-invented".to_string());
    let mut d = director(60);
    d.verified_facts = vec![VerifiedFact {
        fact_id: "vf-input".to_string(),
        statement: "A completely different statement.".to_string(),
    }];
    let mut backend = RecordedStoryRoomBackend::new();
    backend.with_director(d);
    for (skill_id, pitch) in WRITER_SKILL_IDS.iter().zip(pitches) {
        backend.with_writer(skill_id, pitch);
    }
    backend.with_critic(critic("pitch-a"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("director-altered verified fact must be rejected");
    assert!(
        matches!(err, StoryRoomError::ConflictingNarrativeFact { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn store_rejects_hash_valid_but_semantically_invalid_artifacts() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
    let seed = StoryRoomStore::new();
    let good = run_story_room(&brief, &snap, &mut backend, &seed).expect("seed artifact");

    // Empty beats with a recomputed, matching hash.
    let mut invalid = good.clone();
    invalid.outline.beats.clear();
    invalid.outline.beat_order.clear();
    invalid.outline.duration_seconds = 0;
    invalid.outline.finalize_content_hash();
    invalid.finalize_content_hash();
    let store = StoryRoomStore::new();
    let err = store
        .save(&invalid)
        .expect_err("empty-beat outline must be rejected by save");
    assert!(
        matches!(err, StoryRoomError::InvalidBeatOrder { .. }),
        "unexpected: {err}"
    );
    let line = serde_json::to_string(&invalid).expect("serialize");
    assert!(store.import_jsonl(&format!("{line}\n")).is_err());
    assert!(store.is_empty().expect("store readable"));

    // Contradictory ending with a recomputed, matching hash.
    let mut invalid = good.clone();
    invalid.outline.ending = "The flower stays shut forever.".to_string();
    invalid.outline.finalize_content_hash();
    invalid.finalize_content_hash();
    let store = StoryRoomStore::new();
    assert!(
        store.save(&invalid).is_err(),
        "contradictory ending must be rejected by save"
    );
    let line = serde_json::to_string(&invalid).expect("serialize");
    assert!(store.import_jsonl(&format!("{line}\n")).is_err());
    assert!(store.is_empty().expect("store readable"));

    // Uncited explainer claim with a recomputed, matching hash.
    let ebrief = explainer_brief();
    let esnap = snapshot(&reg, &ebrief.project_id);
    let mut backend = recorded_explainer(&esnap, explainer_pitches(&esnap));
    let eseed = StoryRoomStore::new();
    let good_explainer =
        run_story_room(&ebrief, &esnap, &mut backend, &eseed).expect("explainer seed");
    let mut invalid = good_explainer;
    invalid.outline.claims[0].fact_id = None;
    invalid.outline.finalize_content_hash();
    invalid.finalize_content_hash();
    let store = StoryRoomStore::new();
    let err = store
        .save(&invalid)
        .expect_err("uncited explainer claim must be rejected by save");
    assert!(
        matches!(err, StoryRoomError::UnsupportedClaim { .. }),
        "unexpected: {err}"
    );
    let line = serde_json::to_string(&invalid).expect("serialize");
    assert!(store.import_jsonl(&format!("{line}\n")).is_err());
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn director_tighter_budget_caps_writer_outline() {
    let reg = registry();
    let brief = narrative_brief(); // 60s brief budget
    let snap = snapshot(&reg, &brief.project_id);
    let mut pitches = last_drop_pitches(&snap);
    for beat in &mut pitches[1].beats {
        beat.duration_seconds = 15;
    }
    pitches[1].duration_seconds = 45;
    let mut backend = RecordedStoryRoomBackend::new();
    backend.with_director(director(30)); // Director tightens to 30s.
    for (skill_id, pitch) in WRITER_SKILL_IDS.iter().zip(pitches) {
        backend.with_writer(skill_id, pitch);
    }
    backend.with_critic(critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("45s outline must exceed the 30s director budget");
    assert!(
        matches!(
            err,
            StoryRoomError::DurationBudgetExceeded {
                total_seconds: 45,
                budget_seconds: 30
            }
        ),
        "unexpected: {err}"
    );
    // Writers were prompted with the effective 30s budget, not 60s.
    let writer_reqs = backend.requests_for(StoryRoomStage::IndependentWriters, WRITER_SKILL_IDS[1]);
    assert_eq!(writer_reqs.len(), 1);
    assert!(
        writer_reqs[0]
            .prompt
            .contains("Duration budget: 30 seconds"),
        "writer prompt must carry the director-tightened budget: {}",
        writer_reqs[0].prompt
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn concurrent_runs_assign_distinct_sequential_outline_versions() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let store = StoryRoomStore::new();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for index in 0..2 {
            let snap = snap.clone();
            let store_ref = &store;
            let mut thread_brief = brief.clone();
            thread_brief.run_id = run(&format!("run-concurrent-{}", index + 1));
            handles.push(scope.spawn(move || {
                let mut backend =
                    recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
                run_story_room(&thread_brief, &snap, &mut backend, store_ref)
            }));
        }
        let mut versions: Vec<u64> = handles
            .into_iter()
            .map(|h| {
                h.join()
                    .expect("thread panicked")
                    .expect("concurrent run must succeed")
                    .outline
                    .outline_version
            })
            .collect();
        versions.sort_unstable();
        assert_eq!(versions, [1, 2], "distinct sequential versions expected");
    });
    assert_eq!(store.len().expect("store readable"), 2);
}

#[test]
fn failed_jsonl_import_commits_nothing() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
    let seed = StoryRoomStore::new();
    run_story_room(&brief, &snap, &mut backend, &seed).expect("seed artifact");
    let exported = seed.export_jsonl(&brief.project_id).expect("export");

    // Line 1 valid, line 2 malformed: line 1 must not be committed.
    let store = StoryRoomStore::new();
    let raw = format!("{exported}{{bad json}}\n");
    let err = store
        .import_jsonl(&raw)
        .expect_err("malformed second line must fail the whole import");
    assert!(
        matches!(err, StoryRoomError::InvalidArtifact { .. }),
        "unexpected: {err}"
    );
    assert!(
        store.is_empty().expect("store readable"),
        "line 1 must not be committed when line 2 fails"
    );
    assert!(store
        .get(&brief.project_id, &brief.short_id, &brief.run_id)
        .is_err());

    // Line 1 valid, line 2 a conflicting duplicate: still nothing committed.
    let store = StoryRoomStore::new();
    let raw = format!("{exported}{exported}");
    assert!(store.import_jsonl(&raw).is_err());
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn export_jsonl_orders_by_outline_version_and_round_trips() {
    let reg = registry();
    let snap = snapshot(&reg, &project("proj-last-drop"));
    let store = StoryRoomStore::new();

    // run-z saves first (v1), then run-a (v2): run_id order would put
    // v2 before v1, version order must win in the export.
    for run_id in ["run-z", "run-a"] {
        let mut brief = narrative_brief();
        brief.run_id = run(run_id);
        let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
        run_story_room(&brief, &snap, &mut backend, &store).expect("seed run succeeds");
    }
    assert_eq!(store.len().expect("store readable"), 2);

    let exported = store
        .export_jsonl(&project("proj-last-drop"))
        .expect("export");
    let exported_runs: Vec<String> = exported
        .lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).expect("valid line");
            value["run_id"].as_str().expect("run_id").to_string()
        })
        .collect();
    assert_eq!(
        exported_runs,
        ["run-z", "run-a"],
        "export must list versions in ascending outline_version order"
    );

    // The export always round-trips cleanly through import_jsonl.
    let fresh = StoryRoomStore::new();
    assert_eq!(fresh.import_jsonl(&exported).expect("clean import"), 2);
    assert_eq!(
        fresh
            .get(
                &project("proj-last-drop"),
                &short("short-last-drop"),
                &run("run-z")
            )
            .expect("v1 reloads")
            .outline
            .outline_version,
        1
    );
    assert_eq!(
        fresh
            .get(
                &project("proj-last-drop"),
                &short("short-last-drop"),
                &run("run-a")
            )
            .expect("v2 reloads")
            .outline
            .outline_version,
        2
    );
}

#[test]
fn version_max_import_rejected_cleanly() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
    let seed = StoryRoomStore::new();
    let good = run_story_room(&brief, &snap, &mut backend, &seed).expect("seed artifact");

    let mut invalid = good.clone();
    invalid.outline.outline_version = u64::MAX;
    invalid.outline.finalize_content_hash();
    invalid.finalize_content_hash();

    let store = StoryRoomStore::new();
    let err = store
        .save(&invalid)
        .expect_err("outline_version u64::MAX must be rejected by save");
    assert!(
        matches!(err, StoryRoomError::VersionExhausted { .. }),
        "unexpected: {err}"
    );
    let line = serde_json::to_string(&invalid).expect("serialize");
    let err = store
        .import_jsonl(&format!("{line}\n"))
        .expect_err("outline_version u64::MAX must be rejected by import");
    assert!(
        matches!(err, StoryRoomError::VersionExhausted { .. }),
        "unexpected: {err}"
    );
    assert!(
        store.is_empty().expect("store readable"),
        "rejected MAX artifact must not be persisted"
    );
    let err = validate_global_outline(&brief, &invalid.outline)
        .expect_err("outline_version u64::MAX must be rejected by validate_global_outline");
    assert!(
        matches!(err, StoryRoomError::VersionExhausted { .. }),
        "unexpected: {err}"
    );
    // Allocation from an empty store is unaffected and checked.
    assert_eq!(
        store
            .next_outline_version(&brief.project_id, &brief.short_id)
            .expect("next version allocates"),
        1
    );
}

#[test]
fn top_level_claim_shape_validated_like_beat_claims() {
    let reg = registry();
    let ebrief = explainer_brief();
    let esnap = snapshot(&reg, &ebrief.project_id);
    let mut backend = recorded_explainer(&esnap, explainer_pitches(&esnap));
    let eseed = StoryRoomStore::new();
    let good_explainer =
        run_story_room(&ebrief, &esnap, &mut backend, &eseed).expect("explainer seed");

    // Empty top-level claim text: citation support alone would pass
    // (fact_id is valid), so only the shape helper can reject this.
    let mut invalid = good_explainer.clone();
    invalid.outline.claims[0].text = String::new();
    invalid.outline.finalize_content_hash();
    invalid.finalize_content_hash();
    let err = validate_global_outline(&ebrief, &invalid.outline)
        .expect_err("empty top-level claim text must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidPitch { .. }),
        "unexpected: {err}"
    );
    let store = StoryRoomStore::new();
    assert!(store.save(&invalid).is_err());
    let line = serde_json::to_string(&invalid).expect("serialize");
    assert!(store.import_jsonl(&format!("{line}\n")).is_err());
    assert!(store.is_empty().expect("store readable"));

    // Multi-line top-level claim text is malformed shape too.
    let mut invalid = good_explainer.clone();
    invalid.outline.claims[0].text = "line one\nline two".to_string();
    invalid.outline.finalize_content_hash();
    invalid.finalize_content_hash();
    assert!(validate_global_outline(&ebrief, &invalid.outline).is_err());

    // Narrative top-level claim with empty text and no citation.
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
    let seed = StoryRoomStore::new();
    let good = run_story_room(&brief, &snap, &mut backend, &seed).expect("narrative seed");
    let mut invalid = good;
    invalid.outline.claims = vec![ClaimCitation {
        claim_id: "claim-empty".to_string(),
        text: String::new(),
        fact_id: None,
    }];
    invalid.outline.finalize_content_hash();
    invalid.finalize_content_hash();
    let store = StoryRoomStore::new();
    let err = store
        .save(&invalid)
        .expect_err("empty narrative top-level claim must be rejected by save");
    assert!(
        matches!(err, StoryRoomError::InvalidPitch { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn writer_pitch_provenance_mismatch_rejected() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);

    // Right skill_id, wrong version: validate_writer_pitch alone would
    // accept this, exact pinned-ref provenance must reject it.
    let mut pitches = last_drop_pitches(&snap);
    pitches[1].writer_skill_ref.version = "9.9.9-foreign".to_string();
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("writer pitch with foreign skill version must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidPitch { ref reason } if reason.contains("does not match the exact pinned skill ref")),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));

    // Right skill_id and version, wrong content hash.
    let mut pitches = last_drop_pitches(&snap);
    pitches[0].writer_skill_ref.content_hash = format!("sha256:{}", "0".repeat(64));
    let mut backend = recorded_narrative(&snap, pitches, critic("pitch-b"));
    let store = StoryRoomStore::new();
    let err = run_story_room(&brief, &snap, &mut backend, &store)
        .expect_err("writer pitch with foreign skill hash must be rejected");
    assert!(
        matches!(err, StoryRoomError::InvalidPitch { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}

#[test]
fn rejected_alternatives_validation_in_store() {
    let reg = registry();
    let brief = narrative_brief();
    let snap = snapshot(&reg, &brief.project_id);
    let mut backend = recorded_narrative(&snap, last_drop_pitches(&snap), critic("pitch-b"));
    let seed = StoryRoomStore::new();
    let good = run_story_room(&brief, &snap, &mut backend, &seed).expect("seed artifact");

    let rehash = |artifact: &mut slate_agents::StoryRoomArtifact| {
        artifact.outline.finalize_content_hash();
        artifact.finalize_content_hash();
    };
    let assert_rejected = |mut invalid: slate_agents::StoryRoomArtifact, label: &str| {
        rehash(&mut invalid);
        let store = StoryRoomStore::new();
        assert!(
            store.save(&invalid).is_err(),
            "{label} must be rejected by save"
        );
        let line = serde_json::to_string(&invalid).expect("serialize");
        assert!(
            store.import_jsonl(&format!("{line}\n")).is_err(),
            "{label} must be rejected by import"
        );
        assert!(store.is_empty().expect("store readable"), "{label}");
    };

    // Selected pitch also recorded as rejected.
    let mut invalid = good.clone();
    invalid.rejected_alternatives[0].pitch_id = "pitch-b".to_string();
    assert_rejected(invalid, "selected pitch as rejected alternative");

    // Duplicate rejected pitch id.
    let mut invalid = good.clone();
    invalid.rejected_alternatives[1].pitch_id = invalid.rejected_alternatives[0].pitch_id.clone();
    assert_rejected(invalid, "duplicate rejected pitch id");

    // Empty summary / empty rejection reason.
    let mut invalid = good.clone();
    invalid.rejected_alternatives[0].summary = String::new();
    assert_rejected(invalid, "empty rejected summary");
    let mut invalid = good.clone();
    invalid.rejected_alternatives[0].rejection_reason = "  ".to_string();
    assert_rejected(invalid, "empty rejection reason");

    // Rejected writer ref not exactly a pinned writer ref.
    let mut invalid = good.clone();
    invalid.rejected_alternatives[0].writer_skill_ref.version = "9.9.9-foreign".to_string();
    assert_rejected(invalid, "unpinned rejected writer ref");

    // Two rejected pitches claiming the same writer.
    let mut invalid = good.clone();
    invalid.rejected_alternatives[1].writer_skill_ref =
        invalid.rejected_alternatives[0].writer_skill_ref.clone();
    assert_rejected(invalid, "duplicate rejected writer");

    // Missing coverage: one non-selected writer has no record (3 writer
    // pins, only 1 rejected alternative instead of 2).
    let mut invalid = good.clone();
    invalid.rejected_alternatives.pop();
    rehash(&mut invalid);
    let store = StoryRoomStore::new();
    let err = store
        .save(&invalid)
        .expect_err("uncovered non-selected writer must be rejected");
    assert!(
        matches!(err, StoryRoomError::MissingRejectedAlternative { .. }),
        "unexpected: {err}"
    );
    assert!(store.is_empty().expect("store readable"));
}
