//! Pure-Rust ARKit track compositor & Papercraft `perform()` facial solver.
//!
//! Combines `soniqo/speech-swift` Audio2Face-3D lip-sync curves (lower face /
//! speech channels during dialogue) with DeepSeek emotional acting curves
//! (upper face / gaze / blinks / silent beats), then runs the exact bone +
//! morph solver from `viewer/papercraft/studio/expressions.mjs` so Blender
//! receives resolved ARKit + corrective shape keys, `jaw` / `eye_left` /
//! `eye_right` bone rotations, and `head` squash-stretch scales.

#![forbid(unsafe_code)]

use crate::papercraft::character::{FacialPerformanceTrack, ARKIT_CHANNELS};
use serde::{Deserialize, Serialize};
use slate_ports::LipSyncTrack;
use std::collections::BTreeMap;

/// Spoken dialogue window used to blend Audio2Face over DeepSeek acting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueSpan {
    pub speaker_id: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub text: String,
}

/// Resolved per-frame facial animation payload ready for Blender Assembly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SolvedFacialFrame {
    pub frame: u32,
    /// All active ARKit (52) + corrective (4: `SmileOpenLeft/Right`, `LidArcLeft/Right`) weights.
    pub shape_keys: BTreeMap<String, f32>,
    /// Jaw bone Euler XYZ radians (`[0.34 * open, (jawLeft - jawRight) * 0.085, 0.0]`).
    pub jaw_rotation_euler_rad: [f32; 3],
    /// Jaw bone Z offset relative to rest (`0.049 * jawForward`).
    pub jaw_z_offset: f32,
    /// Performer-left (`+X`) eyeball Euler YXZ radians.
    pub eye_left_euler_rad: [f32; 3],
    /// Performer-right (`-X`) eyeball Euler YXZ radians.
    pub eye_right_euler_rad: [f32; 3],
    /// Head bone squash-stretch scale factor `[1/sqrt(s), s, 1/sqrt(s)]`.
    pub head_scale: [f32; 3],
}

