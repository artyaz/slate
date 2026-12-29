//! Laravel Rust Web Studio server (`slate-app serve`).
//!
//! Exposes a full-stack Laravel Rust (0.3.0) web application and REST API for:
//! - Long-form animation & movie project production (Projects -> Movies ->
//!   Acts -> Scenes -> Shots with choreography, facial acting, and prop tracks).
//! - Full Papercraft Character Studio (167-parameter realistic human person
//!   generator with 52 Apple ARKit facial blend shapes, deterministic
//!   randomize/shuffle, and multi-angle turnaround snapshot capture).
//! - Papercraft Object / Prop / Environment Workshop with UV texture map
//!   export (`uv_template.png`, `uv_map.json`, paint brief), OpenAI-compatible
//!   AI image-generator texture painting, and textured map PNG reimport &
//!   live animated `.glb` repacking.
//! - Direct invocation of Slate's in-app AI agents (`slate.character-designer`,
//!   `slate.facial-acting`, `slate.choreographer`, `slate.papercraft-model`,
//!   and Scene Director) over any OpenAI-compatible endpoint.

#![forbid(unsafe_code)]

use crate::config::{Config, DEFAULT_PROVIDER_ENDPOINT, DEFAULT_PROVIDER_MODEL};
use base64::Engine as _;
use laravel::axum::body::Bytes;
use laravel::axum::Json as AxumJson;
use laravel::container::Inject;
use laravel::http::middleware::{LimitBody, Timeout};
use laravel::http::{header, IntoResponse, Json, Response, StatusCode};
use laravel::routing::{Params, Router};
use laravel::time::ToSpan as _;
use laravel::Application;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use slate_agents::{
    AssetGenerationRequest, AssetKind, AvailableAssetSummary, CharacterDesignRequest,
    ChoreographyActorSummary, ChoreographyPropSummary, ChoreographyRequest, FacialActingRequest,
    OpenAiCompatibleConfig, OpenAiCompatibleLlm, PapercraftStudio, SceneCompositionRequest,
    TerrainDesignRequest, TokenPricing, VersionedSkillRegistry,
};
use slate_media::papercraft::decode_png_rgba;
use slate_media::{
    analyze_orthographic_review, build_paint_brief, pack_bytes, paper_bytes, template_bytes,
    ActorChoreography, ActorWaypoint, BeatEasing, CameraBeat, ChoreographyAction,
    ChoreographyScript, FacialActingBeat, FacialPerformanceTrack, HandBinding, InteractionPhase,
    PapercraftCharacterSpec, PapercraftSpec, PoseOffsets, PropInteraction, TerrainSpec, UvMap,
    ARKIT_CHANNELS, CHARACTER_ACTION_NAMES, CHARACTER_FIELDS,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_id(prefix: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{ts:x}-{seq}")
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sanitize_slug(raw: &str) -> Result<String, String> {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if clean.is_empty() || clean.starts_with('.') || clean.contains("..") {
        return Err(format!("invalid identifier: {raw:?}"));
    }
    Ok(clean)
}

// ============================================================================
// Persistent Filmmaking & Studio Data Model
// ============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudioDatabase {
    pub version: u32,
    pub projects: Vec<StudioProject>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudioProject {
    pub id: String,
    pub title: String,
    pub description: String,
    pub style_bible: String,
    pub aspect_ratio: String,
    pub fps: u32,
    pub created_at: u64,
    pub updated_at: u64,
    pub characters: Vec<CharacterRecord>,
    pub objects: Vec<PapercraftObjectRecord>,
    pub movies: Vec<MovieDocument>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CharacterRecord {
    pub id: String,
    pub role: String,
    pub bio: String,
    pub silhouette_summary: String,
    pub spec: PapercraftCharacterSpec,
    // FilmStage extensions are separate from the normalized slider namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hair_style: Option<serde_json::Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wardrobe_specs: Vec<serde_json::Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_basics: Option<bool>,
    #[serde(default)]
    pub snapshots: Vec<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PapercraftObjectRecord {
    pub id: String,
    pub title: String,
    /// `"prop"` or `"environment"` or `"character"`
    pub kind: String,
    pub description: String,
    pub spec_json: String,
    pub uv_islands: Vec<String>,
    pub clip_names: Vec<String>,
    pub has_custom_texture: bool,
    pub texture_revision: u64,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCommentCategory {
    #[default]
    General,
    Camera,
    Motion,
    Acting,
    Lighting,
    Audio,
}

impl ReviewCommentCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Camera => "camera",
            Self::Motion => "motion",
            Self::Acting => "acting",
            Self::Lighting => "lighting",
            Self::Audio => "audio",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Camera => "Camera",
            Self::Motion => "Motion",
            Self::Acting => "Acting",
            Self::Lighting => "Lighting",
            Self::Audio => "Audio",
        }
    }
}

fn default_comment_author() -> String {
    "Director".to_string()
}

/// Review comment anchored to an exact point (or frame span) on the movie
/// timeline. All comments for a movie are displayed together in one unified
/// stream, each carrying its visual timestamp badge and timeline pin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineComment {
    pub id: String,
    /// Exact 0-based frame index across the movie timeline.
    pub frame: u32,
    /// Optional end frame when commenting on a span (`frame..=end_frame`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_frame: Option<u32>,
    /// Timestamp in seconds at the movie's frame rate.
    pub timestamp_sec: f64,
    /// Shot containing `frame`, when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_id: Option<String>,
    #[serde(default = "default_comment_author")]
    pub author: String,
    #[serde(default)]
    pub category: ReviewCommentCategory,
    pub body: String,
    #[serde(default)]
    pub resolved: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MovieDocument {
    pub id: String,
    pub title: String,
    pub logline: String,
    pub aspect_ratio: String,
    pub fps: u32,
    pub acts: Vec<MovieAct>,
    #[serde(default)]
    pub comments: Vec<TimelineComment>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MovieAct {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub scenes: Vec<MovieScene>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MovieScene {
    pub id: String,
    pub title: String,
    pub environment_object_id: Option<String>,
    pub lighting_mood: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrain: Option<TerrainSpec>,
    /// Absolute world elevation, omitted for dry scenes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water_level: Option<f32>,
    pub shots: Vec<MovieShot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShotObjectPlacement {
    pub object_id: String,
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub scale: [f32; 3],
    pub active_clip: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DialogueCue {
    pub id: String,
    pub speaker_character_id: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub text: String,
    pub delivery: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MovieShot {
    pub id: String,
    pub title: String,
    pub duration_frames: u32,
    pub background_hex: String,
    pub notes: String,
    pub cast_character_ids: Vec<String>,
    pub prop_placements: Vec<ShotObjectPlacement>,
    pub choreography: Option<ChoreographyScript>,
    pub facial_tracks: Vec<FacialPerformanceTrack>,
    pub dialogue_cues: Vec<DialogueCue>,
}

/// Runtime OpenAI-compatible configuration (API key stays private in memory
/// and is never returned in JSON responses or debug strings).
#[derive(Clone)]
pub struct RuntimeAiConfig {
    pub run_mode: String,
    pub endpoint: String,
    pub model: String,
    pub designer_model: Option<String>,
    pub critic_model: Option<String>,
    pub scene_model: Option<String>,
    pub character_model: Option<String>,
    pub facial_model: Option<String>,
    pub choreography_model: Option<String>,
    pub image_model: String,
    pub timeout_secs: u64,
    api_key: Option<String>,
    pub gemini_endpoint: String,
    pub gemini_tts_model: String,
    gemini_api_keys: Vec<String>,
}

impl std::fmt::Debug for RuntimeAiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeAiConfig")
            .field("run_mode", &self.run_mode)
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("image_model", &self.image_model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("gemini_account_count", &self.gemini_api_keys.len())
            .finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedAiConfig {
    endpoint: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    designer_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    critic_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    character_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    facial_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choreography_model: Option<String>,
    image_model: String,
    timeout_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gemini_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gemini_tts_model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gemini_api_keys: Vec<String>,
}

/// Public update payload for updating AI provider endpoint, model, API key,
/// and per-subagent model overrides (shared by REST API and native GPUI app).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateAiConfigBody {
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub clear_api_key: Option<bool>,
    pub designer_model: Option<String>,
    pub critic_model: Option<String>,
    pub scene_model: Option<String>,
    pub character_model: Option<String>,
    pub facial_model: Option<String>,
    pub choreography_model: Option<String>,
    pub image_model: Option<String>,
    pub timeout_secs: Option<u64>,
    pub gemini_endpoint: Option<String>,
    pub gemini_tts_model: Option<String>,
    pub gemini_api_keys: Option<Vec<String>>,
    pub clear_gemini_api_keys: Option<bool>,
}

impl RuntimeAiConfig {
    pub fn has_api_key(&self) -> bool {
        self.api_key.is_some()
    }

    /// Pass the configured provider API key via environment variable to an
    /// in-repo production subprocess without logging or exposing it over HTTP.
    pub fn api_key_for_child_env(&self) -> Option<&str> {
        self.api_key.as_deref()
    }

    /// Access configured Google AI Studio / OmniRoute Gemini API keys (never logged or returned in JSON).
    pub fn gemini_api_keys(&self) -> &[String] {
        &self.gemini_api_keys
    }

    pub fn has_gemini_keys(&self) -> bool {
        !self.gemini_api_keys.is_empty()
    }

    pub fn gemini_key_count(&self) -> usize {
        self.gemini_api_keys.len()
    }

    pub fn from_config(cfg: &Config) -> Self {
        Self {
            run_mode: cfg.run_mode.as_str().to_string(),
            endpoint: cfg.provider_endpoint.clone(),
            model: cfg.provider_model.clone(),
            designer_model: cfg.designer_model.clone(),
            critic_model: cfg.critic_model.clone(),
            scene_model: cfg.scene_model.clone(),
            character_model: cfg.character_model.clone(),
            facial_model: cfg.facial_model.clone(),
            choreography_model: cfg.choreography_model.clone(),
            image_model: cfg
                .image_model
                .clone()
                .unwrap_or_else(|| "gpt-image-1".to_string()),
            timeout_secs: cfg.provider_timeout_secs,
            api_key: cfg.provider_api_key().map(ToString::to_string),
            gemini_endpoint: std::env::var("SLATE_GEMINI_ENDPOINT")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| slate_agents::DEFAULT_GEMINI_BASE_URL.to_string()),
            gemini_tts_model: std::env::var("SLATE_GEMINI_TTS_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| slate_agents::DEFAULT_GEMINI_TTS_MODEL.to_string()),
            gemini_api_keys: std::env::var("GEMINI_API_KEYS")
                .or_else(|_| std::env::var("GEMINI_API_KEY"))
                .ok()
                .map(|raw| {
                    raw.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn is_loopback(&self) -> bool {
        let Some(rest) = self.endpoint.strip_prefix("http://") else {
            return false;
        };
        let authority = rest.split('/').next().unwrap_or("");
        let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
        host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]"
    }

    pub fn is_ready_for_live_calls(&self) -> bool {
        self.is_loopback() || self.api_key.is_some()
    }

    fn build_llm(&self, model_override: Option<&str>) -> Result<Arc<OpenAiCompatibleLlm>, String> {
        if !self.is_ready_for_live_calls() {
            return Err(
                "No OpenAI-compatible API key configured for remote endpoint. Open Settings in the \
                 Web Studio UI (or set SLATE_PROVIDER_ENDPOINT / SLATE_PROVIDER_API_KEY) to connect \
                 OpenAI, OpenRouter, or a local Ollama/vLLM endpoint."
                    .to_string(),
            );
        }
        let model = model_override
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&self.model);
        let mut cfg = OpenAiCompatibleConfig::new(&self.endpoint, model)
            .with_timeout(Duration::from_secs(self.timeout_secs.clamp(5, 900)))
            .with_pricing(TokenPricing::free_offline());
        if let Some(key) = &self.api_key {
            cfg = cfg.with_api_key(key);
        }
        if self.endpoint.contains("commandcode.ai") {
            static SESSION_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            let sid = SESSION_ID.get_or_init(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                format!("slate-studio-{}-{nanos:x}", std::process::id())
            });
            cfg = cfg.with_header("CommandCode-Session-Id", sid.as_str());
        }
        OpenAiCompatibleLlm::new(cfg)
            .map(Arc::new)
            .map_err(|e| format!("OpenAI-compatible endpoint config error: {e}"))
    }

    pub fn build_studio(&self) -> Result<PapercraftStudio, String> {
        let builder_llm = self.build_llm(None)?;
        let designer_llm = match self.designer_model.as_deref() {
            Some(m) if !m.trim().is_empty() => self.build_llm(Some(m))?,
            _ => builder_llm.clone(),
        };
        let critic_llm = match self.critic_model.as_deref() {
            Some(m) if !m.trim().is_empty() => self.build_llm(Some(m))?,
            _ => builder_llm.clone(),
        };
        let scene_llm = match self.scene_model.as_deref() {
            Some(m) if !m.trim().is_empty() => self.build_llm(Some(m))?,
            _ => builder_llm.clone(),
        };
        let character_designer_llm = match self.character_model.as_deref() {
            Some(m) if !m.trim().is_empty() => self.build_llm(Some(m))?,
            _ => builder_llm.clone(),
        };
        let facial_acting_llm = match self.facial_model.as_deref() {
            Some(m) if !m.trim().is_empty() => self.build_llm(Some(m))?,
            _ => builder_llm.clone(),
        };
        let choreography_llm = match self.choreography_model.as_deref() {
            Some(m) if !m.trim().is_empty() => self.build_llm(Some(m))?,
            _ => builder_llm.clone(),
        };
        Ok(PapercraftStudio {
            designer_llm,
            builder_llm,
            critic_llm,
            scene_llm,
            character_designer_llm,
            facial_acting_llm,
            choreography_llm,
        })
    }
}

/// Shared service injected into every Laravel Rust route handler via `Inject<StudioState>`.
#[derive(Clone)]
pub struct StudioState {
    pub storage_dir: PathBuf,
    pub repo_root: PathBuf,
    pub db: Arc<RwLock<StudioDatabase>>,
    pub ai: Arc<RwLock<RuntimeAiConfig>>,
}

impl StudioState {
    pub fn open(
        storage_dir: PathBuf,
        repo_root: PathBuf,
        ai: RuntimeAiConfig,
    ) -> Result<Self, String> {
        let studio_root = storage_dir.join("studio");
        fs::create_dir_all(&studio_root).map_err(|e| {
            format!(
                "cannot create studio storage {}: {e}",
                studio_root.display()
            )
        })?;
        let db_path = studio_root.join("projects.json");
        let db = if db_path.exists() {
            let raw = fs::read_to_string(&db_path)
                .map_err(|e| format!("cannot read {}: {e}", db_path.display()))?;
            serde_json::from_str::<StudioDatabase>(&raw)
                .map_err(|e| format!("corrupt studio database {}: {e}", db_path.display()))?
        } else {
            let seeded = seed_starter_database(&studio_root, &repo_root)?;
            let serialized = serde_json::to_string_pretty(&seeded)
                .map_err(|e| format!("serialize studio db failed: {e}"))?;
            fs::write(&db_path, serialized).map_err(|e| format!("write studio db failed: {e}"))?;
            seeded
        };
        let ai_path = studio_root.join("ai_config.json");
        let mut effective_ai = ai;
        if ai_path.exists() {
            if let Ok(raw) = fs::read_to_string(&ai_path) {
                if let Ok(saved) = serde_json::from_str::<PersistedAiConfig>(&raw) {
                    if std::env::var_os("SLATE_PROVIDER_ENDPOINT").is_none()
                        && !saved.endpoint.trim().is_empty()
                    {
                        effective_ai.endpoint = saved.endpoint;
                    }
                    if std::env::var_os("SLATE_PROVIDER_MODEL").is_none()
                        && !saved.model.trim().is_empty()
                    {
                        effective_ai.model = saved.model;
                    }
                    if std::env::var_os("SLATE_PROVIDER_API_KEY").is_none()
                        && effective_ai.api_key.is_none()
                    {
                        effective_ai.api_key = saved.api_key;
                    }
                    if effective_ai.designer_model.is_none() {
                        effective_ai.designer_model = saved.designer_model;
                    }
                    if effective_ai.critic_model.is_none() {
                        effective_ai.critic_model = saved.critic_model;
                    }
                    if effective_ai.scene_model.is_none() {
                        effective_ai.scene_model = saved.scene_model;
                    }
                    if effective_ai.character_model.is_none() {
                        effective_ai.character_model = saved.character_model;
                    }
                    if effective_ai.facial_model.is_none() {
                        effective_ai.facial_model = saved.facial_model;
                    }
                    if effective_ai.choreography_model.is_none() {
                        effective_ai.choreography_model = saved.choreography_model;
                    }
                    if std::env::var_os("SLATE_IMAGE_MODEL").is_none()
                        && !saved.image_model.trim().is_empty()
                    {
                        effective_ai.image_model = saved.image_model;
                    }
                    if saved.timeout_secs > 0 {
                        effective_ai.timeout_secs = saved.timeout_secs.clamp(5, 900);
                    }
                    if let Some(ep) = saved.gemini_endpoint {
                        if !ep.trim().is_empty() {
                            effective_ai.gemini_endpoint = ep;
                        }
                    }
                    if let Some(tm) = saved.gemini_tts_model {
                        if !tm.trim().is_empty() {
                            effective_ai.gemini_tts_model = tm;
                        }
                    }
                    if effective_ai.gemini_api_keys.is_empty() && !saved.gemini_api_keys.is_empty()
                    {
                        effective_ai.gemini_api_keys = saved.gemini_api_keys;
                    }
                    effective_ai.run_mode = if effective_ai.is_ready_for_live_calls() {
                        "live-capped".to_string()
                    } else {
                        "offline".to_string()
                    };
                }
            }
        }
        Ok(Self {
            storage_dir,
            repo_root,
            db: Arc::new(RwLock::new(db)),
            ai: Arc::new(RwLock::new(effective_ai)),
        })
    }

    pub fn studio_dir(&self) -> PathBuf {
        self.storage_dir.join("studio")
    }

    pub fn object_dir(&self, project_id: &str, obj_id: &str) -> PathBuf {
        self.studio_dir()
            .join("objects")
            .join(project_id)
            .join(obj_id)
    }

    pub fn snapshot_dir(&self, project_id: &str, char_id: &str) -> PathBuf {
        self.studio_dir()
            .join("snapshots")
            .join(project_id)
            .join(char_id)
    }

    pub fn persist_db(&self) -> Result<(), String> {
        let db_path = self.studio_dir().join("projects.json");
        // Multiple completed asset jobs can persist concurrently. Serialize through
        // the rename so no two snapshots share the same temporary file.
        let guard = self
            .db
            .write()
            .map_err(|_| "db lock poisoned".to_string())?;
        let bytes = serde_json::to_vec_pretty(&*guard)
            .map_err(|e| format!("serialize studio db failed: {e}"))?;
        let tmp = db_path.with_extension("json.tmp");
        fs::write(&tmp, bytes).map_err(|e| format!("write temp db failed: {e}"))?;
        fs::rename(&tmp, &db_path).map_err(|e| format!("rename temp db failed: {e}"))?;
        Ok(())
    }

    pub fn persist_ai_config(&self, cfg: &RuntimeAiConfig) -> Result<(), String> {
        let path = self.studio_dir().join("ai_config.json");
        let saved = PersistedAiConfig {
            endpoint: cfg.endpoint.clone(),
            model: cfg.model.clone(),
            designer_model: cfg.designer_model.clone(),
            critic_model: cfg.critic_model.clone(),
            scene_model: cfg.scene_model.clone(),
            character_model: cfg.character_model.clone(),
            facial_model: cfg.facial_model.clone(),
            choreography_model: cfg.choreography_model.clone(),
            image_model: cfg.image_model.clone(),
            timeout_secs: cfg.timeout_secs,
            api_key: cfg.api_key.clone(),
            gemini_endpoint: Some(cfg.gemini_endpoint.clone()),
            gemini_tts_model: Some(cfg.gemini_tts_model.clone()),
            gemini_api_keys: cfg.gemini_api_keys.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&saved)
            .map_err(|e| format!("serialize ai config failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, &bytes).map_err(|e| format!("write temp ai config failed: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &path).map_err(|e| format!("rename temp ai config failed: {e}"))?;
        Ok(())
    }

    /// Apply and persist an AI endpoint / model / subagent override update.
    pub fn apply_ai_config(&self, body: UpdateAiConfigBody) -> Result<RuntimeAiConfig, String> {
        let candidate = {
            let mut ai = self
                .ai
                .write()
                .map_err(|_| "ai config lock poisoned".to_string())?;
            let mut candidate = ai.clone();
            if let Some(ep) = body.endpoint {
                let trimmed = ep.trim().trim_end_matches('/').to_string();
                if !trimmed.is_empty() {
                    candidate.endpoint = trimmed;
                }
            }
            if let Some(m) = body.model {
                let trimmed = m.trim().to_string();
                if !trimmed.is_empty() {
                    candidate.model = trimmed;
                }
            }
            if body.clear_api_key.unwrap_or(false) {
                candidate.api_key = None;
            } else if let Some(key) = body.api_key {
                let trimmed = key.trim().to_string();
                if !trimmed.is_empty() {
                    candidate.api_key = Some(trimmed);
                }
            }
            let clean_opt = |opt: Option<String>, cur: Option<String>| -> Option<String> {
                match opt {
                    None => cur,
                    Some(s) if s.trim().is_empty() => None,
                    Some(s) => Some(s.trim().to_string()),
                }
            };
            candidate.designer_model = clean_opt(body.designer_model, candidate.designer_model);
            candidate.critic_model = clean_opt(body.critic_model, candidate.critic_model);
            candidate.scene_model = clean_opt(body.scene_model, candidate.scene_model);
            candidate.character_model = clean_opt(body.character_model, candidate.character_model);
            candidate.facial_model = clean_opt(body.facial_model, candidate.facial_model);
            candidate.choreography_model =
                clean_opt(body.choreography_model, candidate.choreography_model);
            if let Some(im) = body.image_model {
                let t = im.trim().to_string();
                if !t.is_empty() {
                    candidate.image_model = t;
                }
            }
            if let Some(secs) = body.timeout_secs {
                candidate.timeout_secs = secs.clamp(5, 900);
            }
            if let Some(ep) = body.gemini_endpoint {
                let t = ep.trim().trim_end_matches('/').to_string();
                if !t.is_empty() {
                    candidate.gemini_endpoint = t;
                }
            }
            if let Some(tm) = body.gemini_tts_model {
                let t = tm.trim().to_string();
                if !t.is_empty() {
                    candidate.gemini_tts_model = t;
                }
            }
            if body.clear_gemini_api_keys.unwrap_or(false) {
                candidate.gemini_api_keys.clear();
            } else if let Some(keys) = body.gemini_api_keys {
                let clean: Vec<String> = keys
                    .into_iter()
                    .map(|k| k.trim().to_string())
                    .filter(|k| !k.is_empty())
                    .collect();
                if !clean.is_empty() {
                    candidate.gemini_api_keys = clean;
                }
            }
            let probe = OpenAiCompatibleConfig::new(&candidate.endpoint, &candidate.model)
                .with_timeout(Duration::from_secs(candidate.timeout_secs));
            probe.validate().map_err(|e| e.to_string())?;
            candidate.run_mode = if candidate.is_ready_for_live_calls() {
                "live-capped".to_string()
            } else {
                "offline".to_string()
            };
            *ai = candidate.clone();
            candidate
        };
        let _ = self.persist_ai_config(&candidate);
        Ok(candidate)
    }

    pub fn build_object_artifacts(
        &self,
        project_id: &str,
        obj_id: &str,
        spec_json: &str,
        custom_texture_png: Option<&[u8]>,
    ) -> Result<(Vec<String>, Vec<String>, bool), String> {
        let dir = self.object_dir(project_id, obj_id);
        materialize_object_artifacts(&dir, spec_json, custom_texture_png)
    }

    pub fn list_movie_comments(
        &self,
        project_id: &str,
        movie_id: &str,
    ) -> Result<Vec<TimelineComment>, String> {
        let db = self.db.read().map_err(|_| "db lock poisoned".to_string())?;
        let project = db
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| "project not found".to_string())?;
        let movie = project
            .movies
            .iter()
            .find(|m| m.id == movie_id)
            .ok_or_else(|| "movie not found".to_string())?;
        let mut items = movie.comments.clone();
        items.sort_by_key(|c| (c.frame, c.created_at));
        Ok(items)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_movie_comment(
        &self,
        project_id: &str,
        movie_id: &str,
        frame: u32,
        end_frame: Option<u32>,
        author: Option<String>,
        category: ReviewCommentCategory,
        body: String,
    ) -> Result<TimelineComment, String> {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return Err("comment body must not be empty".to_string());
        }
        let now = now_epoch_secs();
        let created = {
            let mut db = self
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            let project = db
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            let movie = project
                .movies
                .iter_mut()
                .find(|m| m.id == movie_id)
                .ok_or_else(|| "movie not found".to_string())?;
            let fps = movie.fps.max(1);
            let shot_id = resolve_shot_at_frame(movie, frame);
            let comment = TimelineComment {
                id: next_id("cmt"),
                frame,
                end_frame: end_frame.filter(|&e| e > frame),
                timestamp_sec: f64::from(frame) / f64::from(fps),
                shot_id,
                author: author
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .unwrap_or_else(default_comment_author),
                category,
                body: trimmed.to_string(),
                resolved: false,
                created_at: now,
                updated_at: now,
            };
            movie.comments.push(comment.clone());
            movie.comments.sort_by_key(|c| (c.frame, c.created_at));
            movie.updated_at = now;
            project.updated_at = now;
            comment
        };
        self.persist_db()?;
        Ok(created)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_movie_comment(
        &self,
        project_id: &str,
        movie_id: &str,
        comment_id: &str,
        body: Option<String>,
        resolved: Option<bool>,
        category: Option<ReviewCommentCategory>,
        frame: Option<u32>,
        end_frame: Option<Option<u32>>,
    ) -> Result<TimelineComment, String> {
        let now = now_epoch_secs();
        let updated = {
            let mut db = self
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            let project = db
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            let movie = project
                .movies
                .iter_mut()
                .find(|m| m.id == movie_id)
                .ok_or_else(|| "movie not found".to_string())?;
            let fps = movie.fps.max(1);
            let resolved_shot = frame.and_then(|f| resolve_shot_at_frame(movie, f));
            let comment = movie
                .comments
                .iter_mut()
                .find(|c| c.id == comment_id)
                .ok_or_else(|| "comment not found".to_string())?;
            if let Some(text) = body {
                let t = text.trim();
                if t.is_empty() {
                    return Err("comment body must not be empty".to_string());
                }
                comment.body = t.to_string();
            }
            if let Some(r) = resolved {
                comment.resolved = r;
            }
            if let Some(cat) = category {
                comment.category = cat;
            }
            if let Some(f) = frame {
                comment.frame = f;
                comment.timestamp_sec = f64::from(f) / f64::from(fps);
                comment.shot_id = resolved_shot;
            }
            if let Some(ef) = end_frame {
                comment.end_frame = ef.filter(|&e| e > comment.frame);
            }
            comment.updated_at = now;
            let clone = comment.clone();
            movie.comments.sort_by_key(|c| (c.frame, c.created_at));
            movie.updated_at = now;
            project.updated_at = now;
            clone
        };
        self.persist_db()?;
        Ok(updated)
    }

    pub fn delete_movie_comment(
        &self,
        project_id: &str,
        movie_id: &str,
        comment_id: &str,
    ) -> Result<(), String> {
        let now = now_epoch_secs();
        {
            let mut db = self
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            let project = db
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            let movie = project
                .movies
                .iter_mut()
                .find(|m| m.id == movie_id)
                .ok_or_else(|| "movie not found".to_string())?;
            let before = movie.comments.len();
            movie.comments.retain(|c| c.id != comment_id);
            if movie.comments.len() == before {
                return Err("comment not found".to_string());
            }
            movie.updated_at = now;
            project.updated_at = now;
        }
        self.persist_db()?;
        Ok(())
    }
}

fn resolve_shot_at_frame(movie: &MovieDocument, frame: u32) -> Option<String> {
    let mut cursor = 0u32;
    for act in &movie.acts {
        for scene in &act.scenes {
            for shot in &scene.shots {
                let end = cursor.saturating_add(shot.duration_frames);
                if frame >= cursor && frame < end {
                    return Some(shot.id.clone());
                }
                cursor = end;
            }
        }
    }
    None
}

fn materialize_object_artifacts(
    dir: &Path,
    spec_json: &str,
    custom_texture_png: Option<&[u8]>,
) -> Result<(Vec<String>, Vec<String>, bool), String> {
    let spec: PapercraftSpec = serde_json::from_str(spec_json)
        .map_err(|e| format!("invalid Papercraft spec JSON: {e}"))?;
    spec.validate_standalone()
        .map_err(|e| format!("Papercraft validation error: {e}"))?;

    let raw_bytes = spec_json.as_bytes();
    let (template_png, uv_map_bytes) =
        template_bytes(raw_bytes).map_err(|e| format!("UV template generation failed: {e}"))?;
    let paper_png = paper_bytes(raw_bytes).map_err(|e| format!("paper proof failed: {e}"))?;
    let uv_map: UvMap =
        serde_json::from_slice(&uv_map_bytes).map_err(|e| format!("uv map decode failed: {e}"))?;
    let paint_brief = build_paint_brief(&spec, &uv_map, false);

    let (active_tex, has_custom) = if let Some(tex) = custom_texture_png {
        decode_png_rgba(tex).map_err(|e| format!("invalid custom PNG texture: {e}"))?;
        (tex.to_vec(), true)
    } else {
        (paper_png.clone(), false)
    };

    let glb = pack_bytes(raw_bytes, &uv_map_bytes, &active_tex)
        .map_err(|e| format!("GLB packing failed: {e}"))?;

    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    fs::write(dir.join("spec.json"), raw_bytes).map_err(|e| e.to_string())?;
    fs::write(dir.join("uv_template.png"), &template_png).map_err(|e| e.to_string())?;
    fs::write(dir.join("paper_proof.png"), &paper_png).map_err(|e| e.to_string())?;
    fs::write(dir.join("texture.png"), &active_tex).map_err(|e| e.to_string())?;
    fs::write(dir.join("uv_map.json"), &uv_map_bytes).map_err(|e| e.to_string())?;
    fs::write(dir.join("paint_brief.txt"), paint_brief).map_err(|e| e.to_string())?;
    fs::write(dir.join("model.glb"), &glb).map_err(|e| e.to_string())?;

    let uv_islands: Vec<String> = uv_map.keys().cloned().collect();
    let mut clip_names: Vec<String> = spec.clips.iter().map(|c| c.name.clone()).collect();
    if clip_names.is_empty() {
        clip_names.push("Sway_Idle".to_string());
    }
    Ok((uv_islands, clip_names, has_custom))
}

// ============================================================================
// Starter Demo Project Seeding
// ============================================================================

fn starter_lantern_spec_json() -> &'static str {
    r##"{
  "title": "Brass Paper Lantern",
  "style": "Folded matte paper & warm brass cardstock",
  "design": {
    "kind": "object",
    "silhouette": "Hexagonal tapered paper lantern with arched wire handle and warm glowing panels",
    "pose": "Rested upright on flat base at y=0, handle arched overhead",
    "focal": "Glowing amber paper lantern body framed by brass ribs"
  },
  "palette": {
    "BASE": {"color": "#3a3242", "paint": "Dark hammered bronze cardstock base"},
    "GLASS": {"color": "#ffd98a", "paint": "Warm glowing cream-amber rice paper panels with subtle crease lines"},
    "CAP": {"color": "#c99242", "paint": "Brushed antique brass folded roof cap"},
    "HANDLE": {"color": "#946834", "paint": "Matte antique brass curved carrying bail"}
  },
  "parts": [
    {"name": "Lantern_Base", "parent": null, "shape": "cylinder", "size": [0.16, 0.06, 0.14], "pivot": [0, 0, 0], "rotation": [0, 0, 0], "uv_island": "BASE", "role": "base", "paint": "Heavy bronze base"},
    {"name": "Lantern_Body", "parent": "Lantern_Base", "shape": "loft", "size": [0.28, 0.34, 0.28], "pivot": [0, 0.06, 0], "rotation": [0, 0, 0], "uv_island": "GLASS", "role": "torso", "paint": "Warm glowing paper panes", "profile": [[0.0, 0.78, 0.78, 0, 0], [0.55, 1.0, 1.0, 0, 0], [1.0, 0.84, 0.84, 0, 0]]},
    {"name": "Lantern_Cap", "parent": "Lantern_Body", "shape": "cylinder", "size": [0.19, 0.11, 0.05], "pivot": [0, 0.34, 0], "rotation": [0, 0, 0], "uv_island": "CAP", "role": "hat", "paint": "Stepped brass canopy"},
    {"name": "Lantern_Bail", "parent": "Lantern_Cap", "shape": "capsule", "size": [0.035, 0.18, 0.035], "pivot": [0, 0.10, 0], "rotation": [0, 0, 0], "uv_island": "HANDLE", "role": "detail", "paint": "Curved top bail handle"}
  ],
  "clips": [
    {
      "name": "Lantern_Sway",
      "duration": 2.4,
      "loop": true,
      "tracks": [
        {"part": "Lantern_Body", "path": "rotation", "keys": [[0.0, 0, 0, 0], [0.6, 0, 0, 5], [1.8, 0, 0, -5], [2.4, 0, 0, 0]]},
        {"part": "Lantern_Bail", "path": "rotation", "keys": [[0.0, 0, 0, 0], [1.2, 6, 0, 0], [2.4, 0, 0, 0]]}
      ]
    }
  ]
}"##
}

fn starter_workbench_spec_json() -> &'static str {
    r##"{
  "title": "Greenhouse Potting Bench",
  "style": "Folded kraft-board timber and sage greenhouse paper",
  "design": {
    "kind": "environment",
    "silhouette": "Sturdy wooden potting bench with lower supply shelf and arched rear lattice",
    "pose": "Square on ground plane y=0",
    "focal": "Warm timber tabletop with rear arch frame"
  },
  "palette": {
    "WOOD": {"color": "#b78355", "paint": "Warm cedar kraft paper with wood grain lines"},
    "TRIM": {"color": "#5f7d65", "paint": "Sage painted greenhouse frame trim"},
    "SLATE": {"color": "#515a66", "paint": "Matte slate-grey tabletop mat"}
  },
  "parts": [
    {"name": "Bench_Root", "parent": null, "shape": "box", "size": [2.2, 0.08, 0.95], "pivot": [0, 0.86, 0], "rotation": [0, 0, 0], "uv_island": "WOOD", "role": "base", "paint": "Cedar potting tabletop"},
    {"name": "Top_Mat", "parent": "Bench_Root", "shape": "box", "size": [1.96, 0.02, 0.78], "pivot": [0, 0.08, 0], "rotation": [0, 0, 0], "uv_island": "SLATE", "role": "detail", "paint": "Dark slate work surface"},
    {"name": "Leg_FL", "parent": "Bench_Root", "shape": "box", "size": [0.12, 0.86, 0.12], "pivot": [-0.95, 0, 0.36], "rotation": [0, 0, 0], "anchor": 1.0, "uv_island": "TRIM", "role": "leg", "paint": "Sage corner leg"},
    {"name": "Leg_FR", "parent": "Bench_Root", "shape": "box", "size": [0.12, 0.86, 0.12], "pivot": [0.95, 0, 0.36], "rotation": [0, 0, 0], "anchor": 1.0, "uv_island": "TRIM", "role": "leg", "paint": "Sage corner leg"},
    {"name": "Leg_BL", "parent": "Bench_Root", "shape": "box", "size": [0.12, 0.86, 0.12], "pivot": [-0.95, 0, -0.36], "rotation": [0, 0, 0], "anchor": 1.0, "uv_island": "TRIM", "role": "leg", "paint": "Sage corner leg"},
    {"name": "Leg_BR", "parent": "Bench_Root", "shape": "box", "size": [0.12, 0.86, 0.12], "pivot": [0.95, 0, -0.36], "rotation": [0, 0, 0], "anchor": 1.0, "uv_island": "TRIM", "role": "leg", "paint": "Sage corner leg"},
    {"name": "Lower_Shelf", "parent": "Bench_Root", "shape": "box", "size": [1.95, 0.06, 0.74], "pivot": [0, -0.58, 0], "rotation": [0, 0, 0], "uv_island": "WOOD", "role": "detail", "paint": "Lower cedar shelf"},
    {"name": "Back_Arch", "parent": "Bench_Root", "shape": "box", "size": [2.1, 1.35, 0.07], "pivot": [0, 0.08, -0.44], "rotation": [0, 0, 0], "uv_island": "TRIM", "role": "detail", "paint": "Greenhouse sage rear panel"}
  ],
  "clips": []
}"##
}

fn load_example_character(
    repo_root: &Path,
    file: &str,
    fallback_seed: f64,
) -> PapercraftCharacterSpec {
    let path = repo_root.join("viewer/papercraft/examples").join(file);
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<PapercraftCharacterSpec>(&s).ok())
        .and_then(|c| c.normalize().ok())
        .unwrap_or_else(|| PapercraftCharacterSpec::randomize(fallback_seed))
}

fn seed_starter_database(studio_root: &Path, repo_root: &Path) -> Result<StudioDatabase, String> {
    let now = now_epoch_secs();
    let project_id = "proj-greenhouse".to_string();

    let kai = load_example_character(repo_root, "Kai-study.json", 11.0);
    let milo = load_example_character(repo_root, "Milo-v4.json", 22.0);
    let poppy = load_example_character(repo_root, "Poppy.json", 33.0);

    let characters = vec![
        CharacterRecord {
            id: "char-kai".to_string(),
            role: "Lead".to_string(),
            bio: "Inventive young botanist with auburn curtain hair, denim polka-dot hoodie, and gold skirt.".to_string(),
            silhouette_summary: kai.physical_summary(),
            spec: kai,
            hair_style: None,
            wardrobe_specs: vec![],
            companion_basics: None,
            snapshots: vec![],
            updated_at: now,
        },
        CharacterRecord {
            id: "char-milo".to_string(),
            role: "Co-Lead".to_string(),
            bio: "Warm-hearted greenhouse keeper wearing a SUN CLUB golden sweatshirt and rolled navy trousers.".to_string(),
            silhouette_summary: milo.physical_summary(),
            spec: milo,
            hair_style: None,
            wardrobe_specs: vec![],
            companion_basics: None,
            snapshots: vec![],
            updated_at: now,
        },
        CharacterRecord {
            id: "char-poppy".to_string(),
            role: "Supporting".to_string(),
            bio: "Energetic botanical courier who brings rare paper seedlings across the valley.".to_string(),
            silhouette_summary: poppy.physical_summary(),
            spec: poppy,
            hair_style: None,
            wardrobe_specs: vec![],
            companion_basics: None,
            snapshots: vec![],
            updated_at: now,
        },
    ];

    let plant_spec =
        fs::read_to_string(repo_root.join("skills/papercraft-model/examples/plant_spec.json"))
            .unwrap_or_else(|_| starter_lantern_spec_json().to_string());

    let obj_defs = [
        (
            "obj-lantern",
            "Brass Paper Lantern",
            "prop",
            "Handheld folded-paper brass lantern designed for actor pickup & carry interactions.",
            starter_lantern_spec_json().to_string(),
        ),
        (
            "obj-plant",
            "Blooming Paper Plant",
            "prop",
            "Animated potted paper flower with Sway_Idle and Bloom_Open clips.",
            plant_spec,
        ),
        (
            "obj-workbench",
            "Greenhouse Potting Bench",
            "environment",
            "Folded cedar and sage greenhouse potting bench forming the main workshop set.",
            starter_workbench_spec_json().to_string(),
        ),
    ];

    let mut objects = Vec::new();
    for (id, title, kind, desc, spec_json) in obj_defs {
        let dir = studio_root.join("objects").join(&project_id).join(id);
        let (uv_islands, clip_names, has_custom) =
            materialize_object_artifacts(&dir, &spec_json, None)?;
        objects.push(PapercraftObjectRecord {
            id: id.to_string(),
            title: title.to_string(),
            kind: kind.to_string(),
            description: desc.to_string(),
            spec_json,
            uv_islands,
            clip_names,
            has_custom_texture: has_custom,
            texture_revision: 1,
            updated_at: now,
        });
    }

    let mut expr_curious = BTreeMap::new();
    expr_curious.insert("browInnerUp".to_string(), 0.35);
    expr_curious.insert("browOuterUpRight".to_string(), 0.45);
    expr_curious.insert("eyeLookOutLeft".to_string(), 0.35);
    expr_curious.insert("eyeLookInRight".to_string(), 0.35);

    let mut expr_delight = BTreeMap::new();
    expr_delight.insert("jawOpen".to_string(), 0.28);
    expr_delight.insert("mouthSmileLeft".to_string(), 0.88);
    expr_delight.insert("mouthSmileRight".to_string(), 0.78);
    expr_delight.insert("cheekSquintLeft".to_string(), 0.52);
    expr_delight.insert("cheekSquintRight".to_string(), 0.48);
    expr_delight.insert("browOuterUpLeft".to_string(), 0.42);
    expr_delight.insert("browOuterUpRight".to_string(), 0.42);

    let mut expr_wink = BTreeMap::new();
    expr_wink.insert("jawOpen".to_string(), 0.22);
    expr_wink.insert("eyeBlinkLeft".to_string(), 1.0);
    expr_wink.insert("mouthSmileLeft".to_string(), 0.92);
    expr_wink.insert("mouthDimpleLeft".to_string(), 0.55);
    expr_wink.insert("browOuterUpRight".to_string(), 0.82);

    let starter_facial = FacialPerformanceTrack {
        character_id: "char-kai".to_string(),
        shot_id: "shot-01".to_string(),
        fps: 24,
        duration_frames: 144,
        acting_arc: "Kai spots the brass lantern on the potting bench, lights up with discovery, and gives Milo a playful wink.".to_string(),
        beats: vec![
            FacialActingBeat {
                frame: 0,
                label: "quiet_notice".to_string(),
                emotion: "curious".to_string(),
                expression: expr_curious,
                head_stretch: 0.0,
                gaze_note: "eyes dart toward the lantern before head turns".to_string(),
                easing: BeatEasing::EaseInOut,
                speech_cue: None,
            },
            FacialActingBeat {
                frame: 64,
                label: "warm_discovery".to_string(),
                emotion: "delighted".to_string(),
                expression: expr_delight,
                head_stretch: 0.04,
                gaze_note: "looks down at lifted lantern with wide warm smile".to_string(),
                easing: BeatEasing::EaseInOut,
                speech_cue: Some("Found it!".to_string()),
            },
            FacialActingBeat {
                frame: 112,
                label: "playful_wink".to_string(),
                emotion: "playful".to_string(),
                expression: expr_wink,
                head_stretch: 0.02,
                gaze_note: "glances at Milo and winks left eye".to_string(),
                easing: BeatEasing::EaseInOut,
                speech_cue: None,
            },
        ],
    };

    let starter_choreo = ChoreographyScript {
        shot_id: "shot-01".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: 144,
        staging_summary: "Kai walks from stage-left to the greenhouse potting bench, reaches for the Brass Paper Lantern with her right hand, lifts it into warm light, and turns toward Milo.".to_string(),
        actors: vec![
            ActorChoreography {
                stops: vec![],
                actor_id: "char-kai".to_string(),
                role_note: "lead picking up the brass lantern".to_string(),
                waypoints: vec![
                    ActorWaypoint {
                        frame: 0,
                        position: [-1.5, 0.0, 0.6],
                        facing_deg: 68.0,
                        action: ChoreographyAction::Walk,
                        energy: 0.6,
                        speed: 1.0,
                        pose_offsets: PoseOffsets::default(),
                        note: "walks briskly toward potting bench".to_string(),
                    },
                    ActorWaypoint {
                        frame: 48,
                        position: [-0.35, 0.0, 0.52],
                        facing_deg: 22.0,
                        action: ChoreographyAction::Curious,
                        energy: 0.5,
                        speed: 0.9,
                        pose_offsets: PoseOffsets {
                            torso_lean_deg: 8.0,
                            right_arm_raise: 0.72,
                            right_elbow_bend: 0.45,
                            right_hand_grip: 0.85,
                            ..PoseOffsets::default()
                        },
                        note: "reaches out and grasps brass lantern handle".to_string(),
                    },
                    ActorWaypoint {
                        frame: 96,
                        position: [0.15, 0.0, 0.72],
                        facing_deg: -18.0,
                        action: ChoreographyAction::Idle,
                        energy: 0.55,
                        speed: 1.0,
                        pose_offsets: PoseOffsets {
                            right_arm_raise: 0.95,
                            right_elbow_bend: 0.65,
                            right_hand_grip: 0.9,
                            ..PoseOffsets::default()
                        },
                        note: "lifts glowing lantern to chest height".to_string(),
                    },
                    ActorWaypoint {
                        frame: 144,
                        position: [0.22, 0.0, 0.75],
                        facing_deg: -26.0,
                        action: ChoreographyAction::Wink,
                        energy: 0.5,
                        speed: 1.0,
                        pose_offsets: PoseOffsets {
                            right_arm_raise: 0.88,
                            right_elbow_bend: 0.62,
                            right_hand_grip: 0.9,
                            ..PoseOffsets::default()
                        },
                        note: "holds lantern proudly and winks at Milo".to_string(),
                    },
                ],
            },
            ActorChoreography {
                stops: vec![],
                actor_id: "char-milo".to_string(),
                role_note: "watching beside the blooming plant".to_string(),
                waypoints: vec![
                    ActorWaypoint {
                        frame: 0,
                        position: [1.65, 0.0, 0.45],
                        facing_deg: -58.0,
                        action: ChoreographyAction::Idle,
                        energy: 0.45,
                        speed: 1.0,
                        pose_offsets: PoseOffsets::default(),
                        note: "waits near the blooming flower".to_string(),
                    },
                    ActorWaypoint {
                        frame: 96,
                        position: [1.55, 0.0, 0.58],
                        facing_deg: -50.0,
                        action: ChoreographyAction::Wave,
                        energy: 0.6,
                        speed: 1.0,
                        pose_offsets: PoseOffsets::default(),
                        note: "reacts happily as Kai lifts the lantern".to_string(),
                    },
                ],
            },
        ],
        prop_interactions: vec![
            PropInteraction {
                interaction_id: "pi-reach".to_string(),
                actor_id: "char-kai".to_string(),
                prop_id: "obj-lantern".to_string(),
                hand: HandBinding::RightHand,
                phase: InteractionPhase::Reach,
                start_frame: 36,
                end_frame: 48,
                attach_offset: [0.0, -0.22, 0.08],
                attach_rotation_deg: [0.0, 0.0, 0.0],
                world_target_position: Some([-0.25, 0.96, -0.1]),
                world_target_rotation_deg: None,
                note: "right hand approaches lantern handle".to_string(),
            },
            PropInteraction {
                interaction_id: "pi-grasp-carry".to_string(),
                actor_id: "char-kai".to_string(),
                prop_id: "obj-lantern".to_string(),
                hand: HandBinding::RightHand,
                phase: InteractionPhase::Carry,
                start_frame: 48,
                end_frame: 144,
                attach_offset: [0.0, -0.32, 0.12],
                attach_rotation_deg: [0.0, 0.0, 0.0],
                world_target_position: None,
                world_target_rotation_deg: None,
                note: "Kai carries the glowing brass lantern in her right hand".to_string(),
            },
        ],
        prop_tracks: vec![],
        camera_cues: vec![
            CameraBeat {
                support: None,
                subject_ids: vec![],
                intensity: None,
                frame: 0,
                position: [0.0, 2.6, 10.8],
                target: [0.0, 1.85, 0.0],
                lens_mm: 35.0,
                shot_size: "wide".to_string(),
                note: "establishing greenhouse workshop two-shot".to_string(),
            },
            CameraBeat {
                support: None,
                subject_ids: vec![],
                intensity: None,
                frame: 72,
                position: [-0.2, 2.35, 8.8],
                target: [0.1, 1.85, 0.3],
                lens_mm: 40.0,
                shot_size: "medium".to_string(),
                note: "pushes in on Kai lifting the lantern".to_string(),
            },
        ],
    };

    let movie = MovieDocument {
        id: "movie-moonlit-greenhouse".to_string(),
        title: "Moonlit Paper Greenhouse".to_string(),
        logline: "Two young botanists assemble a glowing paper lantern to wake a dormant midnight flower inside their folded-paper greenhouse.".to_string(),
        aspect_ratio: "16:9".to_string(),
        fps: 24,
        acts: vec![MovieAct {
            id: "act-1".to_string(),
            title: "Act I — Awakening the Lantern".to_string(),
            summary: "Establishing the greenhouse workshop, discovering the brass lantern, and triggering the midnight bloom.".to_string(),
            scenes: vec![MovieScene {
                id: "scene-1".to_string(),
                title: "Scene 1 — The Potting Bench".to_string(),
                environment_object_id: Some("obj-workbench".to_string()),
                lighting_mood: "Warm sunset amber rim with cool moonlight fill".to_string(),
                terrain: None,
                water_level: None,
                shots: vec![
                    MovieShot {
                        id: "shot-01".to_string(),
                        title: "Shot 1 — Kai Picks Up the Brass Lantern".to_string(),
                        duration_frames: 144,
                        background_hex: "#f6efe4".to_string(),
                        notes: "6-second opening blocking & lantern pickup beat with synchronized 52-channel facial acting.".to_string(),
                        cast_character_ids: vec!["char-kai".to_string(), "char-milo".to_string()],
                        prop_placements: vec![
                            ShotObjectPlacement {
                                object_id: "obj-workbench".to_string(),
                                position: [0.0, 0.0, -0.85],
                                rotation_deg: [0.0, 0.0, 0.0],
                                scale: [1.35, 1.15, 1.2],
                                active_clip: None,
                            },
                            ShotObjectPlacement {
                                object_id: "obj-lantern".to_string(),
                                position: [-0.25, 1.08, -0.35],
                                rotation_deg: [0.0, 15.0, 0.0],
                                scale: [1.1, 1.1, 1.1],
                                active_clip: Some("Lantern_Sway".to_string()),
                            },
                            ShotObjectPlacement {
                                object_id: "obj-plant".to_string(),
                                position: [0.72, 1.08, -0.52],
                                rotation_deg: [0.0, -18.0, 0.0],
                                scale: [0.45, 0.45, 0.45],
                                active_clip: Some("Bloom_Open".to_string()),
                            },
                        ],
                        choreography: Some(starter_choreo),
                        facial_tracks: vec![starter_facial],
                        dialogue_cues: vec![DialogueCue {
                            id: "dlg-1".to_string(),
                            speaker_character_id: "char-kai".to_string(),
                            start_frame: 58,
                            end_frame: 84,
                            text: "Found it! Ready to wake the flower?".to_string(),
                            delivery: "warm, excited whisper".to_string(),
                        }],
                    },
                    MovieShot {
                        id: "shot-02".to_string(),
                        title: "Shot 2 — The Midnight Bloom".to_string(),
                        duration_frames: 168,
                        background_hex: "#e7edf6".to_string(),
                        notes: "7-second payoff shot: Kai holds the lantern close while the paper flower opens.".to_string(),
                        cast_character_ids: vec!["char-kai".to_string(), "char-milo".to_string()],
                        prop_placements: vec![
                            ShotObjectPlacement {
                                object_id: "obj-workbench".to_string(),
                                position: [0.0, 0.0, -0.85],
                                rotation_deg: [0.0, 0.0, 0.0],
                                scale: [1.35, 1.15, 1.2],
                                active_clip: None,
                            },
                            ShotObjectPlacement {
                                object_id: "obj-plant".to_string(),
                                position: [0.35, 1.08, -0.45],
                                rotation_deg: [0.0, 0.0, 0.0],
                                scale: [0.55, 0.55, 0.55],
                                active_clip: Some("Bloom_Open".to_string()),
                            },
                        ],
                        choreography: None,
                        facial_tracks: vec![],
                        dialogue_cues: vec![],
                    },
                ],
            }],
        }],
        comments: vec![
            TimelineComment {
                id: "cmt-seed-1".to_string(),
                frame: 24,
                end_frame: Some(46),
                timestamp_sec: 1.0,
                shot_id: Some("shot-01".to_string()),
                author: "Director".to_string(),
                category: ReviewCommentCategory::Camera,
                body: "Tighten the dolly arc slightly so the brass lantern catches the amber rim light before Kai reaches the potting bench.".to_string(),
                resolved: false,
                created_at: now,
                updated_at: now,
            },
            TimelineComment {
                id: "cmt-seed-2".to_string(),
                frame: 68,
                end_frame: None,
                timestamp_sec: 68.0 / 24.0,
                shot_id: Some("shot-01".to_string()),
                author: "Animation Lead".to_string(),
                category: ReviewCommentCategory::Acting,
                body: "Hold the brow lift 4 frames longer on \"Ready to wake the flower?\" so the eye gaze reads clearly.".to_string(),
                resolved: false,
                created_at: now + 1,
                updated_at: now + 1,
            },
            TimelineComment {
                id: "cmt-seed-3".to_string(),
                frame: 186,
                end_frame: Some(220),
                timestamp_sec: 186.0 / 24.0,
                shot_id: Some("shot-02".to_string()),
                author: "Sound".to_string(),
                category: ReviewCommentCategory::Audio,
                body: "Bring up the paper-rustle ambience swell right as the midnight petals begin to unfurl.".to_string(),
                resolved: false,
                created_at: now + 2,
                updated_at: now + 2,
            },
        ],
        updated_at: now,
    };

    Ok(StudioDatabase {
        version: 1,
        projects: vec![StudioProject {
            id: project_id,
            title: "The Paper Greenhouse".to_string(),
            description: "Starter long-form Papercraft filmmaking project with realistic Character Studio humans, folded-paper props, UV texture workflow, choreography, and 52-channel ARKit facial acting.".to_string(),
            style_bible: "Tactile pastel craft paper sets paired with soft-sheen Character Studio actors, warm key light, and readable silhouettes.".to_string(),
            aspect_ratio: "16:9".to_string(),
            fps: 24,
            created_at: now,
            updated_at: now,
            characters,
            objects,
            movies: vec![movie],
        }],
    })
}

// ============================================================================
// HTTP Helpers
// ============================================================================

fn json_err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn binary_response(
    bytes: Vec<u8>,
    content_type: &'static str,
    cache_control: &'static str,
) -> Response {
    let mut resp = laravel::axum::response::Response::new(laravel::axum::body::Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    if let Ok(ct) = header::HeaderValue::from_str(content_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cc) = header::HeaderValue::from_str(cache_control) {
        resp.headers_mut().insert(header::CACHE_CONTROL, cc);
    }
    Response::from_http(resp)
}

fn content_type_for_path(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "glb" => "model/gltf-binary",
        "wasm" => "application/wasm",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let trimmed = rel.trim_start_matches('/');
    let mut out = root.to_path_buf();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

fn serve_static_file(root: &Path, rel: &str) -> Response {
    let Some(mut full) = safe_join(root, rel) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid file path");
    };
    if full.is_dir() {
        full = full.join("index.html");
    }
    match fs::read(&full) {
        Ok(bytes) => binary_response(bytes, content_type_for_path(&full), "no-cache"),
        Err(_) => json_err(StatusCode::NOT_FOUND, format!("asset not found: {rel}")),
    }
}

// ============================================================================
// Laravel Rust Route Handlers — Health, AI Config & Skills
// ============================================================================

async fn api_health(state: Inject<StudioState>) -> Response {
    let ai = state.ai.read().ok();
    let skills_count = VersionedSkillRegistry::from_builtin_dir(&state.repo_root.join("skills"))
        .map(|r| r.builtin_skill_ids().len())
        .unwrap_or(0);
    let projects_count = state.db.read().map(|d| d.projects.len()).unwrap_or(0);
    Json(json!({
        "status": "ok",
        "framework": "laravel-rust 0.3.0",
        "engine": "slate-papercraft-studio",
        "skills_count": skills_count,
        "projects_count": projects_count,
        "character_parameters": CHARACTER_FIELDS.len(),
        "arkit_channels": ARKIT_CHANNELS.len(),
        "actions": CHARACTER_ACTION_NAMES,
        "ai_ready": ai.as_ref().is_some_and(|a| a.is_ready_for_live_calls()),
        "ai_endpoint": ai.as_ref().map(|a| a.endpoint.as_str()).unwrap_or(DEFAULT_PROVIDER_ENDPOINT),
        "ai_model": ai.as_ref().map(|a| a.model.as_str()).unwrap_or(DEFAULT_PROVIDER_MODEL)
    }))
    .into_response()
}

async fn api_ai_config_get(state: Inject<StudioState>) -> Response {
    let Ok(ai) = state.ai.read() else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "ai config lock poisoned");
    };
    Json(json!({
        "run_mode": ai.run_mode,
        "endpoint": ai.endpoint,
        "model": ai.model,
        "designer_model": ai.designer_model,
        "critic_model": ai.critic_model,
        "scene_model": ai.scene_model,
        "character_model": ai.character_model,
        "facial_model": ai.facial_model,
        "choreography_model": ai.choreography_model,
        "image_model": ai.image_model,
        "timeout_secs": ai.timeout_secs,
        "has_api_key": ai.api_key.is_some(),
        "is_loopback": ai.is_loopback(),
        "ready": ai.is_ready_for_live_calls()
    }))
    .into_response()
}

async fn api_ai_config_put(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<UpdateAiConfigBody>,
) -> Response {
    match state.apply_ai_config(body) {
        Ok(candidate) => Json(json!({
            "saved": true,
            "run_mode": candidate.run_mode,
            "endpoint": candidate.endpoint,
            "model": candidate.model,
            "image_model": candidate.image_model,
            "has_api_key": candidate.api_key.is_some(),
            "ready": candidate.is_ready_for_live_calls()
        }))
        .into_response(),
        Err(e) => json_err(StatusCode::UNPROCESSABLE_ENTITY, e),
    }
}

async fn api_skills_list(state: Inject<StudioState>) -> Response {
    let skills_dir = state.repo_root.join("skills");
    let registry = match VersionedSkillRegistry::from_builtin_dir(&skills_dir) {
        Ok(r) => r,
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")),
    };
    let proj = slate_domain::ProjectId::new("proj-studio".to_string()).expect("valid id");
    let mut ids = registry.builtin_skill_ids();
    ids.sort();
    let mut items = Vec::new();
    for id in ids {
        if let Ok(pkg) = registry.resolve_active(&proj, &id) {
            items.push(json!({
                "id": pkg.pinned_ref.skill_id,
                "version": pkg.pinned_ref.version,
                "contract": pkg.contract,
                "content_hash": pkg.pinned_ref.content_hash.as_str(),
                "requires": pkg.requires_capabilities,
                "instructions": pkg.instructions,
                "examples_count": pkg.examples.len(),
                "evaluations_count": pkg.evaluations.len()
            }));
        }
    }
    Json(json!({ "skills": items })).into_response()
}

// ============================================================================
// Laravel Rust Route Handlers — Projects & Long-Form Movies
// ============================================================================

async fn api_projects_list(state: Inject<StudioState>) -> Response {
    let Ok(db) = state.db.read() else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
    };
    let summaries: Vec<Value> = db
        .projects
        .iter()
        .map(|p| {
            let total_shots: usize = p
                .movies
                .iter()
                .flat_map(|m| &m.acts)
                .flat_map(|a| &a.scenes)
                .map(|s| s.shots.len())
                .sum();
            let total_frames: u32 = p
                .movies
                .iter()
                .flat_map(|m| &m.acts)
                .flat_map(|a| &a.scenes)
                .flat_map(|s| &s.shots)
                .map(|sh| sh.duration_frames)
                .sum();
            json!({
                "id": p.id,
                "title": p.title,
                "description": p.description,
                "aspect_ratio": p.aspect_ratio,
                "fps": p.fps,
                "characters_count": p.characters.len(),
                "objects_count": p.objects.len(),
                "movies_count": p.movies.len(),
                "shots_count": total_shots,
                "total_duration_sec": f64::from(total_frames) / f64::from(p.fps.max(1)),
                "updated_at": p.updated_at
            })
        })
        .collect();
    Json(json!({ "projects": summaries })).into_response()
}

#[derive(Deserialize)]
struct CreateProjectBody {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    style_bible: String,
    #[serde(default = "default_aspect")]
    aspect_ratio: String,
    #[serde(default = "default_fps")]
    fps: u32,
}

fn default_aspect() -> String {
    "16:9".to_string()
}

fn default_fps() -> u32 {
    24
}

async fn api_projects_create(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<CreateProjectBody>,
) -> Response {
    let title = body.title.trim();
    if title.is_empty() {
        return json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "project title is required",
        );
    }
    let now = now_epoch_secs();
    let project = StudioProject {
        id: next_id("proj"),
        title: title.to_string(),
        description: body.description,
        style_bible: if body.style_bible.trim().is_empty() {
            "Tactile folded-paper sets paired with expressive Character Studio humans.".to_string()
        } else {
            body.style_bible
        },
        aspect_ratio: body.aspect_ratio.clone(),
        fps: body.fps.clamp(12, 60),
        created_at: now,
        updated_at: now,
        characters: vec![CharacterRecord {
            id: next_id("char"),
            role: "Lead".to_string(),
            bio: "Starter lead character".to_string(),
            silhouette_summary: PapercraftCharacterSpec::default().physical_summary(),
            spec: PapercraftCharacterSpec::default(),
            hair_style: None,
            wardrobe_specs: vec![],
            companion_basics: None,
            snapshots: vec![],
            updated_at: now,
        }],
        objects: vec![],
        movies: vec![MovieDocument {
            id: next_id("movie"),
            title: format!("{title} — Feature Cut"),
            logline: "Act I sequence ready for blocking, facial acting, and multi-shot playback."
                .to_string(),
            aspect_ratio: body.aspect_ratio,
            fps: body.fps.clamp(12, 60),
            acts: vec![MovieAct {
                id: next_id("act"),
                title: "Act I".to_string(),
                summary: "Opening sequence".to_string(),
                scenes: vec![MovieScene {
                    id: next_id("scene"),
                    title: "Scene 1".to_string(),
                    environment_object_id: None,
                    lighting_mood: "Warm daylight studio".to_string(),
                    terrain: None,
                    water_level: None,
                    shots: vec![MovieShot {
                        id: next_id("shot"),
                        title: "Shot 1 — Opening".to_string(),
                        duration_frames: 120,
                        background_hex: "#f5efe6".to_string(),
                        notes: "5-second opening shot".to_string(),
                        cast_character_ids: vec![],
                        prop_placements: vec![],
                        choreography: None,
                        facial_tracks: vec![],
                        dialogue_cues: vec![],
                    }],
                }],
            }],
            comments: vec![],
            updated_at: now,
        }],
    };
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        db.projects.push(project.clone());
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    (StatusCode::CREATED, Json(json!({ "project": project }))).into_response()
}

async fn api_project_show(
    state: Inject<StudioState>,
    Params(project_id): Params<String>,
) -> Response {
    let Ok(db) = state.db.read() else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
    };
    match db.projects.iter().find(|p| p.id == project_id) {
        Some(project) => Json(json!({ "project": project })).into_response(),
        None => json_err(StatusCode::NOT_FOUND, "project not found"),
    }
}

