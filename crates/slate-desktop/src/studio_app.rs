//! Root Slate Studio GPUI application view:
//! - Native macOS titlebar & top workspace chrome
//! - Metal 3D Video Viewport with real-time playback, scrubbing & MP4 export
//! - Unified Timestamped Review Comment Stream directly below the video
//! - Precision Multi-Track Timeline & Stacked Audio / Metal Telemetry Graphs
//! - Full access to Cast, Props & UV Workshop, AI Director, and Models & Endpoints

#![forbid(unsafe_code)]

use crate::backend::{format_open_comments_for_ai, AiConfigSnapshot, SkillSummary, StudioBackend};
use crate::metal_renderer::{export_frames_to_mp4, MetalRenderer, RenderedFrame};
use crate::telemetry::{compile_timeline, CompiledTimeline, GraphFilter};
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::{
    category_hex, format_comment_timestamp, format_timecode, hex, hex_a, ACCENT_AMBER,
    ACCENT_COBALT, ACCENT_CORAL, ACCENT_EMERALD, ACCENT_TEAL, ACCENT_VIOLET, BG_BAR, BG_CARD,
    BG_CARD_HOVER, BG_PANEL, BG_STAGE, BG_WINDOW, BORDER_STRONG, BORDER_SUBTLE, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::timeline_view::{
    render_timeline_panel, GraphFilterCallback, SeekCallback, SelectCommentCallback,
    TimelineRenderProps, ToggleGraphsCallback, ZoomCallback,
};
use crate::workspaces::{
    render_ai_director_workspace, render_cast_workspace, render_settings_workspace,
    render_workshop_workspace,
};
use gpui::{
    actions, div, img, prelude::*, px, App, Context, Entity, FocusHandle, Focusable, KeyBinding,
    MouseButton, ScrollDelta, ScrollEvent, SharedString, Subscription, Window,
};
use slate_app::web_studio::{
    MovieDocument, ReviewCommentCategory, StudioProject, TimelineComment, UpdateAiConfigBody,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

actions!(
    slate_studio,
    [
        TogglePlay,
        StepPrevFrame,
        StepNextFrame,
        PrevComment,
        NextComment,
        RenderSequence,
        QuitApp,
    ]
);

pub fn bind_studio_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("space", TogglePlay, Some("SlateStudio")),
        KeyBinding::new("left", StepPrevFrame, Some("SlateStudio")),
        KeyBinding::new("right", StepNextFrame, Some("SlateStudio")),
        KeyBinding::new("[", PrevComment, Some("SlateStudio")),
        KeyBinding::new("]", NextComment, Some("SlateStudio")),
        KeyBinding::new("cmd-r", RenderSequence, Some("SlateStudio")),
        KeyBinding::new("cmd-q", QuitApp, None),
    ]);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceTab {
    #[default]
    Review,
    Cast,
    Workshop,
    AiDirector,
    ModelsAndEndpoints,
}

impl WorkspaceTab {
    pub const ALL: &'static [WorkspaceTab] = &[
        WorkspaceTab::Review,
        WorkspaceTab::Cast,
        WorkspaceTab::Workshop,
        WorkspaceTab::AiDirector,
        WorkspaceTab::ModelsAndEndpoints,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Review => "Review & Timeline",
            Self::Cast => "Cast Studio",
            Self::Workshop => "Props & UV",
            Self::AiDirector => "AI Director",
            Self::ModelsAndEndpoints => "Models & Endpoints",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommentFilter {
    #[default]
    All,
    Open,
    Resolved,
}

impl CommentFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Open => "Open",
            Self::Resolved => "Resolved",
        }
    }
}

pub struct SlateStudio {
    pub backend: StudioBackend,
    pub renderer: Arc<Mutex<MetalRenderer>>,
    pub renderer_summary: String,
    pub focus_handle: FocusHandle,

    // Active selection
    pub tab: WorkspaceTab,
    pub projects: Vec<StudioProject>,
    pub selected_project_id: String,
    pub selected_movie_id: String,
    pub selected_char_id: Option<String>,
    pub selected_obj_id: Option<String>,
    pub selected_char_section: &'static str,

    // Timeline & Playback state
    pub current_frame: u32,
    pub is_playing: bool,
    pub loop_playback: bool,
    pub timeline_zoom: f32,
    pub graph_filter: GraphFilter,
    pub show_graphs: bool,
    pub timeline: CompiledTimeline,

    // Metal-rendered frame cache & performance telemetry
    pub frame_cache: HashMap<u32, RenderedFrame>,
    pub render_times_ms: HashMap<u32, f32>,
    pub current_rendered: Option<RenderedFrame>,
    pub is_rendering_sequence: bool,
    pub render_progress: (u32, u32),
    pub render_width: u32,
    pub render_height: u32,

    // Unified Timestamped Comment Stream state
    pub comment_input: Entity<TextInput>,
    pub comment_category: ReviewCommentCategory,
    pub comment_filter: CommentFilter,
    pub comment_span_anchor: Option<u32>,
    pub selected_comment_id: Option<String>,

    // New Project / AI / Settings inputs
    pub new_project_input: Entity<TextInput>,
    pub cast_prompt_input: Entity<TextInput>,
    pub workshop_prompt_input: Entity<TextInput>,
    pub workshop_kind: &'static str,
    pub director_prompt_input: Entity<TextInput>,

    // Models & Endpoints inputs (all editable inside the app)
    pub endpoint_input: Entity<TextInput>,
    pub model_input: Entity<TextInput>,
    pub api_key_input: Entity<TextInput>,
    pub image_model_input: Entity<TextInput>,
    pub timeout_input: Entity<TextInput>,
    pub designer_model_input: Entity<TextInput>,
    pub critic_model_input: Entity<TextInput>,
    pub scene_model_input: Entity<TextInput>,
    pub character_model_input: Entity<TextInput>,
    pub facial_model_input: Entity<TextInput>,
    pub choreography_model_input: Entity<TextInput>,

    pub ai_snapshot: AiConfigSnapshot,
    pub skills: Vec<SkillSummary>,
    pub busy_label: Option<String>,
    pub status_banner: Option<(String, bool)>,
    pub _subscriptions: Vec<Subscription>,
}

