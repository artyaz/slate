//! SLA-59 acceptance checks for adaptive complexity-based chunk planning.

use slate_domain::*;
use std::collections::BTreeMap;

fn beat(id: &str, start: u32, end: u32) -> OutlineBeat {
    OutlineBeat {
        beat_id: id.to_string(),
        scene_id: "scene-1".to_string(),
        location_id: "loc-a".to_string(),
        frame_range: FrameRange::new(start, end).unwrap(),
        dialogue_turn_group: None,
        estimated_context_tokens: 10,
        dialogue_word_count: 0,
        cast_ids: Vec::new(),
        estimated_shots: 1,
        shot_complexity_score: 5,
        is_natural_boundary_after: false,
        entry_state: BTreeMap::new(),
        exit_state: BTreeMap::new(),
    }
}

fn budget(
    tokens: u32,
    complexity: u32,
    dialogue: u32,
    locations: u32,
    calls: u32,
) -> ChunkPlanningBudget {
    ChunkPlanningBudget {
        max_context_tokens_per_chunk: tokens,
        max_complexity_per_chunk: complexity,
        max_dialogue_words_per_chunk: dialogue,
        max_location_changes_per_chunk: locations,
        max_model_calls_per_chunk: calls,
    }
}

fn outline(beats: Vec<OutlineBeat>, budget: ChunkPlanningBudget) -> StoryOutlineInput {
    StoryOutlineInput {
        fps: Fps::new(24).unwrap(),
        beats,
        budget,
    }
}

fn ids(plan: &ChunkPlan) -> Vec<Vec<String>> {
    plan.chunks.iter().map(|c| c.beat_ids.clone()).collect()
}

#[test]
fn dense_scene_splits_while_simple_scene_stays_intact() {
    let dense = |id: &str, start: u32, end: u32| {
        let mut b = beat(id, start, end);
        b.estimated_context_tokens = 80;
        b.dialogue_word_count = 40;
        b.cast_ids = vec![
            "cast:a".to_string(),
            "cast:b".to_string(),
            "cast:c".to_string(),
        ];
        b.estimated_shots = 6;
        b.shot_complexity_score = 20;
        b
    };
    let d4 = {
        let mut b = dense("beat:d4", 180, 240);
        b.is_natural_boundary_after = true;
        b
    };
    let simple = |id: &str, start: u32, end: u32| {
        let mut b = beat(id, start, end);
        b.scene_id = "scene-2".to_string();
        b.location_id = "loc-b".to_string();
        b.dialogue_word_count = 5;
        b.cast_ids = vec!["cast:a".to_string()];
        b
    };
    let input = outline(
        vec![
            dense("beat:d1", 0, 60),
            dense("beat:d2", 60, 120),
            dense("beat:d3", 120, 180),
            d4,
            simple("beat:s1", 240, 300),
            simple("beat:s2", 300, 360),
            simple("beat:s3", 360, 420),
        ],
        budget(160, 200, 100, 2, 4),
    );
    let plan = plan_chunks(&input).unwrap();

    // Dense scene: two chunks. Simple scene: one intact chunk.
    assert_eq!(
        ids(&plan),
        vec![
            vec!["beat:d1", "beat:d2"],
            vec!["beat:d3", "beat:d4"],
            vec!["beat:s1", "beat:s2", "beat:s3"],
        ]
    );
    // Uneven durations summing to the exact total: no fixed-length slicing.
    let lens: Vec<u32> = plan.chunks.iter().map(|c| c.frame_count()).collect();
    assert_eq!(lens, vec![120, 120, 180]);
    assert_eq!(lens.iter().sum::<u32>(), 420);
    assert_ne!(lens[0], lens[2]);
    // Frame ranges are contiguous and match the validated timeline.
    assert_eq!(plan.chunks[0].frame_range, FrameRange::new(0, 120).unwrap());
    assert_eq!(
        plan.chunks[1].frame_range,
        FrameRange::new(120, 240).unwrap()
    );
    assert_eq!(
        plan.chunks[2].frame_range,
        FrameRange::new(240, 420).unwrap()
    );
    assert_eq!(plan.validated_timeline.total_frames(), 420);
    assert_eq!(plan.validated_timeline.chunk_count(), 3);
    for (planned, timed) in plan.chunks.iter().zip(plan.validated_timeline.chunks()) {
        assert_eq!(planned.chunk_id, timed.chunk_id());
        assert_eq!(planned.frame_range, timed.frame_range());
    }
    assert_eq!(plan.setup.chunk_id(), ChunkId::setup());
    assert_eq!(plan.setup.frame_range(), None);
    assert_eq!(plan.setup.screen_time_frames(), 0);
    // Every multi-beat chunk fits every budget cap.
    for chunk in &plan.chunks {
        assert!(chunk.estimated_tokens <= 160, "tokens {chunk:?}");
        assert!(chunk.dialogue_words <= 100, "dialogue {chunk:?}");
        assert!(chunk.complexity_score <= 200, "complexity {chunk:?}");
        assert!(chunk.location_changes <= 2, "locations {chunk:?}");
        assert!(chunk.planned_model_calls <= 4, "calls {chunk:?}");
    }
}

