//! Timeline compilation, track tile layout, and stacked audio / acting / Metal
//! GPU performance graph series derived directly from Slate's `MovieDocument`.

#![forbid(unsafe_code)]

use crate::theme::{
    ACCENT_AMBER, ACCENT_COBALT, ACCENT_CORAL, ACCENT_EMERALD, ACCENT_SKY, ACCENT_TEAL,
    ACCENT_VIOLET,
};
use slate_app::web_studio::{MovieDocument, MovieScene, MovieShot, StudioProject};
use std::collections::HashMap;

/// Flattened shot placement on the global movie timeline `[start_frame, end_frame)`.
#[derive(Clone, Debug)]
pub struct FlattenedShot {
    pub act_index: usize,
    pub scene_index: usize,
    pub shot_index: usize,
    pub act_title: String,
    pub scene_title: String,
    pub shot_id: String,
    pub shot_title: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub duration_frames: u32,
}

/// Visual rendering style for one timeline track row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackStyle {
    /// Rich two-line span tiles with header title, metadata subtitle, and chip dots.
    SpanTiles,
    /// Dense packed micro-bars (ideal for facial acting beats, keyframes, phonemes).
    MicroBars,
}

/// One color-coded tile or micro-bar on a timeline track.
#[derive(Clone, Debug)]
pub struct TimelineTile {
    pub id: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub title: String,
    pub subtitle: String,
    pub accent_hex: u32,
    pub chips: Vec<u32>,
    pub row_slot: u8,
}

/// One collapsible swimlane track on the timeline.
#[derive(Clone, Debug)]
pub struct TimelineTrack {
    pub id: String,
    pub section: &'static str,
    pub label: String,
    pub detail: String,
    pub style: TrackStyle,
    pub accent_hex: u32,
    pub tiles: Vec<TimelineTile>,
}

/// One colored waveform / area curve series inside a bottom stacked graph.
#[derive(Clone, Debug)]
pub struct GraphSeries {
    pub label: String,
    pub color_hex: u32,
    /// Normalized `0.0..=1.0` sample per timeline frame (or evenly resampled bucket).
    pub values: Vec<f32>,
}

/// One stacked area/line graph row in the bottom telemetry / audio strip.
#[derive(Clone, Debug)]
pub struct TelemetryGraph {
    pub id: &'static str,
    pub group: GraphFilter,
    pub title: String,
    pub subtitle: String,
    pub unit_top: String,
    pub unit_bottom: String,
    pub series: Vec<GraphSeries>,
}

/// Filter tabs for the bottom stacked graphs strip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphFilter {
    #[default]
    All,
    Audio,
    Acting,
    Camera,
    MetalPerf,
}

impl GraphFilter {
    pub const ALL_TABS: &'static [GraphFilter] = &[
        GraphFilter::All,
        GraphFilter::Audio,
        GraphFilter::Acting,
        GraphFilter::Camera,
        GraphFilter::MetalPerf,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All Graphs",
            Self::Audio => "Audio Mix",
            Self::Acting => "Acting & Motion",
            Self::Camera => "Camera Energy",
            Self::MetalPerf => "Metal GPU",
        }
    }
}

/// Complete flattened timeline + track tiles + stacked graph telemetry for one movie.
#[derive(Clone, Debug)]
pub struct CompiledTimeline {
    pub fps: u32,
    pub total_frames: u32,
    pub shots: Vec<FlattenedShot>,
    pub tracks: Vec<TimelineTrack>,
    pub graphs: Vec<TelemetryGraph>,
}

impl CompiledTimeline {
    /// Locate the shot owning `global_frame`, returning `(shot_meta, local_frame)`.
    pub fn locate_frame(&self, global_frame: u32) -> Option<(&FlattenedShot, u32)> {
        if self.shots.is_empty() {
            return None;
        }
        for sh in &self.shots {
            if global_frame >= sh.start_frame && global_frame < sh.end_frame {
                return Some((sh, global_frame - sh.start_frame));
            }
        }
        let last = self.shots.last()?;
        Some((last, last.duration_frames.saturating_sub(1)))
    }
}

/// Resolve the scene & shot references for a `FlattenedShot`.
pub fn resolve_scene_and_shot<'a>(
    movie: &'a MovieDocument,
    flat: &FlattenedShot,
) -> Option<(&'a MovieScene, &'a MovieShot)> {
    let act = movie.acts.get(flat.act_index)?;
    let scene = act.scenes.get(flat.scene_index)?;
    let shot = scene.shots.get(flat.shot_index)?;
    Some((scene, shot))
}

