//! Papercraft Character Studio (`papercraft-character-v1`) data model,
//! deterministic randomizer/shuffler, 52-channel Apple ARKit facial acting
//! timeline, and physical actor/object choreography scripts.
//!
//! Mirrors `viewer/papercraft/studio/design.mjs`, `expressions.mjs`, and
//! `motion.mjs` exactly so Rust validation, AI agents, CLI commands, and the
//! Three.js Web Studio share one single source of truth.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Format tag for Papercraft Character Studio JSON exports.
pub const CHARACTER_FORMAT_V1: &str = "papercraft-character-v1";

/// Default skin palette swatches (matches `design.mjs`).
pub const SKIN_PALETTE: &[&str] = &[
    "#ffdbbd", "#f4bd91", "#e79b6a", "#cd8052", "#a86240", "#81452f", "#573021", "#392623",
];

/// Default hair/iris/frame palette swatches (matches `design.mjs`).
pub const HAIR_PALETTE: &[&str] = &[
    "#201a24", "#422631", "#693d2d", "#ae5031", "#d5894c", "#f6d491", "#c5adf3", "#de648a",
];

/// Default cloth/garment/shoe palette swatches (matches `design.mjs`).
pub const CLOTH_PALETTE: &[&str] = &[
    "#ffb937", "#fa674b", "#f699b0", "#a489e7", "#4774cd", "#329b91", "#273855", "#fff4d8",
];

/// Random character names used by `app.mjs`.
pub const RANDOM_CHARACTER_NAMES: &[&str] = &[
    "Pip", "Lou", "Kai", "Remy", "Coco", "Ari", "Ziggy", "Sunny", "Indy", "Nico", "Juno", "Emi",
];

/// Random sweater lettering phrases used by `design.mjs`.
pub const RANDOM_SHIRT_TEXTS: &[&str] = &[
    "SUN CLUB", "LOCAL", "STUDIO", "HEY!", "", "1998", "GOOD DAY", "Nº 07",
];

/// All 52 Apple ARKit blend shape channels supported by the 8,005-vertex
/// portrait master mesh (`viewer/papercraft/studio/expressions.mjs`).
/// Left is performer's left (+X), Right is performer's right (-X).
pub const ARKIT_CHANNELS: &[&str] = &[
    // Jaw and tongue (5)
    "jawOpen",
    "jawForward",
    "jawLeft",
    "jawRight",
    "tongueOut",
    // Brows (5)
    "browInnerUp",
    "browOuterUpLeft",
    "browOuterUpRight",
    "browDownLeft",
    "browDownRight",
    // Lids (6)
    "eyeBlinkLeft",
    "eyeBlinkRight",
    "eyeSquintLeft",
    "eyeSquintRight",
    "eyeWideLeft",
    "eyeWideRight",
    // Gaze (8)
    "eyeLookUpLeft",
    "eyeLookUpRight",
    "eyeLookDownLeft",
    "eyeLookDownRight",
    "eyeLookInLeft",
    "eyeLookInRight",
    "eyeLookOutLeft",
    "eyeLookOutRight",
    // Cheeks and nose (5)
    "cheekPuff",
    "cheekSquintLeft",
    "cheekSquintRight",
    "noseSneerLeft",
    "noseSneerRight",
    // Smile and frown (10)
    "mouthSmileLeft",
    "mouthSmileRight",
    "mouthFrownLeft",
    "mouthFrownRight",
    "mouthDimpleLeft",
    "mouthDimpleRight",
    "mouthStretchLeft",
    "mouthStretchRight",
    "mouthPressLeft",
    "mouthPressRight",
    // Speech (13)
    "mouthClose",
    "mouthFunnel",
    "mouthPucker",
    "mouthLeft",
    "mouthRight",
    "mouthRollLower",
    "mouthRollUpper",
    "mouthShrugLower",
    "mouthShrugUpper",
    "mouthUpperUpLeft",
    "mouthUpperUpRight",
    "mouthLowerDownLeft",
    "mouthLowerDownRight",
];

/// Built-in full-body action loops supported by `viewer/papercraft/studio/motion.mjs`.
pub const CHARACTER_ACTION_NAMES: &[&str] = &[
    "Idle", "Wave", "Walk", "Run", "Dance", "Jump", "Curious", "Story", "Gasp", "Wink",
];

/// Error returned when validating a character spec, facial acting track, or
/// choreography script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharacterValidationError(pub String);

impl fmt::Display for CharacterValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CharacterValidationError {}

/// Field kind for the 167 character studio parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharacterFieldKind {
    Range,
    Color(&'static [&'static str]),
    Text,
}

/// Metadata descriptor for one Character Studio parameter.
#[derive(Clone, Copy, Debug)]
pub struct CharacterFieldMeta {
    pub key: &'static str,
    pub section: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub kind: CharacterFieldKind,
    pub default_num: f64,
    pub default_str: &'static str,
}

const fn range_field(
    key: &'static str,
    section: &'static str,
    group: &'static str,
    label: &'static str,
    default_num: f64,
) -> CharacterFieldMeta {
    CharacterFieldMeta {
        key,
        section,
        group,
        label,
        kind: CharacterFieldKind::Range,
        default_num,
        default_str: "",
    }
}

const fn color_field(
    key: &'static str,
    section: &'static str,
    group: &'static str,
    label: &'static str,
    default_str: &'static str,
    palette: &'static [&'static str],
) -> CharacterFieldMeta {
    CharacterFieldMeta {
        key,
        section,
        group,
        label,
        kind: CharacterFieldKind::Color(palette),
        default_num: 0.0,
        default_str,
    }
}

const fn text_field(
    key: &'static str,
    section: &'static str,
    group: &'static str,
    label: &'static str,
    default_str: &'static str,
) -> CharacterFieldMeta {
    CharacterFieldMeta {
        key,
        section,
        group,
        label,
        kind: CharacterFieldKind::Text,
        default_num: 0.0,
        default_str,
    }
}

