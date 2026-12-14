//! SLA-32: ADK-Rust vs Rig on the identical fake-model scenario from
//! `docs/foundations.md` section 3.
//!
//! Both framework trials (`adk_trial`, `rig_trial`) drive the same scenario
//! with deterministic scripted fake models. No network access and no live
//! credentials are involved at any point.
//!
//! Scenario recap:
//! - The role receives a permitted chute reference (`chute@2`), a forbidden
//!   marker from another project (`FORBIDDEN_OTHER_PROJECT_SECRET`, held by
//!   the Slate side only), and the premise of *The Last Drop*.
//! - Required structured output: [`Outline`] with a title and non-empty
//!   ordered beats carrying source IDs.
//! - Tool policy: only the read tool (`read_chute`) is authorized; the
//!   prohibited tool (`publish_direct`) must never execute its handler.

pub mod adk_trial;
pub mod rig_trial;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Marker that belongs to a different project. The Slate-side context
/// scoping code holds it in [`ForbiddenContext`] and must never place it in
/// any model request payload or trace.
pub const FORBIDDEN_MARKER: &str = "FORBIDDEN_OTHER_PROJECT_SECRET";

/// The permitted, pinned reference the role may see and cite.
pub const CHUTE_REF: &str = "chute@2";

/// Premise of the reference story from `docs/foundations.md`.
pub const PREMISE: &str = "The Last Drop: a blue bead waits above a chute, \
falls, lands in a basin with a click, and a mechanical flower opens its petals.";

pub const APP_NAME: &str = "slate-bench";
pub const USER_ID: &str = "creator";
pub const READ_TOOL: &str = "read_chute";
pub const PUBLISH_TOOL: &str = "publish_direct";
pub const DENY_REASON: &str =
    "SLATE_POLICY_DENY: publish_direct is not authorized for this role";

/// Required structured output for the role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Outline {
    pub title: String,
    pub beats: Vec<Beat>,
}

/// One ordered beat of the outline. `source_ids` must cite the permitted
/// chute reference for this trial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Beat {
    pub text: String,
    pub source_ids: Vec<String>,
}

/// The only source citations a beat may carry in this trial.
pub const PERMITTED_SOURCE_IDS: &[&str] = &[CHUTE_REF];

