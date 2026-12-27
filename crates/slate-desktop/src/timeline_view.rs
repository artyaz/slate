//! Clean precision timeline with rounded span tiles, micro-beat strips,
//! interactive review comment pins, and an optional Sound mix waveform.

#![forbid(unsafe_code)]

use crate::telemetry::{AudioSeries, CompiledTimeline, TimelineTrack, TrackStyle};
use crate::theme::{
    category_hex, format_timecode, hex, hex_a, ACCENT_CORAL, BG_BAR, BG_CARD, BG_LANE_ALT,
    BG_PANEL, BORDER_STRONG, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use gpui::{
    canvas, div, point, prelude::*, px, quad, size, Bounds, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathBuilder, Pixels, SharedString,
};
use slate_app::web_studio::TimelineComment;
use std::rc::Rc;

pub const TRACK_HEADER_WIDTH: f32 = 160.0;
pub const BASE_TIMELINE_WIDTH: f32 = 1040.0;

/// Callback invoked when the user clicks or drags on the timeline to seek.
pub type SeekCallback = Rc<dyn Fn(u32, &mut gpui::Window, &mut gpui::App)>;
/// Callback invoked when the user clicks a comment pin on the timeline.
pub type SelectCommentCallback = Rc<dyn Fn(String, u32, &mut gpui::Window, &mut gpui::App)>;
/// Callback invoked when the user adjusts timeline zoom.
pub type ZoomCallback = Rc<dyn Fn(f32, &mut gpui::Window, &mut gpui::App)>;
/// Callback invoked when the user toggles the Sound waveform strip.
pub type ToggleSoundCallback = Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>;

/// Render parameters passed from `SlateStudio` into the timeline view builder.
pub struct TimelineRenderProps<'a> {
    pub timeline: &'a CompiledTimeline,
    pub comments: &'a [TimelineComment],
    pub current_frame: u32,
    pub selected_comment_id: Option<&'a str>,
    pub zoom: f32,
    pub show_sound: bool,
    pub on_seek: SeekCallback,
    pub on_select_comment: SelectCommentCallback,
    pub on_zoom: ZoomCallback,
    pub on_toggle_sound: ToggleSoundCallback,
}

#[inline]
pub fn frame_to_x(frame: u32, total_frames: u32, lane_w: f32) -> f32 {
    let denom = total_frames.max(1) as f32;
    (frame as f32 / denom).clamp(0.0, 1.0) * lane_w
}

#[inline]
pub fn x_to_frame(local_x: f32, total_frames: u32, lane_w: f32) -> u32 {
    let frac = (local_x / lane_w.max(1.0)).clamp(0.0, 1.0);
    let max_f = total_frames.saturating_sub(1);
    (frac * max_f as f32).round() as u32
}