#[test]
fn every_beat_appears_exactly_once_in_order() {
    let mut beats: Vec<OutlineBeat> = (0..9)
        .map(|i| beat(&format!("beat:b{i}"), i * 30, (i + 1) * 30))
        .collect();
    for b in &mut beats {
        b.estimated_context_tokens = 40;
    }
    beats[8].is_natural_boundary_after = true;
    let input = outline(beats, budget(100, 10_000, 10_000, 10, 10));
    let outline_ids: Vec<String> = input.beats.iter().map(|b| b.beat_id.clone()).collect();
    let plan = plan_chunks(&input).unwrap();
    assert!(plan.every_beat_present_once(&outline_ids));
    let flattened: Vec<String> = plan
        .chunks
        .iter()
        .flat_map(|c| c.beat_ids.iter().cloned())
        .collect();
    assert_eq!(flattened, outline_ids);
    assert_eq!(plan.total_frames(), 270);
    assert_eq!(plan.validated_timeline.total_frames(), 270);
    // Chunk ids are sequential chunk:1..=N and setup stays untimed.
    for (i, chunk) in plan.chunks.iter().enumerate() {
        let expected = u32::try_from(i).unwrap() + 1;
        assert_eq!(chunk.chunk_id, ChunkId::timed(expected).unwrap());
        assert_eq!(chunk.index, expected);
    }
}

#[test]
fn dialogue_turn_coherence_backtracks_before_exchange() {
    let mut intro = beat("beat:intro", 0, 60);
    intro.estimated_context_tokens = 50;
    intro.dialogue_word_count = 10;
    let mut ex1 = beat("beat:ex1", 60, 120);
    ex1.estimated_context_tokens = 30;
    ex1.dialogue_word_count = 20;
    ex1.dialogue_turn_group = Some("exchange-1".to_string());
    let mut ex2 = beat("beat:ex2", 120, 180);
    ex2.estimated_context_tokens = 30;
    ex2.dialogue_word_count = 20;
    ex2.dialogue_turn_group = Some("exchange-1".to_string());
    let mut outro = beat("beat:outro", 180, 240);
    outro.estimated_context_tokens = 10;

    let input = outline(
        vec![intro, ex1, ex2, outro],
        budget(100, 10_000, 10_000, 10, 10),
    );
    let plan = plan_chunks(&input).unwrap();
    // Adding ex2 to [intro, ex1] would exceed the token budget and slicing
    // after ex1 would cut exchange-1, so the planner backtracks to before it.
    assert_eq!(plan.chunks[0].beat_ids, vec!["beat:intro"]);
    assert_eq!(
        plan.chunks[0].split_reason,
        SplitReason::DialogueTurnBoundary
    );
    assert_eq!(
        plan.chunks[1].beat_ids,
        vec!["beat:ex1", "beat:ex2", "beat:outro"]
    );
    // The whole exchange stays together in one chunk.
    let exchange_chunk = plan
        .chunks
        .iter()
        .find(|c| c.beat_ids.contains(&"beat:ex1".to_string()))
        .unwrap();
    assert!(exchange_chunk.beat_ids.contains(&"beat:ex2".to_string()));
}

