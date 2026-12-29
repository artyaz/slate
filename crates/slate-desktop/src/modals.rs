//! Clean macOS modal sheets for Slate Studio:
//!   - New Film Project (asks what to make + Scene 1 prompt or auto-generate)
//!   - New Scene (asks what happens in Scene N or auto-continue with full cast continuity)
//!   - Models & Endpoints (Command Code · Muse Ember 1.1 preset + OpenAI/OpenRouter/Ollama/LM Studio)
//!   - Switch Project

#![forbid(unsafe_code)]

use crate::backend::PROVIDER_PRESETS;
use crate::studio_app::{ActiveModal, SlateStudio};
use crate::theme::{
    hex, hex_a, ACCENT_AMBER, ACCENT_COBALT, ACCENT_CORAL, ACCENT_EMERALD, BG_BAR, BG_CARD,
    BG_CARD_HOVER, BG_PANEL, BG_WINDOW, BORDER_STRONG, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY,
};
use gpui::{div, prelude::*, px, AnyElement, Context, MouseButton, SharedString};

impl SlateStudio {
    pub fn render_active_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card: AnyElement = match self.active_modal {
            ActiveModal::None => return None,
            ActiveModal::NewFilm => self.render_new_film_modal(cx).into_any_element(),
            ActiveModal::NewScene => self.render_new_scene_modal(cx).into_any_element(),
            ActiveModal::Models => self.render_models_modal(cx).into_any_element(),
            ActiveModal::Projects => self.render_projects_modal(cx).into_any_element(),
        };

