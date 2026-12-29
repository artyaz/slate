//! Clean, native macOS GPUI Studio view for Slate.
//!
//! Layout hierarchy (zero developer clutter, zero sidebars, zero telemetry bloat):
//!   1. Slim macOS title bar: Film selector · Scene 1, Scene 2, … + Scene · Model pill · New Film · Export
//!   2. Full-width Apple Metal 3D video player (real sculpted characters, hair, cloth wardrobe, terrain, props)
//!      with trackpad scroll scrubbing, calm transport bar, and background multi-agent pipeline overlay
//!   3. Directly under video: Unified timestamped comments composer + all comments together with clickable
//!      visual timestamp badges & one-click "Revise Scene from Comments"
//!   4. Bottom: Clean precision timeline with span tiles, comment pins, and optional Sound mix waveform
//!   5. Modal sheets (triggered from macOS top menus or buttons): New Film, New Scene, Models & Endpoints, Projects

#![forbid(unsafe_code)]

use crate::backend::{
    format_open_comments_for_ai, AiConfigSnapshot, PipelineEvent, PipelineRequest, StudioBackend,
    PROVIDER_PRESETS,
};
use crate::metal_renderer::{
    export_frames_to_mp4, load_png_as_rendered_frame, MetalRenderer, RenderedFrame,
};
use crate::telemetry::{compile_timeline, CompiledTimeline};
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::{
    category_hex, format_comment_timestamp, format_timecode, hex, hex_a, ACCENT_AMBER,
    ACCENT_COBALT, ACCENT_CORAL, ACCENT_EMERALD, BG_BAR, BG_CARD, BG_CARD_HOVER, BG_PANEL,
    BG_STAGE, BG_WINDOW, BORDER_STRONG, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::timeline_view::{render_timeline_panel, TimelineRenderProps};
use gpui::{
    actions, div, img, prelude::*, px, App, Context, Entity, FocusHandle, Focusable, KeyBinding,
    MouseButton, ObjectFit, ScrollDelta, ScrollEvent, SharedString, Subscription, Window,
};
use slate_app::pipeline_orchestrator::render_scene_with_blender;
use slate_app::web_studio::{
    MovieDocument, ReviewCommentCategory, StudioProject, StudioState, TimelineComment,
    UpdateAiConfigBody,
};
use slate_media::{BlenderRenderTier, RuntimeStatus};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

actions!(
    slate_studio,
    [
        QuitApp,
        OpenNewFilmModal,
        OpenNewSceneModal,
        OpenProjectsModal,
        OpenModelsModal,
        CloseModal,
        ExportVideo,
        ReviseFromComments,
        TogglePlay,
        StepPrevFrame,
        StepNextFrame,
        PrevComment,
        NextComment,
        RenderSequence,
    ]
);

/// Register macOS & desktop studio keybindings.
pub fn bind_studio_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", QuitApp, None),
        KeyBinding::new("cmd-n", OpenNewFilmModal, None),
        KeyBinding::new("cmd-shift-n", OpenNewSceneModal, None),
        KeyBinding::new("cmd-o", OpenProjectsModal, None),
        KeyBinding::new("cmd-,", OpenModelsModal, None),
        KeyBinding::new("escape", CloseModal, None),
        KeyBinding::new("cmd-e", ExportVideo, None),
        KeyBinding::new("cmd-r", RenderSequence, None),
        KeyBinding::new("space", TogglePlay, Some("SlateStudio")),
        KeyBinding::new("left", StepPrevFrame, Some("SlateStudio")),
        KeyBinding::new("right", StepNextFrame, Some("SlateStudio")),
        KeyBinding::new("[", PrevComment, Some("SlateStudio")),
        KeyBinding::new("]", NextComment, Some("SlateStudio")),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    NewFilm,
    NewScene,
    Models,
    Projects,
}

#[derive(Clone, Debug)]
pub struct PipelineStatus {
    pub step: u32,
    pub total: u32,
    pub label: String,
}

enum RenderCommand {
    RenderFrame {
        generation: u64,
        project: StudioProject,
        movie: MovieDocument,
        timeline: CompiledTimeline,
        frame: u32,
        width: u32,
        height: u32,
    },
    RenderSequence {
        generation: u64,
        state: StudioState,
        project: StudioProject,
        movie: MovieDocument,
        timeline: CompiledTimeline,
        scene_index: usize,
        width: u32,
        height: u32,
    },
    ExportMp4 {
        state: StudioState,
        project: StudioProject,
        movie: MovieDocument,
        timeline: CompiledTimeline,
        scene_index: usize,
        output_path: PathBuf,
    },
}

enum RenderEvent {
    Ready {
        backend_label: &'static str,
    },
    Frame {
        generation: u64,
        frame: RenderedFrame,
    },
    SequenceProgress {
        generation: u64,
        done: u32,
        total: u32,
    },
    SequenceDone {
        generation: u64,
        count: u32,
    },
    ExportDone(Result<String, String>),
}

const ALL_CATEGORIES: &[ReviewCommentCategory] = &[
    ReviewCommentCategory::General,
    ReviewCommentCategory::Camera,
    ReviewCommentCategory::Motion,
    ReviewCommentCategory::Acting,
    ReviewCommentCategory::Lighting,
    ReviewCommentCategory::Audio,
];

pub struct SlateStudio {
    pub focus_handle: FocusHandle,
    pub backend: StudioBackend,
    pub projects: Vec<StudioProject>,
    pub selected_project_id: String,
    pub selected_movie_id: String,
    pub timeline: CompiledTimeline,
    pub ai_config: AiConfigSnapshot,

    // Playback & Metal Render Worker
    pub current_frame: u32,
    pub is_playing: bool,
    pub timeline_zoom: f32,
    pub show_sound: bool,
    pub render_generation: u64,
    pub frame_cache: BTreeMap<u32, RenderedFrame>,
    pub latest_frame: Option<RenderedFrame>,
    pub metal_backend_label: &'static str,
    pub render_progress: Option<(u32, u32)>,
    pub is_exporting: bool,
    render_tx: mpsc::Sender<RenderCommand>,
    render_rx: mpsc::Receiver<RenderEvent>,
    scroll_accum: f32,

    // Automated Multi-Agent Pipeline
    pub pipeline_status: Option<PipelineStatus>,
    pipeline_rx: Option<mpsc::Receiver<PipelineEvent>>,

    // Unified Timestamped Review Comments
    pub comment_input: Entity<TextInput>,
    pub comment_category: ReviewCommentCategory,
    pub comment_range_start: Option<u32>,
    pub show_only_open_comments: bool,
    pub selected_comment_id: Option<String>,

    // Clean Modal Sheets (hidden by default)
    pub active_modal: ActiveModal,
    pub new_film_title_input: Entity<TextInput>,
    pub new_film_premise_input: Entity<TextInput>,
    pub new_film_scene_input: Entity<TextInput>,
    pub new_film_auto_scene: bool,
    pub new_film_aspect: String,
    pub new_film_duration_secs: u32,

    pub new_scene_prompt_input: Entity<TextInput>,
    pub new_scene_auto: bool,
    pub new_scene_duration_secs: u32,

