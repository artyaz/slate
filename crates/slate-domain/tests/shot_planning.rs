//! SLA-88 acceptance checks: turning approved scripts into timed
//! camera and shot plans that compile into the edit timeline.

use slate_domain::*;
use std::collections::BTreeSet;

fn range(start: u32, end: u32) -> FrameRange {
    FrameRange::new(start, end).unwrap()
}
fn fps(v: u32) -> Fps {
    Fps::new(v).unwrap()
}
fn chunk(index: u32) -> ChunkId {
    ChunkId::timed(index).unwrap()
}
fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

fn catalog() -> PinnedEntityCatalog {
    PinnedEntityCatalog::new(
        ids(&["set:workshop-chute"]),
        ids(&["cast:flower"]),
        ids(&[]),
        ids(&["bead@3", "chute@2", "basin@1", "flower@1"]),
        ids(&["speaker:narrator"]),
    )
    .unwrap()
}

fn policy() -> CameraDirectionPolicy {
    CameraDirectionPolicy::new(CameraSide::Left, ScreenDirection::LeftToRight, 0.0, true).unwrap()
}

fn action(
    id: &str,
    description: &str,
    assets: &[&str],
    actors: &[&str],
    direction: ScreenDirection,
) -> ScriptAction {
    ScriptAction::new(
        id.to_string(),
        description.to_string(),
        ids(assets),
        ids(actors),
        direction,
    )
}

/// The Last Drop as an approved three-chunk script at 24 fps: the bead
/// waits, rolls left-to-right into the basin (contact cue at absolute
/// frame 228), and the flower blooms and holds.
fn last_drop_script() -> ApprovedScript {
    let chunks = vec![
        ApprovedChunkScript::new(
            chunk(1),
            range(0, 120),
            vec![ApprovedBeatScript::new(
                "beat:bead-waits".to_string(),
                chunk(1),
                "set:workshop-chute".to_string(),
                range(0, 120),
                vec![action(
                    "action:bead-waits",
                    "Cobalt bead waits balanced above the chute",
                    &["bead@3", "chute@2"],
                    &[],
                    ScreenDirection::Stationary,
                )],
                vec![],
            )],
        ),
        ApprovedChunkScript::new(
            chunk(2),
            range(120, 240),
            vec![
                ApprovedBeatScript::new(
                    "beat:bead-roll".to_string(),
                    chunk(2),
                    "set:workshop-chute".to_string(),
                    range(120, 228),
                    vec![action(
                        "action:bead-rolls",
                        "Bead rolls left to right down the chute",
                        &["bead@3", "chute@2", "basin@1"],
                        &[],
                        ScreenDirection::LeftToRight,
                    )],
                    vec![],
                ),
                ApprovedBeatScript::new(
                    "beat:bead-lands".to_string(),
                    chunk(2),
                    "set:workshop-chute".to_string(),
                    range(228, 240),
                    vec![action(
                        "action:bead-contact",
                        "Bead lands and rests in the basin",
                        &["bead@3", "basin@1"],
                        &[],
                        ScreenDirection::LeftToRight,
                    )],
                    vec![ScriptLineCue::new(
                        "cue:contact-click".to_string(),
                        "speaker:narrator".to_string(),
                        "Click.".to_string(),
                        range(108, 114),
                    )],
                ),
            ],
        ),
        ApprovedChunkScript::new(
            chunk(3),
            range(240, 360),
            vec![
                ApprovedBeatScript::new(
                    "beat:flower-blooms".to_string(),
                    chunk(3),
                    "set:workshop-chute".to_string(),
                    range(240, 336),
                    vec![action(
                        "action:flower-blooms",
                        "Five-petaled flower unfolds to bloom",
                        &["flower@1", "basin@1"],
                        &["cast:flower"],
                        ScreenDirection::Stationary,
                    )],
                    vec![],
                ),
                ApprovedBeatScript::new(
                    "beat:bloom-hold".to_string(),
                    chunk(3),
                    "set:workshop-chute".to_string(),
                    range(336, 360),
                    vec![action(
                        "action:bloom-hold",
                        "Final bloom pose held still",
                        &["flower@1"],
                        &["cast:flower"],
                        ScreenDirection::Stationary,
                    )],
                    vec![ScriptLineCue::new(
                        "cue:bloom-line".to_string(),
                        "speaker:narrator".to_string(),
                        "It bloomed.".to_string(),
                        range(100, 110),
                    )],
                ),
            ],
        ),
    ];
    ApprovedScript::from_chunks(
        ShortId::new("short:last-drop".to_string()).unwrap(),
        fps(24),
        chunks,
    )
    .unwrap()
}