#[derive(Deserialize)]
struct CreateMovieBody {
    title: String,
    #[serde(default)]
    logline: String,
    #[serde(default = "default_aspect")]
    aspect_ratio: String,
    #[serde(default = "default_fps")]
    fps: u32,
}

async fn api_movies_create(
    state: Inject<StudioState>,
    Params(project_id): Params<String>,
    AxumJson(body): AxumJson<CreateMovieBody>,
) -> Response {
    if body.title.trim().is_empty() {
        return json_err(StatusCode::UNPROCESSABLE_ENTITY, "movie title is required");
    }
    let now = now_epoch_secs();
    let movie = MovieDocument {
        id: next_id("movie"),
        title: body.title.trim().to_string(),
        logline: body.logline,
        aspect_ratio: body.aspect_ratio,
        fps: body.fps.clamp(12, 60),
        acts: vec![MovieAct {
            id: next_id("act"),
            title: "Act I — Setup".to_string(),
            summary: "Opening act".to_string(),
            scenes: vec![MovieScene {
                id: next_id("scene"),
                title: "Scene 1".to_string(),
                environment_object_id: None,
                lighting_mood: "Natural studio key".to_string(),
                terrain: None,
                water_level: None,
                shots: vec![MovieShot {
                    id: next_id("shot"),
                    title: "Shot 1 — Establishing".to_string(),
                    duration_frames: 144,
                    background_hex: "#f4ede2".to_string(),
                    notes: String::new(),
                    cast_character_ids: vec![],
                    prop_placements: vec![],
                    choreography: None,
                    facial_tracks: vec![],
                    dialogue_cues: vec![],
                }],
            }],
        }],
        comments: vec![],
        updated_at: now,
    };
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        project.movies.push(movie.clone());
        project.updated_at = now;
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    (StatusCode::CREATED, Json(json!({ "movie": movie }))).into_response()
}