    pub ai_endpoint_input: Entity<TextInput>,
    pub ai_model_input: Entity<TextInput>,
    pub ai_key_input: Entity<TextInput>,
    pub ai_timeout_input: Entity<TextInput>,
    pub gemini_endpoint_input: Entity<TextInput>,
    pub gemini_tts_model_input: Entity<TextInput>,
    pub gemini_keys_input: Entity<TextInput>,
    pub clear_api_key_flag: bool,
    pub clear_gemini_keys_flag: bool,
    pub runtime_status: RuntimeStatus,

    // Calm transient toast feedback
    pub status_banner: Option<(String, bool)>,
    pub _subscriptions: Vec<Subscription>,
}

impl Focusable for SlateStudio {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SlateStudio {
    pub fn new(backend: StudioBackend, cx: &mut Context<Self>) -> Self {
        let projects = backend.projects_snapshot();
        let selected_project_id = projects.first().map(|p| p.id.clone()).unwrap_or_default();
        let selected_movie_id = projects
            .first()
            .and_then(|p| p.movies.first())
            .map(|m| m.id.clone())
            .unwrap_or_default();
        let ai_config = backend.ai_config();

        let timeline = if let (Some(p), Some(m)) = (
            projects.first(),
            projects.first().and_then(|p| p.movies.first()),
        ) {
            compile_timeline(p, m)
        } else {
            CompiledTimeline {
                fps: 24,
                total_frames: 144,
                scenes: vec![],
                shots: vec![],
                tracks: vec![],
                sound_series: vec![],
            }
        };

        // Spawn dedicated Metal 3D render worker so the UI never freezes.
        let (render_tx, worker_rx) = mpsc::channel::<RenderCommand>();
        let (worker_tx, render_rx) = mpsc::channel::<RenderEvent>();
        let storage_dir = backend.storage_dir();
        let worker_rt = backend.runtime.clone();
        std::thread::Builder::new()
            .name("slate-blender-renderer".to_string())
            .spawn(move || run_metal_render_worker(storage_dir, worker_rt, worker_rx, worker_tx))
            .expect("spawn blender render worker");

        let comment_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "Leave a comment anchored to the current timestamp (Enter to post)…",
                "",
            )
        });

        let new_film_title_input = cx.new(|cx| TextInput::new(cx, "e.g. Ember at Midnight", ""));
        let new_film_premise_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "What film should we create? Describe the character, world, and mood…",
                "",
            )
        });
        let new_film_scene_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "What happens in Scene 1? (or leave on Auto-generate)",
                "",
            )
        });

        let new_scene_prompt_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "What happens next in this scene? (or leave on Auto-generate)",
                "",
            )
        });

        // Default to Command Code · Muse Ember 1.1 if user hasn't configured an endpoint yet
        let init_endpoint = if ai_config.endpoint.trim().is_empty() {
            PROVIDER_PRESETS[0].endpoint.to_string()
        } else {
            ai_config.endpoint.clone()
        };
        let init_model = if ai_config.model.trim().is_empty() {
            PROVIDER_PRESETS[0].default_model.to_string()
        } else {
            ai_config.model.clone()
        };

        let ai_endpoint_input = cx
            .new(|cx| TextInput::new(cx, "https://api.commandcode.ai/provider/v1", init_endpoint));
        let ai_model_input = cx.new(|cx| TextInput::new(cx, "meta/muse-ember-1.1", init_model));
        let ai_key_input = cx.new(|cx| {
            TextInput::new(
                cx,
                if ai_config.has_api_key {
                    "Saved API key (leave blank to keep)"
                } else {
                    "Paste API key (stored locally, 0600 permissions)"
                },
                "",
            )
            .masked(true)
        });
        let ai_timeout_input =
            cx.new(|cx| TextInput::new(cx, "120", ai_config.timeout_secs.to_string()));
        let gemini_endpoint_input = cx.new(|cx| {
            TextInput::new(
                cx,
                slate_agents::DEFAULT_GEMINI_BASE_URL,
                ai_config.gemini_endpoint.clone(),
            )
        });
        let gemini_tts_model_input = cx.new(|cx| {
            TextInput::new(
                cx,
                slate_agents::DEFAULT_GEMINI_TTS_MODEL,
                ai_config.gemini_tts_model.clone(),
            )
        });
        let gemini_keys_input = cx.new(|cx| {
            TextInput::new(
                cx,
                if ai_config.has_gemini_keys {
                    "Saved Gemini keys (leave blank to keep)"
                } else {
                    "Paste one or more Gemini API keys, comma-separated"
                },
                "",
            )
            .masked(true)
        });
        let runtime_status = backend.runtime_status();

        let sub_comment = cx.subscribe(&comment_input, |this, _, ev: &TextInputEvent, cx| {
            if matches!(ev, TextInputEvent::Submit) {
                this.submit_comment(cx);
            }
        });

        let studio = Self {
            focus_handle: cx.focus_handle(),
            backend,
            projects,
            selected_project_id,
            selected_movie_id,
            timeline,
            ai_config,
            current_frame: 0,
            is_playing: false,
            timeline_zoom: 1.0,
            show_sound: true,
            render_generation: 1,
            frame_cache: BTreeMap::new(),
            latest_frame: None,
            metal_backend_label: "Blender EEVEE",
            render_progress: None,
            is_exporting: false,
            render_tx,
            render_rx,
            scroll_accum: 0.0,
            pipeline_status: None,
            pipeline_rx: None,
            comment_input,
            comment_category: ReviewCommentCategory::General,
            comment_range_start: None,
            show_only_open_comments: false,
            selected_comment_id: None,
            active_modal: ActiveModal::None,
            new_film_title_input,
            new_film_premise_input,
            new_film_scene_input,
            new_film_auto_scene: true,
            new_film_aspect: "16:9".to_string(),
            new_film_duration_secs: 6,
            new_scene_prompt_input,
            new_scene_auto: true,
            new_scene_duration_secs: 6,
            ai_endpoint_input,
            ai_model_input,
            ai_key_input,
            ai_timeout_input,
            gemini_endpoint_input,
            gemini_tts_model_input,
            gemini_keys_input,
            clear_api_key_flag: false,
            clear_gemini_keys_flag: false,
            runtime_status,
            status_banner: None,
            _subscriptions: vec![sub_comment],
        };

        studio.request_current_frame_render();
        studio.spawn_background_pump(cx);
        studio
    }

    // ------------------------------------------------------------------------
    // Background Event Pump (Metal frames, Pipeline progress, Playback clock)
    // ------------------------------------------------------------------------

    fn spawn_background_pump(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            let mut last_tick = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        let mut changed = false;

                        // 1. Drain Metal render worker events
                        while let Ok(ev) = this.render_rx.try_recv() {
                            changed = true;
                            match ev {
                                RenderEvent::Ready { backend_label } => {
                                    this.metal_backend_label = backend_label;
                                }
                                RenderEvent::Frame { generation, frame } => {
                                    if generation == this.render_generation {
                                        let idx = frame.frame_index;
                                        if idx == this.current_frame || this.latest_frame.is_none()
                                        {
                                            this.latest_frame = Some(frame.clone());
                                        }
                                        this.frame_cache.insert(idx, frame);
                                    }
                                }
                                RenderEvent::SequenceProgress {
                                    generation,
                                    done,
                                    total,
                                } => {
                                    if generation == this.render_generation {
                                        this.render_progress = Some((done, total));
                                    }
                                }
                                RenderEvent::SequenceDone { generation, count } => {
                                    if generation == this.render_generation {
                                        this.render_progress = None;
                                        this.status_banner = Some((
                                            format!(
                                                "Rendered {count} frames on {} — smooth scrub ready.",
                                                this.metal_backend_label
                                            ),
                                            false,
                                        ));
                                    }
                                }
                                RenderEvent::ExportDone(res) => {
                                    this.is_exporting = false;
                                    match res {
                                        Ok(msg) => this.status_banner = Some((msg, false)),
                                        Err(e) => this.status_banner = Some((e, true)),
                                    }
                                }
                            }
                        }

                        // 2. Drain automated multi-agent pipeline events
                        let mut pipeline_finished = false;
                        let mut pending_events = Vec::new();
                        if let Some(rx) = &this.pipeline_rx {
                            while let Ok(ev) = rx.try_recv() {
                                pending_events.push(ev);
                            }
                        }
                        for ev in pending_events {
                            changed = true;
                            match ev {
                                PipelineEvent::Progress { step, total, label } => {
                                    this.pipeline_status =
                                        Some(PipelineStatus { step, total, label });
                                }
                                PipelineEvent::FrameReady { frame, path, .. } => {
                                    if let Some(rf) = load_png_as_rendered_frame(
                                        &path,
                                        frame,
                                        "Blender EEVEE",
                                        "Blender EEVEE",
                                        Instant::now(),
                                    ) {
                                        if frame == this.current_frame
                                            || this.latest_frame.is_none()
                                        {
                                            this.latest_frame = Some(rf.clone());
                                        }
                                        this.frame_cache.insert(frame, rf);
                                    }
                                }
                                PipelineEvent::Done {
                                    project_id,
                                    movie_id,
                                    scene_index,
                                    message,
                                } => {
                                    pipeline_finished = true;
                                    this.pipeline_status = None;
                                    this.projects = this.backend.projects_snapshot();
                                    if !project_id.is_empty() {
                                        this.selected_project_id = project_id;
                                    }
                                    if !movie_id.is_empty() {
                                        this.selected_movie_id = movie_id;
                                    }
                                    this.rebuild_timeline_and_reset_cache();
                                    if let Some(sc) = this.timeline.scenes.get(scene_index) {
                                        this.current_frame = sc.start_frame;
                                    } else {
                                        this.current_frame = 0;
                                    }
                                    this.request_current_frame_render();
                                    this.status_banner = Some((message, false));
                                }
                                PipelineEvent::Error(err) => {
                                    pipeline_finished = true;
                                    this.pipeline_status = None;
                                    this.status_banner = Some((err, true));
                                }
                            }
                        }
                        if pipeline_finished {
                            this.pipeline_rx = None;
                        }

                        // 3. Advance playback clock at native movie FPS
                        if this.is_playing {
                            let fps = this.timeline.fps.max(1) as f32;
                            let step_dur = Duration::from_secs_f32(1.0 / fps);
                            if last_tick.elapsed() >= step_dur {
                                last_tick = Instant::now();
                                let total = this.timeline.total_frames.max(1);
                                let next = (this.current_frame + 1) % total;
                                this.seek_frame(next, cx);
                                changed = true;
                            }
                        } else {
                            last_tick = Instant::now();
                        }

                        if changed {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------------
    // Active Project / Movie / Render Helpers
    // ------------------------------------------------------------------------

    pub fn active_project(&self) -> Option<&StudioProject> {
        self.projects
            .iter()
            .find(|p| p.id == self.selected_project_id)
            .or_else(|| self.projects.first())
    }

    pub fn active_movie(&self) -> Option<&MovieDocument> {
        let proj = self.active_project()?;
        proj.movies
            .iter()
            .find(|m| m.id == self.selected_movie_id)
            .or_else(|| proj.movies.first())
    }

    pub fn active_comments(&self) -> Vec<TimelineComment> {
        let mut list = self
            .active_movie()
            .map(|m| m.comments.clone())
            .unwrap_or_default();
        list.sort_by_key(|c| (c.frame, c.created_at));
        list
    }

    pub fn active_scene_index(&self) -> usize {
        self.timeline.scene_index_at(self.current_frame)
    }

    fn preview_dimensions(&self) -> (u32, u32) {
        let aspect = self
            .active_movie()
            .map(|m| m.aspect_ratio.as_str())
            .unwrap_or("16:9");
        if aspect.contains("9:16") {
            (432, 768)
        } else {
            (960, 540)
        }
    }

    pub fn refresh_projects(&mut self) {
        self.projects = self.backend.projects_snapshot();
        if self.active_project().is_none() {
            self.selected_project_id = self
                .projects
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        if self.active_movie().is_none() {
            self.selected_movie_id = self
                .active_project()
                .and_then(|p| p.movies.first())
                .map(|m| m.id.clone())
                .unwrap_or_default();
        }
        self.rebuild_timeline_and_reset_cache();
    }

    pub fn rebuild_timeline_and_reset_cache(&mut self) {
        if let (Some(p), Some(m)) = (self.active_project(), self.active_movie()) {
            self.timeline = compile_timeline(p, m);
        }
        self.render_generation = self.render_generation.wrapping_add(1);
        self.frame_cache.clear();
        self.latest_frame = None;
        self.render_progress = None;
        self.current_frame = self
            .current_frame
            .min(self.timeline.total_frames.saturating_sub(1));
    }

    pub fn select_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        self.is_playing = false;
        self.selected_project_id = project_id;
        self.selected_movie_id = self
            .active_project()
            .and_then(|p| p.movies.first())
            .map(|m| m.id.clone())
            .unwrap_or_default();
        self.current_frame = 0;
        self.selected_comment_id = None;
        self.comment_range_start = None;
        self.active_modal = ActiveModal::None;
        self.rebuild_timeline_and_reset_cache();
        self.request_current_frame_render();
        cx.notify();
    }

    pub fn jump_to_scene(&mut self, scene_idx: usize, cx: &mut Context<Self>) {
        if let Some(sc) = self.timeline.scenes.get(scene_idx) {
            let target = sc.start_frame;
            self.seek_frame(target, cx);
        }
    }

    pub fn seek_frame(&mut self, frame: u32, cx: &mut Context<Self>) {
        let max_f = self.timeline.total_frames.saturating_sub(1);
        let clamped = frame.min(max_f);
        self.current_frame = clamped;
        if let Some(cached) = self.frame_cache.get(&clamped) {
            self.latest_frame = Some(cached.clone());
        } else {
            self.request_current_frame_render();
        }
        cx.notify();
    }

    pub fn request_current_frame_render(&self) {
        let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) else {
            return;
        };
        let (w, h) = self.preview_dimensions();
        let _ = self.render_tx.send(RenderCommand::RenderFrame {
            generation: self.render_generation,
            project: proj.clone(),
            movie: movie.clone(),
            timeline: self.timeline.clone(),
            frame: self.current_frame,
            width: w,
            height: h,
        });
    }

    pub fn trigger_render_sequence(&mut self, cx: &mut Context<Self>) {
        let (Some(proj), Some(movie)) =
            (self.active_project().cloned(), self.active_movie().cloned())
        else {
            return;
        };
        self.is_playing = false;
        let (w, h) = self.preview_dimensions();
        self.render_progress = Some((0, self.timeline.total_frames.max(1)));
        let scene_index = self.active_scene_index();
        let _ = self.render_tx.send(RenderCommand::RenderSequence {
            generation: self.render_generation,
            state: self.backend.state.clone(),
            project: proj,
            movie,
            timeline: self.timeline.clone(),
            scene_index,
            width: w,
            height: h,
        });
        cx.notify();
    }

    pub fn trigger_export_mp4(&mut self, cx: &mut Context<Self>) {
        if self.is_exporting {
            return;
        }
        let (Some(proj), Some(movie)) =
            (self.active_project().cloned(), self.active_movie().cloned())
        else {
            return;
        };
        self.is_exporting = true;
        let exports_dir = self.backend.state.storage_dir.join("exports");
        let slug: String = movie
            .title
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let out_path = exports_dir.join(format!("{}.mp4", slug.trim_matches('-')));
        self.status_banner = Some((
            format!("Exporting MP4 on {}…", self.metal_backend_label),
            false,
        ));
        let scene_index = self.active_scene_index();
        let _ = self.render_tx.send(RenderCommand::ExportMp4 {
            state: self.backend.state.clone(),
            project: proj,
            movie,
            timeline: self.timeline.clone(),
            scene_index,
            output_path: out_path,
        });
        cx.notify();
    }

    // ------------------------------------------------------------------------
    // Automated Multi-Agent Pipeline Triggers
    // ------------------------------------------------------------------------

    pub fn launch_new_film_pipeline(&mut self, cx: &mut Context<Self>) {
        if self.pipeline_status.is_some() {
            return;
        }
        if !self.ai_config.ready {
            self.active_modal = ActiveModal::Models;
            self.status_banner = Some((
                "Add your model endpoint & API key first, then create your film.".to_string(),
                true,
            ));
            cx.notify();
            return;
        }
        let title = self.new_film_title_input.read(cx).text().trim().to_string();
        let premise = self
            .new_film_premise_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let scene_prompt = self.new_film_scene_input.read(cx).text().trim().to_string();

        if title.is_empty() && premise.is_empty() {
            self.status_banner = Some((
                "Tell Slate what film you want to make (title or premise).".to_string(),
                true,
            ));
            cx.notify();
            return;
        }
        let clean_title = if title.is_empty() {
            premise
                .split_whitespace()
                .take(4)
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            title
        };
        let clean_premise = if premise.is_empty() {
            clean_title.clone()
        } else {
            premise
        };

        let fps = 24u32;
        let duration_frames = self.new_film_duration_secs.clamp(3, 12) * fps;

        self.active_modal = ActiveModal::None;
        self.is_playing = false;
        self.pipeline_status = Some(PipelineStatus {
            step: 1,
            total: 7,
            label: "Starting automated multi-agent film production…".to_string(),
        });
        self.pipeline_rx = Some(self.backend.start_pipeline(PipelineRequest::NewFilm {
            title: clean_title,
            premise: clean_premise,
            scene_prompt,
            auto_scene: self.new_film_auto_scene,
            aspect_ratio: self.new_film_aspect.clone(),
            fps,
            duration_frames,
        }));
        self.new_film_title_input.update(cx, |i, cx| i.clear(cx));
        self.new_film_premise_input.update(cx, |i, cx| i.clear(cx));
        self.new_film_scene_input.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }

    pub fn launch_next_scene_pipeline(&mut self, cx: &mut Context<Self>) {
        if self.pipeline_status.is_some() {
            return;
        }
        if !self.ai_config.ready {
            self.active_modal = ActiveModal::Models;
            self.status_banner = Some((
                "Configure your model & API key first to generate scenes.".to_string(),
                true,
            ));
            cx.notify();
            return;
        }
        let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) else {
            return;
        };
        let scene_prompt = self
            .new_scene_prompt_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let fps = movie.fps.max(12);
        let duration_frames = self.new_scene_duration_secs.clamp(3, 12) * fps;
        let project_id = proj.id.clone();
        let movie_id = movie.id.clone();

        self.active_modal = ActiveModal::None;
        self.is_playing = false;
        self.pipeline_status = Some(PipelineStatus {
            step: 1,
            total: 6,
            label: format!(
                "Planning Scene {} with cast & wardrobe continuity…",
                self.timeline.scenes.len() + 1
            ),
        });
        self.pipeline_rx = Some(self.backend.start_pipeline(PipelineRequest::NextScene {
            project_id,
            movie_id,
            scene_prompt,
            auto_scene: self.new_scene_auto,
            duration_frames,
        }));
        self.new_scene_prompt_input.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }

    pub fn launch_revise_scene_pipeline(&mut self, cx: &mut Context<Self>) {
        if self.pipeline_status.is_some() {
            return;
        }
        if !self.ai_config.ready {
            self.active_modal = ActiveModal::Models;
            self.status_banner = Some((
                "Configure your model & API key first to revise scenes.".to_string(),
                true,
            ));
            cx.notify();
            return;
        }
        let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) else {
            return;
        };
        let notes = format_open_comments_for_ai(&movie.comments, self.timeline.fps);
        let project_id = proj.id.clone();
        let movie_id = movie.id.clone();
        let scene_index = self.active_scene_index();

        self.is_playing = false;
        self.pipeline_status = Some(PipelineStatus {
            step: 1,
            total: 4,
            label: "Applying your timestamped review notes to the active scene…".to_string(),
        });
        self.pipeline_rx = Some(self.backend.start_pipeline(PipelineRequest::ReviseScene {
            project_id,
            movie_id,
            scene_index,
            notes,
        }));
        cx.notify();
    }

    // ------------------------------------------------------------------------
    // Unified Timestamped Comments
    // ------------------------------------------------------------------------

    pub fn submit_comment(&mut self, cx: &mut Context<Self>) {
        let body = self.comment_input.read(cx).text().trim().to_string();
        if body.is_empty() {
            return;
        }
        let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) else {
            return;
        };
        let pid = proj.id.clone();
        let mid = movie.id.clone();
        let (start_f, end_f) = match self.comment_range_start {
            Some(s) if s != self.current_frame => {
                (s.min(self.current_frame), Some(s.max(self.current_frame)))
            }
            _ => (self.current_frame, None),
        };
        match self.backend.add_comment(
            &pid,
            &mid,
            start_f,
            end_f,
            Some("Director".to_string()),
            self.comment_category,
            body,
        ) {
            Ok(saved) => {
                self.comment_input.update(cx, |i, cx| i.clear(cx));
                self.comment_range_start = None;
                self.selected_comment_id = Some(saved.id);
                self.projects = self.backend.projects_snapshot();
                cx.notify();
            }
            Err(e) => {
                self.status_banner = Some((format!("Could not save comment: {e}"), true));
                cx.notify();
            }
        }
    }

    pub fn toggle_comment_resolved(
        &mut self,
        comment_id: &str,
        resolved: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) else {
            return;
        };
        let pid = proj.id.clone();
        let mid = movie.id.clone();
        if self
            .backend
            .set_comment_resolved(&pid, &mid, comment_id, resolved)
            .is_ok()
        {
            self.projects = self.backend.projects_snapshot();
            cx.notify();
        }
    }

    pub fn remove_comment(&mut self, comment_id: &str, cx: &mut Context<Self>) {
        let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) else {
            return;
        };
        let pid = proj.id.clone();
        let mid = movie.id.clone();
        if self.backend.delete_comment(&pid, &mid, comment_id).is_ok() {
            if self.selected_comment_id.as_deref() == Some(comment_id) {
                self.selected_comment_id = None;
            }
            self.projects = self.backend.projects_snapshot();
            cx.notify();
        }
    }

    pub fn jump_comment(&mut self, forward: bool, cx: &mut Context<Self>) {
        let comments = self.active_comments();
        if comments.is_empty() {
            return;
        }
        let target = if forward {
            comments
                .iter()
                .find(|c| c.frame > self.current_frame)
                .or_else(|| comments.first())
        } else {
            comments
                .iter()
                .rev()
                .find(|c| c.frame < self.current_frame)
                .or_else(|| comments.last())
        };
        if let Some(c) = target {
            self.selected_comment_id = Some(c.id.clone());
            self.seek_frame(c.frame, cx);
        }
    }

    pub fn apply_provider_preset(&mut self, preset_idx: usize, cx: &mut Context<Self>) {
        let Some(p) = PROVIDER_PRESETS.get(preset_idx) else {
            return;
        };
        self.ai_endpoint_input
            .update(cx, |i, cx| i.set_text(p.endpoint, cx));
        self.ai_model_input
            .update(cx, |i, cx| i.set_text(p.default_model, cx));
        cx.notify();
    }

    pub fn refresh_runtime_status(&mut self, cx: &mut Context<Self>) {
        self.runtime_status = self.backend.runtime_status();
        cx.notify();
    }

    pub fn save_ai_settings(&mut self, cx: &mut Context<Self>) {
        let endpoint = self.ai_endpoint_input.read(cx).text().trim().to_string();
        let model = self.ai_model_input.read(cx).text().trim().to_string();
        let api_key_raw = self.ai_key_input.read(cx).text().trim().to_string();
        let timeout_secs = self
            .ai_timeout_input
            .read(cx)
            .text()
            .trim()
            .parse::<u64>()
            .ok();
        let gemini_endpoint = self
            .gemini_endpoint_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let gemini_tts_model = self
            .gemini_tts_model_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let gemini_keys_raw = self.gemini_keys_input.read(cx).text().trim().to_string();
        let parsed_gemini_keys: Option<Vec<String>> = if gemini_keys_raw.is_empty() {
            None
        } else {
            let list: Vec<String> = gemini_keys_raw
                .split([',', '\n', ';'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            (!list.is_empty()).then_some(list)
        };
        let update = UpdateAiConfigBody {
            endpoint: Some(endpoint),
            model: Some(model),
            api_key: if api_key_raw.is_empty() {
                None
            } else {
                Some(api_key_raw)
            },
            clear_api_key: Some(self.clear_api_key_flag),
            designer_model: None,
            critic_model: None,
            scene_model: None,
            character_model: None,
            facial_model: None,
            choreography_model: None,
            image_model: None,
            timeout_secs,
            gemini_endpoint: Some(gemini_endpoint),
            gemini_tts_model: Some(gemini_tts_model),
            gemini_api_keys: parsed_gemini_keys,
            clear_gemini_api_keys: Some(self.clear_gemini_keys_flag),
        };
        match self.backend.save_ai_config(update) {
            Ok(snap) => {
                self.ai_config = snap;
                self.clear_api_key_flag = false;
                self.clear_gemini_keys_flag = false;
                self.ai_key_input.update(cx, |i, cx| i.clear(cx));
                self.gemini_keys_input.update(cx, |i, cx| i.clear(cx));
                self.active_modal = ActiveModal::None;
                self.status_banner = Some((
                    format!(
                        "Saved settings for {} ({})",
                        self.ai_config.model, self.ai_config.endpoint
                    ),
                    false,
                ));
            }
            Err(e) => {
                self.status_banner = Some((e, true));
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------------
    // Clean Main Window Layout
    // ------------------------------------------------------------------------

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project_title = self
            .active_project()
            .map(|p| p.title.clone())
            .unwrap_or_else(|| "Slate Studio".to_string());
        let active_scene_idx = self.active_scene_index();
        let model_short = self
            .ai_config
            .model
            .rsplit('/')
            .next()
            .unwrap_or(&self.ai_config.model)
            .to_string();

        let mut scene_pills = div().flex().items_center().gap(px(4.0));
        for (idx, sc) in self.timeline.scenes.iter().enumerate() {
            let is_active = idx == active_scene_idx;
            scene_pills = scene_pills.child(
                div()
                    .id(SharedString::from(format!("scene-pill-{}", sc.scene_id)))
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded(px(6.0))
                    .bg(if is_active {
                        hex_a(ACCENT_COBALT, 0.22)
                    } else {
                        hex(BG_BAR)
                    })
                    .border_1()
                    .border_color(if is_active {
                        hex_a(ACCENT_COBALT, 0.65)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .font_weight(if is_active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if is_active {
                        hex(TEXT_PRIMARY)
                    } else {
                        hex(TEXT_SECONDARY)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(hex(BG_CARD)).text_color(hex(TEXT_PRIMARY)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.jump_to_scene(idx, cx);
                        }),
                    )
                    .child(format!("Scene {}", idx + 1)),
            );
        }

        // "+ Scene" pill right next to the scenes
        scene_pills = scene_pills.child(
            div()
                .id("add-scene-pill")
                .px(px(9.0))
                .py(px(3.5))
                .rounded(px(6.0))
                .bg(hex(BG_CARD))
                .border_1()
                .border_color(hex(BORDER_SUBTLE))
                .text_xs()
                .text_color(hex(TEXT_SECONDARY))
                .cursor_pointer()
                .hover(|s| s.bg(hex(BG_CARD_HOVER)).text_color(hex(TEXT_PRIMARY)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.active_modal = ActiveModal::NewScene;
                        cx.notify();
                    }),
                )
                .child("+ Scene"),
        );

        let left_pad = if cfg!(target_os = "macos") {
            78.0
        } else {
            14.0
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(42.0))
            .pl(px(left_pad))
            .pr(px(14.0))
            .bg(hex(BG_BAR))
            .border_b_1()
            .border_color(hex(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("project-switcher-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .cursor_pointer()
                            .hover(|s| s.bg(hex(BG_CARD_HOVER)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.active_modal = ActiveModal::Projects;
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(hex(TEXT_PRIMARY))
                                    .child(project_title),
                            )
                            .child(div().text_xs().text_color(hex(TEXT_MUTED)).child("▾")),
                    )
                    .child(div().w(px(1.0)).h(px(16.0)).bg(hex(BORDER_SUBTLE)))
                    .child(scene_pills),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("model-status-pill")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(if self.ai_config.ready {
                                hex_a(ACCENT_EMERALD, 0.40)
                            } else {
                                hex_a(ACCENT_AMBER, 0.45)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(hex(BG_CARD_HOVER)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.active_modal = ActiveModal::Models;
                                    cx.notify();
                                }),
                            )
                            .child(div().w(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(hex(
                                if self.ai_config.ready {
                                    ACCENT_EMERALD
                                } else {
                                    ACCENT_AMBER
                                },
                            )))
                            .child(div().text_xs().text_color(hex(TEXT_SECONDARY)).child(
                                if self.ai_config.ready {
                                    model_short
                                } else {
                                    "Set Up Model".to_string()
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("new-film-btn")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(hex(ACCENT_COBALT))
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_PRIMARY))
                            .cursor_pointer()
                            .hover(|s| s.bg(hex_a(ACCENT_COBALT, 0.85)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.active_modal = ActiveModal::NewFilm;
                                    cx.notify();
                                }),
                            )
                            .child("+ New Film"),
                    )
                    .child(
                        div()
                            .id("export-btn")
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .text_xs()
                            .text_color(hex(TEXT_PRIMARY))
                            .cursor_pointer()
                            .hover(|s| s.bg(hex(BG_CARD_HOVER)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.trigger_export_mp4(cx);
                                }),
                            )
                            .child(if self.is_exporting {
                                "Exporting…"
                            } else {
                                "Export"
                            }),
                    ),
            )
    }

    fn render_video_stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fps = self.timeline.fps.max(1);
        let total = self.timeline.total_frames.max(1);
        let active_shot_label = self
            .timeline
            .locate_frame(self.current_frame)
            .map(|(sh, _)| format!("{} · {}", sh.scene_title, sh.shot_title))
            .unwrap_or_else(|| "Ready".to_string());

        let mut viewport = div()
            .id("metal-video-stage")
            .relative()
            .flex_1()
            .w_full()
            .min_h(px(220.0))
            .bg(hex(BG_STAGE))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let delta = match ev.delta {
                    ScrollDelta::Lines(p) => p.y * 2.0 + p.x * 2.0,
                    ScrollDelta::Pixels(p) => {
                        let py: f32 = p.y.into();
                        let px_v: f32 = p.x.into();
                        (py + px_v) / 18.0
                    }
                };
                this.scroll_accum += delta;
                let step = this.scroll_accum.trunc() as i32;
                if step != 0 {
                    this.scroll_accum -= step as f32;
                    this.is_playing = false;
                    let max_f = this.timeline.total_frames.saturating_sub(1) as i32;
                    let next = (this.current_frame as i32 + step).clamp(0, max_f) as u32;
                    this.seek_frame(next, cx);
                }
            }));

        if let Some(frame) = &self.latest_frame {
            viewport = viewport.child(
                img(frame.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        } else {
            viewport =
                viewport.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(hex(TEXT_SECONDARY))
                                .child("Preparing sculpted 3D scene on Apple Metal…"),
                        )
                        .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(
                            "Loading characters, 3D hair, cloth wardrobe, terrain & camera",
                        )),
                );
        }

        // Calm centered overlay whenever the automated multi-agent pipeline is working
        if let Some(st) = &self.pipeline_status {
            let pct = ((st.step as f32 / st.total.max(1) as f32).clamp(0.08, 1.0) * 320.0).round();
            viewport = viewport.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(hex_a(BG_WINDOW, 0.72))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(368.0))
                            .p(px(20.0))
                            .rounded(px(12.0))
                            .bg(hex(BG_PANEL))
                            .border_1()
                            .border_color(hex(BORDER_STRONG))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(hex(TEXT_PRIMARY))
                                            .child("Creating Scene"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(hex(ACCENT_COBALT))
                                            .child(format!("Step {} of {}", st.step, st.total)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(320.0))
                                    .h(px(5.0))
                                    .rounded(px(3.0))
                                    .bg(hex(BG_CARD))
                                    .child(
                                        div()
                                            .w(px(pct))
                                            .h(px(5.0))
                                            .rounded(px(3.0))
                                            .bg(hex(ACCENT_COBALT)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hex(TEXT_SECONDARY))
                                    .child(st.label.clone()),
                            ),
                    ),
            );
        }

        // Minimal, clean transport strip right under the video frame
        let transport = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(34.0))
            .px(px(14.0))
            .bg(hex(BG_BAR))
            .border_t_1()
            .border_b_1()
            .border_color(hex(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("transport-play")
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(if self.is_playing {
                                hex(ACCENT_CORAL)
                            } else {
                                hex(BG_CARD)
                            })
                            .border_1()
                            .border_color(if self.is_playing {
                                hex(ACCENT_CORAL)
                            } else {
                                hex(BORDER_SUBTLE)
                            })
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_PRIMARY))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.is_playing = !this.is_playing;
                                    cx.notify();
                                }),
                            )
                            .child(if self.is_playing {
                                "⏸ Pause"
                            } else {
                                "▶ Play"
                            }),
                    )
                    .child(
                        div()
                            .id("transport-prev")
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .text_xs()
                            .text_color(hex(TEXT_SECONDARY))
                            .cursor_pointer()
                            .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.is_playing = false;
                                    let prev = this.current_frame.saturating_sub(1);
                                    this.seek_frame(prev, cx);
                                }),
                            )
                            .child("‹"),
                    )
                    .child(
                        div()
                            .id("transport-next")
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .text_xs()
                            .text_color(hex(TEXT_SECONDARY))
                            .cursor_pointer()
                            .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.is_playing = false;
                                    this.seek_frame(this.current_frame + 1, cx);
                                }),
                            )
                            .child("›"),
                    )
                    .child(
                        div()
                            .pl(px(6.0))
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(hex(TEXT_PRIMARY))
                            .child(format!(
                                "{} / {}",
                                format_timecode(self.current_frame, fps),
                                format_timecode(total, fps)
                            )),
                    )
                    .child(
                        div()
                            .pl(px(8.0))
                            .text_xs()
                            .text_color(hex(TEXT_MUTED))
                            .child(active_shot_label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(self.render_progress, |el, (done, tot)| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(hex(ACCENT_COBALT))
                                .child(format!("Caching {done}/{tot}…")),
                        )
                    })
                    .child(
                        div()
                            .id("transport-render-seq")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .text_xs()
                            .text_color(hex(TEXT_SECONDARY))
                            .cursor_pointer()
                            .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.trigger_render_sequence(cx);
                                }),
                            )
                            .child("Pre-Render"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_MUTED))
                            .child(self.metal_backend_label),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_h(px(250.0))
            .child(viewport)
            .child(transport)
    }

    fn render_comments_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fps = self.timeline.fps.max(1);
        let all_comments = self.active_comments();
        let open_count = all_comments.iter().filter(|c| !c.resolved).count();

        let anchor_label = match self.comment_range_start {
            Some(start) if start != self.current_frame => format!(
                "@ {}",
                format_comment_timestamp(
                    start.min(self.current_frame),
                    Some(start.max(self.current_frame)),
                    fps
                )
            ),
            Some(start) => format!(
                "@ {} (scrub end)",
                format_comment_timestamp(start, None, fps)
            ),
            None => format!(
                "@ {}",
                format_comment_timestamp(self.current_frame, None, fps)
            ),
        };

        let cat_hex = category_hex(self.comment_category);

        // Header + Composer row directly under video
        let header_and_composer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(7.0))
            .bg(hex(BG_PANEL))
            .border_b_1()
            .border_color(hex(BORDER_SUBTLE))
            .child(
                div()
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(hex_a(ACCENT_CORAL, 0.16))
                    .border_1()
                    .border_color(hex_a(ACCENT_CORAL, 0.45))
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(hex(TEXT_PRIMARY))
                    .child(anchor_label),
            )
            .child(
                div()
                    .id("comment-range-toggle")
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(if self.comment_range_start.is_some() {
                        hex_a(ACCENT_COBALT, 0.24)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if self.comment_range_start.is_some() {
                        hex_a(ACCENT_COBALT, 0.65)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .text_color(hex(TEXT_SECONDARY))
                    .cursor_pointer()
                    .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.comment_range_start.is_some() {
                                this.comment_range_start = None;
                            } else {
                                this.comment_range_start = Some(this.current_frame);
                            }
                            cx.notify();
                        }),
                    )
                    .child(if self.comment_range_start.is_some() {
                        "Clear Range"
                    } else {
                        "Range"
                    }),
            )
            .child(
                div()
                    .id("comment-cat-cycle")
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(hex_a(cat_hex, 0.16))
                    .border_1()
                    .border_color(hex_a(cat_hex, 0.50))
                    .text_xs()
                    .text_color(hex(TEXT_PRIMARY))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            let idx = ALL_CATEGORIES
                                .iter()
                                .position(|&c| c == this.comment_category)
                                .unwrap_or(0);
                            this.comment_category =
                                ALL_CATEGORIES[(idx + 1) % ALL_CATEGORIES.len()];
                            cx.notify();
                        }),
                    )
                    .child(self.comment_category.label()),
            )
            .child(div().flex_1().child(self.comment_input.clone()))
            .child(
                div()
                    .id("post-comment-btn")
                    .px(px(11.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(hex(ACCENT_COBALT))
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hex(TEXT_PRIMARY))
                    .cursor_pointer()
                    .hover(|s| s.bg(hex_a(ACCENT_COBALT, 0.85)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.submit_comment(cx);
                        }),
                    )
                    .child("Comment"),
            )
            .when(open_count > 0, |el| {
                el.child(
                    div()
                        .id("revise-from-comments-btn")
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(hex_a(ACCENT_EMERALD, 0.18))
                        .border_1()
                        .border_color(hex_a(ACCENT_EMERALD, 0.55))
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(hex(TEXT_PRIMARY))
                        .cursor_pointer()
                        .hover(|s| s.bg(hex_a(ACCENT_EMERALD, 0.28)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.launch_revise_scene_pipeline(cx);
                            }),
                        )
                        .child(format!("Revise Scene ({open_count})")),
                )
            });

        // Unified scrollable list displaying ALL comments together with clickable timestamps
        let visible_comments: Vec<TimelineComment> = all_comments
            .into_iter()
            .filter(|c| !self.show_only_open_comments || !c.resolved)
            .collect();

        let mut list = div()
            .id("unified-comments-list")
            .flex()
            .flex_col()
            .gap(px(4.0))
            .px(px(14.0))
            .py(px(6.0))
            .h(px(116.0))
            .overflow_y_scroll();

        if visible_comments.is_empty() {
            list = list.child(
                div()
                    .py(px(18.0))
                    .text_xs()
                    .text_color(hex(TEXT_MUTED))
                    .child("Scrub to any moment in the video and leave a comment above — all notes appear together here with clickable timestamps."),
            );
        } else {
            for c in visible_comments {
                let accent = category_hex(c.category);
                let stamp = format_comment_timestamp(c.frame, c.end_frame, fps);
                let in_range = match c.end_frame {
                    Some(ef) if ef > c.frame => {
                        self.current_frame >= c.frame && self.current_frame <= ef
                    }
                    _ => self.current_frame.abs_diff(c.frame) <= (fps / 3).max(4),
                };
                let is_selected = self.selected_comment_id.as_deref() == Some(c.id.as_str());
                let cid_seek = c.id.clone();
                let cframe = c.frame;
                let cid_res = c.id.clone();
                let next_res = !c.resolved;
                let cid_del = c.id.clone();

                list = list.child(
                    div()
                        .id(SharedString::from(format!("cmt-row-{}", c.id)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(if is_selected || in_range {
                            hex_a(accent, 0.12)
                        } else {
                            hex(BG_CARD)
                        })
                        .border_1()
                        .border_color(if is_selected || in_range {
                            hex_a(accent, 0.55)
                        } else {
                            hex(BORDER_SUBTLE)
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .flex_1()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .id(SharedString::from(format!("cmt-ts-{}", c.id)))
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(hex_a(accent, if c.resolved { 0.12 } else { 0.24 }))
                                        .border_1()
                                        .border_color(hex_a(accent, 0.60))
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(hex(TEXT_PRIMARY))
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.is_playing = false;
                                                this.selected_comment_id = Some(cid_seek.clone());
                                                this.seek_frame(cframe, cx);
                                            }),
                                        )
                                        .child(stamp),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(if c.resolved {
                                            hex(TEXT_MUTED)
                                        } else {
                                            hex(TEXT_PRIMARY)
                                        })
                                        .child(c.body.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(hex(TEXT_MUTED))
                                        .child(c.category.label()),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("cmt-resolve-{}", c.id)))
                                        .px(px(6.0))
                                        .py(px(1.5))
                                        .rounded(px(4.0))
                                        .bg(hex(BG_BAR))
                                        .border_1()
                                        .border_color(hex(BORDER_SUBTLE))
                                        .text_xs()
                                        .text_color(if c.resolved {
                                            hex(ACCENT_EMERALD)
                                        } else {
                                            hex(TEXT_SECONDARY)
                                        })
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.toggle_comment_resolved(
                                                    &cid_res, next_res, cx,
                                                );
                                            }),
                                        )
                                        .child(if c.resolved { "✓" } else { "Done" }),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("cmt-del-{}", c.id)))
                                        .px(px(5.0))
                                        .py(px(1.5))
                                        .rounded(px(4.0))
                                        .text_xs()
                                        .text_color(hex(TEXT_MUTED))
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(hex(ACCENT_CORAL)))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.remove_comment(&cid_del, cx);
                                            }),
                                        )
                                        .child("×"),
                                ),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .w_full()
            .bg(hex(BG_WINDOW))
            .child(header_and_composer)
            .child(list)
    }
}

