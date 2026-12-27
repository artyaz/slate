//! Complete in-process + embedded Laravel Rust backend controller for Slate Studio.
//!
//! Shares 100% of Slate's backend (`StudioState`, `PapercraftStudio`,
//! `VersionedSkillRegistry`, `PapercraftSpec`, `CharacterRecord`, `MovieDocument`,
//! `TimelineComment`, and `build_laravel_app`) directly inside the macOS GPUI app
//! so zero separate terminal process is required.

#![forbid(unsafe_code)]

use serde_json::{json, Value};
use slate_agents::{
    AssetGenerationRequest, AssetKind, AvailableAssetSummary, CharacterDesignRequest,
    ChoreographyActorSummary, ChoreographyPropSummary, ChoreographyRequest, FacialActingRequest,
    SceneCompositionRequest, TerrainDesignRequest, VersionedSkillRegistry,
};
use slate_app::config::Config;
use slate_app::web_studio::{
    build_laravel_app, resolve_repo_root, CharacterRecord, MovieAct, MovieDocument, MovieScene,
    MovieShot, PapercraftObjectRecord, ReviewCommentCategory, RuntimeAiConfig, StudioProject,
    StudioState, TimelineComment, UpdateAiConfigBody,
};
use slate_media::{
    analyze_orthographic_review, ChoreographyScript, FacialPerformanceTrack,
    PapercraftCharacterSpec, PapercraftSpec, TerrainSpec,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Quick-setup AI provider preset for the in-app Models & Endpoints panel.
#[derive(Clone, Copy, Debug)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub endpoint: &'static str,
    pub default_model: &'static str,
    pub image_model: &'static str,
    pub requires_key: bool,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "openai",
        label: "OpenAI",
        endpoint: "https://api.openai.com/v1",
        default_model: "gpt-4.1-mini",
        image_model: "gpt-image-1",
        requires_key: true,
    },
    ProviderPreset {
        id: "openrouter",
        label: "OpenRouter",
        endpoint: "https://openrouter.ai/api/v1",
        default_model: "anthropic/claude-sonnet-4",
        image_model: "openai/gpt-image-1",
        requires_key: true,
    },
    ProviderPreset {
        id: "commandcode",
        label: "Command Code (Muse Ember)",
        endpoint: "https://api.commandcode.ai/provider/v1",
        default_model: "meta/muse-ember-1.1",
        image_model: "gpt-image-1",
        requires_key: true,
    },
    ProviderPreset {
        id: "ollama",
        label: "Ollama (Local Mac)",
        endpoint: "http://127.0.0.1:11434/v1",
        default_model: "qwen2.5:14b",
        image_model: "gpt-image-1",
        requires_key: false,
    },
    ProviderPreset {
        id: "lmstudio",
        label: "LM Studio (Local Mac)",
        endpoint: "http://127.0.0.1:1234/v1",
        default_model: "local-model",
        image_model: "gpt-image-1",
        requires_key: false,
    },
];

/// Summary of one installed Slate creative skill package.
#[derive(Clone, Debug)]
pub struct SkillSummary {
    pub id: String,
    pub version: String,
    pub contract: String,
    pub examples_count: usize,
    pub evaluations_count: usize,
}

/// Public snapshot of the current AI provider & subagent configuration (API key redacted).
#[derive(Clone, Debug)]
pub struct AiConfigSnapshot {
    pub run_mode: String,
    pub endpoint: String,
    pub model: String,
    pub designer_model: String,
    pub critic_model: String,
    pub scene_model: String,
    pub character_model: String,
    pub facial_model: String,
    pub choreography_model: String,
    pub image_model: String,
    pub timeout_secs: u64,
    pub has_api_key: bool,
    pub is_loopback: bool,
    pub ready: bool,
}

/// Shared handle to the embedded Slate backend + Tokio async runtime.
#[derive(Clone)]
pub struct StudioBackend {
    pub state: StudioState,
    pub runtime: Arc<tokio::runtime::Runtime>,
    pub embedded_server_url: Arc<std::sync::RwLock<String>>,
}

impl StudioBackend {
    /// Boot Slate's `StudioState` in-process and start the embedded Laravel Rust
    /// API server in the background on a multi-threaded Tokio runtime.
    pub fn boot(storage_override: Option<PathBuf>) -> Result<Self, String> {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("slate-backend")
                .build()
                .map_err(|e| format!("failed to start tokio runtime: {e}"))?,
        );

