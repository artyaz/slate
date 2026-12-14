//! SLA-87 acceptance checks: continuity handoff between chunks and
//! bounded section-local repair of injected contradictions.

use slate_domain::*;
use std::collections::{BTreeMap, BTreeSet};

fn pose(character_id: &str, side: ScreenSide, x: f64, facing: &str) -> CharacterPoseState {
    CharacterPoseState {
        character_id: character_id.to_string(),
        location_id: "loc:engine-room".to_string(),
        screen_side: side,
        position: [x, 0.0, 0.0],
        facing: facing.to_string(),
        pose_label: "standing".to_string(),
    }
}

fn prop_state(prop_id: &str, holder: &str, label: &str, present: bool) -> PropState {
    PropState {
        prop_id: prop_id.to_string(),
        holder_or_location: holder.to_string(),
        state_label: label.to_string(),
        present,
    }
}

fn bible() -> PinnedProductionBible {
    let mut poses = BTreeMap::new();
    poses.insert(
        "char:mara".to_string(),
        pose("char:mara", ScreenSide::Left, -2.0, "right"),
    );
    poses.insert(
        "char:theo".to_string(),
        pose("char:theo", ScreenSide::Right, 2.0, "left"),
    );
    let mut props = BTreeMap::new();
    props.insert(
        "prop:brass-key".to_string(),
        prop_state("prop:brass-key", "char:mara", "held", true),
    );
    props.insert(
        "prop:lantern".to_string(),
        prop_state("prop:lantern", "loc:engine-room", "lit", true),
    );
    let mut facts = BTreeMap::new();
    facts.insert("valve".to_string(), "closed".to_string());
    facts.insert("door".to_string(), "shut".to_string());
    PinnedProductionBible {
        setup: SetupChunk::untimed(),
        entities: vec![
            ChunkBibleEntity {
                entity_id: "char:mara".to_string(),
                kind: BibleEntityKind::Character,
                label: "Mara".to_string(),
            },
            ChunkBibleEntity {
                entity_id: "char:theo".to_string(),
                kind: BibleEntityKind::Character,
                label: "Theo".to_string(),
            },
            ChunkBibleEntity {
                entity_id: "prop:brass-key".to_string(),
                kind: BibleEntityKind::Prop,
                label: "Brass key".to_string(),
            },
            ChunkBibleEntity {
                entity_id: "prop:lantern".to_string(),
                kind: BibleEntityKind::Prop,
                label: "Lantern".to_string(),
            },
            ChunkBibleEntity {
                entity_id: "loc:engine-room".to_string(),
                kind: BibleEntityKind::Location,
                label: "Engine room".to_string(),
            },
        ],
        initial_facts: facts,
        initial_poses: poses,
        initial_prop_states: props,
        initial_unresolved_threads: BTreeSet::from(["thread:open-valve".to_string()]),
    }
}

fn planned_chunk(index: u32, start: u32, end: u32, beat_ids: Vec<&str>) -> PlannedChunk {
    PlannedChunk {
        chunk_id: ChunkId::new(index),
        index,
        beat_ids: beat_ids.iter().map(|s| s.to_string()).collect(),
        frame_range: FrameRange::new(start, end).unwrap(),
        estimated_tokens: 10,
        dialogue_words: 5,
        estimated_shots: 1,
        complexity_score: 5,
        location_changes: 0,
        unique_cast_ids: BTreeSet::from(["char:mara".to_string()]),
        planned_model_calls: 1,
        split_reason: SplitReason::BudgetLimit,
        entry_state: BTreeMap::new(),
        exit_state: BTreeMap::new(),
    }
}

