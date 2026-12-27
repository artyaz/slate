//! Secondary studio workspaces inside Slate Studio (GPUI / Metal):
//! - Cast Studio (167-parameter Character Studio + AI Character Designer)
//! - Props & UV Workshop (Papercraft assets, UV islands, Paint Brief, AI Generator)
//! - AI Director & Skills (Choreography, Camera, Facial, Scene, Terrain + Skills)
//! - Models & Endpoints Settings (Provider presets, API key, all subagent overrides)

#![forbid(unsafe_code)]

use crate::backend::PROVIDER_PRESETS;
use crate::studio_app::{SlateStudio, WorkspaceTab};
use crate::text_input::TextInput;
use crate::theme::{
    hex, hex_a, ACCENT_AMBER, ACCENT_COBALT, ACCENT_CORAL, ACCENT_EMERALD, ACCENT_SKY, ACCENT_TEAL,
    ACCENT_VIOLET, BG_BAR, BG_CARD, BG_CARD_HOVER, BG_PANEL, BG_WINDOW, BORDER_STRONG,
    BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use gpui::{div, prelude::*, px, Context, Entity, MouseButton, SharedString};
use slate_media::{CharacterFieldKind, CHARACTER_FIELDS};

// ============================================================================
// 1. Cast Studio Workspace
// ============================================================================

pub fn render_cast_workspace(
    studio: &SlateStudio,
    cx: &mut Context<SlateStudio>,
) -> impl IntoElement {
    let Some(project) = studio.active_project() else {
        return div().p(px(20.0)).child("No active project.");
    };
    let proj_id = project.id.clone();
    let active_char = studio
        .selected_char_id
        .as_deref()
        .and_then(|cid| project.characters.iter().find(|c| c.id == cid))
        .or_else(|| project.characters.first())
        .cloned();

    // Left column: Cast Roster
    let mut roster = div().flex().flex_col().gap(px(6.0));
    for c in &project.characters {
        let is_sel = active_char.as_ref().is_some_and(|a| a.id == c.id);
        let cid = c.id.clone();
        roster = roster.child(
            div()
                .id(SharedString::from(format!("cast-{}", c.id)))
                .p(px(9.0))
                .rounded(px(6.0))
                .bg(if is_sel {
                    hex_a(ACCENT_COBALT, 0.20)
                } else {
                    hex(BG_CARD)
                })
                .border_1()
                .border_color(if is_sel {
                    hex_a(ACCENT_COBALT, 0.72)
                } else {
                    hex(BORDER_SUBTLE)
                })
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.selected_char_id = Some(cid.clone());
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_PRIMARY))
                        .child(format!("{} · {}", c.spec.name, c.role)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(hex(TEXT_MUTED))
                        .child(c.silhouette_summary.clone()),
                ),
        );
    }

    let left_col = div()
        .id("cast-roster-scroll")
        .w(px(260.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .p(px(12.0))
        .bg(hex(BG_PANEL))
        .border_r_1()
        .border_color(hex(BORDER_SUBTLE))
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_SECONDARY))
                        .child(format!("CAST ({})", project.characters.len())),
                )
                .child(studio.small_btn(
                    "btn-rand-char",
                    "+ Randomize",
                    cx.listener({
                        let pid = proj_id.clone();
                        move |this, _, _, cx| {
                            let spec = this.backend.randomize_character_spec();
                            match this.backend.upsert_character(
                                &pid,
                                None,
                                "Cast Member".to_string(),
                                "Randomized in Slate Studio".to_string(),
                                spec,
                            ) {
                                Ok(rec) => {
                                    this.selected_char_id = Some(rec.id);
                                    this.refresh_from_backend();
                                    this.invalidate_render_cache();
                                    this.status_banner = Some((
                                        format!("Created randomized character '{}'", rec.spec.name),
                                        false,
                                    ));
                                }
                                Err(e) => this.status_banner = Some((e, true)),
                            }
                            cx.notify();
                        }
                    }),
                )),
        )
        .child(roster);

    // Middle column: 167-Parameter Grouped Editor
    let mut section_tabs = div().flex().items_center().gap(px(4.0));
    for sec in ["Body", "Face", "Hair", "Outfit"] {
        let active = studio.selected_char_section == sec;
        section_tabs = section_tabs.child(
            div()
                .id(SharedString::from(format!("char-sec-{sec}")))
                .px(px(9.0))
                .py(px(3.0))
                .rounded(px(5.0))
                .bg(if active {
                    hex_a(ACCENT_EMERALD, 0.22)
                } else {
                    hex(BG_CARD)
                })
                .border_1()
                .border_color(if active {
                    hex_a(ACCENT_EMERALD, 0.72)
                } else {
                    hex(BORDER_SUBTLE)
                })
                .text_xs()
                .text_color(if active {
                    hex(TEXT_PRIMARY)
                } else {
                    hex(TEXT_SECONDARY)
                })
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.selected_char_section = sec;
                        cx.notify();
                    }),
                )
                .child(sec),
        );
    }

    let mut params_list = div()
        .id("char-params-scroll")
        .flex()
        .flex_col()
        .gap(px(6.0))
        .flex_1()
        .overflow_y_scroll();

    if let Some(ch) = active_char.clone() {
        for field in CHARACTER_FIELDS
            .iter()
            .filter(|f| f.section.eq_ignore_ascii_case(studio.selected_char_section))
            .take(28)
        {
            match field.kind {
                CharacterFieldKind::Range => {
                    let cur_val = ch
                        .spec
                        .settings
                        .get(field.key)
                        .and_then(|v| v.as_f64())
                        .unwrap_or(field.default_num);
                    let pid_dec = proj_id.clone();
                    let pid_inc = proj_id.clone();
                    let ch_dec = ch.clone();
                    let ch_inc = ch.clone();
                    let key = field.key;
                    params_list = params_list.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(hex(TEXT_PRIMARY))
                                            .child(field.label),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(hex(TEXT_MUTED))
                                            .child(field.group),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("dec-{key}")))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(hex(BG_BAR))
                                            .text_xs()
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    let mut spec = ch_dec.spec.clone();
                                                    spec.settings.insert(
                                                        key.to_string(),
                                                        serde_json::json!(
                                                            (cur_val - 8.0).clamp(0.0, 100.0)
                                                        ),
                                                    );
                                                    let _ = this.backend.upsert_character(
                                                        &pid_dec,
                                                        Some(&ch_dec.id),
                                                        ch_dec.role.clone(),
                                                        ch_dec.bio.clone(),
                                                        spec,
                                                    );
                                                    this.refresh_from_backend();
                                                    this.invalidate_render_cache();
                                                    cx.notify();
                                                }),
                                            )
                                            .child("−"),
                                    )
                                    .child(
                                        div()
                                            .w(px(36.0))
                                            .text_xs()
                                            .text_color(hex(TEXT_PRIMARY))
                                            .child(format!("{cur_val:.0}")),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("inc-{key}")))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(hex(BG_BAR))
                                            .text_xs()
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    let mut spec = ch_inc.spec.clone();
                                                    spec.settings.insert(
                                                        key.to_string(),
                                                        serde_json::json!(
                                                            (cur_val + 8.0).clamp(0.0, 100.0)
                                                        ),
                                                    );
                                                    let _ = this.backend.upsert_character(
                                                        &pid_inc,
                                                        Some(&ch_inc.id),
                                                        ch_inc.role.clone(),
                                                        ch_inc.bio.clone(),
                                                        spec,
                                                    );
                                                    this.refresh_from_backend();
                                                    this.invalidate_render_cache();
                                                    cx.notify();
                                                }),
                                            )
                                            .child("+"),
                                    ),
                            ),
                    );
                }
                CharacterFieldKind::Color(palette) => {
                    let cur_hex = ch
                        .spec
                        .settings
                        .get(field.key)
                        .and_then(|v| v.as_str())
                        .unwrap_or(field.default_str);
                    let mut swatches = div().flex().items_center().gap(px(5.0));
                    for &sw in palette {
                        let parsed =
                            u32::from_str_radix(sw.trim_start_matches('#'), 16).unwrap_or(0x888888);
                        let active = sw.eq_ignore_ascii_case(cur_hex);
                        let pid_sw = proj_id.clone();
                        let ch_sw = ch.clone();
                        let key = field.key;
                        swatches = swatches.child(
                            div()
                                .id(SharedString::from(format!("sw-{key}-{sw}")))
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(9.0))
                                .bg(hex(parsed))
                                .border(px(2.0))
                                .border_color(if active {
                                    hex(TEXT_PRIMARY)
                                } else {
                                    hex(BG_BAR)
                                })
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        let mut spec = ch_sw.spec.clone();
                                        spec.settings
                                            .insert(key.to_string(), serde_json::json!(sw));
                                        let _ = this.backend.upsert_character(
                                            &pid_sw,
                                            Some(&ch_sw.id),
                                            ch_sw.role.clone(),
                                            ch_sw.bio.clone(),
                                            spec,
                                        );
                                        this.refresh_from_backend();
                                        this.invalidate_render_cache();
                                        cx.notify();
                                    }),
                                ),
                        );
                    }
                    params_list = params_list.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(6.0))
                            .bg(hex(BG_CARD))
                            .border_1()
                            .border_color(hex(BORDER_SUBTLE))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hex(TEXT_PRIMARY))
                                    .child(field.label),
                            )
                            .child(swatches),
                    );
                }
                CharacterFieldKind::Text => {}
            }
        }
    }

    let middle_col = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(10.0))
        .p(px(14.0))
        .bg(hex(BG_WINDOW))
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
                        .child(
                            active_char
                                .as_ref()
                                .map(|c| {
                                    format!(
                                        "{} — {} ({} params)",
                                        c.spec.name,
                                        c.role,
                                        CHARACTER_FIELDS.len()
                                    )
                                })
                                .unwrap_or_else(|| "Select a character".to_string()),
                        ),
                )
                .child(section_tabs),
        )
        .child(params_list);

    // Right column: AI Character Designer
    let right_col = div()
        .w(px(320.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .p(px(14.0))
        .bg(hex(BG_PANEL))
        .border_l_1()
        .border_color(hex(BORDER_SUBTLE))
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(hex(ACCENT_VIOLET))
                .child("AI CHARACTER DESIGNER (slate.character-designer)"),
        )
        .child(
            div()
                .text_xs()
                .text_color(hex(TEXT_SECONDARY))
                .child("Generates a complete 167-parameter Papercraft Character Studio spec using your configured AI model."),
        )
        .child(studio.cast_prompt_input.clone())
        .child(primary_action_btn(
            "btn-ai-char-design",
            "Generate Character with AI",
            ACCENT_VIOLET,
            cx.listener({
                let pid = proj_id.clone();
                move |this, _, _, cx| {
                    let prompt = this.cast_prompt_input.read(cx).text().trim().to_string();
                    if prompt.is_empty() {
                        this.status_banner = Some(("Enter a character brief first.".to_string(), true));
                        cx.notify();
                        return;
                    }
                    let backend = this.backend.clone();
                    let runtime = backend.runtime.clone();
                    let pid = pid.clone();
                    this.busy_label = Some("Running AI Character Designer…".to_string());
                    cx.notify();
                    let (tx, rx) = std::sync::mpsc::channel();
                    runtime.spawn(async move {
                        let _ = tx.send(backend.run_ai_character_design(pid, prompt).await);
                    });
                    cx.spawn(async move |entity, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move { rx.recv().unwrap_or_else(|_| Err("cancelled".into())) })
                            .await;
                        let _ = entity.update(cx, |studio, cx| {
                            studio.busy_label = None;
                            match res {
                                Ok((rec, msg)) => {
                                    studio.selected_char_id = Some(rec.id);
                                    studio.refresh_from_backend();
                                    studio.invalidate_render_cache();
                                    studio.status_banner = Some((msg, false));
                                }
                                Err(e) => studio.status_banner = Some((e, true)),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }),
        ));

    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .child(left_col)
        .child(middle_col)
        .child(right_col)
}

// ============================================================================
// 2. Props & UV Workshop Workspace
// ============================================================================

pub fn render_workshop_workspace(
    studio: &SlateStudio,
    cx: &mut Context<SlateStudio>,
) -> impl IntoElement {
    let Some(project) = studio.active_project() else {
        return div().p(px(20.0)).child("No active project.");
    };
    let proj_id = project.id.clone();
    let active_obj = studio
        .selected_obj_id
        .as_deref()
        .and_then(|oid| project.objects.iter().find(|o| o.id == oid))
        .or_else(|| project.objects.first())
        .cloned();

    let mut obj_list = div().flex().flex_col().gap(px(6.0));
    for obj in &project.objects {
        let is_sel = active_obj.as_ref().is_some_and(|a| a.id == obj.id);
        let oid = obj.id.clone();
        obj_list = obj_list.child(
            div()
                .id(SharedString::from(format!("obj-{}", obj.id)))
                .p(px(9.0))
                .rounded(px(6.0))
                .bg(if is_sel {
                    hex_a(ACCENT_AMBER, 0.18)
                } else {
                    hex(BG_CARD)
                })
                .border_1()
                .border_color(if is_sel {
                    hex_a(ACCENT_AMBER, 0.72)
                } else {
                    hex(BORDER_SUBTLE)
                })
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.selected_obj_id = Some(oid.clone());
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_PRIMARY))
                        .child(obj.title.clone()),
                )
                .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(format!(
                    "{} · {} UV islands · {} clips",
                    obj.kind,
                    obj.uv_islands.len(),
                    obj.clip_names.len()
                ))),
        );
    }

    let detail = if let Some(obj) = active_obj {
        let brief = studio.backend.read_paint_brief(&proj_id, &obj.id);
        let oid_reset = obj.id.clone();
        let pid_reset = proj_id.clone();
        div()
            .id("workshop-detail-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(10.0))
            .p(px(14.0))
            .overflow_y_scroll()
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
                            .child(format!("{} ({})", obj.title, obj.kind)),
                    )
                    .child(studio.small_btn(
                        "btn-reset-tex",
                        "Reset Paper Proof Texture",
                        cx.listener(move |this, _, _, cx| {
                            match this.backend.reset_object_texture(&pid_reset, &oid_reset) {
                                Ok(()) => {
                                    this.refresh_from_backend();
                                    this.invalidate_render_cache();
                                    this.status_banner =
                                        Some(("Reset texture to clean paper proof.".into(), false));
                                }
                                Err(e) => this.status_banner = Some((e, true)),
                            }
                            cx.notify();
                        }),
                    )),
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
                            .text_color(hex(ACCENT_AMBER))
                            .child("UV ISLANDS & ANIMATION CLIPS"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_SECONDARY))
                            .child(format!("UV Islands: {}", obj.uv_islands.join(", "))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(TEXT_SECONDARY))
                            .child(format!(
                                "Clips: {}",
                                if obj.clip_names.is_empty() {
                                    "Static".to_string()
                                } else {
                                    obj.clip_names.join(", ")
                                }
                            )),
                    ),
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
                            .child("UV PAINT BRIEF"),
                    )
                    .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(brief)),
            )
    } else {
        div()
            .id("workshop-empty")
            .flex_1()
            .p(px(14.0))
            .text_xs()
            .text_color(hex(TEXT_MUTED))
            .child("Select a Papercraft prop or environment to inspect its UV islands and paint brief.")
    };

    let right_gen = div()
        .w(px(320.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .p(px(14.0))
        .bg(hex(BG_PANEL))
        .border_l_1()
        .border_color(hex(BORDER_SUBTLE))
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(hex(ACCENT_AMBER))
                .child("AI PAPERCRAFT GENERATOR (slate.papercraft-model)"),
        )
        .child(
            div()
                .flex()
                .gap(px(6.0))
                .child(kind_pill(studio, "prop", "Prop", cx))
                .child(kind_pill(studio, "environment", "Environment", cx)),
        )
        .child(studio.workshop_prompt_input.clone())
        .child(primary_action_btn(
            "btn-ai-gen-obj",
            "Generate 3D Asset & GLB",
            ACCENT_AMBER,
            cx.listener({
                let pid = proj_id.clone();
                let kind = studio.workshop_kind;
                move |this, _, _, cx| {
                    let prompt = this
                        .workshop_prompt_input
                        .read(cx)
                        .text()
                        .trim()
                        .to_string();
                    if prompt.is_empty() {
                        this.status_banner =
                            Some(("Enter an asset description first.".into(), true));
                        cx.notify();
                        return;
                    }
                    let backend = this.backend.clone();
                    let runtime = backend.runtime.clone();
                    let pid = pid.clone();
                    this.busy_label =
                        Some("Running Designer -> Builder -> Critic sub-agents…".into());
                    cx.notify();
                    let (tx, rx) = std::sync::mpsc::channel();
                    runtime.spawn(async move {
                        let _ = tx.send(backend.run_ai_object_generate(pid, kind, prompt).await);
                    });
                    cx.spawn(async move |entity, cx| {
                        let res =
                            cx.background_executor()
                                .spawn(async move {
                                    rx.recv().unwrap_or_else(|_| Err("cancelled".into()))
                                })
                                .await;
                        let _ = entity.update(cx, |studio, cx| {
                            studio.busy_label = None;
                            match res {
                                Ok((rec, msg)) => {
                                    studio.selected_obj_id = Some(rec.id);
                                    studio.refresh_from_backend();
                                    studio.invalidate_render_cache();
                                    studio.status_banner = Some((msg, false));
                                }
                                Err(e) => studio.status_banner = Some((e, true)),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }),
        ));

    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("workshop-roster-scroll")
                .w(px(260.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(12.0))
                .bg(hex(BG_PANEL))
                .border_r_1()
                .border_color(hex(BORDER_SUBTLE))
                .overflow_y_scroll()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_SECONDARY))
                        .child(format!("PROPS & SETS ({})", project.objects.len())),
                )
                .child(obj_list),
        )
        .child(detail)
        .child(right_gen)
}

fn kind_pill(
    studio: &SlateStudio,
    kind: &'static str,
    label: &'static str,
    cx: &mut Context<SlateStudio>,
) -> impl IntoElement {
    let active = studio.workshop_kind == kind;
    div()
        .id(SharedString::from(format!("wk-kind-{kind}")))
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(5.0))
        .bg(if active {
            hex_a(ACCENT_AMBER, 0.24)
        } else {
            hex(BG_CARD)
        })
        .border_1()
        .border_color(if active {
            hex(ACCENT_AMBER)
        } else {
            hex(BORDER_SUBTLE)
        })
        .text_xs()
        .text_color(if active {
            hex(TEXT_PRIMARY)
        } else {
            hex(TEXT_SECONDARY)
        })
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.workshop_kind = kind;
                cx.notify();
            }),
        )
        .child(label)
}

