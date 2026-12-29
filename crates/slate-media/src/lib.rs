//! Media adapters: offline fakes for this bootstrap slice, plus bounded
//! process-configuration types ready for Blender/FFmpeg child processes in
//! later issues. No process is spawned by the offline adapters.

#![deny(warnings)]

pub mod animatic;
pub mod audio_mixer;
pub mod benchmark_renderer;
pub mod blender_assembly;
pub mod blender_compiler;
pub mod dialogue_timing;
pub mod export_verifier;
pub mod facial_solver;
pub mod ffmpeg_encoder;
pub mod headless_renderer;
pub mod lipsync_adapter;
pub mod motion_engine;
pub mod papercraft;
pub mod process_config;
pub mod resumable_render;
pub mod runtime_manager;
pub mod spatial_solver;
pub mod speech_adapter;

use sha2::{Digest, Sha256};
use slate_domain::*;
use slate_ports::*;

pub use animatic::{
    check_animatic_preview, generate_animatic, run_animatic_preview, run_animatic_preview_auto,
    run_animatic_preview_with_repair, AnimaticConfig, AnimaticError, AnimaticKeyframe,
    AnimaticManifest, AnimaticOutcome, AnimaticPlan, KeyframeSampling, NdcBounds,
    PlannedShotExpectation, PreviewCheckKind, PreviewDecision, PreviewDiagnostic, PreviewPolicy,
    SubjectRequirement, ANIMATIC_STAGE, DEFAULT_KEYFRAMES_PER_SHOT, DEFAULT_PREVIEW_HEIGHT_PX,
    DEFAULT_SAFE_MARGIN_NDC, MAX_ANIMATIC_SHOT_SECONDS, MAX_KEYFRAMES_PER_SHOT,
    MAX_PREVIEW_DIMENSION_PX, MAX_PREVIEW_RETRIES, SCREEN_TRAVEL_EPSILON_NDC,
};
pub use audio_mixer::{
    db_to_linear, decode_pcm16_wav, encode_pcm16_wav, frame_to_sample, AudioCuePlacement,
    DecodedWav, LayeredMixRequest, LayeredMixResult, MixMetrics, MixerConfig, PcmSoundMixer,
    SoundMixer, TrackKind, DEFAULT_AMBIENCE_DUCK_DB, DEFAULT_ATTACK_MS, DEFAULT_CEILING_DBFS,
    DEFAULT_MAX_CLIP_BYTES, DEFAULT_MAX_CUES, DEFAULT_MAX_MIX_INPUT_BYTES,
    DEFAULT_MAX_RESAMPLED_SAMPLES, DEFAULT_MUSIC_DUCK_DB, DEFAULT_OUTPUT_CHANNELS,
    DEFAULT_RELEASE_MS, DEFAULT_SAMPLE_RATE_HZ, DEFAULT_SFX_DUCK_DB, MAX_RESAMPLED_SECONDS,
    MAX_SAMPLE_RATE_HZ, MIN_SAMPLE_RATE_HZ, MIX_STAGE,
};
pub use benchmark_renderer::{
    benchmark_shot_id_for_frame, build_contact_sheet, build_last_drop_shots,
    build_last_drop_shots_at_resolution, compare_benchmark_runs, decode_rgb_png, encode_rgb_png,
    expected_bead_position_fixture, expected_petal_angle_deg,
    run_interrupted_and_recovered_benchmark, run_three_shot_benchmark,
    run_three_shot_benchmark_with_shots, validate_benchmark_frame_ordering, verify_benchmark_poses,
    BenchmarkConfig, BenchmarkError, BenchmarkFrame, BenchmarkFrameRenderer, BenchmarkRunReport,
    CompiledBenchmarkShot, ContactSheetArtifact, FrameComparisonReport, InMemoryArtifactStore,
    InterruptingFrameRenderer, PoseVerificationReport, RecoveredBenchmarkReport,
    BENCHMARK_CONTACT_FRAME, BENCHMARK_CONTACT_SHEET_COLUMNS, BENCHMARK_CONTACT_SHEET_FRAMES,
    BENCHMARK_CONTACT_SHEET_GAP_PX, BENCHMARK_CONTACT_SHEET_MAX_TILE_WIDTH_PX,
    BENCHMARK_CONTACT_SHEET_ROWS, BENCHMARK_CUT_FRAMES, BENCHMARK_FPS, BENCHMARK_HOLD_START_FRAME,
    BENCHMARK_PETAL_TOLERANCE_DEG, BENCHMARK_POSITION_TOLERANCE,
    BENCHMARK_RESTING_POSITION_FIXTURE, BENCHMARK_TARGET_HEIGHT_PX, BENCHMARK_TARGET_WIDTH_PX,
    BENCHMARK_TOTAL_FRAMES, MAX_BENCHMARK_DIMENSION_PX, MAX_BENCHMARK_FRAME_PIXELS,
};
pub use blender_assembly::{
    blender_to_yup_pos, yup_to_blender_pos, yup_to_blender_quat_wxyz, AssembledFrame,
    AssemblyActor, AssemblyAtmosphere, AssemblyBarCounter, AssemblyBarTable, AssemblyBodyMotion,
    AssemblyCameraCue, AssemblyCrowdDancer, AssemblyInteriorSet, AssemblyProp,
    AssemblyPropInteraction, AssemblyPropKeyframe, AssemblySeat, BlenderAssemblyError,
    BlenderAssemblyManifest, BlenderRenderTier, FrameProgressCallback, HeadlessBlenderAssembler,
    TRUSTED_BLENDER_ASSEMBLE_PY,
};
pub use blender_compiler::{
    blender_camera_name, blender_light_name, blender_material_name, blender_mesh_name,
    blender_object_name, compile_into, to_blender_payload_json, AssetCatalog, BlenderCompileError,
    BlenderObjectRegistry, BlenderSceneCompiler, CompileStats, CompiledBlenderManifest,
    CompiledBlenderScene, CompiledCamera, CompiledKeyframe, CompiledKeyframeChannel,
    CompiledKeyframeValue, CompiledKeyframes, CompiledLight, CompiledMaterial, CompiledMesh,
    CompiledMeshKind, CompiledObject, CompiledTransform, SourceAssetCatalog,
    TRUSTED_BLENDER_LOADER_PY,
};
pub use dialogue_timing::{
    edit_duration_ms_from_frames, fit_dialogue_and_subtitles, frame_to_ms,
    measured_audio_ms_from_wav, render_srt, render_webvtt, sanitize_caption_text,
    ApprovedDialoguePlan, BeatTimingSlot, CaptionCue, DialogueAudioCue, DialogueClip,
    DialogueTimingError, DialogueTimingOutcome, DialogueTimingRequest, LineRewriteRequest,
    MeasuredDialogueLine, RetimingPolicy, DEFAULT_MAX_SPEEDUP_RATIO,
    DEFAULT_MIN_GAP_BETWEEN_LINES_MS, MAX_EDIT_SECONDS, MAX_SPEEDUP_RATIO_LIMIT,
};
pub use export_verifier::{
    build_decode_args, probe_and_verify_file, verify_probed_export, ExpectedExportSpec,
    ExportRejectionReason, ExportVerifier, ExportVerifierConfig, ProbedExport,
    VerifiedExportReport, DEFAULT_MAX_AV_DRIFT_MS, DEFAULT_MAX_EXPORT_BYTES,
    DEFAULT_MAX_SYNC_OFFSET_MS, DEFAULT_VERIFY_DECODE_TIMEOUT_SECS,
    DEFAULT_VERIFY_PROBE_TIMEOUT_SECS, MAX_EXPORT_DURATION_MS,
};
pub use facial_solver::{
    build_idle_living_facial_sequence, build_solved_facial_sequence, merge_arkit_tracks,
    refine_solved_facial_sequence, sample_acting_track, solve_papercraft_facial_frame,
    DialogueSpan, SolvedFacialFrame,
};
pub use ffmpeg_encoder::{
    build_ffmpeg_args, build_ffprobe_args, encode_pcm16_wav_mono, encode_sine_tone_wav,
    encode_solid_color_png, sort_and_verify_frame_records, EncoderLimits, FfmpegVideoEncoder,
    RecordsEncodeRequest, DEFAULT_ENCODE_TIMEOUT_SECS, DEFAULT_MAX_AUDIO_BYTES,
    DEFAULT_MAX_CAPTIONS_BYTES, DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_OUTPUT_BYTES,
    DEFAULT_MAX_TOTAL_INPUT_BYTES, DEFAULT_PROBE_TIMEOUT_SECS, MAX_ENCODE_TIMEOUT_SECS,
};
pub use headless_renderer::{
    build_headless_blender_args, compiled_scene_input_hash, frame_file_name, FrameSelection,
    HeadlessBlenderRenderer, HeadlessFrameRangeRenderer, HeadlessRenderConfig,
    HeadlessRenderDiagnostics, HeadlessRenderError, HeadlessRenderReport, HeadlessRenderRequest,
    RenderProgressEvent, RenderResourceLimits, RenderedFrameOutput, DEFAULT_HEADLESS_MAX_THREADS,
    DEFAULT_HEADLESS_TIMEOUT, DEFAULT_MAX_DIAGNOSTICS_BYTES, DEFAULT_MAX_OUTPUT_FRAME_BYTES,
    HEADLESS_RENDER_STAGE, MAX_DIAGNOSTICS_BYTES_CAP, MAX_HEADLESS_RENDER_FPS,
    MAX_HEADLESS_RENDER_FRAMES, MAX_HEADLESS_THREADS, MAX_HEADLESS_TIMEOUT_SECS,
    TRUSTED_BLENDER_HEADLESS_RENDER_PY,
};
pub use lipsync_adapter::{
    parse_avatar_motion_jsonl, RecordedLipSyncEngine, SpeechSwiftLipSyncEngine,
};
pub use motion_engine::{
    apply_calm_companion_arms, apply_capsule_arm_clearance, apply_choreography_pose_layer,
    apply_relaxed_free_arm, apply_seated_arm_clearance, apply_upright_pelvis_guard,
    apply_waypoint_root_path, default_hymotion_config, ground_snap_fk_feet,
    ground_snap_motion_clip, limit_joint_angular_velocity, resample_motion_clip, slerp_quat_xyzw,
    split_choreography_to_motion_beats, stabilize_seated_motion, stabilize_standing_dance_motion,
    stitch_motion_clips, waypoints_have_pose_offsets, HoiDiffConfig, HoiDiffContactEngine,
    HyMotionConfig, HyMotionEngine, RecordedMotionEngine, RigRestPose, RoutingMotionEngine,
    UniMateConfig, UniMateMotionEngine, HYMOTION_WORKER_PY,
};
pub use papercraft::{
    analyze_orthographic_review, build_paint_brief, compile_shot_to_papercraft_scene,
    default_character_settings_map, export_terrain_glb, pack_bytes, paper_bytes,
    render_orthographic_review_png, render_scene_frame, render_spec_frame, template_bytes,
    ActorChoreography, ActorWaypoint, AssetAnimationBinding, BeatEasing, BrakingEvent, CameraBeat,
    CameraSupport, CharacterFieldKind, CharacterFieldMeta, CharacterValidationError,
    ChoreographyAction, ChoreographyScript, Clip as PapercraftClip, DesignBrief, FacialActingBeat,
    FacialPerformanceTrack, HandBinding, InteractionPhase, LeadFoot, NoiseLayerKind,
    OrthographicReview, Paint as PapercraftPaint, PapercraftAssetCatalog, PapercraftCharacterSpec,
    PapercraftError, PapercraftRenderConfig, PapercraftRenderError, PapercraftRenderer,
    PapercraftScene, PapercraftShotFrameRenderer, PapercraftSpec, Part as PapercraftPart,
    PlacedAsset, PoseOffsets, PropInteraction, PropKeyframe, PropMotionTrack, SceneCamera,
    SceneLight, SceneLightKind, SceneNodeTrack, SceneTrackKeyframe, SceneTrackPath,
    Shape as PapercraftShape, StudioRng, TerrainAtmosphere, TerrainBiome, TerrainFeature,
    TerrainMesh, TerrainNoiseLayer, TerrainSample, TerrainScatter, TerrainSpec,
    TerrainValidationError, Track as PapercraftTrack, UvMap, ARKIT_CHANNELS,
    CHARACTER_ACTION_NAMES, CHARACTER_FIELDS, CHARACTER_FORMAT_V1, CLOTH_PALETTE, HAIR_PALETTE,
    PAPERCRAFT_RENDERER_VERSION, PAPERCRAFT_RENDER_STAGE, RANDOM_CHARACTER_NAMES, SKIN_PALETTE,
    TERRAIN_FORMAT_V1,
};
pub use process_config::{ProcessConfig, ProcessConfigError, MAX_OUTPUT_BYTES, MAX_TIMEOUT_SECS};
pub use resumable_render::{
    compute_input_fingerprint, FrameDisposition, FrameManifestEntry, FrameRangeRenderer,
    FrameRenderError, FrameRenderLedger, FrameWorkPlan, PlannedFrame, PublishedShotSequence,
    ResumableRenderError, ResumableShotRenderer, ShotRenderOutcome, ShotRenderSpec,
    ShotRenderState, FRAME_ARTIFACT_MEDIA_TYPE, FRAME_RENDER_STAGE, MAX_FRAME_ARTIFACT_BYTES,
    MAX_PNG_RAW_SCANLINE_BYTES, MAX_RENDER_FPS, MAX_SHOT_SECONDS,
};
pub use runtime_manager::{
    default_runtime_root, discover_runtime_paths, inspect_runtime_status, RuntimePaths,
    RuntimeStatus,
};
pub use spatial_solver::{
    build_stage_layout_summary, furniture_aabbs_from_interior, solve_actor_placements,
    solve_safe_camera_cues, ActorSpatialRole, SpatialActorInput, SpatialBoxAabb,
    SpatialSolveConfig, StageContactAnchor, StageLayoutSummary,
};
pub use speech_adapter::{
    build_local_speech_args, recorded_duration_ms, speech_cache_key, CachingSpeechAdapter,
    LocalCommandSpeechBackend, LocalSpeechConfig, MissingVoicePolicy, RecordedSpeechBackend,
    SpeechBackend, SpeechLineRequest, SpeechSynthesisJob, SynthesisOutcome, SynthesizedAudio,
    VoiceProfile, VoiceProfileRegistry, DEFAULT_LOCAL_SPEECH_TIMEOUT_SECS,
    DEFAULT_MAX_LOCAL_SPEECH_OUTPUT_BYTES, DEFAULT_MAX_SPEECH_CACHE_ENTRIES,
    DEFAULT_MAX_SYNTHESIZED_BYTES, MAX_LINE_TEXT_BYTES, MAX_SPEECH_CACHE_ENTRIES_LIMIT,
    MAX_SYNTH_DURATION_SECS, RECORDED_SAMPLE_RATE_HZ, SPEECH_STAGE,
};