impl Render for SlateStudio {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let comments = self.active_comments();

        let weak_seek = cx.entity().downgrade();
        let on_seek_wrapped: crate::timeline_view::SeekCallback =
            Rc::new(move |frame, _window, cx| {
                let _ = weak_seek.update(cx, |this, cx| {
                    this.is_playing = false;
                    this.seek_frame(frame, cx);
                });
            });

        let weak_sel = cx.entity().downgrade();
        let on_select_comment: crate::timeline_view::SelectCommentCallback =
            Rc::new(move |cid, frame, _window, cx| {
                let _ = weak_sel.update(cx, |this, cx| {
                    this.is_playing = false;
                    this.selected_comment_id = Some(cid);
                    this.seek_frame(frame, cx);
                });
            });

        let weak_zoom = cx.entity().downgrade();
        let on_zoom: crate::timeline_view::ZoomCallback = Rc::new(move |z, _window, cx| {
            let _ = weak_zoom.update(cx, |this, cx| {
                this.timeline_zoom = z;
                cx.notify();
            });
        });

        let weak_snd = cx.entity().downgrade();
        let on_toggle_sound: crate::timeline_view::ToggleSoundCallback =
            Rc::new(move |_window, cx| {
                let _ = weak_snd.update(cx, |this, cx| {
                    this.show_sound = !this.show_sound;
                    cx.notify();
                });
            });