/// A real 3-chunk adaptive plan: chunk:1 (beats 1a,1b), chunk:2
/// (2a,2b), chunk:3 (3a), anchored to a validated timeline.
fn three_chunk_plan() -> ChunkPlan {
    let fps = Fps::new(24).unwrap();
    let beat = |id: &str, start: u32, end: u32| {
        BeatSegment::new(
            BeatId::new(id.to_string()).unwrap(),
            FrameRange::new(start, end).unwrap(),
        )
    };
    let timed = vec![
        TimedChunk::new(
            ChunkId::new(1),
            1,
            FrameRange::new(0, 60).unwrap(),
            vec![beat("beat:1a", 0, 30), beat("beat:1b", 30, 60)],
            BTreeMap::new(),
            BTreeMap::new(),
            0,
        )
        .unwrap(),
        TimedChunk::new(
            ChunkId::new(2),
            2,
            FrameRange::new(60, 120).unwrap(),
            vec![beat("beat:2a", 60, 90), beat("beat:2b", 90, 120)],
            BTreeMap::new(),
            BTreeMap::new(),
            0,
        )
        .unwrap(),
        TimedChunk::new(
            ChunkId::new(3),
            3,
            FrameRange::new(120, 180).unwrap(),
            vec![beat("beat:3a", 120, 180)],
            BTreeMap::new(),
            BTreeMap::new(),
            0,
        )
        .unwrap(),
    ];
    ChunkPlan {
        setup: SetupChunk::untimed(),
        chunks: vec![
            planned_chunk(1, 0, 60, vec!["beat:1a", "beat:1b"]),
            planned_chunk(2, 60, 120, vec!["beat:2a", "beat:2b"]),
            planned_chunk(3, 120, 180, vec!["beat:3a"]),
        ],
        validated_timeline: ShortTimeline::new(fps, timed).unwrap(),
    }
}

fn chunk(index: u32) -> ChunkId {
    ChunkId::timed(index).unwrap()
}

