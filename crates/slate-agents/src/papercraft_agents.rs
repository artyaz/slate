//! Multi-agent Papercraft studio & sub-agent orchestration on ADK-Rust 3.0.0.
//!
//! Coordinates specialized sub-agents over any [`adk_core::Llm`] (live
//! [`crate::OpenAiCompatibleLlm`] or offline [`crate::RecordedLlm`]) to create:
//! - **Props**, **Characters**, and **Environments** as validated Papercraft
//!   JSON specifications (`papercraft-gen` format with hierarchy, UV palette,
//!   and keyframed/flex animations).
//! - **Multi-asset animated scenes** composing environments, props, characters,
//!   aspect-matched cameras, lighting, and shot-level motion tracks.
//!
//! Sub-agent flow (mirroring `skills/papercraft-model/references/model.md`):
//! 1. **Designer Sub-Agent** (`papercraft-designer`): compares two contrasting
//!    silhouettes/arrangements, selects proportions, pivots, support points,
//!    focal point, and strongest motion beat.
//! 2. **Builder Agent** (`papercraft-builder`): authors the complete raw
//!    Papercraft JSON spec, validated by Rust in a bounded repair loop
//!    (`max_repair_attempts`) so invalid geometry, broken hinges, or bad tracks
//!    are repaired automatically before delivery.
//! 3. **Independent Critic Sub-Agent** (`papercraft-critic`): runs in a fresh
//!    session with zero author carryover, inspects the built spec plus real
//!    3-view orthographic geometry measurements from Rust, and flags up to 3
//!    concrete failures. If blocking failures exist, triggers one bounded
//!    revision pass by the Builder and re-validates.
//! 4. **Scene Director Sub-Agent** (`papercraft-scene-director`): composes
//!    available Papercraft assets into a declarative animated scene with
//!    camera, lights, asset placements, clip bindings, and transform tracks.
//!
//! Also exposes ADK-Rust [`Tool`] adapters ([`DesignSubAgentTool`] and
//! [`CriticSubAgentTool`]) so any top-level coordinator agent can delegate to
//! these sub-agents via standard OpenAI tool calling.

mod camera;
pub use camera::{CameraPlan, CameraSetup};

use adk_agent::LlmAgentBuilder;
use adk_core::{
    AdkError, Agent, Content, ErrorCategory, ErrorComponent, Llm, Part, Tool, ToolContext,
    ToolEffect, UserId,
};
use adk_runner::Runner;
use adk_session::{CreateRequest, InMemorySessionService, SessionService};
use async_trait::async_trait;
use futures::StreamExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const STUDIO_APP: &str = "slate-papercraft-studio";
const STUDIO_USER: &str = "slate-studio-operator";
static STUDIO_SESSION_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default bounded repair limit for Builder JSON / Rust validation failures.
pub const DEFAULT_STUDIO_MAX_REPAIRS: usize = 2;
/// Hard ceiling on studio repair loops.
pub const MAX_STUDIO_REPAIRS_CAP: usize = 4;

/// Embedded concise Papercraft construction guide used by the Builder and
/// Critic agents so every generated spec follows exact coordinates, shapes,
/// pivot/anchor math, UV rules, art direction, and animation clip constraints.
pub const PAPERCRAFT_CONSTRUCTION_GUIDE: &str = r##"Construct one valid raw JSON object for Slate's Papercraft engine (no Markdown fences, no comments, numbers only).
Top-level fields (emit ONLY these supported keys):
- "title": string
- "style": string (e.g. "Folded colored craft paper")
- "design": {"kind": "human"|"creature"|"plant"|"object"|"environment", "silhouette": string, "pose": string, "focal": string, "headsTall"?: number}
- "palette": { "ISLAND_NAME": {"color": "#RRGGBB", "paint": "material description"} }
  Island names: 1-36 distinct names, 1-20 chars of uppercase A-Z, digits 0-9, underscores _.
- "parts": array (1-512 parts), exactly ONE root with "parent": null, acyclic tree, unique names (1-80 chars A-Z a-z 0-9 _ -):
  Each part (emit ONLY supported keys): {"name", "parent", "shape", "size": [x,y,z], "pivot": [x,y,z], "rotation": [x,y,z], "uv_island", "role", "paint", "anchor"?: 0..1, "profile"?: [[h,w,d,sx,sz],...], "rim_island"?: string, "rim_paint"?: string}
  Coordinates: Y-up, +Z front. Rotations are degrees in YXZ order (Ry*Rx*Rz).
  Anchor (0..1): 0 = base hinge (part extends 0..h), 0.5 = center, 1 = top hinge (extends -h..0).
  Supported lowercase shapes:
  - "oval", "capsule", "box": size [width, height, depth] (>0)
  - "loft": size [width, height, depth] (>0) + "profile" of 2-24 rows [heightFrac 0..1 ascending, widthMul>0, depthMul>0, xShift, zShift]
  - "cylinder", "soil", "stem", "head", "center": size [bottomRadius, height, topRadius] (>0)
  - "pot": size [bottomRadius, height, topRadius] (>0) + required "rim_island"
  - "card", "leaf", "petal": size [width, length, 0] (width>0, length>0)
  - "joint": invisible transform pivot — MUST OMIT uv_island (empty string) and rim_island.
- "clips": up to 8 custom clips (do NOT name them "Sway_Idle" or "Bloom_Open"):
  {"name": string, "duration": 0.05..120, "loop": bool, "tracks": [{"part": exactPartName, "path": "rotation"|"translation"|"scale"|"flex", "keys": [[time, x, y, z], ...]}]}
  Keys: 2-256 entries, strictly ascending times starting at 0.0 and ending at exact clip.duration.
  "rotation" & "translation" are offsets from rest; "scale" is positive factors ([1,1,1] rest); "flex" is [lift, drop, close] weights in 0..1 (only on oval/capsule/loft).
Creative craft & schema discipline:
- Build clear silhouette contrast and negative space across front, three-quarter, and side views; ground resting bases cleanly at y=0 and place hinges at true anatomical/mechanical pivots.
- Use deliberate value and hue contrast in "palette" so focal landmarks separate cleanly from secondary masses and scene lighting.
- Avoid stiff, mirror-symmetric poses when an organic or expressive line of action serves the brief; shape custom clips with anticipation -> peak action -> follow-through/settle rather than robotic back-and-forth ticks.
- NEVER invent unsupported fields (no "color" or "material" on parts, no "easing" or "interpolation" on tracks, no "camera" or "lights").
Return ONLY the raw JSON object."##;

/// Category of Papercraft asset being created.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Prop,
    Character,
    Environment,
}

impl AssetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prop => "prop",
            Self::Character => "character",
            Self::Environment => "environment",
        }
    }
}

/// Request to generate a Papercraft prop, character, or environment.
#[derive(Clone, Debug)]
pub struct AssetGenerationRequest {
    pub kind: AssetKind,
    pub prompt: String,
    pub style_notes: String,
    pub constraints: Vec<String>,
    pub required_clips: Vec<String>,
    pub enable_design_subagent: bool,
    pub enable_critic_subagent: bool,
    pub max_repair_attempts: usize,
}

impl AssetGenerationRequest {
    pub fn new(kind: AssetKind, prompt: impl Into<String>) -> Self {
        Self {
            kind,
            prompt: prompt.into(),
            style_notes:
                "Tactile folded & cut colored paper with clear silhouette readability and strong value contrast."
                    .to_string(),
            constraints: Vec::new(),
            required_clips: Vec::new(),
            enable_design_subagent: true,
            enable_critic_subagent: true,
            max_repair_attempts: DEFAULT_STUDIO_MAX_REPAIRS,
        }
    }
}

/// Structured output of the Designer Sub-Agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DesignStudy {
    pub chosen_direction: String,
    pub contrasting_alternatives: Vec<String>,
    pub proportions: String,
    pub support_and_pivots: String,
    pub focal_point: String,
    pub strongest_motion_beat: String,
    pub greatest_visual_risk: String,
    pub palette_plan: Vec<String>,
}

/// One concrete issue flagged by the Independent Critic Sub-Agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CriticFinding {
    pub severity: String,
    pub issue: String,
    pub suggested_fix: String,
    pub verification_test: String,
}

/// Structured output of the Independent Critic Sub-Agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CriticReport {
    pub observed_action: String,
    pub observed_focal_point: String,
    pub passed: bool,
    pub findings: Vec<CriticFinding>,
}

/// Complete result of one multi-agent Papercraft asset creation run.
#[derive(Clone, Debug)]
pub struct GeneratedAssetResult {
    pub spec_json: String,
    pub review_summary: String,
    pub design_study: Option<DesignStudy>,
    pub critic_report: Option<CriticReport>,
    pub build_attempts: usize,
    pub revised_after_critique: bool,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub models_used: Vec<String>,
}

/// Summary of an existing Papercraft asset handed to the Scene Director.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvailableAssetSummary {
    pub asset_id: String,
    pub kind: AssetKind,
    pub title: String,
    pub available_clips: Vec<String>,
    pub approximate_bounds: String,
}

/// Request for the Scene Director Sub-Agent to compose environments, props,
/// characters, camera, lights, and shot-level motion into one scene.
#[derive(Clone, Debug)]
pub struct SceneCompositionRequest {
    pub scene_id: String,
    pub prompt: String,
    pub fps: u32,
    pub frame_start: i64,
    pub frame_end: i64,
    pub width_px: u32,
    pub height_px: u32,
    pub available_assets: Vec<AvailableAssetSummary>,
    pub max_repair_attempts: usize,
}

/// Declarative scene layout produced by the Scene Director Sub-Agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SceneDirectorPlan {
    pub background_hex: String,
    pub camera_position: [f32; 3],
    pub camera_target: [f32; 3],
    pub camera_lens_mm: f32,
    pub lights: Vec<SceneDirectorLight>,
    pub placements: Vec<SceneDirectorPlacement>,
    #[serde(default)]
    pub tracks: Vec<SceneDirectorTrack>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SceneDirectorLight {
    pub light_id: String,
    pub kind: String,
    pub position: [f32; 3],
    pub color_hex: String,
    pub intensity: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SceneDirectorPlacement {
    pub asset_id: String,
    pub role: String,
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub scale: [f32; 3],
    #[serde(default)]
    pub active_clip: Option<String>,
    #[serde(default)]
    pub clip_start_frame: i64,
    #[serde(default = "default_one_f32")]
    pub clip_speed: f32,
    #[serde(default)]
    pub loop_clip: bool,
}

fn default_one_f32() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SceneDirectorTrack {
    pub asset_id: String,
    pub path: String,
    pub keyframes: Vec<SceneDirectorKeyframe>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SceneDirectorKeyframe {
    pub frame: i64,
    pub value: [f32; 3],
}

/// Result of composing a multi-asset Papercraft scene.
#[derive(Clone, Debug)]
pub struct GeneratedSceneResult {
    pub plan: SceneDirectorPlan,
    pub attempts: usize,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub model_used: String,
}

/// Error returned by [`PapercraftStudio`].
#[derive(Clone, Debug)]
pub struct StudioError {
    pub stage: String,
    pub message: String,
}

impl fmt::Display for StudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "papercraft studio failed at {}: {}",
            self.stage, self.message
        )
    }
}
impl std::error::Error for StudioError {}