        let timeline_el = render_timeline_panel(TimelineRenderProps {
            timeline: &self.timeline,
            comments: &comments,
            current_frame: self.current_frame,
            selected_comment_id: self.selected_comment_id.as_deref(),
            zoom: self.timeline_zoom,
            show_sound: self.show_sound,
            on_seek: on_seek_wrapped,
            on_select_comment,
            on_zoom,
            on_toggle_sound,
        });

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(hex(BG_WINDOW))
            .text_color(hex(TEXT_PRIMARY))
            .key_context("SlateStudio")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenNewFilmModal, _, cx| {
                this.active_modal = ActiveModal::NewFilm;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenNewSceneModal, _, cx| {
                this.active_modal = ActiveModal::NewScene;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenProjectsModal, _, cx| {
                this.active_modal = ActiveModal::Projects;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenModelsModal, _, cx| {
                this.active_modal = ActiveModal::Models;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseModal, _, cx| {
                this.active_modal = ActiveModal::None;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ExportVideo, _, cx| {
                this.trigger_export_mp4(cx);
            }))
            .on_action(cx.listener(|this, _: &ReviseFromComments, _, cx| {
                this.launch_revise_scene_pipeline(cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| {
                this.is_playing = !this.is_playing;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &StepPrevFrame, _, cx| {
                this.is_playing = false;
                let prev = this.current_frame.saturating_sub(1);
                this.seek_frame(prev, cx);
            }))
            .on_action(cx.listener(|this, _: &StepNextFrame, _, cx| {
                this.is_playing = false;
                this.seek_frame(this.current_frame + 1, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevComment, _, cx| {
                this.jump_comment(false, cx);
            }))
            .on_action(cx.listener(|this, _: &NextComment, _, cx| {
                this.jump_comment(true, cx);
            }))
            .on_action(cx.listener(|this, _: &RenderSequence, _, cx| {
                this.trigger_render_sequence(cx);
            }))
            .child(self.render_top_bar(cx));

        // Optional slim dismissible notification banner (only shown on status/error)
        if let Some((msg, is_err)) = &self.status_banner {
            let accent = if *is_err {
                ACCENT_CORAL
            } else {
                ACCENT_EMERALD
            };
            root = root.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(14.0))
                    .py(px(5.0))
                    .bg(hex_a(accent, 0.14))
                    .border_b_1()
                    .border_color(hex_a(accent, 0.45))
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_PRIMARY))
                            .child(msg.clone()),
                    )
                    .child(
                        div()
                            .id("dismiss-banner")
                            .text_xs()
                            .text_color(hex(TEXT_SECONDARY))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.status_banner = None;
                                    cx.notify();
                                }),
                            )
                            .child("×"),
                    ),
            );
        }