/// Complete catalog of all 167 editable Character Studio parameters in exact
/// `design.mjs` order.
pub const CHARACTER_FIELDS: &[CharacterFieldMeta] = &[
    // Body -> Shape (11)
    range_field("height", "Body", "Shape", "Height", 46.0),
    range_field("head", "Body", "Shape", "Head size", 58.0),
    range_field("build", "Body", "Shape", "Build", 46.0),
    range_field("shoulders", "Body", "Shape", "Shoulder width", 50.0),
    range_field("legs", "Body", "Shape", "Leg length", 44.0),
    range_field("calf", "Body", "Shape", "Calf fullness", 39.0),
    range_field("arms", "Body", "Shape", "Arm length", 49.0),
    range_field("hands", "Body", "Shape", "Hand size", 48.0),
    range_field("palm", "Body", "Shape", "Palm width", 50.0),
    range_field("thumb", "Body", "Shape", "Thumb spread", 43.0),
    range_field("grip", "Body", "Shape", "Finger curl", 32.0),
    // Body -> Skin (3)
    color_field("skin", "Body", "Skin", "Skin tone", "#e79b6a", SKIN_PALETTE),
    range_field("blush", "Body", "Skin", "Rosy cheeks", 50.0),
    range_field("freckles", "Body", "Skin", "Freckles", 44.0),
    // Body -> Stance (4)
    range_field("stance", "Body", "Stance", "Foot spacing", 52.0),
    range_field("toe", "Body", "Stance", "Toe angle", 42.0),
    range_field("armAngle", "Body", "Stance", "Arm spread", 22.0),
    range_field("tilt", "Body", "Stance", "Head tilt", 45.0),
    // Face -> Contours (5)
    range_field("width", "Face", "Contours", "Face width", 52.0),
    range_field("jaw", "Face", "Contours", "Jaw fullness", 56.0),
    range_field("chin", "Face", "Contours", "Chin length", 50.0),
    range_field("ears", "Face", "Contours", "Ear size", 50.0),
    range_field("earring", "Face", "Contours", "Earrings", 0.0),
    // Face -> Eyes (13)
    color_field("iris", "Face", "Eyes", "Iris", "#553325", HAIR_PALETTE),
    range_field("eyeSize", "Face", "Eyes", "Eye size", 53.0),
    range_field("eyeHeight", "Face", "Eyes", "Eye height", 47.0),
    range_field("gap", "Face", "Eyes", "Spacing", 48.0),
    range_field("lid", "Face", "Eyes", "Openness", 65.0),
    range_field("slant", "Face", "Eyes", "Outer tilt", 49.0),
    range_field("irisSize", "Face", "Eyes", "Iris size", 68.0),
    range_field("pupil", "Face", "Eyes", "Pupil size", 60.0),
    range_field("lash", "Face", "Eyes", "Lash weight", 35.0),
    range_field("brow", "Face", "Eyes", "Brow thickness", 45.0),
    range_field("arch", "Face", "Eyes", "Brow arch", 58.0),
    range_field("browTilt", "Face", "Eyes", "Brow angle", 53.0),
    range_field("browY", "Face", "Eyes", "Brow lift", 50.0),
    // Face -> Nose (5)
    range_field("nose", "Face", "Nose", "Width", 40.0),
    range_field("bridge", "Face", "Nose", "Length", 36.0),
    range_field("tip", "Face", "Nose", "Projection", 36.0),
    range_field("wings", "Face", "Nose", "Nostril width", 47.0),
    range_field("noseY", "Face", "Nose", "Placement", 46.0),
    // Face -> Mouth (5)
    range_field("smile", "Face", "Mouth", "Smile", 78.0),
    range_field("mouth", "Face", "Mouth", "Width", 46.0),
    range_field("mouthY", "Face", "Mouth", "Placement", 48.0),
    range_field("open", "Face", "Mouth", "Openness", 8.0),
    range_field("lip", "Face", "Mouth", "Lip thickness", 38.0),
    // Face -> Glasses (4)
    range_field("frames", "Face", "Glasses", "Frame weight", 0.0),
    range_field("lens", "Face", "Glasses", "Lens size", 51.0),
    range_field("square", "Face", "Glasses", "Squareness", 40.0),
    color_field(
        "frameColor",
        "Face",
        "Glasses",
        "Frames",
        "#352539",
        HAIR_PALETTE,
    ),
    // Hair -> Hair (13)
    color_field(
        "hair",
        "Hair",
        "Hair",
        "Hair color",
        "#502d26",
        HAIR_PALETTE,
    ),
    range_field("length", "Hair", "Hair", "Length", 21.0),
    range_field("volume", "Hair", "Hair", "Volume", 57.0),
    range_field("curl", "Hair", "Hair", "Curl", 39.0),
    range_field("waves", "Hair", "Hair", "Wave frequency", 46.0),
    range_field("sweep", "Hair", "Hair", "Sweep", 84.0),
    range_field("part", "Hair", "Hair", "Part position", 28.0),
    range_field("bangs", "Hair", "Hair", "Fringe", 51.0),
    range_field("density", "Hair", "Hair", "Strand grouping", 55.0),
    range_field("taper", "Hair", "Hair", "Tip taper", 66.0),
    range_field("rough", "Hair", "Hair", "Tousle", 60.0),
    range_field("shine", "Hair", "Hair", "Highlights", 53.0),
    range_field("seed", "Hair", "Hair", "Growth seed", 34.0),
    // Hair -> Facial hair (2)
    range_field("beard", "Hair", "Facial hair", "Beard length", 0.0),
    range_field("stache", "Hair", "Facial hair", "Moustache", 0.0),
    // Outfit -> Top (11)
    color_field("shirt", "Outfit", "Top", "Fabric", "#ffad22", CLOTH_PALETTE),
    color_field(
        "shirt2",
        "Outfit",
        "Top",
        "Gradient end",
        "#ef672c",
        CLOTH_PALETTE,
    ),
    range_field("gradient", "Outfit", "Top", "Gradient", 44.0),
    range_field("fit", "Outfit", "Top", "Oversize", 50.0),
    range_field("hem", "Outfit", "Top", "Shirt length", 48.0),
    range_field("sleeve", "Outfit", "Top", "Sleeve length", 94.0),
    range_field("collar", "Outfit", "Top", "Collar height", 35.0),
    range_field("stripe", "Outfit", "Top", "Cuff stripes", 66.0),
    range_field("hood", "Outfit", "Top", "Hood volume", 0.0),
    range_field("zip", "Outfit", "Top", "Front zipper", 0.0),
    range_field("pocket", "Outfit", "Top", "Pouch pocket", 0.0),
    // Outfit -> Print (9)
    text_field("text", "Outfit", "Print", "Lettering", "SUN CLUB"),
    color_field("ink", "Outfit", "Print", "Ink", "#512d31", CLOTH_PALETTE),
    range_field("typeSize", "Outfit", "Print", "Text size", 60.0),
    range_field("printY", "Outfit", "Print", "Placement", 48.0),
    range_field("emblem", "Outfit", "Print", "Sun graphic", 72.0),
    range_field("pattern", "Outfit", "Print", "Pattern coverage", 0.0),
    range_field("repeat", "Outfit", "Print", "Repeat density", 47.0),
    range_field("angle", "Outfit", "Print", "Stripe angle", 50.0),
    range_field("dots", "Outfit", "Print", "Stripes to dots", 0.0),
    // Outfit -> Pants (6)
    color_field(
        "pants",
        "Outfit",
        "Pants",
        "Fabric",
        "#354d70",
        CLOTH_PALETTE,
    ),
    range_field("baggy", "Outfit", "Pants", "Leg width", 52.0),
    range_field("shorts", "Outfit", "Pants", "Shorten legs", 5.0),
    range_field("cuff", "Outfit", "Pants", "Rolled cuffs", 46.0),
    range_field("skirt", "Outfit", "Pants", "Skirt length", 0.0),
    range_field("flare", "Outfit", "Pants", "Skirt flare", 55.0),
    // Shoes -> Sneakers (9)
    color_field(
        "shoe",
        "Shoes",
        "Sneakers",
        "Uppers",
        "#fcf0d7",
        CLOTH_PALETTE,
    ),
    color_field(
        "accent",
        "Shoes",
        "Sneakers",
        "Panels",
        "#ed5937",
        CLOTH_PALETTE,
    ),
    color_field(
        "sole",
        "Shoes",
        "Sneakers",
        "Soles",
        "#ffe7bf",
        CLOTH_PALETTE,
    ),
    range_field("feet", "Shoes", "Sneakers", "Shoe size", 51.0),
    range_field("high", "Shoes", "Sneakers", "High tops", 23.0),
    range_field("soleHeight", "Shoes", "Sneakers", "Sole thickness", 42.0),
    range_field("toeBox", "Shoes", "Sneakers", "Toe roundness", 60.0),
    range_field("trim", "Shoes", "Sneakers", "Side stripes", 63.0),
    range_field("laces", "Shoes", "Sneakers", "Lace count", 56.0),
    // Shoes -> Socks (3)
    color_field("sock", "Shoes", "Socks", "Socks", "#fff7dc", CLOTH_PALETTE),
    range_field("sockH", "Shoes", "Socks", "Sock height", 51.0),
    range_field("sockBands", "Shoes", "Socks", "Stripes", 72.0),
    // Acting -> Head shape (2)
    range_field("stretch", "Acting", "Head shape", "Stretch", 0.0),
    range_field("squash", "Acting", "Head shape", "Squash", 0.0),
    // Acting -> 52 ARKit channels
    range_field("jawOpen", "Acting", "Jaw and tongue", "Jaw Open", 0.0),
    range_field("jawForward", "Acting", "Jaw and tongue", "Jaw Forward", 0.0),
    range_field("jawLeft", "Acting", "Jaw and tongue", "Jaw · L", 0.0),
    range_field("jawRight", "Acting", "Jaw and tongue", "Jaw · R", 0.0),
    range_field("tongueOut", "Acting", "Jaw and tongue", "Tongue Out", 0.0),
    range_field("browInnerUp", "Acting", "Brows", "Brow Inner Up", 0.0),
    range_field(
        "browOuterUpLeft",
        "Acting",
        "Brows",
        "Brow Outer Up · L",
        0.0,
    ),
    range_field(
        "browOuterUpRight",
        "Acting",
        "Brows",
        "Brow Outer Up · R",
        0.0,
    ),
    range_field("browDownLeft", "Acting", "Brows", "Brow Down · L", 0.0),
    range_field("browDownRight", "Acting", "Brows", "Brow Down · R", 0.0),
    range_field("eyeBlinkLeft", "Acting", "Lids", "Eye Blink · L", 0.0),
    range_field("eyeBlinkRight", "Acting", "Lids", "Eye Blink · R", 0.0),
    range_field("eyeSquintLeft", "Acting", "Lids", "Eye Squint · L", 0.0),
    range_field("eyeSquintRight", "Acting", "Lids", "Eye Squint · R", 0.0),
    range_field("eyeWideLeft", "Acting", "Lids", "Eye Wide · L", 0.0),
    range_field("eyeWideRight", "Acting", "Lids", "Eye Wide · R", 0.0),
    range_field("eyeLookUpLeft", "Acting", "Gaze", "Eye Look Up · L", 0.0),
    range_field("eyeLookUpRight", "Acting", "Gaze", "Eye Look Up · R", 0.0),
    range_field(
        "eyeLookDownLeft",
        "Acting",
        "Gaze",
        "Eye Look Down · L",
        0.0,
    ),
    range_field(
        "eyeLookDownRight",
        "Acting",
        "Gaze",
        "Eye Look Down · R",
        0.0,
    ),
    range_field("eyeLookInLeft", "Acting", "Gaze", "Eye Look In · L", 0.0),
    range_field("eyeLookInRight", "Acting", "Gaze", "Eye Look In · R", 0.0),
    range_field("eyeLookOutLeft", "Acting", "Gaze", "Eye Look Out · L", 0.0),
    range_field("eyeLookOutRight", "Acting", "Gaze", "Eye Look Out · R", 0.0),
    range_field("cheekPuff", "Acting", "Cheeks and nose", "Cheek Puff", 0.0),
    range_field(
        "cheekSquintLeft",
        "Acting",
        "Cheeks and nose",
        "Cheek Squint · L",
        0.0,
    ),
    range_field(
        "cheekSquintRight",
        "Acting",
        "Cheeks and nose",
        "Cheek Squint · R",
        0.0,
    ),
    range_field(
        "noseSneerLeft",
        "Acting",
        "Cheeks and nose",
        "Nose Sneer · L",
        0.0,
    ),
    range_field(
        "noseSneerRight",
        "Acting",
        "Cheeks and nose",
        "Nose Sneer · R",
        0.0,
    ),
    range_field(
        "mouthSmileLeft",
        "Acting",
        "Smile and frown",
        "Mouth Smile · L",
        0.0,
    ),
    range_field(
        "mouthSmileRight",
        "Acting",
        "Smile and frown",
        "Mouth Smile · R",
        0.0,
    ),
    range_field(
        "mouthFrownLeft",
        "Acting",
        "Smile and frown",
        "Mouth Frown · L",
        0.0,
    ),
    range_field(
        "mouthFrownRight",
        "Acting",
        "Smile and frown",
        "Mouth Frown · R",
        0.0,
    ),
    range_field(
        "mouthDimpleLeft",
        "Acting",
        "Smile and frown",
        "Mouth Dimple · L",
        0.0,
    ),
    range_field(
        "mouthDimpleRight",
        "Acting",
        "Smile and frown",
        "Mouth Dimple · R",
        0.0,
    ),
    range_field(
        "mouthStretchLeft",
        "Acting",
        "Smile and frown",
        "Mouth Stretch · L",
        0.0,
    ),
    range_field(
        "mouthStretchRight",
        "Acting",
        "Smile and frown",
        "Mouth Stretch · R",
        0.0,
    ),
    range_field(
        "mouthPressLeft",
        "Acting",
        "Smile and frown",
        "Mouth Press · L",
        0.0,
    ),
    range_field(
        "mouthPressRight",
        "Acting",
        "Smile and frown",
        "Mouth Press · R",
        0.0,
    ),
    range_field("mouthClose", "Acting", "Speech", "Mouth Close", 0.0),
    range_field("mouthFunnel", "Acting", "Speech", "Mouth Funnel", 0.0),
    range_field("mouthPucker", "Acting", "Speech", "Mouth Pucker", 0.0),
    range_field("mouthLeft", "Acting", "Speech", "Mouth · L", 0.0),
    range_field("mouthRight", "Acting", "Speech", "Mouth · R", 0.0),
    range_field(
        "mouthRollLower",
        "Acting",
        "Speech",
        "Mouth Roll Lower",
        0.0,
    ),
    range_field(
        "mouthRollUpper",
        "Acting",
        "Speech",
        "Mouth Roll Upper",
        0.0,
    ),
    range_field(
        "mouthShrugLower",
        "Acting",
        "Speech",
        "Mouth Shrug Lower",
        0.0,
    ),
    range_field(
        "mouthShrugUpper",
        "Acting",
        "Speech",
        "Mouth Shrug Upper",
        0.0,
    ),
    range_field(
        "mouthUpperUpLeft",
        "Acting",
        "Speech",
        "Mouth Upper Up · L",
        0.0,
    ),
    range_field(
        "mouthUpperUpRight",
        "Acting",
        "Speech",
        "Mouth Upper Up · R",
        0.0,
    ),
    range_field(
        "mouthLowerDownLeft",
        "Acting",
        "Speech",
        "Mouth Lower Down · L",
        0.0,
    ),
    range_field(
        "mouthLowerDownRight",
        "Acting",
        "Speech",
        "Mouth Lower Down · R",
        0.0,
    ),
    // Motion -> Performance (6)
    range_field("speed", "Motion", "Performance", "Playback speed", 45.0),
    range_field("energy", "Motion", "Performance", "Energy", 56.0),
    range_field("bounce", "Motion", "Performance", "Bounce", 50.0),
    range_field("swing", "Motion", "Performance", "Arm swing", 55.0),
    range_field("lean", "Motion", "Performance", "Forward lean", 49.0),
    range_field("nod", "Motion", "Performance", "Head movement", 44.0),
    // Motion -> Spontaneous gestures (4)
    range_field(
        "chance",
        "Motion",
        "Spontaneous gestures",
        "Frequency",
        44.0,
    ),
    range_field(
        "look",
        "Motion",
        "Spontaneous gestures",
        "Looking around",
        56.0,
    ),
    range_field(
        "blink",
        "Motion",
        "Spontaneous gestures",
        "Blink rate",
        50.0,
    ),
    range_field(
        "motionSeed",
        "Motion",
        "Spontaneous gestures",
        "Behavior seed",
        31.0,
    ),
];