#[test]
fn location_changes_trigger_splits_at_location_boundaries() {
    let locs = ["loc-a", "loc-b", "loc-a", "loc-b"];
    let beats: Vec<OutlineBeat> = locs
        .iter()
        .enumerate()
        .map(|(i, loc)| {
            let mut b = beat(&format!("beat:l{i}"), i as u32 * 60, (i as u32 + 1) * 60);
            b.location_id = (*loc).to_string();
            b
        })
        .collect();
    let input = outline(beats, budget(10_000, 10_000, 10_000, 1, 10));
    let plan = plan_chunks(&input).unwrap();
    assert_eq!(
        ids(&plan),
        vec![vec!["beat:l0", "beat:l1"], vec!["beat:l2", "beat:l3"]]
    );
    assert_eq!(plan.chunks[0].split_reason, SplitReason::LocationChange);
    assert_eq!(plan.chunks[0].location_changes, 1);

    // Same-location low-density beats stay grouped in one chunk.
    let beats: Vec<OutlineBeat> = (0..4)
        .map(|i| beat(&format!("beat:s{i}"), i * 60, (i + 1) * 60))
        .collect();
    let input = outline(beats, budget(10_000, 10_000, 10_000, 1, 10));
    let plan = plan_chunks(&input).unwrap();
    assert_eq!(plan.chunks.len(), 1);
    assert_eq!(plan.chunks[0].beat_ids.len(), 4);
    assert_eq!(plan.chunks[0].location_changes, 0);
    assert_eq!(plan.chunks[0].split_reason, SplitReason::EndOfOutline);
}

#[test]
fn multiple_model_calls_per_chunk_without_affecting_duration() {
    let make = |shots_each: u32| {
        let mut beats = Vec::new();
        for i in 0..2 {
            let mut b = beat(&format!("beat:m{i}"), i * 60, (i + 1) * 60);
            b.cast_ids = vec!["cast:a".to_string()];
            b.estimated_shots = shots_each;
            b.shot_complexity_score = 10;
            beats.push(b);
        }
        outline(beats, budget(10_000, 10_000, 10_000, 10, 3))
    };
    let complex = plan_chunks(&make(6)).unwrap();
    assert_eq!(complex.chunks.len(), 1);
    // 12 shots at 4 shots per call needs 3 calls, within the cap of 3.
    assert_eq!(complex.chunks[0].planned_model_calls, 3);
    assert!(complex.chunks[0].planned_model_calls > 1);
    assert!(complex.chunks[0].planned_model_calls <= 3);

    let simple = plan_chunks(&make(1)).unwrap();
    assert_eq!(simple.chunks[0].planned_model_calls, 1);
    // Duration derives only from frames and fps, never from call counts.
    assert_eq!(complex.validated_timeline.total_frames(), 120);
    assert_eq!(
        complex.validated_timeline.total_frames(),
        simple.validated_timeline.total_frames()
    );
    assert_eq!(complex.validated_timeline.duration_ms(), 5_000);
    assert_eq!(simple.validated_timeline.duration_ms(), 5_000);

    // A single beat over the token cap is covered by multiple calls.
    let mut big = beat("beat:big", 0, 120);
    big.estimated_context_tokens = 150;
    let input = outline(vec![big], budget(100, 10_000, 10_000, 10, 2));
    let plan = plan_chunks(&input).unwrap();
    assert_eq!(plan.chunks.len(), 1);
    assert_eq!(plan.chunks[0].planned_model_calls, 2);
    assert_eq!(plan.chunks[0].estimated_tokens, 150);
    assert_eq!(plan.validated_timeline.total_frames(), 120);
}