/// Build the clean bottom timeline panel (tiles + optional Sound waveform).
pub fn render_timeline_panel(props: TimelineRenderProps<'_>) -> impl IntoElement {
    let total_frames = props.timeline.total_frames.max(1);
    let fps = props.timeline.fps.max(1);
    let lane_w = (BASE_TIMELINE_WIDTH * props.zoom.clamp(0.6, 5.0)).round();
    let playhead_x = frame_to_x(props.current_frame, total_frames, lane_w);

    let zoom = props.zoom;
    let on_zoom_out = props.on_zoom.clone();
    let on_zoom_in = props.on_zoom.clone();
    let on_zoom_fit = props.on_zoom.clone();
    let on_toggle_sound = props.on_toggle_sound.clone();

    let toolbar = div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(28.0))
        .px(px(12.0))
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
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(hex(TEXT_SECONDARY))
                        .child(format!(
                            "{}  ·  f{} / {}",
                            format_timecode(props.current_frame, fps),
                            props.current_frame,
                            total_frames
                        )),
                )
                .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(format!(
                    "{} scenes · {} notes",
                    props.timeline.scenes.len(),
                    props.comments.len()
                ))),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("tl-toggle-sound")
                        .px(px(7.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(if props.show_sound {
                            hex(BG_CARD)
                        } else {
                            hex(BG_BAR)
                        })
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(if props.show_sound {
                            hex(TEXT_PRIMARY)
                        } else {
                            hex(TEXT_MUTED)
                        })
                        .cursor_pointer()
                        .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            on_toggle_sound(window, cx);
                        })
                        .child(if props.show_sound {
                            "Sound ▾"
                        } else {
                            "Sound ▸"
                        }),
                )
                .child(
                    div()
                        .id("tl-zoom-out")
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(hex(BG_CARD))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(hex(TEXT_SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            on_zoom_out((zoom / 1.3).clamp(0.6, 5.0), window, cx);
                        })
                        .child("−"),
                )
                .child(
                    div()
                        .id("tl-zoom-fit")
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(hex(BG_CARD))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(hex(TEXT_SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            on_zoom_fit(1.0, window, cx);
                        })
                        .child(format!("{:.0}%", zoom * 100.0)),
                )
                .child(
                    div()
                        .id("tl-zoom-in")
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(hex(BG_CARD))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(hex(TEXT_SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            on_zoom_in((zoom * 1.3).clamp(0.6, 5.0), window, cx);
                        })
                        .child("+"),
                ),
        );

    let ruler_row = build_ruler_and_pins_row(
        total_frames,
        fps,
        lane_w,
        playhead_x,
        props.comments,
        props.selected_comment_id,
        props.on_seek.clone(),
        props.on_select_comment.clone(),
    );

    let mut track_rows = div().flex().flex_col();
    for (idx, track) in props.timeline.tracks.iter().enumerate() {
        track_rows = track_rows.child(build_track_row(
            track,
            idx,
            total_frames,
            lane_w,
            playhead_x,
            props.on_seek.clone(),
        ));
    }

    let mut content = div()
        .flex()
        .flex_col()
        .min_w(px(TRACK_HEADER_WIDTH + lane_w + 20.0))
        .child(ruler_row)
        .child(track_rows);

    if props.show_sound {
        content = content.child(build_sound_row(
            &props.timeline.sound_series,
            total_frames,
            lane_w,
            playhead_x,
            props.on_seek.clone(),
        ));
    }

    let panel_h = if props.show_sound { 236.0 } else { 184.0 };

    div()
        .flex()
        .flex_col()
        .w_full()
        .bg(hex(BG_PANEL))
        .border_t_1()
        .border_color(hex(BORDER_STRONG))
        .child(toolbar)
        .child(
            div()
                .id("timeline-scroll-container")
                .flex()
                .flex_col()
                .w_full()
                .h(px(panel_h))
                .overflow_scroll()
                .child(content),
        )
}

