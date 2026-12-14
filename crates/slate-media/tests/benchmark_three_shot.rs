//! SLA-84: offline three-shot *The Last Drop* benchmark.
//!
//! Covers the clean 360-frame run (cuts at 120/240, ordered valid PNGs),
//! pose/cause-and-effect verification against `expected-poses.json`
//! (bead travel, contact at 228, bloom after contact, final hold
//! `[336, 360)`), the deterministic contact sheet, and an interrupted +
//! corrupted run resumed from verified artifacts that must match the
//! clean reference byte-for-byte, plus the negative paths.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use slate_domain::{
    evaluate_sequence_pose, AnimProperty, ContentHash, Fps, FrameRange, KeyframeValue, ProjectId,
    Revision, RunId, ShotDocument, StageId,
};
use slate_media::resumable_render::{FrameRangeRenderer, ShotRenderSpec};
use slate_media::{
    build_contact_sheet, build_last_drop_shots, build_last_drop_shots_at_resolution,
    compare_benchmark_runs, decode_rgb_png, encode_rgb_png, expected_bead_position_fixture,
    expected_petal_angle_deg, run_interrupted_and_recovered_benchmark, run_three_shot_benchmark,
    run_three_shot_benchmark_with_shots, validate_benchmark_frame_ordering, verify_benchmark_poses,
    BenchmarkConfig, BenchmarkError, BenchmarkFrameRenderer, BenchmarkRunReport,
    InMemoryArtifactStore, PreviewCheckKind, PreviewDecision, BENCHMARK_CONTACT_SHEET_FRAMES,
    BENCHMARK_CUT_FRAMES, BENCHMARK_HOLD_START_FRAME, BENCHMARK_POSITION_TOLERANCE,
    BENCHMARK_RESTING_POSITION_FIXTURE, BENCHMARK_TARGET_HEIGHT_PX, BENCHMARK_TARGET_WIDTH_PX,
    BENCHMARK_TOTAL_FRAMES,
};
use slate_ports::{
    ArtifactStore, ArtifactStoreError, NewArtifactGrant, PutArtifact, ReadAuthorization,
};