fn planned() -> (ApprovedScript, PinnedEntityCatalog, ShotPlan) {
    let script = last_drop_script();
    let catalog = catalog();
    let role: &dyn ShotPlanRole = &DeterministicStoryboardPlanner::new();
    assert_eq!(role.role_name(), "deterministic-storyboard-planner");
    let plan = role.plan_shot_plan(&script, &catalog, &policy()).unwrap();
    (script, catalog, plan)
}

fn shot_mut<'a>(plan: &'a mut ShotPlan, shot_id: &str) -> &'a mut PlannedShot {
    plan.chunks
        .iter_mut()
        .flat_map(|c| c.shots.iter_mut())
        .find(|s| s.shot_id == shot_id)
        .unwrap_or_else(|| panic!("shot {shot_id} exists"))
}

fn compile(
    script: &ApprovedScript,
    catalog: &PinnedEntityCatalog,
    plan: &ShotPlan,
) -> Result<CompiledShotTimeline, ShotPlanError> {
    validate_and_compile_shot_plan(script, catalog, plan)
}

#[test]
fn end_to_end_last_drop_compiles_with_direction_and_coverage() {
    let (script, catalog, plan) = planned();
    assert_eq!(plan.chunk_count(), 3);
    assert_eq!(plan.shot_count(), 5);
    assert_eq!(plan.fps, fps(24));
    assert_eq!(plan.total_frames(), 360);
    // One shot per beat, planner ids in timeline order.
    let shot_ids: Vec<&str> = plan
        .shots_in_timeline_order()
        .iter()
        .map(|s| s.shot_id.as_str())
        .collect();
    assert_eq!(
        shot_ids,
        vec!["shot:1-1", "shot:2-1", "shot:2-2", "shot:3-1", "shot:3-2"]
    );
    assert_eq!(
        plan.shots_in_timeline_order()[0].framing,
        CameraFraming::Establishing
    );
    // Camera direction is left-to-right on every cut.
    for shot in plan.shots_in_timeline_order() {
        assert_eq!(shot.camera_side, CameraSide::Left);
        assert_eq!(shot.screen_direction, ScreenDirection::LeftToRight);
        assert_eq!(shot.axis_heading_deg, 0.0);
        assert!(shot.lens_mm.is_finite() && shot.lens_mm > 0.0);
        assert!(shot.camera_position.iter().all(|v| v.is_finite()));
        assert!(shot.camera_target.iter().all(|v| v.is_finite()));
        assert!(!shot.asset_ids.is_empty());
        assert!(!shot.beat_ids.is_empty());
    }

    let compiled = compile(&script, &catalog, &plan).unwrap();
    let edit = &compiled.edit_timeline;
    assert_eq!(edit.total_frames, script.total_frames());
    assert_eq!(edit.total_frames, 360);
    assert_eq!(edit.fps, fps(24));
    assert_eq!(edit.short_id.as_str(), "short:last-drop");
    assert_eq!(edit.source_chunk_ids, vec![chunk(1), chunk(2), chunk(3)]);
    let spans: Vec<(u32, u32)> = edit
        .shots
        .iter()
        .map(|s| (s.absolute_range.start(), s.absolute_range.end()))
        .collect();
    assert_eq!(
        spans,
        vec![(0, 120), (120, 228), (228, 240), (240, 336), (336, 360)]
    );
    // Every timed chunk covered exactly once; local ranges tile chunks.
    for c in &plan.chunks {
        let mut cursor = 0;
        for shot in c.sorted_shots() {
            assert_eq!(shot.local_frame_range.start(), cursor);
            cursor = shot.local_frame_range.end();
        }
        assert_eq!(cursor, c.frame_count());
    }
    // Cuts between consecutive shots, all hard cuts.
    assert_eq!(edit.transitions.len(), 4);
    assert!(edit
        .transitions
        .iter()
        .all(|t| t.kind == TransitionKind::Cut && t.duration_frames == 0));
    // Line cues preserved at exact absolute frames (contact at 228).
    let cues: Vec<(&str, u32, u32)> = edit
        .voice_cues
        .iter()
        .map(|c| {
            (
                c.cue_id.as_str(),
                c.absolute_range.start(),
                c.absolute_range.end(),
            )
        })
        .collect();
    assert_eq!(
        cues,
        vec![
            ("cue:contact-click", 228, 234),
            ("cue:bloom-line", 340, 350)
        ]
    );
    // Every action has a visible shot; every asset/location/speaker resolves.
    let covered: BTreeSet<&str> = plan
        .shots_in_timeline_order()
        .iter()
        .flat_map(|s| s.covered_action_ids.iter().map(String::as_str))
        .collect();
    assert_eq!(
        covered,
        BTreeSet::from([
            "action:bead-waits",
            "action:bead-rolls",
            "action:bead-contact",
            "action:flower-blooms",
            "action:bloom-hold",
        ])
    );
    for shot in plan.shots_in_timeline_order() {
        assert!(catalog.has_location(&shot.location_id));
        for asset in &shot.asset_ids {
            assert!(
                catalog.has_asset(asset) || catalog.has_cast_member(asset),
                "asset {asset} resolves"
            );
        }
        for cue in &shot.line_cues {
            assert!(catalog.has_speaker(&cue.speaker_id));
        }
    }
    assert_eq!(compiled.shot_plan, plan);
}

