use slate_media::{
    build_idle_living_facial_sequence, build_solved_facial_sequence, merge_arkit_tracks,
    refine_solved_facial_sequence, solve_papercraft_facial_frame, BeatEasing, DialogueSpan,
    FacialActingBeat, FacialPerformanceTrack,
};
use slate_ports::{ArkitWeightFrame, LipSyncTrack};
use std::collections::BTreeMap;

#[test]
fn solve_papercraft_mirrors_expressions_mjs_contract() {
    let mut input = BTreeMap::new();
    input.insert("jawOpen".to_string(), 1.0);
    input.insert("mouthSmileLeft".to_string(), 1.0);
    input.insert("eyeBlinkRight".to_string(), 1.0);
    input.insert("eyeLookOutLeft".to_string(), 1.0);
    input.insert("jawForward".to_string(), 0.5);

    let solved = solve_papercraft_facial_frame(0, &input, 0.10);
    assert!(solved.jaw_rotation_euler_rad[0] > 0.30);
    assert!((solved.jaw_z_offset - 0.0245).abs() < 1e-4);
    assert!(solved.eye_left_euler_rad[1] > 0.30);
    assert!((*solved.shape_keys.get("SmileOpenLeft").unwrap() - 1.0).abs() < 1e-4);
    assert!(!solved.shape_keys.contains_key("SmileOpenRight"));
    assert!((solved.head_scale[1] - 1.10).abs() < 1e-4);
    // Right blink should attenuate right eye gaze and squint
    assert!(!solved.shape_keys.contains_key("eyeWideRight"));
}

#[test]
fn merge_arkit_tracks_splits_lower_and_upper_face_during_dialogue() {
    let spans = vec![DialogueSpan {
        speaker_id: "milo".to_string(),
        start_frame: 10,
        end_frame: 30,
        text: "Hello world".to_string(),
    }];
    let lip = LipSyncTrack {
        speaker_id: "milo".to_string(),
        fps: 24,
        frames: (0..40)
            .map(|f| {
                let mut w = BTreeMap::new();
                w.insert("jawOpen".to_string(), 0.8);
                w.insert("browInnerUp".to_string(), 0.99); // must be ignored in favor of DeepSeek
                ArkitWeightFrame {
                    frame: f,
                    weights: w,
                }
            })
            .collect(),
    };
    let acting = FacialPerformanceTrack {
        character_id: "milo".to_string(),
        shot_id: "shot-1".to_string(),
        fps: 24,
        duration_frames: 40,
        acting_arc: "curious".to_string(),
        beats: vec![
            FacialActingBeat {
                frame: 0,
                label: "start".to_string(),
                emotion: "calm".to_string(),
                expression: BTreeMap::from([
                    ("jawOpen".to_string(), 0.05),
                    ("browInnerUp".to_string(), 0.4),
                ]),
                head_stretch: 0.0,
                gaze_note: "forward".to_string(),
                easing: BeatEasing::Linear,
                speech_cue: None,
            },
            FacialActingBeat {
                frame: 39,
                label: "end".to_string(),
                emotion: "calm".to_string(),
                expression: BTreeMap::from([
                    ("jawOpen".to_string(), 0.05),
                    ("browInnerUp".to_string(), 0.4),
                ]),
                head_stretch: 0.0,
                gaze_note: "forward".to_string(),
                easing: BeatEasing::Hold,
                speech_cue: None,
            },
        ],
    };

    let merged = merge_arkit_tracks(24, 40, &spans, Some(&lip), Some(&acting));
    // Outside dialogue: DeepSeek owns jawOpen
    assert!((*merged[2].0.get("jawOpen").unwrap() - 0.05).abs() < 1e-3);
    // Mid-dialogue: Audio2Face owns jawOpen, DeepSeek owns browInnerUp
    assert!((*merged[20].0.get("jawOpen").unwrap() - 0.8).abs() < 1e-3);
    assert!((*merged[20].0.get("browInnerUp").unwrap() - 0.4).abs() < 1e-3);

    let solved_seq = build_solved_facial_sequence(24, 40, &spans, Some(&lip), Some(&acting));
    assert_eq!(solved_seq.len(), 40);
    assert!(solved_seq[20].jaw_rotation_euler_rad[0] > 0.25);
}

#[test]
fn closed_lip_smirk_never_fires_mouth_close_on_closed_jaw() {
    let input = BTreeMap::from([
        ("jawOpen".to_string(), 0.0),
        ("mouthClose".to_string(), 0.65),
        ("mouthSmileLeft".to_string(), 0.48),
        ("mouthSmileRight".to_string(), 0.22),
    ]);
    let solved = solve_papercraft_facial_frame(0, &input, 0.0);
    assert_eq!(solved.jaw_rotation_euler_rad[0], 0.0);
    assert_eq!(
        solved.shape_keys.get("mouthClose").copied().unwrap_or(0.0),
        0.0
    );
    assert!((*solved.shape_keys.get("mouthSmileLeft").unwrap() - 0.48).abs() < 1e-4);
    assert!((*solved.shape_keys.get("mouthSmileRight").unwrap() - 0.22).abs() < 1e-4);
}

