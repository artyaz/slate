//! Live macOS smoke tests for Headless Blender 5.3.1 and HY-Motion 1.0 MPS.
//!
//! Marked `#[ignore]` so `./scripts/ci-offline.sh` stays completely offline.
//! Run manually on Apple Silicon macOS with:
//!   cargo test -p slate-media --test live_smoke -- --ignored --nocapture

#![forbid(unsafe_code)]

use slate_domain::CancellationToken;
use slate_media::blender_assembly::{
    yup_to_blender_pos, yup_to_blender_quat_wxyz, AssemblyActor, AssemblyAtmosphere,
    AssemblyBodyMotion, AssemblyCameraCue, BlenderAssemblyManifest, BlenderRenderTier,
    HeadlessBlenderAssembler,
};
use slate_media::facial_solver::{build_solved_facial_sequence, DialogueSpan};
use slate_media::lipsync_adapter::parse_avatar_motion_jsonl;
use slate_media::motion_engine::{
    default_hymotion_config, ground_snap_motion_clip, resample_motion_clip, HyMotionEngine,
};
use slate_media::papercraft::terrain::{export_terrain_glb, TerrainSpec};
use slate_media::runtime_manager::discover_runtime_paths;
use slate_ports::{MotionClip, MotionPromptBeat, MotionRequest, RigClass, SMPL_H_JOINT_NAMES};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn export_milo_to(out_dir: &Path) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(out_dir).expect("create milo dir");
    let script = repo_root().join("viewer/papercraft/tools/export-character-glb.mjs");
    let example = repo_root().join("viewer/papercraft/examples/Milo-v2.json");
    let status = Command::new("node")
        .arg(&script)
        .arg(&example)
        .arg(out_dir)
        .status()
        .expect("run export-character-glb.mjs");
    assert!(status.success(), "export-character-glb.mjs failed");
    (
        out_dir.join("character.glb"),
        out_dir.join("character_meta.json"),
    )
}

#[tokio::test]
#[ignore = "requires local Blender 5.x and Node"]
async fn live_blender_5_smoke_render() {
    let paths = discover_runtime_paths(None);
    let blender_bin = paths.blender_bin.expect("Blender binary not found");
    println!("Using Blender: {}", blender_bin.display());

    let work = PathBuf::from("/tmp/slate-live-blender-smoke");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();

    let (glb_path, meta_path) = export_milo_to(&work.join("milo"));
    let terrain = TerrainSpec::night_cliff_preset();
    let terrain_glb = work.join("terrain.glb");
    let terrain_bytes = export_terrain_glb(&terrain).expect("export terrain glb");
    std::fs::write(&terrain_glb, terrain_bytes).expect("write terrain glb");

    // Optional real speech-swift JSONL if present
    let speech_jsonl = PathBuf::from("/tmp/speech-test-motion.jsonl");
    let lip_track = if speech_jsonl.is_file() {
        let raw = std::fs::read_to_string(&speech_jsonl).unwrap();
        Some(parse_avatar_motion_jsonl("milo", &raw, 24).expect("parse speech-swift jsonl"))
    } else {
        None
    };

    let frames = 3u32;
    let ground_y = terrain.height_at(0.0, 0.0);
    let hip_height = std::fs::read_to_string(&meta_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("hip_height").and_then(|h| h.as_f64()))
        .map(|h| h as f32)
        .filter(|h| h.is_finite() && *h > 0.2)
        .unwrap_or(1.33);
    let hip_y = ground_y + hip_height;
    let facial_frames = build_solved_facial_sequence(
        24,
        frames,
        &[DialogueSpan {
            speaker_id: "milo".to_string(),
            start_frame: 0,
            end_frame: frames,
            text: "Hello from headless Blender.".to_string(),
        }],
        lip_track.as_ref(),
        None,
    );

    let mut clip = MotionClip {
        actor_id: "milo".to_string(),
        fps: 24,
        joint_names: SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect(),
        root_translations: vec![[0.0, hip_y, 0.0]; frames as usize],
        joint_rotations_xyzw: vec![
            vec![[0.0, 0.0, 0.0, 1.0]; SMPL_H_JOINT_NAMES.len()];
            frames as usize
        ],
    };
    ground_snap_motion_clip(&mut clip, Some(&terrain), hip_height);
    let body_motion = AssemblyBodyMotion {
        joint_names: clip.joint_names.clone(),
        root_translations: clip
            .root_translations
            .iter()
            .map(|p| yup_to_blender_pos(*p))
            .collect(),
        joint_quats_wxyz: clip
            .joint_rotations_xyzw
            .iter()
            .map(|row| row.iter().map(|q| yup_to_blender_quat_wxyz(*q)).collect())
            .collect(),
    };

    let manifest = BlenderAssemblyManifest {
        shot_id: "live-smoke".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: frames,
        width_px: 640,
        height_px: 360,
        render_tier: BlenderRenderTier::ReviewEevee,
        render_frames: None,
        atmosphere: AssemblyAtmosphere::default(),
        terrain_glb: Some(terrain_glb),
        terrain_albedo_png: None,
        water_level: Some(-0.2),
        interior_set: None,
        focus_actor_id: Some("milo".to_string()),
        props: vec![],
        actors: vec![AssemblyActor {
            actor_id: "milo".to_string(),
            glb_path,
            meta_json_path: meta_path,
            body_motion: Some(body_motion),
            facial_frames,
            enable_hair_curves: true,
            enable_cloth_sim: false,
            yaw_deg: 0.0,
        }],
        prop_interactions: vec![],
        camera_cues: vec![AssemblyCameraCue {
            frame: 0,
            position: yup_to_blender_pos([0.9, ground_y + 2.15, 7.6]),
            target: yup_to_blender_pos([0.0, ground_y + 1.95, 0.0]),
            lens_mm: 40.0,
            is_hard_cut: true,
        }],
    };

    let out_dir = work.join("frames");
    let work_dir = work.join("work");
    let assembler = HeadlessBlenderAssembler::new(blender_bin);
    let rendered = assembler
        .assemble_and_render(
            &manifest,
            &work_dir,
            &out_dir,
            CancellationToken::new(),
            None,
        )
        .await
        .expect("Blender 5.3.1 assemble_and_render failed");

    assert_eq!(rendered.len(), frames as usize);
    for f in &rendered {
        println!(
            "Rendered frame {}: {} ({} bytes)",
            f.frame,
            f.path.display(),
            f.size_bytes
        );
    }
}