/// Builds a clean draft continuing `previous_handoff`: entry state
/// copied exactly, one unique dialogue line, exit handoff promised
/// by the request. Chunk 1 additionally opens the valve in its exit
/// facts (an in-chunk change, which the next entry must carry).
fn clean_draft(request: &ChunkWriterRequest) -> ChunkDraft {
    let prev = &request.previous_handoff;
    let idx = request.planned_chunk.chunk_id.index();
    let line_text = match idx {
        1 => "Hold the valve open.",
        2 => "Key is turning now.",
        _ => "Steam is clear.",
    };
    let mut ending_facts = prev.ending_facts.clone();
    if idx == 1 {
        ending_facts.insert("valve".to_string(), "open".to_string());
    }
    ChunkDraft {
        chunk_id: request.planned_chunk.chunk_id,
        covered_beat_ids: request.planned_chunk.beat_ids.clone(),
        entry_facts: prev.ending_facts.clone(),
        entry_poses: prev.character_poses.clone(),
        entry_prop_states: prev.prop_states.clone(),
        entry_unresolved_threads: prev.unresolved_threads.clone(),
        has_screen_transition: false,
        referenced_props: prev
            .prop_states
            .iter()
            .filter(|(_, s)| s.present)
            .map(|(id, _)| id.clone())
            .collect(),
        referenced_characters: prev.character_poses.keys().cloned().collect(),
        dialogue_lines: vec![ChunkDialogueLine {
            line_id: format!("line:{idx}-1"),
            speaker_id: "char:mara".to_string(),
            text: line_text.to_string(),
            beat_id: request.planned_chunk.beat_ids[0].clone(),
            is_intentional_callback: false,
        }],
        exit_handoff: ContinuityHandoff {
            ending_facts,
            character_poses: prev.character_poses.clone(),
            prop_states: prev.prop_states.clone(),
            unresolved_threads: prev.unresolved_threads.clone(),
            next_required_beat_id: request.expected_next_beat_id.clone(),
        },
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Clean,
    /// Chunk 2 attempt 1 injects all three contradictions.
    InjectTripleOnce,
    /// Chunk 2 always drops prop:brass-key.
    AlwaysDropKeyOnChunk2,
    /// Chunk 1 invents an unpinned prop in its exit handoff once.
    InventUnpinnedExitPropOnce,
}

struct FakeWriter {
    behavior: Behavior,
    calls: BTreeMap<ChunkId, usize>,
    seen_previous: Vec<(ChunkId, ContinuityHandoff)>,
}

impl FakeWriter {
    fn new(behavior: Behavior) -> Self {
        Self {
            behavior,
            calls: BTreeMap::new(),
            seen_previous: Vec::new(),
        }
    }
    fn calls_for(&self, chunk_id: ChunkId) -> usize {
        self.calls.get(&chunk_id).copied().unwrap_or(0)
    }
}

impl ChunkScriptWriter for FakeWriter {
    fn write_chunk(
        &mut self,
        request: &ChunkWriterRequest,
    ) -> Result<ChunkDraft, ChunkContinuityError> {
        let chunk_id = request.planned_chunk.chunk_id;
        *self.calls.entry(chunk_id).or_insert(0) += 1;
        self.seen_previous
            .push((chunk_id, request.previous_handoff.clone()));
        let mut draft = clean_draft(request);
        let inject = match self.behavior {
            Behavior::Clean => false,
            Behavior::InjectTripleOnce => chunk_id == chunk(2) && request.attempt == 1,
            Behavior::AlwaysDropKeyOnChunk2 => chunk_id == chunk(2),
            Behavior::InventUnpinnedExitPropOnce => chunk_id == chunk(1) && request.attempt == 1,
        };
        if self.behavior == Behavior::InventUnpinnedExitPropOnce && inject {
            draft.exit_handoff.prop_states.insert(
                "prop:ghost-key".to_string(),
                prop_state("prop:ghost-key", "char:mara", "held", true),
            );
            return Ok(draft);
        }
        if inject {
            // (a) prop:brass-key disappears at chunk 2 entry.
            draft.entry_prop_states.remove("prop:brass-key");
            // (b) char:mara flips Left -> Right across the cut.
            let mara = draft
                .entry_poses
                .get_mut("char:mara")
                .expect("mara pose present");
            mara.screen_side = ScreenSide::Right;
            mara.position = [2.0, 0.0, 0.0];
            // (c) chunk 1's line repeats verbatim in chunk 2.
            draft.dialogue_lines[0].text = "Hold the valve open.".to_string();
        }
        Ok(draft)
    }
}

#[test]
fn injects_all_three_contradictions_and_repairs_only_chunk2() {
    let bible = bible();
    bible.validate().unwrap();
    let plan = three_chunk_plan();
    let mut writer = FakeWriter::new(Behavior::InjectTripleOnce);
    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let report = engine.execute(&mut writer, &bible, &plan).unwrap();

    assert_eq!(report.chunks.len(), 3);
    // Unaffected chunks called exactly once; chunk:2 retried once.
    assert_eq!(report.calls_for(chunk(1)), 1);
    assert_eq!(report.calls_for(chunk(2)), 2);
    assert_eq!(report.calls_for(chunk(3)), 1);
    assert_eq!(writer.calls_for(chunk(1)), 1);
    assert_eq!(writer.calls_for(chunk(2)), 2);
    assert_eq!(writer.calls_for(chunk(3)), 1);

    // All three kinds detected on chunk:2 attempt 1.
    assert_eq!(report.repair_history.len(), 1);
    let record = &report.repair_history[0];
    assert_eq!(record.chunk_id, chunk(2));
    assert_eq!(record.attempt, 1);
    assert!(record.has_kind(ContradictionKind::MissingProp));
    assert!(record.has_kind(ContradictionKind::ReversedCharacterPosition));
    assert!(record.has_kind(ContradictionKind::RepeatedLine));
    assert_eq!(record.contradictions.len(), 3);
    let missing = record
        .contradictions
        .iter()
        .find(|c| c.kind == ContradictionKind::MissingProp)
        .unwrap();
    assert_eq!(missing.subject_id, "prop:brass-key");

    // Chunk 3 ran once with chunk:2's verified exit handoff.
    let chunk2 = report.chunk(chunk(2)).unwrap();
    let chunk3 = report.chunk(chunk(3)).unwrap();
    assert_eq!(chunk3.entry_poses, chunk2.exit_handoff.character_poses);
    assert_eq!(chunk3.entry_prop_states, chunk2.exit_handoff.prop_states);
    assert_eq!(chunk3.entry_facts, chunk2.exit_handoff.ending_facts);
    // The repaired chunk 2 carries the key and Mara on the left.
    let chunk2_entry_key = chunk2
        .entry_prop_states
        .get("prop:brass-key")
        .expect("key restored on repair");
    assert!(chunk2_entry_key.present);
    assert_eq!(
        chunk2.entry_poses["char:mara"].screen_side,
        ScreenSide::Left
    );
    // Final chunk owes no next beat.
    assert_eq!(chunk3.exit_handoff.next_required_beat_id, None);
    // Whole draft set validates clean end to end.
    assert!(validate_all_boundaries(&bible, &plan, &report.chunks)
        .unwrap()
        .is_empty());
}

#[test]
fn stops_at_configured_repair_limit_and_retains_chunk1() {
    let bible = bible();
    let plan = three_chunk_plan();
    let mut writer = FakeWriter::new(Behavior::AlwaysDropKeyOnChunk2);
    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let err = engine.execute(&mut writer, &bible, &plan).unwrap_err();

    match &err {
        ChunkContinuityError::RepairLimitExceeded {
            chunk_id,
            attempts,
            remaining_contradictions,
            retained_valid_chunks,
        } => {
            assert_eq!(*chunk_id, chunk(2));
            // 1 initial call + 2 repairs, then stop.
            assert_eq!(*attempts, 3);
            assert_eq!(retained_valid_chunks, &vec![chunk(1)]);
            assert!(!remaining_contradictions.is_empty());
            assert!(remaining_contradictions
                .iter()
                .any(|c| c.kind == ContradictionKind::MissingProp
                    && c.subject_id == "prop:brass-key"));
        }
        other => panic!("expected RepairLimitExceeded, got {other:?}"),
    }
    assert_eq!(writer.calls_for(chunk(1)), 1);
    assert_eq!(writer.calls_for(chunk(2)), 3);
    assert_eq!(writer.calls_for(chunk(3)), 0);
}

#[test]
fn total_repair_limit_stops_before_per_chunk_limit() {
    let bible = bible();
    let plan = three_chunk_plan();
    let mut writer = FakeWriter::new(Behavior::AlwaysDropKeyOnChunk2);
    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::with_total(5, 1));
    let err = engine.execute(&mut writer, &bible, &plan).unwrap_err();
    match &err {
        ChunkContinuityError::RepairLimitExceeded {
            chunk_id, attempts, ..
        } => {
            assert_eq!(*chunk_id, chunk(2));
            // 1 initial call + the single permitted total repair.
            assert_eq!(*attempts, 2);
        }
        other => panic!("expected RepairLimitExceeded, got {other:?}"),
    }
    assert_eq!(writer.calls_for(chunk(2)), 2);
}