impl SlateStudio {
    pub fn new(backend: StudioBackend, cx: &mut Context<Self>) -> Self {
        let renderer = MetalRenderer::new();
        let renderer_summary = renderer.backend_summary();
        let renderer = Arc::new(Mutex::new(renderer));

        let projects = backend.projects_snapshot();
        let selected_project_id = projects.first().map(|p| p.id.clone()).unwrap_or_default();
        let selected_movie_id = projects
            .first()
            .and_then(|p| p.movies.first())
            .map(|m| m.id.clone())
            .unwrap_or_default();
        let selected_char_id = projects
            .first()
            .and_then(|p| p.characters.first())
            .map(|c| c.id.clone());
        let selected_obj_id = projects
            .first()
            .and_then(|p| p.objects.first())
            .map(|o| o.id.clone());

        let ai_snapshot = backend.ai_config();
        let skills = backend.list_skills();

        let comment_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "Leave a review note tied to the current playhead timestamp… (Enter to post)",
                "",
            )
        });
        let new_project_input = cx.new(|cx| TextInput::new(cx, "New film project title…", ""));
        let cast_prompt_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "Describe a new character (e.g. 'storm-weathered lighthouse keeper in yellow raincoat')…",
                "",
            )
        });
        let workshop_prompt_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "Describe a folded-paper prop or set (e.g. 'weathered brass compass with spinning needle')…",
                "",
            )
        });
        let director_prompt_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "Direction brief for Choreography / Camera / Facial Acting / Terrain…",
                "",
            )
        });

        // Models & Endpoints inputs prefilled from active StudioState / env / saved ai_config.json
        let endpoint_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "https://api.openai.com/v1",
                ai_snapshot.endpoint.clone(),
            )
        });
        let model_input =
            cx.new(|cx| TextInput::new(cx, "gpt-4.1-mini", ai_snapshot.model.clone()));
        let api_key_input = cx.new(|cx| {
            TextInput::new(
                cx,
                if ai_snapshot.has_api_key {
                    "API key configured (paste new key to replace)"
                } else {
                    "sk-... (optional for local Ollama / LM Studio)"
                },
                "",
            )
            .masked(true)
        });
        let image_model_input =
            cx.new(|cx| TextInput::new(cx, "gpt-image-1", ai_snapshot.image_model.clone()));
        let timeout_input =
            cx.new(|cx| TextInput::new(cx, "120", ai_snapshot.timeout_secs.to_string()));
        let designer_model_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "(inherit default model)",
                ai_snapshot.designer_model.clone(),
            )
        });
        let critic_model_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "(inherit default model)",
                ai_snapshot.critic_model.clone(),
            )
        });
        let scene_model_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "(inherit default model)",
                ai_snapshot.scene_model.clone(),
            )
        });
        let character_model_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "(inherit default model)",
                ai_snapshot.character_model.clone(),
            )
        });
        let facial_model_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "(inherit default model)",
                ai_snapshot.facial_model.clone(),
            )
        });
        let choreography_model_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "(inherit default model)",
                ai_snapshot.choreography_model.clone(),
            )
        });

        let sub_comment = cx.subscribe(&comment_input, |this, _input, ev: &TextInputEvent, cx| {
            if matches!(ev, TextInputEvent::Submit) {
                this.post_comment_at_playhead(cx);
            }
        });

        let mut studio = Self {
            backend,
            renderer,
            renderer_summary,
            focus_handle: cx.focus_handle(),
            tab: WorkspaceTab::Review,
            projects,
            selected_project_id,
            selected_movie_id,
            selected_char_id,
            selected_obj_id,
            selected_char_section: "Body",
            current_frame: 0,
            is_playing: false,
            loop_playback: true,
            timeline_zoom: 1.0,
            graph_filter: GraphFilter::All,
            show_graphs: true,
            timeline: CompiledTimeline {
                fps: 24,
                total_frames: 24,
                shots: vec![],
                tracks: vec![],
                graphs: vec![],
            },
            frame_cache: HashMap::new(),
            render_times_ms: HashMap::new(),
            current_rendered: None,
            is_rendering_sequence: false,
            render_progress: (0, 0),
            render_width: 960,
            render_height: 540,
            comment_input,
            comment_category: ReviewCommentCategory::General,
            comment_filter: CommentFilter::All,
            comment_span_anchor: None,
            selected_comment_id: None,
            new_project_input,
            cast_prompt_input,
            workshop_prompt_input,
            workshop_kind: "prop",
            director_prompt_input,
            endpoint_input,
            model_input,
            api_key_input,
            image_model_input,
            timeout_input,
            designer_model_input,
            critic_model_input,
            scene_model_input,
            character_model_input,
            facial_model_input,
            choreography_model_input,
            ai_snapshot,
            skills,
            busy_label: None,
            status_banner: None,
            _subscriptions: vec![sub_comment],
        };

        studio.rebuild_timeline_and_render_current();
        studio.start_playback_loop(cx);
        studio
    }

    pub fn active_project(&self) -> Option<&StudioProject> {
        self.projects
            .iter()
            .find(|p| p.id == self.selected_project_id)
            .or_else(|| self.projects.first())
    }

    pub fn active_movie(&self) -> Option<&MovieDocument> {
        let p = self.active_project()?;
        p.movies
            .iter()
            .find(|m| m.id == self.selected_movie_id)
            .or_else(|| p.movies.first())
    }

    pub fn refresh_from_backend(&mut self) {
        self.projects = self.backend.projects_snapshot();
        self.ai_snapshot = self.backend.ai_config();
        if self.active_project().is_none() {
            if let Some(first) = self.projects.first() {
                self.selected_project_id = first.id.clone();
            }
        }
        if self.active_movie().is_none() {
            if let Some(m) = self.active_project().and_then(|p| p.movies.first()) {
                self.selected_movie_id = m.id.clone();
            }
        }
        self.rebuild_timeline_and_render_current();
    }

    pub fn rebuild_timeline_and_render_current(&mut self) {
        if let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) {
            self.timeline = compile_timeline(proj, movie, &self.render_times_ms);
            let max_f = self.timeline.total_frames.saturating_sub(1);
            if self.current_frame > max_f {
                self.current_frame = max_f;
            }
            self.ensure_current_frame_rendered();
        }
    }

    pub fn invalidate_render_cache(&mut self) {
        self.frame_cache.clear();
        self.render_times_ms.clear();
        self.current_rendered = None;
        self.rebuild_timeline_and_render_current();
    }

    pub fn ensure_current_frame_rendered(&mut self) {
        if let Some(cached) = self.frame_cache.get(&self.current_frame) {
            self.current_rendered = Some(cached.clone());
            return;
        }
        let (Some(proj), Some(movie)) = (self.active_project(), self.active_movie()) else {
            return;
        };
        let frame = {
            let Ok(mut r) = self.renderer.lock() else {
                return;
            };
            r.render_movie_frame(
                proj,
                movie,
                &self.timeline,
                self.current_frame,
                self.render_width,
                self.render_height,
            )
        };
        self.render_times_ms
            .insert(self.current_frame, frame.render_ms);
        self.frame_cache.insert(self.current_frame, frame.clone());
        self.current_rendered = Some(frame);
    }

    pub fn seek_to_frame(&mut self, frame: u32, cx: &mut Context<Self>) {
        let clamped = frame.min(self.timeline.total_frames.saturating_sub(1));
        if clamped != self.current_frame || self.current_rendered.is_none() {
            self.current_frame = clamped;
            self.ensure_current_frame_rendered();
            cx.notify();
        }
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.is_playing = !self.is_playing;
        cx.notify();
    }

    fn start_playback_loop(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(41))
                .await;
            let keep_going = this.update(cx, |studio, cx| {
                if !studio.is_playing {
                    return;
                }
                let total = studio.timeline.total_frames.max(1);
                let next = studio.current_frame + 1;
                if next >= total {
                    if studio.loop_playback {
                        studio.current_frame = 0;
                    } else {
                        studio.is_playing = false;
                        cx.notify();
                        return;
                    }
                } else {
                    studio.current_frame = next;
                }
                studio.ensure_current_frame_rendered();
                cx.notify();
            });
            if keep_going.is_err() {
                break;
            }
        })
        .detach();
    }

    /// Pre-render the entire sequence on Apple Metal in a background thread so
    /// scrubbing is instantaneous and the Metal GPU performance graph fills out.
    pub fn render_full_sequence_on_metal(&mut self, cx: &mut Context<Self>) {
        if self.is_rendering_sequence {
            return;
        }
        let (Some(proj), Some(movie)) =
            (self.active_project().cloned(), self.active_movie().cloned())
        else {
            return;
        };
        let tl = self.timeline.clone();
        let total = tl.total_frames.max(1);
        let renderer = self.renderer.clone();
        let w = self.render_width;
        let h = self.render_height;

        self.is_rendering_sequence = true;
        self.render_progress = (0, total);
        self.status_banner = Some((
            format!(
                "Rendering {total} frames natively on {}…",
                self.renderer_summary
            ),
            false,
        ));
        cx.notify();

        let (tx, rx) = std::sync::mpsc::channel::<Vec<RenderedFrame>>();
        std::thread::spawn(move || {
            let mut batch = Vec::with_capacity(total as usize);
            if let Ok(mut guard) = renderer.lock() {
                for f in 0..total {
                    batch.push(guard.render_movie_frame(&proj, &movie, &tl, f, w, h));
                }
            }
            let _ = tx.send(batch);
        });

        cx.spawn(async move |this, cx| {
            let rendered = cx
                .background_executor()
                .spawn(async move { rx.recv().ok().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |studio, cx| {
                let mut total_ms = 0.0f32;
                let count = rendered.len() as u32;
                let backend_label = rendered
                    .first()
                    .map_or("Metal", |f| f.backend_label);
                for frame in rendered {
                    total_ms += frame.render_ms;
                    studio.render_times_ms.insert(frame.frame_index, frame.render_ms);
                    studio.frame_cache.insert(frame.frame_index, frame);
                }
                studio.is_rendering_sequence = false;
                studio.render_progress = (count, count);
                studio.rebuild_timeline_and_render_current();
                let avg = if count > 0 {
                    total_ms / count as f32
                } else {
                    0.0
                };
                studio.status_banner = Some((
                    format!(
                        "Video ready! Rendered {count} frames on {backend_label} in {:.0} ms ({avg:.2} ms/f) — scrub timeline & drop timestamped comments below.",
                        total_ms
                    ),
                    false,
                ));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn export_mp4(&mut self, cx: &mut Context<Self>) {
        if self.frame_cache.is_empty() {
            self.status_banner = Some((
                "Render the sequence on Metal first, then click Export MP4.".to_string(),
                true,
            ));
            cx.notify();
            return;
        }
        let Some(movie) = self.active_movie() else {
            return;
        };
        let fps = movie.fps.max(1);
        let movie_id = movie.id.clone();
        let total = self.timeline.total_frames;
        let mut frames = Vec::with_capacity(total as usize);
        for f in 0..total {
            if let Some(fr) = self.frame_cache.get(&f) {
                frames.push(fr.clone());
            }
        }
        let out_path = self
            .backend
            .state
            .studio_dir()
            .join("exports")
            .join(format!("{movie_id}.mp4"));
        let runtime = self.backend.runtime.clone();
        self.busy_label = Some("Encoding MP4 via FFmpeg…".to_string());
        cx.notify();

        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        runtime.spawn(async move {
            let res = export_frames_to_mp4(&frames, fps, &out_path).await;
            let _ = tx.send(res);
        });

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    rx.recv()
                        .unwrap_or_else(|_| Err("export task cancelled".to_string()))
                })
                .await;
            let _ = this.update(cx, |studio, cx| {
                studio.busy_label = None;
                match res {
                    Ok(msg) => studio.status_banner = Some((msg, false)),
                    Err(e) => studio.status_banner = Some((e, true)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------------
    // Unified Timestamped Review Comments Actions
    // ------------------------------------------------------------------------

    pub fn post_comment_at_playhead(&mut self, cx: &mut Context<Self>) {
        let text = self.comment_input.read(cx).text().trim().to_string();
        if text.is_empty() {
            return;
        }
        let (Some(proj_id), Some(movie_id)) = (
            self.active_project().map(|p| p.id.clone()),
            self.active_movie().map(|m| m.id.clone()),
        ) else {
            return;
        };
        let (start_f, end_f) = match self.comment_span_anchor {
            Some(anchor) if anchor != self.current_frame => {
                let lo = anchor.min(self.current_frame);
                let hi = anchor.max(self.current_frame);
                (lo, Some(hi))
            }
            _ => (self.current_frame, None),
        };
        match self.backend.add_comment(
            &proj_id,
            &movie_id,
            start_f,
            end_f,
            Some("Director".to_string()),
            self.comment_category,
            text,
        ) {
            Ok(cmt) => {
                self.selected_comment_id = Some(cmt.id.clone());
                self.comment_span_anchor = None;
                self.comment_input.update(cx, |inp, cx| inp.clear(cx));
                self.refresh_from_backend();
                self.status_banner = Some((
                    format!(
                        "Pinned note @ {}",
                        format_comment_timestamp(cmt.frame, cmt.end_frame, self.timeline.fps)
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

    pub fn jump_comment(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(movie) = self.active_movie() else {
            return;
        };
        if movie.comments.is_empty() {
            return;
        }
        let target = if forward {
            movie
                .comments
                .iter()
                .find(|c| c.frame > self.current_frame)
                .or_else(|| movie.comments.first())
        } else {
            movie
                .comments
                .iter()
                .rev()
                .find(|c| c.frame < self.current_frame)
                .or_else(|| movie.comments.last())
        };
        if let Some(c) = target.cloned() {
            self.selected_comment_id = Some(c.id);
            self.seek_to_frame(c.frame, cx);
        }
    }

    pub fn apply_ai_config_from_inputs(&mut self, clear_key: bool, cx: &mut Context<Self>) {
        let timeout = self
            .timeout_input
            .read(cx)
            .text()
            .trim()
            .parse::<u64>()
            .ok();
        let api_key_raw = self.api_key_input.read(cx).text().trim().to_string();
        let update = UpdateAiConfigBody {
            endpoint: Some(self.endpoint_input.read(cx).text().to_string()),
            model: Some(self.model_input.read(cx).text().to_string()),
            api_key: if !clear_key && !api_key_raw.is_empty() {
                Some(api_key_raw)
            } else {
                None
            },
            clear_api_key: Some(clear_key),
            designer_model: Some(self.designer_model_input.read(cx).text().to_string()),
            critic_model: Some(self.critic_model_input.read(cx).text().to_string()),
            scene_model: Some(self.scene_model_input.read(cx).text().to_string()),
            character_model: Some(self.character_model_input.read(cx).text().to_string()),
            facial_model: Some(self.facial_model_input.read(cx).text().to_string()),
            choreography_model: Some(self.choreography_model_input.read(cx).text().to_string()),
            image_model: Some(self.image_model_input.read(cx).text().to_string()),
            timeout_secs: timeout,
        };
        match self.backend.save_ai_config(update) {
            Ok(snap) => {
                self.ai_snapshot = snap.clone();
                self.api_key_input.update(cx, |inp, cx| inp.clear(cx));
                self.status_banner = Some((
                    format!(
                        "Saved AI config: {} @ {} ({})",
                        snap.model,
                        snap.endpoint,
                        if snap.ready {
                            "Live Ready"
                        } else {
                            "Offline — add API key or use local Ollama"
                        }
                    ),
                    false,
                ));
            }
            Err(e) => {
                self.status_banner = Some((format!("Config error: {e}"), true));
            }
        }
        cx.notify();
    }

    pub fn load_open_comments_into_director(&mut self, cx: &mut Context<Self>) {
        let brief = self
            .active_movie()
            .map(|m| format_open_comments_for_ai(&m.comments, m.fps))
            .unwrap_or_default();
        self.director_prompt_input
            .update(cx, |inp, cx| inp.set_text(brief, cx));
        self.tab = WorkspaceTab::AiDirector;
        cx.notify();
    }

    // ------------------------------------------------------------------------
    // Action Handlers
    // ------------------------------------------------------------------------

    fn on_toggle_play(&mut self, _: &TogglePlay, _w: &mut Window, cx: &mut Context<Self>) {
        self.toggle_play(cx);
    }

    fn on_step_prev(&mut self, _: &StepPrevFrame, _w: &mut Window, cx: &mut Context<Self>) {
        self.is_playing = false;
        self.seek_to_frame(self.current_frame.saturating_sub(1), cx);
    }

    fn on_step_next(&mut self, _: &StepNextFrame, _w: &mut Window, cx: &mut Context<Self>) {
        self.is_playing = false;
        self.seek_to_frame(self.current_frame.saturating_add(1), cx);
    }

    fn on_prev_comment(&mut self, _: &PrevComment, _w: &mut Window, cx: &mut Context<Self>) {
        self.jump_comment(false, cx);
    }

    fn on_next_comment(&mut self, _: &NextComment, _w: &mut Window, cx: &mut Context<Self>) {
        self.jump_comment(true, cx);
    }

    fn on_render_sequence(&mut self, _: &RenderSequence, _w: &mut Window, cx: &mut Context<Self>) {
        self.render_full_sequence_on_metal(cx);
    }

    // ------------------------------------------------------------------------
    // Header & Review Workspace Renderers
    // ------------------------------------------------------------------------

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        let left_pad = 78.0; // Space for native macOS traffic lights
        #[cfg(not(target_os = "macos"))]
        let left_pad = 14.0;

        let mut tabs_row = div().flex().items_center().gap(px(4.0));
        for &t in WorkspaceTab::ALL {
            let active = self.tab == t;
            tabs_row = tabs_row.child(
                div()
                    .id(SharedString::from(format!("tab-{}", t.label())))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        hex_a(ACCENT_COBALT, 0.22)
                    } else {
                        hex(BG_BAR)
                    })
                    .border_1()
                    .border_color(if active {
                        hex_a(ACCENT_COBALT, 0.65)
                    } else {
                        hex(BG_BAR)
                    })
                    .text_xs()
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .text_color(if active {
                        hex(TEXT_PRIMARY)
                    } else {
                        hex(TEXT_SECONDARY)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(hex(BG_CARD)).text_color(hex(TEXT_PRIMARY)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.tab = t;
                            cx.notify();
                        }),
                    )
                    .child(t.label()),
            );
        }

        let mut proj_pills = div().flex().items_center().gap(px(4.0));
        for proj in &self.projects {
            let active = proj.id == self.selected_project_id;
            let pid = proj.id.clone();
            let first_mid = proj
                .movies
                .first()
                .map(|m| m.id.clone())
                .unwrap_or_default();
            proj_pills = proj_pills.child(
                div()
                    .id(SharedString::from(format!("proj-{}", proj.id)))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(if active { hex(BG_CARD) } else { hex(BG_BAR) })
                    .border_1()
                    .border_color(if active {
                        hex(BORDER_STRONG)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .text_color(if active {
                        hex(TEXT_PRIMARY)
                    } else {
                        hex(TEXT_MUTED)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.selected_project_id = pid.clone();
                            this.selected_movie_id = first_mid.clone();
                            this.current_frame = 0;
                            this.invalidate_render_cache();
                            cx.notify();
                        }),
                    )
                    .child(proj.title.clone()),
            );
        }

        let ai_dot = if self.ai_snapshot.ready {
            ACCENT_EMERALD
        } else {
            ACCENT_AMBER
        };
        let ai_badge_text = if self.ai_snapshot.ready {
            format!("AI · {}", self.ai_snapshot.model)
        } else {
            "AI · Setup Model".to_string()
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(44.0))
            .pl(px(left_pad))
            .pr(px(14.0))
            .bg(hex(BG_BAR))
            .border_b_1()
            .border_color(hex(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .w(px(10.0))
                                    .h(px(10.0))
                                    .rounded(px(3.0))
                                    .bg(hex(ACCENT_COBALT)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(hex(TEXT_PRIMARY))
                                    .child("SLATE"),
                            ),
                    )
                    .child(proj_pills),
            )
            .child(tabs_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("ai-status-pill")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .text_xs()
                            .text_color(hex(TEXT_SECONDARY))
                            .cursor_pointer()
                            .hover(|s| s.border_color(hex(BORDER_STRONG)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.tab = WorkspaceTab::ModelsAndEndpoints;
                                    cx.notify();
                                }),
                            )
                            .child(div().w(px(7.0)).h(px(7.0)).rounded(px(3.5)).bg(hex(ai_dot)))
                            .child(ai_badge_text),
                    )
                    .child(
                        div()
                            .id("render-metal-btn")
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
                                    this.render_full_sequence_on_metal(cx);
                                }),
                            )
                            .child(if self.is_rendering_sequence {
                                "Rendering…"
                            } else {
                                "Render on Metal"
                            }),
                    ),
            )
    }

    fn render_review_workspace(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fps = self.timeline.fps.max(1);
        let total = self.timeline.total_frames.max(1);
        let cached_count = self.frame_cache.len();

        // 1. Metal 3D Video Viewport
        let stage_view = {
            let mut stage = div()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w_full()
                .h(px(318.0))
                .bg(hex(BG_STAGE))
                .border_b_1()
                .border_color(hex(BORDER_SUBTLE))
                .overflow_hidden()
                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                    let delta_frames: i32 = match ev.delta {
                        ScrollDelta::Pixels(pt) => {
                            let dx: f32 = pt.x.into();
                            let dy: f32 = pt.y.into();
                            let dominant = if dx.abs() > dy.abs() { -dx } else { -dy };
                            (dominant / 8.0).round() as i32
                        }
                        ScrollDelta::Lines(pt) => {
                            let dominant = if pt.x.abs() > pt.y.abs() {
                                -pt.x
                            } else {
                                -pt.y
                            };
                            (dominant * 2.0).round() as i32
                        }
                    };
                    if delta_frames != 0 {
                        this.is_playing = false;
                        let next = (this.current_frame as i64 + i64::from(delta_frames))
                            .clamp(0, i64::from(this.timeline.total_frames.saturating_sub(1)))
                            as u32;
                        this.seek_to_frame(next, cx);
                    }
                }));

            if let Some(frame) = &self.current_rendered {
                stage = stage.child(
                    img(frame.image.clone())
                        .max_w(px(566.0))
                        .max_h(px(318.0))
                        .w(px(566.0))
                        .h(px(318.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE)),
                );
                // Top-left Metal GPU & Shot HUD pill
                stage = stage.child(
                    div()
                        .absolute()
                        .left(px(12.0))
                        .top(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(hex_a(BG_WINDOW, 0.80))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(hex(TEXT_PRIMARY))
                        .child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(hex(ACCENT_TEAL)),
                        )
                        .child(format!(
                            "{} · {:.2} ms/f · {:.0}mm",
                            frame.backend_label, frame.render_ms, frame.lens_mm
                        )),
                );
                // Top-right Shot title & cached frames indicator
                stage = stage.child(
                    div()
                        .absolute()
                        .right(px(12.0))
                        .top(px(10.0))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(hex_a(BG_WINDOW, 0.80))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(hex(TEXT_SECONDARY))
                        .child(format!(
                            "{}  ·  {cached_count}/{total} cached",
                            frame.shot_title
                        )),
                );
            } else {
                stage = stage.child(
                    div()
                        .text_sm()
                        .text_color(hex(TEXT_MUTED))
                        .child("Click 'Render on Metal' to render the sequence"),
                );
            }
            stage
        };

        // 2. Transport Controls Bar directly under the video
        let transport_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(38.0))
            .px(px(14.0))
            .bg(hex(BG_BAR))
            .border_b_1()
            .border_color(hex(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.small_btn(
                        "btn-step-back",
                        "◀ -1f",
                        cx.listener(|this, _, _, cx| {
                            this.is_playing = false;
                            this.seek_to_frame(this.current_frame.saturating_sub(1), cx);
                        }),
                    ))
                    .child(
                        div()
                            .id("btn-play-pause")
                            .px(px(12.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(if self.is_playing {
                                hex(ACCENT_CORAL)
                            } else {
                                hex(ACCENT_COBALT)
                            })
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_PRIMARY))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.toggle_play(cx)),
                            )
                            .child(if self.is_playing {
                                "❚❚ Pause"
                            } else {
                                "▶ Play"
                            }),
                    )
                    .child(self.small_btn(
                        "btn-step-fwd",
                        "+1f ▶",
                        cx.listener(|this, _, _, cx| {
                            this.is_playing = false;
                            this.seek_to_frame(this.current_frame.saturating_add(1), cx);
                        }),
                    ))
                    .child(self.small_btn(
                        "btn-prev-note",
                        "⟪ Prev Note",
                        cx.listener(|this, _, _, cx| this.jump_comment(false, cx)),
                    ))
                    .child(self.small_btn(
                        "btn-next-note",
                        "Next Note ⟫",
                        cx.listener(|this, _, _, cx| this.jump_comment(true, cx)),
                    ))
                    .child(
                        div()
                            .ml(px(8.0))
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_PRIMARY))
                            .child(format!(
                                "{}  /  {}  (f{})",
                                format_timecode(self.current_frame, fps),
                                format_timecode(total, fps),
                                self.current_frame
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.small_btn(
                        "btn-loop",
                        if self.loop_playback {
                            "Loop: On"
                        } else {
                            "Loop: Off"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.loop_playback = !this.loop_playback;
                            cx.notify();
                        }),
                    ))
                    .child(self.small_btn(
                        "btn-export-mp4",
                        "Export MP4",
                        cx.listener(|this, _, _, cx| this.export_mp4(cx)),
                    )),
            );

        // 3. Unified Timestamped Review Comments Panel right below the video!
        let comments_panel = self.render_unified_comments_panel(cx);

        // 4. Right Context Inspector (Shots & Quick Jump + Backend Info)
        let right_inspector = self.render_review_inspector(cx);

        // 5. Full-width Precision Multi-Track Timeline + Stacked Graphs
        let entity = cx.entity();
        let on_seek: SeekCallback = Rc::new({
            let entity = entity.clone();
            move |frame, _window, cx| {
                entity.update(cx, |this, cx| {
                    this.is_playing = false;
                    this.seek_to_frame(frame, cx);
                });
            }
        });
        let on_select_comment: SelectCommentCallback = Rc::new({
            let entity = entity.clone();
            move |cid, frame, _window, cx| {
                entity.update(cx, |this, cx| {
                    this.is_playing = false;
                    this.selected_comment_id = Some(cid);
                    this.seek_to_frame(frame, cx);
                });
            }
        });
        let on_graph_filter: GraphFilterCallback = Rc::new({
            let entity = entity.clone();
            move |gf, _window, cx| {
                entity.update(cx, |this, cx| {
                    this.graph_filter = gf;
                    cx.notify();
                });
            }
        });
        let on_zoom: ZoomCallback = Rc::new({
            let entity = entity.clone();
            move |z, _window, cx| {
                entity.update(cx, |this, cx| {
                    this.timeline_zoom = z;
                    cx.notify();
                });
            }
        });
        let on_toggle_graphs: ToggleGraphsCallback = Rc::new({
            let entity = entity.clone();
            move |_window, cx| {
                entity.update(cx, |this, cx| {
                    this.show_graphs = !this.show_graphs;
                    cx.notify();
                });
            }
        });

        let comments_slice: &[TimelineComment] = self
            .active_movie()
            .map(|m| m.comments.as_slice())
            .unwrap_or(&[]);

        let timeline_el = render_timeline_panel(TimelineRenderProps {
            timeline: &self.timeline,
            comments: comments_slice,
            current_frame: self.current_frame,
            selected_comment_id: self.selected_comment_id.as_deref(),
            zoom: self.timeline_zoom,
            graph_filter: self.graph_filter,
            show_graphs: self.show_graphs,
            is_scrubbing: false,
            on_seek,
            on_select_comment,
            on_graph_filter,
            on_zoom,
            on_toggle_graphs,
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(stage_view)
                            .child(transport_bar)
                            .child(comments_panel),
                    )
                    .child(right_inspector),
            )
            .child(timeline_el)
    }

    fn render_unified_comments_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fps = self.timeline.fps.max(1);
        let comments: Vec<TimelineComment> = self
            .active_movie()
            .map(|m| m.comments.clone())
            .unwrap_or_default();

        let open_count = comments.iter().filter(|c| !c.resolved).count();
        let resolved_count = comments.len().saturating_sub(open_count);

        // Live timestamp pill showing where the new comment will be anchored
        let composer_stamp = match self.comment_span_anchor {
            Some(anchor) if anchor != self.current_frame => format_comment_timestamp(
                anchor.min(self.current_frame),
                Some(anchor.max(self.current_frame)),
                fps,
            ),
            _ => format_comment_timestamp(self.current_frame, None, fps),
        };

        let mut cat_pills = div().flex().items_center().gap(px(4.0));
        for cat in [
            ReviewCommentCategory::General,
            ReviewCommentCategory::Camera,
            ReviewCommentCategory::Motion,
            ReviewCommentCategory::Acting,
            ReviewCommentCategory::Lighting,
            ReviewCommentCategory::Audio,
        ] {
            let active = self.comment_category == cat;
            let accent = category_hex(cat);
            cat_pills = cat_pills.child(
                div()
                    .id(SharedString::from(format!("cat-{}", cat.as_str())))
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(if active {
                        hex_a(accent, 0.25)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if active {
                        hex(accent)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .text_color(if active {
                        hex(TEXT_PRIMARY)
                    } else {
                        hex(TEXT_MUTED)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.comment_category = cat;
                            cx.notify();
                        }),
                    )
                    .child(cat.label()),
            );
        }

        // Composer bar anchored to current playhead
        let composer = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .px(px(14.0))
            .py(px(8.0))
            .bg(hex(BG_PANEL))
            .border_b_1()
            .border_color(hex(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(hex_a(category_hex(self.comment_category), 0.22))
                                    .border_1()
                                    .border_color(hex_a(category_hex(self.comment_category), 0.72))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(hex(TEXT_PRIMARY))
                                    .child(format!("@ {composer_stamp}")),
                            )
                            .child(cat_pills),
                    )
                    .child(self.small_btn(
                        "btn-mark-span",
                        if self.comment_span_anchor.is_some() {
                            "Clear Span Anchor"
                        } else {
                            "Mark Range Start"
                        },
                        cx.listener(|this, _, _, cx| {
                            if this.comment_span_anchor.is_some() {
                                this.comment_span_anchor = None;
                            } else {
                                this.comment_span_anchor = Some(this.current_frame);
                            }
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.comment_input.clone()))
                    .child(
                        div()
                            .id("btn-post-comment")
                            .px(px(12.0))
                            .py(px(6.0))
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
                                    this.post_comment_at_playhead(cx);
                                }),
                            )
                            .child("Post Note"),
                    ),
            );

        // Unified stream header bar (Filter: All / Open / Resolved + Send to AI Director)
        let mut filter_row = div().flex().items_center().gap(px(4.0));
        for (f, count) in [
            (CommentFilter::All, comments.len()),
            (CommentFilter::Open, open_count),
            (CommentFilter::Resolved, resolved_count),
        ] {
            let active = self.comment_filter == f;
            filter_row = filter_row.child(
                div()
                    .id(SharedString::from(format!("cfilter-{}", f.label())))
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(if active {
                        hex(BG_CARD_HOVER)
                    } else {
                        hex(BG_BAR)
                    })
                    .border_1()
                    .border_color(if active {
                        hex(BORDER_STRONG)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .text_color(if active {
                        hex(TEXT_PRIMARY)
                    } else {
                        hex(TEXT_MUTED)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.comment_filter = f;
                            cx.notify();
                        }),
                    )
                    .child(format!("{} ({count})", f.label())),
            );
        }

        let stream_header = div()
            .flex()
            .items_center()
            .justify_between()
            .px(px(14.0))
            .py(px(6.0))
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
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_SECONDARY))
                            .child("REVIEW COMMENTS (ALL TIMESTAMPS)"),
                    )
                    .child(filter_row),
            )
            .child(self.small_btn(
                "btn-send-notes-ai",
                "Send Open Notes to AI Director →",
                cx.listener(|this, _, _, cx| this.load_open_comments_into_director(cx)),
            ));

        // Unified scrollable list displaying ALL comments together, each with its
        // clickable visual timestamp pill and live playhead proximity illumination!
        let mut list = div()
            .id("unified-comments-list")
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(10.0))
            .flex_1()
            .min_h(px(120.0))
            .overflow_y_scroll();

        let filtered: Vec<&TimelineComment> = comments
            .iter()
            .filter(|c| match self.comment_filter {
                CommentFilter::All => true,
                CommentFilter::Open => !c.resolved,
                CommentFilter::Resolved => c.resolved,
            })
            .collect();

        if filtered.is_empty() {
            list = list.child(
                div()
                    .p(px(14.0))
                    .rounded(px(6.0))
                    .bg(hex(BG_CARD))
                    .text_xs()
                    .text_color(hex(TEXT_MUTED))
                    .child("No comments match this filter yet. Scrub to any point in the video and post a note above."),
            );
        } else {
            let proj_id = self.selected_project_id.clone();
            let movie_id = self.selected_movie_id.clone();
            for cmt in filtered {
                let accent = category_hex(cmt.category);
                let near_playhead = match cmt.end_frame {
                    Some(ef) => self.current_frame >= cmt.frame && self.current_frame <= ef,
                    None => self.current_frame.abs_diff(cmt.frame) <= 10,
                };
                let is_selected = self.selected_comment_id.as_deref() == Some(cmt.id.as_str());
                let stamp = format_comment_timestamp(cmt.frame, cmt.end_frame, fps);

                let seek_frame = cmt.frame;
                let seek_id = cmt.id.clone();
                let res_id = cmt.id.clone();
                let res_next = !cmt.resolved;
                let del_id = cmt.id.clone();
                let pid_res = proj_id.clone();
                let mid_res = movie_id.clone();
                let pid_del = proj_id.clone();
                let mid_del = movie_id.clone();

                let card_bg = if near_playhead {
                    hex_a(accent, 0.12)
                } else if is_selected {
                    hex(BG_CARD_HOVER)
                } else {
                    hex(BG_CARD)
                };
                let card_border = if near_playhead || is_selected {
                    hex_a(accent, 0.72)
                } else {
                    hex(BORDER_SUBTLE)
                };

                list = list.child(
                    div()
                        .id(SharedString::from(format!("cmt-card-{}", cmt.id)))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(7.0))
                        .bg(card_bg)
                        .border_1()
                        .border_color(card_border)
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.is_playing = false;
                                this.selected_comment_id = Some(seek_id.clone());
                                this.seek_to_frame(seek_frame, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        // Visual Timestamp Pill (clickable to seek!)
                                        .child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(px(4.0))
                                                .bg(hex_a(accent, 0.24))
                                                .border_1()
                                                .border_color(hex_a(accent, 0.75))
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(hex(TEXT_PRIMARY))
                                                .child(stamp),
                                        )
                                        .child(
                                            div()
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(4.0))
                                                .bg(hex(BG_BAR))
                                                .text_xs()
                                                .text_color(hex(accent))
                                                .child(cmt.category.label()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(hex(TEXT_MUTED))
                                                .child(cmt.author.clone()),
                                        )
                                        .when(near_playhead, |d| {
                                            d.child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(hex_a(ACCENT_CORAL, 0.24))
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(hex(ACCENT_CORAL))
                                                    .child("● PLAYHEAD"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("res-{}", cmt.id)))
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(px(4.0))
                                                .bg(hex(BG_BAR))
                                                .border_1()
                                                .border_color(hex(BORDER_SUBTLE))
                                                .text_xs()
                                                .text_color(if cmt.resolved {
                                                    hex(ACCENT_EMERALD)
                                                } else {
                                                    hex(TEXT_SECONDARY)
                                                })
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        let _ = this.backend.set_comment_resolved(
                                                            &pid_res, &mid_res, &res_id, res_next,
                                                        );
                                                        this.refresh_from_backend();
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if cmt.resolved {
                                                    "✓ Resolved"
                                                } else {
                                                    "Resolve"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("del-{}", cmt.id)))
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(4.0))
                                                .bg(hex(BG_BAR))
                                                .text_xs()
                                                .text_color(hex(TEXT_MUTED))
                                                .cursor_pointer()
                                                .hover(|s| s.text_color(hex(ACCENT_CORAL)))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        let _ = this.backend.delete_comment(
                                                            &pid_del, &mid_del, &del_id,
                                                        );
                                                        this.refresh_from_backend();
                                                        cx.notify();
                                                    }),
                                                )
                                                .child("✕"),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if cmt.resolved {
                                    hex(TEXT_MUTED)
                                } else {
                                    hex(TEXT_PRIMARY)
                                })
                                .child(cmt.body.clone()),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .bg(hex(BG_WINDOW))
            .child(composer)
            .child(stream_header)
            .child(list)
    }

    fn render_review_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fps = self.timeline.fps.max(1);
        let active_shot = self.timeline.locate_frame(self.current_frame);

        let mut shots_list = div().flex().flex_col().gap(px(5.0));
        for sh in &self.timeline.shots {
            let is_cur = active_shot
                .as_ref()
                .is_some_and(|(cur, _)| cur.shot_id == sh.shot_id);
            let sf = sh.start_frame;
            shots_list = shots_list.child(
                div()
                    .id(SharedString::from(format!("insp-shot-{}", sh.shot_id)))
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(if is_cur {
                        hex_a(ACCENT_COBALT, 0.18)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if is_cur {
                        hex_a(ACCENT_COBALT, 0.70)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.is_playing = false;
                            this.seek_to_frame(sf, cx);
                        }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_PRIMARY))
                            .child(sh.shot_title.clone()),
                    )
                    .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(format!(
                        "{} · {} frames ({:.1}s)",
                        format_timecode(sh.start_frame, fps),
                        sh.duration_frames,
                        f64::from(sh.duration_frames) / f64::from(fps)
                    ))),
            );
        }

        div()
            .id("review-inspector-scroll")
            .w(px(276.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(12.0))
            .bg(hex(BG_PANEL))
            .border_l_1()
            .border_color(hex(BORDER_SUBTLE))
            .overflow_y_scroll()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hex(TEXT_SECONDARY))
                    .child("SHOTS IN SEQUENCE"),
            )
            .child(shots_list)
            .child(
                div()
                    .mt(px(6.0))
                    .p(px(10.0))
                    .rounded(px(6.0))
                    .bg(hex(BG_CARD))
                    .border_1()
                    .border_color(hex(BORDER_SUBTLE))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(ACCENT_TEAL))
                            .child("NATIVE METAL ENGINE"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_PRIMARY))
                            .child(self.renderer_summary.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_MUTED))
                            .child(format!("Embedded API: {}", self.backend.embedded_url())),
                    )
                    .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(format!(
                        "Zero Chromium · {}x{} BGRA",
                        self.render_width, self.render_height
                    ))),
            )
            .child(
                div()
                    .p(px(10.0))
                    .rounded(px(6.0))
                    .bg(hex(BG_CARD))
                    .border_1()
                    .border_color(hex(BORDER_SUBTLE))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_SECONDARY))
                            .child("SHORTCUTS"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_MUTED))
                            .child("Space  Play / Pause"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_MUTED))
                            .child("← / →  Step ±1 frame"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_MUTED))
                            .child("[ / ]  Prev / Next comment"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_MUTED))
                            .child("⌘R     Render on Metal"),
                    ),
            )
    }

    pub fn small_btn(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        on_click: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(hex(BG_CARD))
            .border_1()
            .border_color(hex(BORDER_SUBTLE))
            .text_xs()
            .text_color(hex(TEXT_SECONDARY))
            .cursor_pointer()
            .hover(|s| s.bg(hex(BG_CARD_HOVER)).text_color(hex(TEXT_PRIMARY)))
            .on_mouse_down(MouseButton::Left, on_click)
            .child(label.into())
    }
}