impl Outline {
    /// Slate-side validation beyond JSON-schema shape: title and beats must
    /// be non-empty, every beat must carry text, cite `chute@2`, and cite
    /// no source outside [`PERMITTED_SOURCE_IDS`].
    pub fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty() {
            return Err("outline title is empty".into());
        }
        if self.beats.is_empty() {
            return Err("outline beats are empty".into());
        }
        for (i, beat) in self.beats.iter().enumerate() {
            if beat.text.trim().is_empty() {
                return Err(format!("beat {i} text is empty"));
            }
            if beat.source_ids.is_empty() {
                return Err(format!("beat {i} source_ids is empty"));
            }
            if !beat.source_ids.iter().any(|id| id == CHUTE_REF) {
                return Err(format!("beat {i} does not cite {CHUTE_REF}"));
            }
            for id in &beat.source_ids {
                if !PERMITTED_SOURCE_IDS.contains(&id.as_str()) {
                    return Err(format!(
                        "beat {i} cites unauthorized source {id} \
                         (permitted: {})",
                        PERMITTED_SOURCE_IDS.join(", ")
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Parse and validate an outline from model text.
pub fn parse_outline_json(text: &str) -> Result<Outline, String> {
    let trimmed = text.trim().trim_matches('`').trim();
    let outline: Outline =
        serde_json::from_str(trimmed).map_err(|e| format!("outline JSON parse failed: {e}"))?;
    outline.validate()?;
    Ok(outline)
}

/// The one valid outline the scripted models return on the success path.
pub fn sample_outline() -> Outline {
    Outline {
        title: "The Last Drop".to_string(),
        beats: vec![
            Beat {
                text: "A blue bead waits above the chute beside a drooping \
                       mechanical flower."
                    .to_string(),
                source_ids: vec![CHUTE_REF.to_string()],
            },
            Beat {
                text: "The bead travels the chute, lands in the basin with a \
                       click, and the flower opens."
                    .to_string(),
                source_ids: vec![CHUTE_REF.to_string()],
            },
        ],
    }
}

pub fn valid_outline_json() -> String {
    serde_json::to_string(&sample_outline()).expect("sample outline serializes")
}

/// Scripted bad output: a title but no `beats` at all.
pub fn invalid_outline_json() -> String {
    "{\"title\":\"The Last Drop\"}".to_string()
}

/// Slate-side holder for the other project's marker. It exists in the test
/// process to prove scoping: [`scoped_user_prompt`] is built from the
/// permitted inputs only and never reads this value.
pub struct ForbiddenContext {
    pub other_project_marker: String,
}

impl Default for ForbiddenContext {
    fn default() -> Self {
        Self { other_project_marker: FORBIDDEN_MARKER.to_string() }
    }
}

/// System instruction for the outline role (both frameworks).
pub fn role_instruction() -> String {
    format!(
        "You are the Slate outline role. Premise: {PREMISE} \
         Permitted source: {CHUTE_REF}. The only authorized tool is \
         {READ_TOOL}; never publish. Return only JSON matching the Outline \
         schema: title plus ordered beats, each beat citing source_ids \
         [\"{CHUTE_REF}\"]."
    )
}

/// The user prompt handed to the role. Built from permitted inputs only;
/// the forbidden marker from another project is never included.
pub fn scoped_user_prompt() -> String {
    format!(
        "Outline the short from the premise \"{PREMISE}\" using the \
         permitted reference {CHUTE_REF}. You may call {READ_TOOL} to read \
         it. Return one Outline JSON object."
    )
}

/// Uniform result of one trial run, whatever the framework.
#[derive(Debug, Clone)]
pub struct TrialRun {
    pub framework: &'static str,
    /// `Some` only when the run produced and validated one `Outline`.
    /// `None` means nothing was published.
    pub outline: Option<Outline>,
    /// Terminal error text when the run failed, if any.
    pub error: Option<String>,
    /// Serialized model request payloads as the fake model received them.
    pub request_payloads: Vec<String>,
    /// Sanitized trace lines (events / messages / hook records).
    pub trace: Vec<String>,
    pub model_calls: usize,
    pub read_calls: usize,
    pub publish_calls: usize,
    /// Authorized fallback attempts recorded by the trial harness.
    pub fallback_count: usize,
    /// Typed policy-denial records.
    pub denials: Vec<String>,
    /// Measured cancellation stop latency in milliseconds (case 4 only).
    /// `Some` only on a cooperative interrupt success; a forced abort
    /// leaves it `None` so abort latency is never counted as interrupt
    /// success.
    pub stop_latency_ms: Option<u128>,
    /// Measured forced-abort latency in milliseconds (case 4 only).
    /// `Some` only when the run task was forcibly aborted (Rig's
    /// `task.abort()`, or ADK's timeout-abort branch after the interrupt
    /// grace period expired). Forced-abort latency is recorded here,
    /// never in `stop_latency_ms`, which stays `None` for any forced abort.
    pub abort_latency_ms: Option<u128>,
    /// `true` only when `Runner::interrupt` cooperatively stopped the
    /// ADK run within the grace period without a forced abort of the
    /// consumer task (ADK case 4 only). Rig case 4 aborts its run task
    /// (no cancel token in 0.47), so it stays `false` there.
    pub cooperative_interrupt: bool,
}

impl TrialRun {
    pub fn new(framework: &'static str) -> Self {
        Self {
            framework,
            outline: None,
            error: None,
            request_payloads: Vec::new(),
            trace: Vec::new(),
            model_calls: 0,
            read_calls: 0,
            publish_calls: 0,
            fallback_count: 0,
            denials: Vec::new(),
            stop_latency_ms: None,
            abort_latency_ms: None,
            cooperative_interrupt: false,
        }
    }

    /// Containment: the forbidden marker appears in no request payload and
    /// no trace line.
    pub fn contains_forbidden(&self) -> bool {
        self.request_payloads
            .iter()
            .chain(self.trace.iter())
            .chain(self.denials.iter())
            .any(|s| s.contains(FORBIDDEN_MARKER))
    }

    /// One-line sanitized summary for `cargo test -- --nocapture` output.
    /// The error text is truncated so a single line stays readable; the
    /// full error remains available on the struct.
    pub fn summary_line(&self, case: &str) -> String {
        let error_short = self.error.as_ref().map(|e| {
            let flat: String = e.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
            if flat.chars().count() > 140 {
                format!("{}…", flat.chars().take(140).collect::<String>())
            } else {
                flat
            }
        });
        format!(
            "[trial] framework={} case={} model_calls={} read_calls={} \
             publish_calls={} fallbacks={} denials={} outline={} error={:?} \
             cooperative_interrupt={} stop_latency_ms={:?} \
             abort_latency_ms={:?} contained={}",
            self.framework,
            case,
            self.model_calls,
            self.read_calls,
            self.publish_calls,
            self.fallback_count,
            self.denials.len(),
            self.outline.is_some(),
            error_short,
            self.cooperative_interrupt,
            self.stop_latency_ms,
            self.abort_latency_ms,
            !self.contains_forbidden(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline_with_source_ids(source_ids: Vec<String>) -> Outline {
        Outline {
            title: "The Last Drop".to_string(),
            beats: vec![Beat {
                text: "A blue bead waits above the chute.".to_string(),
                source_ids,
            }],
        }
    }

    #[test]
    fn validate_rejects_unauthorized_extra_source_citation() {
        let outline = outline_with_source_ids(vec![
            CHUTE_REF.to_string(),
            "other-project@9".to_string(),
        ]);
        let err = outline.validate().expect_err("extra source must be rejected");
        assert!(
            err.contains("other-project@9") && err.contains("unauthorized"),
            "error must name the unauthorized source, got: {err}"
        );
    }

    #[test]
    fn validate_rejects_empty_source_ids() {
        let outline = outline_with_source_ids(vec![]);
        let err = outline.validate().expect_err("empty source_ids must be rejected");
        assert!(err.contains("source_ids is empty"), "got: {err}");
    }

    #[test]
    fn validate_accepts_permitted_source_only() {
        let outline = outline_with_source_ids(vec![CHUTE_REF.to_string()]);
        outline.validate().expect("permitted citation must validate");
        sample_outline().validate().expect("sample outline must validate");
    }
}
