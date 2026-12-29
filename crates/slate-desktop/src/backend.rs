//! In-process Slate backend, embedded Laravel Rust API server, and pure-Rust
//! two-pool filmmaking pipeline runner for Slate Studio (macOS GPUI).

#![forbid(unsafe_code)]

use slate_app::config::Config;
use slate_app::pipeline_orchestrator::{FilmPipelineRequest, OrchestratorEvent, RustFilmPipeline};
use slate_app::web_studio::{
    build_laravel_app, resolve_repo_root, ReviewCommentCategory, RuntimeAiConfig, StudioProject,
    StudioState, TimelineComment, UpdateAiConfigBody,
};
use slate_media::{discover_runtime_paths, inspect_runtime_status, RuntimeStatus};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;

/// Quick-setup Creative Director API preset for the Settings sheet.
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
        id: "deepseek",
        label: "DeepSeek",
        endpoint: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
        image_model: "gpt-image-1",
        requires_key: true,
    },
    ProviderPreset {
        id: "commandcode",
        label: "Command Code · Muse Ember",
        endpoint: "https://api.commandcode.ai/provider/v1",
        default_model: "meta/muse-ember-1.1",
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
        id: "openai",
        label: "OpenAI",
        endpoint: "https://api.openai.com/v1",
        default_model: "gpt-4.1-mini",
        image_model: "gpt-image-1",
        requires_key: true,
    },
    ProviderPreset {
        id: "ollama",
        label: "Ollama (Local)",
        endpoint: "http://127.0.0.1:11434/v1",
        default_model: "qwen2.5:14b",
        image_model: "gpt-image-1",
        requires_key: false,
    },
    ProviderPreset {
        id: "lmstudio",
        label: "LM Studio (Local)",
        endpoint: "http://127.0.0.1:1234/v1",
        default_model: "local-model",
        image_model: "gpt-image-1",
        requires_key: false,
    },
];

/// Public snapshot of Director API + Gemini multi-account TTS configuration (all keys redacted).
#[derive(Clone, Debug)]
pub struct AiConfigSnapshot {
    pub run_mode: String,
    pub endpoint: String,
    pub model: String,
    pub timeout_secs: u64,
    pub has_api_key: bool,
    pub is_loopback: bool,
    pub ready: bool,
    pub gemini_endpoint: String,
    pub gemini_tts_model: String,
    pub gemini_key_count: usize,
    pub has_gemini_keys: bool,
}