/// Embedded concise guide for the in-app Character Designer Agent
/// (`slate.character-designer`) authoring `papercraft-character-v1` humans.
pub const CHARACTER_DESIGN_GUIDE: &str = r##"You are Slate's Human Character Designer Agent (skill: slate.character-designer).
Author a realistic stylized human character for Papercraft Character Studio (`papercraft-character-v1`).
Return ONLY one raw JSON object (no Markdown fences, no extra top-level keys) matching:
{
  "name": "Short name <= 24 chars",
  "silhouette_summary": "Distinct proportion, hair, garment, and accent landmarks readable at wide and close-up scales",
  "personality_notes": "Visual personality, age/temperament cues, and wardrobe storytelling",
  "palette_rationale": "Value and hue contrast across skin, hair, garment layers, shoes, cast peers, and expected scene lighting",
  "settings_patch": { ... }
}
In `settings_patch`, include ONLY the keys you want to set (missing keys inherit Milo defaults or base character).
Numeric sliders are numbers 0..100; colors are 7-char "#rrggbb" hex strings; "text" is <= 32 chars (prefer <= 10 for crisp chest legibility):
- Body: height, head, build, shoulders, legs, calf, arms (arm LENGTH — keep >= 58 for adult/athletic proportions so forearms clear the torso), hands, palm, thumb, grip, skin (#hex), blush, freckles, stance, toe, armAngle, tilt
- Face: width, jaw, chin, ears, earring, iris (#hex), eyeSize, eyeHeight, gap, lid, slant, irisSize, pupil, lash, brow, arch, browTilt, browY, nose, bridge, tip, wings, noseY, smile, mouth, mouthY, open, lip, frames, lens, square, frameColor (#hex)
- Hair: hair (#hex), length (0=bald, >=43 hides ears/earrings), volume, curl, waves, sweep, part, bangs, density, taper, rough, shine, seed, beard, stache
- Outfit: shirt (#hex), shirt2 (#hex), gradient, fit, hem, sleeve, collar, stripe, hood, zip (>0 clears text/emblem), pocket, text, ink (#hex), typeSize, printY, emblem, pattern, repeat, angle, dots, pants (#hex), baggy, shorts, cuff, skirt (>0 replaces trousers), flare
- Shoes: shoe (#hex), accent (#hex), sole (#hex), feet, high, soleHeight, toeBox, trim, laces, sock (#hex), sockH, sockBands
- Motion: speed, energy, bounce, swing, lean, nod, chance, look, blink, motionSeed
- Resting Acting (optional 0..100): stretch, squash, or any of the 52 ARKit channels — leave omitted/0 for neutral baseline sheets so downstream FacialPerformanceTrack animates cleanly.
Art direction, coupling & pitfall rules:
- Lock 3-4 unmistakable silhouette anchors from the brief (stature/head ratio, hair outline, garment shape, glasses/accents) and differentiate silhouette + palette clearly from any existing cast in `project_cast_context`.
- Curate a 3-color + neutral palette with deliberate value contrast: separate upper/lower garments from skin, hair, and the brief's scene lighting mood (e.g. avoid muddy low-contrast dark-on-dark outfits in dark/nocturnal moods; ensure high contrast between `ink` and `shirt`).
- Calibrated skin swatches: #ffdbbd, #f4bd91, #e79b6a, #cd8052, #a86240, #81452f, #573021, #392623 (or custom #rrggbb).
- Tune `Motion` sliders (`speed`, `energy`, `bounce`, `swing`, `lean`, `nod`, `look`, `blink`) to reflect resting temperament.
- Mandatory geometry & rig-calibration pitfalls:
  - Resting expression calibration: `smile` (`0..100`, default `50`) sculpts the resting mouth curve — values `< 45` bake a permanent sad frown into the base head; use `50..62` for neutral/warm expressive faces so downstream acting tracks read cleanly.
  - Head tilt: `tilt` (`0..100`, default `0`) permanently tilts the resting head sideways; keep `tilt <= 10` for normal scenes.
  - Facial hair: `beard` paints a dark jawline silhouette; set `beard: 0` unless the brief explicitly specifies facial hair.
  - Hair volume: keep `density >= 55` and `length >= 22` unless intentionally designing a buzzcut/spiky crop (very short `length < 18` with low density produces sparse spiky tufts).
  - Hair vs ears/earrings: `length >= 43` hides ears and earrings; keep `length <= 40` if ears/earrings are part of the design, or set `earring: 0` when `length >= 43`.
  - Zipper vs print: whenever `zip > 0`, ALWAYS set `text: ""` and `emblem: 0`.
  - Skirt vs pants: when `skirt > 0`, `cuff` has no effect and `shorts` is overridden.
  - Pocket vs print: when `pocket > 0`, avoid `printY` near `0` so lettering clears the pouch.
  - Active choreography clearance: avoid pairing extreme long hair (`length > 65`) with extreme `shoulders`/`armAngle` on physically active characters.
- STRICT SCHEMA: Every key in `settings_patch` MUST be an exact valid key listed above. NEVER invent unsupported keys (no `hairBase`, `curlType`, `braidStyle`, `fadeHeight`, `jacket`, `hat`, `glasses`, `age`, `eyebrows`, `eyeColor`, `wardrobe`)."##;

/// Embedded concise guide for the in-app Facial Acting Agent
/// (`slate.facial-acting`) directing 52 Apple ARKit blend shapes.
pub const FACIAL_ACTING_GUIDE: &str = r##"You are Slate's Facial Acting Director Agent (skill: slate.facial-acting).
Direct an expressive, motivated, timed facial performance on the 8,005-vertex portrait rig using ONLY the 52 Apple ARKit blend shapes.
Chirality: Left = performer's left (+X, viewer's right facing camera), Right = performer's right (-X, viewer's left facing camera).
Weights are floats in 0.0..=1.0; head_stretch is in -0.10..=0.14.
Valid 52 ARKit channels ONLY:
- Jaw/tongue: jawOpen, jawForward, jawLeft, jawRight, tongueOut
- Brows: browInnerUp, browOuterUpLeft, browOuterUpRight, browDownLeft, browDownRight
- Lids: eyeBlinkLeft, eyeBlinkRight, eyeSquintLeft, eyeSquintRight, eyeWideLeft, eyeWideRight
- Gaze: eyeLookUpLeft, eyeLookUpRight, eyeLookDownLeft, eyeLookDownRight, eyeLookInLeft, eyeLookInRight, eyeLookOutLeft, eyeLookOutRight
- Cheeks/nose: cheekPuff, cheekSquintLeft, cheekSquintRight, noseSneerLeft, noseSneerRight
- Smile/frown: mouthSmileLeft, mouthSmileRight, mouthFrownLeft, mouthFrownRight, mouthDimpleLeft, mouthDimpleRight, mouthStretchLeft, mouthStretchRight, mouthPressLeft, mouthPressRight
- Speech: mouthClose, mouthFunnel, mouthPucker, mouthLeft, mouthRight, mouthRollLower, mouthRollUpper, mouthShrugLower, mouthShrugUpper, mouthUpperUpLeft, mouthUpperUpRight, mouthLowerDownLeft, mouthLowerDownRight
Acting craft, rhythm & coupling rules:
- Reject flat, symmetric stock "mask" poses. Shape a specific multi-beat arc tailored to the brief: opening baseline -> anticipation / eye-dart saccade lead-in -> reaction peak -> breath or blink reset -> landing subtext/hold.
- Scale all timing to the shot's actual `fps` and `duration_frames` (`duration_frames / fps` seconds):
  - Eye-dart lead-ins: move gaze ~0.12-0.22s (`3-5` frames at 24 fps) BEFORE a head turn, surprise, or mouth peak using `"easing": "snap"`.
  - Conjugate gaze: look performer-left (+X) with `eyeLookOutLeft` + `eyeLookInRight`; look performer-right (-X) with `eyeLookInLeft` + `eyeLookOutRight`; pair `eyeLookUp*` or `eyeLookDown*` together so eyes stay aligned.
  - Purposeful blinks: place natural blinks (~0.16-0.25s open -> 0.96+ -> reopen) roughly every 2.5-4.5s at thought shifts, turns, or before a take.
  - Narrative rhythm: use `"ease_in_out"` for organic emotional swells, `"snap"` for saccades/blinks/hits, `"linear"` for continuous tracking/syllables, and `"hold"` for dramatic/comic stillness or a clean final landing beat at `duration_frames`.
- Use nuanced L/R asymmetry (0.08-0.25 offset on `mouthSmile*`, `browOuterUp*`, `cheekSquint*`, `mouthDimple*`). Pair genuine smiles (`mouthSmile* > 0.35`) with Duchenne `cheekSquint*` (0.25-0.55) and `eyeSquint*` (0.15-0.32). Use `head_stretch` (+0.03..+0.12 inhale/shock, -0.02..-0.08 blink anticipation/compression).
- Couple beats tightly to physical choreography, gaze targets, dialogue (`speech_cue` with brief viseme blends), and shot scale (finer micro-acting in close-ups, clearer brow/jaw read in wider shots).
- Hard validation & solver rules:
  - Closed-lip smiles/smirks: set `jawOpen: 0.0` and **omit `mouthClose`** (`mouthClose` only cancels an open jaw; setting it with a closed jaw is unneeded/zeroed by the solver). Build smirks with asymmetric `mouthSmileLeft`/`mouthSmileRight` (`0.45..0.65` vs `0.15..0.30`) + `cheekSquint*` + `mouthDimple*`.
  - Soft/warm eyes: use gentle `eyeSquint*` (`0.14..0.28`) and mild `eyeBlink*` (`0.12..0.22`) rather than wide-eyed `eyeWide`. For horizontal glances to the side, keep `eyeLookDown*` at `0.0` (use conjugate `eyeLookIn`/`eyeLookOut` only).
  - Crisp blink & living micro-acting timing: keep blinks brisk (`2-3` frames to close, `0-1` frame shut, `4-5` frames to reopen = `6-9` frames total at 24 fps, NEVER 15 frames!). Add gentle lateral/vertical eye tracking drifts when watching moving subjects, and animate subtle brow + cheek changes across holds so no beat ever freezes.
  - FORBIDDEN (validation error): `mouthClose > 0.70` with `tongueOut > 0.45`; `eyeBlinkLeft > 0.85` with `eyeWideLeft > 0.50` (same for `Right`).
  - Solver caps: keep `mouthPucker + mouthFunnel <= 1.15`, per-side `mouthSmile + mouthStretch + mouthDimple <= 1.28`; remember `mouthClose` scales by `jawOpen`, and `eyeBlink` attenuates `eyeSquint`/`eyeWide`/`eyeLook*` on that eye.
  - Strictly ascending integer `frame` in `0..=duration_frames`, starting at frame 0 and finishing cleanly at `duration_frames`. Omit zero-weight channels.
- STRICT SCHEMA: Emit ONLY the exact JSON fields below and exact 52 ARKit channel names (no unsupported keys like `blendshapes`, `head_yaw`, `blink`, `duration_sec`).
Return ONLY one raw JSON object matching FacialPerformanceTrack:
{
  "character_id": string,
  "shot_id": string,
  "fps": integer,
  "duration_frames": integer,
  "acting_arc": string,
  "beats": [
    {
      "frame": integer (strictly ascending within 0..=duration_frames),
      "label": string,
      "emotion": string,
      "expression": { "<ARKitChannel>": 0.0..1.0 },
      "head_stretch": -0.10..0.14,
      "gaze_note": string,
      "easing": "linear"|"ease_in_out"|"snap"|"hold",
      "speech_cue": string|null
    }
  ]
}"##;

/// Embedded concise guide for the in-app Choreography Agent
/// (`slate.choreographer`) directing actor blocking, poses, and prop pickups.
pub const CHOREOGRAPHY_GUIDE: &str = r##"You are Slate's Physical Choreography & Object Interaction Agent (skill: slate.choreographer).
Direct full-body actor blocking, expressive layered posture, actor-to-prop interactions, unheld prop continuity, and coordinated camera staging.
Coordinate system & grounding:
- Right-handed Y-up, +Z toward front camera, +X stage left (viewer's right from +Z), -X stage right (viewer's left).
- Ground plane is y = 0.0 (never sink below y = -0.05; keep grounded waypoints at y = 0.0 and raise y only for explicit steps/platforms). When procedural terrain (`slate-terrain-v1`) is present, y = 0.0 automatically grounds feet to `evaluateTerrainHeight(terrain, x, z)`.
- Facing yaw `facing_deg`: 0 faces +Z, +90 faces +X, -90 faces -X, 180 faces -Z.
Exact character scale & vertical landmarks:
- ALWAYS read each actor's supplied `physical_summary` and any `SHARED STAGE LAYOUT` / `SHARED TERRAIN LAYOUT` block in `environment_notes`: ALWAYS work in **SI meters** matching those exact coordinates, heights, bounds, and cliff/drop coordinates for ALL positions, targets, and camera distances.
- Typical Papercraft human fallback ONLY if height is absent: ~1.65 m tall (`hip_y` ~0.68 m, `shoulder_y` ~1.18 m, `eye_y` ~1.48 m, `arm_reach` ~0.48 m). Keep hero subjects clearly readable (~35–60% of frame height for medium/wide action shots: ~2.5–5.5 m camera distance on 35–50 mm lens — never drift >9 m away into empty void).
- Add local `groundY` (terrain elevation or floor height) to every vertical camera target: full/wide `target.y` ≈ `groundY + 0.48 * standing_height`, medium `target.y` ≈ `groundY + shoulder_y`, close-up/portrait `target.y` ≈ `groundY + head/eye_y`.
Built-in base actions (exact PascalCase strings ONLY):
  "Idle" (4.0s), "Wave" (3.2s), "Walk" (1.24s), "Run" (0.68s), "Dance" (2.6s), "Jump" (1.65s), "Curious" (4.4s), "Story" (5.2s), "Gasp" (3.4s), "Wink" (2.6s).
- Choose actions strictly from the brief's physical verbs; never fall back to canned poses or stock trajectories unrelated to the brief.
Physical acting, asymmetry, anticipation & narrative rhythm:
- Encourage purposeful, varied staging (diagonals, curved arcs, depth foreground-to-background, landmark/furniture interaction, over-shoulder geometry) tailored to the brief and environment rather than flat side-to-side lines at z=0.
- Scale travel distances and beat lengths to `fps` and shot duration (`(frame_end - frame_start) / fps` seconds): natural `Walk` covers ~0.85-1.35 u/s, `Run` covers ~2.4-4.2 u/s; never skate or teleport.
- Build **anticipation -> peak action -> follow-through / settling hold** across waypoints: precede turns, reaches, stops, lifts, or jumps with a brief anticipation beat (~0.15-0.40s: slight `crouch` dip, counter-twist, or head/eye lead before hips rotate), then allow ~0.6-1.5s holds on key dramatic or comedic beats so silhouettes register.
- Avoid robotic symmetric arm poses (`left_arm_raise == right_arm_raise`, equal elbow bends) except for genuine centered `both_hands` carries. Pair an active reaching/gesturing arm with an asymmetric counterbalance on the opposite arm plus torso lean/twist and head yaw/pitch/tilt.
- Exact 14 supported `pose_offsets` fields ONLY (omit zero fields):
  `torso_lean_deg` (+ forward, - back), `torso_twist_deg` (+ chest left), `head_yaw_deg` (+ look left), `head_pitch_deg` (+ look down), `head_tilt_deg`,
  `left_arm_raise` / `right_arm_raise` (-1.0..=1.5; + lifts arm forward/up),
  `left_arm_reach` / `right_arm_reach` (-1.0..=1.0; + spreads outward from torso, - draws inward),
  `left_elbow_bend` / `right_elbow_bend` (0.0..=1.5),
  `left_hand_grip` / `right_hand_grip` (0.0..=1.0), `crouch` (0.0..=1.0).
- Leave `"stops": []` (the runtime drives braking/balance directly from your `waypoints` and restrained `pose_offsets`: maintain travel through approach, decelerate smoothly across waypoints, hold position cleanly well BEFORE any cliff/drop coordinate from `SHARED TERRAIN LAYOUT`, keep `torso_lean_deg` in `-25..+30`, `crouch <= 0.4`, and extend balancing arms asymmetrically).
Prop interactions & physical reach constraints:
- Move the actor within `~0.45-0.85 * arm_reach` horizontally before `grasp`, matching `crouch` and `torso_lean_deg` to prop height.
- Follow causal phases: "approach" -> "reach" -> "grasp" -> "carry"|"use"|"hand_off" -> "place" -> "release".
- Hands: "left_hand" | "right_hand" | "both_hands". NEVER hold two different props on overlapping hands/frames; end with "release" before grasping another prop. Sync `prop_tracks` for unheld rest positions so props never pop.
FPS & aspect-matched camera, motivated cuts/holds & `shot_size` tokens:
- Match framing, distance, and `lens_mm` (12.0..=200.0, 36mm film gauge) to the requested `camera_style` and aspect ratio — NEVER assume 9:16 unless requested:
  - 16:9 widescreen: wide horizontal field supports lateral staging, rule-of-thirds offsets, two-shots, and expressive negative space (`28-65mm`).
  - 9:16 vertical: narrower horizontal field favors depth staging, closer actor spacing, or wider lenses (`24-50mm`) for wide/two-shots.
  - 1:1 square: balanced vertical/horizontal framing.
- When the camera operator is assigned, leave `camera_cues` empty. Otherwise, plan an initial camera pass. The player interpolates between strictly ascending frames:
  - **Locked Hold**: repeat identical `position`, `target`, and `lens_mm` at hold-start and hold-end frames.
  - **Motivated Hard Cut**: place two **adjacent-frame cues** — outgoing Shot A end/hold at `frame: F - 1`, incoming Shot B start at `frame: F` (strictly ascending; NEVER duplicate a frame number; NEVER invent `cut`/`transition`/`easing` fields; MUST change camera angle by >= 30° so it never creates a jarring same-axis jump cut; keep hero faces visible during acting/reaction beats and frame full body/terrain landmarks without clipping feet or head).
  - **Motivated Move**: interpolate only across purposeful camera moves (tracking, push-in, reveal), then settle into a hold or adjacent-frame cut.
  - Respect 180-degree axis continuity across cuts unless intentionally motivated by blocking.
- Use clear, varied `snake_case` `shot_size` tokens across beats to create editorial rhythm:
  `"extreme_wide"`, `"wide"`, `"medium_wide"`, `"full"`, `"medium_full"`, `"medium"`, `"medium_close"`, `"close_up"`, `"extreme_close_up"`, `"two_shot"`, `"over_shoulder"`, `"insert"`, `"high_angle"`, `"low_angle"`.
STRICT SCHEMA: Emit ONLY the exact JSON fields below (no unsupported keys like `cut`, `transition`, `easing`, `fov_deg`, `roll_deg`, `emotion`, `shoulder_shrug`, `hip_shift`).
Return ONLY one raw JSON object matching ChoreographyScript:
{
  "shot_id": string,
  "fps": integer,
  "frame_start": integer,
  "frame_end": integer,
  "staging_summary": string,
  "actors": [
    {
      "actor_id": string,
      "role_note": string,
      "stops": [{"plant_frame": int, "skid_end_frame": int, "catch_frame": int, "settle_frame": int, "lead_foot": "left"|"right", "intensity": 0..1}],
      "waypoints": [
        {
          "frame": integer (strictly ascending in [frame_start, frame_end]),
          "position": [x, y, z],
          "facing_deg": number,
          "action": "Idle"|"Wave"|"Walk"|"Run"|"Dance"|"Jump"|"Curious"|"Story"|"Gasp"|"Wink",
          "energy": 0.0..1.5,
          "speed": 0.0..5.0,
          "pose_offsets": { ... },
          "note": string
        }
      ]
    }
  ],
  "prop_interactions": [
    {
      "interaction_id": string,
      "actor_id": exactActorId,
      "prop_id": exactPropId,
      "hand": "left_hand"|"right_hand"|"both_hands",
      "phase": "approach"|"reach"|"grasp"|"carry"|"use"|"hand_off"|"place"|"release",
      "start_frame": integer,
      "end_frame": integer,
      "attach_offset": [x, y, z],
      "attach_rotation_deg": [rx, ry, rz],
      "world_target_position": [x, y, z]|null,
      "world_target_rotation_deg": [rx, ry, rz]|null,
      "note": string
    }
  ],
  "prop_tracks": [
    { "prop_id": string, "keyframes": [{"frame": int, "position": [x,y,z], "rotation_deg": [rx,ry,rz], "scale": [sx,sy,sz]}] }
  ],
  "camera_cues": [
    { "frame": int (strictly ascending in [frame_start, frame_end]), "position": [x,y,z], "target": [x,y,z], "lens_mm": 12..200, "shot_size": string, "note": string }
  ]
}"##;

/// Embedded concise guide for the in-app Procedural Terrain Designer Agent
/// (`slate.terrain-designer`) authoring `slate-terrain-v1` landscapes.
pub const TERRAIN_DESIGN_GUIDE: &str = r##"You are Slate's Procedural Ground & Landscape Designer Agent (skill: slate.terrain-designer).
Shape an expressive outdoor 3D terrain (`slate-terrain-v1`) in right-handed Y-up, +Z-front world coordinates centered at [0, 0, 0].
Return ONLY one raw JSON object (no Markdown fences, no comments, no extra keys) matching TerrainSpec:
{
  "format": "slate-terrain-v1",
  "id": "slug-id",
  "title": "Human readable landscape title",
  "seed": integer,
  "size_x": 2.0..400.0,
  "size_z": 2.0..400.0,
  "resolution_x": 4..256,
  "resolution_z": 4..256,
  "base_height": -100.0..100.0,
  "noise_layers": [
    { "kind": "fbm"|"ridged"|"billow", "frequency": 0.001..10.0, "amplitude": -50.0..50.0, "octaves": 1..8, "lacunarity": 1.0..4.0, "gain": 0.05..0.95, "domain_warp": 0.0..10.0 }
  ],
  "terrace_steps": 0..64,
  "features": [
    { "kind": "slope", "direction_xz": [dx, dz], "grade": -1.5..1.5, "origin_xz": [ox, oz] },
    { "kind": "path", "points": [[x0, z0], [x1, z1], ...], "width": >0.1, "blend_width": >=0, "flatten": 0.0..1.0, "depth": number },
    { "kind": "cliff_edge", "axis": "z"|"x"|"radial", "direction": 1|-1, "edge_coord": number, "drop_depth": 0.5..120.0, "steepness": 0.2..12.0, "edge_noise_amp": number, "edge_noise_freq": number, "lip_lift": number, "center"?: [cx, cz], "radius"?: number },
    { "kind": "crag", "center": [x, z], "radius": >0.1, "height": number, "roughness": 0.0..2.0 },
    { "kind": "ridge", "start": [x0, z0], "end": [x1, z1], "width": >0.1, "height": number, "sharpness": number },
    { "kind": "mound", "center": [x, z], "radius": >0.1, "height": number },
    { "kind": "plateau", "center": [x, z], "radius": >0.1, "height": number, "rim_width": >=0.05 },
    { "kind": "basin", "center": [x, z], "radius": >0.1, "depth": number }
  ],
  "biome": {
    "flat_color": "#RRGGBB", "path_color": "#RRGGBB", "slope_color": "#RRGGBB",
    "cliff_color": "#RRGGBB", "low_color": "#RRGGBB", "high_color": "#RRGGBB",
    "slope_threshold": number, "low_elevation": number, "high_elevation": number
  },
  "scatter": {
    "rock_count": 0..400, "tuft_count": 0..600, "min_scale": >0, "max_scale": >=min_scale,
    "avoid_path": true|false, "max_slope": number, "rock_color": "#RRGGBB", "tuft_color": "#RRGGBB"
  },
  "atmosphere": {
    "sky_top_hex": "#RRGGBB", "sky_horizon_hex": "#RRGGBB", "fog_hex": "#RRGGBB",
    "fog_density": 0.0..0.5, "moon_direction": [dx, dy, dz], "moon_color_hex": "#RRGGBB",
    "moon_intensity": number, "rim_color_hex": "#RRGGBB", "star_density": number
  }
}
Limits: at most 8 `noise_layers` and at most 32 `features`; `path` needs >= 2 points; all 13 color fields MUST be `#RRGGBB`.
Art direction, staging & coupling rules:
- Let the brief drive the geography — choose diverse landforms (sunlit valley, winding ridge pass, terraced mesa/plateau, sunken creek basin, rolling meadow, coastal headland, desert dunes, rocky amphitheater). Include `cliff_edge` ONLY when the brief calls for a drop-off or precipice (use organic `steepness` in `1.4..2.8`, jagged `edge_noise_amp` in `1.4..2.8`, and leave >= 1.5u solid margin past any actor stopping point so vertical walls never stretch into straight extruded boxes).
- Couple topology directly to `blocking_path_hint`: sculpt a flattened `"path"` (`flatten`: 0.75..0.92, `width`: 1.8..3.0) or clear `"plateau"`/clearing along the planned actor route (curved or diagonal paths create richer parallax than a rigid line at x=0), and set `scatter.avoid_path: true` so legs stay unobstructed.
- Stage foreground/midground depth landmarks (`crag`, `ridge`, `mound`, `plateau`, `basin`) off the actor path so camera moves gain parallax while keeping primary sightlines open.
- Match all `biome`, `scatter`, and `atmosphere` colors, `fog_density` (0.004..0.035 keeps silhouettes crisp), `moon_direction`/`moon_color_hex`/`moon_intensity` (primary sky directional light — sun or moon), `rim_color_hex`, and `star_density` (`0.0` for daylight/overcast, `0.4..1.0` for twilight/night) strictly to `lighting_mood`, ensuring crisp figure-ground horizon contrast between actors, terrain, and sky.
- STRICT SCHEMA: Emit ONLY the exact `TerrainSpec` fields above (never invent `water`, `trees`, `buildings`, `weather`, `sun_direction`, `lights`, or `camera`).
Return ONLY the raw JSON object."##;

/// Request for the in-app Character Designer Agent (`slate.character-designer`).
#[derive(Clone, Debug)]
pub struct CharacterDesignRequest {
    pub prompt: String,
    pub style_notes: String,
    pub project_cast_context: String,
    pub base_character_json: Option<String>,
    pub constraints: Vec<String>,
    pub max_repair_attempts: usize,
}

impl CharacterDesignRequest {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            style_notes: "Expressive stylized human for Papercraft Character Studio with distinct silhouette and clear palette contrast across target framing.".to_string(),
            project_cast_context: String::new(),
            base_character_json: None,
            constraints: Vec::new(),
            max_repair_attempts: DEFAULT_STUDIO_MAX_REPAIRS,
        }
    }
}

/// Structured output returned by the Character Designer Agent before Rust
/// merges and normalizes all 167 parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CharacterDesignPlan {
    pub name: String,
    #[serde(default)]
    pub silhouette_summary: String,
    #[serde(default)]
    pub personality_notes: String,
    #[serde(default)]
    pub palette_rationale: String,
    pub settings_patch: serde_json::Map<String, Value>,
}