async fn api_movies_update(
    state: Inject<StudioState>,
    Params((project_id, movie_id)): Params<(String, String)>,
    AxumJson(mut movie): AxumJson<MovieDocument>,
) -> Response {
    // Validate embedded choreography and facial tracks so timelines stay physically consistent.
    for act in &movie.acts {
        for scene in &act.scenes {
            for shot in &scene.shots {
                if let Some(choreo) = &shot.choreography {
                    if let Err(e) = choreo.validate() {
                        return json_err(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            format!("shot '{}' choreography invalid: {e}", shot.id),
                        );
                    }
                }
                for ft in &shot.facial_tracks {
                    if let Err(e) = ft.validate() {
                        return json_err(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            format!("shot '{}' facial track invalid: {e}", shot.id),
                        );
                    }
                }
            }
        }
    }
    let now = now_epoch_secs();
    movie.id = movie_id.clone();
    movie.updated_at = now;
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        if let Some(slot) = project.movies.iter_mut().find(|m| m.id == movie_id) {
            *slot = movie.clone();
        } else {
            project.movies.push(movie.clone());
        }
        project.updated_at = now;
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "movie": movie })).into_response()
}

// ============================================================================
// Laravel Rust Route Handlers — Person Generator (Characters & Turnarounds)
// ============================================================================