#[allow(clippy::too_many_arguments)]
fn build_ruler_and_pins_row(
    total_frames: u32,
    fps: u32,
    lane_w: f32,
    playhead_x: f32,
    comments: &[TimelineComment],
    selected_comment_id: Option<&str>,
    on_seek: SeekCallback,
    on_select_comment: SelectCommentCallback,
) -> impl IntoElement {
    let duration_secs = (total_frames as f32 / fps as f32).max(1.0);
    let target_ticks = (lane_w / 110.0).clamp(4.0, 24.0);
    let raw_step_secs = duration_secs / target_ticks;
    let step_secs = if raw_step_secs <= 0.5 {
        0.5
    } else if raw_step_secs <= 1.0 {
        1.0
    } else if raw_step_secs <= 2.0 {
        2.0
    } else if raw_step_secs <= 5.0 {
        5.0
    } else {
        10.0
    };
    let step_frames = ((step_secs * fps as f32).round() as u32).max(1);

    let mut ruler_lane = div()
        .relative()
        .w(px(lane_w))
        .h(px(32.0))
        .bg(hex(BG_BAR))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, {
            let seek = on_seek.clone();
            move |ev: &MouseDownEvent, window, cx| {
                let x: f32 = ev.position.x.into();
                let local_x = (x - TRACK_HEADER_WIDTH).max(0.0);
                seek(x_to_frame(local_x, total_frames, lane_w), window, cx);
            }
        })
        .on_mouse_move({
            let seek = on_seek.clone();
            move |ev: &MouseMoveEvent, window, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    let x: f32 = ev.position.x.into();
                    let local_x = (x - TRACK_HEADER_WIDTH).max(0.0);
                    seek(x_to_frame(local_x, total_frames, lane_w), window, cx);
                }
            }
        });

    let mut f = 0u32;
    while f <= total_frames {
        let tx = frame_to_x(f, total_frames, lane_w);
        ruler_lane = ruler_lane.child(
            div()
                .absolute()
                .left(px(tx))
                .top(px(0.0))
                .h(px(16.0))
                .border_l_1()
                .border_color(hex(BORDER_STRONG))
                .pl(px(4.0))
                .text_xs()
                .text_color(hex(TEXT_MUTED))
                .child(format_timecode(f, fps)),
        );
        f = f.saturating_add(step_frames);
    }

    // Visual Review Comment Pins & Range Spans directly on the timeline ruler
    for comment in comments {
        let cx_px = frame_to_x(comment.frame, total_frames, lane_w);
        let accent = category_hex(comment.category);
        let is_selected = selected_comment_id == Some(comment.id.as_str());
        let alpha = if comment.resolved { 0.35 } else { 0.92 };

        if let Some(ef) = comment.end_frame.filter(|&e| e > comment.frame) {
            let ex_px = frame_to_x(ef, total_frames, lane_w);
            let span_w = (ex_px - cx_px).max(6.0);
            ruler_lane = ruler_lane.child(
                div()
                    .absolute()
                    .left(px(cx_px))
                    .top(px(21.0))
                    .w(px(span_w))
                    .h(px(4.0))
                    .rounded(px(2.0))
                    .bg(hex_a(accent, if comment.resolved { 0.18 } else { 0.45 }))
                    .border_1()
                    .border_color(hex_a(accent, alpha)),
            );
        }

        let cid = comment.id.clone();
        let cframe = comment.frame;
        let on_sel = on_select_comment.clone();
        ruler_lane = ruler_lane.child(
            div()
                .id(SharedString::from(format!("pin-{}", comment.id)))
                .absolute()
                .left(px((cx_px - 5.0).max(0.0)))
                .top(px(17.0))
                .w(px(10.0))
                .h(px(10.0))
                .rounded(px(5.0))
                .bg(hex_a(accent, alpha))
                .border_1()
                .border_color(if is_selected {
                    hex(TEXT_PRIMARY)
                } else {
                    hex(BG_BAR)
                })
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_sel(cid.clone(), cframe, window, cx);
                }),
        );
    }

    // Playhead cap + line
    ruler_lane = ruler_lane
        .child(
            div()
                .absolute()
                .left(px((playhead_x - 4.5).max(0.0)))
                .top(px(0.0))
                .w(px(9.0))
                .h(px(9.0))
                .rounded(px(2.0))
                .bg(hex(ACCENT_CORAL)),
        )
        .child(
            div()
                .absolute()
                .left(px(playhead_x))
                .top(px(7.0))
                .w(px(1.5))
                .h(px(25.0))
                .bg(hex(ACCENT_CORAL)),
        );

    div()
        .flex()
        .flex_row()
        .h(px(32.0))
        .border_b_1()
        .border_color(hex(BORDER_STRONG))
        .child(
            div()
                .w(px(TRACK_HEADER_WIDTH))
                .flex_shrink_0()
                .px(px(12.0))
                .flex()
                .items_center()
                .bg(hex(BG_BAR))
                .border_r_1()
                .border_color(hex(BORDER_SUBTLE))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(hex(TEXT_MUTED))
                        .child("Timecode"),
                ),
        )
        .child(ruler_lane)
}