// ============================================================================
// 3. AI Director & Built-in Skills Workspace
// ============================================================================

pub fn render_ai_director_workspace(
    studio: &SlateStudio,
    cx: &mut Context<SlateStudio>,
) -> impl IntoElement {
    let proj_id = studio.selected_project_id.clone();
    let movie_id = studio.selected_movie_id.clone();
    let shot_id = studio
        .timeline
        .locate_frame(studio.current_frame)
        .map(|(s, _)| s.shot_id.clone())
        .unwrap_or_else(|| "shot-01".to_string());

    let mut skills_grid = div().flex().flex_col().gap(px(5.0));
    for sk in &studio.skills {
        skills_grid = skills_grid.child(
            div()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .bg(hex(BG_CARD))
                .border_1()
                .border_color(hex(BORDER_SUBTLE))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex(TEXT_PRIMARY))
                                .child(format!("{}  v{}", sk.id, sk.version)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_MUTED))
                                .child(sk.contract.clone()),
                        ),
                )
                .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(format!(
                    "{} ex · {} eval",
                    sk.examples_count, sk.evaluations_count
                ))),
        );
    }

    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("director-main-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(12.0))
                .p(px(16.0))
                .bg(hex(BG_WINDOW))
                .overflow_y_scroll()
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
                                .child(format!("AI Multi-Agent Director · Target Shot: {shot_id}")),
                        )
                        .child(studio.small_btn(
                            "btn-pull-comments",
                            "Import Open Timeline Comments into Brief",
                            cx.listener(|this, _, _, cx| {
                                this.load_open_comments_into_director(cx);
                            }),
                        )),
                )
                .child(studio.director_prompt_input.clone())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(primary_action_btn(
                            "btn-run-choreo",
                            "Direct Choreography & Blocking",
                            ACCENT_EMERALD,
                            cx.listener({
                                let (p, m, s) = (proj_id.clone(), movie_id.clone(), shot_id.clone());
                                move |this, _, _, cx| {
                                    let brief = this.director_prompt_input.read(cx).text().trim().to_string();
                                    let backend = this.backend.clone();
                                    let rt = backend.runtime.clone();
                                    let (p, m, s) = (p.clone(), m.clone(), s.clone());
                                    this.busy_label = Some("Running Choreography Agent…".into());
                                    cx.notify();
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    rt.spawn(async move {
                                        let _ = tx.send(
                                            backend.run_ai_choreography(p, m, s, brief).await.map(|(_, msg)| msg),
                                        );
                                    });
                                    finish_ai_task(rx, cx);
                                }
                            }),
                        ))
                        .child(primary_action_btn(
                            "btn-run-camera",
                            "Direct Camera Coverage",
                            ACCENT_COBALT,
                            cx.listener({
                                let (p, m, s) = (proj_id.clone(), movie_id.clone(), shot_id.clone());
                                move |this, _, _, cx| {
                                    let brief = this.director_prompt_input.read(cx).text().trim().to_string();
                                    let backend = this.backend.clone();
                                    let rt = backend.runtime.clone();
                                    let (p, m, s) = (p.clone(), m.clone(), s.clone());
                                    this.busy_label = Some("Running Camera Operator Agent…".into());
                                    cx.notify();
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    rt.spawn(async move {
                                        let _ = tx.send(backend.run_ai_camera_operator(p, m, s, brief).await);
                                    });
                                    finish_ai_task(rx, cx);
                                }
                            }),
                        ))
                        .child(primary_action_btn(
                            "btn-run-facial",
                            "Direct 52-ch Facial Acting",
                            ACCENT_VIOLET,
                            cx.listener({
                                let (p, m, s) = (proj_id.clone(), movie_id.clone(), shot_id.clone());
                                move |this, _, _, cx| {
                                    let brief = this.director_prompt_input.read(cx).text().trim().to_string();
                                    let backend = this.backend.clone();
                                    let rt = backend.runtime.clone();
                                    let (p, m, s) = (p.clone(), m.clone(), s.clone());
                                    this.busy_label = Some("Running Facial Acting Agent…".into());
                                    cx.notify();
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    rt.spawn(async move {
                                        let _ = tx.send(
                                            backend.run_ai_facial_acting(p, m, s, brief).await.map(|(_, msg)| msg),
                                        );
                                    });
                                    finish_ai_task(rx, cx);
                                }
                            }),
                        ))
                        .child(primary_action_btn(
                            "btn-run-terrain",
                            "Design Procedural Terrain",
                            ACCENT_TEAL,
                            cx.listener({
                                let (p, m) = (proj_id.clone(), movie_id.clone());
                                move |this, _, _, cx| {
                                    let brief = this.director_prompt_input.read(cx).text().trim().to_string();
                                    let backend = this.backend.clone();
                                    let rt = backend.runtime.clone();
                                    let (p, m) = (p.clone(), m.clone());
                                    this.busy_label = Some("Running Terrain Designer Agent…".into());
                                    cx.notify();
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    rt.spawn(async move {
                                        let _ = tx.send(backend.run_ai_terrain_design(p, m, brief).await);
                                    });
                                    finish_ai_task(rx, cx);
                                }
                            }),
                        ))
                        .child(primary_action_btn(
                            "btn-run-scene",
                            "Compose Scene Placements",
                            ACCENT_SKY,
                            cx.listener({
                                let p = proj_id.clone();
                                move |this, _, _, cx| {
                                    let brief = this.director_prompt_input.read(cx).text().trim().to_string();
                                    let backend = this.backend.clone();
                                    let rt = backend.runtime.clone();
                                    let p = p.clone();
                                    this.busy_label = Some("Running Scene Director Agent…".into());
                                    cx.notify();
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    rt.spawn(async move {
                                        let _ = tx.send(backend.run_ai_scene_compose(p, brief).await);
                                    });
                                    finish_ai_task(rx, cx);
                                }
                            }),
                        )),
                )
                .child(
                    div()
                        .p(px(12.0))
                        .rounded(px(7.0))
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
                                .child("ACTIVE MODEL ROUTING"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_PRIMARY))
                                .child(format!(
                                    "Endpoint: {}   ·   Default Model: {}",
                                    studio.ai_snapshot.endpoint, studio.ai_snapshot.model
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_MUTED))
                                .child("Configure provider credentials and per-subagent overrides in Models & Endpoints."),
                        ),
                ),
        )
        .child(
            div()
                .id("director-skills-scroll")
                .w(px(340.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(14.0))
                .bg(hex(BG_PANEL))
                .border_l_1()
                .border_color(hex(BORDER_SUBTLE))
                .overflow_y_scroll()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_SECONDARY))
                        .child(format!("VERSIONED CREATIVE SKILLS ({})", studio.skills.len())),
                )
                .child(skills_grid),
        )
}