#[test]
fn zero_repair_happy_path_calls_each_chunk_once() {
    let bible = bible();
    let plan = three_chunk_plan();
    let mut writer = FakeWriter::new(Behavior::Clean);
    let report =
        execute_chunk_script(&mut writer, &bible, &plan, ChunkRepairPolicy::new(2)).unwrap();
    assert_eq!(report.total_writer_calls, 3);
    assert_eq!(report.total_repairs(), 0);
    assert!(report.repair_history.is_empty());
    for index in 1..=3 {
        assert_eq!(report.calls_for(chunk(index)), 1);
    }
    assert!(validate_all_boundaries(&bible, &plan, &report.chunks)
        .unwrap()
        .is_empty());
    // Chunk 1 entered from the bible initial handoff.
    let chunk1 = report.chunk(chunk(1)).unwrap();
    assert_eq!(chunk1.entry_facts, bible.initial_facts);
    assert_eq!(chunk1.entry_poses, bible.initial_poses);
    assert_eq!(chunk1.entry_prop_states, bible.initial_prop_states);
}

fn boundary_harness() -> (PinnedProductionBible, ContinuityHandoff, ChunkDraft) {
    // Previous handoff is a chunk:1-style exit naming beat:2a next.
    let bible = bible();
    let mut previous = bible.initial_handoff_with_next("beat:2a");
    previous
        .ending_facts
        .insert("valve".to_string(), "open".to_string());
    let request = ChunkWriterRequest {
        bible: bible.clone(),
        planned_chunk: planned_chunk(2, 60, 120, vec!["beat:2a", "beat:2b"]),
        is_final_chunk: false,
        expected_next_beat_id: Some("beat:3a".to_string()),
        previous_handoff: previous.clone(),
        prior_dialogue_lines: Vec::new(),
        repair_directives: Vec::new(),
        attempt: 1,
    };
    let draft = clean_draft(&request);
    (bible, previous, draft)
}