#[derive(Deserialize)]
struct RandomizeCharacterBody {
    seed: Option<f64>,
}

async fn api_character_randomize(AxumJson(body): AxumJson<RandomizeCharacterBody>) -> Response {
    let seed = body.seed.unwrap_or_else(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(17);
        f64::from(nanos % 100_000) + 1.0
    });
    let spec = PapercraftCharacterSpec::randomize(seed);
    Json(json!({
        "seed": seed,
        "summary": spec.physical_summary(),
        "character": spec
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ShuffleCharacterBody {
    character: PapercraftCharacterSpec,
    section: Option<String>,
    seed: Option<f64>,
}

async fn api_character_shuffle(AxumJson(body): AxumJson<ShuffleCharacterBody>) -> Response {
    let seed = body.seed.unwrap_or_else(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(47);
        f64::from(nanos % 100_000) + 1.0
    });
    match body
        .character
        .shuffle_section(body.section.as_deref(), seed)
    {
        Ok(spec) => Json(json!({
            "seed": seed,
            "summary": spec.physical_summary(),
            "character": spec
        }))
        .into_response(),
        Err(e) => json_err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()),
    }
}

#[derive(Deserialize)]
struct UpsertCharacterBody {
    #[serde(default)]
    role: String,
    #[serde(default)]
    bio: String,
    spec: PapercraftCharacterSpec,
    hair_style: Option<serde_json::Map<String, Value>>,
    wardrobe_specs: Option<Vec<serde_json::Map<String, Value>>>,
    companion_basics: Option<bool>,
}

async fn api_characters_create(
    state: Inject<StudioState>,
    Params(project_id): Params<String>,
    AxumJson(body): AxumJson<UpsertCharacterBody>,
) -> Response {
    let spec = match body.spec.normalize() {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()),
    };
    let now = now_epoch_secs();
    let record = CharacterRecord {
        id: next_id("char"),
        role: if body.role.trim().is_empty() {
            "Supporting".to_string()
        } else {
            body.role.trim().to_string()
        },
        bio: body.bio,
        silhouette_summary: spec.physical_summary(),
        spec,
        hair_style: body.hair_style,
        wardrobe_specs: body.wardrobe_specs.unwrap_or_default(),
        companion_basics: body.companion_basics,
        snapshots: vec![],
        updated_at: now,
    };
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        project.characters.push(record.clone());
        project.updated_at = now;
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    (StatusCode::CREATED, Json(json!({ "character": record }))).into_response()
}