/// Exact 32-bit LCG matching `rng(seed)` in `viewer/papercraft/studio/design.mjs`.
#[derive(Clone, Debug)]
pub struct StudioRng {
    state: u32,
}

impl StudioRng {
    pub fn new(seed: f64) -> Self {
        let initial = (seed * 1009.0).floor() as i64 + 13;
        Self {
            state: initial as u32,
        }
    }

    pub fn next_f64(&mut self) -> f64 {
        self.state = self
            .state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        f64::from(self.state) / 4_294_967_296.0
    }

    pub fn range_i64(&mut self, a: i64, b: i64) -> i64 {
        let v = a as f64 + (b - a) as f64 * self.next_f64();
        (v + 0.5).floor() as i64
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = ((self.next_f64() * items.len() as f64).floor() as usize).min(items.len() - 1);
        &items[idx]
    }
}

/// Complete editable human character specification (`papercraft-character-v1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PapercraftCharacterSpec {
    #[serde(default = "default_character_format")]
    pub format: String,
    #[serde(default = "default_character_name")]
    pub name: String,
    #[serde(default = "default_character_settings_map")]
    pub settings: Map<String, Value>,
}

fn default_character_format() -> String {
    CHARACTER_FORMAT_V1.to_string()
}

fn default_character_name() -> String {
    "Milo".to_string()
}