        root = root
            .child(self.render_video_stage(cx))
            .child(self.render_comments_section(cx))
            .child(timeline_el);

        if let Some(modal) = self.render_active_modal(cx) {
            root = root.child(modal);
        }

        root
    }
}

// ============================================================================
// Dedicated Metal 3D Render Worker Thread
// ============================================================================

fn run_metal_render_worker(
    storage_dir: PathBuf,
    runtime: std::sync::Arc<tokio::runtime::Runtime>,
    rx: mpsc::Receiver<RenderCommand>,
    tx: mpsc::Sender<RenderEvent>,
) {
    let mut renderer = MetalRenderer::new(storage_dir);
    let _ = tx.send(RenderEvent::Ready {
        backend_label: renderer.backend_label(),
    });

    while let Ok(mut cmd) = rx.recv() {
        // Coalesce queued single-frame scrub requests so scrubbing feels instantaneous.
        while let Ok(next) = rx.try_recv() {
            if matches!(cmd, RenderCommand::RenderFrame { .. })
                && matches!(next, RenderCommand::RenderFrame { .. })
            {
                cmd = next;
            } else {
                handle_render_cmd(&mut renderer, &runtime, cmd, &tx);
                cmd = next;
            }
        }
        handle_render_cmd(&mut renderer, &runtime, cmd, &tx);
    }
}