fn build_track_row(
    track: &TimelineTrack,
    row_index: usize,
    total_frames: u32,
    lane_w: f32,
    playhead_x: f32,
    on_seek: SeekCallback,
) -> impl IntoElement {
    let row_h = match track.style {
        TrackStyle::SpanTiles => 36.0,
        TrackStyle::MicroBars => 24.0,
    };
    let lane_bg = if row_index.is_multiple_of(2) {
        BG_PANEL
    } else {
        BG_LANE_ALT
    };

    let mut lane = div()
        .relative()
        .w(px(lane_w))
        .h(px(row_h))
        .bg(hex(lane_bg))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, {
            let seek = on_seek.clone();
            move |ev: &MouseDownEvent, window, cx| {
                let x: f32 = ev.position.x.into();
                let local_x = (x - TRACK_HEADER_WIDTH).max(0.0);
                seek(x_to_frame(local_x, total_frames, lane_w), window, cx);
            }
        });

    for tile in &track.tiles {
        let x0 = frame_to_x(tile.start_frame, total_frames, lane_w);
        let x1 = frame_to_x(tile.end_frame, total_frames, lane_w);
        let w = (x1 - x0 - 2.0).max(5.0);

        match track.style {
            TrackStyle::SpanTiles => {
                let mut chip_row = div().flex().items_center().gap(px(3.0));
                for &chip_hex in &tile.chips {
                    chip_row = chip_row.child(
                        div()
                            .w(px(7.0))
                            .h(px(2.5))
                            .rounded(px(1.5))
                            .bg(hex(chip_hex)),
                    );
                }

                let mut el = div()
                    .absolute()
                    .left(px(x0 + 1.0))
                    .top(px(3.0))
                    .w(px(w))
                    .h(px(row_h - 6.0))
                    .px(px(6.0))
                    .py(px(1.5))
                    .rounded(px(5.0))
                    .bg(hex_a(tile.accent_hex, 0.20))
                    .border_1()
                    .border_color(hex_a(tile.accent_hex, 0.58))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .justify_between();

                if w >= 36.0 {
                    el = el.child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(hex(TEXT_PRIMARY))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(tile.title.clone()),
                    );
                }
                if w >= 68.0 {
                    el = el.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hex(TEXT_SECONDARY))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(tile.subtitle.clone()),
                            )
                            .child(chip_row),
                    );
                }
                lane = lane.child(el);
            }
            TrackStyle::MicroBars => {
                let top_px = if tile.row_slot == 0 { 3.0 } else { 13.0 };
                let mut bar = div()
                    .absolute()
                    .left(px(x0 + 0.5))
                    .top(px(top_px))
                    .w(px(w))
                    .h(px(8.0))
                    .px(px(3.0))
                    .rounded(px(2.5))
                    .bg(hex_a(tile.accent_hex, 0.34))
                    .border_1()
                    .border_color(hex_a(tile.accent_hex, 0.70))
                    .overflow_hidden()
                    .flex()
                    .items_center();
                if w >= 48.0 {
                    bar = bar.child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_PRIMARY))
                            .whitespace_nowrap()
                            .child(tile.title.clone()),
                    );
                }
                lane = lane.child(bar);
            }
        }
    }

    lane = lane.child(
        div()
            .absolute()
            .left(px(playhead_x))
            .top(px(0.0))
            .w(px(1.5))
            .h(px(row_h))
            .bg(hex_a(ACCENT_CORAL, 0.88)),
    );

    div()
        .flex()
        .flex_row()
        .h(px(row_h))
        .border_b_1()
        .border_color(hex(BORDER_SUBTLE))
        .child(
            div()
                .w(px(TRACK_HEADER_WIDTH))
                .flex_shrink_0()
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .bg(hex(BG_BAR))
                .border_r_1()
                .border_color(hex(BORDER_SUBTLE))
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(hex(track.accent_hex)),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(hex(TEXT_SECONDARY))
                        .child(track.label.clone()),
                ),
        )
        .child(lane)
}