#[test]
fn camera_direction_reversal_across_cuts_is_rejected() {
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-2").camera_side = CameraSide::Right;
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::CameraDirectionReversed {
            previous_shot_id: "shot:2-1".to_string(),
            shot_id: "shot:2-2".to_string(),
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-1").screen_direction = ScreenDirection::RightToLeft;
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::CameraDirectionReversed {
            previous_shot_id: "shot:1-1".to_string(),
            shot_id: "shot:2-1".to_string(),
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-1").axis_heading_deg = 180.0;
    assert!(matches!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::CameraDirectionReversed { .. }
    ));

    // A stationary neutral shot between opposite directions is the
    // explicit neutral transition the rule allows.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-1").screen_direction = ScreenDirection::Stationary;
    shot_mut(&mut plan, "shot:2-2").screen_direction = ScreenDirection::RightToLeft;
    shot_mut(&mut plan, "shot:3-1").screen_direction = ScreenDirection::Stationary;
    assert!(compile(&script, &catalog, &plan).is_ok());
}

#[test]
fn uncovered_and_under_asset_actions_are_rejected() {
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-1")
        .covered_action_ids
        .retain(|a| a != "action:bead-rolls");
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::UncoveredAction {
            action_id: "action:bead-rolls".to_string(),
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-1")
        .asset_ids
        .retain(|a| a != "basin@1");
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::MissingActionAsset {
            action_id: "action:bead-rolls".to_string(),
            shot_id: "shot:2-1".to_string(),
            missing_asset: "basin@1".to_string(),
        }
    );

    // Required actors are part of the visible-shot asset check too.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:3-1")
        .asset_ids
        .retain(|a| a != "cast:flower");
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::MissingActionAsset {
            action_id: "action:flower-blooms".to_string(),
            shot_id: "shot:3-1".to_string(),
            missing_asset: "cast:flower".to_string(),
        }
    );
}

#[test]
fn unresolved_references_are_rejected() {
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").asset_ids = ids(&["asset:ghost"]);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::UnresolvedReference {
            field: "asset_id",
            reference: "asset:ghost".to_string(),
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").location_id = "loc:ghost".to_string();
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::UnresolvedReference {
            field: "location_id",
            reference: "loc:ghost".to_string(),
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-2").line_cues[0].speaker_id = "speaker:ghost".to_string();
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::UnresolvedReference {
            field: "speaker_id",
            reference: "speaker:ghost".to_string(),
        }
    );

    // Script-level unresolved required asset fails planning as well.
    let mut ghost_script = last_drop_script();
    ghost_script.chunks[0].beats[0].actions[0].required_assets = ids(&["asset:ghost"]);
    assert_eq!(
        DeterministicStoryboardPlanner::new()
            .plan_shot_plan(&ghost_script, &catalog, &policy())
            .unwrap_err(),
        ShotPlanError::UnresolvedReference {
            field: "required_asset",
            reference: "asset:ghost".to_string(),
        }
    );
}

