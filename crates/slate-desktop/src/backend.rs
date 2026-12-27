//! In-process Slate backend, embedded Laravel Rust API server, and automated
//! multi-agent filmmaking pipeline runner for Slate Studio (macOS GPUI).

#![forbid(unsafe_code)]

use serde_json::json;
use slate_app::config::Config;
use slate_app::web_studio::{
    build_laravel_app, resolve_repo_root, ReviewCommentCategory, RuntimeAiConfig, StudioProject,
    StudioState, TimelineComment, UpdateAiConfigBody,
};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Quick-setup AI provider preset for the Models & Endpoints sheet.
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
        id: "commandcode",
        label: "Command Code · Muse Ember 1.1",
        endpoint: "https://api.commandcode.ai/provider/v1",
        default_model: "meta/muse-ember-1.1",
        image_model: "gpt-image-1",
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
        id: "openrouter",
        label: "OpenRouter",
        endpoint: "https://openrouter.ai/api/v1",
        default_model: "anthropic/claude-sonnet-4",
        image_model: "openai/gpt-image-1",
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

/// Public snapshot of the current AI provider & model configuration (API key redacted).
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

/// Request sent to Slate's automated end-to-end multi-agent filmmaking pipeline.
#[derive(Clone, Debug)]
pub enum PipelineRequest {
    /// Create a brand-new film project and automatically generate Scene 1 with
    /// full sculpted cast, 3D hair, cloth-simulated wardrobe, terrain, props,
    /// choreography, camera coverage, and 52-channel facial acting.
    NewFilm {
        title: String,
        premise: String,
        scene_prompt: String,
        auto_scene: bool,
        aspect_ratio: String,
        fps: u32,
        duration_frames: u32,
    },
    /// Generate the next scene in the current film while preserving the lead
    /// character, 3D hair, wardrobe, and style continuity.
    NextScene {
        project_id: String,
        movie_id: String,
        scene_prompt: String,
        auto_scene: bool,
        duration_frames: u32,
    },
    /// Automatically revise the active scene from the user's open timestamped
    /// review comments.
    ReviseScene {
        project_id: String,
        movie_id: String,
        scene_index: usize,
        notes: String,
    },
}