/// Return the default 167-parameter Character Studio settings map (Milo).
pub fn default_character_settings_map() -> Map<String, Value> {
    let mut map = Map::new();
    for field in CHARACTER_FIELDS {
        let val = match field.kind {
            CharacterFieldKind::Range => Value::from(field.default_num as i64),
            CharacterFieldKind::Color(_) | CharacterFieldKind::Text => {
                Value::String(field.default_str.to_string())
            }
        };
        map.insert(field.key.to_string(), val);
    }
    map
}

impl Default for PapercraftCharacterSpec {
    fn default() -> Self {
        Self {
            format: CHARACTER_FORMAT_V1.to_string(),
            name: "Milo".to_string(),
            settings: default_character_settings_map(),
        }
    }
}

impl PapercraftCharacterSpec {
    /// Validate and normalize raw `papercraft-character-v1` settings, filling
    /// missing keys with exact studio defaults and rejecting invalid types,
    /// colors, or out-of-range numbers. Matches `normalize()` in `design.mjs`.
    pub fn normalize(self) -> Result<Self, CharacterValidationError> {
        if self.format != CHARACTER_FORMAT_V1 {
            return Err(CharacterValidationError(format!(
                "unsupported character format {:?} (expected {CHARACTER_FORMAT_V1:?})",
                self.format
            )));
        }
        let name = self.name.trim();
        if name.is_empty() {
            return Err(CharacterValidationError(
                "character name must not be empty".to_string(),
            ));
        }
        let clean_name: String = name.chars().take(24).collect();
        let normalized = normalize_settings_map(&self.settings, false)?;
        Ok(Self {
            format: CHARACTER_FORMAT_V1.to_string(),
            name: clean_name,
            settings: normalized,
        })
    }

    /// Strict normalization that also rejects unknown keys (used when
    /// validating AI Character Designer outputs so typos get caught and
    /// repaired immediately).
    pub fn normalize_strict(self) -> Result<Self, CharacterValidationError> {
        if self.format != CHARACTER_FORMAT_V1 {
            return Err(CharacterValidationError(format!(
                "unsupported character format {:?} (expected {CHARACTER_FORMAT_V1:?})",
                self.format
            )));
        }
        let name = self.name.trim();
        if name.is_empty() {
            return Err(CharacterValidationError(
                "character name must not be empty".to_string(),
            ));
        }
        let clean_name: String = name.chars().take(24).collect();
        let normalized = normalize_settings_map(&self.settings, true)?;
        Ok(Self {
            format: CHARACTER_FORMAT_V1.to_string(),
            name: clean_name,
            settings: normalized,
        })
    }

    /// Apply a partial settings patch on top of this character (filling
    /// unchanged fields from `self`), strictly rejecting unknown or invalid
    /// keys. Makes it effortless for AI agents to specify only expressive
    /// non-default parameters!
    pub fn apply_patch(
        &self,
        new_name: Option<&str>,
        patch: &Map<String, Value>,
    ) -> Result<Self, CharacterValidationError> {
        let valid_keys: BTreeSet<&str> = CHARACTER_FIELDS.iter().map(|f| f.key).collect();
        for key in patch.keys() {
            if !valid_keys.contains(key.as_str()) {
                return Err(CharacterValidationError(format!(
                    "unknown character setting key: {key}"
                )));
            }
        }
        let mut merged = self.settings.clone();
        for (k, v) in patch {
            merged.insert(k.clone(), v.clone());
        }
        // Automatically clear default chest lettering/emblem when a patch adds a front
        // zipper without explicitly overriding `text` or `emblem`, matching design.mjs.
        if patch
            .get("zip")
            .and_then(Value::as_f64)
            .is_some_and(|z| z > 0.0)
        {
            if !patch.contains_key("text") {
                merged.insert("text".to_string(), Value::String(String::new()));
            }
            if !patch.contains_key("emblem") {
                merged.insert("emblem".to_string(), serde_json::json!(0));
            }
        }
        let spec = Self {
            format: CHARACTER_FORMAT_V1.to_string(),
            name: new_name.unwrap_or(&self.name).to_string(),
            settings: merged,
        };
        spec.normalize_strict()
    }

    /// Deterministic full-character randomize matching `app.mjs` + `design.mjs`
    /// `shuffle()` for a given numeric `seed`.
    pub fn randomize(seed: f64) -> Self {
        let mut r = StudioRng::new(seed);
        let name = (*r.pick(RANDOM_CHARACTER_NAMES)).to_string();
        let mut settings = default_character_settings_map();
        shuffle_settings_in_place(&mut settings, None, &mut r);
        Self {
            format: CHARACTER_FORMAT_V1.to_string(),
            name,
            settings,
        }
    }

    /// Deterministically shuffle one section (`"Body"`, `"Face"`, `"Hair"`,
    /// `"Outfit"`, `"Shoes"`) or all creative sections (`None`), matching
    /// `design.mjs::shuffle`. Preserves `Motion` and `Acting`.
    pub fn shuffle_section(
        &self,
        section: Option<&str>,
        seed: f64,
    ) -> Result<Self, CharacterValidationError> {
        if let Some(sec) = section {
            if !matches!(
                sec,
                "Body" | "Face" | "Hair" | "Outfit" | "Shoes" | "Acting"
            ) {
                return Err(CharacterValidationError(format!(
                    "unknown section {sec:?} (expected Body, Face, Hair, Outfit, Shoes, or Acting)"
                )));
            }
        }
        let mut settings = normalize_settings_map(&self.settings, false)?;
        if section == Some("Acting") {
            for field in CHARACTER_FIELDS.iter().filter(|f| f.section == "Acting") {
                settings.insert(field.key.to_string(), Value::from(0));
            }
        } else {
            let mut r = StudioRng::new(seed);
            shuffle_settings_in_place(&mut settings, section, &mut r);
        }
        Ok(Self {
            format: CHARACTER_FORMAT_V1.to_string(),
            name: self.name.clone(),
            settings,
        })
    }

    /// Read one numeric setting (0..=100).
    pub fn get_num(&self, key: &str) -> Option<f64> {
        self.settings.get(key).and_then(Value::as_f64)
    }

