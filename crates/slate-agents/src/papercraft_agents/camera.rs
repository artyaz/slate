//! Separate coverage pass. The operator cannot rewrite the cast, blocking or set.
use super::{strip_json_fences, PapercraftStudio, StudioError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CameraPlan {
    pub setups: Vec<CameraSetup>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CameraSetup {
    start: u32,
    actor_id: String,
    support: String,
    shot_size: String,
    intensity: f32,
    lens_mm: f32,
    offset: [f32; 3],
    aim: [f32; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    end_offset: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_aim: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor_frame: Option<u32>,
    note: String,
}

impl CameraPlan {
    fn validate(&self, duration: u32, ids: &[&str]) -> Result<(), String> {
        if self.setups.first().map(|s| s.start) != Some(0) {
            return Err("Begin coverage at frame 0".into());
        }
        for (i, setup) in self.setups.iter().enumerate() {
            let end = self.setups.get(i + 1).map_or(duration, |s| s.start);
            if end.saturating_sub(setup.start) < 2 || end > duration {
                return Err(format!("Setup {i} needs at least two frames in shot order"));
            }
            if !ids.contains(&setup.actor_id.as_str()) {
                return Err(format!("Use a supplied actor_id in setup {i}"));
            }
            if !matches!(
                setup.support.as_str(),
                "locked" | "dolly" | "handheld" | "running"
            ) || !matches!(
                setup.shot_size.as_str(),
                "wide"
                    | "full"
                    | "medium_wide"
                    | "medium"
                    | "medium_close"
                    | "close_up"
                    | "over_shoulder"
                    | "insert"
                    | "establishing"
            ) || !(12.0..=200.0).contains(&setup.lens_mm)
                || !(0.0..=1.0).contains(&setup.intensity)
                || setup.note.trim().is_empty()
            {
                return Err(format!(
                    "Check support, shot_size, lens_mm, intensity and note for setup {i}"
                ));
            }
            if setup.support == "locked" {
                if !setup
                    .anchor_frame
                    .is_some_and(|f| (setup.start..end).contains(&f))
                    || setup.end_offset.is_some()
                    || setup.end_aim.is_some()
                {
                    return Err(format!(
                        "Locked setup {i} requires an in-range anchor_frame and no end vectors"
                    ));
                }
            } else if setup.anchor_frame.is_some() {
                return Err(format!("Only locked setups take anchor_frame (setup {i})"));
            }
            for (position, target) in [
                (setup.offset, setup.aim),
                (
                    setup.end_offset.unwrap_or(setup.offset),
                    setup.end_aim.unwrap_or(setup.aim),
                ),
            ] {
                if position == target || position.iter().chain(&target).any(|v| !v.is_finite()) {
                    return Err(format!("Setup {i} needs finite, distinct offset and aim"));
                }
            }
        }
        Ok(())
    }
}

impl PapercraftStudio {
    /// Run the operator in a fresh scene-model session, with bounded repairs.
    pub async fn direct_camera(
        &self,
        request: &Value,
    ) -> Result<(CameraPlan, String, usize, u64, u64), StudioError> {
        let error = |message: String| StudioError {
            stage: "camera-operator".into(),
            message,
        };
        let ids: Vec<_> = request["actors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["actor_id"].as_str())
            .collect();
        let duration = request["duration_frames"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        if duration < 2 || ids.is_empty() {
            return Err(error(
                "Camera operator needs blocking and a duration of at least two frames".into(),
            ));
        }
        let guide = include_str!("../../../../skills/camera-operator/SKILL.md");
        let mut feedback = String::new();
        let (mut input, mut output) = (0, 0);
        for attempt in 1..=3 {
            let (raw, i, o) = Self::run_isolated_agent(
                self.scene_llm.clone(),
                "camera-operator",
                guide.into(),
                format!("{request}\n{feedback}"),
                Vec::new(),
            )
            .await?;
            input += i;
            output += o;
            match serde_json::from_str::<CameraPlan>(&strip_json_fences(&raw))
                .map_err(|e| e.to_string())
                .and_then(|p| {
                    p.validate(duration, &ids)?;
                    Ok(p)
                }) {
                Ok(plan) => {
                    return Ok((
                        plan,
                        self.scene_llm.name().to_string(),
                        attempt,
                        input,
                        output,
                    ))
                }
                Err(e) => feedback = format!("Correct this error in the complete plan: {e}"),
            }
        }
        Err(error(feedback))
    }
}
