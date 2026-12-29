//! `slate-app`: Laravel Rust entry point (CLI wiring only).
//!
//! Phase 1 drives `slate-workflow` in-process through a non-interactive CLI.
//! Laravel Rust durable workflow/queue execution is adopted only after a
//! later trial proves it. The offline application does not depend on that
//! decision. No domain rules live here.

use slate_app::config::Config;
use slate_app::last_drop;
use slate_app::papercraft_cli;
use slate_app::pipeline_orchestrator::{FilmPipelineRequest, OrchestratorEvent, RustFilmPipeline};
use slate_app::production;
use slate_app::web_studio;
use slate_app::wiring;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

const USAGE: &str = "\
Usage: slate-app <command>

Commands:
  serve [--host <addr>] [--port <port>] [--storage <dir>]
                         Launch the Laravel Rust Slate Filmmaking & Papercraft Web Studio
  film --title <t> --premise <p> [--scene <s>] [--aspect 16:9] [--fps 24] [--duration-secs 6] [--storage <dir>] [--mp4 <path>]
                         Run the full Rust filmmaking pipeline (Cloud agents + HY-Motion + Blender)
  smoke                  Run the offline rehearsal smoke workflow (zero paid calls)
  papercraft <cmd>       Papercraft 3D engine & AI studio (replaces Blender):
                         template | paper | pack | render | generate | compose
  produce --manifest <path> --output <dir> [--run-id <id>] [--resume]
                         Produce The Last Drop from a fixed manifest (never prompts)
  start --brief <path> --project-snapshot <path> --policy <path> --output <dir>
                         Run the unattended fixture pipeline (never prompts)
  inspect --run-id <id>  Print a structured recovery report for one run
  cancel --run-id <id>   Persist cancellation for one run
  resume --run-id <id>   Verify committed stages and execute only the rest
  --help                 Show this help