/// Practical ceiling on frames materialized by one offline render call.
pub const MAX_RENDER_FRAMES: u32 = 7200;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn fake_ref(stage: &str, seed: &str) -> ArtifactRef {
    let bytes = format!("offline-media:{stage}:{seed}").into_bytes();
    ArtifactRef {
        hash: ContentHash::new(sha256_hex(&bytes)).expect("sha256 hex is a valid hash"),
        size_bytes: bytes.len() as u64,
        media_type: "application/octet-stream".to_string(),
        producing_stage: StageId::new(stage.to_string()).expect("non-empty stage"),
    }
}

fn push_field(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}

fn vec3_seed(v: [f32; 3]) -> String {
    format!("{}:{}:{}", v[0].to_bits(), v[1].to_bits(), v[2].to_bits())
}

/// Every render-affecting input, deterministically serialized. Changing
/// the camera, any object, any prop state, any asset, fps, or dimensions
/// changes every frame hash.
fn frame_seed(request: &RenderRequest, frame_index: u32) -> String {
    let mut seed = String::new();
    push_field(&mut seed, &request.scene.scene_id);
    push_field(&mut seed, &request.scene.lighting_anchor);
    push_field(&mut seed, &request.scene.objects.len().to_string());
    for object in &request.scene.objects {
        push_field(&mut seed, &object.object_id);
        push_field(
            &mut seed,
            object.asset_ref.as_ref().map_or("", |r| r.hash.as_str()),
        );
        push_field(&mut seed, &vec3_seed(object.position));
        push_field(&mut seed, &vec3_seed(object.rotation_euler));
        push_field(&mut seed, &vec3_seed(object.scale));
    }
    push_field(&mut seed, &request.scene.prop_states.len().to_string());
    for (key, value) in &request.scene.prop_states {
        push_field(&mut seed, key);
        push_field(&mut seed, value);
    }
    push_field(&mut seed, &request.assets.len().to_string());
    for asset in &request.assets {
        push_field(&mut seed, asset.hash.as_str());
    }
    push_field(&mut seed, &vec3_seed(request.camera.position));
    push_field(&mut seed, &vec3_seed(request.camera.look_at));
    push_field(&mut seed, &request.camera.lens_mm.to_bits().to_string());
    push_field(&mut seed, &request.camera.aspect);
    push_field(&mut seed, &request.fps.value().to_string());
    push_field(&mut seed, &request.width.to_string());
    push_field(&mut seed, &request.height.to_string());
    push_field(&mut seed, &frame_index.to_string());
    seed
}