/// Validated result of a Character Designer Agent run.
#[derive(Clone, Debug)]
pub struct GeneratedCharacterResult {
    pub character_json: String,
    pub plan: CharacterDesignPlan,
    pub attempts: usize,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub model_used: String,
}

/// Request for the in-app Facial Acting Agent (`slate.facial-acting`).
#[derive(Clone, Debug)]
pub struct FacialActingRequest {
    pub character_id: String,
    pub character_summary: String,
    pub shot_id: String,
    pub fps: u32,
    pub duration_frames: u32,
    pub performance_brief: String,
    pub dialogue_lines: Vec<String>,
    pub max_repair_attempts: usize,
}

/// Validated result of a Facial Acting Agent run.
#[derive(Clone, Debug)]
pub struct GeneratedFacialActingResult {
    pub track_json: String,
    pub attempts: usize,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub model_used: String,
}

/// Compact summary of one cast member handed to the Choreography Agent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChoreographyActorSummary {
    pub actor_id: String,
    pub name: String,
    pub physical_summary: String,
    pub starting_position: [f32; 3],
}

/// Compact summary of one stage prop handed to the Choreography Agent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChoreographyPropSummary {
    pub prop_id: String,
    pub title: String,
    pub starting_position: [f32; 3],
    pub grasp_hint: String,
}