        let cfg = Config::from_env().unwrap_or_else(|_| {
            let mut fallback = HashMap::new();
            fallback.insert("SLATE_RUN_MODE".into(), "offline".into());
            fallback.insert(
                "SLATE_STORAGE_DIR".into(),
                default_storage_dir().display().to_string(),
            );
            Config::from_map(fallback).expect("fallback config valid")
        });

        let storage_dir = storage_override.unwrap_or_else(|| cfg.storage_dir.clone());
        let repo_root = resolve_app_resources_root();
        let ai = RuntimeAiConfig::from_config(&cfg);
        let state = StudioState::open(storage_dir, repo_root, ai)?;

        let server_url = Arc::new(std::sync::RwLock::new(format!(
            "http://127.0.0.1:{}",
            cfg.web_port
        )));

        // Spawn embedded Laravel Rust REST server so CLI tools & scripts share live state.
        let state_bg = state.clone();
        let url_bg = server_url.clone();
        let preferred_port = cfg.web_port;
        runtime.spawn(async move {
            let Ok(app) = build_laravel_app(state_bg).await else {
                return;
            };
            let port = match tokio::net::TcpListener::bind(("127.0.0.1", preferred_port)).await {
                Ok(l) => {
                    let p = l.local_addr().map(|a| a.port()).unwrap_or(preferred_port);
                    drop(l);
                    p
                }
                Err(_) => match tokio::net::TcpListener::bind(("127.0.0.1", 0)).await {
                    Ok(l) => {
                        let p = l.local_addr().map(|a| a.port()).unwrap_or(0);
                        drop(l);
                        p
                    }
                    Err(_) => return,
                },
            };
            if port == 0 {
                return;
            }
            if let Ok(mut guard) = url_bg.write() {
                *guard = format!("http://127.0.0.1:{port}");
            }
            let _ = app.serve(("127.0.0.1", port)).await;
        });