#[test]
fn full_blink_zeroes_eye_squint_for_lid_clearance() {
    let input = BTreeMap::from([
        ("eyeBlinkLeft".to_string(), 1.0),
        ("eyeSquintLeft".to_string(), 0.5),
    ]);
    let solved = solve_papercraft_facial_frame(0, &input, 0.0);
    assert_eq!(
        solved
            .shape_keys
            .get("eyeSquintLeft")
            .copied()
            .unwrap_or(0.0),
        0.0
    );
}

#[test]
fn refine_reshapes_long_blink_plateau_into_asymmetric_curve() {
    let mut seq = Vec::new();
    for f in 0..24u32 {
        let mut w = BTreeMap::new();
        if (10..=14).contains(&f) {
            w.insert("eyeBlinkLeft".to_string(), 1.0);
            w.insert("eyeBlinkRight".to_string(), 1.0);
        }
        seq.push(solve_papercraft_facial_frame(f, &w, 0.0));
    }
    refine_solved_facial_sequence(&mut seq, 24);
    let blinks: Vec<f32> = seq
        .iter()
        .map(|f| f.shape_keys.get("eyeBlinkLeft").copied().unwrap_or(0.0))
        .collect();
    // Exactly one peak frame at 1.0 (peak = 10 + 1 = 11), no 5-frame flat plateau
    let full_count = blinks.iter().filter(|&&b| b >= 0.99).count();
    assert_eq!(full_count, 1, "expected 1-frame blink peak, got {blinks:?}");
    assert!((blinks[11] - 1.0).abs() < 1e-4);
    assert!(
        (0.65..=0.80).contains(&blinks[12]),
        "expected languid open peak+1, got {}",
        blinks[12]
    );
    assert!(
        (0.35..=0.55).contains(&blinks[13]),
        "expected languid open peak+2, got {}",
        blinks[13]
    );
}

#[test]
fn idle_companion_suppresses_opening_blinks() {
    let seq = build_idle_living_facial_sequence(24, 72, 101);
    for (f, frame) in seq.iter().enumerate().take(26) {
        let bl = frame.shape_keys.get("eyeBlinkLeft").copied().unwrap_or(0.0);
        assert!(bl < 0.05, "unexpected opening blink at frame {f}: {bl}");
    }
}

#[test]
fn blink_near_saccade_snaps_onto_saccade_midpoint() {
    let mut seq = Vec::new();
    for f in 0..48u32 {
        let mut w = BTreeMap::new();
        if (26..=28).contains(&f) {
            w.insert("eyeBlinkLeft".to_string(), 1.0);
            w.insert("eyeBlinkRight".to_string(), 1.0);
        }
        let mut fr = solve_papercraft_facial_frame(f, &w, 0.0);
        let y = if f < 16 {
            0.12
        } else if f <= 28 {
            let t = (f - 16) as f32 / 12.0;
            0.12 + (-0.22 - 0.12) * t
        } else {
            -0.22
        };
        fr.eye_left_euler_rad[1] = y;
        fr.eye_right_euler_rad[1] = y;
        seq.push(fr);
    }
    refine_solved_facial_sequence(&mut seq, 24);
    let blinks: Vec<f32> = seq
        .iter()
        .map(|f| f.shape_keys.get("eyeBlinkLeft").copied().unwrap_or(0.0))
        .collect();
    // Saccade midpoint = 16 + 12/3 = 20 (within ±12 of raw_peak 27), so blink snaps to f20
    assert!(
        (blinks[20] - 1.0).abs() < 1e-4,
        "expected blink peak aligned onto saccade midpoint f20, got {blinks:?}"
    );
}

#[test]
fn refine_sharpens_linear_eye_pan_into_ballistic_saccade() {
    let mut seq = Vec::new();
    for f in 0..24u32 {
        let mut fr = solve_papercraft_facial_frame(f, &BTreeMap::new(), 0.0);
        let y = if f < 4 {
            0.12
        } else if f <= 16 {
            let t = (f - 4) as f32 / 12.0;
            0.12 + (-0.22 - 0.12) * t
        } else {
            -0.22
        };
        fr.eye_left_euler_rad[1] = y;
        fr.eye_right_euler_rad[1] = y;
        seq.push(fr);
    }
    refine_solved_facial_sequence(&mut seq, 24);
    let yaws: Vec<f32> = seq.iter().map(|f| f.eye_left_euler_rad[1]).collect();
    let total = 0.34f32;
    let mut max_3frame = 0.0f32;
    for i in 0..yaws.len().saturating_sub(3) {
        max_3frame = max_3frame.max((yaws[i + 3] - yaws[i]).abs());
    }
    assert!(
        max_3frame >= total * 0.80,
        "expected >=80% gaze shift within 3 frames, got {max_3frame} of {total} ({yaws:?})"
    );
}
