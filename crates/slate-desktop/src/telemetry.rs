//! Timeline compilation, scene spans, track tiles, and audio mix waveform
//! derived directly from Slate's `MovieDocument`.

#![forbid(unsafe_code)]

use crate::theme::{
    ACCENT_AMBER, ACCENT_COBALT, ACCENT_CORAL, ACCENT_EMERALD, ACCENT_SKY, ACCENT_VIOLET,
};
use slate_app::web_studio::{MovieDocument, MovieScene, MovieShot, StudioProject};

/// One scene span on the movie timeline so users can switch cleanly between
/// Scene 1, Scene 2, Scene 3, ...
#[derive(Clone, Debug)]
pub struct SceneSpan {
    pub act_index: usize,
    pub scene_index: usize,
    pub scene_id: String,
    pub title: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub shot_count: usize,
}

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
    /// Crisp two-line rounded span tiles with title, subtitle, and status dots.
    SpanTiles,
    /// Dense packed micro-bars for facial acting beats.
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

/// One swimlane track on the timeline.
#[derive(Clone, Debug)]
pub struct TimelineTrack {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub style: TrackStyle,
    pub accent_hex: u32,
    pub tiles: Vec<TimelineTile>,
}

/// One colored waveform curve inside the Sound mix strip.
#[derive(Clone, Debug)]
pub struct AudioSeries {
    pub label: String,
    pub color_hex: u32,
    /// Normalized `0.0..=1.0` sample per timeline frame.
    pub values: Vec<f32>,
}

/// Complete flattened timeline, scene spans, track tiles, and sound waveform.
#[derive(Clone, Debug)]
pub struct CompiledTimeline {
    pub fps: u32,
    pub total_frames: u32,
    pub scenes: Vec<SceneSpan>,
    pub shots: Vec<FlattenedShot>,
    pub tracks: Vec<TimelineTrack>,
    pub sound_series: Vec<AudioSeries>,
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