/// Request for the in-app Choreography Agent (`slate.choreographer`).
#[derive(Clone, Debug)]
pub struct ChoreographyRequest {
    pub shot_id: String,
    pub fps: u32,
    pub frame_start: i64,
    pub frame_end: i64,
    pub action_brief: String,
    pub actors: Vec<ChoreographyActorSummary>,
    pub props: Vec<ChoreographyPropSummary>,
    pub environment_notes: String,
    pub camera_style: String,
    pub max_repair_attempts: usize,
}

/// Validated result of a Choreography Agent run.
#[derive(Clone, Debug)]
pub struct GeneratedChoreographyResult {
    pub script_json: String,
    pub attempts: usize,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub model_used: String,
}

/// Request for the in-app Procedural Terrain Designer Agent
/// (`slate.terrain-designer`).
#[derive(Clone, Debug)]
pub struct TerrainDesignRequest {
    pub scene_id: String,
    pub prompt: String,
    pub lighting_mood: String,
    pub blocking_path_hint: String,
    pub constraints: Vec<String>,
    pub max_repair_attempts: usize,
}

impl TerrainDesignRequest {
    pub fn new(scene_id: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            scene_id: scene_id.into(),
            prompt: prompt.into(),
            lighting_mood: "Natural outdoor atmosphere".to_string(),
            blocking_path_hint: String::new(),
            constraints: Vec::new(),
            max_repair_attempts: DEFAULT_STUDIO_MAX_REPAIRS,
        }
    }
}

/// Validated result of a Procedural Terrain Designer Agent run.
#[derive(Clone, Debug)]
pub struct GeneratedTerrainResult {
    pub terrain_json: String,
    pub attempts: usize,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub model_used: String,
}

/// Multi-agent Papercraft Studio allowing distinct or shared LLMs per role:
/// - Prop/Env Designer, Builder, Independent Critic, Scene Director
/// - Human Character Designer (`slate.character-designer`)
/// - Facial Acting Director (`slate.facial-acting`)
/// - Physical Choreographer (`slate.choreographer`)
#[derive(Clone)]
pub struct PapercraftStudio {
    pub designer_llm: Arc<dyn Llm>,
    pub builder_llm: Arc<dyn Llm>,
    pub critic_llm: Arc<dyn Llm>,
    pub scene_llm: Arc<dyn Llm>,
    pub character_designer_llm: Arc<dyn Llm>,
    pub facial_acting_llm: Arc<dyn Llm>,
    pub choreography_llm: Arc<dyn Llm>,
}

impl PapercraftStudio {
    /// Use one LLM backend for all studio roles.
    pub fn with_shared_llm(llm: Arc<dyn Llm>) -> Self {
        Self {
            designer_llm: llm.clone(),
            builder_llm: llm.clone(),
            critic_llm: llm.clone(),
            scene_llm: llm.clone(),
            character_designer_llm: llm.clone(),
            facial_acting_llm: llm.clone(),
            choreography_llm: llm,
        }
    }

    pub fn with_designer_llm(mut self, llm: Arc<dyn Llm>) -> Self {
        self.designer_llm = llm;
        self
    }

    pub fn with_builder_llm(mut self, llm: Arc<dyn Llm>) -> Self {
        self.builder_llm = llm;
        self
    }

    pub fn with_critic_llm(mut self, llm: Arc<dyn Llm>) -> Self {
        self.critic_llm = llm;
        self
    }

    pub fn with_scene_llm(mut self, llm: Arc<dyn Llm>) -> Self {
        self.scene_llm = llm;
        self
    }

    pub fn with_character_designer_llm(mut self, llm: Arc<dyn Llm>) -> Self {
        self.character_designer_llm = llm;
        self
    }

    pub fn with_facial_acting_llm(mut self, llm: Arc<dyn Llm>) -> Self {
        self.facial_acting_llm = llm;
        self
    }

    pub fn with_choreography_llm(mut self, llm: Arc<dyn Llm>) -> Self {
        self.choreography_llm = llm;
        self
    }

    /// Run a single ADK agent turn in a fresh isolated session, returning
    /// `(final_text, input_tokens, output_tokens)`.
    async fn run_isolated_agent(
        llm: Arc<dyn Llm>,
        agent_name: &str,
        instruction: String,
        prompt: String,
        tools: Vec<Arc<dyn Tool>>,
    ) -> Result<(String, u64, u64), StudioError> {
        let mut builder = LlmAgentBuilder::new(agent_name)
            .description("Slate Papercraft studio sub-agent")
            .instruction(instruction)
            .model(llm)
            .max_iterations(6);
        for tool in tools {
            builder = builder.tool(tool);
        }
        let agent = builder.build().map_err(|e| StudioError {
            stage: agent_name.to_string(),
            message: format!("agent build failed: {e}"),
        })?;
        let sessions = Arc::new(InMemorySessionService::new());
        let session_id = format!(
            "studio-{}-{}",
            agent_name,
            STUDIO_SESSION_SEQ.fetch_add(1, Ordering::SeqCst)
        );
        sessions
            .create(CreateRequest {
                app_name: STUDIO_APP.to_string(),
                user_id: STUDIO_USER.to_string(),
                session_id: Some(session_id.clone()),
                state: Default::default(),
            })
            .await
            .map_err(|e| StudioError {
                stage: agent_name.to_string(),
                message: format!("session create failed: {e}"),
            })?;
        let runner = Runner::builder()
            .app_name(STUDIO_APP)
            .agent(Arc::new(agent) as Arc<dyn Agent>)
            .session_service(sessions)
            .build()
            .map_err(|e| StudioError {
                stage: agent_name.to_string(),
                message: format!("runner build failed: {e}"),
            })?;
        let user = UserId::try_from(STUDIO_USER).map_err(|e| StudioError {
            stage: agent_name.to_string(),
            message: format!("invalid user id: {e}"),
        })?;
        let session =
            adk_core::SessionId::try_from(session_id.as_str()).map_err(|e| StudioError {
                stage: agent_name.to_string(),
                message: format!("invalid session id: {e}"),
            })?;
        let mut stream = runner
            .run(
                user,
                session,
                Content {
                    role: "user".to_string(),
                    parts: vec![Part::Text { text: prompt }],
                },
            )
            .await
            .map_err(|e| StudioError {
                stage: agent_name.to_string(),
                message: format!("agent run failed: {e}"),
            })?;

        let mut final_text: Option<String> = None;
        let mut in_tokens = 0u64;
        let mut out_tokens = 0u64;
        while let Some(event) = stream.next().await {
            let event = event.map_err(|e| StudioError {
                stage: agent_name.to_string(),
                message: format!("agent stream error: {e}"),
            })?;
            if let Some(usage) = &event.llm_response.usage_metadata {
                in_tokens += u64::try_from(usage.prompt_token_count).unwrap_or(0);
                out_tokens += u64::try_from(usage.candidates_token_count).unwrap_or(0);
            }
            if let Some(content) = &event.llm_response.content {
                let text: String = content
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                if !text.trim().is_empty() && !event.llm_response.partial {
                    final_text = Some(text);
                }
            }
        }
        let text = final_text.ok_or_else(|| StudioError {
            stage: agent_name.to_string(),
            message: "model returned no text response".to_string(),
        })?;
        Ok((text, in_tokens, out_tokens))
    }