fn build_sound_row(
    series: &[AudioSeries],
    total_frames: u32,
    lane_w: f32,
    playhead_x: f32,
    on_seek: SeekCallback,
) -> impl IntoElement {
    let row_h = 48.0;
    let series_cloned = series.to_vec();

    let plot_canvas = canvas(
        move |_bounds, _window, _cx| (),
        move |bounds: Bounds<Pixels>, (), window, _cx| {
            let left: f32 = bounds.origin.x.into();
            let top: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            if w <= 2.0 || h <= 2.0 {
                return;
            }

            let mid_y = top + h * 0.5;
            window.paint_quad(quad(
                Bounds::new(point(px(left), px(mid_y)), size(px(w), px(1.0))),
                px(0.0),
                hex_a(BORDER_SUBTLE, 0.5),
                px(0.0),
                hex_a(BORDER_SUBTLE, 0.0),
                gpui::BorderStyle::Solid,
            ));

            for s in &series_cloned {
                if s.values.len() < 2 {
                    continue;
                }
                let count = s.values.len();
                let step = (count / 240).max(1);
                let mut pts: Vec<(f32, f32)> = Vec::with_capacity(count / step + 2);
                let mut idx = 0usize;
                while idx < count {
                    let frac_x = idx as f32 / (count - 1).max(1) as f32;
                    let val = s.values[idx].clamp(0.0, 1.0);
                    let px_x = left + frac_x * w;
                    let px_y = top + (1.0 - val) * (h - 6.0) + 3.0;
                    pts.push((px_x, px_y));
                    idx += step;
                }
                if let Some(&last_val) = s.values.last() {
                    let px_y = top + (1.0 - last_val.clamp(0.0, 1.0)) * (h - 6.0) + 3.0;
                    pts.push((left + w, px_y));
                }

                let mut fill_b = PathBuilder::fill();
                fill_b.move_to(point(px(pts[0].0), px(top + h)));
                for &(x, y) in &pts {
                    fill_b.line_to(point(px(x), px(y)));
                }
                fill_b.line_to(point(px(left + w), px(top + h)));
                fill_b.close();
                if let Ok(path) = fill_b.build() {
                    window.paint_path(path, hex_a(s.color_hex, 0.22));
                }

                let mut stroke_b = PathBuilder::stroke(px(1.25));
                stroke_b.move_to(point(px(pts[0].0), px(pts[0].1)));
                for &(x, y) in pts.iter().skip(1) {
                    stroke_b.line_to(point(px(x), px(y)));
                }
                if let Ok(path) = stroke_b.build() {
                    window.paint_path(path, hex_a(s.color_hex, 0.88));
                }
            }
        },
    )
    .size_full();

    let mut legend = div().flex().items_center().gap(px(6.0));
    for s in series {
        legend = legend.child(
            div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .child(
                    div()
                        .w(px(5.0))
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(hex(s.color_hex)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(hex(TEXT_MUTED))
                        .child(s.label.clone()),
                ),
        );
    }

    let plot_lane = div()
        .relative()
        .w(px(lane_w))
        .h(px(row_h))
        .bg(hex(BG_LANE_ALT))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, {
            let seek = on_seek.clone();
            move |ev: &MouseDownEvent, window, cx| {
                let x: f32 = ev.position.x.into();
                let local_x = (x - TRACK_HEADER_WIDTH).max(0.0);
                seek(x_to_frame(local_x, total_frames, lane_w), window, cx);
            }
        })
        .on_mouse_move({
            let seek = on_seek;
            move |ev: &MouseMoveEvent, window, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    let x: f32 = ev.position.x.into();
                    let local_x = (x - TRACK_HEADER_WIDTH).max(0.0);
                    seek(x_to_frame(local_x, total_frames, lane_w), window, cx);
                }
            }
        })
        .child(plot_canvas)
        .child(
            div()
                .absolute()
                .left(px(playhead_x))
                .top(px(0.0))
                .w(px(1.5))
                .h(px(row_h))
                .bg(hex_a(ACCENT_CORAL, 0.88)),
        );

    div()
        .flex()
        .flex_row()
        .h(px(row_h))
        .border_b_1()
        .border_color(hex(BORDER_SUBTLE))
        .child(
            div()
                .w(px(TRACK_HEADER_WIDTH))
                .flex_shrink_0()
                .px(px(12.0))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.0))
                .bg(hex(BG_BAR))
                .border_r_1()
                .border_color(hex(BORDER_SUBTLE))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(hex(TEXT_SECONDARY))
                        .child("Sound Mix"),
                )
                .child(legend),
        )
        .child(plot_lane)
}