#[test]
fn last_drop_three_beat_benchmark_plans_cleanly() {
    let state = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    };
    let bead = "balanced above chute at [-0.82, 0.62, 0]";
    let flower = "drooping, petal opening angle 0 deg";
    let mut b1 = beat("beat:bead-waits", 0, 120);
    b1.estimated_context_tokens = 60;
    b1.entry_state = state(&[("bead@3", bead), ("flower@1", flower)]);
    b1.exit_state = state(&[("bead@3", bead), ("flower@1", flower)]);
    let mut b2 = beat("beat:bead-travels", 120, 240);
    b2.estimated_context_tokens = 60;
    b2.entry_state = state(&[("bead@3", bead), ("flower@1", flower)]);
    b2.exit_state = state(&[
        ("bead@3", "resting in basin at [0.62, -0.56, 0]"),
        ("flower@1", flower),
    ]);
    let mut b3 = beat("beat:petals-open", 240, 360);
    b3.estimated_context_tokens = 60;
    b3.is_natural_boundary_after = true;
    b3.entry_state = state(&[
        ("bead@3", "resting in basin at [0.62, -0.56, 0]"),
        ("flower@1", flower),
    ]);
    b3.exit_state = state(&[
        ("bead@3", "resting in basin at [0.62, -0.56, 0]"),
        ("flower@1", "open, petal opening angle 80 deg"),
    ]);

    let input = outline(vec![b1, b2, b3], budget(120, 10_000, 10_000, 10, 10));
    let plan = plan_chunks(&input).unwrap();
    assert_eq!(
        ids(&plan),
        vec![
            vec!["beat:bead-waits", "beat:bead-travels"],
            vec!["beat:petals-open"],
        ]
    );
    assert_eq!(plan.chunks[0].frame_range, FrameRange::new(0, 240).unwrap());
    assert_eq!(
        plan.chunks[1].frame_range,
        FrameRange::new(240, 360).unwrap()
    );
    assert_eq!(plan.validated_timeline.total_frames(), 360);
    assert_eq!(plan.validated_timeline.duration_secs(), 15);
    assert_eq!(plan.validated_timeline.duration_ms(), 15_000);
    assert_eq!(plan.setup.chunk_id(), ChunkId::setup());
    assert!(!plan.setup.has_screen_time());
    // Continuity carries across the planned boundary verbatim.
    assert_eq!(
        plan.chunks[1].entry_state.get("bead@3").map(String::as_str),
        Some("resting in basin at [0.62, -0.56, 0]")
    );
    assert_eq!(plan.chunks[0].exit_state, plan.chunks[1].entry_state);
}

#[test]
fn oversize_dialogue_group_splits_mid_group_without_dropping_beats() {
    let mut beats = Vec::new();
    for i in 0..3 {
        let mut b = beat(&format!("beat:g{i}"), i * 60, (i + 1) * 60);
        b.estimated_context_tokens = 60;
        b.dialogue_turn_group = Some("exchange-big".to_string());
        beats.push(b);
    }
    // The whole group (180 tokens) exceeds the 100-token cap.
    let input = outline(beats, budget(100, 10_000, 10_000, 10, 10));
    let plan = plan_chunks(&input).unwrap();
    assert_eq!(plan.chunks.len(), 3);
    assert_eq!(
        plan.chunks[0].split_reason,
        SplitReason::DialogueGroupExceeded
    );
    let outline_ids = vec![
        "beat:g0".to_string(),
        "beat:g1".to_string(),
        "beat:g2".to_string(),
    ];
    assert!(plan.every_beat_present_once(&outline_ids));
    assert_eq!(plan.validated_timeline.total_frames(), 180);
}