fn small_config() -> BenchmarkConfig {
    BenchmarkConfig {
        width_px: 90,
        height_px: 160,
        ..BenchmarkConfig::default()
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Structural PNG check independent of the module's own decoder:
/// signature, IHDR dimensions, and IDAT/IEND chunk presence.
fn assert_valid_png(bytes: &[u8], expected_width: u32, expected_height: u32) {
    assert!(
        bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "PNG signature"
    );
    assert!(bytes.len() > 33, "PNG too short");
    let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    assert_eq!(ihdr_len, 13, "IHDR length");
    assert_eq!(&bytes[12..16], b"IHDR");
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    assert_eq!(
        (width, height),
        (expected_width, expected_height),
        "IHDR dimensions"
    );
    assert!(bytes.windows(4).any(|w| w == b"IDAT"), "IDAT present");
    assert!(bytes.windows(4).any(|w| w == b"IEND"), "IEND present");
    // The module decoder must also accept it (CRC + zlib payload).
    let rgb =
        decode_rgb_png(bytes, expected_width, expected_height).expect("benchmark PNG must decode");
    assert_eq!(rgb.len(), (expected_width * expected_height * 3) as usize);
}

fn set_bead_keyframe(shots: &mut [ShotDocument], shot_index: usize, frame: i64, v1: [f64; 3]) {
    let channel = shots[shot_index]
        .channels
        .iter_mut()
        .find(|c| c.node_id == "node:bead" && c.property == AnimProperty::Location)
        .expect("bead location channel");
    let key = channel
        .keyframes
        .iter_mut()
        .find(|k| k.frame == frame)
        .expect("bead keyframe");
    key.value = KeyframeValue::Vec(v1.to_vec());
}

#[tokio::test]
async fn clean_benchmark_produces_360_ordered_frames_with_cuts() {
    let config = small_config();
    let report = run_three_shot_benchmark(&config)
        .await
        .expect("clean benchmark");
    assert_eq!(report.frame_count(), 360);
    assert_eq!(report.width_px, 90);
    assert_eq!(report.height_px, 160);
    assert_eq!(report.fps, 24);
    assert_eq!(report.frame_indices(), (0..360).collect::<Vec<u32>>());
    validate_benchmark_frame_ordering(&report.frames).expect("ordered");

    // Cuts at 120 and 240.
    assert_eq!(report.frame(119).unwrap().shot_id, "shot:1");
    assert_eq!(report.frame(120).unwrap().shot_id, "shot:2");
    assert_eq!(report.frame(239).unwrap().shot_id, "shot:2");
    assert_eq!(report.frame(240).unwrap().shot_id, "shot:3");
    assert_eq!(report.pose_verification.cuts, BENCHMARK_CUT_FRAMES.to_vec());

    // Every frame is a genuine PNG whose stored hash covers the real bytes.
    for frame in &report.frames {
        assert_valid_png(&frame.png_bytes, 90, 160);
        assert_eq!(
            frame.artifact_ref.media_type, "image/png",
            "frame {}",
            frame.frame_index
        );
        assert_eq!(frame.artifact_ref.size_bytes, frame.png_bytes.len() as u64);
        assert_eq!(
            frame.artifact_ref.hash.as_str(),
            sha256_hex(&frame.png_bytes),
            "frame {} hash must cover its PNG bytes",
            frame.frame_index
        );
        assert_eq!(frame.width_px, 90);
        assert_eq!(frame.height_px, 160);
    }

    // Stage outcomes.
    assert_eq!(report.preview_decision, PreviewDecision::AutoAdvance);
    assert!(report.preview_diagnostics.is_empty());
    assert!(
        report.pose_verification.is_ok(),
        "{:?}",
        report.pose_verification.failures
    );
    assert_eq!(report.pose_verification.frames_checked, 360);
    assert_eq!(report.rendered_attempts_total, 360);
    assert_eq!(report.reused_frame_count, 0);
    assert_eq!(report.compiled_shots.len(), 3);
    assert_eq!(report.compiled_shots[0].shot_id, "shot:1");
    assert_eq!(report.compiled_shots[2].frame_end, 360);
    for compiled in &report.compiled_shots {
        assert!(compiled.object_count > 0);
        assert_eq!(compiled.payload_sha256.len(), 64);
    }

    // Ordered records for the encoder stage (SLA-86).
    let records = report.frame_records();
    assert_eq!(records.len(), 360);
    assert_eq!(records[0].frame_index, 0);
    assert_eq!(records[359].frame_index, 359);
    assert!(records
        .windows(2)
        .all(|w| w[0].frame_index < w[1].frame_index));

    // Determinism: an identical second run is byte-identical.
    let again = run_three_shot_benchmark(&config)
        .await
        .expect("repeat benchmark");
    assert_eq!(report.digest(), again.digest());
    let comparison = compare_benchmark_runs(&report, &again);
    assert!(comparison.is_identical(), "{comparison:?}");
    assert_eq!(comparison.compared_frames, 360);
}

#[test]
fn pose_and_cause_effect_match_expected_poses() {
    let shots = build_last_drop_shots_at_resolution(90, 160).expect("shots");
    let report = verify_benchmark_poses(&shots);
    assert!(report.is_ok(), "{:?}", report.failures);
    assert_eq!(report.frames_checked, 360);
    assert_eq!(report.shot_starts, vec![0, 120, 240]);
    assert_eq!(report.cuts, vec![120, 240]);
    assert!(report.bead_monotonic_ltr);
    assert!(report.final_hold_steady);
    assert!(report.contact_gated);
    assert!(report.max_bead_error_fixture_units <= BENCHMARK_POSITION_TOLERANCE);
    assert!(report.max_petal_error_deg <= 1.0);
    assert_eq!(report.petal_angle_before_contact_deg, 0.0);
    assert_eq!(report.petal_angle_at_hold_deg, 75.0);
    for (a, b) in report
        .bead_at_contact_fixture
        .iter()
        .zip(BENCHMARK_RESTING_POSITION_FIXTURE.iter())
    {
        assert!(
            (a - b).abs() <= BENCHMARK_POSITION_TOLERANCE,
            "contact bead {a} vs {b}"
        );
    }
    assert!(
        report.bead_distance_from_rest_at_227 > BENCHMARK_POSITION_TOLERANCE,
        "bead must not be resting before contact: {}",
        report.bead_distance_from_rest_at_227
    );

    // Sampled keyframes from expected-poses.json, evaluated directly.
    for frame in [
        0i64, 119, 120, 144, 168, 192, 216, 222, 227, 228, 239, 240, 264, 288, 312, 335, 336, 359,
    ] {
        let pose = evaluate_sequence_pose(&shots, frame).expect("pose");
        let bead_v1 = pose.world_location_of("node:bead").expect("bead");
        let bead_fixture = [bead_v1[0], bead_v1[2], bead_v1[1]];
        let expected = expected_bead_position_fixture(frame);
        for i in 0..3 {
            assert!(
                (bead_fixture[i] - expected[i]).abs() <= BENCHMARK_POSITION_TOLERANCE,
                "frame {frame} bead[{i}] {} vs expected {}",
                bead_fixture[i],
                expected[i]
            );
        }
        let petal = pose
            .petal_opening_angle_deg("node:flower-hub")
            .unwrap_or(0.0);
        let expected_petal = expected_petal_angle_deg(frame);
        assert!(
            (petal - expected_petal).abs() <= 1.0,
            "frame {frame} petal {petal} vs expected {expected_petal}"
        );
        // Finite transforms everywhere.
        for node in &pose.nodes {
            assert!(
                node.world_location.iter().all(|v| v.is_finite()),
                "frame {frame} finite"
            );
        }
    }

    // Cause before effect: closed before contact, bloom after.
    let petal_at = |frame: i64| {
        evaluate_sequence_pose(&shots, frame)
            .expect("pose")
            .petal_opening_angle_deg("node:flower-hub")
            .unwrap_or(0.0)
    };
    assert_eq!(petal_at(227), 0.0);
    assert_eq!(petal_at(228), 0.0);
    assert_eq!(petal_at(240), 0.0);
    assert!((petal_at(288) - 38.0).abs() <= 1.0);
    assert_eq!(petal_at(336), 75.0);
    assert_eq!(petal_at(359), 75.0);

    // Final hold: every frame in [336, 360) holds the frame-336 pose.
    let hold_bead = {
        let pose = evaluate_sequence_pose(&shots, 336).expect("pose");
        pose.world_location_of("node:bead").expect("bead")
    };
    for frame in 336..360i64 {
        let pose = evaluate_sequence_pose(&shots, frame).expect("pose");
        assert_eq!(
            pose.world_location_of("node:bead"),
            Some(hold_bead),
            "hold bead {frame}"
        );
        assert_eq!(
            pose.petal_opening_angle_deg("node:flower-hub"),
            Some(75.0),
            "hold petal {frame}"
        );
    }
    assert_eq!(BENCHMARK_HOLD_START_FRAME, 336);
    assert_eq!(BENCHMARK_TOTAL_FRAMES, 360);
}

#[tokio::test]
async fn final_hold_frames_are_byte_identical_and_motion_frames_differ() {
    let report = run_three_shot_benchmark(&small_config())
        .await
        .expect("clean");
    let hold = report.frame(336).unwrap();
    for frame in 337..360u32 {
        let f = report.frame(frame).unwrap();
        assert_eq!(
            f.png_bytes, hold.png_bytes,
            "hold frame {frame} must match 336"
        );
        assert!(f.in_final_hold);
    }
    assert!(!report.frame(335).unwrap().in_final_hold);
    // Travel and bloom change pixels; the cut at 120 changes the frame.
    assert_ne!(
        report.frame(120).unwrap().png_bytes,
        report.frame(180).unwrap().png_bytes
    );
    assert_ne!(
        report.frame(119).unwrap().png_bytes,
        report.frame(120).unwrap().png_bytes
    );
    assert_ne!(
        report.frame(240).unwrap().png_bytes,
        report.frame(359).unwrap().png_bytes
    );
    let at227 = report.frame(227).unwrap();
    assert!(!at227.at_or_after_contact);
    let at228 = report.frame(228).unwrap();
    assert!(at228.at_or_after_contact);
    for (a, b) in at228
        .bead_position_fixture
        .iter()
        .zip(BENCHMARK_RESTING_POSITION_FIXTURE.iter())
    {
        assert!((a - b).abs() <= BENCHMARK_POSITION_TOLERANCE);
    }
}

#[tokio::test]
async fn contact_sheet_is_valid_deterministic_and_covers_all_shots() {
    let report = run_three_shot_benchmark(&small_config())
        .await
        .expect("clean");
    let sheet = build_contact_sheet(&report.frames).expect("contact sheet");
    let again = build_contact_sheet(&report.frames).expect("contact sheet again");
    assert_eq!(sheet, again, "contact sheet must be deterministic");
    assert_eq!(report.contact_sheet, sheet);

    assert_valid_png(&sheet.png_bytes, sheet.width_px, sheet.height_px);
    assert_eq!(sheet.artifact_ref.media_type, "image/png");
    assert_eq!(
        sheet.artifact_ref.hash.as_str(),
        sha256_hex(&sheet.png_bytes)
    );
    assert_eq!(sheet.sha256_hex, sheet.artifact_ref.hash.as_str());
    assert_eq!(sheet.columns, 4);
    assert_eq!(sheet.rows, 3);
    // 90x160 tiles with 4px gaps: 4*90 + 5*4 = 380, 3*160 + 4*4 = 496.
    assert_eq!(sheet.tile_width_px, 90);
    assert_eq!(sheet.tile_height_px, 160);
    assert_eq!(sheet.width_px, 380);
    assert_eq!(sheet.height_px, 496);
    assert_eq!(
        sheet.sampled_frame_indices,
        BENCHMARK_CONTACT_SHEET_FRAMES.to_vec()
    );
    assert!(
        sheet.sampled_frame_indices.contains(&228),
        "contact frame sampled"
    );
    assert!(
        sheet.sampled_frame_indices.contains(&359),
        "final hold sampled"
    );
    assert_eq!(
        sheet.shot_labels,
        vec![
            "shot:1", "shot:1", "shot:1", "shot:2", "shot:2", "shot:2", "shot:2", "shot:2",
            "shot:3", "shot:3", "shot:3", "shot:3"
        ]
    );
}

#[tokio::test]
async fn interrupted_and_corrupted_run_recovers_byte_identical() {
    let config = BenchmarkConfig {
        interrupt_at_frame: Some(200),
        corrupt_frame_index: Some(150),
        ..small_config()
    };
    let recovered = run_interrupted_and_recovered_benchmark(&config)
        .await
        .expect("recovered benchmark");
    assert_eq!(recovered.interrupted_at_frame, Some(200));
    assert_eq!(recovered.healed_corrupt_frame, Some(150));
    assert_eq!(recovered.recovered.interrupted_at_frame, Some(200));
    assert_eq!(
        recovered.recovered.interrupted_completed_this_call,
        Some(80)
    );

    // Resume re-rendered only the corrupt frame plus 200..240, and reused
    // every other already-verified Shot-2 frame (120..200 except 150).
    let mut expected_reused: Vec<u32> = (120..200).filter(|f| *f != 150).collect();
    expected_reused.sort_unstable();
    assert_eq!(recovered.resumed_reused_frames, expected_reused);
    assert_eq!(recovered.resumed_reused_frames.len(), 79);
    let mut expected_rendered: Vec<u32> = vec![150];
    expected_rendered.extend(200..240);
    assert_eq!(recovered.resumed_rendered_frames, expected_rendered);
    assert_eq!(
        recovered.recovered.rendered_attempts_total,
        120 + 80 + 41 + 120
    );

    let comparison = &recovered.comparison;
    assert!(comparison.is_identical(), "{comparison:?}");
    assert_eq!(comparison.compared_frames, 360);
    assert!(comparison.mismatched_frame_indices.is_empty());
    assert!(comparison.missing_in_left.is_empty() && comparison.missing_in_right.is_empty());
    assert!(comparison.contact_sheet_hashes_match);
    assert_eq!(recovered.clean.digest(), recovered.recovered.digest());
    for frame in &recovered.recovered.frames {
        assert_valid_png(&frame.png_bytes, 90, 160);
    }
}

#[tokio::test]
async fn interruption_at_217_resumes_with_only_remaining_frames() {
    let config = BenchmarkConfig {
        interrupt_at_frame: Some(217),
        ..small_config()
    };
    let recovered = run_interrupted_and_recovered_benchmark(&config)
        .await
        .expect("recovered at 217");
    assert_eq!(recovered.healed_corrupt_frame, None);
    assert_eq!(
        recovered.resumed_reused_frames,
        (120..217).collect::<Vec<u32>>()
    );
    assert_eq!(
        recovered.resumed_rendered_frames,
        (217..240).collect::<Vec<u32>>()
    );
    assert!(
        recovered.comparison.is_identical(),
        "{:?}",
        recovered.comparison
    );
    assert_eq!(recovered.clean.digest(), recovered.recovered.digest());
}

#[tokio::test]
async fn corrupt_only_run_heals_single_frame_on_resume() {
    let config = BenchmarkConfig {
        corrupt_frame_index: Some(150),
        ..small_config()
    };
    let recovered = run_interrupted_and_recovered_benchmark(&config)
        .await
        .expect("corrupt-only recovery");
    assert_eq!(recovered.interrupted_at_frame, None);
    assert_eq!(recovered.healed_corrupt_frame, Some(150));
    assert_eq!(recovered.resumed_rendered_frames, vec![150]);
    assert_eq!(recovered.resumed_reused_frames.len(), 119);
    assert!(
        recovered.comparison.is_identical(),
        "{:?}",
        recovered.comparison
    );
}

#[tokio::test]
async fn missing_and_duplicate_frames_are_detected() {
    let clean = run_three_shot_benchmark(&small_config())
        .await
        .expect("clean");

    let mut missing: BenchmarkRunReport = clean.clone();
    missing.frames.retain(|f| f.frame_index != 7);
    let err = validate_benchmark_frame_ordering(&missing.frames).unwrap_err();
    assert!(
        matches!(err, BenchmarkError::MissingFrames { ref missing } if missing == &vec![7]),
        "got {err:?}"
    );
    let comparison = compare_benchmark_runs(&clean, &missing);
    assert!(!comparison.is_identical());
    assert_eq!(comparison.missing_in_right, vec![7]);
    assert_eq!(comparison.compared_frames, 359);

    let mut duplicated: BenchmarkRunReport = clean.clone();
    let copy = clean.frame(7).unwrap().clone();
    duplicated.frames.push(copy);
    let err = validate_benchmark_frame_ordering(&duplicated.frames).unwrap_err();
    assert!(
        matches!(err, BenchmarkError::DuplicateFrames { ref duplicates } if duplicates == &vec![7]),
        "got {err:?}"
    );
    let comparison = compare_benchmark_runs(&clean, &duplicated);
    assert!(!comparison.is_identical());
    assert_eq!(comparison.duplicate_in_right, vec![7]);

    // A tampered frame byte is a mismatch, not a panic.
    let mut tampered: BenchmarkRunReport = clean.clone();
    tampered.frames[42].png_bytes[20] ^= 0xFF;
    let comparison = compare_benchmark_runs(&clean, &tampered);
    assert!(!comparison.is_identical());
    assert_eq!(comparison.mismatched_frame_indices, vec![42]);
}

#[tokio::test]
async fn corrupted_pose_and_missing_contact_are_detected() {
    // Bead no longer rests in the basin at 228: monotonicity, expected
    // pose, and the contact assertion must all fire.
    let mut shots = build_last_drop_shots_at_resolution(90, 160).expect("shots");
    set_bead_keyframe(&mut shots, 1, 228, [0.0, 0.0, -0.2]);
    let report = verify_benchmark_poses(&shots);
    assert!(
        !report.is_ok(),
        "corrupted contact pose must fail verification"
    );
    assert!(
        report.failures.iter().any(|f| f.contains("228")),
        "failures must name frame 228: {:?}",
        report.failures
    );
    let err = run_three_shot_benchmark_with_shots(shots, &small_config())
        .await
        .unwrap_err();
    assert!(
        matches!(err, BenchmarkError::PoseVerificationFailed { .. }),
        "got {err:?}"
    );

    // Bloom before contact: petal angle non-zero on Shot 1.
    let mut early_bloom = build_last_drop_shots_at_resolution(90, 160).expect("shots");
    let channel = early_bloom[0]
        .channels
        .iter_mut()
        .find(|c| c.property == AnimProperty::PetalOpeningAngleDeg)
        .expect("petal channel");
    for key in &mut channel.keyframes {
        key.value = KeyframeValue::Scalar(10.0);
    }
    let report = verify_benchmark_poses(&early_bloom);
    assert!(!report.is_ok());
    assert!(
        report.failures.iter().any(|f| f.contains("before contact")),
        "{:?}",
        report.failures
    );
}

#[tokio::test]
async fn preview_failure_blocks_full_render() {
    let mut shots = build_last_drop_shots_at_resolution(90, 160).expect("shots");
    // Bead ends cropped past the right edge in Shot 2 (animatic fixture).
    // The Shot-2 bead channel ends at its 228 keyframe, so evaluation at
    // the preview's end sample (239) holds this cropped position.
    set_bead_keyframe(&mut shots, 1, 228, [1.62, 0.0, -0.2]);
    let err = run_three_shot_benchmark_with_shots(shots, &small_config())
        .await
        .unwrap_err();
    match err {
        BenchmarkError::PreviewBlocked { diagnostics } => {
            assert!(!diagnostics.is_empty());
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.kind == PreviewCheckKind::CroppedSubject && d.shot_id == "shot:2"),
                "{diagnostics:?}"
            );
        }
        other => panic!("expected PreviewBlocked, got {other:?}"),
    }
}