        Some(
            div()
                .id("modal-backdrop")
                .absolute()
                .inset_0()
                .bg(hex_a(BG_WINDOW, 0.72))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.active_modal = ActiveModal::None;
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn render_new_film_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut aspect_row = div().flex().items_center().gap(px(6.0));
        for (val, label) in [("16:9", "16:9 Cinema"), ("9:16", "9:16 Vertical")] {
            let active = self.new_film_aspect == val;
            let val_s = val.to_string();
            aspect_row = aspect_row.child(
                div()
                    .id(SharedString::from(format!("nf-aspect-{val}")))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        hex_a(ACCENT_COBALT, 0.24)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if active {
                        hex_a(ACCENT_COBALT, 0.70)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .text_color(hex(TEXT_PRIMARY))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.new_film_aspect = val_s.clone();
                            cx.notify();
                        }),
                    )
                    .child(label),
            );
        }

        let mut dur_row = div().flex().items_center().gap(px(6.0));
        for secs in [4u32, 6, 8] {
            let active = self.new_film_duration_secs == secs;
            dur_row = dur_row.child(
                div()
                    .id(SharedString::from(format!("nf-dur-{secs}")))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        hex_a(ACCENT_COBALT, 0.24)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if active {
                        hex_a(ACCENT_COBALT, 0.70)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .text_color(hex(TEXT_PRIMARY))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.new_film_duration_secs = secs;
                            cx.notify();
                        }),
                    )
                    .child(format!("{secs}s")),
            );
        }

        modal_shell("New Film Project", 540.0, cx)
            .child(
                div()
                    .text_xs()
                    .text_color(hex(TEXT_SECONDARY))
                    .child("Describe the film you want to create. All agents (Director, Character, 3D Hair, Cloth Wardrobe, Terrain, Props, Camera, and Facial Acting) collaborate automatically in the background."),
            )
            .child(field_label("Film Title"))
            .child(self.new_film_title_input.clone())
            .child(field_label("What should we make? (Story, character & world)"))
            .child(self.new_film_premise_input.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(field_label("Format"))
                            .child(aspect_row),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(field_label("Scene 1 Length"))
                            .child(dur_row),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(4.0))
                    .child(field_label("Scene 1 Direction"))
                    .child(
                        div()
                            .id("nf-auto-toggle")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(if self.new_film_auto_scene {
                                hex_a(ACCENT_EMERALD, 0.20)
                            } else {
                                hex(BG_CARD)
                            })
                            .border_1()
                            .border_color(if self.new_film_auto_scene {
                                hex_a(ACCENT_EMERALD, 0.60)
                            } else {
                                hex(BORDER_SUBTLE)
                            })
                            .text_xs()
                            .text_color(hex(TEXT_PRIMARY))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.new_film_auto_scene = !this.new_film_auto_scene;
                                    cx.notify();
                                }),
                            )
                            .child(if self.new_film_auto_scene {
                                "✓ Auto-generate Scene 1 from story"
                            } else {
                                "Write custom Scene 1 prompt"
                            }),
                    ),
            )
            .when(!self.new_film_auto_scene, |el| {
                el.child(self.new_film_scene_input.clone())
            })
            .when(!self.ai_config.ready, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .bg(hex_a(ACCENT_AMBER, 0.14))
                        .border_1()
                        .border_color(hex_a(ACCENT_AMBER, 0.45))
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(TEXT_PRIMARY))
                                .child("Connect a model endpoint & API key before generating."),
                        )
                        .child(
                            div()
                                .id("nf-open-models")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(hex(BG_CARD))
                                .text_xs()
                                .text_color(hex(TEXT_PRIMARY))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_modal = ActiveModal::Models;
                                        cx.notify();
                                    }),
                                )
                                .child("Set Up Model →"),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .pt(px(8.0))
                    .child(cancel_button("nf-cancel", cx))
                    .child(
                        div()
                            .id("nf-submit")
                            .px(px(14.0))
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
                                    this.launch_new_film_pipeline(cx);
                                }),
                            )
                            .child("Create Film & Generate Scene 1"),
                    ),
            )
    }

    fn render_new_scene_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let next_num = self.timeline.scenes.len() + 1;
        let film_title = self
            .active_project()
            .map(|p| p.title.clone())
            .unwrap_or_else(|| "Current Film".to_string());

        let mut dur_row = div().flex().items_center().gap(px(6.0));
        for secs in [4u32, 6, 8] {
            let active = self.new_scene_duration_secs == secs;
            dur_row = dur_row.child(
                div()
                    .id(SharedString::from(format!("ns-dur-{secs}")))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        hex_a(ACCENT_COBALT, 0.24)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if active {
                        hex_a(ACCENT_COBALT, 0.70)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .text_xs()
                    .text_color(hex(TEXT_PRIMARY))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.new_scene_duration_secs = secs;
                            cx.notify();
                        }),
                    )
                    .child(format!("{secs}s")),
            );
        }

        modal_shell(&format!("Generate Scene {next_num} — {film_title}"), 500.0, cx)
            .child(
                div()
                    .text_xs()
                    .text_color(hex(TEXT_SECONDARY))
                    .child("Automatically continues from your previous scenes while keeping the lead character, 3D hair, cloth wardrobe, and visual style consistent."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(4.0))
                    .child(field_label(&format!("What happens in Scene {next_num}?")))
                    .child(
                        div()
                            .id("ns-auto-toggle")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(if self.new_scene_auto {
                                hex_a(ACCENT_EMERALD, 0.20)
                            } else {
                                hex(BG_CARD)
                            })
                            .border_1()
                            .border_color(if self.new_scene_auto {
                                hex_a(ACCENT_EMERALD, 0.60)
                            } else {
                                hex(BORDER_SUBTLE)
                            })
                            .text_xs()
                            .text_color(hex(TEXT_PRIMARY))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.new_scene_auto = !this.new_scene_auto;
                                    cx.notify();
                                }),
                            )
                            .child(if self.new_scene_auto {
                                "✓ Auto-generate next beat"
                            } else {
                                "Custom scene prompt"
                            }),
                    ),
            )
            .when(!self.new_scene_auto, |el| {
                el.child(self.new_scene_prompt_input.clone())
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .pt(px(4.0))
                    .child(field_label("Duration"))
                    .child(dur_row),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .pt(px(8.0))
                    .child(cancel_button("ns-cancel", cx))
                    .child(
                        div()
                            .id("ns-submit")
                            .px(px(14.0))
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
                                    this.launch_next_scene_pipeline(cx);
                                }),
                            )
                            .child(format!("Generate Scene {next_num}")),
                    ),
            )
    }

    fn render_models_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut presets = div().flex().flex_wrap().gap(px(6.0));
        for (idx, p) in PROVIDER_PRESETS.iter().enumerate() {
            let active = self.ai_endpoint_input.read(cx).text().trim() == p.endpoint;
            presets = presets.child(
                div()
                    .id(SharedString::from(format!("preset-{}", p.id)))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        hex_a(ACCENT_COBALT, 0.24)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if active {
                        hex_a(ACCENT_COBALT, 0.70)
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
                            this.apply_provider_preset(idx, cx);
                        }),
                    )
                    .child(p.label),
            );
        }

        let is_masked = self.ai_key_input.read(cx).is_masked();
        let rt = &self.runtime_status;
        let status_dot = |ok: bool, name: &'static str, detail: String| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .bg(hex(BG_CARD))
                .border_1()
                .border_color(if ok {
                    hex_a(ACCENT_EMERALD, 0.45)
                } else {
                    hex_a(ACCENT_AMBER, 0.45)
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(if ok {
                            hex(ACCENT_EMERALD)
                        } else {
                            hex(ACCENT_AMBER)
                        }))
                        .child(div().text_xs().text_color(hex(TEXT_PRIMARY)).child(name)),
                )
                .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(detail))
        };

        let sheet = modal_shell("Studio Settings", 560.0, cx)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hex(TEXT_PRIMARY))
                    .child("1. Creative Director API"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(hex(TEXT_SECONDARY))
                    .child("One API powers directing, acting, set design, and visual critique seamlessly under Rust."),
            )
            .child(presets)
            .child(field_label("Endpoint URL"))
            .child(self.ai_endpoint_input.clone())
            .child(
                div()
                    .flex()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(field_label("Model Slug"))
                            .child(self.ai_model_input.clone()),
                    )
                    .child(
                        div()
                            .w(px(100.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(field_label("Timeout (s)"))
                            .child(self.ai_timeout_input.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(field_label(if self.ai_config.has_api_key {
                        "API Key (stored)"
                    } else {
                        "API Key"
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("ai-mask-toggle")
                                    .text_xs()
                                    .text_color(hex(TEXT_SECONDARY))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(hex(TEXT_PRIMARY)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.ai_key_input.update(cx, |i, cx| {
                                                let m = i.is_masked();
                                                i.set_masked(!m, cx);
                                            });
                                        }),
                                    )
                                    .child(if is_masked { "Show" } else { "Hide" }),
                            )
                            .when(self.ai_config.has_api_key, |el| {
                                el.child(
                                    div()
                                        .id("ai-clear-key")
                                        .text_xs()
                                        .text_color(if self.clear_api_key_flag {
                                            hex(ACCENT_CORAL)
                                        } else {
                                            hex(TEXT_MUTED)
                                        })
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.clear_api_key_flag = !this.clear_api_key_flag;
                                                cx.notify();
                                            }),
                                        )
                                        .child(if self.clear_api_key_flag {
                                            "Will clear key on Save"
                                        } else {
                                            "Clear Key"
                                        }),
                                )
                            }),
                    ),
            )
            .child(self.ai_key_input.clone())
            .child(
                div()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(hex(BORDER_SUBTLE))
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hex(TEXT_PRIMARY))
                    .child("2. Voice & Dubbing (Gemini Multi-Account TTS)"),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(field_label("Endpoint"))
                            .child(self.gemini_endpoint_input.clone()),
                    )
                    .child(
                        div()
                            .w(px(190.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(field_label("TTS Model"))
                            .child(self.gemini_tts_model_input.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(field_label(if self.ai_config.has_gemini_keys {
                        "API Keys — auto-rotating pool (stored)"
                    } else {
                        "API Keys (comma-separated)"
                    }))
                    .when(self.ai_config.has_gemini_keys, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(hex(ACCENT_EMERALD))
                                        .child(format!("{} account(s)", self.ai_config.gemini_key_count)),
                                )
                                .child(
                                    div()
                                        .id("gemini-clear-keys")
                                        .text_xs()
                                        .text_color(if self.clear_gemini_keys_flag {
                                            hex(ACCENT_CORAL)
                                        } else {
                                            hex(TEXT_MUTED)
                                        })
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.clear_gemini_keys_flag =
                                                    !this.clear_gemini_keys_flag;
                                                cx.notify();
                                            }),
                                        )
                                        .child(if self.clear_gemini_keys_flag {
                                            "Will clear"
                                        } else {
                                            "Clear"
                                        }),
                                ),
                        )
                    }),
            )
            .child(self.gemini_keys_input.clone())
            .child(
                div()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(hex(BORDER_SUBTLE))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(hex(TEXT_PRIMARY))
                            .child("3. Local Animation Engine"),
                    )
                    .child(
                        div()
                            .id("rt-refresh")
                            .text_xs()
                            .text_color(hex(ACCENT_COBALT))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.refresh_runtime_status(cx);
                                }),
                            )
                            .child("Refresh"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(status_dot(
                        rt.blender_ok,
                        "Renderer (Blender)",
                        rt.blender_version
                            .clone()
                            .unwrap_or_else(|| "Not detected".to_string()),
                    ))
                    .child(status_dot(
                        rt.speech_swift_ok,
                        "Native Lip-Sync",
                        if rt.speech_swift_ok {
                            "Ready (Apple Silicon MLX)".to_string()
                        } else {
                            "Using fallback".to_string()
                        },
                    ))
                    .child(status_dot(
                        rt.hymotion_ok && rt.hymotion_weights_ok,
                        "Body Motion",
                        if rt.hymotion_ok && rt.hymotion_weights_ok {
                            "Ready".to_string()
                        } else if rt.hymotion_ok {
                            "Runtime ready · downloading weights".to_string()
                        } else {
                            "Using fallback".to_string()
                        },
                    )),
            );

        sheet.child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .pt(px(8.0))
                .child(cancel_button("ai-cancel", cx))
                .child(
                    div()
                        .id("ai-save-btn")
                        .px(px(14.0))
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
                                this.save_ai_settings(cx);
                            }),
                        )
                        .child("Save & Apply"),
                ),
        )
    }

    fn render_projects_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active_id = self
            .active_project()
            .map(|p| p.id.as_str())
            .unwrap_or_default();

        let mut list = div()
            .id("projects-modal-list")
            .flex()
            .flex_col()
            .gap(px(5.0))
            .max_h(px(300.0))
            .overflow_y_scroll();

        for proj in &self.projects {
            let is_active = proj.id == active_id;
            let scene_count: usize = proj
                .movies
                .first()
                .map(|m| m.acts.iter().map(|a| a.scenes.len()).sum())
                .unwrap_or(0);
            let pid = proj.id.clone();

            list = list.child(
                div()
                    .id(SharedString::from(format!("proj-item-{}", proj.id)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(7.0))
                    .bg(if is_active {
                        hex_a(ACCENT_COBALT, 0.20)
                    } else {
                        hex(BG_CARD)
                    })
                    .border_1()
                    .border_color(if is_active {
                        hex_a(ACCENT_COBALT, 0.65)
                    } else {
                        hex(BORDER_SUBTLE)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(hex(BG_CARD_HOVER)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.select_project(pid.clone(), cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(hex(TEXT_PRIMARY))
                                    .child(proj.title.clone()),
                            )
                            .child(div().text_xs().text_color(hex(TEXT_MUTED)).child(format!(
                                "{scene_count} scene(s) · {} cast · {}",
                                proj.characters.len(),
                                proj.aspect_ratio
                            ))),
                    )
                    .when(is_active, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex(ACCENT_COBALT))
                                .child("Active"),
                        )
                    }),
            );
        }

        modal_shell("Film Projects", 440.0, cx).child(list).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(8.0))
                .child(cancel_button("proj-close", cx))
                .child(
                    div()
                        .id("proj-new-film")
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(hex(ACCENT_COBALT))
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_PRIMARY))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.active_modal = ActiveModal::NewFilm;
                                cx.notify();
                            }),
                        )
                        .child("+ New Film Project"),
                ),
        )
    }
}

fn modal_shell(title: &str, width: f32, cx: &mut Context<SlateStudio>) -> gpui::Div {
    div()
        .w(px(width))
        .p(px(20.0))
        .rounded(px(12.0))
        .bg(hex(BG_PANEL))
        .border_1()
        .border_color(hex(BORDER_STRONG))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pb(px(4.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex(TEXT_PRIMARY))
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .id("modal-close-x")
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .text_xs()
                        .text_color(hex(TEXT_MUTED))
                        .cursor_pointer()
                        .hover(|s| s.bg(hex(BG_BAR)).text_color(hex(TEXT_PRIMARY)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.active_modal = ActiveModal::None;
                                cx.notify();
                            }),
                        )
                        .child("×"),
                ),
        )
}

fn field_label(label: &str) -> impl IntoElement {
    div()
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(hex(TEXT_SECONDARY))
        .child(label.to_string())
}

fn cancel_button(id: &'static str, cx: &mut Context<SlateStudio>) -> impl IntoElement {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(6.0))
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
                this.active_modal = ActiveModal::None;
                cx.notify();
            }),
        )
        .child("Cancel")
}
