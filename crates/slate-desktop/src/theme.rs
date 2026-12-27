//! Original macOS-native studio theme for Slate Studio (GPUI / Metal).
//!
//! Crafted specifically for film playback, frame-accurate timeline scrubbing,
//! multi-track tiles, stacked audio/performance graphs, and timestamped review.

#![forbid(unsafe_code)]

use gpui::{rgba, Hsla};
use slate_app::web_studio::ReviewCommentCategory;

#[inline]
pub fn hex(rgb_hex: u32) -> Hsla {
    rgba((rgb_hex << 8) | 0xFF).into()
}

#[inline]
pub fn hex_a(rgb_hex: u32, alpha: f32) -> Hsla {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    rgba((rgb_hex << 8) | a).into()
}

// Core obsidian studio surfaces (dark neutral so 3D renders and track colors read cleanly).
pub const BG_WINDOW: u32 = 0x0C0E12;
pub const BG_BAR: u32 = 0x11141B;
pub const BG_PANEL: u32 = 0x141821;
pub const BG_CARD: u32 = 0x1A1F2B;
pub const BG_CARD_HOVER: u32 = 0x222838;
pub const BG_INPUT: u32 = 0x0F1219;
pub const BG_STAGE: u32 = 0x080A0D;
pub const BG_LANE_ALT: u32 = 0x12161E;

// Hairline borders.
pub const BORDER_SUBTLE: u32 = 0x222836;
pub const BORDER_STRONG: u32 = 0x313A4D;
pub const BORDER_FOCUS: u32 = 0x5B9BFF;

// Typography hierarchy.
pub const TEXT_PRIMARY: u32 = 0xEEF2F8;
pub const TEXT_SECONDARY: u32 = 0x9BA6BC;
pub const TEXT_MUTED: u32 = 0x636E85;

// Semantic studio accents.
pub const ACCENT_COBALT: u32 = 0x4E8EF7; // Primary actions, Camera & Shot tiles
pub const ACCENT_SKY: u32 = 0x38BDF8; // Dialogue & Audio layers
pub const ACCENT_EMERALD: u32 = 0x34D399; // Actor blocking, Ready status
pub const ACCENT_VIOLET: u32 = 0xA78BFA; // Facial acting beats
pub const ACCENT_AMBER: u32 = 0xF5B942; // Props, Lighting, Warning
pub const ACCENT_CORAL: u32 = 0xF45B69; // Playhead, Review Comment Pins, Danger
pub const ACCENT_TEAL: u32 = 0x2DD4BF; // Metal GPU Telemetry

/// Semantic accent hex color for a review comment category.
pub fn category_hex(cat: ReviewCommentCategory) -> u32 {
    match cat {
        ReviewCommentCategory::General => ACCENT_CORAL,
        ReviewCommentCategory::Camera => ACCENT_COBALT,
        ReviewCommentCategory::Motion => ACCENT_EMERALD,
        ReviewCommentCategory::Acting => ACCENT_VIOLET,
        ReviewCommentCategory::Lighting => ACCENT_AMBER,
        ReviewCommentCategory::Audio => ACCENT_SKY,
    }
}

/// Format an integer frame index as `MM:SS.mmm` at `fps`.
pub fn format_timecode(frame: u32, fps: u32) -> String {
    let fps_f = f64::from(fps.max(1));
    let secs_total = f64::from(frame) / fps_f;
    let mins = (secs_total / 60.0).floor() as u32;
    let secs = secs_total - f64::from(mins) * 60.0;
    format!("{mins:02}:{secs:06.3}")
}

/// Short compact timestamp for comment pills, e.g. `00:02.83 · f68`.
pub fn format_comment_timestamp(frame: u32, end_frame: Option<u32>, fps: u32) -> String {
    let fps_f = f64::from(fps.max(1));
    let s = f64::from(frame) / fps_f;
    let mins = (s / 60.0).floor() as u32;
    let rem = s - f64::from(mins) * 60.0;
    match end_frame.filter(|&e| e > frame) {
        Some(ef) => {
            let es = f64::from(ef) / fps_f;
            let emins = (es / 60.0).floor() as u32;
            let erem = es - f64::from(emins) * 60.0;
            format!("{mins:02}:{rem:05.2}–{emins:02}:{erem:05.2} · f{frame}–{ef}")
        }
        None => format!("{mins:02}:{rem:05.2} · f{frame}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_timecodes_and_comment_stamps() {
        assert_eq!(format_timecode(0, 24), "00:00.000");
        assert_eq!(format_timecode(24, 24), "00:01.000");
        assert_eq!(format_timecode(1440, 24), "01:00.000");
        assert_eq!(format_comment_timestamp(48, None, 24), "00:02.00 · f48");
        assert_eq!(
            format_comment_timestamp(24, Some(48), 24),
            "00:01.00–00:02.00 · f24–48"
        );
    }
}