#[test]
fn timed_chunk_coverage_is_enforced_exactly_once() {
    let (script, catalog, mut plan) = planned();
    plan.chunks.retain(|c| c.chunk_id != chunk(3));
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::MissingTimedChunk { chunk_id: chunk(3) }
    );

    let (script, catalog, mut plan) = planned();
    let duplicate = plan.chunks[1].clone();
    plan.chunks.push(duplicate);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::DuplicateTimedChunk { chunk_id: chunk(2) }
    );

    let (script, catalog, mut plan) = planned();
    plan.chunks[0].chunk_id = ChunkId::new(0);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::SetupInCut {
            chunk_id: ChunkId::new(0),
        }
    );

    // Frame gap inside a chunk.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").local_frame_range = range(10, 120);
    assert!(matches!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::FrameGap {
            chunk_id,
            expected_start: 0,
            actual_start: 10,
            ..
        } if chunk_id == chunk(1)
    ));

    // Frame overlap inside a chunk.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-1").local_frame_range = range(0, 110);
    assert!(matches!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::FrameOverlap {
            expected_start: 110,
            actual_start: 108,
            ..
        }
    ));

    // Shot range outside its chunk.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").local_frame_range = range(0, 121);
    assert!(matches!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::ShotOutOfBounds {
            chunk_frame_count: 120,
            end: 121,
            ..
        }
    ));

    // Duplicate shot id edit-wide.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:3-2").shot_id = "shot:3-1".to_string();
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::DuplicateShotId {
            shot_id: "shot:3-1".to_string(),
        }
    );
}

#[test]
fn line_cues_are_preserved_without_orphans_or_truncation() {
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-2").line_cues.clear();
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::UncoveredLineCue {
            cue_id: "cue:contact-click".to_string(),
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1")
        .line_cues
        .push(ScriptLineCue::new(
            "cue:orphan".to_string(),
            "speaker:narrator".to_string(),
            "Nobody approved this.".to_string(),
            range(0, 6),
        ));
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::OrphanCue {
            cue_id: "cue:orphan".to_string(),
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-2").line_cues[0].local_range = range(0, 6);
    assert!(matches!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::CueOutOfBounds {
            cue_id,
            ref shot_id,
        } if cue_id == "cue:contact-click" && shot_id == "shot:2-2"
    ));

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-2").line_cues[0].text = "Changed line.".to_string();
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::CueMismatch {
            cue_id: "cue:contact-click".to_string(),
        }
    );
}

#[test]
fn permuted_plans_compile_to_identical_edits() {
    let (script, catalog, mut plan) = planned();
    let baseline = compile(&script, &catalog, &plan).unwrap().edit_timeline;
    plan.chunks.reverse();
    for chunk_plan in &mut plan.chunks {
        chunk_plan.shots.reverse();
    }
    let permuted = compile(&script, &catalog, &plan).unwrap().edit_timeline;
    assert_eq!(baseline, permuted);
    assert_eq!(
        baseline.canonical_fingerprint(),
        permuted.canonical_fingerprint()
    );
    assert_eq!(baseline.fingerprint_hash(), permuted.fingerprint_hash());
}