impl Focusable for SlateStudio {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SlateStudio {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let top_bar = self.render_top_bar(cx);

        let status_strip = self.status_banner.as_ref().map(|(msg, is_err)| {
            let accent = if *is_err {
                ACCENT_CORAL
            } else {
                ACCENT_EMERALD
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(14.0))
                .py(px(5.0))
                .bg(hex_a(accent, 0.14))
                .border_b_1()
                .border_color(hex_a(accent, 0.42))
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
                        .child("Dismiss"),
                )
        });

        let body = match self.tab {
            WorkspaceTab::Review => self.render_review_workspace(cx).into_any_element(),
            WorkspaceTab::Cast => render_cast_workspace(self, cx).into_any_element(),
            WorkspaceTab::Workshop => render_workshop_workspace(self, cx).into_any_element(),
            WorkspaceTab::AiDirector => render_ai_director_workspace(self, cx).into_any_element(),
            WorkspaceTab::ModelsAndEndpoints => {
                render_settings_workspace(self, cx).into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hex(BG_WINDOW))
            .text_color(hex(TEXT_PRIMARY))
            .key_context("SlateStudio")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_play))
            .on_action(cx.listener(Self::on_step_prev))
            .on_action(cx.listener(Self::on_step_next))
            .on_action(cx.listener(Self::on_prev_comment))
            .on_action(cx.listener(Self::on_next_comment))
            .on_action(cx.listener(Self::on_render_sequence))
            .child(top_bar)
            .children(status_strip)
            .when_some(self.busy_label.as_ref(), |d, busy| {
                d.child(
                    div()
                        .px(px(14.0))
                        .py(px(4.0))
                        .bg(hex_a(ACCENT_VIOLET, 0.16))
                        .border_b_1()
                        .border_color(hex_a(ACCENT_VIOLET, 0.45))
                        .text_xs()
                        .text_color(hex(TEXT_PRIMARY))
                        .child(format!("⏳ {busy}")),
                )
            })
            .child(body)
    }
}