fn ref_seed(seed: &mut String, artifact: &ArtifactRef) {
    push_field(seed, artifact.hash.as_str());
    push_field(seed, &artifact.size_bytes.to_string());
    push_field(seed, &artifact.media_type);
    push_field(seed, artifact.producing_stage.as_str());
}

/// Every mix-affecting input, deterministically serialized: every cue's
/// clip identity, placement, and gain, plus timeline, fps, and speech flag.
/// Changing any cue under the same request_key changes the mix hash.
fn mix_seed(request: &MixRequest) -> String {
    let mut seed = String::new();
    push_field(&mut seed, request.request_key.as_str());
    push_field(&mut seed, &request.cues.len().to_string());
    for cue in &request.cues {
        ref_seed(&mut seed, &cue.clip);
        push_field(&mut seed, &cue.start_frame.to_string());
        push_field(&mut seed, &cue.gain_milli.to_string());
    }
    push_field(&mut seed, &request.timeline.start().to_string());
    push_field(&mut seed, &request.timeline.end().to_string());
    push_field(&mut seed, &request.timeline.len().to_string());
    push_field(&mut seed, &request.fps.value().to_string());
    push_field(&mut seed, &request.has_speech.to_string());
    seed
}

/// Every encode-affecting input, deterministically serialized: ordered
/// frame identities, frame range, fps, audio mix, captions, dimensions,
/// codecs, and run. Changing any of them under the same request_key
/// changes the encoded artifact hash.
fn encode_seed(request: &EncodeRequest) -> String {
    let mut seed = String::new();
    push_field(&mut seed, request.request_key.as_str());
    push_field(&mut seed, request.run_id.as_str());
    push_field(&mut seed, &request.frames.frame_range.start().to_string());
    push_field(&mut seed, &request.frames.frame_range.end().to_string());
    push_field(&mut seed, &request.frames.fps.value().to_string());
    push_field(&mut seed, &request.frames.frames.len().to_string());
    for frame in &request.frames.frames {
        ref_seed(&mut seed, frame);
    }
    ref_seed(&mut seed, &request.audio_mix);
    match &request.captions {
        Some(captions) => {
            push_field(&mut seed, "captions");
            ref_seed(&mut seed, captions);
        }
        None => push_field(&mut seed, "no-captions"),
    }
    push_field(&mut seed, &request.profile.width.to_string());
    push_field(&mut seed, &request.profile.height.to_string());
    push_field(&mut seed, &request.profile.fps.value().to_string());
    push_field(&mut seed, &request.profile.video_codec);
    push_field(&mut seed, &request.profile.audio_codec);
    push_field(&mut seed, &request.timeout_secs.to_string());
    seed
}

