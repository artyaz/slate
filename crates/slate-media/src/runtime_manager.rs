//! Managed local runtime auto-discovery for Slate Studio.
//!
//! Resolves Blender, compiled `soniqo/speech-swift`, HY-Motion 1.0, and UniMate
//! under `~/Library/Application Support/SlateStudio/runtime/` (plus macOS app
//! bundle resources, `/Applications/Blender.app`, `PATH`, and env overrides) so
//! the UI never asks the user for raw CLI paths or model filenames.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Discovered local engine locations.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RuntimePaths {
    pub runtime_root: PathBuf,
    pub blender_bin: Option<PathBuf>,
    pub speech_bin: Option<PathBuf>,
    pub hymotion_python: Option<PathBuf>,
    pub hymotion_repo: Option<PathBuf>,
    pub hymotion_model_dir: Option<PathBuf>,
    pub hoidiff_python: Option<PathBuf>,
    pub hoidiff_dir: Option<PathBuf>,
    pub unimate_dir: Option<PathBuf>,
    pub models_dir: PathBuf,
}

/// Calm high-level engine health snapshot exposed to GPUI Studio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub blender_ok: bool,
    pub blender_version: Option<String>,
    pub speech_swift_ok: bool,
    pub hymotion_ok: bool,
    pub hymotion_weights_ok: bool,
    pub unimate_ok: bool,
    pub summary_label: String,
}

/// Default managed runtime directory on macOS (or fallback on Linux/other).
pub fn default_runtime_root() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("SlateStudio")
            .join("runtime");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".slate-studio").join("runtime");
    }
    PathBuf::from("./runtime")
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn check_env_file(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_file())
}

fn check_env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

fn bundle_bin_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.parent()?.join("Resources").join("bin");
    dir.is_dir().then_some(dir)
}

/// Discover all local runtime binaries and directories.
pub fn discover_runtime_paths(root_override: Option<&Path>) -> RuntimePaths {
    let runtime_root = root_override
        .map(Path::to_path_buf)
        .unwrap_or_else(default_runtime_root);
    let models_dir = runtime_root.join("models");
    let bundle_bin = bundle_bin_dir();

    let blender_bin = check_env_file("SLATE_BLENDER_BIN")
        .or_else(|| {
            let p = PathBuf::from("/Applications/Blender.app/Contents/MacOS/Blender");
            p.is_file().then_some(p)
        })
        .or_else(|| find_in_path("blender"));

    let speech_bin = check_env_file("SLATE_SPEECH_BIN")
        .or_else(|| {
            let p = runtime_root.join("bin").join("speech");
            p.is_file().then_some(p)
        })
        .or_else(|| {
            bundle_bin
                .as_ref()
                .map(|b| b.join("speech"))
                .filter(|p| p.is_file())
        })
        .or_else(|| find_in_path("speech"));

    let hymotion_python = check_env_file("SLATE_HYMOTION_PYTHON").or_else(|| {
        let p = runtime_root.join("hymotion/.venv/bin/python");
        p.is_file().then_some(p)
    });

    let hymotion_repo = check_env_dir("SLATE_HYMOTION_DIR").or_else(|| {
        let p = runtime_root.join("hymotion/repo");
        p.is_dir().then_some(p)
    });

    let hymotion_model_dir = check_env_dir("SLATE_HYMOTION_MODEL_DIR").or_else(|| {
        for name in ["HY-Motion-1.0", "HY-Motion-1.0-Lite"] {
            let cand = models_dir.join(name);
            if cand.join("latest.ckpt").is_file() {
                return Some(cand);
            }
        }
        None
    });

    let hoidiff_python = check_env_file("SLATE_HOIDIFF_PYTHON").or_else(|| {
        let p = runtime_root.join("hoidiff/.venv/bin/python");
        p.is_file().then_some(p)
    });

    let hoidiff_dir = check_env_dir("SLATE_HOIDIFF_DIR").or_else(|| {
        let p = runtime_root.join("hoidiff/repo");
        p.is_dir().then_some(p)
    });

    let unimate_dir = check_env_dir("SLATE_UNIMATE_DIR").or_else(|| {
        let p = runtime_root.join("unimate/repo");
        p.is_dir().then_some(p)
    });

    RuntimePaths {
        runtime_root,
        blender_bin,
        speech_bin,
        hymotion_python,
        hymotion_repo,
        hymotion_model_dir,
        hoidiff_python,
        hoidiff_dir,
        unimate_dir,
        models_dir,
    }
}

/// Probe the discovered runtime paths and return a concise status summary.
pub fn inspect_runtime_status(paths: &RuntimePaths) -> RuntimeStatus {
    let blender_version = paths.blender_bin.as_ref().and_then(|bin| {
        let out = std::process::Command::new(bin)
            .arg("--version")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .map(|l| l.trim().to_string())
    });
    let blender_ok = blender_version.is_some();
    let speech_swift_ok = paths.speech_bin.as_ref().is_some_and(|p| p.is_file());
    let hymotion_ok = paths.hymotion_python.is_some() && paths.hymotion_repo.is_some();
    let hymotion_weights_ok = paths.hymotion_model_dir.is_some();
    let unimate_ok = paths.unimate_dir.is_some();

    let summary_label = if blender_ok && speech_swift_ok && hymotion_ok && hymotion_weights_ok {
        "All Local Engines Ready".to_string()
    } else if blender_ok && (speech_swift_ok || hymotion_ok) {
        let mut missing = Vec::new();
        if !speech_swift_ok {
            missing.push("lip-sync");
        }
        if !hymotion_ok {
            missing.push("body motion");
        } else if !hymotion_weights_ok {
            missing.push("motion weights");
        }
        format!("Ready (fallback for {})", missing.join(", "))
    } else if blender_ok {
        "Blender Ready (using built-in motion/lip-sync fallbacks)".to_string()
    } else {
        "Blender not detected — install Blender to render".to_string()
    };

    RuntimeStatus {
        blender_ok,
        blender_version,
        speech_swift_ok,
        hymotion_ok,
        hymotion_weights_ok,
        unimate_ok,
        summary_label,
    }
}