/// Build the full flattened timeline, Xcode-Metal-trace-inspired multi-track tiles,
/// and stacked audio/acting/Metal-perf area graphs for `movie`.
pub fn compile_timeline(
    project: &StudioProject,
    movie: &MovieDocument,
    render_times_ms: &HashMap<u32, f32>,
) -> CompiledTimeline {
    let fps = movie.fps.max(1);
    let mut shots = Vec::new();
    let mut cursor = 0u32;

    let mut shot_tiles = Vec::new();
    let mut camera_tiles = Vec::new();
    let mut actor_tiles = Vec::new();
    let mut prop_tiles = Vec::new();
    let mut facial_tiles = Vec::new();
    let mut dialogue_tiles = Vec::new();

    for (ai, act) in movie.acts.iter().enumerate() {
        for (si, scene) in act.scenes.iter().enumerate() {
            for (shi, shot) in scene.shots.iter().enumerate() {
                let dur = shot.duration_frames.max(1);
                let start = cursor;
                let end = cursor.saturating_add(dur);
                cursor = end;

                shots.push(FlattenedShot {
                    act_index: ai,
                    scene_index: si,
                    shot_index: shi,
                    act_title: act.title.clone(),
                    scene_title: scene.title.clone(),
                    shot_id: shot.id.clone(),
                    shot_title: shot.title.clone(),
                    start_frame: start,
                    end_frame: end,
                    duration_frames: dur,
                });

                // 1. Shot tile (Cobalt)
                let mut shot_chips = Vec::new();
                if shot.choreography.is_some() {
                    shot_chips.push(ACCENT_EMERALD);
                }
                if !shot.facial_tracks.is_empty() {
                    shot_chips.push(ACCENT_VIOLET);
                }
                if !shot.prop_placements.is_empty() {
                    shot_chips.push(ACCENT_AMBER);
                }
                if !shot.dialogue_cues.is_empty() {
                    shot_chips.push(ACCENT_SKY);
                }
                shot_tiles.push(TimelineTile {
                    id: format!("shot-{}", shot.id),
                    start_frame: start,
                    end_frame: end,
                    title: shot.title.clone(),
                    subtitle: format!(
                        "{dur} frames · {:.2}s · {} cast",
                        f64::from(dur) / f64::from(fps),
                        shot.cast_character_ids.len()
                    ),
                    accent_hex: ACCENT_COBALT,
                    chips: shot_chips,
                    row_slot: 0,
                });

                // 2. Camera & Blocking & Props from ChoreographyScript
                if let Some(choreo) = &shot.choreography {
                    // Camera setups / cues
                    if choreo.camera_cues.is_empty() {
                        camera_tiles.push(TimelineTile {
                            id: format!("cam-default-{}", shot.id),
                            start_frame: start,
                            end_frame: end,
                            title: "35mm Studio Camera".to_string(),
                            subtitle: "Default framing".to_string(),
                            accent_hex: ACCENT_COBALT,
                            chips: vec![ACCENT_COBALT],
                            row_slot: 0,
                        });
                    } else {
                        for (ci, cue) in choreo.camera_cues.iter().enumerate() {
                            let local_s = cue.frame.clamp(0, i64::from(dur)) as u32;
                            let local_e = choreo
                                .camera_cues
                                .get(ci + 1)
                                .map(|n| {
                                    n.frame.clamp(i64::from(local_s + 1), i64::from(dur)) as u32
                                })
                                .unwrap_or(dur);
                            let support_tag = cue
                                .support
                                .map(|s| format!("{s:?}"))
                                .unwrap_or_else(|| "Track".to_string());
                            let title = if cue.shot_size.trim().is_empty() {
                                format!("{:.0}mm {}", cue.lens_mm, support_tag)
                            } else {
                                format!("{} · {:.0}mm", cue.shot_size, cue.lens_mm)
                            };
                            let subtitle = if cue.note.trim().is_empty() {
                                format!("{support_tag} · f{local_s}–{local_e}")
                            } else {
                                cue.note.clone()
                            };
                            camera_tiles.push(TimelineTile {
                                id: format!("cam-{}-{ci}", shot.id),
                                start_frame: start + local_s,
                                end_frame: (start + local_e).max(start + local_s + 1),
                                title,
                                subtitle,
                                accent_hex: if ci % 2 == 0 {
                                    ACCENT_COBALT
                                } else {
                                    ACCENT_SKY
                                },
                                chips: vec![ACCENT_COBALT],
                                row_slot: 0,
                            });
                        }
                    }

                    // Actor blocking segments + braking stops
                    for (actor_idx, actor) in choreo.actors.iter().enumerate() {
                        let actor_name = project
                            .characters
                            .iter()
                            .find(|c| c.id == actor.actor_id)
                            .map(|c| c.spec.name.clone())
                            .unwrap_or_else(|| actor.actor_id.clone());

                        for (wi, wp) in actor.waypoints.iter().enumerate() {
                            let ws = wp.frame.clamp(0, i64::from(dur)) as u32;
                            let we = actor
                                .waypoints
                                .get(wi + 1)
                                .map(|n| n.frame.clamp(i64::from(ws + 1), i64::from(dur)) as u32)
                                .unwrap_or(dur);
                            if we <= ws {
                                continue;
                            }
                            let label = format!("{actor_name} · {}", wp.action.as_str());
                            let sub = if wp.note.trim().is_empty() {
                                format!("spd {:.1}x · energy {:.0}%", wp.speed, wp.energy * 100.0)
                            } else {
                                wp.note.clone()
                            };
                            actor_tiles.push(TimelineTile {
                                id: format!("act-{}-{actor_idx}-{wi}", shot.id),
                                start_frame: start + ws,
                                end_frame: start + we,
                                title: label,
                                subtitle: sub,
                                accent_hex: ACCENT_EMERALD,
                                chips: vec![ACCENT_EMERALD],
                                row_slot: (actor_idx % 2) as u8,
                            });
                        }

                        for (bi, stop) in actor.stops.iter().enumerate() {
                            let bs = stop.plant_frame.clamp(0, i64::from(dur)) as u32;
                            let be =
                                stop.settle_frame.clamp(i64::from(bs + 1), i64::from(dur)) as u32;
                            actor_tiles.push(TimelineTile {
                                id: format!("stop-{}-{actor_idx}-{bi}", shot.id),
                                start_frame: start + bs,
                                end_frame: start + be,
                                title: format!("{actor_name} Brake ({:?})", stop.lead_foot),
                                subtitle: format!("plant f{bs} -> settle f{be}"),
                                accent_hex: ACCENT_CORAL,
                                chips: vec![ACCENT_CORAL],
                                row_slot: 1,
                            });
                        }
                    }

                    // Prop interactions
                    for (pi, inter) in choreo.prop_interactions.iter().enumerate() {
                        let ps = inter.start_frame.clamp(0, i64::from(dur)) as u32;
                        let pe = inter.end_frame.clamp(i64::from(ps + 1), i64::from(dur)) as u32;
                        let prop_title = project
                            .objects
                            .iter()
                            .find(|o| o.id == inter.prop_id)
                            .map(|o| o.title.clone())
                            .unwrap_or_else(|| inter.prop_id.clone());
                        prop_tiles.push(TimelineTile {
                            id: format!("prop-{}-{pi}", shot.id),
                            start_frame: start + ps,
                            end_frame: start + pe,
                            title: format!("{prop_title} ({:?})", inter.phase),
                            subtitle: if inter.note.trim().is_empty() {
                                format!("{:?}", inter.hand)
                            } else {
                                inter.note.clone()
                            },
                            accent_hex: ACCENT_AMBER,
                            chips: vec![ACCENT_AMBER],
                            row_slot: 0,
                        });
                    }
                } else {
                    camera_tiles.push(TimelineTile {
                        id: format!("cam-static-{}", shot.id),
                        start_frame: start,
                        end_frame: end,
                        title: "35mm Establishing".to_string(),
                        subtitle: "Auto-framed stage camera".to_string(),
                        accent_hex: ACCENT_COBALT,
                        chips: vec![ACCENT_COBALT],
                        row_slot: 0,
                    });
                }

                // Static/animated prop placements when no interaction tile covers the shot
                for (oi, placed) in shot.prop_placements.iter().enumerate() {
                    if let Some(clip) = &placed.active_clip {
                        let prop_title = project
                            .objects
                            .iter()
                            .find(|o| o.id == placed.object_id)
                            .map(|o| o.title.clone())
                            .unwrap_or_else(|| placed.object_id.clone());
                        prop_tiles.push(TimelineTile {
                            id: format!("clip-{}-{oi}", shot.id),
                            start_frame: start,
                            end_frame: end,
                            title: format!("{prop_title} · {clip}"),
                            subtitle: "Papercraft clip".to_string(),
                            accent_hex: ACCENT_AMBER,
                            chips: vec![ACCENT_AMBER],
                            row_slot: 1,
                        });
                    }
                }

                // 3. Facial acting beats (dense packed Violet micro-bars)
                for (fi, ft) in shot.facial_tracks.iter().enumerate() {
                    for (bi, beat) in ft.beats.iter().enumerate() {
                        let bs = beat.frame.min(dur.saturating_sub(1));
                        let be = ft
                            .beats
                            .get(bi + 1)
                            .map(|n| n.frame.min(dur))
                            .unwrap_or(dur)
                            .max(bs + 1);
                        let active_channels = beat.expression.len();
                        facial_tiles.push(TimelineTile {
                            id: format!("face-{}-{fi}-{bi}", shot.id),
                            start_frame: start + bs,
                            end_frame: start + be,
                            title: beat.label.clone(),
                            subtitle: format!(
                                "{} · {active_channels} ch",
                                if beat.emotion.is_empty() {
                                    "beat"
                                } else {
                                    beat.emotion.as_str()
                                }
                            ),
                            accent_hex: ACCENT_VIOLET,
                            chips: vec![ACCENT_VIOLET],
                            row_slot: (fi % 2) as u8,
                        });
                    }
                }

                // 4. Dialogue cues (Sky cyan)
                for dlg in &shot.dialogue_cues {
                    let ds = dlg.start_frame.min(dur.saturating_sub(1));
                    let de = dlg.end_frame.min(dur).max(ds + 1);
                    let speaker = project
                        .characters
                        .iter()
                        .find(|c| c.id == dlg.speaker_character_id)
                        .map(|c| c.spec.name.clone())
                        .unwrap_or_else(|| dlg.speaker_character_id.clone());
                    dialogue_tiles.push(TimelineTile {
                        id: format!("dlg-{}-{}", shot.id, dlg.id),
                        start_frame: start + ds,
                        end_frame: start + de,
                        title: format!("{speaker}: \"{}\"", dlg.text),
                        subtitle: dlg.delivery.clone(),
                        accent_hex: ACCENT_SKY,
                        chips: vec![ACCENT_SKY],
                        row_slot: 0,
                    });
                }
            }
        }
    }

    let total_frames = cursor.max(24);

    let tracks = vec![
        TimelineTrack {
            id: "shots".to_string(),
            section: "Sequence",
            label: "Shots & Cuts".to_string(),
            detail: format!("{} shots", shots.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_COBALT,
            tiles: shot_tiles,
        },
        TimelineTrack {
            id: "camera".to_string(),
            section: "Sequence",
            label: "Camera Setups".to_string(),
            detail: format!("{} cues", camera_tiles.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_SKY,
            tiles: camera_tiles,
        },
        TimelineTrack {
            id: "actors".to_string(),
            section: "Performance",
            label: "Actor Blocking".to_string(),
            detail: format!("{} segments", actor_tiles.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_EMERALD,
            tiles: actor_tiles,
        },
        TimelineTrack {
            id: "props".to_string(),
            section: "Performance",
            label: "Props & Rig Clips".to_string(),
            detail: format!("{} events", prop_tiles.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_AMBER,
            tiles: prop_tiles,
        },
        TimelineTrack {
            id: "facial".to_string(),
            section: "Performance",
            label: "ARKit Facial Beats".to_string(),
            detail: format!("{} beats", facial_tiles.len()),
            style: TrackStyle::MicroBars,
            accent_hex: ACCENT_VIOLET,
            tiles: facial_tiles,
        },
        TimelineTrack {
            id: "dialogue".to_string(),
            section: "Sound",
            label: "Dialogue & Voice".to_string(),
            detail: format!("{} cues", dialogue_tiles.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_SKY,
            tiles: dialogue_tiles,
        },
    ];

    let graphs = build_telemetry_graphs(movie, &shots, total_frames, fps, render_times_ms);

    CompiledTimeline {
        fps,
        total_frames,
        shots,
        tracks,
        graphs,
    }
}

fn build_telemetry_graphs(
    movie: &MovieDocument,
    shots: &[FlattenedShot],
    total_frames: u32,
    fps: u32,
    render_times_ms: &HashMap<u32, f32>,
) -> Vec<TelemetryGraph> {
    let n = total_frames as usize;
    let mut dialogue_env = vec![0.0f32; n];
    let mut music_bed = vec![0.0f32; n];
    let mut sfx_ambience = vec![0.0f32; n];

    let mut facial_energy = vec![0.0f32; n];
    let mut body_motion = vec![0.0f32; n];
    let mut camera_velocity = vec![0.0f32; n];
    let mut metal_ms_norm = vec![0.0f32; n];

    let mut max_metal_ms = 8.0f32;
    for &ms in render_times_ms.values() {
        if ms > max_metal_ms {
            max_metal_ms = ms;
        }
    }

    for flat in shots {
        let Some((_scene, shot)) = resolve_scene_and_shot(movie, flat) else {
            continue;
        };
        for local_f in 0..flat.duration_frames {
            let gf = (flat.start_frame + local_f) as usize;
            if gf >= n {
                break;
            }
            let t = f32::from(local_f as u16) / fps.max(1) as f32;

            // Dialogue waveform envelope (modulated syllable peaks inside dialogue cues)
            let mut dlg_val = 0.0f32;
            for cue in &shot.dialogue_cues {
                if local_f >= cue.start_frame && local_f <= cue.end_frame {
                    let span = (cue.end_frame.saturating_sub(cue.start_frame)).max(1) as f32;
                    let u = (local_f - cue.start_frame) as f32 / span;
                    let env = (u * std::f32::consts::PI).sin().powf(0.45);
                    let syllables = 0.55
                        + 0.45
                            * ((u * 29.0).sin().abs() * 0.65 + (u * 13.0 + 0.7).cos().abs() * 0.35);
                    dlg_val = dlg_val.max((0.85 * env * syllables).clamp(0.0, 1.0));
                }
            }
            dialogue_env[gf] = dlg_val;

            // Sidechain-ducked music bed (matching Slate's PcmSoundMixer -12 dB speech ducking)
            let base_music = 0.52 + 0.16 * (t * 1.4).sin() + 0.08 * (t * 3.7).cos();
            let duck = 1.0 - 0.68 * dlg_val;
            music_bed[gf] = (base_music * duck).clamp(0.08, 0.95);

            // SFX & Ambience energy (spikes at prop interactions & braking stops)
            let mut sfx = 0.18 + 0.07 * ((t * 5.2 + 0.4).sin().abs());
            if let Some(choreo) = &shot.choreography {
                for inter in &choreo.prop_interactions {
                    if i64::from(local_f) >= inter.start_frame
                        && i64::from(local_f) <= inter.end_frame
                    {
                        sfx = sfx.max(0.58 + 0.22 * (t * 11.0).sin().abs());
                    }
                }
                for actor in &choreo.actors {
                    for stop in &actor.stops {
                        if i64::from(local_f) >= stop.plant_frame
                            && i64::from(local_f) <= stop.catch_frame
                        {
                            sfx = sfx.max(0.88);
                        }
                    }
                }
            }
            sfx_ambience[gf] = sfx.clamp(0.0, 1.0);

            // Facial acting blendshape intensity (sum of active ARKit weights)
            let mut face_sum = 0.0f32;
            for ft in &shot.facial_tracks {
                let (expr, stretch) = ft.evaluate_at_frame(local_f as f32);
                let s: f32 = expr.values().copied().sum::<f32>() + stretch.abs() * 3.0;
                face_sum = face_sum.max((s / 3.2).clamp(0.0, 1.0));
            }
            facial_energy[gf] = face_sum;

            // Body motion energy from choreography waypoints
            let mut body_val = 0.12f32;
            if let Some(choreo) = &shot.choreography {
                for actor in &choreo.actors {
                    if let Some(wp) = actor
                        .waypoints
                        .iter()
                        .rev()
                        .find(|w| w.frame <= i64::from(local_f))
                        .or_else(|| actor.waypoints.first())
                    {
                        let action_boost = match wp.action.as_str() {
                            "Run" | "Jump" | "Dance" => 0.85,
                            "Walk" | "Wave" => 0.55,
                            _ => 0.22,
                        };
                        body_val =
                            body_val.max((action_boost * wp.energy * wp.speed).clamp(0.0, 1.0));
                    }
                }

                // Camera velocity / cut impulse
                let mut cam_v = 0.14f32;
                for pair in choreo.camera_cues.windows(2) {
                    let a = &pair[0];
                    let b = &pair[1];
                    if i64::from(local_f) >= a.frame && i64::from(local_f) <= b.frame {
                        let df = (b.frame - a.frame).max(1) as f32;
                        let dx = b.position[0] - a.position[0];
                        let dy = b.position[1] - a.position[1];
                        let dz = b.position[2] - a.position[2];
                        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                        cam_v = if df <= 1.5 && dist > 0.2 {
                            1.0
                        } else {
                            ((dist / df) * 10.0).clamp(0.1, 0.92)
                        };
                    }
                }
                camera_velocity[gf] = cam_v;
            }
            body_motion[gf] = body_val;

            // Measured Metal GPU frame render time (normalized against max_metal_ms)
            if let Some(&ms) = render_times_ms.get(&(gf as u32)) {
                metal_ms_norm[gf] = (ms / max_metal_ms).clamp(0.04, 1.0);
            }
        }
    }

    vec![
        TelemetryGraph {
            id: "audio-mix",
            group: GraphFilter::Audio,
            title: "Sound & Sidechain Mix".to_string(),
            subtitle: "Dialogue · Music (ducked) · SFX".to_string(),
            unit_top: "0 dB".to_string(),
            unit_bottom: "-60 dB".to_string(),
            series: vec![
                GraphSeries {
                    label: "Music Bed".to_string(),
                    color_hex: ACCENT_AMBER,
                    values: music_bed,
                },
                GraphSeries {
                    label: "SFX / Ambience".to_string(),
                    color_hex: ACCENT_EMERALD,
                    values: sfx_ambience,
                },
                GraphSeries {
                    label: "Dialogue".to_string(),
                    color_hex: ACCENT_SKY,
                    values: dialogue_env,
                },
            ],
        },
        TelemetryGraph {
            id: "acting-motion",
            group: GraphFilter::Acting,
            title: "Performance & ARKit Acting".to_string(),
            subtitle: "52-ch Facial Weight · Body Motion".to_string(),
            unit_top: "100%".to_string(),
            unit_bottom: "0%".to_string(),
            series: vec![
                GraphSeries {
                    label: "Body Motion".to_string(),
                    color_hex: ACCENT_EMERALD,
                    values: body_motion,
                },
                GraphSeries {
                    label: "Facial ARKit".to_string(),
                    color_hex: ACCENT_VIOLET,
                    values: facial_energy,
                },
            ],
        },
        TelemetryGraph {
            id: "camera-energy",
            group: GraphFilter::Camera,
            title: "Camera Velocity & Cuts".to_string(),
            subtitle: "Dolly Speed · Edit Spikes".to_string(),
            unit_top: "Cut".to_string(),
            unit_bottom: "Lock".to_string(),
            series: vec![GraphSeries {
                label: "Camera Energy".to_string(),
                color_hex: ACCENT_COBALT,
                values: camera_velocity,
            }],
        },
        TelemetryGraph {
            id: "metal-perf",
            group: GraphFilter::MetalPerf,
            title: "Metal Render Frame Time".to_string(),
            subtitle: format!("Peak {:.1} ms/f (41.7 ms budget)", max_metal_ms),
            unit_top: format!("{:.0}ms", max_metal_ms),
            unit_bottom: "0ms".to_string(),
            series: vec![GraphSeries {
                label: "Render ms".to_string(),
                color_hex: ACCENT_TEAL,
                values: metal_ms_norm,
            }],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate_app::config::Config;
    use slate_app::web_studio::{RuntimeAiConfig, StudioState};

    #[test]
    fn compiles_seeded_movie_into_tracks_and_graphs() {
        let dir = std::env::temp_dir().join(format!(
            "slate-desktop-telemetry-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = Config::from_map(
            [
                ("SLATE_RUN_MODE".into(), "offline".into()),
                ("SLATE_STORAGE_DIR".into(), dir.display().to_string()),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
        let state = StudioState::open(
            dir.clone(),
            slate_app::web_studio::resolve_repo_root(),
            RuntimeAiConfig::from_config(&cfg),
        )
        .unwrap();
        let db = state.db.read().unwrap();
        let proj = &db.projects[0];
        let movie = &proj.movies[0];
        let tl = compile_timeline(proj, movie, &HashMap::new());
        assert_eq!(tl.fps, 24);
        assert!(tl.total_frames >= 312);
        assert_eq!(tl.shots.len(), 2);
        assert_eq!(tl.tracks.len(), 6);
        assert_eq!(tl.graphs.len(), 4);
        assert_eq!(
            tl.graphs[0].series[0].values.len(),
            tl.total_frames as usize
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