#[test]
fn invalid_configs_are_rejected_without_panic() {
    let bads: Vec<BenchmarkConfig> = vec![
        BenchmarkConfig {
            width_px: 0,
            ..small_config()
        },
        BenchmarkConfig {
            height_px: 0,
            ..small_config()
        },
        BenchmarkConfig {
            width_px: 4097,
            ..small_config()
        },
        BenchmarkConfig {
            width_px: 3000,
            height_px: 3000,
            ..small_config()
        },
        BenchmarkConfig {
            fps: 25,
            ..small_config()
        },
        BenchmarkConfig {
            fps: 0,
            ..small_config()
        },
        BenchmarkConfig {
            interrupt_at_frame: Some(360),
            ..small_config()
        },
        BenchmarkConfig {
            interrupt_at_frame: Some(200),
            corrupt_frame_index: Some(200),
            ..small_config()
        },
        BenchmarkConfig {
            renderer_profile_id: String::new(),
            ..small_config()
        },
        BenchmarkConfig {
            renderer_profile_id: "x".repeat(200),
            ..small_config()
        },
    ];
    for bad in &bads {
        assert!(
            matches!(bad.validate(), Err(BenchmarkError::InvalidConfig { .. })),
            "config {bad:?} must be rejected"
        );
    }
    assert!(matches!(
        build_last_drop_shots_at_resolution(0, 480),
        Err(BenchmarkError::InvalidConfig { .. })
    ));
    assert!(small_config().validate().is_ok());
}