async fn api_characters_update(
    state: Inject<StudioState>,
    Params((project_id, char_id)): Params<(String, String)>,
    AxumJson(body): AxumJson<UpsertCharacterBody>,
) -> Response {
    let spec = match body.spec.normalize() {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()),
    };
    let now = now_epoch_secs();
    let updated = {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let Some(rec) = project.characters.iter_mut().find(|c| c.id == char_id) else {
            return json_err(StatusCode::NOT_FOUND, "character not found");
        };
        if !body.role.trim().is_empty() {
            rec.role = body.role.trim().to_string();
        }
        if !body.bio.is_empty() {
            rec.bio = body.bio;
        }
        rec.silhouette_summary = spec.physical_summary();
        rec.spec = spec;
        if let Some(hair) = body.hair_style {
            rec.hair_style = (!hair.is_empty()).then_some(hair);
        }
        if let Some(wardrobe) = body.wardrobe_specs {
            rec.wardrobe_specs = wardrobe;
        }
        if body.companion_basics.is_some() {
            rec.companion_basics = body.companion_basics;
        }
        rec.updated_at = now;
        project.updated_at = now;
        rec.clone()
    };
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "character": updated })).into_response()
}

async fn api_characters_delete(
    state: Inject<StudioState>,
    Params((project_id, char_id)): Params<(String, String)>,
) -> Response {
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let before = project.characters.len();
        project.characters.retain(|c| c.id != char_id);
        if project.characters.len() == before {
            return json_err(StatusCode::NOT_FOUND, "character not found");
        }
        project.updated_at = now_epoch_secs();
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "deleted": true })).into_response()
}