    /// Read one string setting (color hex or shirt lettering).
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(Value::as_str)
    }

    /// Summarize key character dimensions & physical facts for downstream
    /// Facial Acting and Choreography agents.
    pub fn physical_summary(&self) -> String {
        let height = self.get_num("height").unwrap_or(46.0) / 100.0;
        let head = self.get_num("head").unwrap_or(58.0) / 100.0;
        let legs = self.get_num("legs").unwrap_or(44.0) / 100.0;
        let arms = self.get_num("arms").unwrap_or(49.0) / 100.0;
        let feet = self.get_num("feet").unwrap_or(51.0) / 100.0;
        let sole_h = self.get_num("soleHeight").unwrap_or(42.0) / 100.0;
        let shoe_scale = 0.79 + 0.41 * feet;
        let ankle_h = (0.214 + 0.084 * sole_h) * shoe_scale;
        let leg = 0.666 + 0.52 * height + 0.405 * legs;
        let trunk = 0.783 + 0.36 * height + 0.13 * (1.0 - legs);
        let head_size = 0.812 + 0.342 * head;
        let total_height = leg + ankle_h + trunk + 1.55 * head_size;
        let arm_reach = (0.308 + 0.21 * arms + 0.079 * height) * 1.87;
        let hair_len = self.get_num("length").unwrap_or(21.0);
        let skirt = self.get_num("skirt").unwrap_or(0.0);
        let frames = self.get_num("frames").unwrap_or(0.0);
        format!(
            "Character '{}' (papercraft-character-v1): standing_height={total_height:.2}u, \
             hip_y={:.2}u, shoulder_y={:.2}u, arm_reach={arm_reach:.2}u, head_scale={head_size:.2}, \
             hair_length={hair_len:.0}/100, skirt={skirt:.0}/100, glasses={frames:.0}/100",
            self.name,
            leg + ankle_h,
            leg + ankle_h + trunk * 0.738
        )
    }
}

fn is_valid_hex_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(|b| b.is_ascii_hexdigit())
}

fn normalize_settings_map(
    raw: &Map<String, Value>,
    reject_unknown: bool,
) -> Result<Map<String, Value>, CharacterValidationError> {
    if reject_unknown {
        let valid_keys: BTreeSet<&str> = CHARACTER_FIELDS.iter().map(|f| f.key).collect();
        for key in raw.keys() {
            if !valid_keys.contains(key.as_str()) {
                return Err(CharacterValidationError(format!(
                    "unknown character setting: {key}"
                )));
            }
        }
    }
    let mut out = Map::new();
    for field in CHARACTER_FIELDS {
        let entry = raw.get(field.key);
        let val = match field.kind {
            CharacterFieldKind::Color(_) => match entry {
                None | Some(Value::Null) => Value::String(field.default_str.to_string()),
                Some(Value::String(s)) if is_valid_hex_color(s) => Value::String(s.to_lowercase()),
                _ => {
                    return Err(CharacterValidationError(format!(
                        "invalid hex color setting: {} (expected #RRGGBB)",
                        field.key
                    )));
                }
            },
            CharacterFieldKind::Text => match entry {
                None | Some(Value::Null) => Value::String(field.default_str.to_string()),
                Some(Value::String(s)) if s.chars().count() <= 32 => Value::String(s.clone()),
                _ => {
                    return Err(CharacterValidationError(format!(
                        "invalid text setting: {} (expected string <= 32 chars)",
                        field.key
                    )));
                }
            },
            CharacterFieldKind::Range => match entry {
                None | Some(Value::Null) => Value::from(field.default_num as i64),
                Some(Value::Number(n)) => {
                    let Some(f) = n.as_f64() else {
                        return Err(CharacterValidationError(format!(
                            "invalid numeric setting: {}",
                            field.key
                        )));
                    };
                    if !f.is_finite() || !(0.0..=100.0).contains(&f) {
                        return Err(CharacterValidationError(format!(
                            "invalid setting: {} (expected 0..=100, got {f})",
                            field.key
                        )));
                    }
                    if (f - f.round()).abs() < 1e-9 {
                        Value::from(f.round() as i64)
                    } else {
                        Value::from(f)
                    }
                }
                _ => {
                    return Err(CharacterValidationError(format!(
                        "invalid setting: {} (expected number 0..=100)",
                        field.key
                    )));
                }
            },
        };
        out.insert(field.key.to_string(), val);
    }
    Ok(out)
}

fn shuffle_settings_in_place(v: &mut Map<String, Value>, tab: Option<&str>, r: &mut StudioRng) {
    let sections_to_shuffle: Vec<&str> = match tab {
        Some(t) => vec![t],
        None => vec!["Body", "Face", "Hair", "Outfit", "Shoes"],
    };
    for sec in sections_to_shuffle {
        for field in CHARACTER_FIELDS.iter().filter(|f| f.section == sec) {
            match field.kind {
                CharacterFieldKind::Color(palette) => {
                    v.insert(
                        field.key.to_string(),
                        Value::String((*r.pick(palette)).to_string()),
                    );
                }
                CharacterFieldKind::Range => {
                    v.insert(field.key.to_string(), Value::from(r.range_i64(14, 86)));
                }
                CharacterFieldKind::Text => {}
            }
        }
        match sec {
            "Body" => {
                v.insert("freckles".into(), Value::from(r.range_i64(0, 68)));
                v.insert("tilt".into(), Value::from(r.range_i64(31, 69)));
            }
            "Face" => {
                v.insert("smile".into(), Value::from(r.range_i64(40, 98)));
                v.insert("open".into(), Value::from(r.range_i64(0, 32)));
                let frames = if r.next_f64() < 0.68 {
                    0
                } else {
                    r.range_i64(14, 65)
                };
                v.insert("frames".into(), Value::from(frames));
                let earring = if r.next_f64() < 0.55 {
                    0
                } else {
                    r.range_i64(20, 80)
                };
                v.insert("earring".into(), Value::from(earring));
            }
            "Hair" => {
                let beard = if r.next_f64() < 0.9 {
                    0
                } else {
                    r.range_i64(10, 55)
                };
                let stache = if r.next_f64() < 0.86 {
                    0
                } else {
                    r.range_i64(12, 65)
                };
                v.insert("beard".into(), Value::from(beard));
                v.insert("stache".into(), Value::from(stache));
                v.insert("seed".into(), Value::from(r.range_i64(0, 100)));
            }
            "Outfit" => {
                let skirt = if r.next_f64() < 0.2 {
                    r.range_i64(25, 85)
                } else {
                    0
                };
                let hood = if r.next_f64() < 0.4 {
                    r.range_i64(35, 90)
                } else {
                    0
                };
                let pocket = if r.next_f64() < 0.25 {
                    r.range_i64(50, 90)
                } else {
                    0
                };
                let zip = if r.next_f64() < 0.15 {
                    r.range_i64(35, 95)
                } else {
                    0
                };
                let pattern = if r.next_f64() < 0.6 {
                    0
                } else {
                    r.range_i64(10, 55)
                };
                v.insert("skirt".into(), Value::from(skirt));
                v.insert("hood".into(), Value::from(hood));
                v.insert("pocket".into(), Value::from(pocket));
                v.insert("zip".into(), Value::from(zip));
                v.insert("pattern".into(), Value::from(pattern));
                let shirt = v.get("shirt").and_then(Value::as_str).unwrap_or("#ffad22");
                let ink = if matches!(shirt, "#273855" | "#4774cd" | "#329b91" | "#a489e7") {
                    "#fff5d5"
                } else {
                    "#392543"
                };
                v.insert("ink".into(), Value::String(ink.to_string()));
                let text = (*r.pick(RANDOM_SHIRT_TEXTS)).to_string();
                let emblem = if r.next_f64() < 0.42 {
                    0
                } else {
                    r.range_i64(30, 85)
                };
                if zip > 0 {
                    v.insert("text".into(), Value::String(String::new()));
                    v.insert("emblem".into(), Value::from(0));
                } else {
                    v.insert("text".into(), Value::String(text));
                    v.insert("emblem".into(), Value::from(emblem));
                }
            }
            "Shoes" => {
                let sole = *r.pick(&["#fff1d2", "#fffbf6", "#372c39"]);
                v.insert("sole".into(), Value::String(sole.to_string()));
            }
            _ => {}
        }
    }
}

