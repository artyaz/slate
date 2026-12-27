//! Noninteractive Papercraft 3D asset, animation, scene composition, and
//! rendering CLI commands (`slate-app papercraft ...`).
//!
//! Replaces Blender for props, characters, environments, and animations:
//! - `template` / `paper` / `pack`: UV template PNG + uv_map.json + paper proof
//!   + animated glTF 2.0 `.glb` export (pure Rust, zero Blender).
//! - `render`: native Rust 3D Z-buffered Papercraft frame renderer (single
//!   spec, animated clip, 3-view orthographic review sheet, or full multi-asset
//!   `PapercraftScene` JSON).
//! - `generate`: runs the multi-agent `PapercraftStudio` (Designer sub-agent ->
//!   Builder + bounded Rust validation/repair -> Independent Critic sub-agent
//!   -> revision) against any configured OpenAI-compatible endpoint.
//! - `compose`: runs the Scene Director sub-agent over a folder of Papercraft
//!   assets (environments, props, characters) to compose a 9:16 animated scene
//!   and optionally render every frame to PNG.

use crate::config::Config;
use crate::wiring;
use serde_json::{json, Value};
use slate_agents::{
    AssetGenerationRequest, AssetKind, AvailableAssetSummary, SceneCompositionRequest,
    SceneDirectorPlan,
};
use slate_media::{
    analyze_orthographic_review, build_paint_brief, pack_bytes, paper_bytes,
    render_orthographic_review_png, render_scene_frame, render_spec_frame, template_bytes,
    AssetAnimationBinding, PapercraftScene, PapercraftSpec, PlacedAsset, SceneCamera, SceneLight,
    SceneLightKind, SceneNodeTrack, SceneTrackKeyframe, SceneTrackPath, UvMap,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const PAPERCRAFT_USAGE: &str = "\
Usage: slate-app papercraft <subcommand> [args]

Subcommands (offline / local Rust engine — zero Blender required):
  template <spec.json> <out_dir>
      Generate 1024x1024 uv_template.png, uv_map.json, and paint_brief.txt
  paper <spec.json> <out.png>
      Generate clean grain-textured paper proof PNG from spec palette
  pack <spec.json> <uv_map.json> <texture.png> <out.glb>
      Validate and pack an animated glTF 2.0 binary (.glb)
  render <spec_or_scene.json> --output <dir> [options]
      Render 3D Papercraft PNG frames natively in Rust (no Blender):
        --width <px>        output width (default: 540)
        --height <px>       output height (default: 960)
        --fps <n>           frames per second (default: 24)
        --frames <a:b>      half-open frame range [a, b) (default: 0:1)
        --clip <name>       animation clip to play for a single spec
        --texture <png>     optional custom painted PNG texture
        --review-sheet      also emit 3-view orthographic review_sheet.png

Subcommands (OpenAI-compatible AI + sub-agents — requires SLATE_RUN_MODE=live-capped):
  generate --kind <prop|character|environment> --prompt <text> --output <dir> [options]
      Run Designer -> Builder (Rust repair loop) -> Independent Critic -> GLB + renders:
        --style <text>      optional style notes
        --no-designer       skip Designer sub-agent
        --no-critic         skip Independent Critic sub-agent
        --paint-texture     also paint UV texture via SLATE_IMAGE_MODEL (/images/generations)
        --width <px>        preview width (default: 540)
        --height <px>       preview height (default: 960)
  compose --prompt <text> --assets <dir> --output <dir> [options]
      Run Scene Director sub-agent to compose environment/prop/character assets into a scene:
        --scene-id <id>     scene identifier (default: shot:1)
        --fps <n>           frames per second (default: 24)
        --frames <a:b>      half-open frame range [a, b) (default: 0:24)
        --width <px>        output width (default: 540)
        --height <px>       output height (default: 960)
        --render            render all frames to <output>/frames/frame_XXXXXX.png
";

pub async fn run(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("template") => cmd_template(&args[1..]),
        Some("paper") => cmd_paper(&args[1..]),
        Some("pack") => cmd_pack(&args[1..]),
        Some("render") => cmd_render(&args[1..]),
        Some("generate") => cmd_generate(&args[1..]).await,
        Some("compose") => cmd_compose(&args[1..]).await,
        Some("--help") | Some("-h") | Some("help") | None => {
            print!("{PAPERCRAFT_USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("error: unknown papercraft subcommand '{other}'\n\n{PAPERCRAFT_USAGE}");
            ExitCode::from(2)
        }
    }
}

fn cmd_template(args: &[String]) -> ExitCode {
    let [spec_path, out_dir] = args else {
        eprintln!("usage: slate-app papercraft template <spec.json> <out_dir>");
        return ExitCode::from(2);
    };
    let raw = match fs::read(spec_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: cannot read {spec_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (png, map_bytes) = match template_bytes(&raw) {
        Ok(res) => res,
        Err(e) => {
            eprintln!("error: template generation failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let dir = Path::new(out_dir);
    if let Err(e) = fs::create_dir_all(dir) {
        eprintln!("error: cannot create {}: {e}", dir.display());
        return ExitCode::FAILURE;
    }
    let spec: PapercraftSpec = serde_json::from_slice(&raw).unwrap_or_default();
    let map: UvMap = serde_json::from_slice(&map_bytes).unwrap_or_default();
    let brief = build_paint_brief(&spec, &map, false);
    if let Err(e) = fs::write(dir.join("uv_template.png"), png)
        .and_then(|_| fs::write(dir.join("uv_map.json"), map_bytes))
        .and_then(|_| fs::write(dir.join("paint_brief.txt"), brief))
    {
        eprintln!("error: failed writing template outputs: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "{}",
        json!({
            "status": "ok",
            "uv_template": dir.join("uv_template.png"),
            "uv_map": dir.join("uv_map.json"),
            "paint_brief": dir.join("paint_brief.txt"),
            "islands": map.len()
        })
    );
    ExitCode::SUCCESS
}

fn cmd_paper(args: &[String]) -> ExitCode {
    let [spec_path, out_path] = args else {
        eprintln!("usage: slate-app papercraft paper <spec.json> <out.png>");
        return ExitCode::from(2);
    };
    let raw = match fs::read(spec_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: cannot read {spec_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let png = match paper_bytes(&raw) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: paper proof failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(parent) = Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    if let Err(e) = fs::write(out_path, &png) {
        eprintln!("error: failed writing {out_path}: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "{}",
        json!({"status": "ok", "paper_png": out_path, "bytes": png.len()})
    );
    ExitCode::SUCCESS
}

fn cmd_pack(args: &[String]) -> ExitCode {
    let [spec_path, uv_path, tex_path, out_path] = args else {
        eprintln!(
            "usage: slate-app papercraft pack <spec.json> <uv_map.json> <texture.png> <out.glb>"
        );
        return ExitCode::from(2);
    };
    let spec_bytes = match fs::read(spec_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: cannot read {spec_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let uv_bytes = match fs::read(uv_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: cannot read {uv_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let tex_bytes = match fs::read(tex_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: cannot read {tex_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let glb = match pack_bytes(&spec_bytes, &uv_bytes, &tex_bytes) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: GLB pack failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(parent) = Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    if let Err(e) = fs::write(out_path, &glb) {
        eprintln!("error: failed writing {out_path}: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "{}",
        json!({"status": "ok", "glb": out_path, "bytes": glb.len()})
    );
    ExitCode::SUCCESS
}

fn parse_frame_range(raw: &str) -> Result<(i64, i64), String> {
    if let Some((a, b)) = raw.split_once(':') {
        let start: i64 = a
            .parse()
            .map_err(|_| format!("invalid start frame in '{raw}'"))?;
        let end: i64 = b
            .parse()
            .map_err(|_| format!("invalid end frame in '{raw}'"))?;
        if end <= start {
            return Err(format!("frame range '{raw}' must satisfy end > start"));
        }
        Ok((start, end))
    } else {
        let single: i64 = raw
            .parse()
            .map_err(|_| format!("invalid frame number '{raw}'"))?;
        Ok((single, single + 1))
    }
}

fn parse_opts(args: &[String]) -> Result<(Vec<String>, BTreeMap<String, String>), String> {
    let mut positional = Vec::new();
    let mut flags = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if let Some(rest) = arg.strip_prefix("--") {
            if let Some((k, v)) = rest.split_once('=') {
                flags.insert(k.to_string(), v.to_string());
            } else if matches!(
                rest,
                "review-sheet" | "no-designer" | "no-critic" | "paint-texture" | "render"
            ) {
                flags.insert(rest.to_string(), "true".to_string());
            } else {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| format!("flag --{rest} requires a value"))?;
                flags.insert(rest.to_string(), val.clone());
            }
        } else {
            positional.push(arg.clone());
        }
        i += 1;
    }
    Ok((positional, flags))
}

fn cmd_render(args: &[String]) -> ExitCode {
    let (positional, flags) = match parse_opts(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let Some(input_path) = positional.first() else {
        eprintln!("usage: slate-app papercraft render <spec_or_scene.json> --output <dir>");
        return ExitCode::from(2);
    };
    let Some(out_dir) = flags.get("output") else {
        eprintln!("error: missing required --output <dir>");
        return ExitCode::from(2);
    };
    let width: u32 = flags
        .get("width")
        .and_then(|v| v.parse().ok())
        .unwrap_or(540);
    let height: u32 = flags
        .get("height")
        .and_then(|v| v.parse().ok())
        .unwrap_or(960);
    let fps: u32 = flags.get("fps").and_then(|v| v.parse().ok()).unwrap_or(24);
    let (start_frame, end_frame) = match flags.get("frames") {
        Some(spec) => match parse_frame_range(spec) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        },
        None => (0, 1),
    };
    let texture = match flags.get("texture") {
        Some(p) => match fs::read(p) {
            Ok(b) => Some(b),
            Err(e) => {
                eprintln!("error: cannot read texture {p}: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let raw = match fs::read(input_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: cannot read {input_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let out = Path::new(out_dir);
    if let Err(e) = fs::create_dir_all(out) {
        eprintln!("error: cannot create {}: {e}", out.display());
        return ExitCode::FAILURE;
    }

    let raw_val: Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: invalid JSON in {input_path}: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut rendered_files = Vec::new();
    if raw_val.get("assets").is_some() && raw_val.get("camera").is_some() {
        let mut scene: PapercraftScene = match serde_json::from_value(raw_val) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: invalid PapercraftScene JSON: {e}");
                return ExitCode::FAILURE;
            }
        };
        if flags.contains_key("width") {
            scene.width_px = width;
        }
        if flags.contains_key("height") {
            scene.height_px = height;
        }
        let (f0, f1) = if flags.contains_key("frames") {
            (start_frame, end_frame)
        } else {
            (scene.frame_start, scene.frame_end)
        };
        for f in f0..f1 {
            let png = match render_scene_frame(&scene, f) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("error: render failed at frame {f}: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let path = out.join(format!("frame_{f:06}.png"));
            if let Err(e) = fs::write(&path, png) {
                eprintln!("error: failed writing {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
            rendered_files.push(path);
        }
    } else {
        let spec: PapercraftSpec = match serde_json::from_value(raw_val) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: invalid PapercraftSpec JSON: {e}");
                return ExitCode::FAILURE;
            }
        };
        let clip = flags
            .get("clip")
            .cloned()
            .or_else(|| spec.available_clips().into_iter().next());
        for f in start_frame..end_frame {
            let time_secs = (f - start_frame) as f32 / fps.max(1) as f32;
            let png = match render_spec_frame(
                &spec,
                texture.as_deref(),
                clip.as_deref(),
                time_secs,
                width,
                height,
                None,
            ) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("error: render failed at frame {f}: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let path = out.join(format!("frame_{f:06}.png"));
            if let Err(e) = fs::write(&path, png) {
                eprintln!("error: failed writing {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
            rendered_files.push(path);
        }
        if flags.contains_key("review-sheet") {
            let sheet = match render_orthographic_review_png(
                &spec,
                texture.as_deref(),
                clip.as_deref(),
                0.0,
                (width / 2).max(160),
                (height / 2).max(240),
            ) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("error: review sheet render failed: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let _ = fs::write(out.join("review_sheet.png"), sheet);
        }
    }

    println!(
        "{}",
        json!({
            "status": "ok",
            "renderer": "papercraft",
            "frames_rendered": rendered_files.len(),
            "output_dir": out
        })
    );
    ExitCode::SUCCESS
}

async fn cmd_generate(args: &[String]) -> ExitCode {
    let (_, flags) = match parse_opts(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let kind = match flags.get("kind").map(String::as_str) {
        Some("prop") => AssetKind::Prop,
        Some("character") => AssetKind::Character,
        Some("environment") => AssetKind::Environment,
        _ => {
            eprintln!("error: --kind must be one of: prop | character | environment");
            return ExitCode::from(2);
        }
    };
    let Some(prompt) = flags.get("prompt") else {
        eprintln!("error: missing required --prompt <text>");
        return ExitCode::from(2);
    };
    let Some(out_dir) = flags.get("output") else {
        eprintln!("error: missing required --output <dir>");
        return ExitCode::from(2);
    };
    let width: u32 = flags
        .get("width")
        .and_then(|v| v.parse().ok())
        .unwrap_or(540);
    let height: u32 = flags
        .get("height")
        .and_then(|v| v.parse().ok())
        .unwrap_or(960);

    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let studio = match wiring::wire_papercraft_studio(&config) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut req = AssetGenerationRequest::new(kind, prompt);
    if let Some(style) = flags.get("style") {
        req.style_notes = style.clone();
    }
    if flags.contains_key("no-designer") {
        req.enable_design_subagent = false;
    }
    if flags.contains_key("no-critic") {
        req.enable_critic_subagent = false;
    }

    let generated = match studio
        .generate_asset(&req, |raw_json| {
            let spec: PapercraftSpec =
                serde_json::from_str(raw_json).map_err(|e| format!("JSON parse error: {e}"))?;
            spec.validate_standalone().map_err(|e| e.to_string())?;
            let review =
                analyze_orthographic_review(&spec, None, 0.0).map_err(|e| e.to_string())?;
            serde_json::to_string_pretty(&review).map_err(|e| e.to_string())
        })
        .await
    {
        Ok(res) => res,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let out = Path::new(out_dir);
    if let Err(e) = fs::create_dir_all(out) {
        eprintln!("error: cannot create {}: {e}", out.display());
        return ExitCode::FAILURE;
    }

    let raw_bytes = generated.spec_json.as_bytes();
    let (uv_png, uv_map_bytes) = match template_bytes(raw_bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: template generation failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let paper_png = match paper_bytes(raw_bytes) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: paper proof failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let spec: PapercraftSpec = serde_json::from_slice(raw_bytes).expect("validated spec");
    let map: UvMap = serde_json::from_slice(&uv_map_bytes).expect("valid uv map");
    let paint_brief = build_paint_brief(&spec, &map, false);

    // Optionally paint UV texture via OpenAI-compatible /images/generations.
    let mut final_texture = paper_png.clone();
    if flags.contains_key("paint-texture") {
        if let Some(image_model) = config.image_model.as_deref() {
            if let Ok(client) = wiring::wire_openai_llm(&config, None) {
                if let Ok(painted) = client
                    .generate_image_png(image_model, &paint_brief, "1024x1024")
                    .await
                {
                    let _ = fs::write(out.join("painted_texture.png"), &painted);
                    final_texture = painted;
                }
            }
        }
    }

    let glb = match pack_bytes(raw_bytes, &uv_map_bytes, &final_texture) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: GLB pack failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let preview_png =
        render_spec_frame(&spec, Some(&final_texture), None, 0.0, width, height, None)
            .unwrap_or_default();
    let review_sheet = render_orthographic_review_png(
        &spec,
        Some(&final_texture),
        None,
        0.0,
        (width / 2).max(160),
        (height / 2).max(240),
    )
    .unwrap_or_default();

    let report = json!({
        "status": "ok",
        "kind": kind.as_str(),
        "title": spec.title,
        "parts": spec.parts.len(),
        "islands": map.len(),
        "clips": spec.available_clips(),
        "build_attempts": generated.build_attempts,
        "revised_after_critique": generated.revised_after_critique,
        "models_used": generated.models_used,
        "usage": {
            "input_tokens": generated.total_input_tokens,
            "output_tokens": generated.total_output_tokens
        },
        "design_study": generated.design_study,
        "critic_report": generated.critic_report
    });

    if let Err(e) = fs::write(out.join("spec.json"), &generated.spec_json)
        .and_then(|_| fs::write(out.join("uv_template.png"), &uv_png))
        .and_then(|_| fs::write(out.join("uv_map.json"), &uv_map_bytes))
        .and_then(|_| fs::write(out.join("paper.png"), &paper_png))
        .and_then(|_| fs::write(out.join("paint_brief.txt"), &paint_brief))
        .and_then(|_| fs::write(out.join("model.glb"), &glb))
        .and_then(|_| fs::write(out.join("preview.png"), &preview_png))
        .and_then(|_| fs::write(out.join("review_sheet.png"), &review_sheet))
        .and_then(|_| {
            fs::write(
                out.join("report.json"),
                serde_json::to_string_pretty(&report).unwrap_or_default(),
            )
        })
    {
        eprintln!("error: failed writing generated outputs: {e}");
        return ExitCode::FAILURE;
    }

    println!("{report}");
    ExitCode::SUCCESS
}

type AssetSpecMap = BTreeMap<String, (PapercraftSpec, Option<Vec<u8>>)>;

struct SceneFrameSpec<'a> {
    scene_id: &'a str,
    fps: u32,
    frame_start: i64,
    frame_end: i64,
    width_px: u32,
    height_px: u32,
}

fn load_assets_from_dir(dir: &Path) -> Result<(Vec<AvailableAssetSummary>, AssetSpecMap), String> {
    let mut summaries = Vec::new();
    let mut specs = BTreeMap::new();
    let entries =
        fs::read_dir(dir).map_err(|e| format!("cannot read assets dir {}: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    paths.sort();

    for path in paths {
        let spec_file = if path.is_dir() {
            let candidate = path.join("spec.json");
            if candidate.is_file() {
                candidate
            } else {
                continue;
            }
        } else if path.extension().and_then(|s| s.to_str()) == Some("json") {
            path.clone()
        } else {
            continue;
        };
        let raw = match fs::read(&spec_file) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let Ok(spec) = serde_json::from_slice::<PapercraftSpec>(&raw) else {
            continue;
        };
        if spec.validate_standalone().is_err() {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("asset")
            .to_string();
        let kind = match spec.design.as_ref().map(|d| d.kind.as_str()) {
            Some("human" | "creature") => AssetKind::Character,
            Some("environment") => AssetKind::Environment,
            _ => AssetKind::Prop,
        };
        let tex = path
            .is_dir()
            .then(|| path.join("painted_texture.png"))
            .and_then(|p| fs::read(p).ok());
        let review = analyze_orthographic_review(&spec, None, 0.0).ok();
        let bounds = review
            .and_then(|r| {
                r.views
                    .first()
                    .map(|v| format!("{:.2}w x {:.2}h", v.total_width, v.total_height))
            })
            .unwrap_or_else(|| "unknown".to_string());
        summaries.push(AvailableAssetSummary {
            asset_id: stem.clone(),
            kind,
            title: if spec.title.is_empty() {
                stem.clone()
            } else {
                spec.title.clone()
            },
            available_clips: spec.available_clips(),
            approximate_bounds: bounds,
        });
        specs.insert(stem, (spec, tex));
    }
    Ok((summaries, specs))
}

fn plan_to_scene(
    frame_spec: &SceneFrameSpec<'_>,
    plan: &SceneDirectorPlan,
    specs: &AssetSpecMap,
) -> Result<PapercraftScene, String> {
    let mut assets = Vec::new();
    for p in &plan.placements {
        let (spec, tex) = specs
            .get(&p.asset_id)
            .ok_or_else(|| format!("placement references unknown asset_id '{}'", p.asset_id))?;
        let animation = p.active_clip.as_ref().map(|clip| AssetAnimationBinding {
            clip: clip.clone(),
            start_frame: p.clip_start_frame,
            speed: if p.clip_speed > 0.0 {
                p.clip_speed
            } else {
                1.0
            },
            loop_clip: p.loop_clip,
        });
        assets.push(PlacedAsset {
            asset_id: p.asset_id.clone(),
            role: p.role.clone(),
            spec: spec.clone(),
            texture_png: tex.clone(),
            position: p.position,
            rotation_deg: p.rotation_deg,
            scale: p.scale,
            animation,
        });
    }
    let lights = plan
        .lights
        .iter()
        .map(|l| SceneLight {
            light_id: l.light_id.clone(),
            kind: if l.kind.eq_ignore_ascii_case("directional") {
                SceneLightKind::Directional
            } else {
                SceneLightKind::Point
            },
            position: l.position,
            color_hex: l.color_hex.clone(),
            intensity: l.intensity,
        })
        .collect();
    let tracks = plan
        .tracks
        .iter()
        .map(|t| {
            let path = match t.path.as_str() {
                "rotation" => SceneTrackPath::Rotation,
                "scale" => SceneTrackPath::Scale,
                _ => SceneTrackPath::Position,
            };
            SceneNodeTrack {
                asset_id: t.asset_id.clone(),
                path,
                keyframes: t
                    .keyframes
                    .iter()
                    .map(|k| SceneTrackKeyframe {
                        frame: k.frame,
                        value: k.value,
                    })
                    .collect(),
            }
        })
        .collect();

    let scene = PapercraftScene {
        scene_id: frame_spec.scene_id.to_string(),
        fps: frame_spec.fps,
        frame_start: frame_spec.frame_start,
        frame_end: frame_spec.frame_end,
        width_px: frame_spec.width_px,
        height_px: frame_spec.height_px,
        background_hex: plan.background_hex.clone(),
        camera: SceneCamera {
            position: plan.camera_position,
            target: plan.camera_target,
            lens_mm: plan.camera_lens_mm,
            sensor_width_mm: 36.0,
            clip_start: 0.05,
            clip_end: 200.0,
        },
        lights,
        assets,
        tracks,
        terrain: None,
    };
    scene.validate().map_err(|e| e.to_string())?;
    Ok(scene)
}

async fn cmd_compose(args: &[String]) -> ExitCode {
    let (_, flags) = match parse_opts(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let Some(prompt) = flags.get("prompt") else {
        eprintln!("error: missing required --prompt <text>");
        return ExitCode::from(2);
    };
    let Some(assets_dir) = flags.get("assets") else {
        eprintln!("error: missing required --assets <dir>");
        return ExitCode::from(2);
    };
    let Some(out_dir) = flags.get("output") else {
        eprintln!("error: missing required --output <dir>");
        return ExitCode::from(2);
    };
    let scene_id = flags
        .get("scene-id")
        .cloned()
        .unwrap_or_else(|| "shot:1".to_string());
    let fps: u32 = flags.get("fps").and_then(|v| v.parse().ok()).unwrap_or(24);
    let width: u32 = flags
        .get("width")
        .and_then(|v| v.parse().ok())
        .unwrap_or(540);
    let height: u32 = flags
        .get("height")
        .and_then(|v| v.parse().ok())
        .unwrap_or(960);
    let (frame_start, frame_end) = match flags.get("frames") {
        Some(raw) => match parse_frame_range(raw) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        },
        None => (0, 24),
    };

    let (summaries, specs) = match load_assets_from_dir(Path::new(assets_dir)) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if summaries.is_empty() {
        eprintln!("error: no valid Papercraft specs found in {assets_dir}");
        return ExitCode::FAILURE;
    }

    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let studio = match wiring::wire_papercraft_studio(&config) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let req = SceneCompositionRequest {
        scene_id: scene_id.clone(),
        prompt: prompt.clone(),
        fps,
        frame_start,
        frame_end,
        width_px: width,
        height_px: height,
        available_assets: summaries,
        max_repair_attempts: 2,
    };

    let frame_spec = SceneFrameSpec {
        scene_id: &scene_id,
        fps,
        frame_start,
        frame_end,
        width_px: width,
        height_px: height,
    };

    let composed = match studio
        .compose_scene(&req, |plan| {
            plan_to_scene(&frame_spec, plan, &specs).map(|_| ())
        })
        .await
    {
        Ok(res) => res,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let scene = plan_to_scene(&frame_spec, &composed.plan, &specs).expect("validated scene");

    let out = Path::new(out_dir);
    if let Err(e) = fs::create_dir_all(out) {
        eprintln!("error: cannot create {}: {e}", out.display());
        return ExitCode::FAILURE;
    }
    let scene_json = serde_json::to_string_pretty(&scene).unwrap_or_default();
    if let Err(e) = fs::write(out.join("scene.json"), &scene_json) {
        eprintln!("error: failed writing scene.json: {e}");
        return ExitCode::FAILURE;
    }

    let mut frames_rendered = 0usize;
    if flags.contains_key("render") {
        let frames_dir = out.join("frames");
        let _ = fs::create_dir_all(&frames_dir);
        for f in scene.frame_start..scene.frame_end {
            match render_scene_frame(&scene, f) {
                Ok(png) => {
                    if let Err(e) = fs::write(frames_dir.join(format!("frame_{f:06}.png")), png) {
                        eprintln!("error: failed writing frame {f}: {e}");
                        return ExitCode::FAILURE;
                    }
                    frames_rendered += 1;
                }
                Err(e) => {
                    eprintln!("error: failed rendering frame {f}: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    println!(
        "{}",
        json!({
            "status": "ok",
            "scene_id": scene.scene_id,
            "scene_json": out.join("scene.json"),
            "assets_placed": scene.assets.len(),
            "frames_rendered": frames_rendered,
            "model_used": composed.model_used,
            "usage": {
                "input_tokens": composed.total_input_tokens,
                "output_tokens": composed.total_output_tokens
            }
        })
    );
    ExitCode::SUCCESS
}