fn handle_render_cmd(
    renderer: &mut MetalRenderer,
    runtime: &tokio::runtime::Runtime,
    cmd: RenderCommand,
    tx: &mpsc::Sender<RenderEvent>,
) {
    match cmd {
        RenderCommand::RenderFrame {
            generation,
            project,
            movie,
            timeline,
            frame,
            width,
            height,
        } => {
            let rendered =
                renderer.render_movie_frame(&project, &movie, &timeline, frame, width, height);
            let _ = tx.send(RenderEvent::Frame {
                generation,
                frame: rendered,
            });
        }
        RenderCommand::RenderSequence {
            generation,
            state,
            project,
            movie,
            timeline,
            scene_index,
            width,
            height,
        } => {
            let total = timeline.total_frames.max(1);
            let tx_cb = tx.clone();
            let cb = std::sync::Arc::new(move |frame: u32, path: PathBuf| {
                if let Some(rf) = load_png_as_rendered_frame(
                    &path,
                    frame,
                    "Blender EEVEE",
                    "Blender EEVEE",
                    Instant::now(),
                ) {
                    let _ = tx_cb.send(RenderEvent::Frame {
                        generation,
                        frame: rf,
                    });
                    let _ = tx_cb.send(RenderEvent::SequenceProgress {
                        generation,
                        done: frame + 1,
                        total,
                    });
                }
            });
            let _ = runtime.block_on(render_scene_with_blender(
                &state,
                &project.id,
                &movie.id,
                scene_index,
                BlenderRenderTier::ReviewEevee,
                None,
                Some(cb),
            ));
            for f in 0..total {
                let rendered =
                    renderer.render_movie_frame(&project, &movie, &timeline, f, width, height);
                let _ = tx.send(RenderEvent::Frame {
                    generation,
                    frame: rendered,
                });
            }
            let _ = tx.send(RenderEvent::SequenceDone {
                generation,
                count: total,
            });
        }
        RenderCommand::ExportMp4 {
            state,
            project,
            movie,
            timeline,
            scene_index,
            output_path,
        } => {
            let (w, h) = if movie.aspect_ratio.contains("9:16") {
                (720, 1280)
            } else {
                (1280, 720)
            };
            let master_dir = state
                .storage_dir
                .join("exports")
                .join(format!("{}-{}-cycles", project.id, movie.id));
            let cycles_frames = runtime.block_on(render_scene_with_blender(
                &state,
                &project.id,
                &movie.id,
                scene_index,
                BlenderRenderTier::MasterCycles { samples: 32 },
                Some(master_dir),
                None,
            ));
            let frames: Vec<RenderedFrame> = match cycles_frames {
                Ok(list) if !list.is_empty() => list
                    .into_iter()
                    .filter_map(|af| {
                        load_png_as_rendered_frame(
                            &af.path,
                            af.frame,
                            "Blender Cycles",
                            "Blender Cycles",
                            Instant::now(),
                        )
                    })
                    .collect(),
                _ => {
                    let total = timeline.total_frames.max(1);
                    (0..total)
                        .map(|f| renderer.render_movie_frame(&project, &movie, &timeline, f, w, h))
                        .collect()
                }
            };
            let res = runtime.block_on(export_frames_to_mp4(&frames, timeline.fps, &output_path));
            let _ = tx.send(RenderEvent::ExportDone(res));
        }
    }
}