#[tokio::test]
#[ignore = "requires local HY-Motion 1.0 weights and MPS"]
async fn live_hymotion_mps_smoke() {
    let paths = discover_runtime_paths(None);
    let mut cfg = default_hymotion_config(&paths.runtime_root);
    cfg.workspace_root = PathBuf::from("/tmp/slate-live-hymotion-smoke");
    let _ = std::fs::remove_dir_all(&cfg.workspace_root);
    std::fs::create_dir_all(&cfg.workspace_root).unwrap();

    println!(
        "Testing HY-Motion MPS: python={} repo={} model={}",
        cfg.python_executable.display(),
        cfg.repo_dir.display(),
        cfg.model_dir.display()
    );
    let engine = HyMotionEngine::new(cfg);
    let req = MotionRequest {
        actor_id: "milo".to_string(),
        rig_class: RigClass::Humanoid,
        rig_path: None,
        fps: 30,
        beats: vec![MotionPromptBeat {
            start_sec: 0.0,
            duration_sec: 1.5,
            prompt: "a person walks forward calmly and waves their right hand".to_string(),
        }],
        seed: 42,
        cancellation: CancellationToken::new(),
    };
    let t0 = std::time::Instant::now();
    let clips = engine
        .generate_batch(&[req])
        .await
        .expect("HY-Motion MPS generate_batch failed");
    let dt = t0.elapsed();
    assert_eq!(clips.len(), 1);
    let resampled = resample_motion_clip(&clips[0], 24);
    println!(
        "HY-Motion MPS succeeded in {:.1}s: {} src frames @ {} fps -> {} resampled frames @ 24 fps ({} joints)",
        dt.as_secs_f32(),
        clips[0].frame_count(),
        clips[0].fps,
        resampled.frame_count(),
        resampled.joint_names.len()
    );
    assert!(resampled.frame_count() >= 12);
    assert_eq!(resampled.joint_names.len(), SMPL_H_JOINT_NAMES.len());
}