fn kinds(contradictions: &[BoundaryContradiction]) -> BTreeSet<ContradictionKind> {
    contradictions.iter().map(|c| c.kind).collect()
}

#[test]
fn boundary_detects_next_beat_fact_and_thread_mismatches() {
    let (bible, previous, mut draft) = boundary_harness();
    assert!(
        validate_chunk_boundary(&bible, &previous, &draft, &[], false, Some("beat:3a")).is_empty()
    );

    // NextBeatMismatch: previous exit names the wrong following beat.
    let mut wrong_prev = previous.clone();
    wrong_prev.next_required_beat_id = Some("beat:zzz".to_string());
    let found = validate_chunk_boundary(&bible, &wrong_prev, &draft, &[], false, Some("beat:3a"));
    assert!(kinds(&found).contains(&ContradictionKind::NextBeatMismatch));

    // NextBeatMismatch: final chunk exit still names a next beat.
    draft.exit_handoff.next_required_beat_id = Some("beat:3a".to_string());
    let found = validate_chunk_boundary(&bible, &previous, &draft, &[], false, None);
    assert!(kinds(&found).contains(&ContradictionKind::NextBeatMismatch));
    draft.exit_handoff.next_required_beat_id = Some("beat:3a".to_string());

    // FactMismatch: changed value plus an invented key.
    draft
        .entry_facts
        .insert("valve".to_string(), "shut".to_string());
    draft
        .entry_facts
        .insert("invented".to_string(), "x".to_string());
    let found = validate_chunk_boundary(&bible, &previous, &draft, &[], false, Some("beat:3a"));
    assert!(kinds(&found).contains(&ContradictionKind::FactMismatch));

    // DroppedUnresolvedThread at the same boundary.
    draft.entry_unresolved_threads.clear();
    let found = validate_chunk_boundary(&bible, &previous, &draft, &[], false, Some("beat:3a"));
    assert!(kinds(&found).contains(&ContradictionKind::DroppedUnresolvedThread));
    assert!(found.iter().any(|c| c.subject_id == "thread:open-valve"));
}