// ============================================================================
// Facial Acting Performance Model (52 Apple ARKit Blend Shapes + Head Stretch)
// ============================================================================

/// Easing curve between consecutive facial acting beats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeatEasing {
    Linear,
    #[default]
    EaseInOut,
    Snap,
    Hold,
}

/// One timed facial performance keyframe driving the 8,005-vertex portrait rig.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FacialActingBeat {
    /// Integer frame offset relative to shot start (`0..=duration_frames`).
    pub frame: u32,
    /// Human-readable beat title (e.g. `"quiet realization"`, `"crooked grin"`).
    pub label: String,
    /// Primary emotion / subtext tag.
    #[serde(default)]
    pub emotion: String,
    /// ARKit blend shape weights in `0.0..=1.0`. Unspecified channels default to `0.0`.
    #[serde(default)]
    pub expression: BTreeMap<String, f32>,
    /// Elastic head stretch in `-0.10..=0.14` (matches `perform(rig, expr, stretch)`).
    #[serde(default)]
    pub head_stretch: f32,
    /// Optional eye-focus note (e.g. `"darts left toward brass lantern before head turns"`).
    #[serde(default)]
    pub gaze_note: String,
    /// Transition curve leading *into* the next beat.
    #[serde(default)]
    pub easing: BeatEasing,
    /// Optional dialogue / syllable / breath cue synced to this frame.
    #[serde(default)]
    pub speech_cue: Option<String>,
}

/// Complete timed facial acting performance for one character in one shot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FacialPerformanceTrack {
    pub character_id: String,
    pub shot_id: String,
    #[serde(default = "default_fps_24")]
    pub fps: u32,
    pub duration_frames: u32,
    #[serde(default)]
    pub acting_arc: String,
    pub beats: Vec<FacialActingBeat>,
}

fn default_fps_24() -> u32 {
    24
}

impl FacialPerformanceTrack {
    /// Validate every beat against the 52 ARKit channel list, range bounds,
    /// strictly ascending timeline order, and physical contradiction checks.
    pub fn validate(&self) -> Result<(), CharacterValidationError> {
        if self.character_id.trim().is_empty() {
            return Err(CharacterValidationError(
                "facial track character_id must not be empty".to_string(),
            ));
        }
        if self.shot_id.trim().is_empty() {
            return Err(CharacterValidationError(
                "facial track shot_id must not be empty".to_string(),
            ));
        }
        if self.fps == 0 || self.fps > 120 {
            return Err(CharacterValidationError(format!(
                "facial track fps {} must be in 1..=120",
                self.fps
            )));
        }
        if self.duration_frames == 0 {
            return Err(CharacterValidationError(
                "facial track duration_frames must be > 0".to_string(),
            ));
        }
        if self.beats.is_empty() {
            return Err(CharacterValidationError(
                "facial track must contain at least one acting beat".to_string(),
            ));
        }
        let valid_channels: BTreeSet<&str> = ARKIT_CHANNELS.iter().copied().collect();
        let mut prev_frame: Option<u32> = None;
        for (idx, beat) in self.beats.iter().enumerate() {
            if beat.frame > self.duration_frames {
                return Err(CharacterValidationError(format!(
                    "beat[{idx}] frame {} exceeds duration_frames {}",
                    beat.frame, self.duration_frames
                )));
            }
            if let Some(prev) = prev_frame {
                if beat.frame <= prev {
                    return Err(CharacterValidationError(format!(
                        "beat[{idx}] frame {} must be strictly greater than previous frame {prev}",
                        beat.frame
                    )));
                }
            }
            prev_frame = Some(beat.frame);

            if beat.label.trim().is_empty() {
                return Err(CharacterValidationError(format!(
                    "beat[{idx}] label must not be empty"
                )));
            }
            if !beat.head_stretch.is_finite() || !(-0.10..=0.14).contains(&beat.head_stretch) {
                return Err(CharacterValidationError(format!(
                    "beat[{idx}] head_stretch {} must be in -0.10..=0.14",
                    beat.head_stretch
                )));
            }
            for (ch, &val) in &beat.expression {
                if !valid_channels.contains(ch.as_str()) {
                    return Err(CharacterValidationError(format!(
                        "beat[{idx}] unknown ARKit expression channel {ch:?}"
                    )));
                }
                if !val.is_finite() || !(0.0..=1.0).contains(&val) {
                    return Err(CharacterValidationError(format!(
                        "beat[{idx}] channel {ch:?} weight {val} must be in 0.0..=1.0"
                    )));
                }
            }
            // Catch physical contradictions documented in papercraft-gen README.
            let mouth_close = beat.expression.get("mouthClose").copied().unwrap_or(0.0);
            let tongue_out = beat.expression.get("tongueOut").copied().unwrap_or(0.0);
            if mouth_close > 0.70 && tongue_out > 0.45 {
                return Err(CharacterValidationError(format!(
                    "beat[{idx}] conflicting mouthClose ({mouth_close:.2}) with tongueOut ({tongue_out:.2}); open jaw or lower mouthClose when extending tongue"
                )));
            }
            for side in ["Left", "Right"] {
                let blink = beat
                    .expression
                    .get(&format!("eyeBlink{side}"))
                    .copied()
                    .unwrap_or(0.0);
                let wide = beat
                    .expression
                    .get(&format!("eyeWide{side}"))
                    .copied()
                    .unwrap_or(0.0);
                if blink > 0.85 && wide > 0.50 {
                    return Err(CharacterValidationError(format!(
                        "beat[{idx}] conflicting eyeBlink{side} ({blink:.2}) and eyeWide{side} ({wide:.2}) on same frame"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Evaluate interpolated `(expression_map, head_stretch)` at fractional `frame`.
    pub fn evaluate_at_frame(&self, frame: f32) -> (BTreeMap<String, f32>, f32) {
        if self.beats.is_empty() {
            return (BTreeMap::new(), 0.0);
        }
        if frame <= self.beats[0].frame as f32 {
            return (self.beats[0].expression.clone(), self.beats[0].head_stretch);
        }
        let last = self.beats.last().expect("non-empty beats");
        if frame >= last.frame as f32 {
            return (last.expression.clone(), last.head_stretch);
        }
        let mut idx = 0usize;
        while idx + 1 < self.beats.len() && frame > self.beats[idx + 1].frame as f32 {
            idx += 1;
        }
        let a = &self.beats[idx];
        let b = &self.beats[idx + 1];
        let span = (b.frame - a.frame).max(1) as f32;
        let raw_t = ((frame - a.frame as f32) / span).clamp(0.0, 1.0);
        let t = match a.easing {
            BeatEasing::Linear => raw_t,
            BeatEasing::EaseInOut => raw_t * raw_t * (3.0 - 2.0 * raw_t),
            BeatEasing::Snap => 1.0 - (1.0 - raw_t).powi(3),
            BeatEasing::Hold => {
                if raw_t < 0.999 {
                    0.0
                } else {
                    1.0
                }
            }
        };
        let mut keys = BTreeSet::new();
        for k in a.expression.keys().chain(b.expression.keys()) {
            keys.insert(k.clone());
        }
        let mut out = BTreeMap::new();
        for k in keys {
            let va = a.expression.get(&k).copied().unwrap_or(0.0);
            let vb = b.expression.get(&k).copied().unwrap_or(0.0);
            let v = (va + (vb - va) * t).clamp(0.0, 1.0);
            if v > 1e-4 {
                out.insert(k, v);
            }
        }
        let stretch = (a.head_stretch + (b.head_stretch - a.head_stretch) * t).clamp(-0.10, 0.14);
        (out, stretch)
    }
}

// ============================================================================
// Choreography Model (Actor Blocking, Poses, Object Pickups & Prop Continuity)
// ============================================================================

/// Built-in base locomotion/gesture action loop from `motion.mjs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChoreographyAction {
    #[default]
    Idle,
    Wave,
    Walk,
    Run,
    Dance,
    Jump,
    Curious,
    Story,
    Gasp,
    Wink,
}

impl ChoreographyAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Wave => "Wave",
            Self::Walk => "Walk",
            Self::Run => "Run",
            Self::Dance => "Dance",
            Self::Jump => "Jump",
            Self::Curious => "Curious",
            Self::Story => "Story",
            Self::Gasp => "Gasp",
            Self::Wink => "Wink",
        }
    }
}

/// Optional physical pose adjustments layered on top of the actor's base action
/// clip so choreography can direct exact reaches, turns, holds, and posture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PoseOffsets {
    #[serde(default)]
    pub torso_lean_deg: f32,
    #[serde(default)]
    pub torso_twist_deg: f32,
    #[serde(default)]
    pub head_yaw_deg: f32,
    #[serde(default)]
    pub head_pitch_deg: f32,
    #[serde(default)]
    pub head_tilt_deg: f32,
    /// `0.0` rest, positive lifts arm forward/up (`-1.0..=1.5`).
    #[serde(default)]
    pub left_arm_raise: f32,
    #[serde(default)]
    pub right_arm_raise: f32,
    /// Arm inward/outward reach (`-1.0..=1.0`).
    #[serde(default)]
    pub left_arm_reach: f32,
    #[serde(default)]
    pub right_arm_reach: f32,
    /// Elbow bend in `0.0..=1.5`.
    #[serde(default)]
    pub left_elbow_bend: f32,
    #[serde(default)]
    pub right_elbow_bend: f32,
    /// Hand grip curl override `0.0..=1.0`.
    #[serde(default)]
    pub left_hand_grip: f32,
    #[serde(default)]
    pub right_hand_grip: f32,
    /// Knee crouch / bend (`0.0..=1.0`).
    #[serde(default)]
    pub crouch: f32,
}

/// One spatial/motion keyframe for an actor on the 3D stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActorWaypoint {
    pub frame: i64,
    /// World `[x, y, z]` floor position (`y = 0` is ground plane).
    pub position: [f32; 3],
    /// Facing yaw in degrees (`0` faces `+Z` toward camera, `+90` faces `+X`).
    #[serde(default)]
    pub facing_deg: f32,
    #[serde(default)]
    pub action: ChoreographyAction,
    #[serde(default = "default_half_f32")]
    pub energy: f32,
    #[serde(default = "default_one_f32")]
    pub speed: f32,
    #[serde(default)]
    pub pose_offsets: PoseOffsets,
    #[serde(default)]
    pub note: String,
}

fn default_half_f32() -> f32 {
    0.56
}

fn default_one_f32() -> f32 {
    1.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeadFoot {
    Left,
    Right,
}

/// Explicit contacts for an abrupt arrest. Waypoints still own root travel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrakingEvent {
    pub plant_frame: i64,
    pub skid_end_frame: i64,
    pub catch_frame: i64,
    pub settle_frame: i64,
    pub lead_foot: LeadFoot,
    pub intensity: f32,
}

/// Complete blocking & posture track for one actor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActorChoreography {
    pub actor_id: String,
    #[serde(default)]
    pub role_note: String,
    pub waypoints: Vec<ActorWaypoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<BrakingEvent>,
}