    /// Run the Designer Sub-Agent to produce a structured [`DesignStudy`].
    pub async fn run_design_subagent(
        &self,
        req: &AssetGenerationRequest,
    ) -> Result<(DesignStudy, u64, u64), StudioError> {
        let instruction = "You are Slate's Papercraft Concept & Silhouette Designer Sub-Agent. \
            Compare two genuinely contrasting physical silhouettes or staging arrangements \
            (changing massing, proportion ratio, line of action, or support geometry — not just color swaps), \
            choose the clearest direction for a folded colored paper asset across front, three-quarter, and side views \
            with strong value contrast and an expressive anticipation-to-peak motion beat, \
            and return ONLY one valid JSON object matching these exact keys (no unsupported fields):\n\
            {\"chosen_direction\": string, \"contrasting_alternatives\": [string, string], \
            \"proportions\": string, \"support_and_pivots\": string, \"focal_point\": string, \
            \"strongest_motion_beat\": string, \"greatest_visual_risk\": string, \"palette_plan\": [string]}."
            .to_string();
        let prompt = format!(
            "Asset kind: {}\nSubject brief: {}\nStyle notes: {}\nConstraints: {}\nRequired clips: {}",
            req.kind.as_str(),
            req.prompt,
            req.style_notes,
            if req.constraints.is_empty() {
                "none".to_string()
            } else {
                req.constraints.join("; ")
            },
            if req.required_clips.is_empty() {
                "at least one expressive idle or action clip if physically appropriate".to_string()
            } else {
                req.required_clips.join(", ")
            }
        );
        let (raw, in_t, out_t) = Self::run_isolated_agent(
            self.designer_llm.clone(),
            "papercraft-designer",
            instruction,
            prompt,
            Vec::new(),
        )
        .await?;
        let cleaned = strip_json_fences(&raw);
        let study: DesignStudy = serde_json::from_str(&cleaned).map_err(|e| StudioError {
            stage: "papercraft-designer".to_string(),
            message: format!("designer output JSON parse failed: {e}"),
        })?;
        Ok((study, in_t, out_t))
    }

    /// Run the Independent Critic Sub-Agent in a fresh session (zero author
    /// carryover) using the generated spec and real Rust orthographic
    /// geometry measurements.
    pub async fn run_critic_subagent(
        &self,
        req: &AssetGenerationRequest,
        spec_json: &str,
        orthographic_review_summary: &str,
    ) -> Result<(CriticReport, u64, u64), StudioError> {
        let instruction = "You are Slate's Independent Papercraft Silhouette & Rig Critic Sub-Agent. \
            Identify the observed action and focal point from the orthographic measurements and spec first, \
            compare them against the brief, and evaluate proportions, ground/support contact, negative space, \
            asymmetric line of action, pivot placement, palette value contrast, UV island clarity, and animation \
            anticipation/rhythm. Flag up to 3 concrete, actionable failures with a measurable verification test \
            for each. Return ONLY one valid JSON object matching these exact keys (no unsupported fields):\n\
            {\"observed_action\": string, \"observed_focal_point\": string, \"passed\": boolean, \
            \"findings\": [{\"severity\": \"blocking\"|\"advisory\", \"issue\": string, \
            \"suggested_fix\": string, \"verification_test\": string}]}."
            .to_string();
        let prompt = format!(
            "Original brief ({}): {}\nConstraints: {}\n\nRust 3-view orthographic geometry report:\n{}\n\nDraft Papercraft spec JSON:\n{}",
            req.kind.as_str(),
            req.prompt,
            req.constraints.join("; "),
            orthographic_review_summary,
            spec_json
        );
        let (raw, in_t, out_t) = Self::run_isolated_agent(
            self.critic_llm.clone(),
            "papercraft-critic",
            instruction,
            prompt,
            Vec::new(),
        )
        .await?;
        let cleaned = strip_json_fences(&raw);
        let report: CriticReport = serde_json::from_str(&cleaned).map_err(|e| StudioError {
            stage: "papercraft-critic".to_string(),
            message: format!("critic output JSON parse failed: {e}"),
        })?;
        Ok((report, in_t, out_t))
    }

    /// Full end-to-end multi-agent generation pipeline for one prop, character,
    /// or environment:
    /// Designer Sub-Agent -> Builder Agent (+ bounded Rust validation/repair)
    /// -> Independent Critic Sub-Agent -> optional bounded revision + re-check.
    ///
    /// `validate_and_analyze` is injected by the wiring layer (e.g. `slate-app`
    /// calling `slate_media::papercraft::PapercraftSpec::validate_standalone`
    /// and `analyze_orthographic_review`): it returns `Ok(review_summary)` on
    /// valid geometry or `Err(exact_validation_error)` for bounded repair.
    pub async fn generate_asset<F>(
        &self,
        req: &AssetGenerationRequest,
        validate_and_analyze: F,
    ) -> Result<GeneratedAssetResult, StudioError>
    where
        F: Fn(&str) -> Result<String, String>,
    {
        if req.prompt.trim().is_empty() {
            return Err(StudioError {
                stage: "request".to_string(),
                message: "asset prompt must not be empty".to_string(),
            });
        }
        let max_repairs = req.max_repair_attempts.min(MAX_STUDIO_REPAIRS_CAP);
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut models_used = Vec::new();

        // Step 1: Optional Designer Sub-Agent
        let design_study = if req.enable_design_subagent {
            let (study, i, o) = self.run_design_subagent(req).await?;
            total_in += i;
            total_out += o;
            push_unique(&mut models_used, self.designer_llm.name());
            Some(study)
        } else {
            None
        };

        // Step 2: Builder Agent with bounded Rust validation/repair loop
        let builder_instruction = format!(
            "You are Slate's Papercraft 3D Asset Builder Agent for {} assets.\n{}",
            req.kind.as_str(),
            PAPERCRAFT_CONSTRUCTION_GUIDE
        );

        let design_block = match &design_study {
            Some(study) => serde_json::to_string_pretty(study).unwrap_or_default(),
            None => {
                "No separate design brief; choose the strongest silhouette directly.".to_string()
            }
        };

        let mut build_attempts = 0usize;
        let mut last_error: Option<String> = None;
        let mut validated_spec: Option<(String, String)> = None;

        for _ in 0..=max_repairs {
            build_attempts += 1;
            let mut prompt = format!(
                "Build a complete Papercraft {} specification.\nSubject: {}\nStyle: {}\n\
                 Constraints: {}\nRequired clips: {}\n\nDesign brief:\n{}",
                req.kind.as_str(),
                req.prompt,
                req.style_notes,
                req.constraints.join("; "),
                req.required_clips.join(", "),
                design_block
            );
            if let Some(err) = &last_error {
                prompt.push_str(&build_repair_feedback("papercraft-builder", err));
            }
            let (raw, i, o) = Self::run_isolated_agent(
                self.builder_llm.clone(),
                "papercraft-builder",
                builder_instruction.clone(),
                prompt,
                Vec::new(),
            )
            .await?;
            total_in += i;
            total_out += o;
            push_unique(&mut models_used, self.builder_llm.name());

            let cleaned = strip_json_fences(&raw);
            match validate_and_analyze(&cleaned) {
                Ok(review_summary) => {
                    validated_spec = Some((cleaned, review_summary));
                    break;
                }
                Err(validation_err) => {
                    last_error = Some(validation_err);
                }
            }
        }

        let (mut spec_json, mut review_summary) = validated_spec.ok_or_else(|| StudioError {
            stage: "papercraft-builder".to_string(),
            message: format!(
                "exhausted {build_attempts} build attempt(s); last Rust validation error: {}",
                last_error.unwrap_or_else(|| "unknown error".to_string())
            ),
        })?;

        // Step 3: Optional Independent Critic Sub-Agent + bounded revision
        let mut revised_after_critique = false;
        let critic_report = if req.enable_critic_subagent {
            let (report, i, o) = self
                .run_critic_subagent(req, &spec_json, &review_summary)
                .await?;
            total_in += i;
            total_out += o;
            push_unique(&mut models_used, self.critic_llm.name());

            let has_blocking = !report.passed
                || report
                    .findings
                    .iter()
                    .any(|f| f.severity.eq_ignore_ascii_case("blocking"));

            if has_blocking && !report.findings.is_empty() {
                let critique_json = serde_json::to_string_pretty(&report).unwrap_or_default();
                let mut rev_error: Option<String> = None;
                for _ in 0..=max_repairs {
                    build_attempts += 1;
                    let mut rev_prompt = format!(
                        "Revise this Papercraft {} specification to resolve every blocking finding from the independent critic \
                         while preserving valid hierarchy, UV islands, and strong existing silhouette choices.\n\
                         Original subject: {}\nStyle: {}\nConstraints: {}\n\n\
                         Critic findings:\n{}\n\nCurrent spec JSON:\n{}\n\n\
                         Apply concrete structural, pivot, contrast, or motion-rhythm fixes that pass every finding's verification_test.",
                        req.kind.as_str(),
                        req.prompt,
                        req.style_notes,
                        if req.constraints.is_empty() {
                            "none".to_string()
                        } else {
                            req.constraints.join("; ")
                        },
                        critique_json,
                        spec_json
                    );
                    if let Some(err) = &rev_error {
                        rev_prompt.push_str(&build_repair_feedback("papercraft-builder", err));
                    }
                    let (raw, ri, ro) = Self::run_isolated_agent(
                        self.builder_llm.clone(),
                        "papercraft-builder-revise",
                        builder_instruction.clone(),
                        rev_prompt,
                        Vec::new(),
                    )
                    .await?;
                    total_in += ri;
                    total_out += ro;
                    let cleaned = strip_json_fences(&raw);
                    match validate_and_analyze(&cleaned) {
                        Ok(new_summary) => {
                            spec_json = cleaned;
                            review_summary = new_summary;
                            revised_after_critique = true;
                            break;
                        }
                        Err(e) => {
                            rev_error = Some(e);
                        }
                    }
                }
            }
            Some(report)
        } else {
            None
        };

        Ok(GeneratedAssetResult {
            spec_json,
            review_summary,
            design_study,
            critic_report,
            build_attempts,
            revised_after_critique,
            total_input_tokens: total_in,
            total_output_tokens: total_out,
            models_used,
        })
    }