/// Every synthesis-affecting input, deterministically serialized.
fn speech_seed(request: &SpeechRequest) -> String {
    let mut seed = String::new();
    push_field(&mut seed, request.speaker.as_str());
    push_field(&mut seed, &request.line_id);
    push_field(&mut seed, &request.delivery);
    push_field(
        &mut seed,
        &request.voice_revision.revision().value().to_string(),
    );
    push_field(&mut seed, &request.line_text);
    seed
}

/// Maximum entries retained by the offline speech synthesis cache.
pub const MAX_SPEECH_CACHE_ENTRIES: usize = 1024;

#[derive(Debug)]
struct SpeechCache {
    set: std::collections::HashSet<String>,
    order: std::collections::VecDeque<String>,
    capacity: usize,
}
impl SpeechCache {
    fn new(capacity: usize) -> Self {
        Self {
            set: std::collections::HashSet::new(),
            order: std::collections::VecDeque::new(),
            capacity,
        }
    }
    /// Returns true if already present. FIFO eviction bounds growth.
    fn insert(&mut self, key: String) -> bool {
        if self.set.contains(&key) {
            return true;
        }
        if self.capacity == 0 {
            return false;
        }
        self.set.insert(key.clone());
        self.order.push_back(key);
        while self.set.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            } else {
                break;
            }
        }
        false
    }
    fn len(&self) -> usize {
        self.set.len()
    }
}