#[tokio::test]
#[ignore = "requires local HY-Motion 1.0 weights, MPS, Blender 5.x, and Node"]
async fn live_hymotion_to_blender_smoke() {
    let paths = discover_runtime_paths(None);
    let blender_bin = paths.blender_bin.clone().expect("Blender binary not found");
    let work = PathBuf::from("/tmp/slate-live-hymotion-blender");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();

    let (glb_path, meta_path) = export_milo_to(&work.join("milo"));
    let terrain = TerrainSpec::night_cliff_preset();
    let terrain_glb = work.join("terrain.glb");
    std::fs::write(&terrain_glb, export_terrain_glb(&terrain).unwrap()).unwrap();
    let hip_height = std::fs::read_to_string(&meta_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("hip_height").and_then(|h| h.as_f64()))
        .map(|h| h as f32)
        .filter(|h| h.is_finite() && *h > 0.2)
        .unwrap_or(1.33);

    let mut cfg = default_hymotion_config(&paths.runtime_root);
    cfg.workspace_root = work.join("hymotion");
    let engine = HyMotionEngine::new(cfg);
    let clips = engine
        .generate_batch(&[MotionRequest {
            actor_id: "milo".to_string(),
            rig_class: RigClass::Humanoid,
            rig_path: None,
            fps: 24,
            beats: vec![MotionPromptBeat {
                start_sec: 0.0,
                duration_sec: 1.5,
                prompt:
                    "a person sits relaxed with one hand resting on a table, gently looking ahead"
                        .to_string(),
            }],
            seed: 42,
            cancellation: CancellationToken::new(),
        }])
        .await
        .expect("HY-Motion MPS generate_batch failed");
    let mut clip = resample_motion_clip(&clips[0], 24);
    let frames = 3u32;
    clip.root_translations.truncate(frames as usize);
    clip.joint_rotations_xyzw.truncate(frames as usize);
    ground_snap_motion_clip(&mut clip, Some(&terrain), hip_height);

    let body_motion = AssemblyBodyMotion {
        joint_names: clip.joint_names.clone(),
        root_translations: clip
            .root_translations
            .iter()
            .map(|p| yup_to_blender_pos(*p))
            .collect(),
        joint_quats_wxyz: clip
            .joint_rotations_xyzw
            .iter()
            .map(|row| row.iter().map(|q| yup_to_blender_quat_wxyz(*q)).collect())
            .collect(),
    };
    println!(
        "Retargeted root0={:?} pelvis_q0={:?} left_shoulder_q0={:?}",
        body_motion.root_translations[0],
        body_motion.joint_quats_wxyz[0][0],
        body_motion.joint_quats_wxyz[0][16]
    );

    let ground_y = terrain.height_at(0.0, 0.0);
    let manifest = BlenderAssemblyManifest {
        shot_id: "hm-blender-smoke".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: frames,
        width_px: 640,
        height_px: 360,
        render_tier: BlenderRenderTier::ReviewEevee,
        render_frames: None,
        atmosphere: AssemblyAtmosphere::default(),
        terrain_glb: Some(terrain_glb),
        terrain_albedo_png: None,
        water_level: None,
        interior_set: None,
        focus_actor_id: Some("milo".to_string()),
        props: vec![],
        actors: vec![AssemblyActor {
            actor_id: "milo".to_string(),
            glb_path,
            meta_json_path: meta_path,
            body_motion: Some(body_motion),
            facial_frames: vec![],
            enable_hair_curves: true,
            enable_cloth_sim: false,
            yaw_deg: 0.0,
        }],
        prop_interactions: vec![],
        camera_cues: vec![AssemblyCameraCue {
            frame: 0,
            position: yup_to_blender_pos([1.4, ground_y + 2.2, 6.2]),
            target: yup_to_blender_pos([0.0, ground_y + 1.85, 0.0]),
            lens_mm: 40.0,
            is_hard_cut: true,
        }],
    };
    let rendered = HeadlessBlenderAssembler::new(blender_bin)
        .assemble_and_render(
            &manifest,
            &work.join("work"),
            &work.join("frames"),
            CancellationToken::new(),
            None,
        )
        .await
        .expect("Blender smoke render failed");
    assert_eq!(rendered.len(), frames as usize);
    for f in rendered {
        println!("Rendered {}: {} bytes", f.path.display(), f.size_bytes);
    }
}