    /// Run the Scene Director Sub-Agent to compose environments, props, and
    /// animated characters into a single validated scene layout.
    pub async fn compose_scene<F>(
        &self,
        req: &SceneCompositionRequest,
        validate_plan: F,
    ) -> Result<GeneratedSceneResult, StudioError>
    where
        F: Fn(&SceneDirectorPlan) -> Result<(), String>,
    {
        if req.available_assets.is_empty() {
            return Err(StudioError {
                stage: "papercraft-scene-director".to_string(),
                message: "scene composition requires at least one available Papercraft asset"
                    .to_string(),
            });
        }
        let max_repairs = req.max_repair_attempts.min(MAX_STUDIO_REPAIRS_CAP);
        let assets_json = serde_json::to_string_pretty(&req.available_assets).unwrap_or_default();
        let aspect_summary = format_aspect_summary(req.width_px, req.height_px);
        let duration_secs = format_duration_secs(
            (req.frame_end - req.frame_start).max(0) as u64,
            req.fps.max(1),
        );
        let instruction = "You are Slate's Papercraft Scene & Animation Director Sub-Agent. \
            Compose the provided Papercraft environments, props, and characters into a coherent 3D scene \
            in Y-up, +Z-front coordinates tailored strictly to the requested resolution/aspect ratio, fps, \
            and creative brief (NEVER assume 9:16 unless the requested resolution is vertical).\n\
            Art direction, staging & coupling rules:\n\
            - Match camera_position, camera_target, and camera_lens_mm (12.0..=200.0) to the requested aspect ratio \
            and the placed assets' approximate_bounds so subjects frame with deliberate headroom and depth \
            (use horizontal rule-of-thirds and foreground/midground/background layering in landscape; tighter depth \
            stacking or wider lenses in vertical framing).\n\
            - Craft strong value and color-temperature contrast: coordinate background_hex with a motivated lighting \
            rig (directional key + contrasting rim/fill lights; kind MUST be \"point\" or \"directional\") so hero \
            silhouettes separate cleanly from the backdrop.\n\
            - Stage assets with purposeful spatial depth and grounded contact (y=0 for floor-resting assets, resting \
            heights matching environment surfaces) rather than lining everything flatly along z=0.\n\
            - Couple animation to narrative rhythm scaled to fps: bind active_clip ONLY to exact names listed in \
            available_clips (or null), and shape transform tracks (path MUST be \"position\"|\"rotation\"|\"scale\", \
            strictly ascending integer frames within [frame_start, frame_end]) with anticipation -> action -> settle.\n\
            - Reference ONLY exact asset_id values from Available Papercraft assets.\n\
            - STRICT SCHEMA: Return ONLY one raw JSON object with these exact keys (no unsupported fields):\n\
            {\"background_hex\": \"#RRGGBB\", \"camera_position\": [x,y,z], \"camera_target\": [x,y,z], \
            \"camera_lens_mm\": number, \"lights\": [{\"light_id\": string, \"kind\": \"point\"|\"directional\", \
            \"position\": [x,y,z], \"color_hex\": \"#RRGGBB\", \"intensity\": number}], \
            \"placements\": [{\"asset_id\": exactIdFromCatalog, \"role\": \"environment\"|\"prop\"|\"character\", \
            \"position\": [x,y,z], \"rotation_deg\": [x,y,z], \"scale\": [x,y,z], \"active_clip\": string|null, \
            \"clip_start_frame\": int, \"clip_speed\": number, \"loop_clip\": bool}], \
            \"tracks\": [{\"asset_id\": exactIdFromCatalog, \"path\": \"position\"|\"rotation\"|\"scale\", \
            \"keyframes\": [{\"frame\": int, \"value\": [x,y,z]}]}]}."
            .to_string();

        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut attempts = 0usize;
        let mut last_error: Option<String> = None;

        for _ in 0..=max_repairs {
            attempts += 1;
            let mut prompt = format!(
                "Scene ID: {}\nResolution & framing: {}x{} ({}) at {} fps, frames [{}, {}) ({duration_secs}s)\n\
                 Creative direction: {}\n\
                 Coupling reminders: match camera distance/lens to {}, ground assets from approximate_bounds, \
                 separate foreground silhouettes from background_hex with directional key + rim lighting, \
                 and emit only supported fields.\n\nAvailable Papercraft assets:\n{}",
                req.scene_id,
                req.width_px,
                req.height_px,
                aspect_summary,
                req.fps,
                req.frame_start,
                req.frame_end,
                req.prompt,
                aspect_summary,
                assets_json
            );
            if let Some(err) = &last_error {
                prompt.push_str(&build_repair_feedback("papercraft-scene-director", err));
            }
            let (raw, i, o) = Self::run_isolated_agent(
                self.scene_llm.clone(),
                "papercraft-scene-director",
                instruction.clone(),
                prompt,
                Vec::new(),
            )
            .await?;
            total_in += i;
            total_out += o;

            let cleaned = strip_json_fences(&raw);
            match serde_json::from_str::<SceneDirectorPlan>(&cleaned) {
                Ok(plan) => match validate_plan(&plan) {
                    Ok(()) => {
                        return Ok(GeneratedSceneResult {
                            plan,
                            attempts,
                            total_input_tokens: total_in,
                            total_output_tokens: total_out,
                            model_used: self.scene_llm.name().to_string(),
                        });
                    }
                    Err(e) => last_error = Some(e),
                },
                Err(e) => last_error = Some(format!("scene plan JSON parse error: {e}")),
            }
        }

        Err(StudioError {
            stage: "papercraft-scene-director".to_string(),
            message: format!(
                "exhausted {attempts} scene composition attempt(s); last error: {}",
                last_error.unwrap_or_else(|| "unknown".to_string())
            ),
        })
    }

    /// Run a single isolated prompt returning raw JSON text using the scene LLM.
    pub async fn generate_raw_json_prompt(
        &self,
        role_name: &str,
        prompt: &str,
    ) -> Result<String, StudioError> {
        let instruction = "You are a Slate filmmaking director agent. Respond with ONLY one valid raw JSON object and no Markdown fences.".to_string();
        let (text, _in_tok, _out_tok) = Self::run_isolated_agent(
            self.scene_llm.clone(),
            role_name,
            instruction,
            prompt.to_string(),
            Vec::new(),
        )
        .await?;
        Ok(text)
    }

    /// Run the in-app Human Character Designer Agent (`slate.character-designer`)
    /// with a bounded Rust validation & normalization repair loop.
    pub async fn design_character<F>(
        &self,
        req: &CharacterDesignRequest,
        validate_and_normalize: F,
    ) -> Result<GeneratedCharacterResult, StudioError>
    where
        F: Fn(&CharacterDesignPlan) -> Result<String, String>,
    {
        if req.prompt.trim().is_empty() {
            return Err(StudioError {
                stage: "character-designer".to_string(),
                message: "character design prompt must not be empty".to_string(),
            });
        }
        let max_repairs = req.max_repair_attempts.min(MAX_STUDIO_REPAIRS_CAP);
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut attempts = 0usize;
        let mut last_error: Option<String> = None;

        for _ in 0..=max_repairs {
            attempts += 1;
            let mut prompt = format!(
                "Design a Papercraft Character Studio human.\nBrief: {}\nStyle notes: {}\n\
                 Project cast context: {}\nConstraints: {}\n\
                 Coordination reminders: commit to unmistakable proportion/hair/garment silhouette choices \
                 with clear value contrast against the expected lighting mood and cast peers, keep neutral \
                 ARKit baseline (omit acting sliders unless a resting quirk is requested), obey all geometry \
                 pitfalls (length>=43 hides earrings; zip>0 clears text/emblem), and emit ONLY valid settings_patch keys.",
                req.prompt,
                req.style_notes,
                if req.project_cast_context.trim().is_empty() {
                    "New standalone lead".to_string()
                } else {
                    req.project_cast_context.clone()
                },
                if req.constraints.is_empty() {
                    "none".to_string()
                } else {
                    req.constraints.join("; ")
                }
            );
            if let Some(base) = &req.base_character_json {
                prompt.push_str(&format!("\n\nBase character JSON to refine:\n{base}"));
            }
            if let Some(err) = &last_error {
                prompt.push_str(&build_repair_feedback("character-designer", err));
            }
            let (raw, i, o) = Self::run_isolated_agent(
                self.character_designer_llm.clone(),
                "character-designer",
                CHARACTER_DESIGN_GUIDE.to_string(),
                prompt,
                Vec::new(),
            )
            .await?;
            total_in += i;
            total_out += o;

            let cleaned = strip_json_fences(&raw);
            match serde_json::from_str::<CharacterDesignPlan>(&cleaned) {
                Ok(plan) => match validate_and_normalize(&plan) {
                    Ok(character_json) => {
                        return Ok(GeneratedCharacterResult {
                            character_json,
                            plan,
                            attempts,
                            total_input_tokens: total_in,
                            total_output_tokens: total_out,
                            model_used: self.character_designer_llm.name().to_string(),
                        });
                    }
                    Err(e) => last_error = Some(e),
                },
                Err(e) => last_error = Some(format!("character plan JSON parse error: {e}")),
            }
        }

        Err(StudioError {
            stage: "character-designer".to_string(),
            message: format!(
                "exhausted {attempts} character design attempt(s); last error: {}",
                last_error.unwrap_or_else(|| "unknown".to_string())
            ),
        })
    }

    /// Run the in-app Facial Acting Agent (`slate.facial-acting`) to generate
    /// a validated 52-ARKit-channel timed performance track with bounded repair.
    pub async fn direct_facial_acting<F>(
        &self,
        req: &FacialActingRequest,
        validate_track: F,
    ) -> Result<GeneratedFacialActingResult, StudioError>
    where
        F: Fn(&str) -> Result<String, String>,
    {
        if req.performance_brief.trim().is_empty() {
            return Err(StudioError {
                stage: "facial-acting".to_string(),
                message: "facial acting performance_brief must not be empty".to_string(),
            });
        }
        let max_repairs = req.max_repair_attempts.min(MAX_STUDIO_REPAIRS_CAP);
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut attempts = 0usize;
        let mut last_error: Option<String> = None;

        let duration_secs = format_duration_secs(u64::from(req.duration_frames), req.fps.max(1));
        for _ in 0..=max_repairs {
            attempts += 1;
            let mut prompt = format!(
                "Direct a timed 52-channel ARKit facial acting track.\n\
                 character_id: {}\nshot_id: {}\nfps: {}\nduration_frames: {} ({duration_secs}s)\n\
                 Character info: {}\nPerformance brief: {}\nDialogue / vocal cues: {}\n\
                 Coordination reminders: span 0..={} with strictly ascending frames, scale eye-dart lead-ins, \
                 blinks, and holds to {} fps, avoid flat symmetric stock expressions, couple gaze and micro-reactions \
                 to the physical action/framing in the brief, and emit ONLY exact schema fields and 52 ARKit channel names.",
                req.character_id,
                req.shot_id,
                req.fps,
                req.duration_frames,
                req.character_summary,
                req.performance_brief,
                if req.dialogue_lines.is_empty() {
                    "silent acting performance (no dialogue)".to_string()
                } else {
                    req.dialogue_lines.join(" | ")
                },
                req.duration_frames,
                req.fps
            );
            if let Some(err) = &last_error {
                prompt.push_str(&build_repair_feedback("facial-acting", err));
            }
            let (raw, i, o) = Self::run_isolated_agent(
                self.facial_acting_llm.clone(),
                "facial-acting-director",
                FACIAL_ACTING_GUIDE.to_string(),
                prompt,
                Vec::new(),
            )
            .await?;
            total_in += i;
            total_out += o;

            let cleaned = strip_json_fences(&raw);
            match validate_track(&cleaned) {
                Ok(canonical_json) => {
                    return Ok(GeneratedFacialActingResult {
                        track_json: canonical_json,
                        attempts,
                        total_input_tokens: total_in,
                        total_output_tokens: total_out,
                        model_used: self.facial_acting_llm.name().to_string(),
                    });
                }
                Err(e) => last_error = Some(e),
            }
        }

        Err(StudioError {
            stage: "facial-acting".to_string(),
            message: format!(
                "exhausted {attempts} facial acting attempt(s); last error: {}",
                last_error.unwrap_or_else(|| "unknown".to_string())
            ),
        })
    }