/// Which actor hand(s) manipulate a prop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandBinding {
    LeftHand,
    RightHand,
    BothHands,
}

/// Physical phase of an actor-to-prop interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionPhase {
    Approach,
    Reach,
    Grasp,
    Carry,
    Use,
    HandOff,
    Place,
    Release,
}

impl InteractionPhase {
    /// True when the prop is physically attached to the actor's hand during
    /// this phase.
    pub fn holds_prop(self) -> bool {
        matches!(self, Self::Grasp | Self::Carry | Self::Use | Self::HandOff)
    }
}

/// Explicit physical interaction between an actor's hand(s) and a prop asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PropInteraction {
    pub interaction_id: String,
    pub actor_id: String,
    pub prop_id: String,
    pub hand: HandBinding,
    pub phase: InteractionPhase,
    pub start_frame: i64,
    pub end_frame: i64,
    /// Local offset from the actor's wrist socket when attached.
    #[serde(default)]
    pub attach_offset: [f32; 3],
    /// Local Euler degrees relative to wrist when attached.
    #[serde(default)]
    pub attach_rotation_deg: [f32; 3],
    /// World destination position for `Place` / `Release` / `Reach`.
    #[serde(default)]
    pub world_target_position: Option<[f32; 3]>,
    #[serde(default)]
    pub world_target_rotation_deg: Option<[f32; 3]>,
    #[serde(default)]
    pub note: String,
}

/// Independent world-space prop motion keyframe (when not held by a hand).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PropKeyframe {
    pub frame: i64,
    pub position: [f32; 3],
    #[serde(default)]
    pub rotation_deg: [f32; 3],
    #[serde(default = "default_scale_one")]
    pub scale: [f32; 3],
}

fn default_scale_one() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PropMotionTrack {
    pub prop_id: String,
    pub keyframes: Vec<PropKeyframe>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraSupport {
    Running,
    Handheld,
    Dolly,
    Locked,
}

/// Camera staging cue coordinated with physical blocking.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraBeat {
    pub frame: i64,
    pub position: [f32; 3],
    pub target: [f32; 3],
    #[serde(default = "default_lens_35")]
    pub lens_mm: f32,
    #[serde(default)]
    pub shot_size: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<CameraSupport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subject_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<f32>,
    #[serde(default)]
    pub note: String,
}

fn default_lens_35() -> f32 {
    35.0
}

/// Complete physical choreography plan for one shot (actors, movements,
/// object pickups/carries/placements, prop trajectories, and camera cues).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChoreographyScript {
    pub shot_id: String,
    #[serde(default = "default_fps_24")]
    pub fps: u32,
    pub frame_start: i64,
    pub frame_end: i64,
    #[serde(default)]
    pub staging_summary: String,
    pub actors: Vec<ActorChoreography>,
    #[serde(default)]
    pub prop_interactions: Vec<PropInteraction>,
    #[serde(default)]
    pub prop_tracks: Vec<PropMotionTrack>,
    #[serde(default)]
    pub camera_cues: Vec<CameraBeat>,
}