    /// Return the 0-based scene index containing `global_frame`.
    pub fn scene_index_at(&self, global_frame: u32) -> usize {
        for (idx, sc) in self.scenes.iter().enumerate() {
            if global_frame >= sc.start_frame && global_frame < sc.end_frame {
                return idx;
            }
        }
        self.scenes.len().saturating_sub(1)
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

/// Compile a `MovieDocument` into flattened scene spans, clean track span tiles,
/// and the Sound mix waveform.
pub fn compile_timeline(project: &StudioProject, movie: &MovieDocument) -> CompiledTimeline {
    let fps = movie.fps.max(1);
    let mut scenes = Vec::new();
    let mut shots = Vec::new();
    let mut cursor = 0u32;

    let mut shot_tiles = Vec::new();
    let mut camera_tiles = Vec::new();
    let mut actor_tiles = Vec::new();
    let mut prop_tiles = Vec::new();
    let mut facial_tiles = Vec::new();

    for (ai, act) in movie.acts.iter().enumerate() {
        for (si, scene) in act.scenes.iter().enumerate() {
            let scene_start = cursor;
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

                // 1. Shots & Scenes tile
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
                shot_tiles.push(TimelineTile {
                    id: format!("shot-{}", shot.id),
                    start_frame: start,
                    end_frame: end,
                    title: shot.title.clone(),
                    subtitle: format!(
                        "{:.1}s · {} cast",
                        f64::from(dur) / f64::from(fps),
                        shot.cast_character_ids.len()
                    ),
                    accent_hex: ACCENT_COBALT,
                    chips: shot_chips,
                    row_slot: 0,
                });

                // 2. Camera, Cast & Props from Choreography
                if let Some(choreo) = &shot.choreography {
                    if choreo.camera_cues.is_empty() {
                        camera_tiles.push(TimelineTile {
                            id: format!("cam-default-{}", shot.id),
                            start_frame: start,
                            end_frame: end,
                            title: "35mm Cinema".to_string(),
                            subtitle: "Auto framing".to_string(),
                            accent_hex: ACCENT_SKY,
                            chips: vec![ACCENT_SKY],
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
                                format!("{:.0}mm {support_tag}", cue.lens_mm)
                            } else {
                                format!("{} · {:.0}mm", cue.shot_size, cue.lens_mm)
                            };
                            let subtitle = if cue.note.trim().is_empty() {
                                support_tag
                            } else {
                                cue.note.clone()
                            };
                            camera_tiles.push(TimelineTile {
                                id: format!("cam-{}-{ci}", shot.id),
                                start_frame: start + local_s,
                                end_frame: (start + local_e).max(start + local_s + 1),
                                title,
                                subtitle,
                                accent_hex: if ci.is_multiple_of(2) {
                                    ACCENT_COBALT
                                } else {
                                    ACCENT_SKY
                                },
                                chips: vec![ACCENT_SKY],
                                row_slot: 0,
                            });
                        }
                    }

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
                            let sub = if wp.note.trim().is_empty() {
                                format!("speed {:.1}x", wp.speed)
                            } else {
                                wp.note.clone()
                            };
                            actor_tiles.push(TimelineTile {
                                id: format!("act-{}-{actor_idx}-{wi}", shot.id),
                                start_frame: start + ws,
                                end_frame: start + we,
                                title: format!("{actor_name} · {}", wp.action.as_str()),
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
                                title: format!("{actor_name} Stop"),
                                subtitle: format!("{:?} foot", stop.lead_foot),
                                accent_hex: ACCENT_CORAL,
                                chips: vec![ACCENT_CORAL],
                                row_slot: 1,
                            });
                        }
                    }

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
                            title: prop_title,
                            subtitle: format!("{:?}", inter.phase),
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
                        subtitle: "Cinema camera".to_string(),
                        accent_hex: ACCENT_SKY,
                        chips: vec![ACCENT_SKY],
                        row_slot: 0,
                    });
                }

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
                            subtitle: "Prop clip".to_string(),
                            accent_hex: ACCENT_AMBER,
                            chips: vec![ACCENT_AMBER],
                            row_slot: 1,
                        });
                    }
                }

                // 3. Facial Acting beats (packed micro-bars)
                for (fi, ft) in shot.facial_tracks.iter().enumerate() {
                    for (bi, beat) in ft.beats.iter().enumerate() {
                        let bs = beat.frame.min(dur.saturating_sub(1));
                        let be = ft
                            .beats
                            .get(bi + 1)
                            .map(|n| n.frame.min(dur))
                            .unwrap_or(dur)
                            .max(bs + 1);
                        facial_tiles.push(TimelineTile {
                            id: format!("face-{}-{fi}-{bi}", shot.id),
                            start_frame: start + bs,
                            end_frame: start + be,
                            title: beat.label.clone(),
                            subtitle: beat.emotion.clone(),
                            accent_hex: ACCENT_VIOLET,
                            chips: vec![ACCENT_VIOLET],
                            row_slot: (fi % 2) as u8,
                        });
                    }
                }
            }

            scenes.push(SceneSpan {
                act_index: ai,
                scene_index: si,
                scene_id: scene.id.clone(),
                title: scene.title.clone(),
                start_frame: scene_start,
                end_frame: cursor.max(scene_start + 1),
                shot_count: scene.shots.len(),
            });
        }
    }

    let total_frames = cursor.max(24);

    let mut tracks = vec![
        TimelineTrack {
            id: "shots".to_string(),
            label: "Shots".to_string(),
            detail: format!("{} shots", shots.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_COBALT,
            tiles: shot_tiles,
        },
        TimelineTrack {
            id: "camera".to_string(),
            label: "Camera".to_string(),
            detail: format!("{} setups", camera_tiles.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_SKY,
            tiles: camera_tiles,
        },
        TimelineTrack {
            id: "actors".to_string(),
            label: "Cast & Blocking".to_string(),
            detail: format!("{} beats", actor_tiles.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_EMERALD,
            tiles: actor_tiles,
        },
    ];
    if !prop_tiles.is_empty() {
        tracks.push(TimelineTrack {
            id: "props".to_string(),
            label: "Props".to_string(),
            detail: format!("{} events", prop_tiles.len()),
            style: TrackStyle::SpanTiles,
            accent_hex: ACCENT_AMBER,
            tiles: prop_tiles,
        });
    }
    if !facial_tiles.is_empty() {
        tracks.push(TimelineTrack {
            id: "facial".to_string(),
            label: "Expressions".to_string(),
            detail: format!("{} beats", facial_tiles.len()),
            style: TrackStyle::MicroBars,
            accent_hex: ACCENT_VIOLET,
            tiles: facial_tiles,
        });
    }

    let sound_series = build_sound_waveform(movie, &shots, total_frames, fps);

    CompiledTimeline {
        fps,
        total_frames,
        scenes,
        shots,
        tracks,
        sound_series,
    }
}

fn build_sound_waveform(
    movie: &MovieDocument,
    shots: &[FlattenedShot],
    total_frames: u32,
    fps: u32,
) -> Vec<AudioSeries> {
    let n = total_frames as usize;
    let mut dialogue_env = vec![0.0f32; n];
    let mut music_bed = vec![0.0f32; n];
    let mut sfx_ambience = vec![0.0f32; n];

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

            let base_music = 0.48 + 0.15 * (t * 1.4).sin() + 0.07 * (t * 3.7).cos();
            let duck = 1.0 - 0.65 * dlg_val;
            music_bed[gf] = (base_music * duck).clamp(0.08, 0.92);

            let mut sfx = 0.14 + 0.06 * ((t * 5.2 + 0.4).sin().abs());
            if let Some(choreo) = &shot.choreography {
                for inter in &choreo.prop_interactions {
                    if i64::from(local_f) >= inter.start_frame
                        && i64::from(local_f) <= inter.end_frame
                    {
                        sfx = sfx.max(0.56 + 0.20 * (t * 11.0).sin().abs());
                    }
                }
                for actor in &choreo.actors {
                    for stop in &actor.stops {
                        if i64::from(local_f) >= stop.plant_frame
                            && i64::from(local_f) <= stop.catch_frame
                        {
                            sfx = sfx.max(0.84);
                        }
                    }
                }
            }
            sfx_ambience[gf] = sfx.clamp(0.0, 1.0);
        }
    }

    vec![
        AudioSeries {
            label: "Music".to_string(),
            color_hex: ACCENT_AMBER,
            values: music_bed,
        },
        AudioSeries {
            label: "SFX".to_string(),
            color_hex: ACCENT_EMERALD,
            values: sfx_ambience,
        },
        AudioSeries {
            label: "Dialogue".to_string(),
            color_hex: ACCENT_SKY,
            values: dialogue_env,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate_app::config::Config;
    use slate_app::web_studio::{RuntimeAiConfig, StudioState};

    #[test]
    fn compiles_seeded_movie_into_scenes_tracks_and_sound() {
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
        let tl = compile_timeline(proj, movie);
        assert_eq!(tl.fps, 24);
        assert!(tl.total_frames >= 312);
        assert!(!tl.scenes.is_empty());
        assert_eq!(tl.shots.len(), 2);
        assert!(tl.tracks.len() >= 3);
        assert_eq!(tl.sound_series.len(), 3);
        assert_eq!(tl.sound_series[0].values.len(), tl.total_frames as usize);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