fn finish_ai_task(
    rx: std::sync::mpsc::Receiver<Result<String, String>>,
    cx: &mut Context<SlateStudio>,
) {
    cx.spawn(async move |entity, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { rx.recv().unwrap_or_else(|_| Err("task cancelled".into())) })
            .await;
        let _ = entity.update(cx, |studio, cx| {
            studio.busy_label = None;
            match res {
                Ok(msg) => {
                    studio.refresh_from_backend();
                    studio.invalidate_render_cache();
                    studio.status_banner = Some((msg, false));
                }
                Err(e) => studio.status_banner = Some((e, true)),
            }
            cx.notify();
        });
    })
    .detach();
}

// ============================================================================
// 4. Models, Endpoints & Project Setup Workspace
// ============================================================================

pub fn render_settings_workspace(
    studio: &SlateStudio,
    cx: &mut Context<SlateStudio>,
) -> impl IntoElement {
    let mut presets_row = div().flex().flex_wrap().gap(px(6.0));
    for preset in PROVIDER_PRESETS {
        let is_cur = studio
            .ai_snapshot
            .endpoint
            .eq_ignore_ascii_case(preset.endpoint);
        presets_row = presets_row.child(
            div()
                .id(SharedString::from(format!("preset-{}", preset.id)))
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .bg(if is_cur {
                    hex_a(ACCENT_COBALT, 0.24)
                } else {
                    hex(BG_CARD)
                })
                .border_1()
                .border_color(if is_cur {
                    hex(ACCENT_COBALT)
                } else {
                    hex(BORDER_SUBTLE)
                })
                .text_xs()
                .text_color(hex(TEXT_PRIMARY))
                .cursor_pointer()
                .hover(|s| s.bg(hex(BG_CARD_HOVER)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.endpoint_input
                            .update(cx, |i, cx| i.set_text(preset.endpoint, cx));
                        this.model_input
                            .update(cx, |i, cx| i.set_text(preset.default_model, cx));
                        this.image_model_input
                            .update(cx, |i, cx| i.set_text(preset.image_model, cx));
                        this.status_banner = Some((
                            format!(
                                "Applied {} preset — click Save & Apply below.",
                                preset.label
                            ),
                            false,
                        ));
                        cx.notify();
                    }),
                )
                .child(preset.label),
        );
    }

    let masked = studio.api_key_input.read(cx).is_masked();

    div()
        .id("settings-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap(px(16.0))
        .p(px(18.0))
        .bg(hex(BG_WINDOW))
        .overflow_y_scroll()
        // Section 1: Provider Presets & Core Model Endpoint
        .child(
            div()
                .p(px(14.0))
                .rounded(px(8.0))
                .bg(hex(BG_PANEL))
                .border_1()
                .border_color(hex(BORDER_SUBTLE))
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
                                .child("AI Provider, Model & Endpoint Setup"),
                        )
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(hex_a(
                                    if studio.ai_snapshot.ready {
                                        ACCENT_EMERALD
                                    } else {
                                        ACCENT_AMBER
                                    },
                                    0.18,
                                ))
                                .text_xs()
                                .text_color(if studio.ai_snapshot.ready {
                                    hex(ACCENT_EMERALD)
                                } else {
                                    hex(ACCENT_AMBER)
                                })
                                .child(if studio.ai_snapshot.ready {
                                    format!("● Connected ({})", studio.ai_snapshot.run_mode)
                                } else {
                                    "○ Offline — Add API Key or Select Local Ollama".to_string()
                                }),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(hex(TEXT_MUTED))
                        .child("Quick Presets (works with OpenAI, OpenRouter, Command Code, Ollama, LM Studio, vLLM):"),
                )
                .child(presets_row)
                .child(labeled_field("OpenAI-Compatible Endpoint URL", &studio.endpoint_input))
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .child(div().flex_1().child(labeled_field("Primary Model ID", &studio.model_input)))
                        .child(div().flex_1().child(labeled_field("Image Generation Model", &studio.image_model_input)))
                        .child(div().w(px(120.0)).child(labeled_field("Timeout (sec)", &studio.timeout_input))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(hex(TEXT_SECONDARY))
                                        .child(if studio.ai_snapshot.has_api_key {
                                            "API Key (stored locally with 0600 permissions — key is configured)"
                                        } else {
                                            "API Key (required for remote HTTPS endpoints; optional for localhost)"
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(studio.small_btn(
                                            "btn-toggle-mask",
                                            if masked { "Show" } else { "Hide" },
                                            cx.listener(|this, _, _, cx| {
                                                this.api_key_input.update(cx, |inp, cx| {
                                                    let next = !inp.is_masked();
                                                    inp.set_masked(next, cx);
                                                });
                                            }),
                                        ))
                                        .child(studio.small_btn(
                                            "btn-clear-key",
                                            "Clear Saved Key",
                                            cx.listener(|this, _, _, cx| {
                                                this.apply_ai_config_from_inputs(true, cx);
                                            }),
                                        )),
                                ),
                        )
                        .child(studio.api_key_input.clone()),
                ),
        )
        // Section 2: Per-Subagent Model Overrides
        .child(
            div()
                .p(px(14.0))
                .rounded(px(8.0))
                .bg(hex(BG_PANEL))
                .border_1()
                .border_color(hex(BORDER_SUBTLE))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_PRIMARY))
                        .child("Per-Subagent Model Overrides (Optional)"),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .child(div().flex_1().child(labeled_field("Designer Sub-Agent", &studio.designer_model_input)))
                        .child(div().flex_1().child(labeled_field("Independent Critic", &studio.critic_model_input)))
                        .child(div().flex_1().child(labeled_field("Scene & Camera Director", &studio.scene_model_input))),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .child(div().flex_1().child(labeled_field("Character Designer", &studio.character_model_input)))
                        .child(div().flex_1().child(labeled_field("Facial Acting (52 ARKit)", &studio.facial_model_input)))
                        .child(div().flex_1().child(labeled_field("Choreography Director", &studio.choreography_model_input))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(primary_action_btn(
                            "btn-save-ai-cfg",
                            "Save & Apply Model Configuration",
                            ACCENT_COBALT,
                            cx.listener(|this, _, _, cx| {
                                this.apply_ai_config_from_inputs(false, cx);
                            }),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_MUTED))
                                .child("Persisted to studio/ai_config.json and immediately active for all agents and REST endpoints."),
                        ),
                ),
        )
        // Section 3: Create New Film Project + Embedded Backend Info
        .child(
            div()
                .flex()
                .gap(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .p(px(14.0))
                        .rounded(px(8.0))
                        .bg(hex(BG_PANEL))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex(TEXT_PRIMARY))
                                .child("CREATE NEW FILM PROJECT"),
                        )
                        .child(studio.new_project_input.clone())
                        .child(primary_action_btn(
                            "btn-create-project",
                            "Create Project",
                            ACCENT_EMERALD,
                            cx.listener(|this, _, _, cx| {
                                let title = this.new_project_input.read(cx).text().trim().to_string();
                                match this.backend.create_project(
                                    title,
                                    "Created in Slate Studio (macOS GPUI)".to_string(),
                                    "16:9".to_string(),
                                    24,
                                ) {
                                    Ok(proj) => {
                                        this.selected_project_id = proj.id.clone();
                                        this.selected_movie_id = proj
                                            .movies
                                            .first()
                                            .map(|m| m.id.clone())
                                            .unwrap_or_default();
                                        this.new_project_input.update(cx, |i, cx| i.clear(cx));
                                        this.refresh_from_backend();
                                        this.invalidate_render_cache();
                                        this.tab = WorkspaceTab::Review;
                                        this.status_banner = Some((
                                            format!("Created project '{}'", proj.title),
                                            false,
                                        ));
                                    }
                                    Err(e) => this.status_banner = Some((e, true)),
                                }
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .p(px(14.0))
                        .rounded(px(8.0))
                        .bg(hex(BG_PANEL))
                        .border_1()
                        .border_color(hex(BORDER_SUBTLE))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex(ACCENT_TEAL))
                                .child("EMBEDDED SLATE BACKEND & METAL RUNTIME"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_PRIMARY))
                                .child(format!("Renderer: {}", studio.renderer_summary)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_SECONDARY))
                                .child(format!(
                                    "Embedded Laravel Rust API: {}",
                                    studio.backend.embedded_url()
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_MUTED))
                                .child(format!(
                                    "Storage: {}",
                                    studio.backend.state.storage_dir.display()
                                )),
                        ),
                ),
        )
}

fn labeled_field(label: &'static str, input: &Entity<TextInput>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(div().text_xs().text_color(hex(TEXT_SECONDARY)).child(label))
        .child(input.clone())
}

fn primary_action_btn(
    id: &'static str,
    label: &'static str,
    accent: u32,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(hex_a(accent, 0.24))
        .border_1()
        .border_color(hex_a(accent, 0.78))
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(hex(TEXT_PRIMARY))
        .cursor_pointer()
        .hover(move |s| s.bg(hex_a(accent, 0.36)))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label)
}

#[allow(dead_code)]
fn _accent_ref() -> u32 {
    ACCENT_CORAL + BORDER_STRONG + BG_BAR
}