#[tokio::test]
async fn invalid_config_and_missing_recovery_knobs_rejected_by_runners() {
    let bad_fps = BenchmarkConfig {
        fps: 25,
        ..small_config()
    };
    let err = run_three_shot_benchmark(&bad_fps).await.unwrap_err();
    assert!(
        matches!(err, BenchmarkError::InvalidConfig { .. }),
        "got {err:?}"
    );

    let no_knobs = small_config();
    let err = run_interrupted_and_recovered_benchmark(&no_knobs)
        .await
        .unwrap_err();
    assert!(
        matches!(err, BenchmarkError::InvalidConfig { .. }),
        "got {err:?}"
    );

    let bad_interrupt = BenchmarkConfig {
        interrupt_at_frame: Some(360),
        ..small_config()
    };
    let err = run_interrupted_and_recovered_benchmark(&bad_interrupt)
        .await
        .unwrap_err();
    assert!(
        matches!(err, BenchmarkError::InvalidConfig { .. }),
        "got {err:?}"
    );
}

#[test]
fn fixed_scene_shape_and_target_resolution() {
    let shots = build_last_drop_shots();
    assert_eq!(shots.len(), 3);
    assert_eq!(
        shots
            .iter()
            .map(|s| (s.frame_interval.start_frame, s.frame_interval.end_frame))
            .collect::<Vec<_>>(),
        vec![(0, 120), (120, 240), (240, 360)]
    );
    for shot in &shots {
        assert_eq!(
            shot.resolution.width_px,
            i64::from(BENCHMARK_TARGET_WIDTH_PX)
        );
        assert_eq!(
            shot.resolution.height_px,
            i64::from(BENCHMARK_TARGET_HEIGHT_PX)
        );
        assert_eq!(shot.fps, 24);
    }
    let default = BenchmarkConfig::default();
    assert_eq!((default.width_px, default.height_px), (270, 480));
    assert!(default.validate().is_ok());
    let target = BenchmarkConfig::target_resolution();
    assert_eq!((target.width_px, target.height_px), (1080, 1920));
    assert!(target.validate().is_ok());
}