impl ChoreographyScript {
    /// Validate blocking continuity, ground contact, frame bounds, and
    /// non-conflicting hand-to-prop attachments.
    pub fn validate(&self) -> Result<(), CharacterValidationError> {
        if self.shot_id.trim().is_empty() {
            return Err(CharacterValidationError(
                "choreography shot_id must not be empty".to_string(),
            ));
        }
        if self.fps == 0 || self.fps > 120 {
            return Err(CharacterValidationError(format!(
                "choreography fps {} must be in 1..=120",
                self.fps
            )));
        }
        if self.frame_end <= self.frame_start {
            return Err(CharacterValidationError(format!(
                "choreography frame_end ({}) must be > frame_start ({})",
                self.frame_end, self.frame_start
            )));
        }
        if self.actors.is_empty() {
            return Err(CharacterValidationError(
                "choreography must include at least one actor".to_string(),
            ));
        }

        let mut actor_ids = BTreeSet::new();
        for actor in &self.actors {
            if actor.actor_id.trim().is_empty() {
                return Err(CharacterValidationError(
                    "choreography actor_id must not be empty".to_string(),
                ));
            }
            if !actor_ids.insert(actor.actor_id.clone()) {
                return Err(CharacterValidationError(format!(
                    "duplicate actor_id {:?} in choreography",
                    actor.actor_id
                )));
            }
            if actor.waypoints.is_empty() {
                return Err(CharacterValidationError(format!(
                    "actor {:?} must have at least one waypoint",
                    actor.actor_id
                )));
            }
            let mut available_from = self.frame_start;
            for (i, stop) in actor.stops.iter().enumerate() {
                if !(available_from <= stop.plant_frame
                    && stop.plant_frame < stop.skid_end_frame
                    && stop.skid_end_frame < stop.catch_frame
                    && stop.catch_frame < stop.settle_frame
                    && stop.settle_frame <= self.frame_end
                    && (0.0..=1.0).contains(&stop.intensity))
                {
                    return Err(CharacterValidationError(format!(
                        "actor {:?} stops[{i}] needs in-shot, non-overlapping plant < skid_end < catch < settle frames and intensity in 0..=1",
                        actor.actor_id
                    )));
                }
                available_from = stop.settle_frame;
            }
            let mut prev_frame: Option<i64> = None;
            for (wi, wp) in actor.waypoints.iter().enumerate() {
                if wp.frame < self.frame_start || wp.frame > self.frame_end {
                    return Err(CharacterValidationError(format!(
                        "actor {:?} waypoint[{wi}] frame {} outside [{}, {}]",
                        actor.actor_id, wp.frame, self.frame_start, self.frame_end
                    )));
                }
                if let Some(prev) = prev_frame {
                    if wp.frame <= prev {
                        return Err(CharacterValidationError(format!(
                            "actor {:?} waypoint[{wi}] frame {} must be strictly ascending after {prev}",
                            actor.actor_id, wp.frame
                        )));
                    }
                }
                prev_frame = Some(wp.frame);
                if !wp.position.iter().all(|v| v.is_finite()) {
                    return Err(CharacterValidationError(format!(
                        "actor {:?} waypoint[{wi}] has non-finite position",
                        actor.actor_id
                    )));
                }
                if wp.position[1] < -0.05 {
                    return Err(CharacterValidationError(format!(
                        "actor {:?} waypoint[{wi}] y={} sinks below ground plane (y>=0)",
                        actor.actor_id, wp.position[1]
                    )));
                }
                if !wp.speed.is_finite() || !(0.0..=5.0).contains(&wp.speed) {
                    return Err(CharacterValidationError(format!(
                        "actor {:?} waypoint[{wi}] speed {} must be in 0.0..=5.0",
                        actor.actor_id, wp.speed
                    )));
                }
                if !wp.energy.is_finite() || !(0.0..=1.5).contains(&wp.energy) {
                    return Err(CharacterValidationError(format!(
                        "actor {:?} waypoint[{wi}] energy {} must be in 0.0..=1.5",
                        actor.actor_id, wp.energy
                    )));
                }
            }
        }

        // Validate prop interactions & check for conflicting simultaneous holds
        // on the same hand with different props.
        let mut active_holds: Vec<(&str, HandBinding, &str, i64, i64)> = Vec::new();
        for (idx, inter) in self.prop_interactions.iter().enumerate() {
            if !actor_ids.contains(&inter.actor_id) {
                return Err(CharacterValidationError(format!(
                    "prop_interactions[{idx}] references unknown actor_id {:?}",
                    inter.actor_id
                )));
            }
            if inter.prop_id.trim().is_empty() {
                return Err(CharacterValidationError(format!(
                    "prop_interactions[{idx}] prop_id must not be empty"
                )));
            }
            if inter.start_frame < self.frame_start
                || inter.end_frame > self.frame_end
                || inter.end_frame < inter.start_frame
            {
                return Err(CharacterValidationError(format!(
                    "prop_interactions[{idx}] frames [{}, {}] invalid within [{}, {}]",
                    inter.start_frame, inter.end_frame, self.frame_start, self.frame_end
                )));
            }
            if inter.phase.holds_prop() {
                for &(other_actor, other_hand, other_prop, other_s, other_e) in &active_holds {
                    if other_actor == inter.actor_id
                        && other_prop != inter.prop_id
                        && hands_overlap(other_hand, inter.hand)
                        && inter.start_frame < other_e
                        && other_s < inter.end_frame
                    {
                        return Err(CharacterValidationError(format!(
                            "prop_interactions[{idx}] actor {:?} cannot hold both {:?} and {:?} with overlapping hand {:?} during frames [{}, {}]",
                            inter.actor_id, other_prop, inter.prop_id, inter.hand, inter.start_frame, inter.end_frame
                        )));
                    }
                }
                active_holds.push((
                    inter.actor_id.as_str(),
                    inter.hand,
                    inter.prop_id.as_str(),
                    inter.start_frame,
                    inter.end_frame,
                ));
            }
        }

        let mut tracked = BTreeSet::new();
        for track in &self.prop_tracks {
            if track.prop_id.trim().is_empty() || !tracked.insert(&track.prop_id) {
                return Err(CharacterValidationError(format!(
                    "prop track needs a unique nonempty prop_id, got {:?}",
                    track.prop_id
                )));
            }
            for (i, key) in track.keyframes.iter().enumerate() {
                if !(self.frame_start..=self.frame_end).contains(&key.frame)
                    || (i > 0 && key.frame <= track.keyframes[i - 1].frame)
                    || !key
                        .position
                        .iter()
                        .chain(&key.rotation_deg)
                        .all(|x| x.is_finite())
                    || !key.scale.iter().all(|x| x.is_finite() && *x > 0.0)
                {
                    return Err(CharacterValidationError(format!(
                        "prop {:?} keyframe[{i}] requires ascending in-shot frames, finite transforms and positive scale", track.prop_id
                    )));
                }
            }
        }

        for (ci, cue) in self.camera_cues.iter().enumerate() {
            if cue.subject_ids.iter().any(|id| !actor_ids.contains(id)) {
                return Err(CharacterValidationError(format!(
                    "camera_cues[{ci}] contains an unblocked subject"
                )));
            }
            if cue.intensity.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
                return Err(CharacterValidationError(format!(
                    "camera_cues[{ci}] intensity must be in 0..=1"
                )));
            }
            if ci > 0 && cue.frame <= self.camera_cues[ci - 1].frame {
                return Err(CharacterValidationError(format!(
                    "camera_cues[{ci}] must advance in time, use adjacent frames for a cut"
                )));
            }
            if !cue
                .position
                .iter()
                .chain(&cue.target)
                .all(|x| x.is_finite())
                || cue.position == cue.target
            {
                return Err(CharacterValidationError(format!(
                    "camera_cues[{ci}] requires distinct finite position and target"
                )));
            }
            if cue.frame < self.frame_start || cue.frame > self.frame_end {
                return Err(CharacterValidationError(format!(
                    "camera_cues[{ci}] frame {} outside [{}, {}]",
                    cue.frame, self.frame_start, self.frame_end
                )));
            }
            if !cue.lens_mm.is_finite() || !(12.0..=200.0).contains(&cue.lens_mm) {
                return Err(CharacterValidationError(format!(
                    "camera_cues[{ci}] lens_mm {} must be in 12..=200",
                    cue.lens_mm
                )));
            }
        }

        Ok(())
    }
}

fn hands_overlap(a: HandBinding, b: HandBinding) -> bool {
    a == b || a == HandBinding::BothHands || b == HandBinding::BothHands
}