#[derive(Deserialize)]
struct SaveSnapshotBody {
    angle: String,
    png_base64: String,
}

async fn api_character_snapshot_save(
    state: Inject<StudioState>,
    Params((project_id, char_id)): Params<(String, String)>,
    AxumJson(body): AxumJson<SaveSnapshotBody>,
) -> Response {
    let Ok(proj_slug) = sanitize_slug(&project_id) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid project_id");
    };
    let Ok(char_slug) = sanitize_slug(&char_id) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid char_id");
    };
    let Ok(angle_slug) = sanitize_slug(&body.angle) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid angle name");
    };
    let raw_b64 = body
        .png_base64
        .split_once("base64,")
        .map_or(body.png_base64.as_str(), |(_, b)| b);
    let png_bytes = match base64::engine::general_purpose::STANDARD.decode(raw_b64.trim()) {
        Ok(b) => b,
        Err(e) => return json_err(StatusCode::UNPROCESSABLE_ENTITY, format!("bad base64: {e}")),
    };
    if let Err(e) = decode_png_rgba(&png_bytes) {
        return json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("invalid PNG: {e}"),
        );
    }
    let dir = state.snapshot_dir(&proj_slug, &char_slug);
    if let Err(e) = fs::create_dir_all(&dir) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let filename = if angle_slug.ends_with(".png") {
        angle_slug
    } else {
        format!("{angle_slug}.png")
    };
    let full = dir.join(&filename);
    if let Err(e) = fs::write(&full, &png_bytes) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let url = format!("/api/projects/{proj_slug}/characters/{char_slug}/snapshots/{filename}");
    if let Ok(mut db) = state.db.write() {
        if let Some(p) = db.projects.iter_mut().find(|p| p.id == project_id) {
            if let Some(c) = p.characters.iter_mut().find(|c| c.id == char_id) {
                if !c.snapshots.contains(&url) {
                    c.snapshots.push(url.clone());
                }
            }
        }
    }
    let _ = state.persist_db();
    Json(json!({
        "saved": true,
        "url": url,
        "path": full.display().to_string(),
        "bytes": png_bytes.len()
    }))
    .into_response()
}

async fn api_character_snapshot_get(
    state: Inject<StudioState>,
    Params((project_id, char_id, filename)): Params<(String, String, String)>,
) -> Response {
    let (Ok(p), Ok(c), Ok(f)) = (
        sanitize_slug(&project_id),
        sanitize_slug(&char_id),
        sanitize_slug(&filename),
    ) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid snapshot path");
    };
    let full = state.snapshot_dir(&p, &c).join(f);
    match fs::read(&full) {
        Ok(bytes) => binary_response(bytes, "image/png", "no-cache"),
        Err(_) => json_err(StatusCode::NOT_FOUND, "snapshot not found"),
    }
}

// ============================================================================
// Laravel Rust Route Handlers — Papercraft Objects & UV Texture Map Workflow
// ============================================================================

#[derive(Deserialize)]
struct CreateObjectBody {
    title: Option<String>,
    #[serde(default = "default_prop_kind")]
    kind: String,
    #[serde(default)]
    description: String,
    spec_json: String,
}

fn default_prop_kind() -> String {
    "prop".to_string()
}

async fn api_objects_create(
    state: Inject<StudioState>,
    Params(project_id): Params<String>,
    AxumJson(body): AxumJson<CreateObjectBody>,
) -> Response {
    let Ok(proj_slug) = sanitize_slug(&project_id) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid project_id");
    };
    let parsed_spec: PapercraftSpec = match serde_json::from_str(&body.spec_json) {
        Ok(s) => s,
        Err(e) => {
            return json_err(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("invalid JSON: {e}"),
            )
        }
    };
    let obj_id = next_id("obj");
    let (uv_islands, clip_names, has_custom) =
        match state.build_object_artifacts(&proj_slug, &obj_id, &body.spec_json, None) {
            Ok(res) => res,
            Err(e) => return json_err(StatusCode::UNPROCESSABLE_ENTITY, e),
        };
    let now = now_epoch_secs();
    let title = body
        .title
        .filter(|t| !t.trim().is_empty())
        .or_else(|| {
            if parsed_spec.title.trim().is_empty() {
                None
            } else {
                Some(parsed_spec.title.clone())
            }
        })
        .unwrap_or_else(|| "Untitled Papercraft Object".to_string());

    let record = PapercraftObjectRecord {
        id: obj_id,
        title,
        kind: body.kind,
        description: body.description,
        spec_json: body.spec_json,
        uv_islands,
        clip_names,
        has_custom_texture: has_custom,
        texture_revision: 1,
        updated_at: now,
    };
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        project.objects.push(record.clone());
        project.updated_at = now;
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    (StatusCode::CREATED, Json(json!({ "object": record }))).into_response()
}

async fn api_objects_update(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
    AxumJson(body): AxumJson<CreateObjectBody>,
) -> Response {
    let (Ok(proj_slug), Ok(obj_slug)) = (sanitize_slug(&project_id), sanitize_slug(&obj_id)) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid id");
    };
    let custom_tex_path = state
        .object_dir(&proj_slug, &obj_slug)
        .join("custom_texture.png");
    let existing_custom = fs::read(&custom_tex_path).ok();
    let (uv_islands, clip_names, has_custom) = match state.build_object_artifacts(
        &proj_slug,
        &obj_slug,
        &body.spec_json,
        existing_custom.as_deref(),
    ) {
        Ok(res) => res,
        Err(e) => return json_err(StatusCode::UNPROCESSABLE_ENTITY, e),
    };
    let now = now_epoch_secs();
    let updated = {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let Some(rec) = project.objects.iter_mut().find(|o| o.id == obj_id) else {
            return json_err(StatusCode::NOT_FOUND, "object not found");
        };
        if let Some(t) = body.title.filter(|t| !t.trim().is_empty()) {
            rec.title = t;
        }
        rec.kind = body.kind;
        rec.description = body.description;
        rec.spec_json = body.spec_json;
        rec.uv_islands = uv_islands;
        rec.clip_names = clip_names;
        rec.has_custom_texture = has_custom;
        rec.texture_revision += 1;
        rec.updated_at = now;
        project.updated_at = now;
        rec.clone()
    };
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "object": updated })).into_response()
}

async fn api_objects_delete(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(project) = db.projects.iter_mut().find(|p| p.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let before = project.objects.len();
        project.objects.retain(|o| o.id != obj_id);
        if project.objects.len() == before {
            return json_err(StatusCode::NOT_FOUND, "object not found");
        }
        project.updated_at = now_epoch_secs();
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "deleted": true })).into_response()
}

async fn api_object_artifact(
    state: Inject<StudioState>,
    project_id: String,
    obj_id: String,
    file: &'static str,
    mime: &'static str,
) -> Response {
    let (Ok(p), Ok(o)) = (sanitize_slug(&project_id), sanitize_slug(&obj_id)) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid id");
    };
    let full = state.object_dir(&p, &o).join(file);
    match fs::read(&full) {
        Ok(bytes) => binary_response(bytes, mime, "no-cache"),
        Err(_) => json_err(StatusCode::NOT_FOUND, format!("artifact {file} not found")),
    }
}

async fn api_object_uv_template(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    api_object_artifact(state, project_id, obj_id, "uv_template.png", "image/png").await
}

async fn api_object_paper_proof(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    api_object_artifact(state, project_id, obj_id, "paper_proof.png", "image/png").await
}

async fn api_object_texture_get(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    api_object_artifact(state, project_id, obj_id, "texture.png", "image/png").await
}

async fn api_object_uv_map(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    api_object_artifact(
        state,
        project_id,
        obj_id,
        "uv_map.json",
        "application/json; charset=utf-8",
    )
    .await
}

async fn api_object_model_glb(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    api_object_artifact(state, project_id, obj_id, "model.glb", "model/gltf-binary").await
}

async fn api_object_paint_brief(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    let (Ok(p), Ok(o)) = (sanitize_slug(&project_id), sanitize_slug(&obj_id)) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid id");
    };
    let dir = state.object_dir(&p, &o);
    let brief = match fs::read_to_string(dir.join("paint_brief.txt")) {
        Ok(b) => b,
        Err(_) => return json_err(StatusCode::NOT_FOUND, "paint brief not found"),
    };
    let uv_map: Value = fs::read_to_string(dir.join("uv_map.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    Json(json!({ "brief": brief, "uv_map": uv_map })).into_response()
}

/// Reimport a painted / textured UV map PNG (raw PNG bytes OR JSON
/// `{"png_base64": "data:image/png;base64,..."}`), validate it, apply it to the
/// 3D object, and immediately repack the animated `.glb`.
async fn api_object_texture_reimport(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
    body: Bytes,
) -> Response {
    let (Ok(p), Ok(o)) = (sanitize_slug(&project_id), sanitize_slug(&obj_id)) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid id");
    };
    let png_bytes = if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        body.to_vec()
    } else if let Ok(v) = serde_json::from_slice::<Value>(&body) {
        let Some(raw_b64) = v["png_base64"].as_str() else {
            return json_err(
                StatusCode::UNPROCESSABLE_ENTITY,
                "expected raw PNG bytes or JSON { png_base64 }",
            );
        };
        let b64 = raw_b64.split_once("base64,").map_or(raw_b64, |(_, b)| b);
        match base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
            Ok(bytes) => bytes,
            Err(e) => {
                return json_err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("invalid base64 PNG: {e}"),
                );
            }
        }
    } else {
        return json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "body must be a valid PNG image or JSON { png_base64 }",
        );
    };

    let decoded = match decode_png_rgba(&png_bytes) {
        Ok(img) => img,
        Err(e) => {
            return json_err(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("texture PNG decode failed: {e}"),
            );
        }
    };

    let spec_json = {
        let Ok(db) = state.db.read() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(proj) = db.projects.iter().find(|pr| pr.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let Some(obj) = proj.objects.iter().find(|ob| ob.id == obj_id) else {
            return json_err(StatusCode::NOT_FOUND, "object not found");
        };
        obj.spec_json.clone()
    };

    if let Err(e) = state.build_object_artifacts(&p, &o, &spec_json, Some(&png_bytes)) {
        return json_err(StatusCode::UNPROCESSABLE_ENTITY, e);
    }
    let _ = fs::write(
        state.object_dir(&p, &o).join("custom_texture.png"),
        &png_bytes,
    );

    let updated = {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(proj) = db.projects.iter_mut().find(|pr| pr.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let Some(obj) = proj.objects.iter_mut().find(|ob| ob.id == obj_id) else {
            return json_err(StatusCode::NOT_FOUND, "object not found");
        };
        obj.has_custom_texture = true;
        obj.texture_revision += 1;
        obj.updated_at = now_epoch_secs();
        proj.updated_at = obj.updated_at;
        obj.clone()
    };
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({
        "applied": true,
        "width": decoded.width,
        "height": decoded.height,
        "object": updated,
        "model_glb_url": format!("/api/projects/{p}/objects/{o}/model.glb?v={}", updated.texture_revision),
        "texture_url": format!("/api/projects/{p}/objects/{o}/texture.png?v={}", updated.texture_revision)
    }))
    .into_response()
}

#[derive(Deserialize)]
struct GenerateTextureBody {
    #[serde(default)]
    extra_prompt: String,
    image_model: Option<String>,
}

