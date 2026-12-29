//! Multimodal frame critique agent (e.g. DeepSeek-V4.1-Flash / vision LLM)
//! sending rendered Blender keyframe PNGs interleaved with frame metadata via
//! [`adk_core::Llm`] (`Part::InlineData` -> OpenAI `image_url` data URI).

#![forbid(unsafe_code)]

use crate::papercraft_agents::{strip_json_fences, StudioError};
use adk_core::{Content, Llm, LlmRequest, Part};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One rendered keyframe PNG submitted for visual critique.
#[derive(Clone, Debug)]
pub struct CritiqueKeyframe {
    pub frame: u32,
    pub png_bytes: Vec<u8>,
    pub beat_note: String,
}

/// Request handed to [`critique_rendered_keyframes`].
#[derive(Clone, Debug)]
pub struct VisionCritiqueRequest {
    pub shot_id: String,
    pub shot_brief: String,
    pub keyframes: Vec<CritiqueKeyframe>,
    /// Optional note describing the preview render tier (e.g. flat Workbench playblast).
    pub render_mode_note: Option<String>,
}

/// One concrete visual issue spotted on a rendered frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionFinding {
    pub frame: u32,
    pub category: String,
    pub severity: String,
    pub issue: String,
    pub suggested_fix: String,
}

/// Structured report returned by the multimodal critique agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionCritiqueReport {
    pub passed: bool,
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<VisionFinding>,
}

/// Inspect 1..6 rendered keyframe PNGs with a vision-capable [`Llm`] and
/// return a strict JSON [`VisionCritiqueReport`].
pub async fn critique_rendered_keyframes(
    llm: Arc<dyn Llm>,
    req: VisionCritiqueRequest,
) -> Result<VisionCritiqueReport, StudioError> {
    if req.keyframes.is_empty() {
        return Ok(VisionCritiqueReport {
            passed: true,
            summary: "No keyframes supplied for critique.".to_string(),
            findings: Vec::new(),
        });
    }

    let mut parts = Vec::new();
    let mode_clause = req
        .render_mode_note
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("\nRender mode: {s}"))
        .unwrap_or_default();
    parts.push(Part::Text {
        text: format!(
            "You are Slate's Visual Critique Director. Inspect the rendered keyframe PNG(s) for shot '{}' against this brief:\n{}{}\n\
             Check framing, face visibility, clipping, lighting contrast, prop contact, and acting readability.\n\
             Return ONLY one raw JSON object: {{\"passed\":bool,\"summary\":\"...\",\"findings\":[{{\"frame\":int,\"category\":\"camera|motion|acting|lighting|prop\",\"severity\":\"blocking|minor\",\"issue\":\"...\",\"suggested_fix\":\"...\"}}]}}.",
            req.shot_id, req.shot_brief, mode_clause
        ),
    });

    for kf in req.keyframes.iter().take(6) {
        parts.push(Part::Text {
            text: format!("Frame {} ({}):", kf.frame, kf.beat_note),
        });
        parts.push(Part::InlineData {
            mime_type: "image/png".to_string(),
            data: kf.png_bytes.clone(),
            uri: None,
            annotations: None,
        });
    }

    let llm_req = LlmRequest::new(
        llm.name().to_string(),
        vec![Content {
            role: "user".to_string(),
            parts,
        }],
    );

    let mut stream = llm
        .generate_content(llm_req, false)
        .await
        .map_err(|e| StudioError {
            stage: "vision-critic".to_string(),
            message: format!("critique call failed: {e}"),
        })?;

    let mut text = String::new();
    while let Some(chunk) = stream.next().await {
        let resp = chunk.map_err(|e| StudioError {
            stage: "vision-critic".to_string(),
            message: format!("critique stream error: {e}"),
        })?;
        if let Some(content) = resp.content {
            for part in content.parts {
                if let Part::Text { text: t } = part {
                    text.push_str(&t);
                }
            }
        }
    }

    let cleaned = strip_json_fences(&text);
    serde_json::from_str(&cleaned).map_err(|e| StudioError {
        stage: "vision-critic".to_string(),
        message: format!("invalid critique JSON: {e}"),
    })
}