#[test]
fn boundary_detects_prop_state_unknown_prop_and_repeated_line_id() {
    let (bible, previous, mut draft) = boundary_harness();

    // PropStateMismatch: holder changes at the boundary.
    draft
        .entry_prop_states
        .get_mut("prop:brass-key")
        .unwrap()
        .holder_or_location = "char:theo".to_string();
    let found = validate_chunk_boundary(&bible, &previous, &draft, &[], false, Some("beat:3a"));
    assert!(kinds(&found).contains(&ContradictionKind::PropStateMismatch));

    // Unknown referenced prop collapses into MissingProp.
    let (_, _, mut draft) = boundary_harness();
    draft.referenced_props.insert("prop:ghost".to_string());
    let found = validate_chunk_boundary(&bible, &previous, &draft, &[], false, Some("beat:3a"));
    assert!(found
        .iter()
        .any(|c| c.kind == ContradictionKind::MissingProp && c.subject_id == "prop:ghost"));

    // RepeatedLine by reused line id, even with different text.
    let (_, _, draft) = boundary_harness();
    let prior = vec![ChunkDialogueLine {
        line_id: draft.dialogue_lines[0].line_id.clone(),
        speaker_id: "char:mara".to_string(),
        text: "An entirely different earlier line.".to_string(),
        beat_id: "beat:1a".to_string(),
        is_intentional_callback: false,
    }];
    let found = validate_chunk_boundary(&bible, &previous, &draft, &prior, false, Some("beat:3a"));
    assert!(kinds(&found).contains(&ContradictionKind::RepeatedLine));

    // The same text as an intentional callback is allowed.
    let (_, _, mut draft) = boundary_harness();
    draft.dialogue_lines[0].text = "Hold the valve open.".to_string();
    draft.dialogue_lines[0].is_intentional_callback = true;
    let prior = vec![ChunkDialogueLine {
        line_id: "line:1-1".to_string(),
        speaker_id: "char:mara".to_string(),
        text: "hold the valve open".to_string(),
        beat_id: "beat:1a".to_string(),
        is_intentional_callback: false,
    }];
    let found = validate_chunk_boundary(&bible, &previous, &draft, &prior, false, Some("beat:3a"));
    assert!(kinds(&found).is_empty(), "unexpected: {found:?}");
}

#[test]
fn rejects_setup_chunk_and_non_finite_positions() {
    let (_, _, mut draft) = boundary_harness();
    draft.chunk_id = ChunkId::SETUP;
    assert!(matches!(
        draft.validate(),
        Err(ChunkContinuityError::SetupChunkInTimedCut { .. })
    ));

    let bad = CharacterPoseState {
        character_id: "char:mara".to_string(),
        location_id: "loc:engine-room".to_string(),
        screen_side: ScreenSide::Left,
        position: [f64::NAN, 0.0, 0.0],
        facing: "right".to_string(),
        pose_label: "standing".to_string(),
    };
    assert!(matches!(
        bad.validate(),
        Err(ChunkContinuityError::NonFinitePosition { .. })
    ));
    assert!(matches!(
        CharacterPoseState::new(
            "char:mara".to_string(),
            "loc:engine-room".to_string(),
            ScreenSide::Left,
            [0.0, f64::INFINITY, 0.0],
            "right".to_string(),
            "standing".to_string(),
        ),
        Err(ChunkContinuityError::NonFinitePosition { .. })
    ));

    let mut bad_draft = boundary_harness().2;
    bad_draft.entry_poses.insert("char:mara".to_string(), bad);
    assert!(matches!(
        bad_draft.validate(),
        Err(ChunkContinuityError::NonFinitePosition { .. })
    ));
}

#[test]
fn rejects_unicode_separators_and_duplicate_bible_entities() {
    let mut line = ChunkDialogueLine {
        line_id: "line:x".to_string(),
        speaker_id: "char:mara".to_string(),
        text: "first\u{2028}second".to_string(),
        beat_id: "beat:2a".to_string(),
        is_intentional_callback: false,
    };
    assert!(matches!(
        line.validate(),
        Err(ChunkContinuityError::InvalidIdentifier { .. })
    ));
    line.text = "first\u{2029}second".to_string();
    assert!(matches!(
        line.validate(),
        Err(ChunkContinuityError::InvalidIdentifier { .. })
    ));

    let mut bible = bible();
    bible.entities.push(ChunkBibleEntity {
        entity_id: "char:mara".to_string(),
        kind: BibleEntityKind::Character,
        label: "Duplicate Mara".to_string(),
    });
    assert!(matches!(
        bible.validate(),
        Err(ChunkContinuityError::DuplicateEntityId { .. })
    ));
}

