//! Pure-Rust Two-Pool Filmmaking Pipeline Orchestrator.
//!
//! Replaces `node studio-scene-pipeline.mjs` with a single Rust-owned DAG:
//! - **`cloud_sem` (concurrency 6):** Parallelizes all cloud/API creative roles
//!   (Director, Character Designer, Terrain Designer, Prop Generators & Critics,
//!   Layout, Camera Operator, Facial Acting, Multi-Speaker Gemini TTS, DeepSeek
//!   Vision Critique).
//! - **`local_gpu_sem` (concurrency 1):** Strictly serializes heavy local Apple
//!   Silicon unified-memory jobs (`soniqo/speech-swift` MLX Audio2Face,
//!   HY-Motion 1.0 sequential-unload batch worker, Headless Blender Assembly &
//!   Rendering) so 24 GB unified memory is never oversubscribed.
//!
//! Zero model soup is exposed to the user: every engine sits behind a Rust
//! port trait and falls back gracefully if optional local weights aren't present.

#![forbid(unsafe_code)]

use crate::web_studio::{
    CharacterRecord, DialogueCue, MovieAct, MovieDocument, MovieScene, MovieShot,
    PapercraftObjectRecord, ShotObjectPlacement, StudioProject, StudioState,
};
use serde::{Deserialize, Serialize};
use slate_agents::{
    critique_rendered_keyframes, strip_json_fences, AssetGenerationRequest, AssetKind,
    CharacterDesignPlan, CharacterDesignRequest, ChoreographyActorSummary, ChoreographyPropSummary,
    ChoreographyRequest, CritiqueKeyframe, DialogueTurn, FacialActingRequest, GeminiAccountPool,
    GeminiTtsClient, MultiSpeakerTtsRequest, PapercraftStudio, SpeakerVoice, TerrainDesignRequest,
    VisionCritiqueRequest,
};
use slate_domain::CancellationToken;
use slate_media::{
    analyze_orthographic_review, apply_calm_companion_arms, apply_capsule_arm_clearance,
    apply_choreography_pose_layer, apply_seated_arm_clearance, apply_upright_pelvis_guard,
    apply_waypoint_root_path, build_idle_living_facial_sequence, build_solved_facial_sequence,
    build_stage_layout_summary, default_hymotion_config, discover_runtime_paths, encode_rgb_png,
    export_terrain_glb, furniture_aabbs_from_interior, ground_snap_fk_feet,
    ground_snap_motion_clip, limit_joint_angular_velocity, pack_bytes, paper_bytes,
    solve_actor_placements, solve_safe_camera_cues, split_choreography_to_motion_beats,
    stabilize_seated_motion, stabilize_standing_dance_motion, template_bytes,
    waypoints_have_pose_offsets, yup_to_blender_pos, yup_to_blender_quat_wxyz, ActorSpatialRole,
    AssembledFrame, AssemblyActor, AssemblyAtmosphere, AssemblyBarCounter, AssemblyBarTable,
    AssemblyBodyMotion, AssemblyCameraCue, AssemblyCrowdDancer, AssemblyInteriorSet, AssemblyProp,
    AssemblyPropInteraction, AssemblyPropKeyframe, AssemblySeat, BlenderAssemblyManifest,
    BlenderRenderTier, ChoreographyScript, DialogueSpan, FacialPerformanceTrack,
    FrameProgressCallback, HeadlessBlenderAssembler, HyMotionEngine, PapercraftCharacterSpec,
    PapercraftSpec, RecordedLipSyncEngine, RecordedMotionEngine, RigRestPose, SpatialActorInput,
    SpatialSolveConfig, SpeechSwiftLipSyncEngine, TerrainSpec,
};
use slate_ports::{
    LipSyncEngine, LipSyncRequest, LipSyncTrack, MotionClip, MotionEngine, MotionPromptBeat,
    MotionRequest, RigClass,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinSet;

/// Request handed to [`RustFilmPipeline`].
#[derive(Clone, Debug)]
pub enum FilmPipelineRequest {
    NewFilm {
        title: String,
        premise: String,
        scene_prompt: String,
        auto_scene: bool,
        aspect_ratio: String,
        fps: u32,
        duration_frames: u32,
        render_tier: Option<BlenderRenderTier>,
        resolution_override: Option<(u32, u32)>,
    },
    NextScene {
        project_id: String,
        movie_id: String,
        scene_prompt: String,
        auto_scene: bool,
        duration_frames: u32,
    },
    ReviseScene {
        project_id: String,
        movie_id: String,
        scene_index: usize,
        notes: String,
    },
}

/// Live events emitted back to GPUI Studio.
#[derive(Clone, Debug)]
pub enum OrchestratorEvent {
    Progress {
        step: u32,
        total: u32,
        label: String,
    },
    FrameReady {
        project_id: String,
        movie_id: String,
        scene_index: usize,
        frame: u32,
        path: PathBuf,
    },
    Done {
        project_id: String,
        movie_id: String,
        scene_index: usize,
        message: String,
    },
    Error(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DirectorBeat {
    frame: u32,
    action: String,
    thought: String,
    camera: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DirectorAsset {
    kind: String,
    brief: String,
    placement: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DirectorDialogueLine {
    speaker: String,
    text: String,
    #[serde(default)]
    delivery: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DirectorCastMember {
    #[serde(default)]
    name: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    appearance: String,
    #[serde(default)]
    costume: String,
    #[serde(default)]
    motion_prompt: String,
    #[serde(default)]
    start: [f32; 3],
    #[serde(default)]
    facing_deg: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DirectorSetDesign {
    #[serde(default)]
    wall_hex: Option<String>,
    #[serde(default)]
    floor_hex: Option<String>,
    #[serde(default)]
    wood_hex: Option<String>,
    #[serde(default)]
    accent_hex: Option<String>,
    #[serde(default)]
    warm_light_hex: Option<String>,
    #[serde(default)]
    cool_light_hex: Option<String>,
    #[serde(default)]
    shelf_glow_hex: Option<String>,
    #[serde(default)]
    bottle_palette: Vec<String>,
    #[serde(default)]
    crowd_density: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DirectorPlan {
    #[serde(default)]
    style: String,
    #[serde(default)]
    character: String,
    #[serde(default)]
    costume: String,
    #[serde(default)]
    cast: Vec<DirectorCastMember>,
    #[serde(default)]
    terrain: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    motion_prompt: String,
    #[serde(default)]
    start: [f32; 3],
    #[serde(default)]
    lighting: String,
    #[serde(default)]
    set_design: Option<DirectorSetDesign>,
    #[serde(default)]
    score: Vec<DirectorBeat>,
    #[serde(default)]
    assets: Vec<DirectorAsset>,
    #[serde(default)]
    dialogue: Vec<DirectorDialogueLine>,
}

/// Pure-Rust two-pool film production pipeline.
pub struct RustFilmPipeline {
    pub state: StudioState,
    cloud_sem: Arc<Semaphore>,
    local_gpu_sem: Arc<Semaphore>,
}

impl RustFilmPipeline {
    pub fn new(state: StudioState) -> Self {
        Self {
            state,
            cloud_sem: Arc::new(Semaphore::new(6)),
            local_gpu_sem: Arc::new(Semaphore::new(1)),
        }
    }

    /// Canonical directory holding rendered Blender PNG frames for a scene.
    pub fn scene_render_dir(
        storage_dir: &Path,
        project_id: &str,
        movie_id: &str,
        scene_id: &str,
    ) -> PathBuf {
        storage_dir
            .join("renders")
            .join(project_id)
            .join(movie_id)
            .join(scene_id)
    }

    /// Spawn the pipeline on Tokio and return an event receiver for GPUI.
    pub fn run(&self, req: FilmPipelineRequest) -> mpsc::UnboundedReceiver<OrchestratorEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let state = self.state.clone();
        let cloud_sem = self.cloud_sem.clone();
        let local_gpu_sem = self.local_gpu_sem.clone();

        tokio::spawn(async move {
            let res = match req {
                FilmPipelineRequest::NewFilm {
                    title,
                    premise,
                    scene_prompt,
                    auto_scene,
                    aspect_ratio,
                    fps,
                    duration_frames,
                    render_tier,
                    resolution_override,
                } => {
                    run_new_film(
                        state,
                        cloud_sem,
                        local_gpu_sem,
                        tx.clone(),
                        title,
                        premise,
                        scene_prompt,
                        auto_scene,
                        aspect_ratio,
                        fps,
                        duration_frames,
                        render_tier,
                        resolution_override,
                    )
                    .await
                }
                FilmPipelineRequest::NextScene {
                    project_id,
                    movie_id,
                    scene_prompt,
                    auto_scene,
                    duration_frames,
                } => {
                    run_next_scene(
                        state,
                        cloud_sem,
                        local_gpu_sem,
                        tx.clone(),
                        project_id,
                        movie_id,
                        scene_prompt,
                        auto_scene,
                        duration_frames,
                    )
                    .await
                }
                FilmPipelineRequest::ReviseScene {
                    project_id,
                    movie_id,
                    scene_index,
                    notes,
                } => {
                    run_revise_scene(
                        state,
                        cloud_sem,
                        local_gpu_sem,
                        tx.clone(),
                        project_id,
                        movie_id,
                        scene_index,
                        notes,
                    )
                    .await
                }
            };
            if let Err(err) = res {
                let _ = tx.send(OrchestratorEvent::Error(err));
            }
        });

        rx
    }
}

/// On-demand headless Blender render helper exposed for GPUI `⌘R` (EEVEE review)
/// and `⌘E` (Cycles Metal master export).
pub async fn render_scene_with_blender(
    state: &StudioState,
    project_id: &str,
    movie_id: &str,
    scene_index: usize,
    tier: BlenderRenderTier,
    output_dir_override: Option<PathBuf>,
    on_frame: Option<FrameProgressCallback>,
) -> Result<Vec<AssembledFrame>, String> {
    let (project, movie, scene, shot) = {
        let db = state
            .db
            .read()
            .map_err(|_| "db lock poisoned".to_string())?;
        let p = db
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
            .ok_or_else(|| "Project not found".to_string())?;
        let m = p
            .movies
            .iter()
            .find(|m| m.id == movie_id)
            .cloned()
            .ok_or_else(|| "Movie not found".to_string())?;
        let s = m
            .acts
            .first()
            .and_then(|a| a.scenes.get(scene_index))
            .cloned()
            .ok_or_else(|| "Scene not found".to_string())?;
        let sh = s
            .shots
            .first()
            .cloned()
            .ok_or_else(|| "Shot not found".to_string())?;
        (p, m, s, sh)
    };

    let runtime_paths = discover_runtime_paths(None);
    let Some(blender_bin) = runtime_paths.blender_bin.clone() else {
        return Err("Blender not installed. Install Blender to render.".to_string());
    };
    let work_dir = state
        .storage_dir
        .join("pipeline-runs")
        .join(format!("render-{}-{}", scene.id, shot.id));
    let assets_dir = work_dir.join("assets");
    std::fs::create_dir_all(&assets_dir).map_err(|e| format!("mkdir assets: {e}"))?;

    let is_master = matches!(tier, BlenderRenderTier::MasterCycles { .. });
    let mut manifest = prepare_assembly_manifest(
        state,
        &runtime_paths,
        &assets_dir,
        &project,
        &movie,
        &scene,
        &shot,
        &shot.notes,
        is_master,
        None,
        &[],
        None,
    )
    .await?;
    manifest.render_tier = tier;

    let out_dir = output_dir_override.unwrap_or_else(|| {
        RustFilmPipeline::scene_render_dir(&state.storage_dir, &project.id, &movie.id, &scene.id)
    });
    let assembler = HeadlessBlenderAssembler::new(blender_bin);
    assembler
        .assemble_and_render(
            &manifest,
            &work_dir.join("blender-work"),
            &out_dir,
            CancellationToken::new(),
            on_frame,
        )
        .await
        .map_err(|e| format!("Blender render failed: {e}"))
}

// ============================================================================
// Validation Closures for Bounded Agent Repair Loops
// ============================================================================

fn validate_character_plan(plan: &CharacterDesignPlan) -> Result<String, String> {
    let mut settings = slate_media::default_character_settings_map();
    for (k, v) in &plan.settings_patch {
        settings.insert(k.clone(), v.clone());
    }
    let spec = PapercraftCharacterSpec {
        format: slate_media::CHARACTER_FORMAT_V1.to_string(),
        name: if plan.name.trim().is_empty() {
            "Character".to_string()
        } else {
            plan.name.trim().to_string()
        },
        settings,
    };
    let normalized = spec.normalize().map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&normalized).map_err(|e| e.to_string())
}

fn validate_terrain_json(raw: &str) -> Result<String, String> {
    let spec: TerrainSpec = serde_json::from_str(raw).map_err(|e| format!("JSON error: {e}"))?;
    spec.validate().map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&spec).map_err(|e| e.to_string())
}

fn validate_facial_track_json(raw: &str) -> Result<String, String> {
    let track: FacialPerformanceTrack =
        serde_json::from_str(raw).map_err(|e| format!("JSON error: {e}"))?;
    track.validate().map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&track).map_err(|e| e.to_string())
}

fn validate_choreography_json(raw: &str) -> Result<String, String> {
    let script: ChoreographyScript =
        serde_json::from_str(raw).map_err(|e| format!("JSON error: {e}"))?;
    script.validate().map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&script).map_err(|e| e.to_string())
}

fn validate_papercraft_asset_json(raw: &str) -> Result<String, String> {
    let spec: PapercraftSpec = serde_json::from_str(raw).map_err(|e| format!("JSON error: {e}"))?;
    spec.validate_standalone().map_err(|e| e.to_string())?;
    let review = analyze_orthographic_review(&spec, None, 0.0).map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&review).map_err(|e| e.to_string())
}

// ============================================================================
// Helpers
// ============================================================================

fn emit_progress(
    tx: &mpsc::UnboundedSender<OrchestratorEvent>,
    step: u32,
    total: u32,
    label: &str,
) {
    let _ = tx.send(OrchestratorEvent::Progress {
        step,
        total,
        label: label.to_string(),
    });
}

fn resolve_dimensions(aspect_ratio: &str) -> (u32, u32) {
    if aspect_ratio.contains("9:16") {
        (540, 960)
    } else if aspect_ratio.contains("1:1") {
        (720, 720)
    } else {
        (960, 540)
    }
}

async fn plan_director(
    studio: &PapercraftStudio,
    brief: &str,
    duration_frames: u32,
) -> Result<DirectorPlan, String> {
    let prompt = format!(
        "Direct an original stylized 3D short scene for Slate.\n\
         Brief: {brief}\n\
         Duration: {duration_frames} frames at 24 fps.\n\
         Return ONLY raw JSON: {{\
         \"style\":\"palette & silhouettes\",\
         \"character\":\"lead identity & appearance\",\
         \"costume\":\"lead top & bottom description\",\
         \"cast\":[{{\"name\":\"...\",\"role\":\"Lead|Companion|Dancer\",\"appearance\":\"...\",\"costume\":\"...\",\"motion_prompt\":\"natural language body posture & movement for motion diffusion\",\"start\":[0,0,0],\"facing_deg\":0}}],\
         \"terrain\":\"ground/floor & venue/sky mood\",\
         \"path\":\"overall actor movement path in Y-up world coordinates\",\
         \"motion_prompt\":\"lead natural language body motion prompt\",\
         \"start\":[0,0,0],\
         \"lighting\":\"lighting mood\",\
         \"set_design\":{{\"wall_hex\":\"#281e24\",\"floor_hex\":\"#2c1e16\",\"wood_hex\":\"#45291a\",\"accent_hex\":\"#6e2632\",\"warm_light_hex\":\"#ffc078\",\"cool_light_hex\":\"#4bd6c7\",\"shelf_glow_hex\":\"#c9742b\",\"bottle_palette\":[\"#b86b24\",\"#245c3e\",\"#4d5428\",\"#6e222b\"],\"crowd_density\":4}},\
         \"score\":[{{\"frame\":0,\"action\":\"...\",\"thought\":\"...\",\"camera\":\"...\"}}],\
         \"assets\":[{{\"kind\":\"prop\",\"brief\":\"...\",\"placement\":\"...\"}}],\
         \"dialogue\":[{{\"speaker\":\"Lead\",\"text\":\"...\",\"delivery\":\"...\"}}]\
         }}.\nInclude 1-3 distinct entries in cast when the brief mentions multiple people. For indoor venues (bar/lounge/cafe), architecture, counter, stools, lighting, shelves, and dancing crowd are handled by set_design + cast; keep assets empty [] or at most 1 small tabletop accent prop (<0.4m, e.g. candle, vase, cocktail garnish) — NEVER generate canopies, stages, lamps, counters, stools, or proxy people in assets. Include 0 dialogue lines when the brief asks for silent acting or no speech."
    );
    let raw = studio
        .generate_raw_json_prompt("director", &prompt)
        .await
        .map_err(|e| format!("Director failed: {e}"))?;
    let cleaned = strip_json_fences(&raw);
    serde_json::from_str::<DirectorPlan>(&cleaned)
        .map_err(|e| format!("Director returned invalid JSON: {e}"))
}

fn bake_character_glb(
    repo_root: &Path,
    char_record: &CharacterRecord,
    out_dir: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir char bake dir: {e}"))?;
    let script = [
        repo_root.join("viewer/papercraft/tools/export-character-glb.mjs"),
        repo_root.join("engine/papercraft/tools/export-character-glb.mjs"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .ok_or_else(|| "export-character-glb.mjs not found in resources".to_string())?;

    let rec_path = out_dir.join("character_record.json");
    std::fs::write(
        &rec_path,
        serde_json::to_vec_pretty(char_record).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("write character_record.json: {e}"))?;

    let output = Command::new("node")
        .arg(&script)
        .arg(&rec_path)
        .arg(out_dir)
        .output()
        .map_err(|e| format!("spawn node exporter: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "character GLB export failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok((
        out_dir.join("character.glb"),
        out_dir.join("character_meta.json"),
    ))
}

fn export_prop_glb(spec_json: &str, out_path: &Path) -> Result<PathBuf, String> {
    let (_, uv) = template_bytes(spec_json.as_bytes()).map_err(|e| e.to_string())?;
    let png = paper_bytes(spec_json.as_bytes()).map_err(|e| e.to_string())?;
    let glb = pack_bytes(spec_json.as_bytes(), &uv, &png).map_err(|e| e.to_string())?;
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(out_path, glb).map_err(|e| e.to_string())?;
    Ok(out_path.to_path_buf())
}

fn build_hymotion_engine(runtime_paths: &slate_media::RuntimePaths) -> Option<HyMotionEngine> {
    if runtime_paths.hymotion_python.is_some() && runtime_paths.hymotion_repo.is_some() {
        let mut cfg = default_hymotion_config(&runtime_paths.runtime_root);
        if let Some(p) = &runtime_paths.hymotion_python {
            cfg.python_executable = p.clone();
        }
        if let Some(r) = &runtime_paths.hymotion_repo {
            cfg.repo_dir = r.clone();
        }
        if let Some(m) = &runtime_paths.hymotion_model_dir {
            cfg.model_dir = m.clone();
        }
        cfg.model_dir.is_dir().then(|| HyMotionEngine::new(cfg))
    } else {
        None
    }
}

fn read_meta_scale_and_heights(meta_path: &Path) -> (f32, f32, f32, f32) {
    let val = std::fs::read_to_string(meta_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let hip_raw = val
        .as_ref()
        .and_then(|v| v.get("hip_height").and_then(|h| h.as_f64()))
        .map(|h| h as f32)
        .filter(|h| h.is_finite() && *h > 0.2)
        .unwrap_or(1.33);
    let mscale = val
        .as_ref()
        .and_then(|v| v.get("meter_scale").and_then(|h| h.as_f64()))
        .map(|h| h as f32)
        .filter(|h| h.is_finite() && *h > 0.1 && *h < 2.0)
        .unwrap_or(0.47);
    let hip_m = val
        .as_ref()
        .and_then(|v| v.get("hip_height_m").and_then(|h| h.as_f64()))
        .map(|h| h as f32)
        .filter(|h| h.is_finite() && *h > 0.2)
        .unwrap_or(hip_raw * mscale);
    let eye_m = val
        .as_ref()
        .and_then(|v| v.get("eye_height_m").and_then(|h| h.as_f64()))
        .map(|h| h as f32)
        .filter(|h| h.is_finite() && *h > 0.5)
        .unwrap_or(1.48);
    (hip_raw, mscale, hip_m, eye_m)
}

fn build_facial_acting_brief(base: &str) -> String {
    // Universal facial acting craft rules live in FACIAL_ACTING_GUIDE;
    // keep the shot brief clean and free of scene-specific templates.
    base.to_string()
}

fn is_valid_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

fn prop_exceeds_indoor_span(spec_json: &str, max_span_m: f32) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(spec_json) else {
        return false;
    };
    let Some(parts) = val.get("parts").and_then(|p| p.as_array()) else {
        return false;
    };
    if parts.len() > 45 {
        return true;
    }
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    let mut saw_any = false;
    for part in parts {
        if let Some(pos) = part
            .get("pos")
            .or_else(|| part.get("position"))
            .and_then(|v| v.as_array())
        {
            if pos.len() == 3 {
                let x = pos[0].as_f64().unwrap_or(0.0) as f32;
                let y = pos[1].as_f64().unwrap_or(0.0) as f32;
                let z = pos[2].as_f64().unwrap_or(0.0) as f32;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                min_z = min_z.min(z);
                max_z = max_z.max(z);
                saw_any = true;
            }
        }
    }
    saw_any
        && ((max_x - min_x) > max_span_m
            || (max_y - min_y) > max_span_m
            || (max_z - min_z) > max_span_m)
}

fn build_indoor_set_if_applicable(
    brief: &str,
    terrain_prompt: &str,
    num_actors: usize,
    set_design: Option<&DirectorSetDesign>,
) -> Option<AssemblyInteriorSet> {
    let hay = format!("{} {}", brief.to_lowercase(), terrain_prompt.to_lowercase());
    let is_bar = [
        "bar",
        "pub",
        "tavern",
        "lounge",
        "cocktail",
        "nightclub",
        "club",
        "cafe",
        "diner",
    ]
    .iter()
    .any(|kw| hay.contains(kw));
    if !is_bar {
        return None;
    }
    let seated_count = num_actors.clamp(1, 2);
    let mut stools = Vec::new();
    for i in 0..seated_count {
        let sx = if seated_count == 1 {
            0.0
        } else {
            -0.52 + i as f32 * 1.58
        };
        stools.push(AssemblySeat {
            id: format!("stool_{i}"),
            position: [sx, 0.0, 0.0],
            seat_height: 0.72,
            radius: 0.22,
        });
    }
    let want_crowd = hay.contains("crowd") || hay.contains("danc");
    let mut crowd_dancers = if want_crowd {
        vec![
            AssemblyCrowdDancer {
                id: "d0".to_string(),
                position: [-0.96, -3.85],
                height_m: 1.72,
                color_hex: "#322640".to_string(),
                phase: 0.2,
                glb_path: None,
                meta_json_path: None,
            },
            AssemblyCrowdDancer {
                id: "d1".to_string(),
                position: [1.12, -3.75],
                height_m: 1.64,
                color_hex: "#213242".to_string(),
                phase: 1.5,
                glb_path: None,
                meta_json_path: None,
            },
            AssemblyCrowdDancer {
                id: "d2".to_string(),
                position: [-1.32, -3.15],
                height_m: 1.80,
                color_hex: "#3d2630".to_string(),
                phase: 2.7,
                glb_path: None,
                meta_json_path: None,
            },
            AssemblyCrowdDancer {
                id: "d3".to_string(),
                position: [0.98, -3.05],
                height_m: 1.58,
                color_hex: "#262d3d".to_string(),
                phase: 3.9,
                glb_path: None,
                meta_json_path: None,
            },
            AssemblyCrowdDancer {
                id: "d4".to_string(),
                position: [-1.15, -2.35],
                height_m: 1.76,
                color_hex: "#2e2138".to_string(),
                phase: 5.0,
                glb_path: None,
                meta_json_path: None,
            },
            AssemblyCrowdDancer {
                id: "d5".to_string(),
                position: [1.46, -2.30],
                height_m: 1.68,
                color_hex: "#2e283b".to_string(),
                phase: 0.9,
                glb_path: None,
                meta_json_path: None,
            },
            AssemblyCrowdDancer {
                id: "d6".to_string(),
                position: [-1.56, -1.70],
                height_m: 1.84,
                color_hex: "#262a3a".to_string(),
                phase: 2.1,
                glb_path: None,
                meta_json_path: None,
            },
            AssemblyCrowdDancer {
                id: "d7".to_string(),
                position: [1.62, -1.65],
                height_m: 1.56,
                color_hex: "#382433".to_string(),
                phase: 3.3,
                glb_path: None,
                meta_json_path: None,
            },
        ]
    } else {
        Vec::new()
    };
    if let Some(cap) = set_design.and_then(|d| d.crowd_density) {
        crowd_dancers.truncate(cap.clamp(6, 8) as usize);
    }
    let pick_hex = |opt: Option<&String>, default: &str| -> String {
        opt.filter(|s| is_valid_hex_color(s))
            .cloned()
            .unwrap_or_else(|| default.to_string())
    };
    let shelf_glow_hex = set_design
        .and_then(|d| d.shelf_glow_hex.as_ref())
        .filter(|s| is_valid_hex_color(s))
        .cloned();
    let bottle_palette = set_design
        .map(|d| {
            d.bottle_palette
                .iter()
                .filter(|s| is_valid_hex_color(s))
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Some(AssemblyInteriorSet {
        venue_type: "bar".to_string(),
        room_size: [10.0, 9.0, 3.5],
        wall_color_hex: pick_hex(set_design.and_then(|d| d.wall_hex.as_ref()), "#281e24"),
        floor_color_hex: pick_hex(set_design.and_then(|d| d.floor_hex.as_ref()), "#2c1e16"),
        wood_color_hex: pick_hex(set_design.and_then(|d| d.wood_hex.as_ref()), "#45291a"),
        accent_color_hex: pick_hex(set_design.and_then(|d| d.accent_hex.as_ref()), "#6e2632"),
        warm_light_hex: pick_hex(
            set_design.and_then(|d| d.warm_light_hex.as_ref()),
            "#ffc078",
        ),
        cool_light_hex: pick_hex(
            set_design.and_then(|d| d.cool_light_hex.as_ref()),
            "#4bd6c7",
        ),
        bar_counter: Some(AssemblyBarCounter {
            center_xy: [0.0, 0.72],
            length: 4.6,
            depth: 0.62,
            height: 0.96,
            yaw_deg: 0.0,
        }),
        bar_table: if hay.contains("table") || seated_count >= 2 {
            Some(AssemblyBarTable {
                center_xy: [-0.18, -0.26],
                radius: 0.36,
                height: 0.90,
            })
        } else {
            None
        },
        stools,
        has_backbar_shelves: true,
        has_dance_floor_lights: true,
        crowd_dancers,
        shelf_glow_hex,
        bottle_palette,
    })
}

fn offset_motion_clip_xz(clip: &mut MotionClip, target_xz: [f32; 2], scale: f32) {
    let Some(first) = clip.root_translations.first().copied() else {
        return;
    };
    let s = scale.clamp(0.6, 1.8);
    for p in &mut clip.root_translations {
        p[0] = target_xz[0] + (p[0] - first[0]) * s;
        p[2] = target_xz[1] + (p[2] - first[2]) * s;
    }
}

fn convert_clip_to_blender(clip: &MotionClip) -> AssemblyBodyMotion {
    AssemblyBodyMotion {
        joint_names: clip.joint_names.clone(),
        root_translations: clip
            .root_translations
            .iter()
            .map(|&p| yup_to_blender_pos(p))
            .collect(),
        joint_quats_wxyz: clip
            .joint_rotations_xyzw
            .iter()
            .map(|frame| frame.iter().map(|&q| yup_to_blender_quat_wxyz(q)).collect())
            .collect(),
    }
}

fn build_terrain_layout_summary(terrain: &TerrainSpec) -> String {
    // Compute walkable plateau/path elevation (median of path samples or non-drop side),
    // never blindly trusting height_at(0,0) which can fall halfway down a sheer cliff face!
    let mut walkable_samples = Vec::new();
    for feat in &terrain.features {
        if let slate_media::TerrainFeature::Path { points, .. } = feat {
            for p in points {
                walkable_samples.push(terrain.height_at(p[0], p[1]));
            }
        }
    }
    if walkable_samples.is_empty() {
        for feat in &terrain.features {
            if let slate_media::TerrainFeature::CliffEdge {
                axis,
                direction,
                edge_coord,
                edge_noise_amp,
                ..
            } = feat
            {
                let dir_sign = if *direction < 0 { -1.0_f32 } else { 1.0_f32 };
                let inland = *edge_coord - (edge_noise_amp.abs() + 4.0) * dir_sign;
                for off in [-4.0_f32, 0.0, 4.0] {
                    let (sx, sz) = if axis == "x" {
                        (inland, off)
                    } else {
                        (off, inland)
                    };
                    walkable_samples.push(terrain.height_at(sx, sz));
                }
            }
        }
    }
    let walkable_y = if walkable_samples.is_empty() {
        terrain.height_at(0.0, 0.0)
    } else {
        walkable_samples.sort_by(|a, b| a.total_cmp(b));
        walkable_samples[walkable_samples.len() / 2]
    };

    let mut out = format!(
        "SHARED TERRAIN LAYOUT (right-handed Y-up SI meters, bounds x=[{:.1}, {:.1}], z=[{:.1}, {:.1}], walkable_ground_y={:.2}, origin_ground_y={:.2}):\n",
        -terrain.size_x * 0.5,
        terrain.size_x * 0.5,
        -terrain.size_z * 0.5,
        terrain.size_z * 0.5,
        walkable_y,
        terrain.height_at(0.0, 0.0),
    );
    for feat in &terrain.features {
        match feat {
            slate_media::TerrainFeature::CliffEdge {
                axis,
                direction,
                edge_coord,
                drop_depth,
                steepness,
                edge_noise_amp,
                ..
            } => {
                let dir_sign = if *direction < 0 { -1.0_f32 } else { 1.0_f32 };
                let drop_start = *edge_coord - 0.4 * dir_sign;
                let span = 4.2 / steepness.clamp(0.4, 8.0);
                let safe_edge = drop_start - (edge_noise_amp.abs() + 0.25) * dir_sign;
                out.push_str(&format!(
                    "- cliff_edge (axis={axis}, dir={direction:+}, nominal={edge_coord:.2}m, drop_begins≈{drop_start:.2}m, span≈{span:.2}m, drop_depth={drop_depth:.1}m): keep grounded stopping waypoints at {axis} {} {:.2}m!\n",
                    if dir_sign > 0.0 { "<=" } else { ">=" },
                    safe_edge
                ));
            }
            slate_media::TerrainFeature::Path { points, width, .. } => {
                if let (Some(first), Some(last)) = (points.first(), points.last()) {
                    out.push_str(&format!(
                        "- path (width={width:.1}m): [{:.1}, {:.1}] -> [{:.1}, {:.1}]\n",
                        first[0], first[1], last[0], last[1]
                    ));
                }
            }
            _ => {}
        }
    }
    out.push_str("- RULE: Use exact SI meters anchored to walkable_ground_y for ALL actor positions, camera positions, and camera targets (typical stylized humanoid is ~1.65m tall, eye_y ≈ walkable_ground_y + 1.48m). Frame action subjects at 2.5-5.5m camera distance on 35-50mm lens so full body & face stay uncropped. When a sheer drop/cliff edge exists, place camera cues BESIDE/TANGENT to the edge looking ALONG or DOWN ACROSS the drop so BOTH the actor AND the vertical chasm stay readable in frame; NEVER swing >110° behind the edge looking purely back inland onto the flat plateau, and keep gentle motion through the final frame (do NOT duplicate identical final camera cues).");
    out
}

fn should_hard_cut(curr: &slate_media::CameraBeat, next: &slate_media::CameraBeat) -> bool {
    if next.frame != curr.frame + 1 {
        return false;
    }
    let v1 = [
        curr.position[0] - curr.target[0],
        curr.position[1] - curr.target[1],
        curr.position[2] - curr.target[2],
    ];
    let v2 = [
        next.position[0] - next.target[0],
        next.position[1] - next.target[1],
        next.position[2] - next.target[2],
    ];
    let n1 = (v1[0] * v1[0] + v1[1] * v1[1] + v1[2] * v1[2]).sqrt();
    let n2 = (v2[0] * v2[0] + v2[1] * v2[1] + v2[2] * v2[2]).sqrt();
    if n1 < 1e-4 || n2 < 1e-4 {
        return false;
    }
    let dot = ((v1[0] * v2[0] + v1[1] * v2[1] + v1[2] * v2[2]) / (n1 * n2)).clamp(-1.0, 1.0);
    let angle_deg = dot.acos().to_degrees();
    let ratio = (next.lens_mm.max(1.0) / curr.lens_mm.max(1.0))
        .max(curr.lens_mm.max(1.0) / next.lens_mm.max(1.0));
    // Filmic 30-degree rule: reject same-axis jump-cuts unless angle genuinely shifts >= 30 deg
    // (or >= 15 deg paired with a dramatic >= 1.8x focal jump).
    angle_deg >= 30.0 || (angle_deg >= 15.0 && ratio >= 1.80)
}

fn bake_terrain_albedo_png(terrain: &TerrainSpec, out_path: &Path) -> Result<PathBuf, String> {
    let w = 512usize;
    let h = 512usize;
    let mut rgb = Vec::with_capacity(w * h * 3);
    let hx = terrain.size_x * 0.5;
    let hz = terrain.size_z * 0.5;
    for iy in 0..h {
        let tz = iy as f32 / (h - 1) as f32;
        let z = -hz + tz * terrain.size_z;
        for ix in 0..w {
            let tx = ix as f32 / (w - 1) as f32;
            let x = -hx + tx * terrain.size_x;
            let sample = terrain.sample_at(x, z);
            let normal = terrain.normal_at(x, z);
            let col = terrain.biome_color_at(sample.height, normal, sample.path_weight);
            // Cast to u32 BEFORE hashing/shifting so ARM64 64-bit usize doesn't overflow >> 24 to white!
            let hash = (((ix as u32).wrapping_mul(374761393) ^ (iy as u32).wrapping_mul(668265263))
                .wrapping_mul(1274126177)
                >> 24) as f32
                / 255.0;
            let grain = 0.93 + hash * 0.14;
            rgb.push((col[0] * grain).clamp(0.0, 1.0).mul_add(255.0, 0.0).round() as u8);
            rgb.push((col[1] * grain).clamp(0.0, 1.0).mul_add(255.0, 0.0).round() as u8);
            rgb.push((col[2] * grain).clamp(0.0, 1.0).mul_add(255.0, 0.0).round() as u8);
        }
    }
    let png = encode_rgb_png(w as u32, h as u32, &rgb).map_err(|e| format!("terrain PNG: {e}"))?;
    std::fs::write(out_path, png).map_err(|e| format!("write terrain PNG: {e}"))?;
    Ok(out_path.to_path_buf())
}

fn dedup_trailing_camera_cues(out: &mut Vec<AssemblyCameraCue>) {
    // Drop identical trailing duplicate cues so BEZIER easing flows through the final frame
    // instead of slamming into a 0 m/s dead stop 10–15 frames before cut!
    while out.len() >= 3 {
        let n = out.len();
        let a = &out[n - 2];
        let b = &out[n - 1];
        let same_pos = (a.position[0] - b.position[0]).abs() < 1e-3
            && (a.position[1] - b.position[1]).abs() < 1e-3
            && (a.position[2] - b.position[2]).abs() < 1e-3;
        let same_tgt = (a.target[0] - b.target[0]).abs() < 1e-3
            && (a.target[1] - b.target[1]).abs() < 1e-3
            && (a.target[2] - b.target[2]).abs() < 1e-3;
        let same_lens = (a.lens_mm - b.lens_mm).abs() < 0.05;
        if same_pos && same_tgt && same_lens && !b.is_hard_cut {
            out.remove(n - 2);
        } else {
            break;
        }
    }
}

fn fallback_camera_cues_for_trajectory(
    roots_blender: &[[f32; 3]],
    duration_frames: u32,
) -> Vec<AssemblyCameraCue> {
    let dur = duration_frames.max(2);
    let end = dur - 1;
    let mid = dur / 2;
    let sample = |frame: u32| -> [f32; 3] {
        if roots_blender.is_empty() {
            return [0.0, 0.0, 0.68];
        }
        let idx = (frame as usize).min(roots_blender.len() - 1);
        roots_blender[idx]
    };
    let r0 = sample(0);
    let rm = sample(mid);
    let r1 = sample(end);
    vec![
        AssemblyCameraCue {
            frame: 0,
            position: [r0[0] + 3.2, r0[1] - 3.6, r0[2] + 1.35],
            target: [r0[0], r0[1], r0[2] + 0.55],
            lens_mm: 35.0,
            is_hard_cut: false,
        },
        AssemblyCameraCue {
            frame: mid,
            position: [rm[0] + 3.2, rm[1] - 3.6, rm[2] + 1.35],
            target: [rm[0], rm[1], rm[2] + 0.55],
            lens_mm: 38.0,
            is_hard_cut: false,
        },
        AssemblyCameraCue {
            frame: end,
            position: [r1[0] + 3.2, r1[1] - 3.6, r1[2] + 1.35],
            target: [r1[0], r1[1], r1[2] + 0.55],
            lens_mm: 42.0,
            is_hard_cut: false,
        },
    ]
}

fn is_transient_llm_error(msg: &str) -> bool {
    let lc = msg.to_lowercase();
    lc.contains("503")
        || lc.contains("temporarily unavailable")
        || lc.contains("timeout")
        || lc.contains("error sending request")
}

fn camera_cues_from_shot(shot: &MovieShot, start_pos: [f32; 3]) -> Vec<AssemblyCameraCue> {
    if let Some(choreo) = &shot.choreography {
        if !choreo.camera_cues.is_empty() {
            let mut out: Vec<AssemblyCameraCue> = Vec::with_capacity(choreo.camera_cues.len());
            for (i, cue) in choreo.camera_cues.iter().enumerate() {
                let is_hard_cut = choreo
                    .camera_cues
                    .get(i + 1)
                    .is_some_and(|next| should_hard_cut(cue, next));
                out.push(AssemblyCameraCue {
                    frame: cue.frame.max(0) as u32,
                    position: yup_to_blender_pos(cue.position),
                    target: yup_to_blender_pos(cue.target),
                    lens_mm: cue.lens_mm,
                    is_hard_cut,
                });
            }
            dedup_trailing_camera_cues(&mut out);
            return out;
        }
    }
    let duration_frames = shot.duration_frames.max(2);
    let mid = duration_frames / 2;
    let end = duration_frames - 1;
    vec![
        AssemblyCameraCue {
            frame: 0,
            position: yup_to_blender_pos([
                start_pos[0] + 1.8,
                start_pos[1] + 2.8,
                start_pos[2] + 6.5,
            ]),
            target: yup_to_blender_pos([start_pos[0], start_pos[1] + 1.9, start_pos[2]]),
            lens_mm: 32.0,
            is_hard_cut: false,
        },
        AssemblyCameraCue {
            frame: mid,
            position: yup_to_blender_pos([
                start_pos[0] + 0.9,
                start_pos[1] + 2.6,
                start_pos[2] + 4.4,
            ]),
            target: yup_to_blender_pos([start_pos[0], start_pos[1] + 2.5, start_pos[2] + 0.8]),
            lens_mm: 50.0,
            is_hard_cut: false,
        },
        AssemblyCameraCue {
            frame: end,
            position: yup_to_blender_pos([
                start_pos[0] + 0.6,
                start_pos[1] + 2.7,
                start_pos[2] + 3.8,
            ]),
            target: yup_to_blender_pos([start_pos[0], start_pos[1] + 2.7, start_pos[2] + 1.2]),
            lens_mm: 50.0,
            is_hard_cut: false,
        },
    ]
}

fn atmosphere_from_terrain(terrain: Option<&TerrainSpec>) -> AssemblyAtmosphere {
    match terrain {
        Some(t) => AssemblyAtmosphere {
            sky_top_hex: t.atmosphere.sky_top_hex.clone(),
            sky_horizon_hex: t.atmosphere.sky_horizon_hex.clone(),
            fog_density: t.atmosphere.fog_density,
            key_direction: yup_to_blender_pos(t.atmosphere.moon_direction),
            key_color_hex: t.atmosphere.moon_color_hex.clone(),
            key_energy: (t.atmosphere.moon_intensity * 2.5).max(1.5),
            rim_color_hex: t.atmosphere.rim_color_hex.clone(),
            rim_energy: 140.0,
        },
        None => AssemblyAtmosphere::default(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn prepare_assembly_manifest(
    state: &StudioState,
    runtime_paths: &slate_media::RuntimePaths,
    assets_dir: &Path,
    project: &StudioProject,
    movie: &MovieDocument,
    scene: &MovieScene,
    shot: &MovieShot,
    motion_prompt: &str,
    enable_cloth_sim: bool,
    lipsync_track: Option<&LipSyncTrack>,
    dialogue_spans: &[DialogueSpan],
    set_design: Option<&DirectorSetDesign>,
) -> Result<BlenderAssemblyManifest, String> {
    let mut interior_set = build_indoor_set_if_applicable(
        &shot.notes,
        scene
            .terrain
            .as_ref()
            .map(|t| t.title.as_str())
            .unwrap_or(""),
        shot.cast_character_ids.len().max(project.characters.len()),
        set_design,
    );
    let (terrain_glb, terrain_albedo_png) = if interior_set.is_none() {
        if let Some(terrain) = &scene.terrain {
            let path = assets_dir.join("terrain.glb");
            let bytes = export_terrain_glb(terrain).map_err(|e| format!("terrain GLB: {e}"))?;
            std::fs::write(&path, bytes).map_err(|e| format!("write terrain GLB: {e}"))?;
            let albedo =
                bake_terrain_albedo_png(terrain, &assets_dir.join("terrain_albedo.png")).ok();
            (Some(path), albedo)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let mut cast_ids = shot.cast_character_ids.clone();
    if cast_ids.is_empty() {
        cast_ids = project
            .characters
            .iter()
            .take(3)
            .map(|c| c.id.clone())
            .collect();
    }
    let cast_chars: Vec<&CharacterRecord> = cast_ids
        .iter()
        .filter_map(|id| project.characters.iter().find(|c| c.id == *id))
        .collect();
    if cast_chars.is_empty() {
        return Err("no cast character found".to_string());
    }

    let mut props = Vec::new();
    for pl in &shot.prop_placements {
        let Some(obj) = project.objects.iter().find(|o| o.id == pl.object_id) else {
            continue;
        };
        if interior_set.is_some() && prop_exceeds_indoor_span(&obj.spec_json, 1.2) {
            eprintln!(
                "warning: skipping oversized indoor prop {} ({})",
                obj.id, obj.title
            );
            continue;
        }
        let p_path = assets_dir.join(format!("{}.glb", obj.id));
        match export_prop_glb(&obj.spec_json, &p_path) {
            Ok(_) => {
                let prop_pos = if interior_set.is_none() {
                    let gx = pl.position[0];
                    let gz = pl.position[2];
                    let gy = scene
                        .terrain
                        .as_ref()
                        .map(|t| t.height_at(gx, gz))
                        .unwrap_or(pl.position[1]);
                    [gx, gy, gz]
                } else {
                    pl.position
                };
                let keyframes = shot
                    .choreography
                    .as_ref()
                    .and_then(|c| c.prop_tracks.iter().find(|t| t.prop_id == obj.id))
                    .map(|t| {
                        t.keyframes
                            .iter()
                            .map(|k| {
                                let kpos = if interior_set.is_none() {
                                    let ky = scene
                                        .terrain
                                        .as_ref()
                                        .map(|tr| {
                                            let ground = tr.height_at(k.position[0], k.position[2]);
                                            if k.position[1].abs() < 0.05 {
                                                ground
                                            } else {
                                                k.position[1].max(ground)
                                            }
                                        })
                                        .unwrap_or(k.position[1]);
                                    [k.position[0], ky, k.position[2]]
                                } else {
                                    k.position
                                };
                                AssemblyPropKeyframe {
                                    frame: k.frame.max(0) as u32,
                                    position: yup_to_blender_pos(kpos),
                                    rotation_euler_deg: k.rotation_deg,
                                    scale: k.scale,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                props.push(AssemblyProp {
                    prop_id: obj.id.clone(),
                    glb_path: p_path,
                    position: yup_to_blender_pos(prop_pos),
                    rotation_euler_deg: pl.rotation_deg,
                    scale: pl.scale,
                    active_clip: pl.active_clip.clone(),
                    keyframes,
                });
            }
            Err(e) => {
                eprintln!("warning: prop {} GLB export skipped: {e}", obj.id);
            }
        }
    }

    // Bake unified 25-bone SMPL-H GLB + metadata for every actor in the shot.
    struct BakedActor<'a> {
        actor: &'a CharacterRecord,
        glb: PathBuf,
        meta: PathBuf,
        hip_m: f32,
        eye_m: f32,
        start_xz: [f32; 2],
    }
    let mut baked_actors: Vec<BakedActor<'_>> = Vec::new();
    let mut motion_requests: Vec<MotionRequest> = Vec::new();
    let dur_sec = (shot.duration_frames as f32 / movie.fps.max(1) as f32).max(1.0);
    for (idx, actor) in cast_chars.iter().enumerate() {
        let char_dir = assets_dir.join(&actor.id);
        let (char_glb, char_meta) = bake_character_glb(&state.repo_root, actor, &char_dir)?;
        let (_hip_raw, mscale, hip_m, eye_m) = read_meta_scale_and_heights(&char_meta);

        let choreo_wp = shot
            .choreography
            .as_ref()
            .and_then(|c| c.actors.iter().find(|a| a.actor_id == actor.id))
            .and_then(|a| a.waypoints.first());
        let wp_scale = if interior_set.is_some() {
            mscale.max(0.45)
        } else {
            1.0
        };
        let start_xz = choreo_wp
            .map(|w| [w.position[0] * wp_scale, w.position[2] * wp_scale])
            .unwrap_or_else(|| match (interior_set.as_ref(), idx) {
                (Some(set), i) if i < set.stools.len() => {
                    [set.stools[i].position[0], -set.stools[i].position[1]]
                }
                (Some(_), i) => [1.35 + (i as f32 - 2.0) * 1.1, 2.2],
                (None, _) if cast_chars.len() == 1 => [0.0, 0.0],
                (None, i) => [(i as f32 - (cast_chars.len() - 1) as f32 * 0.5) * 1.1, 0.0],
            });

        let actor_motion_prompt = if !actor.silhouette_summary.trim().is_empty()
            && actor.silhouette_summary.starts_with("motion:")
        {
            actor
                .silhouette_summary
                .trim_start_matches("motion:")
                .trim()
                .to_string()
        } else if idx == 0 && !motion_prompt.trim().is_empty() {
            motion_prompt.trim().to_string()
        } else if !actor.bio.trim().is_empty() {
            actor.bio.trim().to_string()
        } else {
            "a person sits relaxed with natural subtle breathing and head movement".to_string()
        };

        let actor_waypoints_for_beats: &[slate_media::ActorWaypoint] = shot
            .choreography
            .as_ref()
            .and_then(|c| c.actors.iter().find(|a| a.actor_id == actor.id))
            .map(|a| a.waypoints.as_slice())
            .unwrap_or(&[]);
        let beats = if interior_set.is_none() && actor_waypoints_for_beats.len() >= 2 {
            split_choreography_to_motion_beats(
                actor_waypoints_for_beats,
                movie.fps.max(1),
                dur_sec,
                &actor_motion_prompt,
            )
        } else {
            vec![MotionPromptBeat {
                start_sec: 0.0,
                duration_sec: dur_sec,
                prompt: actor_motion_prompt,
            }]
        };
        motion_requests.push(MotionRequest {
            actor_id: actor.id.clone(),
            rig_class: RigClass::Humanoid,
            rig_path: Some(char_glb.display().to_string()),
            fps: movie.fps.max(1),
            beats,
            seed: 42 + idx as u64,
            cancellation: CancellationToken::new(),
        });
        baked_actors.push(BakedActor {
            actor,
            glb: char_glb,
            meta: char_meta,
            hip_m,
            eye_m,
            start_xz,
        });
    }

    // Generate ALL actors' body motions in ONE HY-Motion batch so Qwen3-8B loads & unloads once!
    let mut motion_clips: Vec<MotionClip> = match build_hymotion_engine(runtime_paths) {
        Some(engine) => match engine.generate_batch(&motion_requests).await {
            Ok(clips) => clips,
            Err(e) => {
                eprintln!(
                    "warning: HY-Motion batch failed ({e}); falling back to RecordedMotionEngine"
                );
                let mut fb = Vec::with_capacity(motion_requests.len());
                for req in &motion_requests {
                    fb.push(
                        RecordedMotionEngine
                            .generate_motion(req.clone())
                            .await
                            .map_err(|fe| format!("fallback motion failed: {fe}"))?,
                    );
                }
                fb
            }
        },
        None => {
            eprintln!("warning: HY-Motion engine unavailable; using RecordedMotionEngine");
            let mut fb = Vec::with_capacity(motion_requests.len());
            for req in &motion_requests {
                fb.push(
                    RecordedMotionEngine
                        .generate_motion(req.clone())
                        .await
                        .map_err(|e| format!("fallback motion failed: {e}"))?,
                );
            }
            fb
        }
    };

    let mut assembly_actors = Vec::with_capacity(baked_actors.len());
    let mut spatial_inputs = Vec::with_capacity(baked_actors.len());
    let mut raw_body_motions: Vec<Option<AssemblyBodyMotion>> =
        Vec::with_capacity(baked_actors.len());
    let lead_eye_m = baked_actors.first().map(|x| x.eye_m).unwrap_or(1.40);
    let lead_hip_m = baked_actors.first().map(|x| x.hip_m).unwrap_or(0.64);
    let mut dancer_template_assets: Option<(PathBuf, PathBuf)> = baked_actors
        .iter()
        .find(|b| {
            let rl = b.actor.role.to_lowercase();
            rl.contains("dancer") || rl.contains("crowd")
        })
        .or_else(|| baked_actors.last())
        .map(|b| (b.glb.clone(), b.meta.clone()));
    if let Some((ref d_glb, ref d_meta)) = dancer_template_assets.take() {
        if let Some(set) = interior_set.as_mut() {
            for cd in &mut set.crowd_dancers {
                cd.glb_path = Some(d_glb.clone());
                cd.meta_json_path = Some(d_meta.clone());
            }
        }
    }

    for (idx, baked) in baked_actors.into_iter().enumerate() {
        let BakedActor {
            actor,
            glb: char_glb,
            meta: char_meta,
            hip_m,
            eye_m,
            start_xz,
        } = baked;
        let role_lower = actor.role.to_lowercase();
        let is_dancer = role_lower.contains("dancer") || role_lower.contains("crowd");
        // When crowd_dancers already populate the dance floor with backlit silhouettes,
        // skip spawning a second lit actor on top of them (prevents dancer mesh overlap!).
        if is_dancer
            && interior_set
                .as_ref()
                .is_some_and(|s| !s.crowd_dancers.is_empty())
        {
            continue;
        }
        let spatial_role = if let Some(set) = interior_set.as_ref() {
            if !is_dancer && idx < set.stools.len() {
                ActorSpatialRole::Seated { seat_index: idx }
            } else {
                ActorSpatialRole::Standing
            }
        } else {
            ActorSpatialRole::Standing
        };
        let actor_waypoints: &[slate_media::ActorWaypoint] = shot
            .choreography
            .as_ref()
            .and_then(|c| c.actors.iter().find(|a| a.actor_id == actor.id))
            .map(|a| a.waypoints.as_slice())
            .unwrap_or(&[]);
        let actor_yaw_deg = actor_waypoints.first().map(|w| w.facing_deg).unwrap_or(0.0);
        let rig_rest = RigRestPose::from_meta_json(&char_meta);
        if let Some(clip) = motion_clips.get_mut(idx) {
            offset_motion_clip_xz(clip, start_xz, 1.0);
            if interior_set.is_none() && actor_waypoints.len() >= 2 {
                // Use 1.0x SI meters for outdoor paths so waypoints stay aligned with 1.0x terrain.glb
                apply_waypoint_root_path(clip, actor_waypoints, 1.0);
            }
            if matches!(spatial_role, ActorSpatialRole::Seated { .. }) {
                apply_seated_arm_clearance(clip);
                stabilize_seated_motion(clip);
                if idx > 0
                    && shot.dialogue_cues.is_empty()
                    && !waypoints_have_pose_offsets(actor_waypoints)
                {
                    apply_calm_companion_arms(clip);
                }
            } else if is_dancer {
                stabilize_standing_dance_motion(clip);
            }
            if interior_set.is_none() {
                // Keep pelvis pitch upright (18° + <=36° spine avoids 65–75° hunched running!)
                apply_upright_pelvis_guard(clip, 18.0, 18.0);
                ground_snap_motion_clip(clip, scene.terrain.as_ref(), hip_m);
            }
            apply_choreography_pose_layer(clip, actor_waypoints);
            // Smooth raw diffusion/seam snaps, run outward geometric arm clearance,
            // then enforce velocity cap AFTER clearance so single-frame shoulder pops are impossible!
            limit_joint_angular_velocity(clip, 22.0);
            if let Some(ref rig) = rig_rest {
                apply_capsule_arm_clearance(clip, rig);
                limit_joint_angular_velocity(clip, 22.0);
            }
            if interior_set.is_none() {
                if let Some(ref rig) = rig_rest {
                    // Exact FK foot-sole grounding rotated by actor_yaw_deg
                    ground_snap_fk_feet(clip, scene.terrain.as_ref(), rig, actor_yaw_deg);
                }
            }
        }
        let desired_xy = if is_dancer && interior_set.is_some() {
            [0.92, -2.55]
        } else {
            [start_xz[0], -start_xz[1]]
        };
        spatial_inputs.push(SpatialActorInput {
            actor_id: actor.id.clone(),
            role: spatial_role,
            hip_height_m: hip_m,
            eye_height_m: eye_m,
            desired_xy,
        });
        raw_body_motions.push(motion_clips.get(idx).map(convert_clip_to_blender));

        let acting_track = shot
            .facial_tracks
            .iter()
            .find(|ft| ft.character_id == actor.id)
            .or_else(|| {
                if idx == 0 {
                    shot.facial_tracks.first()
                } else {
                    None
                }
            });
        let actor_spans: Vec<DialogueSpan> = dialogue_spans
            .iter()
            .filter(|s| s.speaker_id == actor.id)
            .cloned()
            .collect();
        let solved_facial = if acting_track.is_some() || !actor_spans.is_empty() {
            build_solved_facial_sequence(
                movie.fps.max(1),
                shot.duration_frames,
                &actor_spans,
                if idx == 0 { lipsync_track } else { None },
                acting_track,
            )
        } else {
            build_idle_living_facial_sequence(
                movie.fps.max(1),
                shot.duration_frames,
                100 + idx as u64,
            )
        };
        assembly_actors.push(AssemblyActor {
            actor_id: actor.id.clone(),
            glb_path: char_glb,
            meta_json_path: char_meta,
            body_motion: None,
            facial_frames: solved_facial,
            enable_hair_curves: true,
            enable_cloth_sim,
            yaw_deg: actor_yaw_deg,
        });
    }

    let solve_cfg = SpatialSolveConfig::default();
    let solved_xy = solve_actor_placements(
        &spatial_inputs,
        &mut raw_body_motions,
        interior_set.as_ref(),
        solve_cfg,
    );
    for (idx, bm) in raw_body_motions.into_iter().enumerate() {
        assembly_actors[idx].body_motion = bm;
    }

    let (w, h) = resolve_dimensions(&movie.aspect_ratio);
    let lead_xy = solved_xy.first().copied().unwrap_or([0.0, 0.0]);
    let lead_eye_z = match (
        interior_set.as_ref(),
        spatial_inputs.first().map(|s| s.role),
    ) {
        (Some(set), Some(ActorSpatialRole::Seated { seat_index })) => set
            .stools
            .get(seat_index)
            .map(|s| s.seat_height + 0.14 + (lead_eye_m - lead_hip_m).clamp(0.55, 0.95) * 0.96)
            .unwrap_or(1.60),
        _ => lead_eye_m,
    };
    let lead_eye_pos = [lead_xy[0], lead_xy[1], lead_eye_z];

    // Keep real choreographed camera cues whenever present; fall back to crowd-glide only when missing
    let has_choreo_cams = shot
        .choreography
        .as_ref()
        .is_some_and(|c| !c.camera_cues.is_empty());
    let mut camera_cues = if has_choreo_cams {
        camera_cues_from_shot(shot, [lead_xy[0], 0.0, -lead_xy[1]])
    } else if interior_set.is_some() {
        let dur = shot.duration_frames.max(2);
        let mid = (dur as f32 * 0.25) as u32;
        let hold = (dur as f32 * 0.50) as u32;
        let end = dur - 1;
        // Smooth S-curve glide into lower-framed MCU showing full hand on bar table, trimming headroom & clearing companion 100%
        vec![
            AssemblyCameraCue {
                frame: 0,
                position: [0.12, -4.65, lead_eye_z + 0.04],
                target: [lead_xy[0] + 0.30, -0.10, lead_eye_z - 0.20],
                lens_mm: 28.0,
                is_hard_cut: false,
            },
            AssemblyCameraCue {
                frame: mid,
                position: [0.16, -3.55, lead_eye_z + 0.02],
                target: [lead_xy[0] + 0.04, -0.05, lead_eye_z - 0.22],
                lens_mm: 33.0,
                is_hard_cut: false,
            },
            AssemblyCameraCue {
                frame: hold,
                position: [lead_xy[0] + 0.36, -2.80, lead_eye_z - 0.04],
                target: [lead_xy[0] - 0.14, -0.04, lead_eye_z - 0.27],
                lens_mm: 37.0,
                is_hard_cut: false,
            },
            AssemblyCameraCue {
                frame: end,
                position: [lead_xy[0] + 0.28, -2.62, lead_eye_z - 0.05],
                target: [lead_xy[0] - 0.14, -0.04, lead_eye_z - 0.26],
                lens_mm: 39.0,
                is_hard_cut: false,
            },
        ]
    } else if let Some(roots) = assembly_actors
        .first()
        .and_then(|a| a.body_motion.as_ref())
        .map(|bm| bm.root_translations.as_slice())
        .filter(|r| !r.is_empty())
    {
        fallback_camera_cues_for_trajectory(roots, shot.duration_frames)
    } else {
        camera_cues_from_shot(shot, [lead_xy[0], 0.0, -lead_xy[1]])
    };
    let furniture_aabbs = furniture_aabbs_from_interior(interior_set.as_ref());
    let mut non_lead_xy: Vec<[f32; 2]> = Vec::new();
    for bm in assembly_actors
        .iter()
        .skip(1)
        .filter_map(|a| a.body_motion.as_ref())
    {
        let len = bm.root_translations.len();
        if len > 0 {
            for &frac in &[0.0_f32, 0.25, 0.50, 0.75, 1.0] {
                let idx = ((len - 1) as f32 * frac).round() as usize;
                let r = bm.root_translations[idx];
                non_lead_xy.push([r[0], r[1]]);
            }
        }
    }
    if non_lead_xy.is_empty() {
        non_lead_xy.extend(solved_xy.iter().skip(1).copied());
    }
    if let Some(set) = interior_set.as_ref() {
        for cd in &set.crowd_dancers {
            non_lead_xy.push(cd.position);
        }
    }
    if interior_set.is_some() || !has_choreo_cams {
        solve_safe_camera_cues(
            &mut camera_cues,
            lead_eye_pos,
            &non_lead_xy,
            &furniture_aabbs,
            solve_cfg,
        );
    }
    // Keep camera inside room bounds and in front of the bar counter
    if let Some(set) = interior_set.as_ref() {
        let rx = set.room_size[0] * 0.5 - 0.45;
        let ry = set.room_size[1] * 0.5 - 0.45;
        for cue in &mut camera_cues {
            cue.position[0] = cue.position[0].clamp(-rx, rx);
            cue.position[1] = cue.position[1].clamp(-ry, -0.85);
        }
    }

    let mut prop_interactions: Vec<AssemblyPropInteraction> = shot
        .choreography
        .as_ref()
        .map(|c| {
            c.prop_interactions
                .iter()
                .map(|pi| AssemblyPropInteraction {
                    interaction_id: pi.interaction_id.clone(),
                    actor_id: pi.actor_id.clone(),
                    prop_id: pi.prop_id.clone(),
                    hand: if format!("{:?}", pi.hand).to_lowercase().contains("left") {
                        "left".to_string()
                    } else {
                        "right".to_string()
                    },
                    interaction_kind: "surface_contact".to_string(),
                    reach_frame: pi.start_frame.max(0) as u32,
                    grasp_frame: pi.start_frame.max(0) as u32 + 4,
                    release_frame: pi.end_frame.max(0) as u32,
                    attach_offset: yup_to_blender_pos(pi.attach_offset),
                    world_target: pi.world_target_position.map(yup_to_blender_pos),
                })
                .collect()
        })
        .unwrap_or_default();

    // Ensure relaxed hand-on-bar-counter contact via 2-bone IK (elbow chain_count=2)
    let notes_lc = shot.notes.to_lowercase();
    if let (Some(set), true) = (
        interior_set.as_ref(),
        notes_lc.contains("hand") || notes_lc.contains("bar table") || notes_lc.contains("counter"),
    ) {
        if let Some(bar) = &set.bar_counter {
            let bar_front_y = bar.center_xy[1] - bar.depth * 0.5;
            if let Some(lead_id) = assembly_actors.first().map(|a| a.actor_id.clone()) {
                if !prop_interactions.iter().any(|pi| pi.actor_id == lead_id) {
                    prop_interactions.push(AssemblyPropInteraction {
                        interaction_id: "bar_contact_lead".to_string(),
                        actor_id: lead_id,
                        prop_id: "bar_counter".to_string(),
                        hand: "right".to_string(),
                        interaction_kind: "surface_contact".to_string(),
                        reach_frame: 0,
                        grasp_frame: 0,
                        release_frame: shot.duration_frames.saturating_sub(1),
                        attach_offset: [0.0, 0.0, 0.0],
                        world_target: Some([
                            lead_xy[0] - 0.30,
                            bar_front_y - 0.06,
                            bar.height + 0.045,
                        ]),
                    });
                }
            }
            if assembly_actors.len() >= 2 && set.stools.len() >= 2 {
                let comp_id = assembly_actors[1].actor_id.clone();
                if !prop_interactions.iter().any(|pi| pi.actor_id == comp_id) {
                    let comp_xy = solved_xy.get(1).copied().unwrap_or([0.55, 0.0]);
                    prop_interactions.push(AssemblyPropInteraction {
                        interaction_id: "bar_contact_comp".to_string(),
                        actor_id: comp_id,
                        prop_id: "bar_counter".to_string(),
                        hand: "left".to_string(),
                        interaction_kind: "surface_contact".to_string(),
                        reach_frame: 0,
                        grasp_frame: 0,
                        release_frame: shot.duration_frames.saturating_sub(1),
                        attach_offset: [0.0, 0.0, 0.0],
                        world_target: Some([
                            comp_xy[0] + 0.30,
                            bar_front_y - 0.06,
                            bar.height + 0.045,
                        ]),
                    });
                }
            }
        }
    }

    // Deduplicate consecutive reach/rest prop interactions per (actor_id, hand)
    let mut deduped_interactions: Vec<AssemblyPropInteraction> = Vec::new();
    for pi in prop_interactions {
        if let Some(existing) = deduped_interactions
            .iter_mut()
            .find(|e| e.actor_id == pi.actor_id && e.hand == pi.hand)
        {
            existing.reach_frame = existing.reach_frame.min(pi.reach_frame);
            existing.release_frame = existing.release_frame.max(pi.release_frame);
            if pi.world_target.is_some() {
                existing.world_target = pi.world_target;
            }
            if pi.grasp_frame >= existing.grasp_frame {
                existing.grasp_frame = pi.grasp_frame;
            }
        } else {
            deduped_interactions.push(pi);
        }
    }
    let mut prop_interactions = deduped_interactions;

    // Prefer natural FORWARD hand contact on the round high-top bar table (zero backward stumps!).
    let last_frame = shot.duration_frames.saturating_sub(1);
    if let Some(bt) = interior_set.as_ref().and_then(|s| s.bar_table.as_ref()) {
        // Drop any stale backward bar_counter surface contacts from Choreography
        prop_interactions.retain(|pi| pi.prop_id != "bar_counter");
        if let Some(lead_id) = assembly_actors.first().map(|a| a.actor_id.clone()) {
            prop_interactions.retain(|pi| pi.actor_id != lead_id);
            prop_interactions.push(AssemblyPropInteraction {
                interaction_id: "table_contact_lead".to_string(),
                actor_id: lead_id,
                prop_id: "bar_table".to_string(),
                hand: "left".to_string(),
                interaction_kind: "surface_contact".to_string(),
                reach_frame: 0,
                grasp_frame: 0,
                release_frame: last_frame,
                attach_offset: [0.0, 0.0, 0.0],
                world_target: Some([
                    bt.center_xy[0] - 0.14,
                    bt.center_xy[1] + 0.04,
                    bt.height + 0.028,
                ]),
            });
        }
        if assembly_actors.len() >= 2 {
            // Companion stays relaxed without awkwardly stretching past reach toward the offset lead table
            let comp_id = assembly_actors[1].actor_id.clone();
            prop_interactions.retain(|pi| pi.actor_id != comp_id);
        }
    } else if let Some(bar) = interior_set.as_ref().and_then(|s| s.bar_counter.as_ref()) {
        let bar_front_y = bar.center_xy[1] - bar.depth * 0.5;
        for pi in &mut prop_interactions {
            pi.release_frame = pi.release_frame.min(last_frame);
            if pi.interaction_kind != "surface_contact" {
                continue;
            }
            if let Some(actor_idx) = assembly_actors
                .iter()
                .position(|a| a.actor_id == pi.actor_id)
            {
                let actor_xy = solved_xy.get(actor_idx).copied().unwrap_or([0.0, 0.0]);
                if actor_idx == 1 && pi.hand == "right" {
                    pi.hand = "left".to_string();
                    pi.world_target = None;
                }
                let needs_snap = match pi.world_target {
                    None => true,
                    Some(wt) => {
                        let dx = wt[0] - actor_xy[0];
                        let dy = wt[1] - actor_xy[1];
                        (dx * dx + dy * dy).sqrt() > 0.65
                    }
                };
                if needs_snap {
                    let side_sign = if pi.hand == "left" { 1.0 } else { -1.0 };
                    pi.world_target = Some([
                        actor_xy[0] + side_sign * 0.34,
                        bar_front_y - 0.10,
                        bar.height + 0.03,
                    ]);
                }
            }
        }
    }

    let focus_actor_id = assembly_actors.first().map(|a| a.actor_id.clone());
    Ok(BlenderAssemblyManifest {
        shot_id: shot.id.clone(),
        fps: movie.fps.max(1),
        frame_start: 0,
        frame_end: shot.duration_frames,
        width_px: w,
        height_px: h,
        render_tier: BlenderRenderTier::ReviewEevee,
        render_frames: None,
        atmosphere: atmosphere_from_terrain(scene.terrain.as_ref()),
        terrain_glb,
        terrain_albedo_png,
        water_level: if interior_set.is_some() {
            None
        } else {
            scene.water_level
        },
        interior_set,
        focus_actor_id,
        props,
        actors: assembly_actors,
        prop_interactions,
        camera_cues,
    })
}

#[allow(clippy::too_many_arguments)]
async fn synthesize_and_lipsync_dialogue(
    state: &StudioState,
    cloud_sem: &Arc<Semaphore>,
    local_gpu_sem: &Arc<Semaphore>,
    runtime_paths: &slate_media::RuntimePaths,
    assets_dir: &Path,
    fps: u32,
    lead_id: &str,
    dialogue_cues: &[DialogueCue],
) -> (Option<LipSyncTrack>, Vec<DialogueSpan>) {
    let mut dialogue_spans: Vec<DialogueSpan> = dialogue_cues
        .iter()
        .map(|d| DialogueSpan {
            speaker_id: d.speaker_character_id.clone(),
            start_frame: d.start_frame,
            end_frame: d.end_frame,
            text: d.text.clone(),
        })
        .collect();
    if dialogue_cues.is_empty() {
        return (None, dialogue_spans);
    }

    let gemini_cfg = state.ai.read().ok().map(|ai| {
        (
            ai.gemini_endpoint.clone(),
            ai.gemini_tts_model.clone(),
            ai.gemini_api_keys().to_vec(),
        )
    });
    let Some((ep, tts_model, keys)) = gemini_cfg else {
        return (None, dialogue_spans);
    };
    if keys.is_empty() {
        return (None, dialogue_spans);
    }

    let pool = GeminiAccountPool::from_keys(&keys);
    let Ok(client) = GeminiTtsClient::with_endpoint(ep, pool) else {
        return (None, dialogue_spans);
    };
    let client = client.with_tts_model(tts_model);

    let unique_speakers: BTreeSet<String> = dialogue_cues
        .iter()
        .map(|d| d.speaker_character_id.clone())
        .collect();
    let voice_palette = ["Puck", "Kore", "Charon", "Aoede", "Fenrir"];
    let speakers: Vec<SpeakerVoice> = unique_speakers
        .iter()
        .enumerate()
        .map(|(i, id)| SpeakerVoice {
            speaker_id: id.clone(),
            voice_name: voice_palette[i % voice_palette.len()].to_string(),
        })
        .collect();
    let turns: Vec<DialogueTurn> = dialogue_cues
        .iter()
        .map(|d| DialogueTurn {
            speaker_id: d.speaker_character_id.clone(),
            text: d.text.clone(),
            delivery: d.delivery.clone(),
        })
        .collect();

    let synth = {
        let _p = cloud_sem.acquire().await.ok();
        client
            .synthesize_dialogue(&MultiSpeakerTtsRequest {
                style_direction: "Expressive studio animated film dubbing".to_string(),
                speakers,
                turns: turns.clone(),
                model: None,
            })
            .await
            .ok()
    };
    let Some(synth) = synth else {
        return (None, dialogue_spans);
    };

    let full_wav = assets_dir.join("dialogue.wav");
    let _ = std::fs::write(&full_wav, &synth.wav_bytes);

    let mut target_stem_path = full_wav.clone();
    if unique_speakers.len() >= 2 {
        let aligned = {
            let _p = cloud_sem.acquire().await.ok();
            client
                .align_multispeaker_wav(&synth.wav_bytes, synth.duration_ms, &turns)
                .await
                .ok()
        };
        if let Some(aligned_turns) = aligned {
            dialogue_spans = aligned_turns
                .iter()
                .map(|t| DialogueSpan {
                    speaker_id: t.speaker_id.clone(),
                    start_frame: ((t.start_ms as f64 * fps as f64) / 1000.0).round() as u32,
                    end_frame: ((t.end_ms as f64 * fps as f64) / 1000.0).round() as u32,
                    text: t.text.clone(),
                })
                .collect();
            if let Ok(stems) = slate_agents::slice_speaker_stems(&synth.wav_bytes, &aligned_turns) {
                for (spk, wav_bytes) in stems {
                    let spk_path = assets_dir.join(format!("stem_{spk}.wav"));
                    if std::fs::write(&spk_path, wav_bytes).is_ok() && spk == lead_id {
                        target_stem_path = spk_path;
                    }
                }
            }
        }
    }

    let _gpu = local_gpu_sem.acquire().await.ok();
    let req = LipSyncRequest {
        speaker_id: lead_id.to_string(),
        wav_path: target_stem_path.display().to_string(),
        fps: fps.max(1),
        cancellation: CancellationToken::new(),
    };
    let track = match &runtime_paths.speech_bin {
        Some(bin) => SpeechSwiftLipSyncEngine::new(bin)
            .extract_lip_sync(req.clone())
            .await
            .ok(),
        None => RecordedLipSyncEngine.extract_lip_sync(req).await.ok(),
    };
    (track, dialogue_spans)
}

#[allow(clippy::too_many_arguments)]
async fn run_assembly_and_render(
    state: &StudioState,
    cloud_sem: &Arc<Semaphore>,
    local_gpu_sem: &Arc<Semaphore>,
    tx: &mpsc::UnboundedSender<OrchestratorEvent>,
    project: &StudioProject,
    movie: &MovieDocument,
    scene: &MovieScene,
    scene_index: usize,
    shot: &MovieShot,
    motion_prompt: &str,
    step_num: u32,
    total_steps: u32,
    final_tier: BlenderRenderTier,
    resolution_override: Option<(u32, u32)>,
    set_design: Option<&DirectorSetDesign>,
) -> Result<(), String> {
    let runtime_paths = discover_runtime_paths(None);
    let work_dir = state
        .storage_dir
        .join("pipeline-runs")
        .join(format!("asm-{}-{}", scene.id, shot.id));
    let assets_dir = work_dir.join("assets");
    std::fs::create_dir_all(&assets_dir).map_err(|e| format!("mkdir assets: {e}"))?;

    let lead_id = shot
        .cast_character_ids
        .first()
        .map(String::as_str)
        .or_else(|| project.characters.first().map(|c| c.id.as_str()))
        .unwrap_or("lead");
    let (lipsync_track, dialogue_spans) = synthesize_and_lipsync_dialogue(
        state,
        cloud_sem,
        local_gpu_sem,
        &runtime_paths,
        &assets_dir,
        movie.fps,
        lead_id,
        &shot.dialogue_cues,
    )
    .await;

    emit_progress(
        tx,
        step_num,
        total_steps,
        "Animating body motion & solving facial acting…",
    );
    let mut manifest = {
        let _gpu = local_gpu_sem
            .acquire()
            .await
            .map_err(|_| "local GPU semaphore closed".to_string())?;
        prepare_assembly_manifest(
            state,
            &runtime_paths,
            &assets_dir,
            project,
            movie,
            scene,
            shot,
            motion_prompt,
            true,
            lipsync_track.as_ref(),
            &dialogue_spans,
            set_design,
        )
        .await?
    };
    if let Some((ow, oh)) = resolution_override {
        manifest.width_px = ow;
        manifest.height_px = oh;
    }

    let Some(blender_bin) = runtime_paths.blender_bin else {
        return Err(
            "Blender not installed. Install Blender to assemble and render scenes.".to_string(),
        );
    };
    let assembler = HeadlessBlenderAssembler::new(blender_bin);
    let render_dir =
        RustFilmPipeline::scene_render_dir(&state.storage_dir, &project.id, &movie.id, &scene.id);

    // Lightweight 4-keyframe DeepSeek Vision Critique pass before full render
    let maybe_studio = state.ai.read().ok().and_then(|ai| {
        if ai.is_ready_for_live_calls() {
            ai.build_studio().ok()
        } else {
            None
        }
    });
    if let Some(studio) = maybe_studio {
        let mid = shot.duration_frames / 2;
        let sample_frames = vec![0, mid / 2, mid, shot.duration_frames.saturating_sub(1)];
        let critique_dir = work_dir.join("critique");
        let saved_dims = (manifest.width_px, manifest.height_px);
        manifest.render_frames = Some(sample_frames.clone());
        manifest.render_tier = if matches!(final_tier, BlenderRenderTier::FastWorkbench) {
            manifest.width_px = manifest.width_px.min(640);
            manifest.height_px = manifest.height_px.min(360);
            BlenderRenderTier::FastWorkbench
        } else {
            BlenderRenderTier::CritiqueStills {
                frames: sample_frames.clone(),
            }
        };
        let rendered_stills = {
            let _gpu = local_gpu_sem.acquire().await.ok();
            match assembler
                .assemble_and_render(
                    &manifest,
                    &work_dir.join("critique-work"),
                    &critique_dir,
                    CancellationToken::new(),
                    None,
                )
                .await
            {
                Ok(frames) => Some(
                    frames
                        .into_iter()
                        .filter(|f| sample_frames.contains(&f.frame))
                        .collect::<Vec<_>>(),
                ),
                Err(e) => {
                    emit_progress(
                        tx,
                        step_num,
                        total_steps,
                        &format!("Critique stills render failed: {e}"),
                    );
                    None
                }
            }
        };
        manifest.width_px = saved_dims.0;
        manifest.height_px = saved_dims.1;
        if let Some(stills) = rendered_stills {
            let kfs: Vec<CritiqueKeyframe> = stills
                .into_iter()
                .filter_map(|s| {
                    let bytes = std::fs::read(&s.path).ok()?;
                    Some(CritiqueKeyframe {
                        frame: s.frame,
                        png_bytes: bytes,
                        beat_note: "review keyframe".to_string(),
                    })
                })
                .collect();
            let _permit = cloud_sem.acquire().await.ok();
            let render_mode_note = if matches!(final_tier, BlenderRenderTier::FastWorkbench) {
                Some("FastWorkbench real-time playblast (flat lighting, no shadows/textures/DoF); focus findings on framing, staging, motion, collisions, anatomy, and acting readability rather than flat shading.".to_string())
            } else {
                None
            };
            match critique_rendered_keyframes(
                studio.critic_llm.clone(),
                VisionCritiqueRequest {
                    shot_id: shot.id.clone(),
                    shot_brief: shot.notes.clone(),
                    keyframes: kfs,
                    render_mode_note,
                },
            )
            .await
            {
                Ok(report) => {
                    emit_progress(
                        tx,
                        step_num,
                        total_steps,
                        &format!(
                            "Vision critic: passed={} ({} finding(s)) — {}",
                            report.passed,
                            report.findings.len(),
                            report.summary.chars().take(120).collect::<String>()
                        ),
                    );
                    if !report.passed {
                        let blocking: Vec<_> = report
                            .findings
                            .iter()
                            .filter(|f| f.severity.eq_ignore_ascii_case("blocking"))
                            .collect();
                        let active_findings: Vec<_> = if blocking.is_empty() {
                            report.findings.iter().collect()
                        } else {
                            blocking
                        };
                        let has_cat = |name: &str| {
                            active_findings
                                .iter()
                                .any(|f| f.category.eq_ignore_ascii_case(name))
                        };

                        if has_cat("prop")
                            && manifest.interior_set.is_some()
                            && !manifest.props.is_empty()
                        {
                            let carry_ids: BTreeSet<String> = manifest
                                .prop_interactions
                                .iter()
                                .filter(|pi| pi.interaction_kind == "carry_prop")
                                .map(|pi| pi.prop_id.clone())
                                .collect();
                            let before = manifest.props.len();
                            manifest.props.retain(|p| carry_ids.contains(&p.prop_id));
                            if manifest.props.len() < before {
                                emit_progress(
                                    tx,
                                    step_num,
                                    total_steps,
                                    &format!(
                                        "Removed {} distracting indoor prop(s) after Vision Critic feedback.",
                                        before - manifest.props.len()
                                    ),
                                );
                            }
                        }

                        if has_cat("lighting") {
                            manifest.atmosphere.key_energy =
                                (manifest.atmosphere.key_energy * 1.12).clamp(2.0, 7.5);
                            manifest.atmosphere.rim_energy =
                                (manifest.atmosphere.rim_energy * 1.12).clamp(40.0, 220.0);
                            emit_progress(
                                tx,
                                step_num,
                                total_steps,
                                "Adjusted key/rim lighting balance after Vision Critic feedback.",
                            );
                        }

                        if has_cat("acting") {
                            let acting_notes = active_findings
                                .iter()
                                .filter(|f| f.category.eq_ignore_ascii_case("acting"))
                                .map(|f| format!("{} -> {}", f.issue, f.suggested_fix))
                                .collect::<Vec<_>>()
                                .join("; ");
                            let repair_req = FacialActingRequest {
                                character_id: lead_id.to_string(),
                                character_summary: project
                                    .characters
                                    .first()
                                    .map(|c| c.bio.clone())
                                    .unwrap_or_default(),
                                shot_id: shot.id.clone(),
                                fps: movie.fps,
                                duration_frames: shot.duration_frames,
                                performance_brief: format!(
                                    "{}\nACTING REPAIR FROM VISION CRITIC: {acting_notes}",
                                    build_facial_acting_brief(&shot.notes)
                                ),
                                dialogue_lines: shot
                                    .dialogue_cues
                                    .iter()
                                    .map(|d| d.text.clone())
                                    .collect(),
                                max_repair_attempts: 2,
                            };
                            let _p = cloud_sem.acquire().await.ok();
                            if let Ok(rep_track) = studio
                                .direct_facial_acting(&repair_req, validate_facial_track_json)
                                .await
                            {
                                if let Ok(track) = serde_json::from_str::<FacialPerformanceTrack>(
                                    &rep_track.track_json,
                                ) {
                                    if let Some(lead_actor) = manifest.actors.first_mut() {
                                        lead_actor.facial_frames = build_solved_facial_sequence(
                                            movie.fps.max(1),
                                            shot.duration_frames,
                                            &dialogue_spans,
                                            lipsync_track.as_ref(),
                                            Some(&track),
                                        );
                                        emit_progress(
                                            tx,
                                            step_num,
                                            total_steps,
                                            "Re-directed lead facial acting after Vision Critic feedback.",
                                        );
                                    }
                                }
                            }
                        }

                        if has_cat("camera") && !manifest.camera_cues.is_empty() {
                            let cam_notes = active_findings
                                .iter()
                                .filter(|f| f.category.eq_ignore_ascii_case("camera"))
                                .map(|f| {
                                    format!("frame {}: {} -> {}", f.frame, f.issue, f.suggested_fix)
                                })
                                .collect::<Vec<_>>()
                                .join("; ");
                            let choreo_actors: Vec<ChoreographyActorSummary> = project
                                .characters
                                .iter()
                                .filter(|c| manifest.actors.iter().any(|a| a.actor_id == c.id))
                                .map(|c| {
                                    let start = manifest
                                        .actors
                                        .iter()
                                        .find(|a| a.actor_id == c.id)
                                        .and_then(|a| a.body_motion.as_ref())
                                        .and_then(|bm| bm.root_translations.first())
                                        .map(|r| [r[0], r[2], -r[1]])
                                        .unwrap_or([0.0, 0.0, 0.0]);
                                    ChoreographyActorSummary {
                                        actor_id: c.id.clone(),
                                        name: c.spec.name.clone(),
                                        physical_summary: format!(
                                            "Papercraft humanoid ~1.65m tall (standing eye ~1.48m, hip ~0.68m, SI meters), role={}, {}",
                                            c.role, c.bio
                                        ),
                                        starting_position: start,
                                    }
                                })
                                .collect();
                            let choreo_props: Vec<ChoreographyPropSummary> = manifest
                                .props
                                .iter()
                                .map(|p| ChoreographyPropSummary {
                                    prop_id: p.prop_id.clone(),
                                    title: p.prop_id.clone(),
                                    starting_position: [
                                        p.position[0],
                                        p.position[2],
                                        -p.position[1],
                                    ],
                                    grasp_hint: String::new(),
                                })
                                .collect();
                            let env_notes = manifest
                                .interior_set
                                .as_ref()
                                .map(|s| build_stage_layout_summary(s).to_prompt_notes())
                                .unwrap_or_else(|| {
                                    scene
                                        .terrain
                                        .as_ref()
                                        .map(build_terrain_layout_summary)
                                        .unwrap_or_default()
                                });
                            // Supply the ACTUAL baked actor trajectory so repaired cameras frame f000..end cleanly!
                            let mut traj_summary = String::new();
                            if let Some(lead_bm) =
                                manifest.actors.first().and_then(|a| a.body_motion.as_ref())
                            {
                                let len = lead_bm.root_translations.len();
                                if len > 0 {
                                    traj_summary.push_str("\nACTUAL BAKED LEAD ACTOR POSITIONS (Y-up SI meters — camera MUST frame this exact path from f0 to end!):\n");
                                    for frac in [0.0_f32, 0.25, 0.50, 0.75, 1.0] {
                                        let i = ((len - 1) as f32 * frac).round() as usize;
                                        let r = lead_bm.root_translations[i];
                                        traj_summary.push_str(&format!(
                                            "- f{i}: [{:.2}, {:.2}, {:.2}]\n",
                                            r[0], r[2], -r[1]
                                        ));
                                    }
                                }
                            }
                            let repair_req = ChoreographyRequest {
                                shot_id: shot.id.clone(),
                                fps: movie.fps,
                                frame_start: 0,
                                frame_end: shot.duration_frames as i64,
                                action_brief: format!(
                                    "{}\nCAMERA REPAIR FROM VISION CRITIC: {cam_notes}{traj_summary}",
                                    shot.notes
                                ),
                                actors: choreo_actors,
                                props: choreo_props,
                                environment_notes: env_notes,
                                camera_style:
                                    "revise camera framing and movement to resolve critique"
                                        .to_string(),
                                max_repair_attempts: 2,
                            };
                            let expected_shot = repair_req.shot_id.clone();
                            let expected_fps = repair_req.fps;
                            let expected_start = repair_req.frame_start;
                            let expected_end = repair_req.frame_end;
                            let _p = cloud_sem.acquire().await.ok();
                            let validate_repair = |raw: &str| {
                                let pretty = validate_choreography_json(raw)?;
                                let script: ChoreographyScript = serde_json::from_str(&pretty)
                                    .map_err(|e| format!("JSON error: {e}"))?;
                                if script.shot_id != expected_shot
                                    || script.fps != expected_fps
                                    || script.frame_start != expected_start
                                    || script.frame_end != expected_end
                                {
                                    return Err(format!(
                                        "Match shot_id {expected_shot}, fps {expected_fps}, frame_start {expected_start} and frame_end {expected_end} exactly"
                                    ));
                                }
                                Ok(pretty)
                            };
                            let mut repair_res = studio
                                .direct_choreography(&repair_req, validate_repair)
                                .await;
                            if let Err(ref e) = repair_res {
                                if is_transient_llm_error(&e.to_string()) {
                                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                                    repair_res = studio
                                        .direct_choreography(&repair_req, validate_repair)
                                        .await;
                                }
                            }
                            match repair_res {
                                Err(e) => {
                                    eprintln!("warning: Vision Critic camera repair failed: {e}");
                                }
                                Ok(rep_choreo) => {
                                    if let Ok(script) = serde_json::from_str::<ChoreographyScript>(
                                        &rep_choreo.script_json,
                                    ) {
                                        if !script.camera_cues.is_empty() {
                                            let mut new_cues =
                                                Vec::with_capacity(script.camera_cues.len());
                                            for (i, cue) in script.camera_cues.iter().enumerate() {
                                                let is_hard_cut = script
                                                    .camera_cues
                                                    .get(i + 1)
                                                    .is_some_and(|next| should_hard_cut(cue, next));
                                                new_cues.push(AssemblyCameraCue {
                                                    frame: cue.frame.max(0) as u32,
                                                    position: yup_to_blender_pos(cue.position),
                                                    target: yup_to_blender_pos(cue.target),
                                                    lens_mm: cue.lens_mm,
                                                    is_hard_cut,
                                                });
                                            }
                                            dedup_trailing_camera_cues(&mut new_cues);
                                            manifest.camera_cues = new_cues;
                                            if manifest.interior_set.is_some() {
                                                let lead_eye = manifest
                                                    .actors
                                                    .first()
                                                    .and_then(|a| a.body_motion.as_ref())
                                                    .and_then(|bm| bm.root_translations.first())
                                                    .map(|r| [r[0], r[1], r[2] + 0.74])
                                                    .unwrap_or([0.0, 0.0, 1.60]);
                                                let furniture_aabbs = furniture_aabbs_from_interior(
                                                    manifest.interior_set.as_ref(),
                                                );
                                                let mut repair_non_lead_xy: Vec<[f32; 2]> =
                                                    Vec::new();
                                                for bm in manifest
                                                    .actors
                                                    .iter()
                                                    .skip(1)
                                                    .filter_map(|a| a.body_motion.as_ref())
                                                {
                                                    if let Some(r) = bm.root_translations.first() {
                                                        repair_non_lead_xy.push([r[0], r[1]]);
                                                    }
                                                }
                                                if let Some(set) = manifest.interior_set.as_ref() {
                                                    for cd in &set.crowd_dancers {
                                                        repair_non_lead_xy.push(cd.position);
                                                    }
                                                }
                                                solve_safe_camera_cues(
                                                    &mut manifest.camera_cues,
                                                    lead_eye,
                                                    &repair_non_lead_xy,
                                                    &furniture_aabbs,
                                                    SpatialSolveConfig::default(),
                                                );
                                            }
                                            emit_progress(
                                            tx,
                                            step_num,
                                            total_steps,
                                            "Re-directed camera choreography after Vision Critic feedback.",
                                        );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    emit_progress(
                        tx,
                        step_num,
                        total_steps,
                        &format!(
                            "Vision critic skipped: {}",
                            e.message.chars().take(80).collect::<String>()
                        ),
                    );
                }
            }
        }
    }

    let tier_label = match final_tier {
        BlenderRenderTier::MasterCycles { samples } => {
            format!("Rendering final scene in Blender Cycles Metal ({samples} samples)…")
        }
        BlenderRenderTier::FastWorkbench => {
            "Rendering scene in Blender Workbench (real-time)…".to_string()
        }
        _ => "Rendering scene in Blender EEVEE…".to_string(),
    };
    emit_progress(tx, total_steps, total_steps, &tier_label);
    manifest.render_frames = None;
    manifest.render_tier = final_tier;
    let tx_cb = tx.clone();
    let pid = project.id.clone();
    let mid = movie.id.clone();
    let cb: FrameProgressCallback = Arc::new(move |frame, path| {
        let _ = tx_cb.send(OrchestratorEvent::FrameReady {
            project_id: pid.clone(),
            movie_id: mid.clone(),
            scene_index,
            frame,
            path,
        });
    });

    let _gpu = local_gpu_sem
        .acquire()
        .await
        .map_err(|_| "local GPU semaphore closed".to_string())?;
    assembler
        .assemble_and_render(
            &manifest,
            &work_dir.join("review-work"),
            &render_dir,
            CancellationToken::new(),
            Some(cb),
        )
        .await
        .map_err(|e| format!("Blender render failed: {e}"))?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_new_film(
    state: StudioState,
    cloud_sem: Arc<Semaphore>,
    local_gpu_sem: Arc<Semaphore>,
    tx: mpsc::UnboundedSender<OrchestratorEvent>,
    title: String,
    premise: String,
    scene_prompt: String,
    auto_scene: bool,
    aspect_ratio: String,
    fps: u32,
    duration_frames: u32,
    render_tier: Option<BlenderRenderTier>,
    resolution_override: Option<(u32, u32)>,
) -> Result<(), String> {
    let total = 5;
    let studio = state
        .ai
        .read()
        .map_err(|_| "AI config lock poisoned".to_string())?
        .build_studio()?;

    let brief = if auto_scene || scene_prompt.trim().is_empty() {
        format!("Opening Scene 1 of \"{title}\". Story premise: {premise}.")
    } else {
        format!(
            "Scene 1 of \"{title}\" ({premise}). Action: {}",
            scene_prompt.trim()
        )
    };

    emit_progress(&tx, 1, total, "Director planning story, cast, set & beats…");
    let plan = {
        let _p = cloud_sem
            .acquire()
            .await
            .map_err(|_| "closed".to_string())?;
        plan_director(&studio, &brief, duration_frames).await?
    };

    let cast_specs: Vec<DirectorCastMember> = if !plan.cast.is_empty() {
        plan.cast.iter().take(3).cloned().collect()
    } else {
        vec![DirectorCastMember {
            name: "Lead".to_string(),
            role: "Lead".to_string(),
            appearance: plan.character.clone(),
            costume: plan.costume.clone(),
            motion_prompt: if !plan.motion_prompt.trim().is_empty() {
                plan.motion_prompt.clone()
            } else {
                plan.path.clone()
            },
            start: plan.start,
            facing_deg: 0.0,
        }]
    };

    emit_progress(
        &tx,
        2,
        total,
        &format!(
            "Designing {} character(s), terrain & {} hero prop(s) in parallel…",
            cast_specs.len(),
            plan.assets.iter().take(3).count()
        ),
    );

    // Truly concurrent cloud fan-out under cloud_sem!
    let mut char_set = JoinSet::new();
    for (idx, member) in cast_specs.iter().enumerate() {
        let st_c = studio.clone();
        let sem_c = cloud_sem.clone();
        let char_req = CharacterDesignRequest {
            prompt: format!("{} ({}) — {}", member.name, member.role, member.appearance),
            style_notes: format!("{}\n{}", member.costume, plan.style),
            project_cast_context: if idx > 0 {
                format!(
                    "Keep visually distinct from Lead: {}",
                    cast_specs[0].appearance
                )
            } else {
                String::new()
            },
            base_character_json: None,
            constraints: vec![format!(
                "Must read clearly under lighting: {}",
                plan.lighting
            )],
            max_repair_attempts: 2,
        };
        char_set.spawn(async move {
            let _p = sem_c.acquire().await.ok()?;
            st_c.design_character(&char_req, validate_character_plan)
                .await
                .ok()
                .map(|r| (idx, r))
        });
    }

    let terrain_req = TerrainDesignRequest {
        scene_id: "scene-1".to_string(),
        prompt: plan.terrain.clone(),
        lighting_mood: plan.lighting.clone(),
        blocking_path_hint: plan.path.clone(),
        constraints: vec!["Keep actor corridor clear.".to_string()],
        max_repair_attempts: 2,
    };
    let st_t = studio.clone();
    let sem_t = cloud_sem.clone();
    let terrain_task = tokio::spawn(async move {
        let _p = sem_t.acquire().await.ok()?;
        st_t.design_terrain(&terrain_req, validate_terrain_json)
            .await
            .ok()
    });

    let is_indoor_set = build_indoor_set_if_applicable(
        &brief,
        &plan.terrain,
        cast_specs.len(),
        plan.set_design.as_ref(),
    )
    .is_some();
    let prop_limit = if is_indoor_set { 1 } else { 3 };
    let filtered_assets: Vec<&DirectorAsset> = plan
        .assets
        .iter()
        .filter(|a| {
            if !is_indoor_set {
                return true;
            }
            let b = a.brief.to_lowercase();
            // Skip architecture, furniture, lamps, crowd markers, and shelves handled by AssemblyInteriorSet
            ![
                "bar", "counter", "table", "stool", "chair", "bench", "booth", "crowd", "dancer",
                "canopy", "stage", "pendant", "lamp", "light", "shelf", "bottle", "wall", "floor",
                "ceiling",
            ]
            .iter()
            .any(|kw| b.contains(kw))
        })
        .take(prop_limit)
        .collect();
    let mut prop_set = JoinSet::new();
    for (idx, a) in filtered_assets.iter().enumerate() {
        let st = studio.clone();
        let sem = cloud_sem.clone();
        let kind = if a.kind.eq_ignore_ascii_case("environment") {
            AssetKind::Environment
        } else {
            AssetKind::Prop
        };
        let req = AssetGenerationRequest {
            kind,
            prompt: a.brief.clone(),
            style_notes: format!("{}\n{}", plan.style, a.placement),
            constraints: vec!["Base grounded at y=0.".to_string()],
            required_clips: Vec::new(),
            enable_design_subagent: true,
            enable_critic_subagent: !is_indoor_set,
            max_repair_attempts: 2,
        };
        prop_set.spawn(async move {
            let _p = sem
                .acquire()
                .await
                .map_err(|_| (idx, "cloud semaphore closed".to_string()))?;
            st.generate_asset(&req, validate_papercraft_asset_json)
                .await
                .map(|r| (idx, r))
                .map_err(|e| (idx, e.to_string()))
        });
    }

    let mut char_results = std::collections::BTreeMap::new();
    while let Some(res) = char_set.join_next().await {
        if let Ok(Some((idx, r))) = res {
            char_results.insert(idx, r);
        }
    }
    let terrain_res = terrain_task.await.ok().flatten();
    let mut prop_results = Vec::new();
    while let Some(res) = prop_set.join_next().await {
        match res {
            Ok(Ok(pair)) => prop_results.push(pair),
            Ok(Err((idx, err))) => {
                let short: String = err.chars().take(180).collect();
                emit_progress(&tx, 2, total, &format!("Prop {} skipped: {short}", idx + 1));
            }
            Err(join_err) => {
                emit_progress(&tx, 2, total, &format!("Prop task panicked: {join_err}"));
            }
        }
    }
    prop_results.sort_by_key(|(i, _)| *i);

    let terrain_spec: Option<TerrainSpec> =
        terrain_res.and_then(|t| serde_json::from_str::<TerrainSpec>(&t.terrain_json).ok());

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let pid = format!("proj-{now:x}");
    let mid = format!("movie-{now:x}");
    let sid = format!("scene-{now:x}-1");
    let shid = format!("shot-{now:x}-1");

    let mut characters = Vec::with_capacity(cast_specs.len());
    let mut cast_ids = Vec::with_capacity(cast_specs.len());
    let mut choreo_actors = Vec::with_capacity(cast_specs.len());
    for (idx, member) in cast_specs.iter().enumerate() {
        let cid = format!("char-{now:x}-{}", idx + 1);
        let char_res = char_results.get(&idx);
        let mut char_spec = char_res
            .and_then(|c| serde_json::from_str::<PapercraftCharacterSpec>(&c.character_json).ok())
            .unwrap_or_default();
        if !member.name.trim().is_empty() && char_spec.name.trim().is_empty() {
            char_spec.name = member.name.trim().to_string();
        }
        let motion_hint = if !member.motion_prompt.trim().is_empty() {
            member.motion_prompt.trim().to_string()
        } else if !plan.motion_prompt.trim().is_empty() {
            plan.motion_prompt.trim().to_string()
        } else {
            plan.path.clone()
        };
        let starting_pos = if member.start == [0.0, 0.0, 0.0] && idx > 0 {
            [(idx as f32) * 1.4, 0.0, -0.4]
        } else {
            member.start
        };
        choreo_actors.push(ChoreographyActorSummary {
            actor_id: cid.clone(),
            name: char_spec.name.clone(),
            physical_summary: format!(
                "Papercraft humanoid ~1.55m tall (standing eye ~1.40m, seated eye ~1.60m on 0.72m stool), role={}, appearance={}",
                member.role, member.appearance
            ),
            starting_position: starting_pos,
        });
        characters.push(CharacterRecord {
            id: cid.clone(),
            role: if member.role.trim().is_empty() {
                "Lead".to_string()
            } else {
                member.role.clone()
            },
            bio: member.appearance.clone(),
            silhouette_summary: format!("motion:{motion_hint}"),
            spec: char_spec,
            hair_style: None,
            wardrobe_specs: Vec::new(),
            companion_basics: Some(true),
            snapshots: Vec::new(),
            updated_at: now,
        });
        cast_ids.push(cid);
    }
    let char_id = cast_ids[0].clone();

    let mut objects = Vec::new();
    let mut prop_placements = Vec::new();
    let mut choreo_props = Vec::new();
    for (idx, p) in prop_results {
        let oid = format!("obj-{now:x}-{idx}");
        let title_p = filtered_assets
            .get(idx)
            .map(|a| a.brief.chars().take(36).collect::<String>())
            .unwrap_or_else(|| format!("Prop {}", idx + 1));
        let pos = [1.6 + idx as f32 * 1.4, 0.0, -1.2];
        objects.push(PapercraftObjectRecord {
            id: oid.clone(),
            title: title_p.clone(),
            kind: "prop".to_string(),
            description: filtered_assets
                .get(idx)
                .map(|a| a.brief.clone())
                .unwrap_or_default(),
            spec_json: p.spec_json,
            uv_islands: Vec::new(),
            clip_names: Vec::new(),
            has_custom_texture: false,
            texture_revision: 1,
            updated_at: now,
        });
        prop_placements.push(ShotObjectPlacement {
            object_id: oid.clone(),
            position: pos,
            rotation_deg: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            active_clip: None,
        });
        choreo_props.push(ChoreographyPropSummary {
            prop_id: oid,
            title: title_p,
            starting_position: pos,
            grasp_hint: filtered_assets
                .get(idx)
                .map(|a| a.placement.clone())
                .unwrap_or_default(),
        });
    }

    let dialogue_cues: Vec<DialogueCue> = plan
        .dialogue
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let chunk = (duration_frames / plan.dialogue.len().max(1) as u32).max(24);
            DialogueCue {
                id: format!("dlg-{i}"),
                speaker_character_id: char_id.clone(),
                start_frame: i as u32 * chunk,
                end_frame: ((i as u32 + 1) * chunk).min(duration_frames),
                text: d.text.clone(),
                delivery: d.delivery.clone(),
            }
        })
        .collect();

    emit_progress(
        &tx,
        3,
        total,
        &format!(
            "Scoring facial acting & choreography in parallel ({} cast, {} props)…",
            characters.len(),
            objects.len()
        ),
    );
    // Stage-First Shared World Contract: build real-meter interior layout BEFORE choreography!
    let stage_set = build_indoor_set_if_applicable(
        &brief,
        &plan.terrain,
        cast_specs.len(),
        plan.set_design.as_ref(),
    );
    let stage_summary = stage_set.as_ref().map(build_stage_layout_summary);

    let acting_brief = build_facial_acting_brief(&brief);

    let env_notes = match (&stage_summary, terrain_spec.as_ref()) {
        (Some(sum), _) => format!(
            "{}\nVenue mood: {} | lighting: {}",
            sum.to_prompt_notes(),
            plan.terrain,
            plan.lighting
        ),
        (None, Some(terrain)) => format!(
            "{}\nTerrain mood: {} | lighting: {}",
            build_terrain_layout_summary(terrain),
            plan.terrain,
            plan.lighting
        ),
        (None, None) => format!("{} | lighting: {}", plan.terrain, plan.lighting),
    };

    if let Some(sum) = &stage_summary {
        if let Some((bmin, bmax)) = sum.bar_counter_yup_bounds {
            choreo_props.insert(
                0,
                ChoreographyPropSummary {
                    prop_id: "bar_counter".to_string(),
                    title: "Static Bar Counter".to_string(),
                    starting_position: [
                        (bmin[0] + bmax[0]) * 0.5,
                        bmax[1],
                        (bmin[2] + bmax[2]) * 0.5,
                    ],
                    grasp_hint: "surface_contact only (rest hand flat on top edge, never pick up)"
                        .to_string(),
                },
            );
        }
    }

    let acting_req = FacialActingRequest {
        character_id: char_id.clone(),
        character_summary: cast_specs[0].appearance.clone(),
        shot_id: shid.clone(),
        fps,
        duration_frames,
        performance_brief: acting_brief,
        dialogue_lines: plan.dialogue.iter().map(|d| d.text.clone()).collect(),
        max_repair_attempts: 2,
    };
    let choreo_req = ChoreographyRequest {
        shot_id: shid.clone(),
        fps,
        frame_start: 0,
        frame_end: duration_frames as i64,
        action_brief: brief.clone(),
        actors: choreo_actors,
        props: choreo_props,
        environment_notes: env_notes,
        camera_style: plan
            .score
            .iter()
            .map(|b| b.camera.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" -> "),
        max_repair_attempts: 3,
    };
    // Choreography-First Beat Contract: run choreography FIRST so facial acting
    // locks every reaction, blink, and gaze shift to exact physical beat timestamps.
    let choreo_res = {
        let _p = cloud_sem
            .acquire()
            .await
            .map_err(|_| "cloud semaphore closed".to_string())?;
        let expected_shot = choreo_req.shot_id.clone();
        let expected_fps = choreo_req.fps;
        let expected_start = choreo_req.frame_start;
        let expected_end = choreo_req.frame_end;
        let validate_choreo = |raw: &str| {
            let pretty = validate_choreography_json(raw)?;
            let script: ChoreographyScript =
                serde_json::from_str(&pretty).map_err(|e| format!("JSON error: {e}"))?;
            if script.shot_id != expected_shot
                || script.fps != expected_fps
                || script.frame_start != expected_start
                || script.frame_end != expected_end
            {
                return Err(format!(
                    "Match shot_id {expected_shot}, fps {expected_fps}, frame_start {expected_start} and frame_end {expected_end} exactly"
                ));
            }
            Ok(pretty)
        };
        let mut res = studio
            .direct_choreography(&choreo_req, validate_choreo)
            .await
            .map_err(|e| e.to_string());
        if let Err(ref msg) = res {
            if is_transient_llm_error(msg) {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                res = studio
                    .direct_choreography(&choreo_req, validate_choreo)
                    .await
                    .map_err(|e| e.to_string());
            }
        }
        res
    };
    let mut synced_acting_req = acting_req;
    if let Ok(ref cr) = choreo_res {
        if let Ok(script) = serde_json::from_str::<ChoreographyScript>(&cr.script_json) {
            if let Some(lead) = script.actors.first() {
                if !lead.waypoints.is_empty() {
                    let fps_f = fps.max(1) as f32;
                    let mut timeline =
                        String::from("\nCHOREOGRAPHY BEAT TIMELINE (align facial beats, blinks & gaze EXACTLY to these frames):\n");
                    for wp in &lead.waypoints {
                        timeline.push_str(&format!(
                            "- f{} ({:.2}s): {:?} — {}\n",
                            wp.frame,
                            wp.frame as f32 / fps_f,
                            wp.action,
                            wp.note.trim()
                        ));
                    }
                    synced_acting_req.performance_brief.push_str(&timeline);
                }
            }
        }
    }
    let acting_res = {
        let _p = cloud_sem.acquire().await.ok();
        match _p {
            Some(_) => studio
                .direct_facial_acting(&synced_acting_req, validate_facial_track_json)
                .await
                .ok(),
            None => None,
        }
    };
    let facial_tracks: Vec<FacialPerformanceTrack> = acting_res
        .and_then(|r| serde_json::from_str(&r.track_json).ok())
        .into_iter()
        .collect();
    let choreography: Option<ChoreographyScript> = match choreo_res {
        Ok(r) => serde_json::from_str(&r.script_json).ok(),
        Err(e) => {
            let short: String = e.chars().take(200).collect();
            emit_progress(&tx, 3, total, &format!("Choreography failed: {short}"));
            None
        }
    };
    emit_progress(
        &tx,
        3,
        total,
        &format!(
            "Scored {} facial track(s) ({} beats) & {} choreography camera cue(s).",
            facial_tracks.len(),
            facial_tracks.first().map(|t| t.beats.len()).unwrap_or(0),
            choreography
                .as_ref()
                .map(|c| c.camera_cues.len())
                .unwrap_or(0),
        ),
    );

    let shot = MovieShot {
        id: shid,
        title: "Scene 1 — Opening".to_string(),
        duration_frames,
        background_hex: terrain_spec
            .as_ref()
            .map(|t| t.atmosphere.sky_top_hex.clone())
            .unwrap_or_else(|| "#141926".to_string()),
        notes: brief.clone(),
        cast_character_ids: cast_ids,
        prop_placements,
        choreography,
        facial_tracks,
        dialogue_cues,
    };
    let scene = MovieScene {
        id: sid,
        title: terrain_spec
            .as_ref()
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Scene 1".to_string()),
        environment_object_id: None,
        lighting_mood: plan.lighting.clone(),
        terrain: terrain_spec,
        water_level: None,
        shots: vec![shot.clone()],
    };
    let movie = MovieDocument {
        id: mid.clone(),
        title: title.clone(),
        logline: premise.clone(),
        aspect_ratio: aspect_ratio.clone(),
        fps,
        acts: vec![MovieAct {
            id: format!("act-{now:x}"),
            title: "Act 1".to_string(),
            summary: premise.clone(),
            scenes: vec![scene.clone()],
        }],
        comments: Vec::new(),
        updated_at: now,
    };
    let project = StudioProject {
        id: pid.clone(),
        title: title.clone(),
        description: premise,
        style_bible: plan.style,
        aspect_ratio,
        fps,
        created_at: now,
        updated_at: now,
        characters,
        objects,
        movies: vec![movie.clone()],
    };

    {
        let mut db = state
            .db
            .write()
            .map_err(|_| "db lock poisoned".to_string())?;
        db.projects.insert(0, project.clone());
    }
    state.persist_db()?;

    run_assembly_and_render(
        &state,
        &cloud_sem,
        &local_gpu_sem,
        &tx,
        &project,
        &movie,
        &scene,
        0,
        &shot,
        &plan.path,
        4,
        total,
        render_tier.unwrap_or(BlenderRenderTier::ReviewEevee),
        resolution_override,
        plan.set_design.as_ref(),
    )
    .await?;

    let _ = tx.send(OrchestratorEvent::Done {
        project_id: pid,
        movie_id: mid,
        scene_index: 0,
        message: format!("Generated \"{title}\" and rendered Scene 1 in Blender."),
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_next_scene(
    state: StudioState,
    cloud_sem: Arc<Semaphore>,
    local_gpu_sem: Arc<Semaphore>,
    tx: mpsc::UnboundedSender<OrchestratorEvent>,
    project_id: String,
    movie_id: String,
    scene_prompt: String,
    auto_scene: bool,
    duration_frames: u32,
) -> Result<(), String> {
    let total = 4;
    let studio = state
        .ai
        .read()
        .map_err(|_| "AI config lock poisoned".to_string())?
        .build_studio()?;

    let (project, movie, scene_num) = {
        let db = state
            .db
            .read()
            .map_err(|_| "db lock poisoned".to_string())?;
        let p = db
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
            .ok_or_else(|| "Project not found".to_string())?;
        let m = p
            .movies
            .iter()
            .find(|m| m.id == movie_id)
            .cloned()
            .ok_or_else(|| "Movie not found".to_string())?;
        let n = m.acts.first().map(|a| a.scenes.len()).unwrap_or(0) + 1;
        (p, m, n)
    };
    let lead = project
        .characters
        .first()
        .cloned()
        .ok_or_else(|| "Project has no lead character".to_string())?;

    let brief = if auto_scene || scene_prompt.trim().is_empty() {
        format!(
            "Continue \"{}\" ({}) into Scene {scene_num} with {}.",
            movie.title, movie.logline, lead.spec.name
        )
    } else {
        format!(
            "Scene {scene_num} of \"{}\": {}",
            movie.title,
            scene_prompt.trim()
        )
    };

    emit_progress(
        &tx,
        1,
        total,
        &format!("Director planning Scene {scene_num}…"),
    );
    let plan = {
        let _p = cloud_sem
            .acquire()
            .await
            .map_err(|_| "closed".to_string())?;
        plan_director(&studio, &brief, duration_frames).await?
    };

    emit_progress(&tx, 2, total, "Designing terrain & facial acting…");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let sid = format!("scene-{now:x}-{scene_num}");
    let shid = format!("shot-{now:x}-{scene_num}");

    let t_req = TerrainDesignRequest {
        scene_id: sid.clone(),
        prompt: plan.terrain.clone(),
        lighting_mood: plan.lighting.clone(),
        blocking_path_hint: plan.path.clone(),
        constraints: vec![project.style_bible.clone()],
        max_repair_attempts: 2,
    };
    let a_req = FacialActingRequest {
        character_id: lead.id.clone(),
        character_summary: lead.bio.clone(),
        shot_id: shid.clone(),
        fps: movie.fps,
        duration_frames,
        performance_brief: brief.clone(),
        dialogue_lines: plan.dialogue.iter().map(|d| d.text.clone()).collect(),
        max_repair_attempts: 2,
    };

    let (terrain_res, acting_res) = tokio::join!(
        async {
            let _p = cloud_sem.acquire().await.ok()?;
            studio
                .design_terrain(&t_req, validate_terrain_json)
                .await
                .ok()
        },
        async {
            let _p = cloud_sem.acquire().await.ok()?;
            studio
                .direct_facial_acting(&a_req, validate_facial_track_json)
                .await
                .ok()
        }
    );

    let terrain_spec: Option<TerrainSpec> =
        terrain_res.and_then(|t| serde_json::from_str::<TerrainSpec>(&t.terrain_json).ok());
    let facial_tracks: Vec<FacialPerformanceTrack> = acting_res
        .and_then(|r| serde_json::from_str(&r.track_json).ok())
        .into_iter()
        .collect();

    let shot = MovieShot {
        id: shid,
        title: format!("Scene {scene_num}"),
        duration_frames,
        background_hex: terrain_spec
            .as_ref()
            .map(|t| t.atmosphere.sky_top_hex.clone())
            .unwrap_or_else(|| "#141926".to_string()),
        notes: brief,
        cast_character_ids: vec![lead.id.clone()],
        prop_placements: Vec::new(),
        choreography: None,
        facial_tracks,
        dialogue_cues: Vec::new(),
    };
    let scene = MovieScene {
        id: sid,
        title: format!("Scene {scene_num}"),
        environment_object_id: None,
        lighting_mood: plan.lighting,
        terrain: terrain_spec,
        water_level: None,
        shots: vec![shot.clone()],
    };

    let scene_index = {
        let mut db = state
            .db
            .write()
            .map_err(|_| "db lock poisoned".to_string())?;
        let p = db
            .projects
            .iter_mut()
            .find(|p| p.id == project_id)
            .ok_or_else(|| "Project not found".to_string())?;
        let m = p
            .movies
            .iter_mut()
            .find(|m| m.id == movie_id)
            .ok_or_else(|| "Movie not found".to_string())?;
        let act = m
            .acts
            .first_mut()
            .ok_or_else(|| "Act missing".to_string())?;
        act.scenes.push(scene.clone());
        act.scenes.len() - 1
    };
    state.persist_db()?;

    run_assembly_and_render(
        &state,
        &cloud_sem,
        &local_gpu_sem,
        &tx,
        &project,
        &movie,
        &scene,
        scene_index,
        &shot,
        &plan.path,
        3,
        total,
        BlenderRenderTier::ReviewEevee,
        None,
        plan.set_design.as_ref(),
    )
    .await?;

    let _ = tx.send(OrchestratorEvent::Done {
        project_id,
        movie_id,
        scene_index,
        message: format!("Scene {scene_num} generated and rendered in Blender."),
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_revise_scene(
    state: StudioState,
    cloud_sem: Arc<Semaphore>,
    local_gpu_sem: Arc<Semaphore>,
    tx: mpsc::UnboundedSender<OrchestratorEvent>,
    project_id: String,
    movie_id: String,
    scene_index: usize,
    notes: String,
) -> Result<(), String> {
    let total = 3;
    let studio = state
        .ai
        .read()
        .map_err(|_| "AI config lock poisoned".to_string())?
        .build_studio()?;

    let (project, movie, scene, mut shot) = {
        let db = state
            .db
            .read()
            .map_err(|_| "db lock poisoned".to_string())?;
        let p = db
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
            .ok_or_else(|| "Project not found".to_string())?;
        let m = p
            .movies
            .iter()
            .find(|m| m.id == movie_id)
            .cloned()
            .ok_or_else(|| "Movie not found".to_string())?;
        let s = m
            .acts
            .first()
            .and_then(|a| a.scenes.get(scene_index))
            .cloned()
            .ok_or_else(|| "Scene not found".to_string())?;
        let sh = s
            .shots
            .first()
            .cloned()
            .ok_or_else(|| "Shot not found".to_string())?;
        (p, m, s, sh)
    };
    let lead = project
        .characters
        .first()
        .cloned()
        .ok_or_else(|| "Lead character missing".to_string())?;

    emit_progress(&tx, 1, total, "Revising facial acting from review notes…");
    let combined = format!("{}\nDIRECTOR NOTES:\n{notes}", shot.notes);
    let a_req = FacialActingRequest {
        character_id: lead.id.clone(),
        character_summary: lead.bio.clone(),
        shot_id: shot.id.clone(),
        fps: movie.fps,
        duration_frames: shot.duration_frames,
        performance_brief: combined.clone(),
        dialogue_lines: shot.dialogue_cues.iter().map(|d| d.text.clone()).collect(),
        max_repair_attempts: 2,
    };
    let acting_res = {
        let _p = cloud_sem.acquire().await.ok();
        studio
            .direct_facial_acting(&a_req, validate_facial_track_json)
            .await
            .ok()
    };
    if let Some(track) = acting_res.and_then(|r| serde_json::from_str(&r.track_json).ok()) {
        shot.facial_tracks = vec![track];
    }

    {
        let mut db = state
            .db
            .write()
            .map_err(|_| "db lock poisoned".to_string())?;
        if let Some(p) = db.projects.iter_mut().find(|p| p.id == project_id) {
            if let Some(m) = p.movies.iter_mut().find(|m| m.id == movie_id) {
                if let Some(s) = m
                    .acts
                    .first_mut()
                    .and_then(|a| a.scenes.get_mut(scene_index))
                {
                    if let Some(sh) = s.shots.first_mut() {
                        *sh = shot.clone();
                    }
                }
            }
        }
    }
    state.persist_db()?;

    run_assembly_and_render(
        &state,
        &cloud_sem,
        &local_gpu_sem,
        &tx,
        &project,
        &movie,
        &scene,
        scene_index,
        &shot,
        &combined,
        2,
        total,
        BlenderRenderTier::ReviewEevee,
        None,
        None,
    )
    .await?;

    let _ = tx.send(OrchestratorEvent::Done {
        project_id,
        movie_id,
        scene_index,
        message: "Scene revised from review comments and re-rendered in Blender.".to_string(),
    });
    Ok(())
}