/// Deterministic offline renderer/sound/encoder fakes. Zero processes.
#[derive(Clone, Debug)]
pub struct OfflineMediaAdapters {
    synthesized: std::sync::Arc<std::sync::Mutex<SpeechCache>>,
}

impl Default for OfflineMediaAdapters {
    fn default() -> Self {
        Self::new()
    }
}

impl OfflineMediaAdapters {
    pub fn new() -> Self {
        Self::with_speech_cache_capacity(MAX_SPEECH_CACHE_ENTRIES)
    }
    pub fn with_speech_cache_capacity(capacity: usize) -> Self {
        Self {
            synthesized: std::sync::Arc::new(std::sync::Mutex::new(SpeechCache::new(capacity))),
        }
    }
    pub fn speech_cache_len(&self) -> usize {
        self.synthesized.lock().map(|c| c.len()).unwrap_or(0)
    }
    pub fn speech_cache_capacity(&self) -> usize {
        self.synthesized
            .lock()
            .map(|c| c.capacity)
            .unwrap_or(MAX_SPEECH_CACHE_ENTRIES)
    }
}

#[allow(async_fn_in_trait)]
impl Renderer for OfflineMediaAdapters {
    async fn render(&self, request: RenderRequest) -> Result<FrameManifest, RenderDiagnostic> {
        if request.cancellation.is_cancelled() {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::ProcessFailed,
                message: "render cancelled".to_string(),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        // Bound BEFORE any allocation: 300s at request fps and absolute ceiling.
        if let Err(e) = validate_duration(request.frame_range.len(), request.fps) {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::InvalidScene,
                message: format!("frame range exceeds duration bound: {e}"),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        if request.frame_range.len() > MAX_RENDER_FRAMES {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::InvalidScene,
                message: format!(
                    "frame range {} exceeds MAX_RENDER_FRAMES {MAX_RENDER_FRAMES}",
                    request.frame_range.len()
                ),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        let frames = (request.frame_range.start()..request.frame_range.end())
            .map(|frame_index| FrameRecord {
                frame_index,
                artifact_ref: fake_ref("offline-render", &frame_seed(&request, frame_index)),
            })
            .collect();
        Ok(FrameManifest {
            request_key: request.request_key.clone(),
            frame_range: request.frame_range,
            frames,
            renderer_version: "offline-fake-0".to_string(),
        })
    }
}

#[allow(async_fn_in_trait)]
impl SoundEngine for OfflineMediaAdapters {
    async fn synthesize_speech(&self, request: SpeechRequest) -> Result<SpeechClip, SoundError> {
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        let artifact_ref = fake_ref("offline-sound", &speech_seed(&request));
        let cache_key = artifact_ref.hash.as_str().to_string();
        let from_cache = {
            let mut seen = self
                .synthesized
                .lock()
                .map_err(|_| SoundError::SynthesisFailed {
                    reason: "offline media cache lock poisoned".to_string(),
                    retryable: false,
                })?;
            seen.insert(cache_key)
        };
        Ok(SpeechClip {
            request_key: request.request_key.clone(),
            artifact_ref,
            measured_duration_frames: 24,
            sample_rate_hz: 48_000,
            from_cache,
        })
    }

    async fn mix(&self, request: MixRequest) -> Result<AudioMix, SoundError> {
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        // A mix always carries an audio track in the offline rehearsal,
        // including for intentionally silent characters (ambient/foley).
        Ok(AudioMix {
            request_key: request.request_key.clone(),
            artifact_ref: fake_ref("offline-mix", &mix_seed(&request)),
            duration_frames: request.timeline.len(),
            has_audio_track: true,
        })
    }
}

#[allow(async_fn_in_trait)]
impl VideoEncoder for OfflineMediaAdapters {
    async fn encode(&self, request: EncodeRequest) -> Result<EncodedFilm, EncoderError> {
        if request.cancellation.is_cancelled() {
            return Err(EncoderError::Cancelled);
        }
        let expected = request.frames.frame_range.len();
        if request.frames.frames.len() as u32 != expected {
            return Err(EncoderError::InvalidTimeline {
                reason: format!(
                    "timeline has {} frames for range [{} , {})",
                    request.frames.frames.len(),
                    request.frames.frame_range.start(),
                    request.frames.frame_range.end()
                ),
            });
        }
        Ok(EncodedFilm {
            request_key: request.request_key.clone(),
            artifact_ref: fake_ref("offline-encode", &encode_seed(&request)),
            decoded: DecodedMetadata {
                duration_frames: expected,
                frame_count: expected,
                width: request.profile.width,
                height: request.profile.height,
                fps: request.profile.fps,
                has_audio_track: true,
                audio_stream_count: 1,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(s: &str) -> ContentHash {
        ContentHash::new(sha256_hex(s.as_bytes())).unwrap()
    }

    #[tokio::test]
    async fn offline_render_sound_encode_cover_360_frames() {
        let adapters = OfflineMediaAdapters::new();
        let key = RequestKey::new("k-media".to_string()).unwrap();
        let manifest = adapters
            .render(RenderRequest {
                request_key: key.clone(),
                run_id: RunId::new("run-m".to_string()).unwrap(),
                scene: ValidatedScene {
                    scene_id: "scene-1".to_string(),
                    objects: vec![],
                    lighting_anchor: "anchor".to_string(),
                    prop_states: vec![],
                },
                assets: vec![],
                camera: CameraSpec {
                    position: [0.0, 0.0, 5.0],
                    look_at: [0.0, 0.0, 0.0],
                    lens_mm: 35.0,
                    aspect: "9:16".to_string(),
                },
                frame_range: FrameRange::new(0, 360).unwrap(),
                fps: Fps::new(24).unwrap(),
                width: 540,
                height: 960,
                timeout_secs: 60,
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(manifest.frames.len(), 360);
        assert_eq!(manifest.frames.first().unwrap().frame_index, 0);
        assert_eq!(manifest.frames.last().unwrap().frame_index, 359);

        let mix = adapters
            .mix(MixRequest {
                request_key: key.clone(),
                cues: vec![],
                timeline: FrameRange::new(0, 360).unwrap(),
                fps: Fps::new(24).unwrap(),
                has_speech: false,
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert!(mix.has_audio_track);
        assert_eq!(mix.duration_frames, 360);

        let refs: Vec<ArtifactRef> = manifest
            .frames
            .iter()
            .map(|f| f.artifact_ref.clone())
            .collect();
        let film = adapters
            .encode(EncodeRequest {
                request_key: key.clone(),
                run_id: RunId::new("run-m".to_string()).unwrap(),
                frames: TimelineFrames {
                    frame_range: FrameRange::new(0, 360).unwrap(),
                    fps: Fps::new(24).unwrap(),
                    frames: refs,
                },
                audio_mix: mix.artifact_ref.clone(),
                captions: None,
                profile: OutputProfile {
                    width: 540,
                    height: 960,
                    fps: Fps::new(24).unwrap(),
                    video_codec: "libx264".to_string(),
                    audio_codec: "aac".to_string(),
                },
                timeout_secs: 60,
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(film.decoded.frame_count, 360);
        assert!(film.decoded.has_audio_track);
        let _ = hash("x");
    }

    #[test]
    fn process_config_rejects_unbounded_values() {
        assert!(ProcessConfig::new("blender", "/usr/bin/blender", 600, 1_000_000).is_ok());
        assert!(ProcessConfig::new("", "/usr/bin/blender", 600, 1_000).is_err());
        assert!(ProcessConfig::new("blender", "", 600, 1_000).is_err());
        assert!(ProcessConfig::new("blender", "/bin/x", 0, 1_000).is_err());
        assert!(ProcessConfig::new("blender", "/bin/x", 60, 0).is_err());
        // Boundary values pass; one past the bound is rejected.
        assert!(
            ProcessConfig::new("blender", "/bin/x", MAX_TIMEOUT_SECS, MAX_OUTPUT_BYTES).is_ok()
        );
        assert!(matches!(
            ProcessConfig::new("blender", "/bin/x", MAX_TIMEOUT_SECS + 1, 1_000),
            Err(ProcessConfigError::TimeoutTooLarge)
        ));
        assert!(matches!(
            ProcessConfig::new("blender", "/bin/x", 60, MAX_OUTPUT_BYTES + 1),
            Err(ProcessConfigError::OutputCapTooLarge)
        ));
        let cfg = ProcessConfig::new("blender", "/bin/blender", 600, 1_000_000).unwrap();
        assert_eq!(cfg.name(), "blender");
        assert_eq!(cfg.binary().to_str().unwrap(), "/bin/blender");
        assert_eq!(cfg.timeout_secs(), 600);
        assert_eq!(cfg.max_output_bytes(), 1_000_000);
    }

    #[tokio::test]
    async fn render_rejects_unbounded_frame_range_before_allocating() {
        let adapters = OfflineMediaAdapters::new();
        let mk = |range: FrameRange, fps: Fps| RenderRequest {
            request_key: RequestKey::new("k-big".to_string()).unwrap(),
            run_id: RunId::new("run-m".to_string()).unwrap(),
            scene: ValidatedScene {
                scene_id: "scene-1".to_string(),
                objects: vec![],
                lighting_anchor: "anchor".to_string(),
                prop_states: vec![],
            },
            assets: vec![],
            camera: CameraSpec {
                position: [0.0, 0.0, 5.0],
                look_at: [0.0, 0.0, 0.0],
                lens_mm: 35.0,
                aspect: "9:16".to_string(),
            },
            frame_range: range,
            fps,
            width: 540,
            height: 960,
            timeout_secs: 60,
            cancellation: CancellationToken::new(),
        };
        // 100k frames at 24fps violates the 300s duration bound.
        let err = adapters
            .render(mk(
                FrameRange::new(0, 100_000).unwrap(),
                Fps::new(24).unwrap(),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.kind, RenderDiagnosticKind::InvalidScene);
        // 8000 at 60fps is within 300s but above MAX_RENDER_FRAMES.
        let err = adapters
            .render(mk(
                FrameRange::new(0, 8_000).unwrap(),
                Fps::new(60).unwrap(),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.kind, RenderDiagnosticKind::InvalidScene);
        assert!(err.message.contains("MAX_RENDER_FRAMES"), "got: {err:?}");
    }

    fn render_request() -> RenderRequest {
        RenderRequest {
            request_key: RequestKey::new("k-frame".to_string()).unwrap(),
            run_id: RunId::new("run-m".to_string()).unwrap(),
            scene: ValidatedScene {
                scene_id: "scene-1".to_string(),
                objects: vec![SceneObject {
                    object_id: "bead".to_string(),
                    asset_ref: None,
                    position: [0.0, 0.0, 0.0],
                    rotation_euler: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                }],
                lighting_anchor: "anchor".to_string(),
                prop_states: vec![("flower".to_string(), "closed".to_string())],
            },
            assets: vec![],
            camera: CameraSpec {
                position: [0.0, 0.0, 5.0],
                look_at: [0.0, 0.0, 0.0],
                lens_mm: 35.0,
                aspect: "9:16".to_string(),
            },
            frame_range: FrameRange::new(0, 4).unwrap(),
            fps: Fps::new(24).unwrap(),
            width: 540,
            height: 960,
            timeout_secs: 60,
            cancellation: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn frame_hash_depends_on_camera_and_prop_state() {
        let adapters = OfflineMediaAdapters::new();
        let base = adapters.render(render_request()).await.unwrap().frames[0]
            .artifact_ref
            .hash
            .clone();
        // Same scene and frame, different camera.
        let mut moved = render_request();
        moved.camera.position = [1.0, 0.0, 5.0];
        let moved_hash = adapters.render(moved).await.unwrap().frames[0]
            .artifact_ref
            .hash
            .clone();
        assert_ne!(base, moved_hash, "camera change must change frame hash");
        // Same scene and frame, different prop state.
        let mut propped = render_request();
        propped.scene.prop_states = vec![("flower".to_string(), "open".to_string())];
        let prop_hash = adapters.render(propped).await.unwrap().frames[0]
            .artifact_ref
            .hash
            .clone();
        assert_ne!(base, prop_hash, "prop change must change frame hash");
        // Same scene and frame, moved object.
        let mut object_moved = render_request();
        object_moved.scene.objects[0].position = [0.5, 0.0, 0.0];
        let object_hash = adapters.render(object_moved).await.unwrap().frames[0]
            .artifact_ref
            .hash
            .clone();
        assert_ne!(base, object_hash, "object change must change frame hash");
        // Identical inputs are deterministic.
        let again = adapters.render(render_request()).await.unwrap().frames[0]
            .artifact_ref
            .hash
            .clone();
        assert_eq!(base, again);
    }

    fn speech_request() -> SpeechRequest {
        SpeechRequest {
            request_key: RequestKey::new("k-speech".to_string()).unwrap(),
            speaker: SpeakerId::new("char:mira@1".to_string()).unwrap(),
            voice_revision: VoiceRevision::new(Revision::new(1)),
            line_id: "line-1".to_string(),
            line_text: "The drop has landed.".to_string(),
            delivery: "soft".to_string(),
            cancellation: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn speech_hash_depends_on_line_text_and_voice_revision() {
        let adapters = OfflineMediaAdapters::new();
        let first = adapters.synthesize_speech(speech_request()).await.unwrap();
        assert!(!first.from_cache, "first synthesis must not be from cache");
        let repeat = adapters.synthesize_speech(speech_request()).await.unwrap();
        assert_eq!(repeat.artifact_ref.hash, first.artifact_ref.hash);
        assert!(repeat.from_cache, "identical repeat must be from cache");

        let mut edited = speech_request();
        edited.line_text = "The drop has landed, softly.".to_string();
        let edited_clip = adapters.synthesize_speech(edited).await.unwrap();
        assert_ne!(edited_clip.artifact_ref.hash, first.artifact_ref.hash);
        assert!(
            !edited_clip.from_cache,
            "changed line_text is a first synthesis of new inputs"
        );

        let mut revoiced = speech_request();
        revoiced.voice_revision = VoiceRevision::new(Revision::new(2));
        let revoiced_clip = adapters.synthesize_speech(revoiced).await.unwrap();
        assert_ne!(revoiced_clip.artifact_ref.hash, first.artifact_ref.hash);
        assert!(
            !revoiced_clip.from_cache,
            "changed voice_revision is a first synthesis of new inputs"
        );
    }

    #[tokio::test]
    async fn speech_cache_is_bounded_and_evicts_oldest() {
        assert_eq!(
            OfflineMediaAdapters::new().speech_cache_capacity(),
            MAX_SPEECH_CACHE_ENTRIES
        );
        let adapters = OfflineMediaAdapters::with_speech_cache_capacity(3);
        for i in 0..5 {
            let mut req = speech_request();
            req.line_text = format!("line {i}");
            let clip = adapters.synthesize_speech(req).await.unwrap();
            assert!(!clip.from_cache);
            assert!(adapters.speech_cache_len() <= 3, "cache grew past cap");
        }
        assert_eq!(adapters.speech_cache_len(), 3);
        // Oldest (line 0) was evicted; newest (line 4) is retained.
        let mut first = speech_request();
        first.line_text = "line 0".to_string();
        assert!(!adapters.synthesize_speech(first).await.unwrap().from_cache);
        let mut last = speech_request();
        last.line_text = "line 4".to_string();
        assert!(adapters.synthesize_speech(last).await.unwrap().from_cache);
        assert_eq!(adapters.speech_cache_len(), 3);
    }

    fn clip_ref(letter: &str) -> ArtifactRef {
        ArtifactRef {
            hash: ContentHash::new(letter.repeat(64)).unwrap(),
            size_bytes: 10,
            media_type: "audio/wav".to_string(),
            producing_stage: StageId::new("offline-sound".to_string()).unwrap(),
        }
    }

    fn mix_request() -> MixRequest {
        MixRequest {
            request_key: RequestKey::new("k-mix".to_string()).unwrap(),
            cues: vec![CuePlacement {
                clip: clip_ref("c"),
                start_frame: 24,
                gain_milli: 800,
            }],
            timeline: FrameRange::new(0, 360).unwrap(),
            fps: Fps::new(24).unwrap(),
            has_speech: true,
            cancellation: CancellationToken::new(),
        }
    }

    fn encode_request() -> EncodeRequest {
        EncodeRequest {
            request_key: RequestKey::new("k-enc".to_string()).unwrap(),
            run_id: RunId::new("run-m".to_string()).unwrap(),
            frames: TimelineFrames {
                frame_range: FrameRange::new(0, 2).unwrap(),
                fps: Fps::new(24).unwrap(),
                frames: vec![clip_ref("a"), clip_ref("b")],
            },
            audio_mix: clip_ref("1"),
            captions: None,
            profile: OutputProfile {
                width: 540,
                height: 960,
                fps: Fps::new(24).unwrap(),
                video_codec: "libx264".to_string(),
                audio_codec: "aac".to_string(),
            },
            timeout_secs: 60,
            cancellation: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn mix_hash_depends_on_all_inputs_under_same_request_key() {
        let adapters = OfflineMediaAdapters::new();
        let base = adapters.mix(mix_request()).await.unwrap().artifact_ref.hash;
        let again = adapters.mix(mix_request()).await.unwrap().artifact_ref.hash;
        assert_eq!(base, again, "identical mix inputs are deterministic");
        let mut gained = mix_request();
        gained.cues[0].gain_milli = 400;
        assert_ne!(
            base,
            adapters.mix(gained).await.unwrap().artifact_ref.hash,
            "gain change must change mix hash"
        );
        let mut placed = mix_request();
        placed.cues[0].start_frame = 48;
        assert_ne!(
            base,
            adapters.mix(placed).await.unwrap().artifact_ref.hash,
            "placement change must change mix hash"
        );
        let mut swapped = mix_request();
        swapped.cues[0].clip = clip_ref("d");
        assert_ne!(
            base,
            adapters.mix(swapped).await.unwrap().artifact_ref.hash,
            "clip change must change mix hash"
        );
    }

    #[tokio::test]
    async fn encode_hash_depends_on_all_inputs_under_same_request_key() {
        let adapters = OfflineMediaAdapters::new();
        let base = adapters
            .encode(encode_request())
            .await
            .unwrap()
            .artifact_ref
            .hash;
        let again = adapters
            .encode(encode_request())
            .await
            .unwrap()
            .artifact_ref
            .hash;
        assert_eq!(base, again, "identical encode inputs are deterministic");
        let mut reframed = encode_request();
        reframed.frames.frames[0] = clip_ref("3");
        assert_ne!(
            base,
            adapters.encode(reframed).await.unwrap().artifact_ref.hash,
            "frame change must change encode hash"
        );
        let mut remixed = encode_request();
        remixed.audio_mix = clip_ref("4");
        assert_ne!(
            base,
            adapters.encode(remixed).await.unwrap().artifact_ref.hash,
            "audio mix change must change encode hash"
        );
        let mut captioned = encode_request();
        captioned.captions = Some(clip_ref("2"));
        assert_ne!(
            base,
            adapters.encode(captioned).await.unwrap().artifact_ref.hash,
            "caption change must change encode hash"
        );
    }
}