async fn api_object_texture_generate(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
    AxumJson(body): AxumJson<GenerateTextureBody>,
) -> Response {
    let (Ok(p), Ok(o)) = (sanitize_slug(&project_id), sanitize_slug(&obj_id)) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid id");
    };
    let dir = state.object_dir(&p, &o);
    let brief = match fs::read_to_string(dir.join("paint_brief.txt")) {
        Ok(b) => b,
        Err(_) => return json_err(StatusCode::NOT_FOUND, "object paint brief not found"),
    };
    let spec_json = match fs::read_to_string(dir.join("spec.json")) {
        Ok(s) => s,
        Err(_) => return json_err(StatusCode::NOT_FOUND, "object spec not found"),
    };
    let (llm, image_model) = {
        let Ok(ai) = state.ai.read() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "ai lock poisoned");
        };
        let llm = match ai.build_llm(None) {
            Ok(l) => l,
            Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
        };
        let im = body
            .image_model
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| ai.image_model.clone());
        (llm, im)
    };
    let full_prompt = if body.extra_prompt.trim().is_empty() {
        brief
    } else {
        format!(
            "{brief}\n\nAdditional art direction: {}",
            body.extra_prompt.trim()
        )
    };
    let png_bytes = match llm
        .generate_image_png(&image_model, &full_prompt, "1024x1024")
        .await
    {
        Ok(b) => b,
        Err(e) => {
            return json_err(
                StatusCode::BAD_GATEWAY,
                format!("image generation failed: {e}"),
            )
        }
    };
    if let Err(e) = state.build_object_artifacts(&p, &o, &spec_json, Some(&png_bytes)) {
        return json_err(StatusCode::UNPROCESSABLE_ENTITY, e);
    }
    let _ = fs::write(dir.join("custom_texture.png"), &png_bytes);
    let updated = {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(proj) = db.projects.iter_mut().find(|pr| pr.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let Some(obj) = proj.objects.iter_mut().find(|ob| ob.id == obj_id) else {
            return json_err(StatusCode::NOT_FOUND, "object not found");
        };
        obj.has_custom_texture = true;
        obj.texture_revision += 1;
        obj.updated_at = now_epoch_secs();
        proj.updated_at = obj.updated_at;
        obj.clone()
    };
    let _ = state.persist_db();
    Json(json!({
        "generated": true,
        "image_model": image_model,
        "object": updated,
        "model_glb_url": format!("/api/projects/{p}/objects/{o}/model.glb?v={}", updated.texture_revision),
        "texture_url": format!("/api/projects/{p}/objects/{o}/texture.png?v={}", updated.texture_revision)
    }))
    .into_response()
}

async fn api_object_texture_reset(
    state: Inject<StudioState>,
    Params((project_id, obj_id)): Params<(String, String)>,
) -> Response {
    let (Ok(p), Ok(o)) = (sanitize_slug(&project_id), sanitize_slug(&obj_id)) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid id");
    };
    let dir = state.object_dir(&p, &o);
    let _ = fs::remove_file(dir.join("custom_texture.png"));
    let spec_json = match fs::read_to_string(dir.join("spec.json")) {
        Ok(s) => s,
        Err(_) => return json_err(StatusCode::NOT_FOUND, "object spec not found"),
    };
    if let Err(e) = state.build_object_artifacts(&p, &o, &spec_json, None) {
        return json_err(StatusCode::UNPROCESSABLE_ENTITY, e);
    }
    let updated = {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(proj) = db.projects.iter_mut().find(|pr| pr.id == project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        let Some(obj) = proj.objects.iter_mut().find(|ob| ob.id == obj_id) else {
            return json_err(StatusCode::NOT_FOUND, "object not found");
        };
        obj.has_custom_texture = false;
        obj.texture_revision += 1;
        obj.updated_at = now_epoch_secs();
        obj.clone()
    };
    let _ = state.persist_db();
    Json(json!({ "reset": true, "object": updated })).into_response()
}

// ============================================================================
// Laravel Rust Route Handlers — In-App AI Agents
// ============================================================================

#[derive(Deserialize)]
struct AiCharacterDesignBody {
    prompt: String,
    #[serde(default)]
    style_notes: String,
    project_id: Option<String>,
    base_character: Option<PapercraftCharacterSpec>,
    #[serde(default)]
    constraints: Vec<String>,
}