#[test]
fn rejection_cases() {
    let generous = budget(10_000, 10_000, 10_000, 10, 10);

    // Empty outline.
    let err = plan_chunks(&outline(vec![], generous)).unwrap_err();
    assert!(matches!(err, ChunkPlanError::EmptyOutline), "{err:?}");

    // Duplicate beat ids.
    let dup = outline(
        vec![beat("beat:x", 0, 60), beat("beat:x", 60, 120)],
        generous,
    );
    let err = plan_chunks(&dup).unwrap_err();
    assert!(
        matches!(err, ChunkPlanError::DuplicateBeatId { .. }),
        "{err:?}"
    );

    // Gap in frame ranges.
    let gap = outline(
        vec![beat("beat:a", 0, 60), beat("beat:b", 61, 120)],
        generous,
    );
    let err = plan_chunks(&gap).unwrap_err();
    assert!(matches!(err, ChunkPlanError::Gap { .. }), "{err:?}");

    // Overlap in frame ranges.
    let overlap = outline(
        vec![beat("beat:a", 0, 60), beat("beat:b", 59, 120)],
        generous,
    );
    let err = plan_chunks(&overlap).unwrap_err();
    assert!(matches!(err, ChunkPlanError::Overlap { .. }), "{err:?}");

    // Non-zero start is a gap from frame 0.
    let nonzero = outline(vec![beat("beat:a", 1, 120)], generous);
    let err = plan_chunks(&nonzero).unwrap_err();
    assert!(matches!(err, ChunkPlanError::Gap { .. }), "{err:?}");

    // One frame over 300 seconds at 24 fps (7,201 > 7,200).
    let over = outline(vec![beat("beat:a", 0, 7_201)], generous);
    let err = plan_chunks(&over).unwrap_err();
    assert!(
        matches!(
            err,
            ChunkPlanError::DurationExceeded {
                total_frames: 7_201,
                fps: 24,
                max_frames: 7_200
            }
        ),
        "{err:?}"
    );

    // Exactly 300 seconds passes.
    let exact = outline(vec![beat("beat:a", 0, 7_200)], generous);
    assert!(plan_chunks(&exact).is_ok());

    // Zero in any budget cap.
    for zeroed in [
        budget(0, 100, 100, 100, 100),
        budget(100, 0, 100, 100, 100),
        budget(100, 100, 0, 100, 100),
        budget(100, 100, 100, 0, 100),
        budget(100, 100, 100, 100, 0),
    ] {
        let input = outline(vec![beat("beat:a", 0, 60)], zeroed);
        let err = plan_chunks(&input).unwrap_err();
        assert!(matches!(err, ChunkPlanError::ZeroBudget { .. }), "{err:?}");
    }

    // A single beat that even the allowed model calls cannot cover.
    let mut big = beat("beat:big", 0, 120);
    big.estimated_context_tokens = 150;
    let input = outline(vec![big], budget(100, 10_000, 10_000, 10, 1));
    let err = plan_chunks(&input).unwrap_err();
    assert!(
        matches!(
            err,
            ChunkPlanError::BeatExceedsBudget {
                required_model_calls: 2,
                max_model_calls_per_chunk: 1,
                ..
            }
        ),
        "{err:?}"
    );

    // Empty and multiline identifiers.
    let mut bad = beat("", 0, 60);
    let err = plan_chunks(&outline(vec![bad.clone()], generous)).unwrap_err();
    assert!(
        matches!(err, ChunkPlanError::EmptyIdentifier { .. }),
        "{err:?}"
    );
    bad.beat_id = "beat:a\nbeat:b".to_string();
    let err = plan_chunks(&outline(vec![bad], generous)).unwrap_err();
    assert!(
        matches!(err, ChunkPlanError::InvalidIdentifier { .. }),
        "{err:?}"
    );
}
