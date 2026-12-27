//! `slate-app`: Laravel Rust entry point (CLI wiring only).
//!
//! Phase 1 drives `slate-workflow` in-process through a non-interactive CLI.
//! Laravel Rust durable workflow/queue execution is adopted only after a
//! later trial proves it. The offline application does not depend on that
//! decision. No domain rules live here.

use slate_app::config::Config;
use slate_app::last_drop;
use slate_app::papercraft_cli;
use slate_app::production;
use slate_app::web_studio;
use slate_app::wiring;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: slate-app <command>

Commands:
  serve [--host <addr>] [--port <port>] [--storage <dir>]
                         Launch the Laravel Rust Slate Filmmaking & Papercraft Web Studio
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
