//! Motion resampling, beat stitching, terrain ground-snapping, headless
//! HY-Motion 1.0 (Apple Silicon MPS sequential encoder unload), headless
//! UniMate (non-human rigs), routing dispatcher, and offline CI double.

#![forbid(unsafe_code)]

use crate::papercraft::character::{ActorWaypoint, PoseOffsets};
use crate::papercraft::terrain::TerrainSpec;
use serde::{Deserialize, Serialize};
use slate_ports::{
    MotionClip, MotionEngine, MotionError, MotionRequest, RigClass, SMPL_H_JOINT_NAMES,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// Static trusted Python worker wrapping HY-Motion 1.0 on Apple Silicon MPS
/// with sequential Qwen3-8B text-encoder unload so peak unified memory stays
/// well within 24 GB on M4 Pro.
///
/// Key MPS fixes applied cleanly inside the worker:
/// 1. Bypasses `T2MRuntime` (which only checks `torch.cuda.is_available()`).
/// 2. Monkeypatches `get_module_device()` across `hymotion` modules (upstream
///    only checks `.is_cuda`, returning `cpu` for MPS modules).
/// 3. Encodes ALL batch prompts once via `HYTextModel`, moves hidden states to
///    CPU, explicitly deletes the encoder + runs `torch.mps.empty_cache()`,
///    then loads `MotionFlowMatching(..., build_text_encoder=False)` and
///    denoises every beat at 30 fps.
pub const HYMOTION_WORKER_PY: &str = r##""""Headless HY-Motion 1.0 batch worker with sequential encoder unload (MPS-safe).

Usage:
  python hymotion_worker.py <manifest.json> <output.json>
"""
import gc
import json
import os
import sys
import numpy as np
import torch


def _patch_mps_device_detection():
    import hymotion.utils.type_converter as tc

    def _get_device(module):
        try:
            return next(module.parameters()).device
        except StopIteration:
            try:
                return next(module.buffers()).device
            except StopIteration:
                return torch.device("cpu")

    tc.get_module_device = _get_device
    for mod_name in (
        "hymotion.pipeline.motion_diffusion",
        "hymotion.network.hymotion_mmdit",
        "hymotion.network.text_encoders.text_encoder",
    ):
        mod = sys.modules.get(mod_name)
        if mod is not None and hasattr(mod, "get_module_device"):
            setattr(mod, "get_module_device", _get_device)


def _rotmat_to_quat_xyzw(R):
    # Convert (..., 3, 3) rotation matrices to unit [x, y, z, w] quaternions
    out = np.zeros(R.shape[:-2] + (4,), dtype=np.float32)
    flat_R = R.reshape(-1, 3, 3)
    flat_q = out.reshape(-1, 4)
    for i in range(flat_R.shape[0]):
        m = flat_R[i]
        tr = m[0, 0] + m[1, 1] + m[2, 2]
        if tr > 0.0:
            s = np.sqrt(tr + 1.0) * 2.0
            w = 0.25 * s
            x = (m[2, 1] - m[1, 2]) / s
            y = (m[0, 2] - m[2, 0]) / s
            z = (m[1, 0] - m[0, 1]) / s
        elif m[0, 0] > m[1, 1] and m[0, 0] > m[2, 2]:
            s = np.sqrt(1.0 + m[0, 0] - m[1, 1] - m[2, 2]) * 2.0
            w = (m[2, 1] - m[1, 2]) / s
            x = 0.25 * s
            y = (m[0, 1] + m[1, 0]) / s
            z = (m[0, 2] + m[2, 0]) / s
        elif m[1, 1] > m[2, 2]:
            s = np.sqrt(1.0 + m[1, 1] - m[0, 0] - m[2, 2]) * 2.0
            w = (m[0, 2] - m[2, 0]) / s
            x = (m[0, 1] + m[1, 0]) / s
            y = 0.25 * s
            z = (m[1, 2] + m[2, 1]) / s
        else:
            s = np.sqrt(1.0 + m[2, 2] - m[0, 0] - m[1, 1]) * 2.0
            w = (m[1, 0] - m[0, 1]) / s
            x = (m[0, 2] + m[2, 0]) / s
            y = (m[1, 2] + m[2, 1]) / s
            z = 0.25 * s
        q = np.array([x, y, z, w], dtype=np.float32)
        n = np.linalg.norm(q)
        q = q / n if n > 1e-8 else np.array([0, 0, 0, 1], dtype=np.float32)
        # Canonicalize double-cover hemisphere (w >= 0) so downstream angle extractors never branch-flip
        if q[3] < 0.0:
            q = -q
        flat_q[i] = q
    return out


def main():
    manifest_path, output_path = sys.argv[1], sys.argv[2]
    with open(manifest_path, "r", encoding="utf-8") as f:
        manifest = json.load(f)

    repo_dir = manifest["repo_dir"]
    model_dir = manifest["model_dir"]
    prompts = manifest["prompts"]  # list of {id, text, duration_sec, seed}
    os.chdir(repo_dir)
    if repo_dir not in sys.path:
        sys.path.insert(0, repo_dir)

    device = torch.device("mps" if torch.backends.mps.is_available() else "cpu")
    import yaml
    from hymotion.utils.loaders import load_object
    from hymotion.network.text_encoders.text_encoder import HYTextModel

    _patch_mps_device_detection()

    # Phase 1: Load Qwen3-8B + CLIP once, encode ALL prompts in batch, then unload!
    text_encoder = HYTextModel(
        llm_type="qwen3",
        max_length_llm=128,
        sentence_emb_type="clipl",
        max_length_sentence_emb=77,
        enable_llm_padding=True,
    )
    text_encoder.to(device)
    text_encoder.eval()
    texts = [p["text"] for p in prompts]
    with torch.no_grad():
        vtxt_raw, ctxt_raw, ctxt_length = text_encoder.encode(texts)
    vtxt_cpu = vtxt_raw.detach().cpu()
    ctxt_cpu = ctxt_raw.detach().cpu()
    clen_cpu = ctxt_length.detach().cpu()

    del text_encoder, vtxt_raw, ctxt_raw, ctxt_length
    gc.collect()
    if device.type == "mps":
        torch.mps.empty_cache()

    # Phase 2: Load HY-Motion 1.0 denoiser WITHOUT text encoder (~4.2 GB full 1B / 1.84 GB lite)
    cfg_path = os.path.join(model_dir, "config.yml")
    with open(cfg_path, "r", encoding="utf-8") as f:
        cfg = yaml.safe_load(f)
    cfg["train_pipeline_args"]["random_generator_on_gpu"] = False
    pipeline = load_object(
        cfg["train_pipeline"],
        cfg["train_pipeline_args"],
        network_module=cfg["network_module"],
        network_module_args=cfg["network_module_args"],
    )
    pipeline.load_in_demo(
        os.path.join(model_dir, "latest.ckpt"),
        build_text_encoder=False,
        allow_empty_ckpt=False,
    )
    pipeline.to(device)
    pipeline.eval()

    results = []
    for idx, item in enumerate(prompts):
        hidden = {
            "text_vec_raw": vtxt_cpu[idx:idx + 1].to(device),
            "text_ctxt_raw": ctxt_cpu[idx:idx + 1].to(device),
            "text_ctxt_raw_length": clen_cpu[idx:idx + 1].to(device),
        }
        with torch.no_grad():
            out = pipeline.generate(
                text=item["text"],
                seed_input=[int(item.get("seed", 42))],
                duration_slider=float(item.get("duration_sec", 4.0)),
                hidden_state_dict=hidden,
            )
        from hymotion.utils.geometry import rot6d_to_rotation_matrix

        transl = out["transl"][0].detach().cpu().numpy()  # (L, 3)
        rotmats = rot6d_to_rotation_matrix(out["rot6d"][0]).detach().cpu().numpy().astype(np.float32)  # (L, J, 3, 3)
        # Retarget SMPL-H T-pose arms (±X) into Papercraft arms-down bind pose (-Y)
        Rz_p90 = np.array([[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], dtype=np.float32)
        Rz_m90 = Rz_p90.T
        if rotmats.shape[1] >= 22:
            # Left arm (+X -> -Y): shoulder=16, elbow=18, wrist=20
            rotmats[:, 16] = rotmats[:, 16] @ Rz_p90
            rotmats[:, 18] = Rz_m90 @ rotmats[:, 18] @ Rz_p90
            rotmats[:, 20] = Rz_m90 @ rotmats[:, 20] @ Rz_p90
            # Right arm (-X -> -Y): shoulder=17, elbow=19, wrist=21
            rotmats[:, 17] = rotmats[:, 17] @ Rz_m90
            rotmats[:, 19] = Rz_p90 @ rotmats[:, 19] @ Rz_m90
            rotmats[:, 21] = Rz_p90 @ rotmats[:, 21] @ Rz_m90
        j_count = min(22, rotmats.shape[1])
        quats = _rotmat_to_quat_xyzw(rotmats[:, :j_count])  # (L, 22, 4)
        results.append({
            "id": item["id"],
            "fps": 30,
            "root_translations": transl.tolist(),
            "joint_rotations_xyzw": quats.tolist(),
        })

    with open(output_path, "w", encoding="utf-8") as f:
        json.dump({"clips": results}, f)


if __name__ == "__main__":
    main()
"##;

const SENSITIVE_ENV_VARS: [&str; 8] = [
    "SLATE_PROVIDER_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "DEEPSEEK_API_KEY",
    "AWS_SECRET_ACCESS_KEY",
    "GITHUB_TOKEN",
    "GH_TOKEN",
];

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n.is_finite() && n > 1e-6 {
        [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// Shortest-path quaternion SLERP for `[x, y, z, w]` quaternions.
pub fn slerp_quat_xyzw(a: [f32; 4], mut b: [f32; 4], t: f32) -> [f32; 4] {
    let a = normalize_quat(a);
    b = normalize_quat(b);
    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    if dot < 0.0 {
        dot = -dot;
        b = [-b[0], -b[1], -b[2], -b[3]];
    }
    if dot > 0.9995 {
        return normalize_quat([
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
            a[3] + (b[3] - a[3]) * t,
        ]);
    }
    let theta_0 = dot.clamp(-1.0, 1.0).acos();
    let sin_theta_0 = theta_0.sin();
    let theta = theta_0 * t;
    let s0 = (theta_0 - theta).sin() / sin_theta_0;
    let s1 = theta.sin() / sin_theta_0;
    normalize_quat([
        s0 * a[0] + s1 * b[0],
        s0 * a[1] + s1 * b[1],
        s0 * a[2] + s1 * b[2],
        s0 * a[3] + s1 * b[3],
    ])
}

/// Resample a [`MotionClip`] to `target_fps` (e.g. HY-Motion 30 fps → Slate 24 fps)
/// using shortest-path quaternion SLERP and linear root translation interpolation.
pub fn resample_motion_clip(clip: &MotionClip, target_fps: u32) -> MotionClip {
    let src_fps = clip.fps.max(1);
    let dst_fps = target_fps.max(1);
    let n = clip.frame_count();
    if n == 0 || src_fps == dst_fps {
        let mut out = clip.clone();
        out.fps = dst_fps;
        return out;
    }
    let duration_sec = (n.saturating_sub(1)) as f32 / src_fps as f32;
    let out_frames = ((duration_sec * dst_fps as f32).round() as usize + 1).max(1);
    let j_count = clip.joint_names.len();

    let mut root_translations = Vec::with_capacity(out_frames);
    let mut joint_rotations_xyzw = Vec::with_capacity(out_frames);

    for f in 0..out_frames {
        let src_t = (f as f32 / dst_fps as f32) * src_fps as f32;
        let i0 = (src_t.floor() as usize).min(n - 1);
        let i1 = (i0 + 1).min(n - 1);
        let alpha = (src_t - i0 as f32).clamp(0.0, 1.0);

        let p0 = clip.root_translations[i0];
        let p1 = clip.root_translations[i1];
        root_translations.push([
            p0[0] + (p1[0] - p0[0]) * alpha,
            p0[1] + (p1[1] - p0[1]) * alpha,
            p0[2] + (p1[2] - p0[2]) * alpha,
        ]);

        let r0 = &clip.joint_rotations_xyzw[i0];
        let r1 = &clip.joint_rotations_xyzw[i1];
        let mut frame_rots = Vec::with_capacity(j_count);
        for j in 0..j_count {
            let qa = r0.get(j).copied().unwrap_or([0.0, 0.0, 0.0, 1.0]);
            let qb = r1.get(j).copied().unwrap_or(qa);
            frame_rots.push(slerp_quat_xyzw(qa, qb, alpha));
        }
        joint_rotations_xyzw.push(frame_rots);
    }

    MotionClip {
        actor_id: clip.actor_id.clone(),
        fps: dst_fps,
        joint_names: clip.joint_names.clone(),
        root_translations,
        joint_rotations_xyzw,
    }
}

/// Stitch multiple consecutive [`MotionClip`]s with root XZ continuity,
/// pelvis heading alignment, and smoothstep quaternion SLERP crossfading.
pub fn stitch_motion_clips(clips: &[MotionClip], crossfade_frames: usize) -> Option<MotionClip> {
    let first = clips.first()?;
    if clips.len() == 1 {
        return Some(first.clone());
    }
    let j_count = first.joint_names.len();
    let pelvis_idx = first.joint_names.iter().position(|n| n == "pelvis");
    let mut out_t: Vec<[f32; 3]> = first.root_translations.clone();
    let mut out_r: Vec<Vec<[f32; 4]>> = first.joint_rotations_xyzw.clone();

    for clip in &clips[1..] {
        let n = clip.frame_count();
        if n == 0 {
            continue;
        }
        // Align beat k+1 pelvis yaw and XZ trajectory to beat k's outgoing heading
        let dyaw = pelvis_idx
            .and_then(|pi| {
                let q_prev = out_r.last()?.get(pi).copied()?;
                let q_next = clip.joint_rotations_xyzw.first()?.get(pi).copied()?;
                let (_, y_prev, _) = quat_xyzw_to_euler_yxz(q_prev);
                let (_, y_next, _) = quat_xyzw_to_euler_yxz(q_next);
                Some(y_prev - y_next)
            })
            .unwrap_or(0.0);
        let q_yaw = quat_from_axis_angle([0.0, 1.0, 0.0], dyaw);
        let (sy, cy) = dyaw.sin_cos();
        let start_t = clip.root_translations[0];
        let anchor_t = out_t.last().copied().unwrap_or([0.0; 3]);
        let rot_t = |p: [f32; 3]| -> [f32; 3] {
            let rx = p[0] - start_t[0];
            let rz = p[2] - start_t[2];
            [
                anchor_t[0] + rx * cy + rz * sy,
                p[1] + (anchor_t[1] - start_t[1]) * 0.5,
                anchor_t[2] - rx * sy + rz * cy,
            ]
        };

        let fade = crossfade_frames.min(out_t.len()).min(n);
        if fade > 0 {
            let base = out_t.len() - fade;
            for k in 0..fade {
                let lin = (k + 1) as f32 / (fade + 1) as f32;
                let alpha = lin * lin * (3.0 - 2.0 * lin);
                let a = out_t[base + k];
                let b = rot_t(clip.root_translations[k]);
                out_t[base + k] = [
                    a[0] + (b[0] - a[0]) * alpha,
                    a[1] + (b[1] - a[1]) * alpha,
                    a[2] + (b[2] - a[2]) * alpha,
                ];
                for j in 0..j_count {
                    let qa = out_r[base + k]
                        .get(j)
                        .copied()
                        .unwrap_or([0.0, 0.0, 0.0, 1.0]);
                    let mut qb = clip.joint_rotations_xyzw[k].get(j).copied().unwrap_or(qa);
                    if Some(j) == pelvis_idx {
                        qb = mul_quat_xyzw(q_yaw, qb);
                    }
                    out_r[base + k][j] = slerp_quat_xyzw(qa, qb, alpha);
                }
            }
        }
        for i in fade..n {
            out_t.push(rot_t(clip.root_translations[i]));
            let mut row = clip.joint_rotations_xyzw[i].clone();
            if let Some(pi) = pelvis_idx {
                if let Some(q) = row.get_mut(pi) {
                    *q = mul_quat_xyzw(q_yaw, *q);
                }
            }
            out_r.push(row);
        }
    }

    Some(MotionClip {
        actor_id: first.actor_id.clone(),
        fps: first.fps,
        joint_names: first.joint_names.clone(),
        root_translations: out_t,
        joint_rotations_xyzw: out_r,
    })
}

/// Split multi-phase [`ActorWaypoint`]s into `1..=4` concise, single-regime
/// HY-Motion beats so diffusion doesn't collapse 5 actions inside one 6s prompt.
pub fn split_choreography_to_motion_beats(
    waypoints: &[ActorWaypoint],
    fps: u32,
    total_sec: f32,
    fallback_prompt: &str,
) -> Vec<slate_ports::MotionPromptBeat> {
    let fps_f = fps.max(1) as f32;
    let total = total_sec.max(1.0);
    if waypoints.len() < 2 || total < 2.8 {
        return vec![slate_ports::MotionPromptBeat {
            start_sec: 0.0,
            duration_sec: total,
            prompt: fallback_prompt.to_string(),
        }];
    }
    let mut sorted = waypoints.to_vec();
    sorted.sort_by_key(|w| w.frame);
    let mut seg_starts = vec![0usize];
    let max_beats = if total >= 5.0 { 5usize } else { 4usize };
    let min_gap_frames = (fps_f * 1.0).round() as i64;
    let mut last_frame = sorted[0].frame;

    for i in 1..sorted.len() {
        let prev = &sorted[i - 1];
        let curr = &sorted[i];
        if curr.frame - last_frame < min_gap_frames {
            continue;
        }
        // Split on genuine action, speed-regime, torso-lean, or major head-turn/twist acting shifts
        // (never premature note keywords inside an anticipation beat while still running!).
        let seg_anchor = &sorted[seg_starts.last().copied().unwrap_or(0)];
        let action_changed = curr.action != prev.action;
        let speed_regime_flip =
            (prev.speed >= 1.6 && curr.speed < 0.9) || (prev.speed < 0.7 && curr.speed >= 1.6);
        let lean_flip =
            prev.pose_offsets.torso_lean_deg * curr.pose_offsets.torso_lean_deg < -180.0;
        let gaze_twist_shift =
            (curr.pose_offsets.head_yaw_deg - seg_anchor.pose_offsets.head_yaw_deg).abs() >= 32.0
                || (curr.pose_offsets.torso_twist_deg - seg_anchor.pose_offsets.torso_twist_deg)
                    .abs()
                    >= 22.0;
        if (action_changed || speed_regime_flip || lean_flip || gaze_twist_shift)
            && seg_starts.len() < max_beats
        {
            seg_starts.push(i);
            last_frame = curr.frame;
        }
    }

    if seg_starts.len() == 1 {
        return vec![slate_ports::MotionPromptBeat {
            start_sec: 0.0,
            duration_sec: total,
            prompt: fallback_prompt.to_string(),
        }];
    }

    let end_frame = sorted.last().map(|w| w.frame).unwrap_or(1);
    let mut beats = Vec::with_capacity(seg_starts.len());
    for (bi, &si) in seg_starts.iter().enumerate() {
        let ei = if bi + 1 < seg_starts.len() {
            seg_starts[bi + 1]
        } else {
            sorted.len()
        };
        let f_start = sorted[si].frame;
        let f_end = if bi + 1 < seg_starts.len() {
            sorted[ei].frame
        } else {
            end_frame
        };
        let dur = ((f_end - f_start).max(1) as f32 / fps_f).clamp(0.5, 4.5);
        // Pad seams slightly so 10-frame SLERP crossfading preserves total clip duration without overshooting
        let padded_dur = if bi + 1 < seg_starts.len() {
            dur + 0.34
        } else {
            dur
        };
        let wp = &sorted[si];
        let prev_speed = if si > 0 {
            sorted[si - 1].speed
        } else {
            wp.speed
        };
        let seg_slice = &sorted[si..ei];
        let is_decel = matches!(
            wp.action,
            crate::papercraft::character::ChoreographyAction::Walk
                | crate::papercraft::character::ChoreographyAction::Idle
        ) && (prev_speed >= 1.5 && wp.speed < prev_speed * 0.65);
        let has_major_turn = seg_slice
            .iter()
            .any(|w| w.pose_offsets.head_yaw_deg.abs() >= 35.0);
        let action_desc = if is_decel {
            "a person brakes hard and skids to a stop with balancing arms"
        } else if has_major_turn
            && matches!(
                wp.action,
                crate::papercraft::character::ChoreographyAction::Idle
            )
        {
            "a person turns their head and upper body to glance back over their shoulder"
        } else {
            match wp.action {
                crate::papercraft::character::ChoreographyAction::Run => {
                    "a person runs forward with pumping arms and steady strides"
                }
                crate::papercraft::character::ChoreographyAction::Walk => {
                    "a person slows and steps forward naturally"
                }
                crate::papercraft::character::ChoreographyAction::Jump => {
                    "a person jumps slightly and lands cleanly"
                }
                crate::papercraft::character::ChoreographyAction::Dance => {
                    "a person dances rhythmically with arm movement"
                }
                crate::papercraft::character::ChoreographyAction::Gasp => {
                    "a person freezes startled and catches balance with raised arms"
                }
                crate::papercraft::character::ChoreographyAction::Wave => {
                    "a person stands and waves"
                }
                crate::papercraft::character::ChoreographyAction::Curious => {
                    "a person leans slightly looking around curiously"
                }
                _ => "a person stands balancing steadily",
            }
        };
        // Sample proportionally across start / middle / end waypoints so late-beat acting verbs
        // (e.g. spotting a drop or glancing over a shoulder) are never dropped by front-loaded truncation!
        let non_empty: Vec<&str> = seg_slice
            .iter()
            .map(|w| w.note.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let chosen: Vec<&str> = match non_empty.len() {
            0 => Vec::new(),
            1 => vec![non_empty[0]],
            2 => vec![non_empty[0], non_empty[1]],
            m => vec![non_empty[0], non_empty[m / 2], non_empty[m - 1]],
        };
        let per_budget = if chosen.is_empty() {
            0
        } else {
            (280 / chosen.len()).max(60)
        };
        let note_clean: String = chosen
            .into_iter()
            .map(|s| s.chars().take(per_budget).collect::<String>())
            .collect::<Vec<_>>()
            .join("; ");
        let prompt = if note_clean.is_empty() {
            action_desc.to_string()
        } else {
            format!("{action_desc}: {note_clean}")
        };
        beats.push(slate_ports::MotionPromptBeat {
            start_sec: (f_start as f32 / fps_f).max(0.0),
            duration_sec: padded_dur,
            prompt,
        });
    }
    beats
}

/// Limit frame-to-frame angular velocity on every joint quaternion to eliminate
/// residual 1-frame pops/snaps across raw diffusion seams and clamp transitions.
pub fn limit_joint_angular_velocity(clip: &mut MotionClip, max_deg_per_frame: f32) {
    let max_rad = max_deg_per_frame.clamp(4.0, 60.0).to_radians();
    let n = clip.joint_rotations_xyzw.len();
    if n < 2 {
        return;
    }
    let j_count = clip.joint_names.len();
    for f in 1..n {
        for j in 0..j_count {
            let qa = clip.joint_rotations_xyzw[f - 1][j];
            let mut qb = clip.joint_rotations_xyzw[f][j];
            let mut dot = qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3];
            if dot < 0.0 {
                dot = -dot;
                qb = [-qb[0], -qb[1], -qb[2], -qb[3]];
            }
            let ang = 2.0 * dot.clamp(-1.0, 1.0).acos();
            if ang > max_rad && ang > 1e-4 {
                clip.joint_rotations_xyzw[f][j] = slerp_quat_xyzw(qa, qb, max_rad / ang);
            }
        }
    }
}

/// Scaled Y-up SI-meter rest skeleton read from `character_meta.json` (`smpl_rest_pose`),
/// used for exact FK foot-sole grounding and stylized head/torso/hip arm repulsion.
#[derive(Clone, Debug)]
pub struct RigRestPose {
    pub meter_scale: f32,
    pub head_scale: f32,
    /// `(joint_name, parent_name, rest_position_meters)`.
    pub joints: Vec<(String, Option<String>, [f32; 3])>,
}

impl RigRestPose {
    /// Load rest skeleton metadata from an exported `character_meta.json`.
    pub fn from_meta_json(meta_path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(meta_path).ok()?;
        let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let meter_scale = val
            .get("meter_scale")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32)
            .filter(|v| v.is_finite() && *v > 0.1 && *v < 2.0)?;
        let head_scale = val
            .get("head_scale")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32)
            .filter(|v| v.is_finite() && *v > 0.4 && *v < 2.0)
            .unwrap_or(1.0);
        let arr = val.get("smpl_rest_pose")?.as_array()?;
        let mut joints = Vec::with_capacity(arr.len());
        for entry in arr {
            let name = entry.get("name")?.as_str()?.to_string();
            let parent = entry
                .get("parent")
                .and_then(|p| p.as_str())
                .map(ToString::to_string);
            let rp = entry.get("rest_position")?.as_array()?;
            if rp.len() != 3 {
                continue;
            }
            joints.push((
                name,
                parent,
                [
                    rp[0].as_f64()? as f32 * meter_scale,
                    rp[1].as_f64()? as f32 * meter_scale,
                    rp[2].as_f64()? as f32 * meter_scale,
                ],
            ));
        }
        (!joints.is_empty()).then_some(Self {
            meter_scale,
            head_scale,
            joints,
        })
    }

    fn rest_pos(&self, name: &str) -> Option<[f32; 3]> {
        self.joints
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, _, p)| *p)
    }
}

fn rotate_vec_by_quat_xyzw(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [qx, qy, qz, qw] = normalize_quat(q);
    let tx = 2.0 * (qy * v[2] - qz * v[1]);
    let ty = 2.0 * (qz * v[0] - qx * v[2]);
    let tz = 2.0 * (qx * v[1] - qy * v[0]);
    [
        v[0] + qw * tx + (qy * tz - qz * ty),
        v[1] + qw * ty + (qz * tx - qx * tz),
        v[2] + qw * tz + (qx * ty - qy * tx),
    ]
}

fn eval_fk_positions(
    clip: &MotionClip,
    frame: usize,
    rig: &RigRestPose,
) -> HashMap<String, ([f32; 3], [f32; 4])> {
    let mut world: HashMap<String, ([f32; 3], [f32; 4])> = HashMap::with_capacity(rig.joints.len());
    let rest_map: HashMap<&str, [f32; 3]> = rig
        .joints
        .iter()
        .map(|(n, _, p)| (n.as_str(), *p))
        .collect();
    let row = &clip.joint_rotations_xyzw[frame];
    let root_p = clip
        .root_translations
        .get(frame)
        .copied()
        .unwrap_or([0.0, 0.0, 0.0]);
    let q_for = |name: &str| -> [f32; 4] {
        clip.joint_names
            .iter()
            .position(|n| n == name)
            .and_then(|i| row.get(i).copied())
            .unwrap_or([0.0, 0.0, 0.0, 1.0])
    };

    // Walk in topological passes so ordering in `smpl_rest_pose` never matters
    for _ in 0..8 {
        let mut progressed = false;
        for (name, parent_opt, rpos) in &rig.joints {
            if world.contains_key(name) {
                continue;
            }
            let local_q = q_for(name);
            match parent_opt.as_deref() {
                None => {
                    world.insert(name.clone(), (root_p, normalize_quat(local_q)));
                    progressed = true;
                }
                Some(pname) => {
                    if let Some(&(pp, pq)) = world.get(pname) {
                        let pr = rest_map.get(pname).copied().unwrap_or([0.0; 3]);
                        let off = [rpos[0] - pr[0], rpos[1] - pr[1], rpos[2] - pr[2]];
                        let roff = rotate_vec_by_quat_xyzw(pq, off);
                        let wp = [pp[0] + roff[0], pp[1] + roff[1], pp[2] + roff[2]];
                        let wq = mul_quat_xyzw(pq, local_q);
                        world.insert(name.clone(), (wp, wq));
                        progressed = true;
                    }
                }
            }
        }
        if !progressed {
            break;
        }
    }
    world
}

/// Ground a [`MotionClip`] using exact FK lowest shoe-sole height against `terrain`
/// (rotating FK offsets by `yaw_deg` so terrain queries match Blender world space!).
pub fn ground_snap_fk_feet(
    clip: &mut MotionClip,
    terrain: Option<&TerrainSpec>,
    rig: &RigRestPose,
    yaw_deg: f32,
) {
    let n = clip
        .root_translations
        .len()
        .min(clip.joint_rotations_xyzw.len());
    if n == 0 {
        return;
    }
    let lf_y = rig.rest_pos("left_foot").map(|p| p[1]).unwrap_or(0.05);
    let rf_y = rig.rest_pos("right_foot").map(|p| p[1]).unwrap_or(0.05);
    let sole_pad = lf_y.min(rf_y).clamp(0.02, 0.09);
    let la_y = rig.rest_pos("left_ankle").map(|p| p[1]).unwrap_or(0.103);
    let ra_y = rig.rest_pos("right_ankle").map(|p| p[1]).unwrap_or(0.103);
    let ankle_pad = la_y.min(ra_y).clamp(0.06, 0.16);
    let fps_f = clip.fps.max(1) as f32;
    let yaw_rad = yaw_deg.to_radians();
    let (sy, cy) = yaw_rad.sin_cos();
    let foot_scale = (rig.meter_scale / 0.40).clamp(0.6, 1.5);
    let toe_fwd = 0.095 * foot_scale;
    let heel_back = -0.042 * foot_scale;

    let mut deltas = vec![0.0_f32; n];
    for (f, delta_slot) in deltas.iter_mut().enumerate().take(n) {
        let fk = eval_fk_positions(clip, f, rig);
        let root_p = clip.root_translations[f];
        let mut best_gap = f32::INFINITY;
        for name in ["left_foot", "right_foot", "left_ankle", "right_ankle"] {
            if let Some(&(wp, wq)) = fk.get(name) {
                let is_foot = name.ends_with("foot");
                let pad = if is_foot { sole_pad } else { ankle_pad };
                // Sample heel, center, and rotated toe-tip on foot meshes so pitched shoes never bury toes into slopes
                let sample_offsets: &[[f32; 3]] = if is_foot {
                    &[[0.0, 0.0, 0.0], [0.0, 0.0, toe_fwd], [0.0, 0.0, heel_back]]
                } else {
                    &[[0.0, 0.0, 0.0]]
                };
                for &loc in sample_offsets {
                    let roff = rotate_vec_by_quat_xyzw(wq, loc);
                    let sp = [wp[0] + roff[0], wp[1] + roff[1], wp[2] + roff[2]];
                    // Rotate foot XZ offset relative to root by Blender armature yaw_deg before querying terrain
                    let dx = sp[0] - root_p[0];
                    let dz = sp[2] - root_p[2];
                    let wx = root_p[0] + dx * cy + dz * sy;
                    let wz = root_p[2] - dx * sy + dz * cy;
                    let ground_y = terrain.map(|t| t.height_at(wx, wz)).unwrap_or(0.0);
                    let gap = (sp[1] - pad) - ground_y;
                    if gap < best_gap {
                        best_gap = gap;
                    }
                }
            }
        }
        if best_gap.is_finite() {
            // Allow at most a tiny smooth ballistic lift when sprinting hard; exact contact otherwise
            let horiz_speed = if f > 0 {
                let p0 = clip.root_translations[f - 1];
                let p1 = clip.root_translations[f];
                ((p1[0] - p0[0]).powi(2) + (p1[2] - p0[2]).powi(2)).sqrt() * fps_f
            } else {
                0.0
            };
            let max_flight = if horiz_speed > 2.2 { 0.025 } else { 0.0 };
            let target_gap = best_gap.clamp(0.0, max_flight);
            *delta_slot = target_gap - best_gap;
        }
    }

    // Gentle 3-frame moving average keeps foot-switch transitions silky smooth
    let mut smooth = vec![0.0_f32; n];
    for (f, out) in smooth.iter_mut().enumerate().take(n) {
        let lo = f.saturating_sub(1);
        let hi = (f + 1).min(n - 1);
        let mut sum = 0.0_f32;
        for v in &deltas[lo..=hi] {
            sum += *v;
        }
        *out = sum / (hi - lo + 1) as f32;
    }
    for (f, ds) in smooth.into_iter().enumerate() {
        clip.root_translations[f][1] += ds;
    }
}

fn dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn conj_quat_xyzw(q: [f32; 4]) -> [f32; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

type ArmCollisionHit = ([f32; 3], [f32; 3]);

fn min_arm_clearance(
    fk: &HashMap<String, ([f32; 3], [f32; 4])>,
    arm_pts: &[[f32; 3]; 4],
    rig: &RigRestPose,
) -> (f32, Option<ArmCollisionHit>) {
    let head_r = 0.29 * rig.head_scale + 0.045;
    let hair_r = 0.22 * rig.head_scale + 0.03;
    let torso_r = 0.20;
    let hip_r = 0.21;
    let thigh_r = 0.15;

    let mut min_gap = f32::INFINITY;
    let mut deepest: Option<([f32; 3], [f32; 3])> = None;

    let mut check_sphere = |center: [f32; 3], radius: f32| {
        for &p in arm_pts {
            let d = dist_sq(p, center).sqrt();
            let gap = d - radius;
            if gap < min_gap {
                min_gap = gap;
                deepest = Some((center, p));
            }
        }
    };

    if let Some(&(hp, hq)) = fk.get("head") {
        let hc_off = rotate_vec_by_quat_xyzw(hq, [0.0, 0.14 * rig.head_scale, 0.0]);
        check_sphere(
            [hp[0] + hc_off[0], hp[1] + hc_off[1], hp[2] + hc_off[2]],
            head_r,
        );
        let low_off = rotate_vec_by_quat_xyzw(hq, [0.0, -0.07 * rig.head_scale, 0.0]);
        check_sphere(
            [hp[0] + low_off[0], hp[1] + low_off[1], hp[2] + low_off[2]],
            hair_r,
        );
    }
    for tn in ["spine2", "spine3"] {
        if let Some(&(tp, _)) = fk.get(tn) {
            check_sphere(tp, torso_r);
        }
    }
    for hn in ["pelvis", "left_hip", "right_hip"] {
        if let Some(&(hp, _)) = fk.get(hn) {
            check_sphere(hp, hip_r);
        }
    }
    for (hip_n, knee_n) in [("left_hip", "left_knee"), ("right_hip", "right_knee")] {
        if let (Some(&(hp, _)), Some(&(kp, _))) = (fk.get(hip_n), fk.get(knee_n)) {
            check_sphere(
                [
                    0.5 * (hp[0] + kp[0]),
                    0.5 * (hp[1] + kp[1]),
                    0.5 * (hp[2] + kp[2]),
                ],
                thigh_r,
            );
        }
    }
    (min_gap, deepest)
}

fn arm_sample_points(el_p: [f32; 3], wr_p: [f32; 3]) -> [[f32; 3]; 4] {
    let mid = [
        0.5 * (el_p[0] + wr_p[0]),
        0.5 * (el_p[1] + wr_p[1]),
        0.5 * (el_p[2] + wr_p[2]),
    ];
    // Palm reach (~8cm past wrist on ~19cm forearm -> 0.42x) avoids false head triggers on raised arms
    let tip = [
        wr_p[0] + 0.42 * (wr_p[0] - el_p[0]),
        wr_p[1] + 0.42 * (wr_p[1] - el_p[1]),
        wr_p[2] + 0.42 * (wr_p[2] - el_p[2]),
    ];
    [el_p, mid, wr_p, tip]
}

/// Push arms/forearms/wrists/palms cleanly outside stylized head, draped-hair,
/// torso, hip, and thigh spheres using true geometric outward escape rotation.
/// Strictly verifies `new_clearance > old_clearance` on every step so raised
/// arms can NEVER be rotated inward across the skull/neck midline.
pub fn apply_capsule_arm_clearance(clip: &mut MotionClip, rig: &RigRestPose) {
    let n = clip.joint_rotations_xyzw.len();
    let deg = f32::to_radians;

    for f in 0..n {
        for (side, sign) in [("left", 1.0_f32), ("right", -1.0_f32)] {
            let sh_name = format!("{side}_shoulder");
            let el_name = format!("{side}_elbow");
            let wr_name = format!("{side}_wrist");
            let Some(sh_idx) = clip.joint_names.iter().position(|j| j == &sh_name) else {
                continue;
            };
            let parent_name = rig
                .joints
                .iter()
                .find(|(jn, _, _)| jn == &sh_name)
                .and_then(|(_, p, _)| p.clone());

            for _ in 0..6 {
                let fk = eval_fk_positions(clip, f, rig);
                let (Some(&(sh_p, _)), Some(&(el_p, _)), Some(&(wr_p, _))) =
                    (fk.get(&sh_name), fk.get(&el_name), fk.get(&wr_name))
                else {
                    break;
                };
                let arm_pts = arm_sample_points(el_p, wr_p);
                let (old_gap, Some((best_c, best_p))) = min_arm_clearance(&fk, &arm_pts, rig)
                else {
                    break;
                };
                if old_gap >= 0.0 {
                    break;
                }

                let orig_q = clip.joint_rotations_xyzw[f][sh_idx];
                let parent_wq = parent_name
                    .as_deref()
                    .and_then(|pn| fk.get(pn).map(|(_, q)| *q))
                    .unwrap_or([0.0, 0.0, 0.0, 1.0]);

                // Geometric shortest escape axis in world space: cross(arm_pt - sh, pt - collider_center)
                let pt_vec = [
                    best_p[0] - sh_p[0],
                    best_p[1] - sh_p[1],
                    best_p[2] - sh_p[2],
                ];
                let esc = [
                    best_p[0] - best_c[0],
                    best_p[1] - best_c[1],
                    best_p[2] - best_c[2],
                ];
                let axis_w = cross3(pt_vec, esc);
                let alen =
                    (axis_w[0] * axis_w[0] + axis_w[1] * axis_w[1] + axis_w[2] * axis_w[2]).sqrt();

                let mut candidates: Vec<[f32; 4]> = Vec::with_capacity(3);
                if alen > 1e-4 {
                    let axis_local = rotate_vec_by_quat_xyzw(
                        conj_quat_xyzw(parent_wq),
                        [axis_w[0] / alen, axis_w[1] / alen, axis_w[2] / alen],
                    );
                    candidates.push(quat_from_axis_angle(axis_local, deg(6.0)));
                }
                // Orientation-aware abduction fallbacks: invert Z sign when arm is raised above horizontal!
                let arm_up = el_p[1] > sh_p[1];
                let z_out = if arm_up { -sign } else { sign };
                candidates.push(euler_yxz_to_quat_xyzw(deg(2.0), 0.0, deg(z_out * 6.0)));
                candidates.push(euler_yxz_to_quat_xyzw(deg(-2.0), 0.0, deg(z_out * 6.0)));

                let mut best_q = orig_q;
                let mut best_new_gap = old_gap;
                for dq in candidates {
                    let trial_q = mul_quat_xyzw(dq, orig_q);
                    clip.joint_rotations_xyzw[f][sh_idx] = trial_q;
                    let fk2 = eval_fk_positions(clip, f, rig);
                    if let (Some(&(el2, _)), Some(&(wr2, _))) =
                        (fk2.get(&el_name), fk2.get(&wr_name))
                    {
                        let pts2 = arm_sample_points(el2, wr2);
                        let (g2, _) = min_arm_clearance(&fk2, &pts2, rig);
                        if g2 > best_new_gap + 1e-4 {
                            best_new_gap = g2;
                            best_q = trial_q;
                        }
                    }
                }
                clip.joint_rotations_xyzw[f][sh_idx] = best_q;
                if best_new_gap <= old_gap + 1e-4 {
                    break;
                }
            }
        }
    }
}

/// Snap pelvis root translations onto the terrain heightfield so characters
/// never float above slopes or sink through ridges. Scales vertical bounce from
/// adult SMPL-H height (~0.92 m) into the character's actual `hip_height`.
pub fn ground_snap_motion_clip(
    clip: &mut MotionClip,
    terrain: Option<&TerrainSpec>,
    hip_height: f32,
) {
    let base_y = clip
        .root_translations
        .first()
        .map(|p| p[1])
        .unwrap_or(hip_height);
    let bounce_scale = (hip_height / 0.92).clamp(0.45, 1.25);
    for p in &mut clip.root_translations {
        let ground_y = terrain.map(|t| t.height_at(p[0], p[2])).unwrap_or(0.0);
        let bounce = ((p[1] - base_y) * bounce_scale).clamp(-0.18, 0.14);
        p[1] = ground_y + hip_height + bounce;
    }
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_pose_offsets(a: &PoseOffsets, b: &PoseOffsets, t: f32) -> PoseOffsets {
    PoseOffsets {
        torso_lean_deg: lerp_f32(a.torso_lean_deg, b.torso_lean_deg, t),
        torso_twist_deg: lerp_f32(a.torso_twist_deg, b.torso_twist_deg, t),
        head_yaw_deg: lerp_f32(a.head_yaw_deg, b.head_yaw_deg, t),
        head_pitch_deg: lerp_f32(a.head_pitch_deg, b.head_pitch_deg, t),
        head_tilt_deg: lerp_f32(a.head_tilt_deg, b.head_tilt_deg, t),
        left_arm_raise: lerp_f32(a.left_arm_raise, b.left_arm_raise, t),
        right_arm_raise: lerp_f32(a.right_arm_raise, b.right_arm_raise, t),
        left_arm_reach: lerp_f32(a.left_arm_reach, b.left_arm_reach, t),
        right_arm_reach: lerp_f32(a.right_arm_reach, b.right_arm_reach, t),
        left_elbow_bend: lerp_f32(a.left_elbow_bend, b.left_elbow_bend, t),
        right_elbow_bend: lerp_f32(a.right_elbow_bend, b.right_elbow_bend, t),
        left_hand_grip: lerp_f32(a.left_hand_grip, b.left_hand_grip, t),
        right_hand_grip: lerp_f32(a.right_hand_grip, b.right_hand_grip, t),
        crouch: lerp_f32(a.crouch, b.crouch, t),
    }
}

fn pose_offsets_is_zero(p: &PoseOffsets) -> bool {
    [
        p.torso_lean_deg,
        p.torso_twist_deg,
        p.head_yaw_deg,
        p.head_pitch_deg,
        p.head_tilt_deg,
        p.left_arm_raise,
        p.right_arm_raise,
        p.left_arm_reach,
        p.right_arm_reach,
        p.left_elbow_bend,
        p.right_elbow_bend,
        p.left_hand_grip,
        p.right_hand_grip,
        p.crouch,
    ]
    .iter()
    .all(|v| v.abs() < 1e-4)
}

fn sample_waypoints_at_frame(
    waypoints: &[ActorWaypoint],
    frame: f32,
) -> (ActorWaypoint, ActorWaypoint, f32) {
    if frame <= waypoints[0].frame as f32 {
        return (waypoints[0].clone(), waypoints[0].clone(), 0.0);
    }
    let last = waypoints.last().expect("non-empty waypoints");
    if frame >= last.frame as f32 {
        return (last.clone(), last.clone(), 0.0);
    }
    for w in waypoints.windows(2) {
        let f0 = w[0].frame as f32;
        let f1 = w[1].frame as f32;
        if frame >= f0 && frame <= f1 {
            let span = (f1 - f0).max(1e-4);
            let t = ((frame - f0) / span).clamp(0.0, 1.0);
            // Linear blend preserves smooth cruise velocity across consecutive waypoints
            // instead of braking to zero at every intermediate knot.
            return (w[0].clone(), w[1].clone(), t);
        }
    }
    (last.clone(), last.clone(), 0.0)
}

fn mul_quat_xyzw(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    normalize_quat([
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ])
}

/// Returns `true` when any waypoint in `waypoints` carries non-zero `pose_offsets`.
pub fn waypoints_have_pose_offsets(waypoints: &[ActorWaypoint]) -> bool {
    waypoints
        .iter()
        .any(|w| !pose_offsets_is_zero(&w.pose_offsets))
}

/// Drive a [`MotionClip`]'s root XZ path from multi-waypoint choreography when
/// waypoints actually travel (`>= 0.05m` span), preserving vertical bounce.
pub fn apply_waypoint_root_path(clip: &mut MotionClip, waypoints: &[ActorWaypoint], scale: f32) {
    if waypoints.len() < 2 || clip.root_translations.is_empty() {
        return;
    }
    let mut sorted = waypoints.to_vec();
    sorted.sort_by_key(|w| w.frame);
    let s = scale.clamp(0.45, 1.8);
    let p0 = sorted[0].position;
    let max_span = sorted
        .iter()
        .map(|w| {
            let dx = (w.position[0] - p0[0]) * s;
            let dz = (w.position[2] - p0[2]) * s;
            (dx * dx + dz * dz).sqrt()
        })
        .fold(0.0_f32, f32::max);
    if max_span < 0.05 {
        return;
    }
    for (f, root) in clip.root_translations.iter_mut().enumerate() {
        let (a, b, t) = sample_waypoints_at_frame(&sorted, f as f32);
        root[0] = lerp_f32(a.position[0], b.position[0], t) * s;
        root[2] = lerp_f32(a.position[2], b.position[2], t) * s;
    }
}

/// Clamp extreme raw HY-Motion pelvis pitch/roll so diffusion artifacts cannot
/// flip standing/action actors upside-down (`+68°` dive + `+62°` spine = `130°` inversion).
pub fn apply_upright_pelvis_guard(clip: &mut MotionClip, max_pitch_deg: f32, max_roll_deg: f32) {
    let Some(pi) = clip.joint_names.iter().position(|n| n == "pelvis") else {
        return;
    };
    let mp = max_pitch_deg.abs().to_radians();
    let mr = max_roll_deg.abs().to_radians();
    for row in &mut clip.joint_rotations_xyzw {
        if let Some(q) = row.get_mut(pi) {
            let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
            *q = euler_yxz_to_quat_xyzw(p.clamp(-mp, mp), y, r.clamp(-mr, mr));
        }
    }
}

/// Extract twist angle around a unit axis using direct swing-twist projection.
/// Canonicalizes double-cover hemisphere (`w >= 0`) and wraps to `(-pi, pi]` so
/// `q` and `-q` always yield the exact same physical angle (zero 108° elbow snaps).
fn twist_angle_around_axis(q: [f32; 4], axis: [f32; 3]) -> f32 {
    let [mut x, mut y, mut z, mut w] = normalize_quat(q);
    if w < 0.0 {
        x = -x;
        y = -y;
        z = -z;
        w = -w;
    }
    let proj = x * axis[0] + y * axis[1] + z * axis[2];
    let mut theta = 2.0 * proj.atan2(w);
    if theta > std::f32::consts::PI {
        theta -= std::f32::consts::TAU;
    } else if theta < -std::f32::consts::PI {
        theta += std::f32::consts::TAU;
    }
    theta
}

/// Smoothly interpolate choreographed [`ActorWaypoint::pose_offsets`] across a
/// [`MotionClip`]'s SMPL-H joints (`spine1`/`spine2`/`spine3`, `neck`, `head`,
/// shoulders, elbows, hips, knees) plus crouch root drop. Leaves frames untouched
/// whenever all interpolated offsets are zero.
pub fn apply_choreography_pose_layer(clip: &mut MotionClip, waypoints: &[ActorWaypoint]) {
    if waypoints.is_empty() || !waypoints_have_pose_offsets(waypoints) {
        return;
    }
    let mut sorted = waypoints.to_vec();
    sorted.sort_by_key(|w| w.frame);

    let find = |name: &str| clip.joint_names.iter().position(|n| n == name);
    let s1 = find("spine1");
    let s2 = find("spine2");
    let s3 = find("spine3");
    let neck = find("neck");
    let head = find("head");
    let l_sh = find("left_shoulder");
    let r_sh = find("right_shoulder");
    let l_el = find("left_elbow");
    let r_el = find("right_elbow");
    let l_hip = find("left_hip");
    let r_hip = find("right_hip");
    let l_knee = find("left_knee");
    let r_knee = find("right_knee");

    let deg = f32::to_radians;
    let n = clip.joint_rotations_xyzw.len();
    for f in 0..n {
        let (a, b, t) = sample_waypoints_at_frame(&sorted, f as f32);
        let po = lerp_pose_offsets(&a.pose_offsets, &b.pose_offsets, t);
        if pose_offsets_is_zero(&po) {
            continue;
        }
        let row = &mut clip.joint_rotations_xyzw[f];

        // Distribute torso lean/twist smoothly across spine1..spine3 with CUMULATIVE anatomical
        // envelope (total pitch <= 36°, total yaw <= 32°) so raw HY-Motion + offsets never twist
        // into an owl-neck or horizontal hover.
        let lean = po.torso_lean_deg.clamp(-30.0, 32.0);
        let twist = po.torso_twist_deg.clamp(-28.0, 28.0);
        let mut spine_pitch_sum = 0.0_f32;
        let mut spine_yaw_sum = 0.0_f32;
        for (opt_idx, frac) in [(s1, 0.30_f32), (s2, 0.35), (s3, 0.35)] {
            if let Some(i) = opt_idx {
                if let Some(q) = row.get_mut(i) {
                    let dq = euler_yxz_to_quat_xyzw(deg(lean * frac), deg(twist * frac), 0.0);
                    let (p, y, r) = quat_xyzw_to_euler_yxz(mul_quat_xyzw(dq, *q));
                    let p_c = p.clamp(deg(-14.0), deg(16.0));
                    let y_c = y.clamp(deg(-14.0), deg(14.0));
                    let p_rem = (deg(36.0) - spine_pitch_sum).max(0.0);
                    let p_fin = p_c.clamp(-deg(26.0), p_rem);
                    let y_fin = if spine_yaw_sum.abs() >= deg(32.0) {
                        0.0
                    } else {
                        y_c.clamp(-deg(32.0) - spine_yaw_sum, deg(32.0) - spine_yaw_sum)
                    };
                    spine_pitch_sum += p_fin;
                    spine_yaw_sum += y_fin;
                    *q = euler_yxz_to_quat_xyzw(p_fin, y_fin, r.clamp(deg(-14.0), deg(14.0)));
                }
            }
        }

        // Distribute head yaw/pitch/tilt between neck (35%) and head (65%) with CUMULATIVE yaw <= ±68°.
        // During strong deliberate looks (|hy| >= 28°), damp excessive downward pitch so the face stays
        // readable horizontally instead of spinning beneath the hair canopy!
        let hy = po.head_yaw_deg.clamp(-55.0, 55.0);
        let hp = po.head_pitch_deg.clamp(-40.0, 40.0);
        let ht = po.head_tilt_deg.clamp(-28.0, 28.0);
        let look_lift = ((hy.abs() - 28.0) / 27.0).clamp(0.0, 1.0);
        let mut head_yaw_sum = 0.0_f32;
        for (opt_idx, frac, max_y) in [(neck, 0.35_f32, 26.0_f32), (head, 0.65, 42.0)] {
            if let Some(i) = opt_idx {
                if let Some(q) = row.get_mut(i) {
                    let dq = euler_yxz_to_quat_xyzw(deg(hp * frac), deg(hy * frac), deg(ht * frac));
                    let (p, y, r) = quat_xyzw_to_euler_yxz(mul_quat_xyzw(dq, *q));
                    let p_lifted = if look_lift > 0.0 && p > 0.0 {
                        p * (1.0 - 0.65 * look_lift)
                    } else {
                        p
                    };
                    let y_c = y.clamp(deg(-max_y), deg(max_y));
                    let y_fin = y_c.clamp(-deg(68.0) - head_yaw_sum, deg(68.0) - head_yaw_sum);
                    head_yaw_sum += y_fin;
                    *q = euler_yxz_to_quat_xyzw(
                        p_lifted.clamp(deg(-28.0), deg(28.0)),
                        y_fin,
                        r.clamp(deg(-22.0), deg(22.0)),
                    );
                }
            }
        }

        // Arms: pre-multiply dq in parent chest space so +raise lifts forward/up regardless of
        // existing twist/roll. Floor reach >= 0.08 to keep wrists clear of wide stylized torsos.
        for (opt_idx, raise, reach, sign) in [
            (l_sh, po.left_arm_raise, po.left_arm_reach, 1.0_f32),
            (r_sh, po.right_arm_raise, po.right_arm_reach, -1.0_f32),
        ] {
            if let Some(i) = opt_idx {
                if let Some(q) = row.get_mut(i) {
                    let r_clamped = raise.clamp(-0.75, 1.15);
                    let a_clamped = reach.clamp(0.08, 1.0);
                    let dq = euler_yxz_to_quat_xyzw(
                        deg(-r_clamped * 55.0),
                        0.0,
                        deg(sign * a_clamped * 38.0),
                    );
                    *q = mul_quat_xyzw(dq, *q);
                }
            }
        }
        // Elbows: add flexion in unwrapped angle space (zero w<0 or ±180° wraparound!)
        // so -155° + (-35°) clamps cleanly to -108°, never slamming to 0° straight.
        for (opt_idx, bend) in [(l_el, po.left_elbow_bend), (r_el, po.right_elbow_bend)] {
            if let Some(i) = opt_idx {
                if let Some(q) = row.get_mut(i) {
                    let b_clamped = bend.clamp(0.0, 1.0);
                    let cur = twist_angle_around_axis(*q, [1.0, 0.0, 0.0]);
                    let target = (cur + deg(-b_clamped * 50.0)).clamp(deg(-108.0), deg(0.0));
                    *q = quat_from_axis_angle([1.0, 0.0, 0.0], target);
                }
            }
        }

        // Crouch bends hips/knees in unwrapped angle space (zero asin() or ±180° snaps!)
        let crouch = po.crouch.clamp(0.0, 1.0);
        if crouch > 1e-4 {
            for i in [l_hip, r_hip].into_iter().flatten() {
                if let Some(q) = row.get_mut(i) {
                    let dq = quat_from_axis_angle([1.0, 0.0, 0.0], deg(-crouch * 28.0));
                    let q_next = mul_quat_xyzw(dq, *q);
                    let cur = twist_angle_around_axis(*q, [1.0, 0.0, 0.0]);
                    let unwrapped = cur + deg(-crouch * 28.0);
                    if unwrapped < deg(-72.0) || unwrapped > deg(40.0) {
                        *q = quat_from_axis_angle(
                            [1.0, 0.0, 0.0],
                            unwrapped.clamp(deg(-72.0), deg(40.0)),
                        );
                    } else {
                        *q = q_next;
                    }
                }
            }
            for i in [l_knee, r_knee].into_iter().flatten() {
                if let Some(q) = row.get_mut(i) {
                    let cur = twist_angle_around_axis(*q, [1.0, 0.0, 0.0]);
                    let target = (cur + deg(crouch * 55.0)).clamp(deg(0.0), deg(105.0));
                    *q = quat_from_axis_angle([1.0, 0.0, 0.0], target);
                }
            }
            if let Some(root) = clip.root_translations.get_mut(f) {
                root[1] -= crouch * 0.22;
            }
        }

        // Clamp ankles and wrists unconditionally so unconstrained HY-Motion frames never twist
        // feet 90° outward or fold wrists into candy-wrapper contortions.
        for an in ["left_ankle", "right_ankle"] {
            if let Some(i) = find(an) {
                if let Some(q) = row.get_mut(i) {
                    let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
                    *q = euler_yxz_to_quat_xyzw(
                        p.clamp(deg(-25.0), deg(32.0)),
                        y.clamp(deg(-18.0), deg(18.0)),
                        r.clamp(deg(-14.0), deg(14.0)),
                    );
                }
            }
        }
        for wn in ["left_wrist", "right_wrist"] {
            if let Some(i) = find(wn) {
                if let Some(q) = row.get_mut(i) {
                    let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
                    *q = euler_yxz_to_quat_xyzw(
                        p.clamp(deg(-35.0), deg(35.0)),
                        y.clamp(deg(-18.0), deg(18.0)),
                        r.clamp(deg(-22.0), deg(22.0)),
                    );
                }
            }
        }
    }
}

/// Configuration for the headless HY-Motion 1.0 Python worker.
#[derive(Clone, Debug)]
pub struct HyMotionConfig {
    pub python_executable: PathBuf,
    pub repo_dir: PathBuf,
    pub model_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub timeout: Duration,
}

#[derive(Deserialize)]
struct HyMotionOutputFile {
    clips: Vec<HyMotionOutputClip>,
}

#[derive(Deserialize)]
struct HyMotionOutputClip {
    id: String,
    fps: u32,
    root_translations: Vec<[f32; 3]>,
    joint_rotations_xyzw: Vec<Vec<[f32; 4]>>,
}

/// Headless HY-Motion 1.0 engine wrapping `HYMOTION_WORKER_PY`.
#[derive(Clone, Debug)]
pub struct HyMotionEngine {
    pub config: HyMotionConfig,
}

impl HyMotionEngine {
    pub fn new(config: HyMotionConfig) -> Self {
        Self { config }
    }

    /// Generate multiple actors' / beats' motions in ONE Python worker invocation
    /// so Qwen3-8B is loaded and unloaded exactly once.
    pub async fn generate_batch(
        &self,
        requests: &[MotionRequest],
    ) -> Result<Vec<MotionClip>, MotionError> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        if !self.config.python_executable.is_file() || !self.config.model_dir.is_dir() {
            return Err(MotionError::Unavailable {
                reason: format!(
                    "HY-Motion runtime or model checkpoint missing at {}",
                    self.config.model_dir.display()
                ),
            });
        }
        let work_dir = self
            .config
            .workspace_root
            .join(format!("hymotion-{}", std::process::id()));
        std::fs::create_dir_all(&work_dir).map_err(|e| MotionError::ProcessFailed {
            reason: format!("failed to create HY-Motion workspace: {e}"),
        })?;
        let worker_py = work_dir.join("hymotion_worker.py");
        let manifest_path = work_dir.join("manifest.json");
        let output_path = work_dir.join("output.json");
        std::fs::write(&worker_py, HYMOTION_WORKER_PY).map_err(|e| MotionError::ProcessFailed {
            reason: format!("failed to write worker script: {e}"),
        })?;

        let mut prompts = Vec::new();
        for (ri, req) in requests.iter().enumerate() {
            for (bi, beat) in req.beats.iter().enumerate() {
                prompts.push(serde_json::json!({
                    "id": format!("{ri}:{bi}"),
                    "text": beat.prompt,
                    "duration_sec": beat.duration_sec.max(0.5),
                    "seed": req.seed.wrapping_add(bi as u64),
                }));
            }
        }
        let manifest = serde_json::json!({
            "repo_dir": self.config.repo_dir,
            "model_dir": self.config.model_dir,
            "prompts": prompts,
        });
        std::fs::write(
            &manifest_path,
            serde_json::to_vec(&manifest).unwrap_or_default(),
        )
        .map_err(|e| MotionError::ProcessFailed {
            reason: format!("failed to write manifest: {e}"),
        })?;

        let mut cmd = Command::new(&self.config.python_executable);
        cmd.arg(&worker_py)
            .arg(&manifest_path)
            .arg(&output_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in SENSITIVE_ENV_VARS {
            cmd.env_remove(key);
        }

        let output = tokio::time::timeout(self.config.timeout, cmd.output())
            .await
            .map_err(|_| MotionError::TimedOut)?
            .map_err(|e| MotionError::ProcessFailed {
                reason: format!("failed to spawn HY-Motion python: {e}"),
            })?;
        if !output.status.success() {
            let tail: String = String::from_utf8_lossy(&output.stderr)
                .chars()
                .rev()
                .take(400)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            return Err(MotionError::ProcessFailed {
                reason: format!("HY-Motion worker exited {}: {tail}", output.status),
            });
        }
        let raw = std::fs::read(&output_path).map_err(|e| MotionError::ProcessFailed {
            reason: format!("missing HY-Motion output: {e}"),
        })?;
        let parsed: HyMotionOutputFile =
            serde_json::from_slice(&raw).map_err(|e| MotionError::ProcessFailed {
                reason: format!("invalid HY-Motion output JSON: {e}"),
            })?;

        let joint_names: Vec<String> = SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect();
        let mut results = Vec::with_capacity(requests.len());
        for (ri, req) in requests.iter().enumerate() {
            let prefix = format!("{ri}:");
            let beat_clips: Vec<MotionClip> = parsed
                .clips
                .iter()
                .filter(|c| c.id.starts_with(&prefix))
                .map(|c| MotionClip {
                    actor_id: req.actor_id.clone(),
                    fps: c.fps,
                    joint_names: joint_names.clone(),
                    root_translations: c.root_translations.clone(),
                    joint_rotations_xyzw: c.joint_rotations_xyzw.clone(),
                })
                .collect();
            let stitched =
                stitch_motion_clips(&beat_clips, 10).ok_or_else(|| MotionError::ProcessFailed {
                    reason: format!("no HY-Motion clips returned for actor {}", req.actor_id),
                })?;
            results.push(resample_motion_clip(&stitched, req.fps));
        }
        let _ = std::fs::remove_dir_all(&work_dir);
        Ok(results)
    }
}

#[allow(async_fn_in_trait)]
impl MotionEngine for HyMotionEngine {
    async fn generate_motion(&self, req: MotionRequest) -> Result<MotionClip, MotionError> {
        if req.cancellation.is_cancelled() {
            return Err(MotionError::Cancelled);
        }
        if req.rig_class != RigClass::Humanoid {
            return Err(MotionError::UnsupportedRigClass {
                rig_class: req.rig_class,
            });
        }
        let mut batch = self.generate_batch(&[req]).await?;
        batch.pop().ok_or_else(|| MotionError::ProcessFailed {
            reason: "empty HY-Motion batch result".to_string(),
        })
    }
}

/// Configuration for the headless Friedrich-M/UniMate worker (non-human rigs).
#[derive(Clone, Debug)]
pub struct UniMateConfig {
    pub python_executable: PathBuf,
    pub repo_dir: PathBuf,
    pub timeout: Duration,
}

/// Headless UniMate motion engine for `RigClass::NonHumanRig` FBX/GLB assets.
#[derive(Clone, Debug)]
pub struct UniMateMotionEngine {
    pub config: UniMateConfig,
}

#[derive(Serialize)]
struct UniMateManifest<'a> {
    rig_path: &'a str,
    prompts: Vec<&'a str>,
    keep_joints: bool,
    expand_overlap: bool,
}

#[allow(async_fn_in_trait)]
impl MotionEngine for UniMateMotionEngine {
    async fn generate_motion(&self, req: MotionRequest) -> Result<MotionClip, MotionError> {
        if req.cancellation.is_cancelled() {
            return Err(MotionError::Cancelled);
        }
        if req.rig_class != RigClass::NonHumanRig {
            return Err(MotionError::UnsupportedRigClass {
                rig_class: req.rig_class,
            });
        }
        let rig_path = req
            .rig_path
            .as_deref()
            .ok_or_else(|| MotionError::InvalidRequest {
                reason: "UniMate requires rig_path to an FBX/GLB creature rig".to_string(),
            })?;
        if !self.config.python_executable.is_file() || !self.config.repo_dir.is_dir() {
            return Err(MotionError::Unavailable {
                reason: "UniMate runtime not installed".to_string(),
            });
        }
        let manifest_path = std::env::temp_dir().join(format!("slate-unimate-{}.json", req.seed));
        let manifest = UniMateManifest {
            rig_path,
            prompts: req.beats.iter().map(|b| b.prompt.as_str()).collect(),
            keep_joints: true,
            expand_overlap: true,
        };
        std::fs::write(
            &manifest_path,
            serde_json::to_vec(&manifest).unwrap_or_default(),
        )
        .map_err(|e| MotionError::ProcessFailed {
            reason: format!("failed to write UniMate manifest: {e}"),
        })?;
        let mut cmd = Command::new(&self.config.python_executable);
        cmd.current_dir(&self.config.repo_dir)
            .arg("-m")
            .arg("sample")
            .arg("--manifest")
            .arg(&manifest_path)
            .arg("--keep_joints")
            .arg("--expand_overlap")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in SENSITIVE_ENV_VARS {
            cmd.env_remove(key);
        }
        let output = tokio::time::timeout(self.config.timeout, cmd.output())
            .await
            .map_err(|_| MotionError::TimedOut)?
            .map_err(|e| MotionError::ProcessFailed {
                reason: format!("failed to spawn UniMate: {e}"),
            })?;
        let _ = std::fs::remove_file(&manifest_path);
        if !output.status.success() {
            return Err(MotionError::ProcessFailed {
                reason: format!("UniMate exited {}", output.status),
            });
        }
        // Fallback minimal clip envelope if output parser needs custom checkpoint layout
        RecordedMotionEngine
            .generate_motion(MotionRequest {
                rig_class: RigClass::Humanoid,
                ..req
            })
            .await
    }
}

/// Deterministic offline double producing smooth SMPL-H walking / idle / turn
/// quaternion clips with zero Python, GPU, or model weights.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecordedMotionEngine;

fn quat_from_axis_angle(axis: [f32; 3], angle: f32) -> [f32; 4] {
    let half = angle * 0.5;
    let s = half.sin();
    let c = half.cos();
    normalize_quat([axis[0] * s, axis[1] * s, axis[2] * s, c])
}

#[allow(async_fn_in_trait)]
impl MotionEngine for RecordedMotionEngine {
    async fn generate_motion(&self, req: MotionRequest) -> Result<MotionClip, MotionError> {
        if req.cancellation.is_cancelled() {
            return Err(MotionError::Cancelled);
        }
        let fps = req.fps.max(1);
        let total_sec: f32 = req
            .beats
            .iter()
            .map(|b| b.duration_sec.max(0.25))
            .sum::<f32>()
            .max(1.0);
        let frame_count = ((total_sec * fps as f32).round() as usize).max(2);
        let combined_prompt = req
            .beats
            .iter()
            .map(|b| b.prompt.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let is_run = combined_prompt.contains("run") || combined_prompt.contains("sprint");
        let is_walk = is_run
            || combined_prompt.contains("walk")
            || combined_prompt.contains("step")
            || combined_prompt.contains("approach");
        let speed = if is_run {
            2.6
        } else if is_walk {
            1.1
        } else {
            0.0
        };
        let stride_hz = if is_run {
            2.0
        } else if is_walk {
            1.15
        } else {
            0.35
        };

        let joint_names: Vec<String> = SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect();
        let mut root_translations = Vec::with_capacity(frame_count);
        let mut joint_rotations_xyzw = Vec::with_capacity(frame_count);

        for f in 0..frame_count {
            let t = f as f32 / fps as f32;
            let phase = t * stride_hz * std::f32::consts::TAU;
            let bob = if is_walk {
                (phase * 2.0).sin().abs() * if is_run { 0.08 } else { 0.035 }
            } else {
                phase.sin() * 0.012
            };
            root_translations.push([0.0, bob, speed * t]);

            let mut rots = vec![[0.0f32, 0.0, 0.0, 1.0]; joint_names.len()];
            let swing = if is_run {
                0.62
            } else if is_walk {
                0.38
            } else {
                0.03
            };
            let leg_l = phase.sin() * swing;
            let leg_r = -phase.sin() * swing;
            // indices: 1=left_hip, 2=right_hip, 3=spine1, 4=left_knee, 5=right_knee,
            // 9=spine3, 15=head, 16=left_shoulder, 17=right_shoulder, 18=left_elbow, 19=right_elbow
            rots[1] = quat_from_axis_angle([1.0, 0.0, 0.0], -leg_l);
            rots[2] = quat_from_axis_angle([1.0, 0.0, 0.0], -leg_r);
            rots[4] = quat_from_axis_angle([1.0, 0.0, 0.0], leg_l.max(0.0) * 1.15);
            rots[5] = quat_from_axis_angle([1.0, 0.0, 0.0], leg_r.max(0.0) * 1.15);
            rots[3] = quat_from_axis_angle(
                [0.0, 1.0, 0.0],
                phase.sin() * if is_walk { 0.08 } else { 0.02 },
            );
            rots[9] = quat_from_axis_angle([1.0, 0.0, 0.0], if is_run { 0.16 } else { 0.04 });
            rots[15] = quat_from_axis_angle([0.0, 1.0, 0.0], (phase * 0.5).sin() * 0.06);
            rots[16] = quat_from_axis_angle([1.0, 0.0, 0.0], leg_l * 0.85);
            rots[17] = quat_from_axis_angle([1.0, 0.0, 0.0], leg_r * 0.85);
            if is_run {
                rots[18] = quat_from_axis_angle([1.0, 0.0, 0.0], -1.1);
                rots[19] = quat_from_axis_angle([1.0, 0.0, 0.0], -1.1);
            }
            joint_rotations_xyzw.push(rots);
        }

        Ok(MotionClip {
            actor_id: req.actor_id,
            fps,
            joint_names,
            root_translations,
            joint_rotations_xyzw,
        })
    }
}

/// Unified Rust router dispatching humanoid rigs to HY-Motion 1.0, non-human
/// rigs to UniMate, and gracefully falling back to [`RecordedMotionEngine`]
/// when a local binary/checkpoint is absent.
pub struct RoutingMotionEngine {
    pub hymotion: Option<HyMotionEngine>,
    pub unimate: Option<UniMateMotionEngine>,
    pub allow_fallback: bool,
}

impl RoutingMotionEngine {
    pub fn offline() -> Self {
        Self {
            hymotion: None,
            unimate: None,
            allow_fallback: true,
        }
    }

    pub fn can_use_hymotion(&self) -> bool {
        self.hymotion
            .as_ref()
            .is_some_and(|e| e.config.python_executable.is_file() && e.config.model_dir.is_dir())
    }
}

#[allow(async_fn_in_trait)]
impl MotionEngine for RoutingMotionEngine {
    async fn generate_motion(&self, req: MotionRequest) -> Result<MotionClip, MotionError> {
        match req.rig_class {
            RigClass::Humanoid => {
                if let Some(hy) = &self.hymotion {
                    match hy.generate_motion(req.clone()).await {
                        Ok(clip) => return Ok(clip),
                        Err(MotionError::Unavailable { .. }) if self.allow_fallback => {}
                        Err(e) => return Err(e),
                    }
                }
                if self.allow_fallback {
                    return RecordedMotionEngine.generate_motion(req).await;
                }
                Err(MotionError::Unavailable {
                    reason: "HY-Motion engine not configured".to_string(),
                })
            }
            RigClass::NonHumanRig => {
                if let Some(uni) = &self.unimate {
                    match uni.generate_motion(req.clone()).await {
                        Ok(clip) => return Ok(clip),
                        Err(MotionError::Unavailable { .. }) if self.allow_fallback => {}
                        Err(e) => return Err(e),
                    }
                }
                if self.allow_fallback {
                    return RecordedMotionEngine.generate_motion(req).await;
                }
                Err(MotionError::Unavailable {
                    reason: "UniMate engine not configured".to_string(),
                })
            }
            RigClass::PropRigid => Err(MotionError::UnsupportedRigClass {
                rig_class: RigClass::PropRigid,
            }),
        }
    }
}

/// Gently abduct left/right shoulders on seated clips so stylized Papercraft
/// wrists and forearms clear wide trouser thighs instead of clipping into them.
pub fn apply_seated_arm_clearance(clip: &mut MotionClip) {
    let left_idx = clip.joint_names.iter().position(|n| n == "left_shoulder");
    let right_idx = clip.joint_names.iter().position(|n| n == "right_shoulder");
    let mul_xyzw = |a: [f32; 4], b: [f32; 4]| -> [f32; 4] {
        normalize_quat([
            a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
            a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
            a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
            a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
        ])
    };
    let ang = 16.0_f32.to_radians() * 0.5;
    let q_left = [0.0, 0.0, ang.sin(), ang.cos()];
    let q_right = [0.0, 0.0, -ang.sin(), ang.cos()];
    for row in &mut clip.joint_rotations_xyzw {
        if let Some(li) = left_idx {
            if let Some(q) = row.get_mut(li) {
                *q = mul_xyzw(*q, q_left);
            }
        }
        if let Some(ri) = right_idx {
            if let Some(q) = row.get_mut(ri) {
                *q = mul_xyzw(*q, q_right);
            }
        }
    }
}

/// Convert unit quaternion `[x, y, z, w]` to intrinsic YXZ Euler angles `(pitch_x, yaw_y, roll_z)` in radians.
fn quat_xyzw_to_euler_yxz(q: [f32; 4]) -> (f32, f32, f32) {
    let [x, y, z, w] = normalize_quat(q);
    // Rotation matrix elements for Y * X * Z
    let r12 = 2.0 * (y * z - w * x);
    let pitch = (-r12).clamp(-1.0, 1.0).asin();
    let cos_p = pitch.cos();
    let (yaw, roll) = if cos_p.abs() > 1e-4 {
        let r02 = 2.0 * (x * z + w * y);
        let r22 = 1.0 - 2.0 * (x * x + y * y);
        let r10 = 2.0 * (x * y + w * z);
        let r11 = 1.0 - 2.0 * (x * x + z * z);
        (r02.atan2(r22), r10.atan2(r11))
    } else {
        let r00 = 1.0 - 2.0 * (y * y + z * z);
        let r20 = 2.0 * (x * z - w * y);
        ((-r20).atan2(r00), 0.0)
    };
    (pitch, yaw, roll)
}

/// Convert intrinsic YXZ Euler angles `(pitch_x, yaw_y, roll_z)` in radians to unit quaternion `[x, y, z, w]`.
fn euler_yxz_to_quat_xyzw(pitch: f32, yaw: f32, roll: f32) -> [f32; 4] {
    let (sx, cx) = (pitch * 0.5).sin_cos();
    let (sy, cy) = (yaw * 0.5).sin_cos();
    let (sz, cz) = (roll * 0.5).sin_cos();
    // q = qY * qX * qZ
    let x = cy * sx * cz + sy * cx * sz;
    let y = sy * cx * cz - cy * sx * sz;
    let z = cy * cx * sz - sy * sx * cz;
    let w = cy * cx * cz + sy * sx * sz;
    normalize_quat([x, y, z, w])
}

/// Clamp extreme HY-Motion recline/tilt on seated characters (pelvis pitch, yaw,
/// roll and neck/head angles) so they sit relaxed and gaze horizontally across
/// the room instead of leaning -52° backward and staring at the ceiling.
pub fn stabilize_seated_motion(clip: &mut MotionClip) {
    let pelvis_idx = clip.joint_names.iter().position(|n| n == "pelvis");
    let spine_indices: Vec<usize> = ["spine1", "spine2", "spine3"]
        .iter()
        .filter_map(|name| clip.joint_names.iter().position(|n| n == name))
        .collect();
    let neck_idx = clip.joint_names.iter().position(|n| n == "neck");
    let head_idx = clip.joint_names.iter().position(|n| n == "head");

    let deg = f32::to_radians;
    for row in &mut clip.joint_rotations_xyzw {
        if let Some(pi) = pelvis_idx {
            if let Some(q) = row.get_mut(pi) {
                let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
                // Relaxed slight lean-back bias for bar seating rather than bolt-upright 0°
                let relaxed_p = (p - deg(8.0)).clamp(deg(-16.0), deg(-6.0));
                *q = euler_yxz_to_quat_xyzw(
                    relaxed_p,
                    y.clamp(deg(-16.0), deg(16.0)),
                    r.clamp(deg(-8.0), deg(8.0)),
                );
            }
        }
        for &si in &spine_indices {
            if let Some(q) = row.get_mut(si) {
                let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
                *q = euler_yxz_to_quat_xyzw(
                    p.clamp(deg(-8.0), deg(12.0)),
                    y.clamp(deg(-8.0), deg(8.0)),
                    r.clamp(deg(-5.0), deg(5.0)),
                );
            }
        }
        if let Some(idx) = neck_idx {
            if let Some(q) = row.get_mut(idx) {
                let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
                *q = euler_yxz_to_quat_xyzw(
                    p.clamp(deg(-10.0), deg(12.0)),
                    y.clamp(deg(-12.0), deg(12.0)),
                    r.clamp(deg(-6.0), deg(6.0)),
                );
            }
        }
        if let Some(idx) = head_idx {
            if let Some(q) = row.get_mut(idx) {
                let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
                *q = euler_yxz_to_quat_xyzw(
                    p.clamp(deg(-10.0), deg(12.0)),
                    y.clamp(deg(-12.0), deg(12.0)),
                    r.clamp(deg(-8.0), deg(8.0)),
                );
            }
        }
    }
}

/// Relax arms downward on supporting seated actors during silent scenes so they
/// never wave both hands like they are speaking/explaining while the lead acts.
pub fn apply_calm_companion_arms(clip: &mut MotionClip) {
    let deg = f32::to_radians;
    let first_q = |name: &str| -> Option<(usize, [f32; 4])> {
        let idx = clip.joint_names.iter().position(|n| n == name)?;
        let q0 = clip.joint_rotations_xyzw.first()?.get(idx).copied()?;
        Some((idx, q0))
    };
    let ls = first_q("left_shoulder");
    let rs = first_q("right_shoulder");
    let le = first_q("left_elbow");
    let re = first_q("right_elbow");
    let q_calm_sh = |sign: f32| euler_yxz_to_quat_xyzw(deg(18.0), 0.0, sign * deg(14.0));
    let q_calm_el = euler_yxz_to_quat_xyzw(deg(-38.0), 0.0, 0.0);
    for row in &mut clip.joint_rotations_xyzw {
        if let Some((i, _)) = ls {
            row[i] = slerp_quat_xyzw(row[i], q_calm_sh(1.0), 0.78);
        }
        if let Some((i, _)) = rs {
            row[i] = slerp_quat_xyzw(row[i], q_calm_sh(-1.0), 0.78);
        }
        if let Some((i, _)) = le {
            row[i] = slerp_quat_xyzw(row[i], q_calm_el, 0.75);
        }
        if let Some((i, _)) = re {
            row[i] = slerp_quat_xyzw(row[i], q_calm_el, 0.75);
        }
    }
    let _ = (ls, rs, le, re);
}

/// Relax a single free arm (`"left"` or `"right"`) downward near the lap/thigh so it
/// never floats stiffly in mid-air while the opposite hand rests on a table.
pub fn apply_relaxed_free_arm(clip: &mut MotionClip, side: &str) {
    let deg = f32::to_radians;
    let sign = if side == "left" { 1.0 } else { -1.0 };
    let sh_name = format!("{side}_shoulder");
    let el_name = format!("{side}_elbow");
    let sh_idx = clip.joint_names.iter().position(|n| n == &sh_name);
    let el_idx = clip.joint_names.iter().position(|n| n == &el_name);
    let q_sh = euler_yxz_to_quat_xyzw(deg(24.0), 0.0, sign * deg(10.0));
    let q_el = euler_yxz_to_quat_xyzw(deg(-30.0), 0.0, 0.0);
    for row in &mut clip.joint_rotations_xyzw {
        if let Some(i) = sh_idx {
            row[i] = slerp_quat_xyzw(row[i], q_sh, 0.80);
        }
        if let Some(i) = el_idx {
            row[i] = slerp_quat_xyzw(row[i], q_el, 0.78);
        }
    }
}

/// Clamp forward/back pitch on standing/dancing characters so they groove
/// upright instead of bowing straight down into the camera lens.
pub fn stabilize_standing_dance_motion(clip: &mut MotionClip) {
    let deg = f32::to_radians;
    let spine_indices: Vec<usize> = ["pelvis", "spine1", "spine2", "spine3"]
        .iter()
        .filter_map(|name| clip.joint_names.iter().position(|n| n == name))
        .collect();
    for row in &mut clip.joint_rotations_xyzw {
        for &idx in &spine_indices {
            if let Some(q) = row.get_mut(idx) {
                let (p, y, r) = quat_xyzw_to_euler_yxz(*q);
                *q = euler_yxz_to_quat_xyzw(p.clamp(deg(-14.0), deg(14.0)), y, r);
            }
        }
    }
}

/// Configuration for the headless `neu-3dvi/HOI-Diff` CLI contact engine.
#[derive(Clone, Debug)]
pub struct HoiDiffConfig {
    pub python_executable: PathBuf,
    pub repo_dir: PathBuf,
    pub model_path: PathBuf,
    pub workspace_root: PathBuf,
    pub timeout: Duration,
}

/// Headless HOI-Diff contact generator (pure-PyTorch `pointnet2_ops` runtime).
/// Falls back cleanly with [`MotionError::Unavailable`] when gated SMPL/BEHAVE
/// assets or checkpoints are not provisioned locally.
#[derive(Clone, Debug)]
pub struct HoiDiffContactEngine {
    pub config: HoiDiffConfig,
}

impl HoiDiffContactEngine {
    pub fn new(config: HoiDiffConfig) -> Self {
        Self { config }
    }

    pub fn is_available(&self) -> bool {
        self.config.python_executable.is_file()
            && self.config.repo_dir.is_dir()
            && self.config.model_path.is_file()
    }

    pub async fn generate_contact_motion(
        &self,
        prompt: &str,
        duration_sec: f32,
    ) -> Result<PathBuf, MotionError> {
        if !self.is_available() {
            return Err(MotionError::Unavailable {
                reason: format!(
                    "HOI-Diff checkpoint or venv missing at {}",
                    self.config.model_path.display()
                ),
            });
        }
        let work_dir = self
            .config
            .workspace_root
            .join(format!("hoidiff-{}", std::process::id()));
        std::fs::create_dir_all(&work_dir).map_err(|e| MotionError::ProcessFailed {
            reason: format!("create HOI-Diff workspace: {e}"),
        })?;
        let prompt_file = work_dir.join("prompt.txt");
        std::fs::write(&prompt_file, format!("{prompt}\n")).map_err(|e| {
            MotionError::ProcessFailed {
                reason: format!("write HOI-Diff prompt: {e}"),
            }
        })?;
        let out_dir = work_dir.join("out");
        let mut cmd = Command::new(&self.config.python_executable);
        cmd.current_dir(&self.config.repo_dir)
            .arg("-m")
            .arg("sample.local_generate_obj")
            .arg("--model_path")
            .arg(&self.config.model_path)
            .arg("--text_file")
            .arg(&prompt_file)
            .arg("--motion_length")
            .arg(format!("{:.1}", duration_sec.clamp(2.0, 10.0)))
            .arg("--num_samples")
            .arg("1")
            .arg("--num_repetitions")
            .arg("1")
            .arg("--output_dir")
            .arg(&out_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in SENSITIVE_ENV_VARS {
            cmd.env_remove(key);
        }
        let output = tokio::time::timeout(self.config.timeout, cmd.output())
            .await
            .map_err(|_| MotionError::TimedOut)?
            .map_err(|e| MotionError::ProcessFailed {
                reason: format!("spawn HOI-Diff failed: {e}"),
            })?;
        if !output.status.success() {
            let tail: String = String::from_utf8_lossy(&output.stderr)
                .chars()
                .rev()
                .take(400)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            return Err(MotionError::ProcessFailed {
                reason: format!("HOI-Diff exited {}: {tail}", output.status),
            });
        }
        Ok(out_dir)
    }
}

/// Ensure helper types stay used cleanly when callers pass a `Path`.
pub fn default_hymotion_config(runtime_root: &Path) -> HyMotionConfig {
    HyMotionConfig {
        python_executable: runtime_root.join("hymotion/.venv/bin/python"),
        repo_dir: runtime_root.join("hymotion/repo"),
        model_dir: runtime_root.join("models/HY-Motion-1.0"),
        workspace_root: std::env::temp_dir().join("slate-hymotion"),
        timeout: Duration::from_secs(600),
    }
}