#[test]
fn duration_ceiling_uses_exact_frame_math() {
    // Exactly 300 s at 24 fps compiles; one frame over is rejected.
    let exact_chunk = ApprovedChunkScript::new(
        chunk(1),
        range(0, 7_200),
        vec![ApprovedBeatScript::new(
            "beat:whole".to_string(),
            chunk(1),
            "set:workshop-chute".to_string(),
            range(0, 7_200),
            vec![action(
                "action:whole",
                "Bead waits for the full five minutes",
                &["bead@3"],
                &[],
                ScreenDirection::Stationary,
            )],
            vec![],
        )],
    );
    let exact_script = ApprovedScript::from_chunks(
        ShortId::new("short:exact".to_string()).unwrap(),
        fps(24),
        vec![exact_chunk],
    )
    .unwrap();
    let exact_plan =
        plan_shot_plan_deterministically(&exact_script, &catalog(), &policy()).unwrap();
    let compiled = compile(&exact_script, &catalog(), &exact_plan).unwrap();
    assert_eq!(compiled.edit_timeline.total_frames, 7_200);

    let over_chunk = ApprovedChunkScript::new(
        chunk(1),
        range(0, 7_201),
        vec![ApprovedBeatScript::new(
            "beat:whole".to_string(),
            chunk(1),
            "set:workshop-chute".to_string(),
            range(0, 7_201),
            vec![action(
                "action:whole",
                "Bead waits one frame too long",
                &["bead@3"],
                &[],
                ScreenDirection::Stationary,
            )],
            vec![],
        )],
    );
    assert_eq!(
        ApprovedScript::from_chunks(
            ShortId::new("short:over".to_string()).unwrap(),
            fps(24),
            vec![over_chunk],
        )
        .unwrap_err(),
        ShotPlanError::DurationExceeded {
            total_frames: 7_201,
            fps: 24,
            max_frames: 7_200,
        }
    );

    // An over-long plan against a valid script is named as duration.
    let (script, catalog, mut plan) = planned();
    plan.chunks[2].frame_range = range(240, 240 + 7_200);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::DurationExceeded {
            total_frames: 7_440,
            fps: 24,
            max_frames: 7_200,
        }
    );
}

#[test]
fn non_finite_and_separator_inputs_are_rejected() {
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").lens_mm = f64::NAN;
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::NonFiniteValue {
            shot_id: "shot:1-1".to_string(),
            field: "lens_mm",
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").camera_position = [f64::INFINITY, 0.0, 0.0];
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::NonFiniteValue {
            shot_id: "shot:1-1".to_string(),
            field: "camera_position",
        }
    );

    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").motion = CameraMotion::Pan {
        angle_deg: f64::NEG_INFINITY,
    };
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::NonFiniteValue {
            shot_id: "shot:1-1".to_string(),
            field: "motion.angle_deg",
        }
    );

    // Policy axis heading must be finite too.
    assert!(matches!(
        CameraDirectionPolicy::new(
            CameraSide::Left,
            ScreenDirection::LeftToRight,
            f64::NAN,
            true
        )
        .unwrap_err(),
        ShotPlanError::NonFiniteValue {
            field: "axis_heading_deg",
            ..
        }
    ));

    // Unicode line separator in a shot id is rejected fail-closed.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").shot_id = "shot:1\u{2028}1".to_string();
    assert!(matches!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::InvalidIdentifier {
            field: "shot_id",
            ..
        }
    ));
}

#[test]
fn shot_assigned_to_other_chunk_inside_chunk_plan_is_rejected() {
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:1-1").chunk_id = chunk(2);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::ShotChunkMismatch {
            shot_id: "shot:1-1".to_string(),
            expected_chunk_id: chunk(1),
            actual_chunk_id: chunk(2),
        }
    );
}