/// Live progress and completion events emitted by the automated pipeline.
#[derive(Clone, Debug)]
pub enum PipelineEvent {
    Progress {
        step: u32,
        total: u32,
        label: String,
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

        // Spawn embedded Laravel Rust REST server so the automated pipeline shares
        // live in-process state seamlessly.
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

    // ------------------------------------------------------------------------
    // AI Models & Endpoints
    // ------------------------------------------------------------------------

    pub fn ai_config(&self) -> AiConfigSnapshot {
        let Ok(ai) = self.state.ai.read() else {
            return AiConfigSnapshot {
                run_mode: "offline".to_string(),
                endpoint: "https://api.commandcode.ai/provider/v1".to_string(),
                model: "meta/muse-ember-1.1".to_string(),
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
    // Automated End-to-End Multi-Agent Pipeline
    // ------------------------------------------------------------------------

    /// Launch Slate's automated multi-agent pipeline in the background so all
    /// agents (Director, Character, Wardrobe, Hair, Terrain, Props, Continuity,
    /// Layout, Choreographer, Camera Operator, Facial Acting) collaborate end-to-end.
    pub fn start_pipeline(&self, req: PipelineRequest) -> mpsc::Receiver<PipelineEvent> {
        let (tx, rx) = mpsc::channel();
        let repo_root = self.state.repo_root.clone();
        let storage_dir = self.state.storage_dir.clone();
        let base_url = self.embedded_url();

        let ai_env = {
            match self.state.ai.read() {
                Ok(ai) => {
                    if !ai.is_ready_for_live_calls() {
                        let _ = tx.send(PipelineEvent::Error(
                            "Configure your model & API key in Slate → Models & Endpoints (⌘,) first."
                                .to_string(),
                        ));
                        return rx;
                    }
                    (
                        ai.endpoint.clone(),
                        ai.model.clone(),
                        ai.api_key_for_child_env().map(str::to_string),
                    )
                }
                Err(_) => {
                    let _ = tx.send(PipelineEvent::Error(
                        "AI config lock unavailable".to_string(),
                    ));
                    return rx;
                }
            }
        };

        std::thread::spawn(move || {
            let candidates = [
                repo_root.join("viewer/papercraft/tools/studio-scene-pipeline.mjs"),
                repo_root.join("engine/papercraft/tools/studio-scene-pipeline.mjs"),
            ];
            let Some(script) = candidates.into_iter().find(|p| p.is_file()) else {
                let _ = tx.send(PipelineEvent::Error(
                    "Automated filmmaking pipeline script not found in app resources.".to_string(),
                ));
                return;
            };

            let run_id = fresh_id("run");
            let run_dir = storage_dir.join("pipeline-runs").join(&run_id);
            if let Err(e) = std::fs::create_dir_all(&run_dir) {
                let _ = tx.send(PipelineEvent::Error(format!(
                    "Failed to create pipeline workspace: {e}"
                )));
                return;
            }

            let payload = match req {
                PipelineRequest::NewFilm {
                    title,
                    premise,
                    scene_prompt,
                    auto_scene,
                    aspect_ratio,
                    fps,
                    duration_frames,
                } => json!({
                    "mode": "new-film",
                    "title": title,
                    "premise": premise,
                    "scene_prompt": scene_prompt,
                    "auto_scene": auto_scene,
                    "aspect_ratio": aspect_ratio,
                    "fps": fps,
                    "duration_frames": duration_frames,
                }),
                PipelineRequest::NextScene {
                    project_id,
                    movie_id,
                    scene_prompt,
                    auto_scene,
                    duration_frames,
                } => json!({
                    "mode": "next-scene",
                    "project_id": project_id,
                    "movie_id": movie_id,
                    "scene_prompt": scene_prompt,
                    "auto_scene": auto_scene,
                    "duration_frames": duration_frames,
                }),
                PipelineRequest::ReviseScene {
                    project_id,
                    movie_id,
                    scene_index,
                    notes,
                } => json!({
                    "mode": "revise-scene",
                    "project_id": project_id,
                    "movie_id": movie_id,
                    "scene_index": scene_index,
                    "notes": notes,
                }),
            };

            let req_path = run_dir.join("request.json");
            if let Err(e) = std::fs::write(
                &req_path,
                serde_json::to_string_pretty(&payload).unwrap_or_default(),
            ) {
                let _ = tx.send(PipelineEvent::Error(format!(
                    "Failed to write pipeline request: {e}"
                )));
                return;
            }

            let mut cmd = Command::new("node");
            cmd.arg(&script)
                .arg(&req_path)
                .arg(&run_dir)
                .env("SLATE_BASE_URL", &base_url)
                .env("SLATE_PROVIDER_ENDPOINT", &ai_env.0)
                .env("SLATE_PROVIDER_MODEL", &ai_env.1)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(key) = &ai_env.2 {
                cmd.env("SLATE_PROVIDER_API_KEY", key);
            }

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(PipelineEvent::Error(format!(
                        "Could not launch Node.js filmmaking pipeline (`node`): {e}"
                    )));
                    return;
                }
            };

            let mut saw_terminal = false;
            if let Some(stdout) = child.stdout.take() {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if !trimmed.starts_with('{') {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                        continue;
                    };
                    match val.get("type").and_then(|v| v.as_str()) {
                        Some("progress") => {
                            let step = val.get("step").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                            let total =
                                val.get("total").and_then(|v| v.as_u64()).unwrap_or(6) as u32;
                            let label = val
                                .get("label")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Generating scene…")
                                .to_string();
                            let _ = tx.send(PipelineEvent::Progress { step, total, label });
                        }
                        Some("done") => {
                            saw_terminal = true;
                            let project_id = val
                                .get("project_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            let movie_id = val
                                .get("movie_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            let scene_index =
                                val.get("scene_index").and_then(|v| v.as_u64()).unwrap_or(0)
                                    as usize;
                            let message = val
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Scene generated successfully.")
                                .to_string();
                            let _ = tx.send(PipelineEvent::Done {
                                project_id,
                                movie_id,
                                scene_index,
                                message,
                            });
                        }
                        Some("error") => {
                            saw_terminal = true;
                            let err = val
                                .get("error")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Pipeline failed")
                                .to_string();
                            let _ = tx.send(PipelineEvent::Error(err));
                        }
                        _ => {}
                    }
                }
            }

            let output_err = child.stderr.take().map(|mut s| {
                let mut buf = String::new();
                let _ = std::io::Read::read_to_string(&mut s, &mut buf);
                buf
            });
            let status = child.wait();
            if !saw_terminal {
                let msg = match (status, output_err) {
                    (Ok(st), Some(err)) if !st.success() && !err.trim().is_empty() => {
                        let tail: String = err
                            .lines()
                            .rev()
                            .take(3)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<Vec<_>>()
                            .join(" ");
                        format!("Pipeline exited ({st}): {tail}")
                    }
                    (Ok(st), _) if !st.success() => {
                        format!("Pipeline exited unexpectedly ({st}).")
                    }
                    (Err(e), _) => format!("Pipeline process error: {e}"),
                    _ => "Pipeline ended without returning a scene.".to_string(),
                };
                let _ = tx.send(PipelineEvent::Error(msg));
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
    fn backend_persists_ai_config_and_timeline_comments_across_reopen() {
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