#[test]
fn repair_affected_chunk_retains_unaffected_drafts() {
    let bible = bible();
    let plan = three_chunk_plan();
    let mut writer = FakeWriter::new(Behavior::Clean);
    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let report = engine.execute(&mut writer, &bible, &plan).unwrap();
    let mut drafts = report.chunks.clone();
    let original_chunk1 = drafts[0].clone();
    let original_chunk3 = drafts[2].clone();

    // Post-edit damage confined to chunk:2 entry.
    drafts[1].entry_prop_states.remove("prop:brass-key");
    drafts[1]
        .entry_poses
        .get_mut("char:mara")
        .unwrap()
        .screen_side = ScreenSide::Right;

    let mut repair_writer = FakeWriter::new(Behavior::Clean);
    let outcome = engine
        .repair_affected_chunk(&mut repair_writer, &bible, &plan, &mut drafts, chunk(2))
        .unwrap();
    assert_eq!(outcome.writer_calls, 1);
    assert_eq!(repair_writer.calls_for(chunk(2)), 1);
    assert_eq!(repair_writer.calls_for(chunk(1)), 0);
    assert_eq!(repair_writer.calls_for(chunk(3)), 0);
    assert!(outcome
        .repair_history
        .iter()
        .any(|r| r.has_kind(ContradictionKind::MissingProp)));
    assert!(outcome
        .repair_history
        .iter()
        .any(|r| r.has_kind(ContradictionKind::ReversedCharacterPosition)));
    // Unaffected drafts retained exactly; set validates clean again.
    assert_eq!(drafts[0], original_chunk1);
    assert_eq!(drafts[2], original_chunk3);
    assert!(validate_all_boundaries(&bible, &plan, &drafts)
        .unwrap()
        .is_empty());
}

fn clean_draft_set() -> (PinnedProductionBible, ChunkPlan, Vec<ChunkDraft>) {
    let bible = bible();
    let plan = three_chunk_plan();
    let mut writer = FakeWriter::new(Behavior::Clean);
    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let report = engine.execute(&mut writer, &bible, &plan).unwrap();
    (bible, plan, report.chunks)
}

#[test]
fn repair_affected_chunk_does_not_noop_on_off_plan_beat_coverage() {
    let (bible, plan, mut drafts) = clean_draft_set();
    let original_chunk1 = drafts[0].clone();
    let original_chunk3 = drafts[2].clone();
    // Off-plan coverage: chunk:2 planned beats are [beat:2a, beat:2b].
    drafts[1].covered_beat_ids = vec!["beat:2a".to_string()];

    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let mut repair_writer = FakeWriter::new(Behavior::Clean);
    let outcome = engine
        .repair_affected_chunk(&mut repair_writer, &bible, &plan, &mut drafts, chunk(2))
        .unwrap();
    assert_eq!(
        outcome.writer_calls, 1,
        "off-plan beats must trigger repair, not no-op"
    );
    assert_eq!(repair_writer.calls_for(chunk(2)), 1);
    assert!(outcome
        .repair_history
        .iter()
        .any(|r| r.has_kind(ContradictionKind::CoveredBeatsMismatch)));
    assert_eq!(
        drafts[1].covered_beat_ids,
        vec!["beat:2a".to_string(), "beat:2b".to_string()]
    );
    assert_eq!(drafts[0], original_chunk1);
    assert_eq!(drafts[2], original_chunk3);
    assert!(validate_all_boundaries(&bible, &plan, &drafts)
        .unwrap()
        .is_empty());
}

#[test]
fn invented_exit_prop_is_rejected_and_not_propagated() {
    let bible = bible();
    let plan = three_chunk_plan();
    let mut writer = FakeWriter::new(Behavior::InventUnpinnedExitPropOnce);
    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let report = engine.execute(&mut writer, &bible, &plan).unwrap();
    assert_eq!(report.calls_for(chunk(1)), 2);
    assert!(report.repair_history.iter().any(|r| r
        .contradictions
        .iter()
        .any(|c| c.kind == ContradictionKind::MissingProp && c.subject_id == "prop:ghost-key")));
    let chunk1 = report.chunk(chunk(1)).unwrap();
    let chunk2 = report.chunk(chunk(2)).unwrap();
    assert!(!chunk1
        .exit_handoff
        .prop_states
        .contains_key("prop:ghost-key"));
    assert!(!chunk2.entry_prop_states.contains_key("prop:ghost-key"));
    assert!(validate_all_boundaries(&bible, &plan, &report.chunks)
        .unwrap()
        .is_empty());
}