#[tokio::test]
async fn default_resolution_benchmark_renders_valid_frames() {
    let report = run_three_shot_benchmark(&BenchmarkConfig::default())
        .await
        .expect("default benchmark");
    assert_eq!(report.frame_count(), 360);
    assert_eq!((report.width_px, report.height_px), (270, 480));
    for frame in [&report.frames[0], &report.frames[228], &report.frames[359]] {
        assert_valid_png(&frame.png_bytes, 270, 480);
    }
    assert_eq!(report.contact_sheet.width_px, 4 * 270 + 5 * 4);
}

#[test]
fn png_helpers_reject_bad_input_cleanly() {
    assert!(matches!(
        encode_rgb_png(0, 4, &[]),
        Err(BenchmarkError::InvalidPng { .. })
    ));
    assert!(matches!(
        encode_rgb_png(4, 4, &[0u8; 10]),
        Err(BenchmarkError::InvalidPng { .. })
    ));
    let png = encode_rgb_png(4, 3, &[7u8; 36]).expect("encode");
    assert_valid_png(&png, 4, 3);
    assert!(decode_rgb_png(b"not a png", 4, 3).is_err());
    let mut truncated = png.clone();
    truncated.truncate(20);
    assert!(decode_rgb_png(&truncated, 4, 3).is_err());
    assert!(decode_rgb_png(&png, 5, 3).is_err());
}