    /// Run the in-app Choreography Agent (`slate.choreographer`) to plan actor
    /// blocking, poses, locomotion, and physical prop pickups/carries/releases
    /// with a bounded Rust validation & repair loop.
    pub async fn direct_choreography<F>(
        &self,
        req: &ChoreographyRequest,
        validate_script: F,
    ) -> Result<GeneratedChoreographyResult, StudioError>
    where
        F: Fn(&str) -> Result<String, String>,
    {
        if req.action_brief.trim().is_empty() {
            return Err(StudioError {
                stage: "choreographer".to_string(),
                message: "choreography action_brief must not be empty".to_string(),
            });
        }
        if req.actors.is_empty() {
            return Err(StudioError {
                stage: "choreographer".to_string(),
                message: "choreography requires at least one actor".to_string(),
            });
        }
        let max_repairs = req.max_repair_attempts.min(MAX_STUDIO_REPAIRS_CAP);
        let actors_json = serde_json::to_string_pretty(&req.actors).unwrap_or_default();
        let props_json = serde_json::to_string_pretty(&req.props).unwrap_or_default();
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut attempts = 0usize;
        let mut last_error: Option<String> = None;

        let duration_secs = format_duration_secs(
            (req.frame_end - req.frame_start).max(0) as u64,
            req.fps.max(1),
        );
        for _ in 0..=max_repairs {
            attempts += 1;
            let mut prompt = format!(
                "Choreograph actor movement, posture, prop interactions, and camera staging.\n\
                 shot_id: {}\nfps: {}\nframes: [{}, {}] ({duration_secs}s)\nAction brief: {}\n\
                 Environment: {}\nCamera style: {}\n\
                 Coordination reminders: derive vertical camera targets and reach envelopes from each actor's \
                 physical_summary plus local ground/terrain height; match framing and lens_mm to Camera style \
                 and {} fps; use expressive asymmetric body acting with anticipation -> peak -> settle rhythm \
                 (avoid canned poses or mirror-symmetric arms); use repeated identical cues for holds and \
                 adjacent-frame cues (F-1, F) for motivated hard cuts with varied clear shot_size tokens; \
                 emit ONLY supported ChoreographyScript fields.\n\nActors:\n{}\n\nProps:\n{}",
                req.shot_id,
                req.fps,
                req.frame_start,
                req.frame_end,
                req.action_brief,
                req.environment_notes,
                req.camera_style,
                req.fps,
                actors_json,
                props_json
            );
            if let Some(err) = &last_error {
                prompt.push_str(&build_repair_feedback("choreographer", err));
            }
            let (raw, i, o) = Self::run_isolated_agent(
                self.choreography_llm.clone(),
                "choreographer",
                CHOREOGRAPHY_GUIDE.to_string(),
                prompt,
                Vec::new(),
            )
            .await?;
            total_in += i;
            total_out += o;

            let cleaned = strip_json_fences(&raw);
            match validate_script(&cleaned) {
                Ok(canonical_json) => {
                    return Ok(GeneratedChoreographyResult {
                        script_json: canonical_json,
                        attempts,
                        total_input_tokens: total_in,
                        total_output_tokens: total_out,
                        model_used: self.choreography_llm.name().to_string(),
                    });
                }
                Err(e) => last_error = Some(e),
            }
        }

        Err(StudioError {
            stage: "choreographer".to_string(),
            message: format!(
                "exhausted {attempts} choreography attempt(s); last error: {}",
                last_error.unwrap_or_else(|| "unknown".to_string())
            ),
        })
    }

    /// Run the in-app Procedural Terrain Designer Agent (`slate.terrain-designer`)
    /// to synthesize a validated `slate-terrain-v1` landscape with bounded repair.
    pub async fn design_terrain<F>(
        &self,
        req: &TerrainDesignRequest,
        validate_terrain: F,
    ) -> Result<GeneratedTerrainResult, StudioError>
    where
        F: Fn(&str) -> Result<String, String>,
    {
        if req.prompt.trim().is_empty() {
            return Err(StudioError {
                stage: "terrain-designer".to_string(),
                message: "terrain design prompt must not be empty".to_string(),
            });
        }
        let max_repairs = req.max_repair_attempts.min(MAX_STUDIO_REPAIRS_CAP);
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut attempts = 0usize;
        let mut last_error: Option<String> = None;

        for _ in 0..=max_repairs {
            attempts += 1;
            let mut prompt = format!(
                "Design a procedural outdoor terrain (`slate-terrain-v1`) for this scene.\n\
                 scene_id: {}\nTerrain brief: {}\nLighting mood: {}\nBlocking path hint: {}\nConstraints: {}\n\
                 Coordination reminders: choose landforms driven by the brief (include cliff_edge ONLY if the \
                 brief calls for a drop-off), align clear walkable ground/path and off-path parallax landmarks \
                 with Blocking path hint, tune all 13 biome/scatter/atmosphere hex colors + fog/rim/star_density \
                 strictly to Lighting mood for crisp actor silhouette contrast, and emit ONLY supported TerrainSpec fields.",
                req.scene_id,
                req.prompt,
                req.lighting_mood,
                if req.blocking_path_hint.trim().is_empty() {
                    "No fixed path coordinates supplied; design a brief-appropriate walkable staging route or clearing with clear camera sightlines and off-path depth landmarks.".to_string()
                } else {
                    req.blocking_path_hint.clone()
                },
                if req.constraints.is_empty() {
                    "none".to_string()
                } else {
                    req.constraints.join("; ")
                }
            );
            if let Some(err) = &last_error {
                prompt.push_str(&build_repair_feedback("terrain-designer", err));
            }
            let (raw, i, o) = Self::run_isolated_agent(
                self.scene_llm.clone(),
                "terrain-designer",
                TERRAIN_DESIGN_GUIDE.to_string(),
                prompt,
                Vec::new(),
            )
            .await?;
            total_in += i;
            total_out += o;

            let cleaned = strip_json_fences(&raw);
            match validate_terrain(&cleaned) {
                Ok(canonical_json) => {
                    return Ok(GeneratedTerrainResult {
                        terrain_json: canonical_json,
                        attempts,
                        total_input_tokens: total_in,
                        total_output_tokens: total_out,
                        model_used: self.scene_llm.name().to_string(),
                    });
                }
                Err(e) => last_error = Some(e),
            }
        }

        Err(StudioError {
            stage: "terrain-designer".to_string(),
            message: format!(
                "exhausted {attempts} terrain design attempt(s); last error: {}",
                last_error.unwrap_or_else(|| "unknown".to_string())
            ),
        })
    }
}

/// ADK [`Tool`] exposing the Designer Sub-Agent so a top-level coordinator
/// agent can delegate concept/silhouette studies via OpenAI tool calling.
pub struct DesignSubAgentTool {
    studio: PapercraftStudio,
}

impl DesignSubAgentTool {
    pub fn new(studio: PapercraftStudio) -> Self {
        Self { studio }
    }
}

#[async_trait]
impl Tool for DesignSubAgentTool {
    fn name(&self) -> &str {
        "delegate_papercraft_designer"
    }

    fn description(&self) -> &str {
        "Delegate a prop, character, or environment brief to the independent Papercraft Designer \
         sub-agent to compare silhouettes, set proportions, pivots, focal point, and motion beats."
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": {
                "kind": {"type": "string", "enum": ["prop", "character", "environment"]},
                "prompt": {"type": "string"},
                "style_notes": {"type": "string"}
            },
            "required": ["kind", "prompt"]
        }))
    }

    async fn execute(&self, _ctx: Arc<dyn ToolContext>, args: Value) -> adk_core::Result<Value> {
        let kind = match args["kind"].as_str().unwrap_or("prop") {
            "character" => AssetKind::Character,
            "environment" => AssetKind::Environment,
            _ => AssetKind::Prop,
        };
        let prompt = args["prompt"]
            .as_str()
            .ok_or_else(|| {
                AdkError::new(
                    ErrorComponent::Tool,
                    ErrorCategory::InvalidInput,
                    "papercraft.designer.missing_prompt",
                    "missing required string field 'prompt'",
                )
            })?
            .to_string();
        let mut req = AssetGenerationRequest::new(kind, prompt);
        if let Some(style) = args["style_notes"].as_str() {
            req.style_notes = style.to_string();
        }
        let (study, in_t, out_t) = self.studio.run_design_subagent(&req).await.map_err(|e| {
            AdkError::new(
                ErrorComponent::Tool,
                ErrorCategory::Internal,
                "papercraft.designer.failed",
                e.to_string(),
            )
        })?;
        Ok(json!({
            "design_study": study,
            "usage": {"input_tokens": in_t, "output_tokens": out_t}
        }))
    }
}

/// ADK [`Tool`] exposing the Independent Critic Sub-Agent to a coordinator.
pub struct CriticSubAgentTool {
    studio: PapercraftStudio,
}

impl CriticSubAgentTool {
    pub fn new(studio: PapercraftStudio) -> Self {
        Self { studio }
    }
}

#[async_trait]
impl Tool for CriticSubAgentTool {
    fn name(&self) -> &str {
        "delegate_papercraft_critic"
    }

    fn description(&self) -> &str {
        "Delegate a draft Papercraft specification and orthographic measurements to an \
         independent Critic sub-agent in a fresh session for silhouette and rig review."
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": {
                "kind": {"type": "string", "enum": ["prop", "character", "environment"]},
                "prompt": {"type": "string"},
                "spec_json": {"type": "string"},
                "orthographic_summary": {"type": "string"}
            },
            "required": ["prompt", "spec_json"]
        }))
    }

    async fn execute(&self, _ctx: Arc<dyn ToolContext>, args: Value) -> adk_core::Result<Value> {
        let kind = match args["kind"].as_str().unwrap_or("prop") {
            "character" => AssetKind::Character,
            "environment" => AssetKind::Environment,
            _ => AssetKind::Prop,
        };
        let prompt = args["prompt"].as_str().unwrap_or("").to_string();
        let spec_json = args["spec_json"].as_str().unwrap_or("");
        let ortho = args["orthographic_summary"]
            .as_str()
            .unwrap_or("No orthographic projections supplied.");
        let req = AssetGenerationRequest::new(kind, prompt);
        let (report, in_t, out_t) = self
            .studio
            .run_critic_subagent(&req, spec_json, ortho)
            .await
            .map_err(|e| {
                AdkError::new(
                    ErrorComponent::Tool,
                    ErrorCategory::Internal,
                    "papercraft.critic.failed",
                    e.to_string(),
                )
            })?;
        Ok(json!({
            "critic_report": report,
            "usage": {"input_tokens": in_t, "output_tokens": out_t}
        }))
    }
}

/// ADK [`Tool`] exposing the Human Character Designer Agent
/// (`slate.character-designer`) to a coordinator agent via OpenAI tool calling.
pub struct CharacterDesignSubAgentTool {
    studio: PapercraftStudio,
}

impl CharacterDesignSubAgentTool {
    pub fn new(studio: PapercraftStudio) -> Self {
        Self { studio }
    }
}

#[async_trait]
impl Tool for CharacterDesignSubAgentTool {
    fn name(&self) -> &str {
        "delegate_character_designer"
    }