#[test]
fn beat_references_are_bound_temporally_to_the_shot_range() {
    // (a) Swapping beat_ids between adjacent shots fails: each shot
    // now claims only a beat that does not overlap its frames.
    let (script, catalog, mut plan) = planned();
    shot_mut(&mut plan, "shot:2-1").beat_ids = ids(&["beat:bead-lands"]);
    shot_mut(&mut plan, "shot:2-2").beat_ids = ids(&["beat:bead-roll"]);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::BeatTemporalMismatch {
            shot_id: "shot:2-1".to_string(),
            beat_id: "beat:bead-lands".to_string(),
            shot_start: 0,
            shot_end: 108,
            beat_start: 108,
            beat_end: 120,
        }
    );

    // (b) A shot over [50, 100) claiming beat A [0, 50) and its action
    // fails: the claimed beat does not strictly overlap the shot.
    let script = ApprovedScript::from_chunks(
        ShortId::new("short:two-beats".to_string()).unwrap(),
        fps(24),
        vec![ApprovedChunkScript::new(
            chunk(1),
            range(0, 100),
            vec![
                ApprovedBeatScript::new(
                    "beat:a".to_string(),
                    chunk(1),
                    "set:workshop-chute".to_string(),
                    range(0, 50),
                    vec![action(
                        "action:a",
                        "Beat A happens",
                        &["bead@3"],
                        &[],
                        ScreenDirection::LeftToRight,
                    )],
                    vec![],
                ),
                ApprovedBeatScript::new(
                    "beat:b".to_string(),
                    chunk(1),
                    "set:workshop-chute".to_string(),
                    range(50, 100),
                    vec![action(
                        "action:b",
                        "Beat B happens",
                        &["bead@3"],
                        &[],
                        ScreenDirection::LeftToRight,
                    )],
                    vec![],
                ),
            ],
        )],
    )
    .unwrap();
    let mut plan = plan_shot_plan_deterministically(&script, &catalog, &policy()).unwrap();
    let claimed = shot_mut(&mut plan, "shot:1-2");
    assert_eq!(claimed.local_frame_range, range(50, 100));
    claimed.beat_ids = ids(&["beat:a"]);
    claimed.covered_action_ids = ids(&["action:a"]);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::BeatTemporalMismatch {
            shot_id: "shot:1-2".to_string(),
            beat_id: "beat:a".to_string(),
            shot_start: 50,
            shot_end: 100,
            beat_start: 0,
            beat_end: 50,
        }
    );

    // A shot claiming only the first beat of its chunk cannot span the
    // whole chunk: the union of its beats must cover its range.
    let (script, catalog, mut plan) = planned();
    plan.chunks[1].shots.retain(|s| s.shot_id == "shot:2-1");
    shot_mut(&mut plan, "shot:2-1").local_frame_range = range(0, 120);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::ShotBeatCoverageGap {
            shot_id: "shot:2-1".to_string(),
            expected_start: 108,
            actual_start: 120,
        }
    );
}

#[test]
fn cue_moved_into_another_chunk_is_rejected() {
    let (script, catalog, mut plan) = planned();
    let cue = shot_mut(&mut plan, "shot:2-2").line_cues[0].clone();
    shot_mut(&mut plan, "shot:2-2").line_cues.clear();
    // The cue range [108, 114) fits shot:1-1's local range, but the
    // cue belongs to chunk 2 / beat:bead-lands, not chunk 1.
    shot_mut(&mut plan, "shot:1-1").line_cues.push(cue);
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::CueOwnerMismatch {
            cue_id: "cue:contact-click".to_string(),
            shot_id: "shot:1-1".to_string(),
        }
    );
}

#[test]
fn stationary_shot_resets_camera_continuity() {
    // Direct LeftToRight (side A) -> RightToLeft (side B) still fails.
    let (script, catalog, mut plan) = planned();
    let direct = shot_mut(&mut plan, "shot:2-1");
    direct.screen_direction = ScreenDirection::RightToLeft;
    direct.camera_side = CameraSide::Right;
    assert_eq!(
        compile(&script, &catalog, &plan).unwrap_err(),
        ShotPlanError::CameraDirectionReversed {
            previous_shot_id: "shot:1-1".to_string(),
            shot_id: "shot:2-1".to_string(),
        }
    );

    // LeftToRight (side A) -> Stationary (neutral reset, even on side
    // B with a swung axis) -> RightToLeft (side B) passes cleanly.
    let (script, catalog, mut plan) = planned();
    let neutral = shot_mut(&mut plan, "shot:2-1");
    neutral.screen_direction = ScreenDirection::Stationary;
    neutral.camera_side = CameraSide::Right;
    neutral.axis_heading_deg = 180.0;
    for shot_id in ["shot:2-2", "shot:3-1", "shot:3-2"] {
        let shot = shot_mut(&mut plan, shot_id);
        shot.screen_direction = ScreenDirection::RightToLeft;
        shot.camera_side = CameraSide::Right;
        shot.axis_heading_deg = 180.0;
    }
    assert!(compile(&script, &catalog, &plan).is_ok());
}