fn png_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
fn decode_rgb_png_rejects_nonzero_ihdr_methods() {
    let valid = encode_rgb_png(4, 3, &[9u8; 36]).expect("encode valid png");
    // IHDR starts at byte 8: 4-byte len (13), 4-byte "IHDR", 13-byte data (16..29), 4-byte CRC (29..33).
    // Bytes 10, 11, 12 of IHDR data are compression (26), filter (27), interlace (28).
    for (idx, label) in [(26, "compression"), (27, "filter"), (28, "interlace")] {
        let mut mutated = valid.clone();
        mutated[idx] = 1;
        let crc = png_crc32(&mutated[12..29]);
        mutated[29..33].copy_from_slice(&crc.to_be_bytes());
        let err = decode_rgb_png(&mutated, 4, 3).expect_err(label);
        assert!(
            matches!(err, BenchmarkError::InvalidPng { .. }),
            "expected InvalidPng for nonzero {label}, got {err:?}"
        );
    }
}

#[tokio::test]
async fn direct_frame_renderer_rejects_oversized_dimensions_before_allocating() {
    let renderer = BenchmarkFrameRenderer {
        shots: build_last_drop_shots(),
    };
    let spec = ShotRenderSpec::new(
        "shot:1".to_string(),
        FrameRange::new(0, 1).expect("range"),
        Revision::new(1),
        "benchmark-offline-v1".to_string(),
        10_000,
        10_000,
        Fps::new(24).expect("fps"),
        ContentHash::new("0".repeat(64)).expect("hash"),
    )
    .expect("spec");
    let err = renderer
        .render_frame(&spec, 0)
        .await
        .expect_err("oversized render spec must fail before allocating");
    assert!(err.reason.contains("exceed max"), "{err:?}");
}