        Ok(Self {
            state,
            runtime,
            embedded_server_url: server_url,
        })
    }

    pub fn embedded_url(&self) -> String {
        self.embedded_server_url
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "http://127.0.0.1:8795".to_string())
    }

    // ------------------------------------------------------------------------
    // AI Models & Endpoints
    // ------------------------------------------------------------------------

    pub fn ai_config(&self) -> AiConfigSnapshot {
        let Ok(ai) = self.state.ai.read() else {
            return AiConfigSnapshot {
                run_mode: "offline".to_string(),
                endpoint: "https://api.openai.com/v1".to_string(),
                model: "gpt-4.1-mini".to_string(),
                designer_model: String::new(),
                critic_model: String::new(),
                scene_model: String::new(),
                character_model: String::new(),
                facial_model: String::new(),
                choreography_model: String::new(),
                image_model: "gpt-image-1".to_string(),
                timeout_secs: 120,
                has_api_key: false,
                is_loopback: false,
                ready: false,
            };
        };
        AiConfigSnapshot {
            run_mode: ai.run_mode.clone(),
            endpoint: ai.endpoint.clone(),
            model: ai.model.clone(),
            designer_model: ai.designer_model.clone().unwrap_or_default(),
            critic_model: ai.critic_model.clone().unwrap_or_default(),
            scene_model: ai.scene_model.clone().unwrap_or_default(),
            character_model: ai.character_model.clone().unwrap_or_default(),
            facial_model: ai.facial_model.clone().unwrap_or_default(),
            choreography_model: ai.choreography_model.clone().unwrap_or_default(),
            image_model: ai.image_model.clone(),
            timeout_secs: ai.timeout_secs,
            has_api_key: ai.has_api_key(),
            is_loopback: ai.is_loopback(),
            ready: ai.is_ready_for_live_calls(),
        }
    }

    pub fn save_ai_config(&self, update: UpdateAiConfigBody) -> Result<AiConfigSnapshot, String> {
        self.state.apply_ai_config(update)?;
        Ok(self.ai_config())
    }

    // ------------------------------------------------------------------------
    // Projects & Movies
    // ------------------------------------------------------------------------

    pub fn projects_snapshot(&self) -> Vec<StudioProject> {
        self.state
            .db
            .read()
            .map(|d| d.projects.clone())
            .unwrap_or_default()
    }

    pub fn create_project(
        &self,
        title: String,
        description: String,
        aspect_ratio: String,
        fps: u32,
    ) -> Result<StudioProject, String> {
        let clean_title = title.trim();
        if clean_title.is_empty() {
            return Err("project title is required".to_string());
        }
        let now = epoch_secs();
        let fps = fps.clamp(12, 60);
        let project = StudioProject {
            id: fresh_id("proj"),
            title: clean_title.to_string(),
            description,
            style_bible:
                "Tactile folded-paper sets paired with expressive Character Studio humans."
                    .to_string(),
            aspect_ratio: aspect_ratio.clone(),
            fps,
            created_at: now,
            updated_at: now,
            characters: vec![CharacterRecord {
                id: fresh_id("char"),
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
                id: fresh_id("movie"),
                title: format!("{clean_title} — Director's Cut"),
                logline: "Ready for blocking, facial acting, Metal rendering, and review."
                    .to_string(),
                aspect_ratio,
                fps,
                acts: vec![MovieAct {
                    id: fresh_id("act"),
                    title: "Act I".to_string(),
                    summary: "Opening sequence".to_string(),
                    scenes: vec![MovieScene {
                        id: fresh_id("scene"),
                        title: "Scene 1".to_string(),
                        environment_object_id: None,
                        lighting_mood: "Warm daylight studio".to_string(),
                        terrain: None,
                        water_level: None,
                        shots: vec![MovieShot {
                            id: fresh_id("shot"),
                            title: "Shot 1 — Establishing".to_string(),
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
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            db.projects.push(project.clone());
        }
        self.state.persist_db()?;
        Ok(project)
    }

    pub fn save_movie(
        &self,
        project_id: &str,
        mut movie: MovieDocument,
    ) -> Result<MovieDocument, String> {
        for act in &movie.acts {
            for scene in &act.scenes {
                for shot in &scene.shots {
                    if let Some(choreo) = &shot.choreography {
                        choreo
                            .validate()
                            .map_err(|e| format!("shot '{}' choreography invalid: {e}", shot.id))?;
                    }
                    for ft in &shot.facial_tracks {
                        ft.validate()
                            .map_err(|e| format!("shot '{}' facial track invalid: {e}", shot.id))?;
                    }
                }
            }
        }
        let now = epoch_secs();
        movie.updated_at = now;
        {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            let project = db
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            if let Some(slot) = project.movies.iter_mut().find(|m| m.id == movie.id) {
                *slot = movie.clone();
            } else {
                project.movies.push(movie.clone());
            }
            project.updated_at = now;
        }
        self.state.persist_db()?;
        Ok(movie)
    }

    // ------------------------------------------------------------------------
    // Timeline Review Comments (Unified Feed + Timeline Pins)
    // ------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn add_comment(
        &self,
        project_id: &str,
        movie_id: &str,
        frame: u32,
        end_frame: Option<u32>,
        author: Option<String>,
        category: ReviewCommentCategory,
        body: String,
    ) -> Result<TimelineComment, String> {
        self.state.add_movie_comment(
            project_id, movie_id, frame, end_frame, author, category, body,
        )
    }

    pub fn set_comment_resolved(
        &self,
        project_id: &str,
        movie_id: &str,
        comment_id: &str,
        resolved: bool,
    ) -> Result<TimelineComment, String> {
        self.state.update_movie_comment(
            project_id,
            movie_id,
            comment_id,
            None,
            Some(resolved),
            None,
            None,
            None,
        )
    }

    pub fn delete_comment(
        &self,
        project_id: &str,
        movie_id: &str,
        comment_id: &str,
    ) -> Result<(), String> {
        self.state
            .delete_movie_comment(project_id, movie_id, comment_id)
    }

    // ------------------------------------------------------------------------
    // Cast / Character Operations
    // ------------------------------------------------------------------------

    pub fn randomize_character_spec(&self) -> PapercraftCharacterSpec {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(17);
        PapercraftCharacterSpec::randomize(f64::from(nanos % 100_000) + 1.0)
    }

    pub fn upsert_character(
        &self,
        project_id: &str,
        char_id: Option<&str>,
        role: String,
        bio: String,
        spec: PapercraftCharacterSpec,
    ) -> Result<CharacterRecord, String> {
        let normalized = spec.normalize().map_err(|e| e.to_string())?;
        let now = epoch_secs();
        let saved = {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            let project = db
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            if let Some(cid) = char_id {
                let rec = project
                    .characters
                    .iter_mut()
                    .find(|c| c.id == cid)
                    .ok_or_else(|| "character not found".to_string())?;
                if !role.trim().is_empty() {
                    rec.role = role.trim().to_string();
                }
                rec.bio = bio;
                rec.silhouette_summary = normalized.physical_summary();
                rec.spec = normalized;
                rec.updated_at = now;
                project.updated_at = now;
                rec.clone()
            } else {
                let rec = CharacterRecord {
                    id: fresh_id("char"),
                    role: if role.trim().is_empty() {
                        "Supporting".to_string()
                    } else {
                        role.trim().to_string()
                    },
                    bio,
                    silhouette_summary: normalized.physical_summary(),
                    spec: normalized,
                    hair_style: None,
                    wardrobe_specs: vec![],
                    companion_basics: None,
                    snapshots: vec![],
                    updated_at: now,
                };
                project.characters.push(rec.clone());
                project.updated_at = now;
                rec
            }
        };
        self.state.persist_db()?;
        Ok(saved)
    }

    pub fn delete_character(&self, project_id: &str, char_id: &str) -> Result<(), String> {
        {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            let project = db
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            let before = project.characters.len();
            project.characters.retain(|c| c.id != char_id);
            if project.characters.len() == before {
                return Err("character not found".to_string());
            }
            project.updated_at = epoch_secs();
        }
        self.state.persist_db()
    }

    // ------------------------------------------------------------------------
    // Papercraft Object / UV Workshop
    // ------------------------------------------------------------------------

    pub fn read_paint_brief(&self, project_id: &str, obj_id: &str) -> String {
        let dir = self.state.object_dir(project_id, obj_id);
        std::fs::read_to_string(dir.join("paint_brief.txt"))
            .unwrap_or_else(|_| "Paint brief not generated yet for this object.".to_string())
    }

    pub fn reset_object_texture(&self, project_id: &str, obj_id: &str) -> Result<(), String> {
        let dir = self.state.object_dir(project_id, obj_id);
        let _ = std::fs::remove_file(dir.join("custom_texture.png"));
        let spec_json = std::fs::read_to_string(dir.join("spec.json"))
            .map_err(|_| "object spec.json not found on disk".to_string())?;
        self.state
            .build_object_artifacts(project_id, obj_id, &spec_json, None)?;
        {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            if let Some(proj) = db.projects.iter_mut().find(|p| p.id == project_id) {
                if let Some(obj) = proj.objects.iter_mut().find(|o| o.id == obj_id) {
                    obj.has_custom_texture = false;
                    obj.texture_revision += 1;
                    obj.updated_at = epoch_secs();
                }
            }
        }
        self.state.persist_db()
    }

    // ------------------------------------------------------------------------
    // Built-in Skills Registry
    // ------------------------------------------------------------------------

    pub fn list_skills(&self) -> Vec<SkillSummary> {
        let skills_dir = self.state.repo_root.join("skills");
        let Ok(registry) = VersionedSkillRegistry::from_builtin_dir(&skills_dir) else {
            return Vec::new();
        };
        let Ok(proj) = slate_domain::ProjectId::new("proj-studio".to_string()) else {
            return Vec::new();
        };
        let mut ids = registry.builtin_skill_ids();
        ids.sort();
        let mut out = Vec::new();
        for id in ids {
            if let Ok(pkg) = registry.resolve_active(&proj, &id) {
                out.push(SkillSummary {
                    id: pkg.pinned_ref.skill_id,
                    version: pkg.pinned_ref.version,
                    contract: format!("contract v{}", pkg.contract),
                    examples_count: pkg.examples.len(),
                    evaluations_count: pkg.evaluations.len(),
                });
            }
        }
        out
    }

    // ------------------------------------------------------------------------
    // Live Multi-Agent AI Operations (Async on Tokio Runtime)
    // ------------------------------------------------------------------------

    pub async fn run_ai_character_design(
        &self,
        project_id: String,
        prompt: String,
    ) -> Result<(CharacterRecord, String), String> {
        let studio = self
            .state
            .ai
            .read()
            .map_err(|_| "ai lock poisoned".to_string())?
            .build_studio()?;
        let base = PapercraftCharacterSpec::default();
        let req = CharacterDesignRequest::new(prompt.clone());
        let base_clone = base.clone();
        let res = studio
            .design_character(&req, move |plan| {
                let normalized = base_clone
                    .apply_patch(Some(&plan.name), &plan.settings_patch)
                    .map_err(|e| e.to_string())?;
                serde_json::to_string(&normalized).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?;
        let spec: PapercraftCharacterSpec =
            serde_json::from_str(&res.character_json).unwrap_or(base);
        let rec = self.upsert_character(&project_id, None, "AI Cast".to_string(), prompt, spec)?;
        Ok((
            rec,
            format!(
                "Character Designer ({}) finished in {} attempt(s)",
                res.model_used, res.attempts
            ),
        ))
    }

    pub async fn run_ai_object_generate(
        &self,
        project_id: String,
        kind: &str,
        prompt: String,
    ) -> Result<(PapercraftObjectRecord, String), String> {
        let studio = self
            .state
            .ai
            .read()
            .map_err(|_| "ai lock poisoned".to_string())?
            .build_studio()?;
        let asset_kind = match kind {
            "environment" => AssetKind::Environment,
            "character" => AssetKind::Character,
            _ => AssetKind::Prop,
        };
        let req = AssetGenerationRequest::new(asset_kind, prompt.clone());
        let res = studio
            .generate_asset(&req, |raw_json| {
                let spec: PapercraftSpec =
                    serde_json::from_str(raw_json).map_err(|e| format!("JSON parse error: {e}"))?;
                spec.validate_standalone().map_err(|e| e.to_string())?;
                let review =
                    analyze_orthographic_review(&spec, None, 0.0).map_err(|e| e.to_string())?;
                Ok(serde_json::to_string_pretty(&review).unwrap_or_default())
            })
            .await
            .map_err(|e| e.to_string())?;
        let obj_id = fresh_id("obj");
        let (uv_islands, clip_names, has_custom) =
            self.state
                .build_object_artifacts(&project_id, &obj_id, &res.spec_json, None)?;
        let parsed: PapercraftSpec = serde_json::from_str(&res.spec_json).unwrap_or_default();
        let now = epoch_secs();
        let record = PapercraftObjectRecord {
            id: obj_id,
            title: if parsed.title.trim().is_empty() {
                "AI Papercraft Asset".to_string()
            } else {
                parsed.title
            },
            kind: asset_kind.as_str().to_string(),
            description: prompt,
            spec_json: res.spec_json,
            uv_islands,
            clip_names,
            has_custom_texture: has_custom,
            texture_revision: 1,
            updated_at: now,
        };
        {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            if let Some(proj) = db.projects.iter_mut().find(|p| p.id == project_id) {
                proj.objects.push(record.clone());
                proj.updated_at = now;
            }
        }
        self.state.persist_db()?;
        Ok((
            record,
            format!(
                "Generated Papercraft asset in {} build attempt(s)",
                res.build_attempts
            ),
        ))
    }

    pub async fn run_ai_choreography(
        &self,
        project_id: String,
        movie_id: String,
        shot_id: String,
        brief: String,
    ) -> Result<(ChoreographyScript, String), String> {
        let studio = self
            .state
            .ai
            .read()
            .map_err(|_| "ai lock poisoned".to_string())?
            .build_studio()?;
        let (fps, duration_frames, actors, props) = {
            let db = self
                .state
                .db
                .read()
                .map_err(|_| "db lock poisoned".to_string())?;
            let proj = db
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            let movie = proj
                .movies
                .iter()
                .find(|m| m.id == movie_id)
                .ok_or_else(|| "movie not found".to_string())?;
            let shot = movie
                .acts
                .iter()
                .flat_map(|a| &a.scenes)
                .flat_map(|s| &s.shots)
                .find(|sh| sh.id == shot_id)
                .ok_or_else(|| "shot not found".to_string())?;
            let actors: Vec<ChoreographyActorSummary> = proj
                .characters
                .iter()
                .filter(|c| {
                    shot.cast_character_ids.is_empty() || shot.cast_character_ids.contains(&c.id)
                })
                .take(3)
                .enumerate()
                .map(|(i, c)| ChoreographyActorSummary {
                    actor_id: c.id.clone(),
                    name: c.spec.name.clone(),
                    physical_summary: c.silhouette_summary.clone(),
                    starting_position: [(i as f32 - 0.5) * 1.2, 0.0, 0.0],
                })
                .collect();
            let props: Vec<ChoreographyPropSummary> = proj
                .objects
                .iter()
                .map(|o| ChoreographyPropSummary {
                    prop_id: o.id.clone(),
                    title: o.title.clone(),
                    starting_position: shot
                        .prop_placements
                        .iter()
                        .find(|p| p.object_id == o.id)
                        .map_or([0.0, 0.0, 0.0], |p| p.position),
                    grasp_hint: if o.kind == "prop" {
                        "handle or center mass".to_string()
                    } else {
                        "stationary set piece".to_string()
                    },
                })
                .collect();
            (
                movie.fps.max(12),
                shot.duration_frames.max(24),
                actors,
                props,
            )
        };

        let req = ChoreographyRequest {
            shot_id: shot_id.clone(),
            fps,
            frame_start: 0,
            frame_end: i64::from(duration_frames),
            action_brief: brief,
            actors,
            props,
            environment_notes: "Studio ground plane y=0".to_string(),
            camera_style: "16:9 cinematic tracking shot".to_string(),
            max_repair_attempts: 2,
        };
        let res = studio
            .direct_choreography(&req, |raw| {
                let script: ChoreographyScript =
                    serde_json::from_str(raw).map_err(|e| format!("JSON parse error: {e}"))?;
                script.validate().map_err(|e| e.to_string())?;
                serde_json::to_string(&script).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?;
        let script: ChoreographyScript =
            serde_json::from_str(&res.script_json).map_err(|e| e.to_string())?;

        // Persist directly onto the shot in the project database
        {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            if let Some(proj) = db.projects.iter_mut().find(|p| p.id == project_id) {
                if let Some(movie) = proj.movies.iter_mut().find(|m| m.id == movie_id) {
                    for act in &mut movie.acts {
                        for scene in &mut act.scenes {
                            for shot in &mut scene.shots {
                                if shot.id == shot_id {
                                    shot.choreography = Some(script.clone());
                                }
                            }
                        }
                    }
                    movie.updated_at = epoch_secs();
                }
            }
        }
        self.state.persist_db()?;
        Ok((
            script,
            format!("Choreographer ({}) updated shot blocking", res.model_used),
        ))
    }

    pub async fn run_ai_facial_acting(
        &self,
        project_id: String,
        movie_id: String,
        shot_id: String,
        brief: String,
    ) -> Result<(FacialPerformanceTrack, String), String> {
        let studio = self
            .state
            .ai
            .read()
            .map_err(|_| "ai lock poisoned".to_string())?
            .build_studio()?;
        let (char_id, char_summary, fps, dur, lines) = {
            let db = self
                .state
                .db
                .read()
                .map_err(|_| "db lock poisoned".to_string())?;
            let proj = db
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            let movie = proj
                .movies
                .iter()
                .find(|m| m.id == movie_id)
                .ok_or_else(|| "movie not found".to_string())?;
            let shot = movie
                .acts
                .iter()
                .flat_map(|a| &a.scenes)
                .flat_map(|s| &s.shots)
                .find(|sh| sh.id == shot_id)
                .ok_or_else(|| "shot not found".to_string())?;
            let char_rec = shot
                .cast_character_ids
                .first()
                .and_then(|cid| proj.characters.iter().find(|c| &c.id == cid))
                .or_else(|| proj.characters.first())
                .ok_or_else(|| "no character in project".to_string())?;
            let lines = shot.dialogue_cues.iter().map(|d| d.text.clone()).collect();
            (
                char_rec.id.clone(),
                char_rec.silhouette_summary.clone(),
                movie.fps.max(12),
                shot.duration_frames.max(24),
                lines,
            )
        };
        let req = FacialActingRequest {
            character_id: char_id,
            character_summary: char_summary,
            shot_id: shot_id.clone(),
            fps,
            duration_frames: dur,
            performance_brief: brief,
            dialogue_lines: lines,
            max_repair_attempts: 2,
        };
        let res = studio
            .direct_facial_acting(&req, |raw| {
                let track: FacialPerformanceTrack =
                    serde_json::from_str(raw).map_err(|e| format!("JSON parse error: {e}"))?;
                track.validate().map_err(|e| e.to_string())?;
                serde_json::to_string(&track).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?;
        let track: FacialPerformanceTrack =
            serde_json::from_str(&res.track_json).map_err(|e| e.to_string())?;
        {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            if let Some(proj) = db.projects.iter_mut().find(|p| p.id == project_id) {
                if let Some(movie) = proj.movies.iter_mut().find(|m| m.id == movie_id) {
                    for act in &mut movie.acts {
                        for scene in &mut act.scenes {
                            for shot in &mut scene.shots {
                                if shot.id == shot_id {
                                    shot.facial_tracks
                                        .retain(|t| t.character_id != track.character_id);
                                    shot.facial_tracks.push(track.clone());
                                }
                            }
                        }
                    }
                    movie.updated_at = epoch_secs();
                }
            }
        }
        self.state.persist_db()?;
        Ok((
            track,
            format!(
                "Facial Acting ({}) applied ARKit performance track",
                res.model_used
            ),
        ))
    }

    pub async fn run_ai_camera_operator(
        &self,
        project_id: String,
        movie_id: String,
        shot_id: String,
        notes: String,
    ) -> Result<String, String> {
        let studio = self
            .state
            .ai
            .read()
            .map_err(|_| "ai lock poisoned".to_string())?
            .build_studio()?;
        let payload = {
            let db = self
                .state
                .db
                .read()
                .map_err(|_| "db lock poisoned".to_string())?;
            let proj = db
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
            let movie = proj
                .movies
                .iter()
                .find(|m| m.id == movie_id)
                .ok_or_else(|| "movie not found".to_string())?;
            let shot = movie
                .acts
                .iter()
                .flat_map(|a| &a.scenes)
                .flat_map(|s| &s.shots)
                .find(|sh| sh.id == shot_id)
                .ok_or_else(|| "shot not found".to_string())?;
            json!({
                "shot_id": shot.id,
                "fps": movie.fps,
                "duration_frames": shot.duration_frames,
                "notes": notes,
                "choreography": shot.choreography,
            })
        };
        let (plan, model, attempts, _, _) = studio
            .direct_camera(&payload)
            .await
            .map_err(|e| e.to_string())?;
        Ok(format!(
            "Camera Operator ({model}, {attempts} attempt(s)) planned {} setup(s)",
            plan.setups.len()
        ))
    }

    pub async fn run_ai_terrain_design(
        &self,
        project_id: String,
        movie_id: String,
        prompt: String,
    ) -> Result<String, String> {
        let studio = self
            .state
            .ai
            .read()
            .map_err(|_| "ai lock poisoned".to_string())?
            .build_studio()?;
        let req = TerrainDesignRequest::new("scene-1", prompt);
        let res = studio
            .design_terrain(&req, |raw| {
                let terrain: TerrainSpec =
                    serde_json::from_str(raw).map_err(|e| format!("JSON parse error: {e}"))?;
                terrain.validate().map_err(|e| e.to_string())?;
                serde_json::to_string(&terrain).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?;
        let terrain: TerrainSpec =
            serde_json::from_str(&res.terrain_json).map_err(|e| e.to_string())?;
        {
            let mut db = self
                .state
                .db
                .write()
                .map_err(|_| "db lock poisoned".to_string())?;
            if let Some(proj) = db.projects.iter_mut().find(|p| p.id == project_id) {
                if let Some(movie) = proj.movies.iter_mut().find(|m| m.id == movie_id) {
                    if let Some(scene) = movie.acts.first_mut().and_then(|a| a.scenes.first_mut()) {
                        scene.terrain = Some(terrain);
                    }
                    movie.updated_at = epoch_secs();
                }
            }
        }
        self.state.persist_db()?;
        Ok(format!(
            "Terrain Designer ({}) generated & applied procedural terrain",
            res.model_used
        ))
    }

    pub async fn run_ai_scene_compose(
        &self,
        project_id: String,
        prompt: String,
    ) -> Result<String, String> {
        let studio = self
            .state
            .ai
            .read()
            .map_err(|_| "ai lock poisoned".to_string())?
            .build_studio()?;
        let available_assets: Vec<AvailableAssetSummary> = {
            let db = self
                .state
                .db
                .read()
                .map_err(|_| "db lock poisoned".to_string())?;
            let proj = db
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .ok_or_else(|| "project not found".to_string())?;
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
            scene_id: "scene-1".to_string(),
            prompt,
            fps: 24,
            frame_start: 0,
            frame_end: 144,
            width_px: 1280,
            height_px: 720,
            available_assets,
            max_repair_attempts: 2,
        };
        let res = studio
            .compose_scene(&req, |plan| {
                if plan.placements.is_empty() {
                    return Err("scene must place at least one asset".to_string());
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(format!(
            "Scene Director ({}) composed {} placement(s)",
            res.model_used,
            res.plan.placements.len()
        ))
    }
}

fn resolve_app_resources_root() -> PathBuf {
    // 1. Inside a packaged macOS `.app` bundle: `<App>.app/Contents/MacOS/slate-studio`
    //    -> `<App>.app/Contents/Resources` (contains bundled `skills/`).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(resources) = exe
            .parent()
            .and_then(|macos_dir| macos_dir.parent())
            .map(|contents| contents.join("Resources"))
        {
            if resources.join("skills").exists() {
                return resources;
            }
        }
    }
    resolve_repo_root()
}

fn default_storage_dir() -> PathBuf {
    let repo_storage = resolve_repo_root().join("storage");
    if repo_storage.exists() {
        return repo_storage;
    }
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("SlateStudio");
    }
    PathBuf::from("./storage")
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fresh_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(100);
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{ms:x}-{n}")
}

/// Format all open review comments into an actionable direction brief that can
/// be sent straight to Slate's AI Director agents.
pub fn format_open_comments_for_ai(comments: &[TimelineComment], fps: u32) -> String {
    let open: Vec<&TimelineComment> = comments.iter().filter(|c| !c.resolved).collect();
    if open.is_empty() {
        return "Polish overall blocking, camera sightlines, and expressive timing.".to_string();
    }
    let mut out = String::from("Address these timestamped review notes from the timeline:\n");
    for c in open {
        let stamp = crate::theme::format_comment_timestamp(c.frame, c.end_frame, fps);
        out.push_str(&format!(
            "- [{stamp}] ({}) {}\n",
            c.category.label(),
            c.body
        ));
    }
    out
}

/// Probe helper for Value json validation.
#[allow(dead_code)]
fn _keep_value(_: Value) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_persists_ai_config_and_timeline_comments_across_reopen() {
        let dir =
            std::env::temp_dir().join(format!("slate-desktop-backend-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let backend = StudioBackend::boot(Some(dir.clone())).unwrap();
        let projects = backend.projects_snapshot();
        assert!(!projects.is_empty());
        let proj_id = projects[0].id.clone();
        let movie_id = projects[0].movies[0].id.clone();

        // Save custom AI model & endpoint settings
        let updated_ai = backend
            .save_ai_config(UpdateAiConfigBody {
                endpoint: Some("http://127.0.0.1:11434/v1".to_string()),
                model: Some("qwen2.5:14b".to_string()),
                critic_model: Some("gpt-4.1".to_string()),
                timeout_secs: Some(90),
                ..Default::default()
            })
            .unwrap();
        assert!(updated_ai.ready);
        assert!(updated_ai.is_loopback);
        assert_eq!(updated_ai.model, "qwen2.5:14b");
        assert_eq!(updated_ai.critic_model, "gpt-4.1");

        // Add, resolve, and verify a timestamped timeline comment
        let cmt = backend
            .add_comment(
                &proj_id,
                &movie_id,
                72,
                Some(96),
                Some("Director".to_string()),
                ReviewCommentCategory::Motion,
                "Hold braking weight two frames longer".to_string(),
            )
            .unwrap();
        assert_eq!(cmt.frame, 72);
        assert_eq!(cmt.end_frame, Some(96));
        assert!(!cmt.resolved);

        let brief = format_open_comments_for_ai(std::slice::from_ref(&cmt), 24);
        assert!(brief.contains("00:03.00–00:04.00 · f72–96"));
        assert!(brief.contains("Hold braking weight two frames longer"));

        let resolved = backend
            .set_comment_resolved(&proj_id, &movie_id, &cmt.id, true)
            .unwrap();
        assert!(resolved.resolved);

        // Reopen backend from the same storage dir and confirm persistence
        drop(backend);
        let reopened = StudioBackend::boot(Some(dir.clone())).unwrap();
        let ai_after = reopened.ai_config();
        assert_eq!(ai_after.endpoint, "http://127.0.0.1:11434/v1");
        assert_eq!(ai_after.model, "qwen2.5:14b");
        let comments = reopened
            .state
            .list_movie_comments(&proj_id, &movie_id)
            .unwrap();
        assert!(comments.iter().any(|c| c.id == cmt.id && c.resolved));

        reopened
            .delete_comment(&proj_id, &movie_id, &cmt.id)
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