Environment:
  SLATE_RUN_MODE                  offline (default) or live-capped
  SLATE_STORAGE_DIR               required local storage directory
  SLATE_DATABASE_PATH             optional SQLite path (default: <storage>/slate.db)
  SLATE_ARTIFACTS_DIR             optional artifacts path (default: <storage>/artifacts)
  SLATE_RENDER_BACKEND            papercraft (default) or blender
  SLATE_WEB_HOST                  Web Studio bind host (default: 0.0.0.0)
  SLATE_WEB_PORT                  Web Studio bind port (default: 8795)
  SLATE_PROVIDER_ENDPOINT         OpenAI-compatible base URL (default: https://api.openai.com/v1)
  SLATE_PROVIDER_MODEL            model id for OpenAI-compatible AI calls (default: gpt-4.1-mini)
  SLATE_SUBAGENT_DESIGNER_MODEL   optional model override for Prop/Env Designer sub-agent
  SLATE_SUBAGENT_CRITIC_MODEL     optional model override for Critic sub-agent
  SLATE_SUBAGENT_SCENE_MODEL      optional model override for Scene Director sub-agent
  SLATE_SUBAGENT_CHARACTER_MODEL  optional model override for Character Designer agent
  SLATE_SUBAGENT_FACIAL_MODEL     optional model override for Facial Acting agent
  SLATE_SUBAGENT_CHOREOGRAPHY_MODEL optional model override for Choreography agent
  SLATE_IMAGE_MODEL               optional OpenAI-compatible image model for UV texture painting
  SLATE_PROVIDER_API_KEY          required for remote HTTPS endpoints in live-capped mode
";

/// Compile-time probe that the Laravel Rust framework crate (0.3.0,
/// `database-sqlite`) is linked into this entry point.
#[allow(dead_code)]
fn framework_probe() {
    let _ = std::any::type_name::<laravel::Application>();
}

#[tokio::main]
async fn main() -> ExitCode {
    framework_probe();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("serve") => web_studio::serve(&args[1..]).await,
        Some("film") => run_film(&args[1..]).await,
        Some("smoke") => run_smoke().await,
        Some("papercraft") => papercraft_cli::run(&args[1..]).await,
        Some("produce") => last_drop::run(&args[1..]).await,
        Some(cmd @ ("start" | "inspect" | "cancel" | "resume")) => {
            production::run(cmd, &args[1..]).await
        }
        Some("--help") | Some("-h") | Some("help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("error: unknown command: {other}\n\n{USAGE}");
            ExitCode::from(2)
        }
        None => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

async fn run_smoke() -> ExitCode {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(e) => {
            // Config errors name the setting and never include secret values.
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let services = match wiring::wire_offline(&config).await {
        Ok(services) => services,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let request = match wiring::smoke_request() {
        Ok(request) => request,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    match slate_workflow::run_offline_smoke(
        &services.run_store,
        &services.artifacts,
        &services.roles,
        &request,
    )
    .await
    {
        Ok(summary) => {
            println!("run_id={}", summary.run_id.as_str());
            println!("artifact_hash={}", summary.artifact_hash.as_str());
            println!("verified_frame_count={}", summary.verified_frame_count);
            println!("mode={}", summary.mode);
            println!("paid_calls={}", summary.paid_calls);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: smoke failed: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run_film(args: &[String]) -> ExitCode {
    let mut title = String::new();
    let mut premise = String::new();
    let mut scene = String::new();
    let mut aspect = "16:9".to_string();
    let mut fps: u32 = 24;
    let mut duration_secs: u32 = 6;
    let mut storage_override: Option<PathBuf> = None;
    let mut mp4_out: Option<PathBuf> = None;
    let mut tier_str = "review".to_string();
    let mut width_opt: Option<u32> = None;
    let mut height_opt: Option<u32> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    title = v.clone();
                }
            }
            "--premise" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    premise = v.clone();
                }
            }
            "--scene" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    scene = v.clone();
                }
            }
            "--aspect" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    aspect = v.clone();
                }
            }
            "--fps" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    fps = v;
                }
            }
            "--duration-secs" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    duration_secs = v;
                }
            }
            "--storage" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    storage_override = Some(PathBuf::from(v));
                }
            }
            "--mp4" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    mp4_out = Some(PathBuf::from(v));
                }
            }
            "--tier" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    tier_str = v.to_lowercase();
                }
            }
            "--width" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    width_opt = Some(v);
                }
            }
            "--height" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    height_opt = Some(v);
                }
            }
            other => {
                eprintln!("error: unknown flag: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    if title.trim().is_empty() || premise.trim().is_empty() {
        eprintln!("error: --title and --premise are required");
        return ExitCode::from(2);
    }

    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: config invalid: {e}");
            return ExitCode::FAILURE;
        }
    };
    let default_storage = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join("Library/Application Support/SlateStudio"))
        .unwrap_or_else(|_| cfg.storage_dir.clone());
    let storage_dir = storage_override.unwrap_or(default_storage);
    let ai = web_studio::RuntimeAiConfig::from_config(&cfg);
    println!(
        "endpoint={} model={} storage={} fps={fps} duration={}s aspect={aspect}",
        ai.endpoint,
        ai.model,
        storage_dir.display(),
        duration_secs
    );
    let state = match web_studio::StudioState::open(
        storage_dir.clone(),
        web_studio::resolve_repo_root(),
        ai,
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to open StudioState: {e}");
            return ExitCode::FAILURE;
        }
    };

    let render_tier = match tier_str.as_str() {
        "master" => Some(slate_media::BlenderRenderTier::MasterCycles { samples: 24 }),
        "workbench" | "fast" | "realtime" => Some(slate_media::BlenderRenderTier::FastWorkbench),
        _ => Some(slate_media::BlenderRenderTier::ReviewEevee),
    };
    let resolution_override = match (width_opt, height_opt) {
        (Some(w), Some(h)) => Some((w, h)),
        _ if tier_str == "master" => Some((1280, 720)),
        _ => None,
    };

    let auto_scene = scene.trim().is_empty();
    let duration_frames = duration_secs.clamp(1, 30) * fps.clamp(12, 60);
    let pipeline = RustFilmPipeline::new(state.clone());
    let mut rx = pipeline.run(FilmPipelineRequest::NewFilm {
        title,
        premise,
        scene_prompt: scene,
        auto_scene,
        aspect_ratio: aspect,
        fps,
        duration_frames,
        render_tier,
        resolution_override,
    });

    let mut frame_count = 0u32;
    let mut done_ids: Option<(String, String, usize)> = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            OrchestratorEvent::Progress { step, total, label } => {
                println!("[{step}/{total}] {label}");
            }
            OrchestratorEvent::FrameReady { frame, path, .. } => {
                frame_count += 1;
                if frame == 0 || frame % 24 == 0 || frame + 1 == duration_frames {
                    println!("frame_ready={frame} path={}", path.display());
                }
            }
            OrchestratorEvent::Done {
                project_id,
                movie_id,
                scene_index,
                message,
            } => {
                println!(
                    "DONE project={project_id} movie={movie_id} scene_index={scene_index} frames={frame_count} msg={message}"
                );
                done_ids = Some((project_id, movie_id, scene_index));
                break;
            }
            OrchestratorEvent::Error(err) => {
                eprintln!("PIPELINE_ERROR: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let (Some(mp4_path), Some((pid, mid, sidx))) = (mp4_out, done_ids) {
        let scene_id = state.db.read().ok().and_then(|db| {
            db.projects
                .iter()
                .find(|p| p.id == pid)
                .and_then(|p| p.movies.iter().find(|m| m.id == mid))
                .and_then(|m| m.acts.first())
                .and_then(|a| a.scenes.get(sidx))
                .map(|s| s.id.clone())
        });
        if let Some(sid) = scene_id {
            let render_dir = RustFilmPipeline::scene_render_dir(&storage_dir, &pid, &mid, &sid);
            println!("render_dir={}", render_dir.display());
            if let Some(parent) = mp4_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let status = Command::new("ffmpeg")
                .args([
                    "-y",
                    "-framerate",
                    &fps.to_string(),
                    "-i",
                    &render_dir.join("frame_%06d.png").display().to_string(),
                    "-c:v",
                    "libx264",
                    "-crf",
                    "18",
                    "-pix_fmt",
                    "yuv420p",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-colorspace",
                    "bt709",
                    "-movflags",
                    "+faststart",
                    &mp4_path.display().to_string(),
                ])
                .status();
            match status {
                Ok(st) if st.success() => println!("mp4_out={}", mp4_path.display()),
                Ok(st) => eprintln!("warning: ffmpeg exited {st}"),
                Err(e) => eprintln!("warning: ffmpeg not run: {e}"),
            }
        }
    }

    ExitCode::SUCCESS
}