async fn api_ai_character_design(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<AiCharacterDesignBody>,
) -> Response {
    let studio = match state
        .ai
        .read()
        .map_err(|_| "ai lock poisoned".to_string())
        .and_then(|a| a.build_studio())
    {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
    };
    let base = body
        .base_character
        .unwrap_or_default()
        .normalize()
        .unwrap_or_default();
    let mut req = CharacterDesignRequest::new(body.prompt);
    if !body.style_notes.trim().is_empty() {
        req.style_notes = body.style_notes;
    }
    req.constraints = body.constraints;
    if let Some(pid) = &body.project_id {
        if let Ok(db) = state.db.read() {
            if let Some(p) = db.projects.iter().find(|pr| &pr.id == pid) {
                let names: Vec<String> = p
                    .characters
                    .iter()
                    .map(|c| format!("{} ({})", c.spec.name, c.role))
                    .collect();
                req.project_cast_context = format!(
                    "Project '{}' ({}). Existing cast: {}",
                    p.title,
                    p.style_bible,
                    names.join(", ")
                );
            }
        }
    }

    let base_clone = base.clone();
    match studio
        .design_character(&req, move |plan| {
            let normalized = base_clone
                .apply_patch(Some(&plan.name), &plan.settings_patch)
                .map_err(|e| e.to_string())?;
            serde_json::to_string(&normalized).map_err(|e| e.to_string())
        })
        .await
    {
        Ok(res) => {
            let spec: PapercraftCharacterSpec =
                serde_json::from_str(&res.character_json).unwrap_or(base);
            Json(json!({
                "skill_id": "slate.character-designer",
                "character": spec,
                "plan": res.plan,
                "attempts": res.attempts,
                "model_used": res.model_used,
                "usage": { "input_tokens": res.total_input_tokens, "output_tokens": res.total_output_tokens }
            }))
            .into_response()
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[derive(Deserialize)]
struct AiFacialActingBody {
    character_id: String,
    #[serde(default)]
    character_summary: String,
    shot_id: String,
    #[serde(default = "default_fps")]
    fps: u32,
    duration_frames: u32,
    performance_brief: String,
    #[serde(default)]
    dialogue_lines: Vec<String>,
}

async fn api_ai_facial_acting(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<AiFacialActingBody>,
) -> Response {
    let studio = match state
        .ai
        .read()
        .map_err(|_| "ai lock poisoned".to_string())
        .and_then(|a| a.build_studio())
    {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
    };
    let req = FacialActingRequest {
        character_id: body.character_id,
        character_summary: if body.character_summary.trim().is_empty() {
            "Papercraft Character Studio 8,005-vertex portrait rig".to_string()
        } else {
            body.character_summary
        },
        shot_id: body.shot_id,
        fps: body.fps.clamp(12, 60),
        duration_frames: body.duration_frames.max(12),
        performance_brief: body.performance_brief,
        dialogue_lines: body.dialogue_lines,
        max_repair_attempts: 2,
    };
    match studio
        .direct_facial_acting(&req, |raw| {
            let track: FacialPerformanceTrack =
                serde_json::from_str(raw).map_err(|e| format!("JSON parse error: {e}"))?;
            track.validate().map_err(|e| e.to_string())?;
            if track.character_id != req.character_id
                || track.shot_id != req.shot_id
                || track.fps != req.fps
                || track.duration_frames != req.duration_frames
            {
                return Err(format!(
                    "Match character_id {}, shot_id {}, fps {} and duration_frames {} exactly",
                    req.character_id, req.shot_id, req.fps, req.duration_frames
                ));
            }
            serde_json::to_string(&track).map_err(|e| e.to_string())
        })
        .await
    {
        Ok(res) => {
            let track: Value = serde_json::from_str(&res.track_json).unwrap_or(Value::Null);
            Json(json!({
                "skill_id": "slate.facial-acting",
                "track": track,
                "attempts": res.attempts,
                "model_used": res.model_used,
                "usage": { "input_tokens": res.total_input_tokens, "output_tokens": res.total_output_tokens }
            }))
            .into_response()
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[derive(Deserialize)]
struct AiChoreographyBody {
    shot_id: String,
    #[serde(default = "default_fps")]
    fps: u32,
    #[serde(default)]
    frame_start: i64,
    frame_end: i64,
    action_brief: String,
    actors: Vec<ChoreographyActorSummary>,
    #[serde(default)]
    props: Vec<ChoreographyPropSummary>,
    #[serde(default)]
    environment_notes: String,
    #[serde(default)]
    camera_style: String,
}

async fn api_ai_camera_operator(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<Value>,
) -> Response {
    let studio = match state
        .ai
        .read()
        .map_err(|_| "ai lock poisoned".to_string())
        .and_then(|a| a.build_studio())
    {
        Ok(studio) => studio,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
    };
    match studio.direct_camera(&body).await {
        Ok((plan, model, attempts, input, output)) => Json(json!({
            "skill_id": "slate.camera-operator",
            "plan": plan,
            "model_used": model,
            "attempts": attempts,
            "usage": {"input_tokens":input, "output_tokens":output}
        }))
        .into_response(),
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

async fn api_ai_choreography(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<AiChoreographyBody>,
) -> Response {
    let studio = match state
        .ai
        .read()
        .map_err(|_| "ai lock poisoned".to_string())
        .and_then(|a| a.build_studio())
    {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
    };
    let req = ChoreographyRequest {
        shot_id: body.shot_id,
        fps: body.fps.clamp(12, 60),
        frame_start: body.frame_start,
        frame_end: body.frame_end,
        action_brief: body.action_brief,
        actors: body.actors,
        props: body.props,
        environment_notes: if body.environment_notes.trim().is_empty() {
            "Studio ground plane y=0".to_string()
        } else {
            body.environment_notes
        },
        camera_style: if body.camera_style.trim().is_empty() {
            "16:9 medium tracking shot".to_string()
        } else {
            body.camera_style
        },
        max_repair_attempts: 2,
    };
    match studio
        .direct_choreography(&req, |raw| {
            let script: ChoreographyScript =
                serde_json::from_str(raw).map_err(|e| format!("JSON parse error: {e}"))?;
            script.validate().map_err(|e| e.to_string())?;
            if script.shot_id != req.shot_id
                || script.fps != req.fps
                || script.frame_start != req.frame_start
                || script.frame_end != req.frame_end
            {
                return Err(format!(
                    "Match shot_id {}, fps {}, frame_start {} and frame_end {} exactly",
                    req.shot_id, req.fps, req.frame_start, req.frame_end
                ));
            }
            if script.actors.len() != req.actors.len()
                || !req.actors.iter().all(|a| {
                    script
                        .actors
                        .iter()
                        .any(|track| track.actor_id == a.actor_id)
                })
            {
                return Err(
                    "Return one track for each requested actor using the supplied IDs".into(),
                );
            }
            for id in script
                .prop_tracks
                .iter()
                .map(|p| &p.prop_id)
                .chain(script.prop_interactions.iter().map(|p| &p.prop_id))
            {
                if !req.props.iter().any(|p| &p.prop_id == id) {
                    return Err(format!(
                        "Unknown prop {id}. Use only the supplied prop IDs."
                    ));
                }
            }
            serde_json::to_string(&script).map_err(|e| e.to_string())
        })
        .await
    {
        Ok(res) => {
            let script: Value = serde_json::from_str(&res.script_json).unwrap_or(Value::Null);
            Json(json!({
                "skill_id": "slate.choreographer",
                "choreography": script,
                "attempts": res.attempts,
                "model_used": res.model_used,
                "usage": { "input_tokens": res.total_input_tokens, "output_tokens": res.total_output_tokens }
            }))
            .into_response()
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[derive(Deserialize)]
struct AiObjectGenerateBody {
    project_id: String,
    kind: String,
    prompt: String,
    #[serde(default)]
    style_notes: String,
    #[serde(default = "default_true")]
    enable_designer: bool,
    #[serde(default = "default_true")]
    enable_critic: bool,
}

fn default_true() -> bool {
    true
}

async fn api_ai_object_generate(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<AiObjectGenerateBody>,
) -> Response {
    let Ok(proj_slug) = sanitize_slug(&body.project_id) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid project_id");
    };
    let studio = match state
        .ai
        .read()
        .map_err(|_| "ai lock poisoned".to_string())
        .and_then(|a| a.build_studio())
    {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
    };
    let kind = match body.kind.as_str() {
        "environment" => AssetKind::Environment,
        "character" => AssetKind::Character,
        _ => AssetKind::Prop,
    };
    let mut req = AssetGenerationRequest::new(kind, body.prompt.clone());
    if !body.style_notes.trim().is_empty() {
        req.style_notes = body.style_notes;
    }
    req.enable_design_subagent = body.enable_designer;
    req.enable_critic_subagent = body.enable_critic;

    let res = match studio
        .generate_asset(&req, |raw_json| {
            let spec: PapercraftSpec =
                serde_json::from_str(raw_json).map_err(|e| format!("JSON parse error: {e}"))?;
            spec.validate_standalone().map_err(|e| e.to_string())?;
            let review =
                analyze_orthographic_review(&spec, None, 0.0).map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&review).unwrap_or_default())
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return json_err(StatusCode::BAD_GATEWAY, e.to_string()),
    };

    let obj_id = next_id("obj");
    let (uv_islands, clip_names, has_custom) =
        match state.build_object_artifacts(&proj_slug, &obj_id, &res.spec_json, None) {
            Ok(a) => a,
            Err(e) => return json_err(StatusCode::UNPROCESSABLE_ENTITY, e),
        };
    let parsed: PapercraftSpec = serde_json::from_str(&res.spec_json).unwrap_or_default();
    let now = now_epoch_secs();
    let record = PapercraftObjectRecord {
        id: obj_id,
        title: if parsed.title.trim().is_empty() {
            "AI Papercraft Asset".to_string()
        } else {
            parsed.title
        },
        kind: kind.as_str().to_string(),
        description: body.prompt,
        spec_json: res.spec_json,
        uv_islands,
        clip_names,
        has_custom_texture: has_custom,
        texture_revision: 1,
        updated_at: now,
    };
    {
        let Ok(mut db) = state.db.write() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        if let Some(proj) = db.projects.iter_mut().find(|pr| pr.id == body.project_id) {
            proj.objects.push(record.clone());
            proj.updated_at = now;
        }
    }
    if let Err(e) = state.persist_db() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({
        "skill_id": "slate.papercraft-model",
        "object": record,
        "design_study": res.design_study,
        "critic_report": res.critic_report,
        "review_summary": res.review_summary,
        "build_attempts": res.build_attempts,
        "revised_after_critique": res.revised_after_critique,
        "models_used": res.models_used
    }))
    .into_response()
}

#[derive(Deserialize)]
struct AiSceneComposeBody {
    project_id: String,
    scene_id: String,
    prompt: String,
    #[serde(default = "default_fps")]
    fps: u32,
    #[serde(default)]
    frame_start: i64,
    frame_end: i64,
}

async fn api_ai_scene_compose(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<AiSceneComposeBody>,
) -> Response {
    let studio = match state
        .ai
        .read()
        .map_err(|_| "ai lock poisoned".to_string())
        .and_then(|a| a.build_studio())
    {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
    };
    let available_assets: Vec<AvailableAssetSummary> = {
        let Ok(db) = state.db.read() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned");
        };
        let Some(proj) = db.projects.iter().find(|p| p.id == body.project_id) else {
            return json_err(StatusCode::NOT_FOUND, "project not found");
        };
        proj.objects
            .iter()
            .map(|o| AvailableAssetSummary {
                asset_id: o.id.clone(),
                kind: match o.kind.as_str() {
                    "environment" => AssetKind::Environment,
                    "character" => AssetKind::Character,
                    _ => AssetKind::Prop,
                },
                title: o.title.clone(),
                available_clips: o.clip_names.clone(),
                approximate_bounds: o.description.clone(),
            })
            .collect()
    };
    let req = SceneCompositionRequest {
        scene_id: body.scene_id,
        prompt: body.prompt,
        fps: body.fps.clamp(12, 60),
        frame_start: body.frame_start,
        frame_end: body.frame_end,
        width_px: 1280,
        height_px: 720,
        available_assets,
        max_repair_attempts: 2,
    };
    match studio
        .compose_scene(&req, |plan| {
            if plan.placements.is_empty() {
                return Err("scene must place at least one asset".to_string());
            }
            Ok(())
        })
        .await
    {
        Ok(res) => Json(json!({
            "plan": res.plan,
            "attempts": res.attempts,
            "model_used": res.model_used
        }))
        .into_response(),
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[derive(Deserialize)]
struct AiTerrainDesignBody {
    #[serde(default = "default_terrain_scene_id")]
    scene_id: String,
    prompt: String,
    #[serde(default)]
    lighting_mood: String,
    #[serde(default)]
    blocking_path_hint: String,
    #[serde(default)]
    constraints: Vec<String>,
}

fn default_terrain_scene_id() -> String {
    "scene-outdoor".to_string()
}

async fn api_ai_terrain_design(
    state: Inject<StudioState>,
    AxumJson(body): AxumJson<AiTerrainDesignBody>,
) -> Response {
    let studio = match state
        .ai
        .read()
        .map_err(|_| "ai lock poisoned".to_string())
        .and_then(|a| a.build_studio())
    {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
    };
    let mut req = TerrainDesignRequest::new(body.scene_id, body.prompt);
    if !body.lighting_mood.trim().is_empty() {
        req.lighting_mood = body.lighting_mood;
    }
    req.blocking_path_hint = body.blocking_path_hint;
    req.constraints = body.constraints;
    match studio
        .design_terrain(&req, |raw| {
            let terrain: TerrainSpec =
                serde_json::from_str(raw).map_err(|e| format!("JSON parse error: {e}"))?;
            terrain.validate().map_err(|e| e.to_string())?;
            serde_json::to_string(&terrain).map_err(|e| e.to_string())
        })
        .await
    {
        Ok(res) => {
            let terrain: Value = serde_json::from_str(&res.terrain_json).unwrap_or(Value::Null);
            Json(json!({
                "skill_id": "slate.terrain-designer",
                "terrain": terrain,
                "attempts": res.attempts,
                "model_used": res.model_used,
                "usage": { "input_tokens": res.total_input_tokens, "output_tokens": res.total_output_tokens }
            }))
            .into_response()
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

// ============================================================================
// Laravel Rust Route Handlers — Timeline Review Comments
// ============================================================================

async fn api_comments_list(
    state: Inject<StudioState>,
    Params((project_id, movie_id)): Params<(String, String)>,
) -> Response {
    match state.list_movie_comments(&project_id, &movie_id) {
        Ok(comments) => Json(json!({ "comments": comments })).into_response(),
        Err(e) if e.contains("not found") => json_err(StatusCode::NOT_FOUND, e),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct CreateCommentBody {
    frame: u32,
    #[serde(default)]
    end_frame: Option<u32>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    category: ReviewCommentCategory,
    body: String,
}

async fn api_comments_create(
    state: Inject<StudioState>,
    Params((project_id, movie_id)): Params<(String, String)>,
    AxumJson(body): AxumJson<CreateCommentBody>,
) -> Response {
    match state.add_movie_comment(
        &project_id,
        &movie_id,
        body.frame,
        body.end_frame,
        body.author,
        body.category,
        body.body,
    ) {
        Ok(comment) => (StatusCode::CREATED, Json(json!({ "comment": comment }))).into_response(),
        Err(e) if e.contains("not found") => json_err(StatusCode::NOT_FOUND, e),
        Err(e) if e.contains("empty") => json_err(StatusCode::UNPROCESSABLE_ENTITY, e),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct UpdateCommentBody {
    body: Option<String>,
    resolved: Option<bool>,
    category: Option<ReviewCommentCategory>,
    frame: Option<u32>,
    end_frame: Option<Option<u32>>,
}

async fn api_comments_update(
    state: Inject<StudioState>,
    Params((project_id, movie_id, comment_id)): Params<(String, String, String)>,
    AxumJson(body): AxumJson<UpdateCommentBody>,
) -> Response {
    match state.update_movie_comment(
        &project_id,
        &movie_id,
        &comment_id,
        body.body,
        body.resolved,
        body.category,
        body.frame,
        body.end_frame,
    ) {
        Ok(comment) => Json(json!({ "comment": comment })).into_response(),
        Err(e) if e.contains("not found") => json_err(StatusCode::NOT_FOUND, e),
        Err(e) if e.contains("empty") => json_err(StatusCode::UNPROCESSABLE_ENTITY, e),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_comments_delete(
    state: Inject<StudioState>,
    Params((project_id, movie_id, comment_id)): Params<(String, String, String)>,
) -> Response {
    match state.delete_movie_comment(&project_id, &movie_id, &comment_id) {
        Ok(()) => Json(json!({ "deleted": true })).into_response(),
        Err(e) if e.contains("not found") => json_err(StatusCode::NOT_FOUND, e),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

// ============================================================================
// Laravel Rust Web Routes (SPA & Papercraft Static Assets)
// ============================================================================

async fn web_index(state: Inject<StudioState>) -> Response {
    serve_static_file(&state.repo_root.join("viewer/slate-studio"), "index.html")
}

async fn web_studio_asset(state: Inject<StudioState>, Params(path): Params<String>) -> Response {
    serve_static_file(&state.repo_root.join("viewer/slate-studio"), &path)
}

async fn web_papercraft_root(state: Inject<StudioState>) -> Response {
    serve_static_file(&state.repo_root.join("viewer/papercraft"), "index.html")
}

async fn web_papercraft_asset(
    state: Inject<StudioState>,
    Params(path): Params<String>,
) -> Response {
    serve_static_file(&state.repo_root.join("viewer/papercraft"), &path)
}

// ============================================================================
// Laravel Application Builder & Server Entry Point
// ============================================================================

fn api_routes(route: &mut Router) {
    route.get("/health", api_health);
    route.get("/ai/config", api_ai_config_get);
    route.put("/ai/config", api_ai_config_put);
    route.get("/ai/skills", api_skills_list);

    route.post("/ai/character-design", api_ai_character_design);
    route.post("/ai/facial-acting", api_ai_facial_acting);
    route.post("/ai/choreography", api_ai_choreography);
    route.post("/ai/camera-operator", api_ai_camera_operator);
    route.post("/ai/object-generate", api_ai_object_generate);
    route.post("/ai/scene-compose", api_ai_scene_compose);
    route.post("/ai/terrain-design", api_ai_terrain_design);

    route.post("/characters/randomize", api_character_randomize);
    route.post("/characters/shuffle", api_character_shuffle);

    route.get("/projects", api_projects_list);
    route.post("/projects", api_projects_create);
    route.get("/projects/{project_id}", api_project_show);

    route.post("/projects/{project_id}/movies", api_movies_create);
    route.put(
        "/projects/{project_id}/movies/{movie_id}",
        api_movies_update,
    );
    route.get(
        "/projects/{project_id}/movies/{movie_id}/comments",
        api_comments_list,
    );
    route.post(
        "/projects/{project_id}/movies/{movie_id}/comments",
        api_comments_create,
    );
    route.patch(
        "/projects/{project_id}/movies/{movie_id}/comments/{comment_id}",
        api_comments_update,
    );
    route.delete(
        "/projects/{project_id}/movies/{movie_id}/comments/{comment_id}",
        api_comments_delete,
    );

    route.post("/projects/{project_id}/characters", api_characters_create);
    route.put(
        "/projects/{project_id}/characters/{char_id}",
        api_characters_update,
    );
    route.delete(
        "/projects/{project_id}/characters/{char_id}",
        api_characters_delete,
    );
    route.post(
        "/projects/{project_id}/characters/{char_id}/snapshots",
        api_character_snapshot_save,
    );
    route.get(
        "/projects/{project_id}/characters/{char_id}/snapshots/{filename}",
        api_character_snapshot_get,
    );

    route.post("/projects/{project_id}/objects", api_objects_create);
    route.put(
        "/projects/{project_id}/objects/{obj_id}",
        api_objects_update,
    );
    route.delete(
        "/projects/{project_id}/objects/{obj_id}",
        api_objects_delete,
    );
    route.get(
        "/projects/{project_id}/objects/{obj_id}/uv-template.png",
        api_object_uv_template,
    );
    route.get(
        "/projects/{project_id}/objects/{obj_id}/paper-proof.png",
        api_object_paper_proof,
    );
    route.get(
        "/projects/{project_id}/objects/{obj_id}/texture.png",
        api_object_texture_get,
    );
    route.post(
        "/projects/{project_id}/objects/{obj_id}/texture",
        api_object_texture_reimport,
    );
    route.post(
        "/projects/{project_id}/objects/{obj_id}/generate-texture",
        api_object_texture_generate,
    );
    route.post(
        "/projects/{project_id}/objects/{obj_id}/reset-texture",
        api_object_texture_reset,
    );
    route.get(
        "/projects/{project_id}/objects/{obj_id}/uv-map.json",
        api_object_uv_map,
    );
    route.get(
        "/projects/{project_id}/objects/{obj_id}/paint-brief",
        api_object_paint_brief,
    );
    route.get(
        "/projects/{project_id}/objects/{obj_id}/model.glb",
        api_object_model_glb,
    );
}

fn web_routes(route: &mut Router) {
    route.get("/", web_index);
    route.get("/studio-app/{*path}", web_studio_asset);
    route.get("/papercraft", web_papercraft_root);
    route.get("/papercraft/{*path}", web_papercraft_asset);
}

/// Build and boot the Laravel Rust [`Application`] backed by `state`.
pub async fn build_laravel_app(state: StudioState) -> Result<Application, String> {
    let app = Application::configure()
        .with_services(move |services| {
            services.instance(state);
        })
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*"]);
            middleware.append(LimitBody::megabytes(25));
            middleware.append(Timeout::after(10.minutes()));
        })
        .with_routing(|routing, _| {
            routing.api(api_routes);
            routing.routes(web_routes);
        })
        .create();
    app.boot()
        .await
        .map_err(|e| format!("Laravel Rust app boot failed: {e}"))?;
    Ok(app)
}

pub fn resolve_repo_root() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("viewer/papercraft").exists() {
            return cwd;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// CLI entrypoint for `slate-app serve [--host <addr>] [--port <port>] [--storage <dir>]`.
pub async fn serve(args: &[String]) -> ExitCode {
    let mut host_override: Option<String> = None;
    let mut port_override: Option<u16> = None;
    let mut storage_override: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                host_override = Some(args[i + 1].clone());
                i += 2;
            }
            "--port" if i + 1 < args.len() => match args[i + 1].parse::<u16>() {
                Ok(p) if p > 0 => {
                    port_override = Some(p);
                    i += 2;
                }
                _ => {
                    eprintln!("error: invalid --port value");
                    return ExitCode::from(2);
                }
            },
            "--storage" if i + 1 < args.len() => {
                storage_override = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: slate-app serve [--host 0.0.0.0] [--port 8795] [--storage ./storage]"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("error: unknown serve argument: {other}");
                return ExitCode::from(2);
            }
        }
    }

    let cfg = Config::from_env().unwrap_or_else(|_| {
        let mut fallback = std::collections::HashMap::new();
        fallback.insert("SLATE_RUN_MODE".into(), "offline".into());
        fallback.insert("SLATE_STORAGE_DIR".into(), "./storage".into());
        Config::from_map(fallback).expect("fallback config valid")
    });

    let storage_dir = storage_override.unwrap_or_else(|| cfg.storage_dir.clone());
    let host = host_override.unwrap_or_else(|| cfg.web_host.clone());
    let port = port_override.unwrap_or(cfg.web_port);
    let repo_root = resolve_repo_root();
    let ai = RuntimeAiConfig::from_config(&cfg);

    let state = match StudioState::open(storage_dir.clone(), repo_root, ai) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to initialize studio state: {e}");
            return ExitCode::FAILURE;
        }
    };

    let app = match build_laravel_app(state).await {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let bind_addr = format!("{host}:{port}");
    let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: cannot bind {bind_addr}: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("Slate Filmmaking & Papercraft Studio (Laravel Rust 0.3.0)");
    println!("  Listening:  http://{bind_addr}");
    println!("  Local UI:   http://127.0.0.1:{port}/");
    println!("  Storage:    {}", storage_dir.display());
    println!("  API Health: http://127.0.0.1:{port}/api/health");

    if let Err(e) = laravel::axum::serve(listener, app.into_router()).await {
        eprintln!("error: server exited with error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