/// Request sent to Slate's automated end-to-end Rust filmmaking pipeline.
#[derive(Clone, Debug)]
pub enum PipelineRequest {
    NewFilm {
        title: String,
        premise: String,
        scene_prompt: String,
        auto_scene: bool,
        aspect_ratio: String,
        fps: u32,
        duration_frames: u32,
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

/// Live progress, frame streaming, and completion events emitted by the Rust pipeline.
#[derive(Clone, Debug)]
pub enum PipelineEvent {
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

    pub fn repo_root(&self) -> PathBuf {
        self.state.repo_root.clone()
    }

    pub fn storage_dir(&self) -> PathBuf {
        self.state.storage_dir.clone()
    }

    /// Inspect managed local engines (Blender, native lip-sync, body motion).
    pub fn runtime_status(&self) -> RuntimeStatus {
        let paths = discover_runtime_paths(None);
        inspect_runtime_status(&paths)
    }

    // ------------------------------------------------------------------------
    // Director API & Gemini Multi-Account TTS Config
    // ------------------------------------------------------------------------

    pub fn ai_config(&self) -> AiConfigSnapshot {
        let Ok(ai) = self.state.ai.read() else {
            return AiConfigSnapshot {
                run_mode: "offline".to_string(),
                endpoint: PROVIDER_PRESETS[0].endpoint.to_string(),
                model: PROVIDER_PRESETS[0].default_model.to_string(),
                timeout_secs: 120,
                has_api_key: false,
                is_loopback: false,
                ready: false,
                gemini_endpoint: slate_agents::DEFAULT_GEMINI_BASE_URL.to_string(),
                gemini_tts_model: slate_agents::DEFAULT_GEMINI_TTS_MODEL.to_string(),
                gemini_key_count: 0,
                has_gemini_keys: false,
            };
        };
        AiConfigSnapshot {
            run_mode: ai.run_mode.clone(),
            endpoint: ai.endpoint.clone(),
            model: ai.model.clone(),
            timeout_secs: ai.timeout_secs,
            has_api_key: ai.has_api_key(),
            is_loopback: ai.is_loopback(),
            ready: ai.is_ready_for_live_calls(),
            gemini_endpoint: ai.gemini_endpoint.clone(),
            gemini_tts_model: ai.gemini_tts_model.clone(),
            gemini_key_count: ai.gemini_key_count(),
            has_gemini_keys: ai.has_gemini_keys(),
        }
    }

    pub fn save_ai_config(&self, update: UpdateAiConfigBody) -> Result<AiConfigSnapshot, String> {
        self.state.apply_ai_config(update)?;
        Ok(self.ai_config())
    }

    // ------------------------------------------------------------------------
    // Projects & Timestamped Review Comments
    // ------------------------------------------------------------------------

    pub fn projects_snapshot(&self) -> Vec<StudioProject> {
        self.state
            .db
            .read()
            .map(|d| d.projects.clone())
            .unwrap_or_default()
    }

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
    // Pure-Rust Two-Pool Automated Filmmaking Pipeline
    // ------------------------------------------------------------------------

    /// Launch Slate's pure-Rust two-pool pipeline (parallel cloud calls +
    /// serialized local Apple Silicon ML & headless Blender assembly/render).
    pub fn start_pipeline(&self, req: PipelineRequest) -> mpsc::Receiver<PipelineEvent> {
        let (tx, rx) = mpsc::channel();
        let ready = self
            .state
            .ai
            .read()
            .map(|ai| ai.is_ready_for_live_calls())
            .unwrap_or(false);
        if !ready {
            let _ = tx.send(PipelineEvent::Error(
                "Configure your Director API key in Slate → Settings (⌘,) first.".to_string(),
            ));
            return rx;
        }

        let orch_req = match req {
            PipelineRequest::NewFilm {
                title,
                premise,
                scene_prompt,
                auto_scene,
                aspect_ratio,
                fps,
                duration_frames,
            } => FilmPipelineRequest::NewFilm {
                title,
                premise,
                scene_prompt,
                auto_scene,
                aspect_ratio,
                fps,
                duration_frames,
                render_tier: None,
                resolution_override: None,
            },
            PipelineRequest::NextScene {
                project_id,
                movie_id,
                scene_prompt,
                auto_scene,
                duration_frames,
            } => FilmPipelineRequest::NextScene {
                project_id,
                movie_id,
                scene_prompt,
                auto_scene,
                duration_frames,
            },
            PipelineRequest::ReviseScene {
                project_id,
                movie_id,
                scene_index,
                notes,
            } => FilmPipelineRequest::ReviseScene {
                project_id,
                movie_id,
                scene_index,
                notes,
            },
        };

        let state = self.state.clone();
        self.runtime.spawn(async move {
            let pipeline = RustFilmPipeline::new(state);
            let mut orch_rx = pipeline.run(orch_req);
            while let Some(ev) = orch_rx.recv().await {
                let mapped = match ev {
                    OrchestratorEvent::Progress { step, total, label } => {
                        PipelineEvent::Progress { step, total, label }
                    }
                    OrchestratorEvent::FrameReady {
                        project_id,
                        movie_id,
                        scene_index,
                        frame,
                        path,
                    } => PipelineEvent::FrameReady {
                        project_id,
                        movie_id,
                        scene_index,
                        frame,
                        path,
                    },
                    OrchestratorEvent::Done {
                        project_id,
                        movie_id,
                        scene_index,
                        message,
                    } => PipelineEvent::Done {
                        project_id,
                        movie_id,
                        scene_index,
                        message,
                    },
                    OrchestratorEvent::Error(e) => PipelineEvent::Error(e),
                };
                if tx.send(mapped).is_err() {
                    break;
                }
            }
        });

        rx
    }
}

fn resolve_app_resources_root() -> PathBuf {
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

/// Format all open review comments into an actionable direction brief for the
/// automated scene revision pipeline.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_persists_director_gemini_keys_and_comments_across_reopen() {
        let dir =
            std::env::temp_dir().join(format!("slate-desktop-backend-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let backend = StudioBackend::boot(Some(dir.clone())).unwrap();
        let projects = backend.projects_snapshot();
        assert!(!projects.is_empty());
        let proj_id = projects[0].id.clone();
        let movie_id = projects[0].movies[0].id.clone();

        let updated_ai = backend
            .save_ai_config(UpdateAiConfigBody {
                endpoint: Some("http://127.0.0.1:11434/v1".to_string()),
                model: Some("deepseek-chat".to_string()),
                timeout_secs: Some(90),
                gemini_api_keys: Some(vec!["gkey-alpha".to_string(), "gkey-beta".to_string()]),
                ..Default::default()
            })
            .unwrap();
        assert!(updated_ai.ready);
        assert!(updated_ai.is_loopback);
        assert_eq!(updated_ai.gemini_key_count, 2);
        assert!(updated_ai.has_gemini_keys);
        assert!(!format!("{updated_ai:?}").contains("gkey-alpha"));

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

        let brief = format_open_comments_for_ai(std::slice::from_ref(&cmt), 24);
        assert!(brief.contains("Hold braking weight two frames longer"));

        drop(backend);
        let reopened = StudioBackend::boot(Some(dir.clone())).unwrap();
        let ai_after = reopened.ai_config();
        assert_eq!(ai_after.model, "deepseek-chat");
        assert_eq!(ai_after.gemini_key_count, 2);

        reopened
            .delete_comment(&proj_id, &movie_id, &cmt.id)
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