    fn description(&self) -> &str {
        "Delegate a human character design brief to Slate's Character Designer agent \
         (slate.character-designer) to produce a Papercraft Character Studio settings patch."
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": {
                "prompt": {"type": "string"},
                "style_notes": {"type": "string"},
                "project_cast_context": {"type": "string"}
            },
            "required": ["prompt"]
        }))
    }

    async fn execute(&self, _ctx: Arc<dyn ToolContext>, args: Value) -> adk_core::Result<Value> {
        let prompt = args["prompt"]
            .as_str()
            .ok_or_else(|| {
                AdkError::new(
                    ErrorComponent::Tool,
                    ErrorCategory::InvalidInput,
                    "papercraft.character.missing_prompt",
                    "missing required string field 'prompt'",
                )
            })?
            .to_string();
        let mut req = CharacterDesignRequest::new(prompt);
        if let Some(s) = args["style_notes"].as_str() {
            req.style_notes = s.to_string();
        }
        if let Some(c) = args["project_cast_context"].as_str() {
            req.project_cast_context = c.to_string();
        }
        let res = self
            .studio
            .design_character(&req, |plan| {
                serde_json::to_string(plan).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| {
                AdkError::new(
                    ErrorComponent::Tool,
                    ErrorCategory::Internal,
                    "papercraft.character.failed",
                    e.to_string(),
                )
            })?;
        Ok(json!({
            "character_plan": res.plan,
            "usage": {"input_tokens": res.total_input_tokens, "output_tokens": res.total_output_tokens}
        }))
    }
}

/// ADK [`Tool`] exposing the Facial Acting Director Agent
/// (`slate.facial-acting`) to a coordinator agent.
pub struct FacialActingSubAgentTool {
    studio: PapercraftStudio,
}

impl FacialActingSubAgentTool {
    pub fn new(studio: PapercraftStudio) -> Self {
        Self { studio }
    }
}

#[async_trait]
impl Tool for FacialActingSubAgentTool {
    fn name(&self) -> &str {
        "delegate_facial_acting"
    }

    fn description(&self) -> &str {
        "Delegate a shot facial performance brief to Slate's Facial Acting Director agent \
         (slate.facial-acting) to generate a timed 52-channel Apple ARKit expression track."
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": {
                "character_id": {"type": "string"},
                "shot_id": {"type": "string"},
                "fps": {"type": "integer"},
                "duration_frames": {"type": "integer"},
                "performance_brief": {"type": "string"}
            },
            "required": ["character_id", "shot_id", "duration_frames", "performance_brief"]
        }))
    }

    async fn execute(&self, _ctx: Arc<dyn ToolContext>, args: Value) -> adk_core::Result<Value> {
        let req = FacialActingRequest {
            character_id: args["character_id"]
                .as_str()
                .unwrap_or("char:lead")
                .to_string(),
            character_summary: args["character_summary"]
                .as_str()
                .unwrap_or("Standard stylized human portrait rig")
                .to_string(),
            shot_id: args["shot_id"].as_str().unwrap_or("shot-01").to_string(),
            fps: args["fps"].as_u64().unwrap_or(24) as u32,
            duration_frames: args["duration_frames"].as_u64().unwrap_or(72) as u32,
            performance_brief: args["performance_brief"].as_str().unwrap_or("").to_string(),
            dialogue_lines: Vec::new(),
            max_repair_attempts: 1,
        };
        let res = self
            .studio
            .direct_facial_acting(&req, |raw| {
                let parsed: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
                serde_json::to_string(&parsed).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| {
                AdkError::new(
                    ErrorComponent::Tool,
                    ErrorCategory::Internal,
                    "papercraft.facial.failed",
                    e.to_string(),
                )
            })?;
        Ok(json!({
            "track_json": res.track_json,
            "usage": {"input_tokens": res.total_input_tokens, "output_tokens": res.total_output_tokens}
        }))
    }
}

/// ADK [`Tool`] exposing the Choreography Agent (`slate.choreographer`) to a
/// coordinator agent.
pub struct ChoreographySubAgentTool {
    studio: PapercraftStudio,
}

impl ChoreographySubAgentTool {
    pub fn new(studio: PapercraftStudio) -> Self {
        Self { studio }
    }
}

#[async_trait]
impl Tool for ChoreographySubAgentTool {
    fn name(&self) -> &str {
        "delegate_choreographer"
    }

    fn description(&self) -> &str {
        "Delegate actor blocking, movement, and physical prop pickup/carry/place choreography \
         to Slate's Choreography agent (slate.choreographer)."
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": {
                "shot_id": {"type": "string"},
                "fps": {"type": "integer"},
                "frame_start": {"type": "integer"},
                "frame_end": {"type": "integer"},
                "action_brief": {"type": "string"},
                "actor_id": {"type": "string"}
            },
            "required": ["shot_id", "frame_end", "action_brief"]
        }))
    }

    async fn execute(&self, _ctx: Arc<dyn ToolContext>, args: Value) -> adk_core::Result<Value> {
        let actor_id = args["actor_id"].as_str().unwrap_or("char:lead").to_string();
        let req = ChoreographyRequest {
            shot_id: args["shot_id"].as_str().unwrap_or("shot-01").to_string(),
            fps: args["fps"].as_u64().unwrap_or(24) as u32,
            frame_start: args["frame_start"].as_i64().unwrap_or(0),
            frame_end: args["frame_end"].as_i64().unwrap_or(96),
            action_brief: args["action_brief"].as_str().unwrap_or("").to_string(),
            actors: vec![ChoreographyActorSummary {
                actor_id,
                name: "Lead".to_string(),
                physical_summary: "Standard stylized human".to_string(),
                starting_position: [0.0, 0.0, 0.0],
            }],
            props: Vec::new(),
            environment_notes: "Open studio floor at y=0".to_string(),
            camera_style: "Match project aspect ratio; varied motivated framing".to_string(),
            max_repair_attempts: 1,
        };
        let res = self
            .studio
            .direct_choreography(&req, |raw| {
                let parsed: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
                serde_json::to_string(&parsed).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| {
                AdkError::new(
                    ErrorComponent::Tool,
                    ErrorCategory::Internal,
                    "papercraft.choreography.failed",
                    e.to_string(),
                )
            })?;
        Ok(json!({
            "script_json": res.script_json,
            "usage": {"input_tokens": res.total_input_tokens, "output_tokens": res.total_output_tokens}
        }))
    }
}

fn push_unique(list: &mut Vec<String>, model: &str) {
    if !list.iter().any(|m| m == model) {
        list.push(model.to_string());
    }
}

fn format_aspect_summary(width_px: u32, height_px: u32) -> String {
    if width_px == 0 || height_px == 0 {
        return "aspect unspecified".to_string();
    }
    let ratio = width_px as f32 / height_px as f32;
    let label = if (ratio - 16.0 / 9.0).abs() < 0.06 {
        "16:9 widescreen landscape"
    } else if (ratio - 9.0 / 16.0).abs() < 0.04 {
        "9:16 vertical portrait"
    } else if (ratio - 1.0).abs() < 0.05 {
        "1:1 square"
    } else if (ratio - 4.0 / 3.0).abs() < 0.06 {
        "4:3 landscape"
    } else if (ratio - 3.0 / 4.0).abs() < 0.05 {
        "3:4 portrait"
    } else if ratio > 2.1 {
        "ultrawide scope landscape"
    } else if ratio > 1.05 {
        "landscape"
    } else {
        "vertical portrait"
    };
    format!("{label}, aspect {ratio:.2}:1")
}

fn format_duration_secs(frames: u64, fps: u32) -> String {
    let secs = frames as f64 / f64::from(fps.max(1));
    format!("{secs:.2}")
}

fn build_repair_feedback(role: &str, validation_error: &str) -> String {
    let err_lower = validation_error.to_ascii_lowercase();
    let mut hints: Vec<&'static str> = Vec::new();

    if err_lower.contains("parse") || err_lower.contains("json") || err_lower.contains("expected") {
        hints.push(
            "Return strictly valid raw JSON with no Markdown fences, comments, or trailing commas, \
             and use only exact supported field names and value types.",
        );
    }
    if err_lower.contains("unknown") {
        hints.push(
            "Remove every unsupported or misspelled key/channel/reference and keep ONLY exact \
             schema-supported names from the system guide and supplied inputs.",
        );
    }
    if err_lower.contains("hex") || err_lower.contains("color") || err_lower.contains("#rrggbb") {
        hints.push("Format every color strictly as a 7-character `#RRGGBB` hex string.");
    }
    if err_lower.contains("ascending")
        || err_lower.contains("outside")
        || err_lower.contains("frame")
    {
        hints.push(
            "Keep all frame numbers as strictly ascending integers inside the requested frame range \
             (for motivated hard camera cuts, use adjacent frames F-1 and F — never duplicate frames).",
        );
    }
    if err_lower.contains("hold") || err_lower.contains("hand") {
        hints.push(
            "Ensure one actor never holds two different props on overlapping hands/frames; insert a \
             `release` phase before grasping another prop or switch to a free hand.",
        );
    }
    if err_lower.contains("mouthclose")
        || err_lower.contains("tongueout")
        || err_lower.contains("eyeblink")
        || err_lower.contains("eyewide")
        || err_lower.contains("conflict")
    {
        hints.push(
            "Resolve mutually exclusive ARKit channels on the same beat (never pair mouthClose>0.70 \
             with tongueOut>0.45, or eyeBlink*>0.85 with eyeWide*>0.50 on the same eye).",
        );
    }
    if err_lower.contains("ground") || err_lower.contains("y=") || err_lower.contains("below") {
        hints.push(
            "Keep actor floor waypoints at y >= 0.0 (use y = 0.0 on ground or procedural terrain).",
        );
    }
    if err_lower.contains("lens") {
        hints.push("Keep every camera `lens_mm` finite within 12.0..=200.0.");
    }

    let role_reminder = match role {
        "character-designer" => {
            "Verify every `settings_patch` key is one of the 167 valid studio parameters (no `hairBase`, \
             `curlType`, `jacket`, `hat`, etc.), numbers are in 0..=100, and `text` is <= 32 chars."
        }
        "facial-acting" => {
            "Verify every `expression` key is an exact 52-ARKit channel name in 0.0..=1.0, `head_stretch` \
             is in -0.10..=0.14, and `easing` is one of linear|ease_in_out|snap|hold."
        }
        "choreographer" => {
            "Verify actor/prop IDs match the supplied catalog, actions are exact PascalCase tokens, \
             `pose_offsets` uses only the 14 supported keys, and `camera_cues` uses only exact CameraBeat keys."
        }
        "terrain-designer" => {
            "Verify `format` is `slate-terrain-v1`, `noise_layers` <= 8, `features` <= 32 with only the \
             8 valid feature kinds and bounds, and all 13 biome/scatter/atmosphere colors are `#RRGGBB`."
        }
        "papercraft-scene-director" => {
            "Verify every `asset_id` and `active_clip` exists in Available Papercraft assets, light `kind` \
             is `point` or `directional`, track `path` is `position`|`rotation`|`scale`, and no extra fields exist."
        }
        _ => {
            "Verify exactly one root (`parent: null`), valid lowercase shapes, positive sizes, valid UV \
             islands, and strictly ascending clip keys from 0.0 to exact `duration`."
        }
    };

    let mut out = format!(
        "\n\nREPAIR REQUIRED — the previous {role} output failed Rust validation:\n\
         Validation error: {validation_error}\n\
         Actionable fix guidance:\n\
         - {role_reminder}\n"
    );
    for hint in hints {
        out.push_str(&format!("- {hint}\n"));
    }
    out.push_str(
        "- Preserve the full creative brief, art direction, contrast, and cross-agent coupling while \
         fixing the exact defect (do NOT collapse into a minimal or generic fallback).\n\
         Return ONLY the corrected raw JSON object.",
    );
    out
}

/// Strip optional Markdown code fences (` ```json ... ``` `) around a JSON reply.
pub fn strip_json_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let after_lang = match after_open.find('\n') {
            Some(nl) => &after_open[nl + 1..],
            None => after_open,
        };
        if let Some(end) = after_lang.rfind("```") {
            return after_lang[..end].trim().to_string();
        }
    }
    trimmed.to_string()
}