#[tokio::test]
async fn in_memory_artifact_store_isolates_projects_and_metadata_on_duplicate_bytes() {
    let store = InMemoryArtifactStore::new();
    let payload = b"identical-benchmark-bytes".to_vec();

    let proj_a = ProjectId::new("project-a".to_string()).unwrap();
    let proj_b = ProjectId::new("project-b".to_string()).unwrap();
    let run_a = RunId::new("run-a".to_string()).unwrap();
    let run_b = RunId::new("run-b".to_string()).unwrap();
    let stage_a = StageId::new("stage-a".to_string()).unwrap();
    let stage_b = StageId::new("stage-b".to_string()).unwrap();

    let ref_a = store
        .put(PutArtifact {
            grant: NewArtifactGrant {
                project_id: proj_a.clone(),
                run_id: Some(run_a.clone()),
                producing_stage: stage_a.clone(),
            },
            media_type: "image/png".to_string(),
            content: payload.clone(),
        })
        .await
        .expect("put A");

    let ref_b = store
        .put(PutArtifact {
            grant: NewArtifactGrant {
                project_id: proj_b.clone(),
                run_id: Some(run_b.clone()),
                producing_stage: stage_b.clone(),
            },
            media_type: "application/octet-stream".to_string(),
            content: payload.clone(),
        })
        .await
        .expect("put B");

    assert_eq!(ref_a.hash, ref_b.hash);
    assert_eq!(ref_b.media_type, "application/octet-stream");
    assert_eq!(ref_b.producing_stage, stage_b);

    let auth_a = ReadAuthorization {
        project_id: proj_a.clone(),
        run_id: Some(run_a.clone()),
    };
    let auth_b = ReadAuthorization {
        project_id: proj_b.clone(),
        run_id: Some(run_b.clone()),
    };

    // Each project reads and grants its own reference cleanly.
    assert_eq!(store.read(&ref_a, &auth_a).await.unwrap(), payload);
    assert_eq!(store.read(&ref_b, &auth_b).await.unwrap(), payload);
    assert_eq!(
        store.grant(&ref_b, &auth_b).await.unwrap().project_id,
        proj_b
    );

    // Cross-project read/grant with the other project's metadata fails, and
    // a third project is unauthorized.
    let auth_c = ReadAuthorization {
        project_id: ProjectId::new("project-c".to_string()).unwrap(),
        run_id: Some(RunId::new("run-c".to_string()).unwrap()),
    };
    assert!(matches!(
        store.read(&ref_a, &auth_c).await,
        Err(ArtifactStoreError::Unauthorized { .. })
    ));
    assert!(store.read(&ref_a, &auth_b).await.is_err());
    assert!(store.read(&ref_b, &auth_a).await.is_err());
}