#[test]
fn validate_all_boundaries_rejects_missing_planned_chunk() {
    let (bible, plan, drafts) = clean_draft_set();
    let incomplete: Vec<ChunkDraft> = drafts
        .iter()
        .filter(|d| d.chunk_id != chunk(2))
        .cloned()
        .collect();
    let err = validate_all_boundaries(&bible, &plan, &incomplete).unwrap_err();
    assert!(
        matches!(err, ChunkContinuityError::MissingChunk { chunk_id } if chunk_id == chunk(2)),
        "expected MissingChunk(chunk:2), got {err:?}"
    );

    // An extra non-planned chunk is likewise a clean error.
    let mut extra = drafts.clone();
    let mut stray = drafts[2].clone();
    stray.chunk_id = chunk(4);
    extra.push(stray);
    let err = validate_all_boundaries(&bible, &plan, &extra).unwrap_err();
    assert!(
        matches!(err, ChunkContinuityError::UnexpectedChunk { chunk_id } if chunk_id == chunk(4)),
        "expected UnexpectedChunk(chunk:4), got {err:?}"
    );
}

#[test]
fn repair_affected_chunk_repairs_downstream_contradiction_before_noop() {
    let (bible, plan, mut drafts) = clean_draft_set();
    let original_chunk1 = drafts[0].clone();
    let original_chunk2 = drafts[1].clone();
    let original_chunk3 = drafts[2].clone();
    // chunk:2 entry still satisfies prev -> chunk:2, but its exit
    // fact now contradicts chunk:3's entry (door is still shut there).
    drafts[1]
        .exit_handoff
        .ending_facts
        .insert("door".to_string(), "ajar".to_string());

    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let mut repair_writer = FakeWriter::new(Behavior::Clean);
    let outcome = engine
        .repair_affected_chunk(&mut repair_writer, &bible, &plan, &mut drafts, chunk(2))
        .unwrap();
    assert_eq!(
        outcome.writer_calls, 1,
        "downstream break must trigger targeted repair"
    );
    assert_eq!(repair_writer.calls_for(chunk(2)), 1);
    assert_eq!(repair_writer.calls_for(chunk(1)), 0);
    assert_eq!(repair_writer.calls_for(chunk(3)), 0);
    assert!(outcome
        .repair_history
        .iter()
        .any(|r| r.has_kind(ContradictionKind::FactMismatch)));
    assert_eq!(drafts[0], original_chunk1);
    assert_eq!(drafts[2], original_chunk3);
    assert_eq!(drafts[1], original_chunk2);
    assert!(validate_all_boundaries(&bible, &plan, &drafts)
        .unwrap()
        .is_empty());
}

#[test]
fn repair_affected_chunk_repairs_line_repeated_from_retained_chunk() {
    let (bible, plan, mut drafts) = clean_draft_set();
    let original_chunk1 = drafts[0].clone();
    let original_chunk3 = drafts[2].clone();
    // chunk:2 satisfies prev -> chunk:2, but repeats chunk:3's line.
    drafts[1].dialogue_lines[0].text = "Steam is clear.".to_string();

    let engine = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2));
    let mut repair_writer = FakeWriter::new(Behavior::Clean);
    let outcome = engine
        .repair_affected_chunk(&mut repair_writer, &bible, &plan, &mut drafts, chunk(2))
        .unwrap();
    assert_eq!(
        outcome.writer_calls, 1,
        "repeated line must trigger targeted repair"
    );
    assert!(outcome
        .repair_history
        .iter()
        .any(|r| r.has_kind(ContradictionKind::RepeatedLine)));
    assert_eq!(drafts[0], original_chunk1);
    assert_eq!(drafts[2], original_chunk3);
    assert_eq!(drafts[1].dialogue_lines[0].text, "Key is turning now.");
    assert!(validate_all_boundaries(&bible, &plan, &drafts)
        .unwrap()
        .is_empty());
}