fn clamp01(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn smoothstep01(x: f32) -> f32 {
    let t = clamp01(x);
    t * t * (3.0 - 2.0 * t)
}

fn is_lower_face_channel(name: &str) -> bool {
    name.starts_with("jaw") || name.starts_with("mouth") || name == "tongueOut"
}

fn is_smile_or_frown(name: &str) -> bool {
    name.starts_with("mouthSmile") || name.starts_with("mouthFrown")
}

/// Sample a [`FacialPerformanceTrack`] at `frame`, returning `(weights, head_stretch)`.
pub fn sample_acting_track(
    track: &FacialPerformanceTrack,
    frame: u32,
) -> (BTreeMap<String, f32>, f32) {
    let mut out = BTreeMap::new();
    if track.beats.is_empty() {
        return (out, 0.0);
    }
    let f = frame as i64;
    if f <= track.beats[0].frame as i64 {
        let b = &track.beats[0];
        for (k, &v) in &b.expression {
            if v > 1e-4 {
                out.insert(k.clone(), clamp01(v));
            }
        }
        return (out, b.head_stretch.clamp(-0.10, 0.14));
    }
    let last = &track.beats[track.beats.len() - 1];
    if f >= last.frame as i64 {
        for (k, &v) in &last.expression {
            if v > 1e-4 {
                out.insert(k.clone(), clamp01(v));
            }
        }
        return (out, last.head_stretch.clamp(-0.10, 0.14));
    }
    let mut idx = 0;
    for i in 0..track.beats.len() - 1 {
        if f >= track.beats[i].frame as i64 && f <= track.beats[i + 1].frame as i64 {
            idx = i;
            break;
        }
    }
    let a = &track.beats[idx];
    let b = &track.beats[idx + 1];
    let span = (b.frame as i64 - a.frame as i64).max(1) as f32;
    let raw_t = ((f - a.frame as i64) as f32 / span).clamp(0.0, 1.0);
    let t = match a.easing {
        crate::papercraft::character::BeatEasing::Hold => {
            if raw_t >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        crate::papercraft::character::BeatEasing::Linear => raw_t,
        crate::papercraft::character::BeatEasing::Snap => raw_t.powf(0.45),
        crate::papercraft::character::BeatEasing::EaseInOut => smoothstep01(raw_t),
    };
    for &ch in ARKIT_CHANNELS {
        let va = a.expression.get(ch).copied().unwrap_or(0.0);
        let vb = b.expression.get(ch).copied().unwrap_or(0.0);
        let v = va + (vb - va) * t;
        if v > 1e-4 {
            out.insert(ch.to_string(), clamp01(v));
        }
    }
    let stretch = a.head_stretch + (b.head_stretch - a.head_stretch) * t;
    (out, stretch.clamp(-0.10, 0.14))
}

/// Compute dialogue blend weight in `[0.0, 1.0]` with a 3-frame ease-in/ease-out ramp.
fn dialogue_blend_weight(frame: u32, spans: &[DialogueSpan]) -> f32 {
    let mut best = 0.0f32;
    for s in spans {
        if s.end_frame <= s.start_frame {
            continue;
        }
        let fade = 3.0f32;
        if frame >= s.start_frame && frame <= s.end_frame {
            let enter = ((frame - s.start_frame) as f32 / fade).min(1.0);
            let exit = ((s.end_frame - frame) as f32 / fade).min(1.0);
            best = best.max(smoothstep01(enter.min(exit)));
        }
    }
    best
}

/// Merge Audio2Face lip-sync frames with DeepSeek acting beats across `0..total_frames`.
///
/// - During dialogue spans (smoothstep 3-frame ramps): Audio2Face owns lower-face
///   speech channels (`jaw*`, `mouth*`, `tongueOut`), while DeepSeek owns upper-face
///   emotion/gaze/blinks plus a clamped `0.35x` emotional bias on smile/frown.
/// - Outside dialogue spans: DeepSeek owns all 52 channels.
pub fn merge_arkit_tracks(
    _fps: u32,
    total_frames: u32,
    dialogue_spans: &[DialogueSpan],
    lipsync_track: Option<&LipSyncTrack>,
    acting_track: Option<&FacialPerformanceTrack>,
) -> Vec<(BTreeMap<String, f32>, f32)> {
    let mut lip_by_frame: BTreeMap<u32, &BTreeMap<String, f32>> = BTreeMap::new();
    if let Some(lip) = lipsync_track {
        for f in &lip.frames {
            lip_by_frame.insert(f.frame, &f.weights);
        }
    }

    let mut out = Vec::with_capacity(total_frames as usize);
    for frame in 0..total_frames {
        let (acting_w, stretch) = acting_track
            .map(|t| sample_acting_track(t, frame))
            .unwrap_or_default();
        let lip_blend = if lipsync_track.is_some() {
            dialogue_blend_weight(frame, dialogue_spans)
        } else {
            0.0
        };
        if lip_blend <= 1e-4 {
            out.push((acting_w, stretch));
            continue;
        }
        let lip_w = lip_by_frame.get(&frame).copied();
        let mut merged = BTreeMap::new();
        for &ch in ARKIT_CHANNELS {
            let a = acting_w.get(ch).copied().unwrap_or(0.0);
            let val = if is_lower_face_channel(ch) {
                let l = lip_w
                    .and_then(|m| m.get(ch).copied())
                    .map(clamp01)
                    .unwrap_or(0.0);
                let bias = if is_smile_or_frown(ch) {
                    (a * 0.35).min(0.45)
                } else {
                    0.0
                };
                clamp01(a * (1.0 - lip_blend) + (l + bias) * lip_blend)
            } else {
                a
            };
            if val > 1e-4 {
                merged.insert(ch.to_string(), val);
            }
        }
        out.push((merged, stretch));
    }
    out
}

fn cap_sum(map: &mut BTreeMap<String, f32>, keys: &[&str], max_sum: f32) {
    let sum: f32 = keys
        .iter()
        .map(|k| map.get(*k).copied().unwrap_or(0.0))
        .sum();
    if sum > max_sum && sum > 1e-6 {
        let scale = max_sum / sum;
        for &k in keys {
            if let Some(v) = map.get_mut(k) {
                *v *= scale;
            }
        }
    }
}

/// Exact pure-Rust port of Papercraft's `perform()` solver from
/// `viewer/papercraft/studio/expressions.mjs`.
pub fn solve_papercraft_facial_frame(
    frame: u32,
    input: &BTreeMap<String, f32>,
    head_stretch: f32,
) -> SolvedFacialFrame {
    let mut a: BTreeMap<String, f32> = ARKIT_CHANNELS
        .iter()
        .map(|&ch| {
            let v = input.get(ch).copied().unwrap_or(0.0);
            (ch.to_string(), clamp01(v))
        })
        .collect();
    let get = |m: &BTreeMap<String, f32>, k: &str| m.get(k).copied().unwrap_or(0.0);

    let raw_jaw = get(&a, "jawOpen");
    let raw_close = get(&a, "mouthClose");
    let mut open = raw_jaw
        .max(0.72 * get(&a, "tongueOut"))
        .max(0.21 * get(&a, "mouthFunnel"));
    // Honor subtle closed-lip smirks where the actor requests mouthClose alongside tiny jawOpen:
    // keep the jaw closed (open = 0.0), and let mouth_close = open * raw_close stay 0.0 so the
    // center lower lip NEVER lifts above the mouth corners into an inverted frown.
    if raw_close >= 0.25 && raw_jaw <= 0.16 && get(&a, "tongueOut") < 0.1 {
        open = 0.0;
    }
    a.insert("jawOpen".to_string(), open);

    // Bilateral lip press closes lips smoothly when jaw isn't wide open.
    let press_min = get(&a, "mouthPressLeft").min(get(&a, "mouthPressRight"));
    let press = smoothstep01(press_min / 0.45)
        * (1.0 - smoothstep01((open - 0.16) / 0.22))
        * (1.0
            - get(&a, "mouthFunnel")
                .max(get(&a, "mouthPucker"))
                .max(get(&a, "tongueOut")));
    let mouth_close = open * raw_close.max(0.92 * press);
    a.insert("mouthClose".to_string(), mouth_close);

    let travel = get(&a, "jawLeft") - get(&a, "jawRight");
    cap_sum(&mut a, &["mouthPucker", "mouthFunnel"], 1.15);
    cap_sum(
        &mut a,
        &["mouthClose", "mouthRollLower", "mouthRollUpper"],
        1.0,
    );
    cap_sum(
        &mut a,
        &["mouthShrugLower", "mouthPressLeft", "mouthPressRight"],
        1.0 + open,
    );

    let jaw_rotation_euler_rad = [0.34 * open, travel * 0.085, 0.0];
    let jaw_z_offset = 0.049 * get(&a, "jawForward");

    let mut eye_left_euler_rad = [0.0f32; 3];
    let mut eye_right_euler_rad = [0.0f32; 3];

    for (side, s) in [("Right", -1.0f32), ("Left", 1.0f32)] {
        let blink_k = format!("eyeBlink{side}");
        let lid = get(&a, &blink_k);
        let blink = lid + (1.0 - lid) * smoothstep01((lid - 0.84) / 0.12);
        a.insert(blink_k, blink);

        let smile_k = format!("mouthSmile{side}");
        let frown_k = format!("mouthFrown{side}");
        let stretch_k = format!("mouthStretch{side}");
        let dimple_k = format!("mouthDimple{side}");
        cap_sum(&mut a, &[&smile_k, &frown_k], 1.05);
        cap_sum(&mut a, &[&smile_k, &stretch_k, &dimple_k], 1.28);

        let smile_open = open * get(&a, &smile_k);
        let lid_arc = 4.0 * blink * (1.0 - blink);
        a.insert(format!("SmileOpen{side}"), smile_open);
        a.insert(format!("LidArc{side}"), lid_arc);

        let up = get(&a, &format!("eyeLookUp{side}")) - get(&a, &format!("eyeLookDown{side}"));
        let out = get(&a, &format!("eyeLookOut{side}")) - get(&a, &format!("eyeLookIn{side}"));
        let look_down = (-up).max(0.0);
        let vergence = 0.024 * (1.0 - 0.6 * out.abs()) * (1.0 - blink);
        let euler = [-0.34 * up, s * (0.39 * out - vergence), 0.0];
        if s > 0.0 {
            eye_left_euler_rad = euler;
        } else {
            eye_right_euler_rad = euler;
        }

        let brow_down = get(&a, &format!("browDown{side}"));
        let brow_up = get(&a, "browInnerUp").max(get(&a, &format!("browOuterUp{side}")));
        let brow_furrow = brow_down * (1.0 - 0.55 * brow_up);
        let wide_k = format!("eyeWide{side}");
        let squint_k = format!("eyeSquint{side}");
        let cheek_k = format!("cheekSquint{side}");
        let wide = get(&a, &wide_k) * (1.0 - 0.35 * brow_furrow) * (1.0 - 0.28 * look_down);
        let squint = clamp01(get(&a, &squint_k) + 0.16 * brow_furrow * (1.0 - 0.7 * wide));
        let cheek = clamp01(get(&a, &cheek_k) * (1.0 - 0.30 * blink));
        a.insert(wide_k.clone(), wide);
        a.insert(squint_k.clone(), squint);
        a.insert(cheek_k, cheek);
        cap_sum(&mut a, &[&wide_k, &squint_k], 1.0);

        for prefix in [
            "eyeSquint",
            "eyeWide",
            "eyeLookUp",
            "eyeLookDown",
            "eyeLookIn",
            "eyeLookOut",
        ] {
            let k = format!("{prefix}{side}");
            if let Some(v) = a.get_mut(&k) {
                *v *= 1.0 - blink;
            }
        }
    }

    let clamped_stretch = if head_stretch.is_finite() {
        head_stretch.clamp(-0.10, 0.14)
    } else {
        0.0
    };
    let s = 1.0 + clamped_stretch;
    let inv_sqrt = 1.0 / s.sqrt();
    let head_scale = [inv_sqrt, s, inv_sqrt];

    let shape_keys = a
        .into_iter()
        .filter(|(_, v)| *v > 1e-4)
        .collect::<BTreeMap<_, _>>();

    SolvedFacialFrame {
        frame,
        shape_keys,
        jaw_rotation_euler_rad,
        jaw_z_offset,
        eye_left_euler_rad,
        eye_right_euler_rad,
        head_scale,
    }
}

/// Temporal post-processor elevating solved ARKit sequences to theatrical animation
/// standards:
/// 1. Reshapes multi-frame closed blink plateaus or 1-frame snap-opens into crisp
///    asymmetric curves (fast close, 1-frame peak, eased multi-frame open), keeping
///    `LidArc` and lid-attenuated eye keys synchronized for clean eyelid clearance.
/// 2. Compresses slow linear horizontal gaze pans into ballistic 3-frame saccades
///    with crisp fixation holds while preserving binocular vergence.
/// 3. Adds subtle living micro-saccades and gentle breathing `head_scale` so holds
///    never freeze like a mannequin.
pub fn refine_solved_facial_sequence(frames: &mut [SolvedFacialFrame], fps: u32) {
    let n = frames.len();
    if n < 8 {
        return;
    }
    let fps_f = fps.max(1) as f32;
    let time_scale = (fps_f / 24.0).clamp(0.5, 4.0);

    let set_weight = |sk: &mut BTreeMap<String, f32>, key: &str, val: f32| {
        if val > 1e-4 {
            sk.insert(key.to_string(), clamp01(val));
        } else {
            sk.remove(key);
        }
    };

    // 1. Detect ballistic eye saccades FIRST so nearby blinks align onto gaze transitions
    let old_yaw: Vec<f32> = frames
        .iter()
        .map(|f| 0.5 * (f.eye_left_euler_rad[1] + f.eye_right_euler_rad[1]))
        .collect();
    let mut new_yaw = old_yaw.clone();
    let mut saccade_midpoints: Vec<usize> = Vec::new();
    let mut si = 0;
    while si + 4 < n {
        let step0 = old_yaw[si + 1] - old_yaw[si];
        if step0.abs() > 0.004 {
            let dir = step0.signum();
            let start = si;
            let mut j = si + 1;
            while j + 1 < n {
                let d = old_yaw[j + 1] - old_yaw[j];
                if d * dir >= -0.002 && d.abs() >= 0.003 {
                    j += 1;
                } else {
                    break;
                }
            }
            let len = j - start;
            let total_delta = (old_yaw[j] - old_yaw[start]).abs();
            if (4..=18).contains(&len) && total_delta >= 0.14 {
                let y0 = old_yaw[start];
                let y1 = old_yaw[j];
                let mid = start + (len / 3);
                saccade_midpoints.push(mid);
                for (k, yaw_slot) in new_yaw.iter_mut().enumerate().take(j + 1).skip(start) {
                    // Instantaneous ballistic jump at mid so blink-masked saccades crack open ALREADY on target!
                    let s = if k < mid { 0.0 } else { 1.0 };
                    *yaw_slot = y0 + (y1 - y0) * s;
                }
                si = j;
                continue;
            }
        }
        si += 1;
    }

    // 2. Asymmetric theatrical blink shaping (per side) with blink-triggered saccade snapping
    //    and languid 5-frame eased open + subtle brow coupling.
    for side in ["Left", "Right"] {
        let blink_k = format!("eyeBlink{side}");
        let lid_arc_k = format!("LidArc{side}");
        let brow_down_k = format!("browDown{side}");
        let orig_blink: Vec<f32> = frames
            .iter()
            .map(|f| f.shape_keys.get(&blink_k).copied().unwrap_or(0.0))
            .collect();
        // Capture clean open-eye baseline squint BEFORE clearing/shifting blinks so no frame ever drops to 0.00!
        let squint_k = format!("eyeSquint{side}");
        let open_squint_samples: Vec<f32> = frames
            .iter()
            .enumerate()
            .filter_map(|(idx, fr)| {
                if orig_blink[idx] < 0.35 {
                    fr.shape_keys
                        .get(&squint_k)
                        .copied()
                        .map(|v| (v / (1.0 - orig_blink[idx]).max(0.2)).min(1.0))
                } else {
                    None
                }
            })
            .collect();
        let median_squint = if open_squint_samples.is_empty() {
            0.22
        } else {
            let mut s = open_squint_samples;
            s.sort_by(|a, b| a.total_cmp(b));
            s[s.len() / 2]
        };
        let mut new_blink = orig_blink.clone();
        let mut touched = vec![false; n];
        let mut added_blink = vec![0.0f32; n];

        let mut i = 0;
        while i < n {
            if orig_blink[i] >= 0.72 {
                let run_start = i;
                while i < n && orig_blink[i] >= 0.72 {
                    i += 1;
                }
                let run_end = i; // exclusive
                let run_len = run_end - run_start;
                let snap_open = run_end < n && orig_blink[run_end] < 0.25;
                let snap_close = run_start > 0 && orig_blink[run_start - 1] < 0.25;
                if run_len >= 2 || snap_open || snap_close {
                    let mut baseline = 0.0f32;
                    let back_idx = run_start.saturating_sub(3);
                    let fwd_idx = (run_end + 5).min(n - 1);
                    if back_idx < run_start && orig_blink[back_idx] < 0.30 {
                        baseline = baseline.max(orig_blink[back_idx]);
                    }
                    if fwd_idx >= run_end && orig_blink[fwd_idx] < 0.30 {
                        baseline = baseline.max(orig_blink[fwd_idx]);
                    }
                    baseline = baseline.min(0.28);

                    let raw_peak = if run_len >= 3 {
                        run_start + 1
                    } else {
                        run_start + (run_len / 2)
                    };
                    // Only snap a blink onto the RETURN saccade (last midpoint) so the glance-away
                    // stays a crisp open-eyed dart leading the head instead of two identical blink-swaps!
                    let peak = saccade_midpoints
                        .last()
                        .copied()
                        .filter(|&m| m.abs_diff(raw_peak) <= 12)
                        .unwrap_or(raw_peak);

                    // Clear old plateau window around raw_peak back down to soft-lid baseline
                    let clear_start = run_start.saturating_sub((2.0 * time_scale).round() as usize);
                    let clear_end = (run_end + (5.0 * time_scale).round() as usize).min(n);
                    for j in clear_start..clear_end {
                        if new_blink[j] > baseline {
                            new_blink[j] = baseline;
                            touched[j] = true;
                        }
                    }

                    // Asymmetric theatrical curve: 2f fast close -> 1f shut -> 5f languid ease-out open
                    let close_f = (2.0 * time_scale).round().max(1.0) as isize;
                    let open_f = (5.0 * time_scale).round().max(2.0) as isize;
                    for offset in -close_f..=open_f {
                        let idx_i = peak as isize + offset;
                        if idx_i < 0 || idx_i >= n as isize {
                            continue;
                        }
                        let idx = idx_i as usize;
                        let target = if offset == 0 {
                            1.0
                        } else if offset < 0 {
                            let u = (-offset) as f32 / (close_f + 1) as f32;
                            1.0 - (u * u * 1.18).min(1.0)
                        } else {
                            let u = offset as f32 / open_f as f32;
                            match (open_f, offset) {
                                (5, 1) => 0.72,
                                (5, 2) => 0.44,
                                (5, 3) => 0.22,
                                (5, 4) => 0.09,
                                (5, 5) => 0.03,
                                _ => (1.0 - u).powf(2.0),
                            }
                        };
                        let val = baseline.max(target);
                        if val > new_blink[idx] {
                            new_blink[idx] = val;
                        }
                        if target > 0.25 {
                            added_blink[idx] = added_blink[idx].max(target);
                        }
                        touched[idx] = true;
                    }
                }
            } else {
                i += 1;
            }
        }

        for f in 0..n {
            if !touched[f] {
                continue;
            }
            let b = clamp01(new_blink[f]);
            let sk = &mut frames[f].shape_keys;
            set_weight(sk, &blink_k, b);
            set_weight(sk, &lid_arc_k, 4.0 * b * (1.0 - b));
            if added_blink[f] > 0.0 {
                let bd = sk.get(&brow_down_k).copied().unwrap_or(0.0);
                set_weight(sk, &brow_down_k, (bd + 0.10 * added_blink[f]).min(1.0));
            }
            for prefix in [
                "eyeSquint",
                "eyeWide",
                "eyeLookUp",
                "eyeLookDown",
                "eyeLookIn",
                "eyeLookOut",
            ] {
                let k = format!("{prefix}{side}");
                if let Some(v) = sk.get(&k).copied() {
                    let unblinked = if orig_blink[f] < 0.85 {
                        (v / (1.0 - orig_blink[f]).max(0.15)).min(1.0)
                    } else if prefix == "eyeSquint" {
                        median_squint
                    } else {
                        v
                    };
                    set_weight(sk, &k, unblinked * (1.0 - b));
                } else if prefix == "eyeSquint" && b < 0.90 {
                    // Restore warm baseline squint if cleared plateau originally had 0.0 under a closed lid
                    set_weight(sk, &k, median_squint * (1.0 - b));
                }
            }
        }
    }

    // 3. Apply saccade delta + subtle living micro-saccades & breathing head_scale
    for (f, frame) in frames.iter_mut().enumerate() {
        let dyaw_saccade = new_yaw[f] - old_yaw[f];
        let t = f as f32 / fps_f;
        let blink_l = frame.shape_keys.get("eyeBlinkLeft").copied().unwrap_or(0.0);
        let blink_r = frame
            .shape_keys
            .get("eyeBlinkRight")
            .copied()
            .unwrap_or(0.0);
        let open_factor = 1.0 - blink_l.max(blink_r);
        // Subtle genre-neutral physiological micro-saccades so open holds stay alive
        let micro_yaw = (0.008 * (t * 3.1).sin() + 0.005 * (t * 4.7).cos()) * open_factor;
        let micro_pitch = (0.006 * (t * 1.8 + 0.8).sin()) * open_factor;

        frame.eye_left_euler_rad[1] += dyaw_saccade + micro_yaw;
        frame.eye_right_euler_rad[1] += dyaw_saccade + micro_yaw;
        frame.eye_left_euler_rad[0] += micro_pitch;
        frame.eye_right_euler_rad[0] += micro_pitch;

        let breath_ds = 0.006 * (t * 1.55).sin();
        let base_s = frame.head_scale[1];
        let new_s = (base_s + breath_ds).clamp(0.90, 1.14);
        let inv_sqrt = 1.0 / new_s.sqrt();
        frame.head_scale = [inv_sqrt, new_s, inv_sqrt];
    }

    // 4. Prevent glassy unblinking droughts: if any blink-free span exceeds ~2.6s (62f @ 24fps),
    //    insert a single crisp asymmetric theatrical blink midway through that span.
    let max_gap = (2.6 * fps_f).round() as usize;
    if n > max_gap {
        let mut peaks: Vec<usize> = Vec::new();
        for (f, fr) in frames.iter().enumerate() {
            let bl = fr.shape_keys.get("eyeBlinkLeft").copied().unwrap_or(0.0);
            if bl >= 0.90 && peaks.last().is_none_or(|&prev| f > prev + 8) {
                peaks.push(f);
            }
        }
        let mut insert_peaks: Vec<usize> = Vec::new();
        let mut cursor = 0usize;
        for p in peaks.iter().copied().chain(std::iter::once(n)) {
            if p - cursor > max_gap {
                let mid = cursor + (p - cursor) / 2;
                if mid >= 8 && mid + 8 < n {
                    insert_peaks.push(mid);
                }
            }
            cursor = p;
        }
        for peak in insert_peaks {
            let close_f = (2.0 * time_scale).round().max(1.0) as isize;
            let open_f = (5.0 * time_scale).round().max(2.0) as isize;
            for offset in -close_f..=open_f {
                let idx_i = peak as isize + offset;
                if idx_i < 0 || idx_i >= n as isize {
                    continue;
                }
                let idx = idx_i as usize;
                let target = if offset == 0 {
                    1.0
                } else if offset < 0 {
                    let u = (-offset) as f32 / (close_f + 1) as f32;
                    1.0 - (u * u * 1.18).min(1.0)
                } else {
                    match (open_f, offset) {
                        (5, 1) => 0.72,
                        (5, 2) => 0.44,
                        (5, 3) => 0.22,
                        (5, 4) => 0.09,
                        (5, 5) => 0.03,
                        _ => (1.0 - offset as f32 / open_f as f32).powf(2.0),
                    }
                };
                for side in ["Left", "Right"] {
                    let blink_k = format!("eyeBlink{side}");
                    let lid_arc_k = format!("LidArc{side}");
                    let sk = &mut frames[idx].shape_keys;
                    let cur = sk.get(&blink_k).copied().unwrap_or(0.0);
                    let b = cur.max(target);
                    set_weight(sk, &blink_k, b);
                    set_weight(sk, &lid_arc_k, 4.0 * b * (1.0 - b));
                    if b >= 0.85 {
                        for prefix in [
                            "eyeSquint",
                            "eyeWide",
                            "eyeLookUp",
                            "eyeLookDown",
                            "eyeLookIn",
                            "eyeLookOut",
                        ] {
                            sk.remove(&format!("{prefix}{side}"));
                        }
                    }
                }
            }
        }
    }
}

/// Convenience helper: merge lip-sync + acting and solve all frames in one call.
pub fn build_solved_facial_sequence(
    fps: u32,
    total_frames: u32,
    dialogue_spans: &[DialogueSpan],
    lipsync_track: Option<&LipSyncTrack>,
    acting_track: Option<&FacialPerformanceTrack>,
) -> Vec<SolvedFacialFrame> {
    let mut seq: Vec<SolvedFacialFrame> = merge_arkit_tracks(
        fps,
        total_frames,
        dialogue_spans,
        lipsync_track,
        acting_track,
    )
    .into_iter()
    .enumerate()
    .map(|(f, (weights, stretch))| solve_papercraft_facial_frame(f as u32, &weights, stretch))
    .collect();
    refine_solved_facial_sequence(&mut seq, fps);
    seq
}

/// Generate subtle living idle facial motion (asynchronous natural blinks,
/// gentle gaze shifts, soft micro-smile, and calm breathing head scale) for
/// supporting cast members so nobody appears frozen like a mannequin.
pub fn build_idle_living_facial_sequence(
    fps: u32,
    total_frames: u32,
    seed: u64,
) -> Vec<SolvedFacialFrame> {
    let fps_f = fps.max(1) as f32;
    let phase = (seed as f32 * 1.37) % std::f32::consts::TAU;
    let blink_period = 3.4 + ((seed % 7) as f32) * 0.22;
    let mut out = Vec::with_capacity(total_frames as usize);

    for f in 0..total_frames {
        let t = f as f32 / fps_f;
        let mut w = BTreeMap::new();

        // Suppress opening blinks for the first 1.1s so supporting cast never steals focus on frame 0
        let cycle = (t + phase * 0.4) % blink_period;
        let blink = if t >= 1.1 && cycle < 0.24 {
            let u = cycle / 0.24;
            (u * std::f32::consts::PI).sin().powf(1.4)
        } else {
            0.0
        };
        if blink > 0.01 {
            w.insert("eyeBlinkLeft".to_string(), blink);
            w.insert("eyeBlinkRight".to_string(), blink);
        }

        let gaze_x = ((t * 0.48 + phase).sin() * 0.14).clamp(-0.22, 0.22);
        let gaze_y = ((t * 0.31 + phase * 1.3).cos() * 0.06).clamp(-0.12, 0.12);
        if gaze_x > 0.0 {
            w.insert("eyeLookOutLeft".to_string(), gaze_x);
            w.insert("eyeLookInRight".to_string(), gaze_x);
        } else if gaze_x < 0.0 {
            w.insert("eyeLookInLeft".to_string(), -gaze_x);
            w.insert("eyeLookOutRight".to_string(), -gaze_x);
        }
        if gaze_y > 0.0 {
            w.insert("eyeLookUpLeft".to_string(), gaze_y);
            w.insert("eyeLookUpRight".to_string(), gaze_y);
        } else if gaze_y < 0.0 {
            w.insert("eyeLookDownLeft".to_string(), -gaze_y);
            w.insert("eyeLookDownRight".to_string(), -gaze_y);
        }

        let smile = 0.08 + 0.04 * (t * 0.55 + phase).sin();
        w.insert("mouthSmileLeft".to_string(), smile);
        w.insert("mouthSmileRight".to_string(), smile * 0.9);
        let brow = 0.04 + 0.03 * (t * 0.4 + phase * 0.7).sin();
        w.insert("browInnerUp".to_string(), brow);

        let breathe_stretch = 0.008 * (t * 1.55 + phase).sin();
        out.push(solve_papercraft_facial_frame(f, &w, breathe_stretch));
    }
    out
}
