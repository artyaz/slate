//! Declarative Papercraft model specification and strict validator.
//!
//! 100% compatible with `papercraft-gen` JSON specs (including the reference
//! `plant_spec.json` and the `papercraft-model` skill format).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Three-component vector in model space (Y-up, +Z front, YXZ Euler degrees).
pub type Vec3 = [f32; 3];
/// Normalized UV atlas map: `ISLAND_NAME -> [left, top, right, bottom]` in `[0, 1]`.
pub type UvMap = BTreeMap<String, [f64; 4]>;

/// Structured Papercraft error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PapercraftError {
    InvalidJson(String),
    Validation(String),
    InvalidTexture(String),
    Geometry(String),
    Serialization(String),
}

impl fmt::Display for PapercraftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(msg)
            | Self::Validation(msg)
            | Self::InvalidTexture(msg)
            | Self::Geometry(msg)
            | Self::Serialization(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PapercraftError {}

/// Optional high-level visual brief carried by AI-authored Papercraft specs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesignBrief {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub silhouette: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pose: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub focal: String,
    #[serde(rename = "headsTall", skip_serializing_if = "Option::is_none")]
    pub heads_tall: Option<f32>,
}

/// Complete declarative Papercraft model specification.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PapercraftSpec {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub style: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub design: Option<DesignBrief>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub palette: BTreeMap<String, Paint>,
    pub parts: Vec<Part>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<Clip>,
}

/// Palette swatch for one UV island.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paint {
    pub color: String,
    #[serde(default)]
    pub paint: String,
}

impl Paint {
    /// Parse `#RRGGBB` into `[r, g, b]`.
    pub fn rgb(&self) -> Result<[u8; 3], PapercraftError> {
        let c = self.color.trim_start_matches('#');
        if c.len() != 6 || !c.bytes().all(|v| v.is_ascii_hexdigit()) {
            return Err(PapercraftError::Validation(format!(
                "Use #RRGGBB for color {}",
                self.color
            )));
        }
        let n = u32::from_str_radix(c, 16)
            .map_err(|e| PapercraftError::Validation(format!("Invalid hex color: {e}")))?
            .to_be_bytes();
        Ok([n[1], n[2], n[3]])
    }
}

/// Named animation clip over rigid node transforms and/or local flex morphs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
    #[serde(default, rename = "loop")]
    pub repeat: bool,
    pub tracks: Vec<Track>,
}

/// One animation channel targeting one part and property (`rotation`,
/// `translation`, `scale`, or `flex`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub part: String,
    pub path: String,
    pub keys: Vec<[f32; 4]>,
}

/// Closed set of Papercraft procedural shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Pot,
    Soil,
    Stem,
    Head,
    Center,
    Leaf,
    Petal,
    Card,
    Cylinder,
    Box,
    Oval,
    Capsule,
    Loft,
    Joint,
}

/// One articulated node in the Papercraft hierarchy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub parent: Option<String>,
    pub shape: Shape,
    #[serde(default)]
    pub size: Vec3,
    pub pivot: Vec3,
    #[serde(default)]
    pub rotation: Vec3,
    #[serde(default)]
    pub uv_island: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rim_island: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub paint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rim_paint: Option<String>,
    #[serde(default)]
    pub anchor: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profile: Vec<[f32; 5]>,
}

impl PapercraftSpec {
    /// Validate the spec on its own (generating its UV map internally).
    pub fn validate_standalone(&self) -> Result<UvMap, PapercraftError> {
        let (_, map) = crate::papercraft::template::render_template(self, true)?;
        Ok(map)
    }

    /// Strictly validate every part, hierarchy link, UV bound, loft profile,
    /// palette hex color, and animation track.
    pub fn validate(&self, map: &UvMap) -> Result<(), PapercraftError> {
        let err = |msg: String| PapercraftError::Validation(msg);
        if self.parts.is_empty() {
            return Err(err("The spec must contain at least one part".to_string()));
        }
        if self.parts.len() > 512 {
            return Err(err("Use at most 512 parts".to_string()));
        }
        let mut names = BTreeMap::new();
        for paint in self.palette.values() {
            paint.rgb()?;
        }
        for p in &self.parts {
            if !p.anchor.is_finite() || !(0.0..=1.0).contains(&p.anchor) {
                return Err(err(format!("Use an anchor from 0 to 1 on {}", p.name)));
            }
            if p.shape == Shape::Loft
                && (!(2..=24).contains(&p.profile.len())
                    || p.profile.windows(2).any(|q| q[0][0] >= q[1][0])
                    || p.profile.iter().any(|r| {
                        !(0.0..=1.0).contains(&r[0])
                            || r[1] <= 0.0
                            || r[2] <= 0.0
                            || r.iter().any(|v| !v.is_finite() || v.abs() > 10.0)
                    }))
            {
                return Err(err(format!(
                    "{} needs 2–24 ascending loft rows [height, width, depth, shiftX, shiftZ] with positive width and depth",
                    p.name
                )));
            }
            if p.name.is_empty()
                || p.name.len() > 80
                || !p
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            {
                return Err(err(format!(
                    "Invalid part name '{}'. Use 1–80 letters, digits, underscores or hyphens.",
                    p.name
                )));
            }
            if p.size
                .iter()
                .chain(&p.pivot)
                .chain(&p.rotation)
                .any(|n| !n.is_finite() || n.abs() > 1e6)
            {
                return Err(err(format!("Invalid coordinates on {}", p.name)));
            }
            if names.insert(&p.name, &p.parent).is_some() {
                return Err(err(format!("Duplicate node {}", p.name)));
            }
            if p.shape == Shape::Joint {
                if p.rim_island.is_some() || !p.uv_island.is_empty() {
                    return Err(err(format!("Joint {} must have no UV island", p.name)));
                }
                continue;
            }
            if p.size[0] <= 0.0
                || p.size[1] <= 0.0
                || (!matches!(p.shape, Shape::Leaf | Shape::Petal | Shape::Card)
                    && p.size[2] <= 0.0)
            {
                return Err(err(format!("Invalid size on {}", p.name)));
            }
            if p.shape == Shape::Pot && p.rim_island.is_none() {
                return Err(err("Missing rim_island on pot".to_string()));
            }
            for key in std::iter::once(&p.uv_island).chain(&p.rim_island) {
                let &[u, v, s, t] = map
                    .get(key)
                    .ok_or_else(|| err(format!("Unknown UV island {key}")))?;
                if !(0.0 <= u && u < s && s <= 1.0 && 0.0 <= v && v < t && t <= 1.0) {
                    return Err(err(format!("Invalid UV bounds for {key}")));
                }
            }
        }
        if self.parts.iter().filter(|p| p.parent.is_none()).count() != 1 {
            return Err(err("The spec must have one root".to_string()));
        }
        for p in &self.parts {
            let mut parent = &p.parent;
            let mut depth = 0usize;
            while let Some(name) = parent {
                depth += 1;
                if depth > 128 {
                    return Err(err("More than 128 ancestors or a cycle".to_string()));
                }
                if depth >= names.len() {
                    return Err(err(format!("Cycle or invalid parent on {}", p.name)));
                }
                parent = names
                    .get(name)
                    .ok_or_else(|| err(format!("Unknown parent {name}")))?;
            }
        }
        let mut clips = BTreeSet::new();
        if self.clips.len() > 8 {
            return Err(err("Use at most 8 custom clips".to_string()));
        }
        for c in &self.clips {
            if !c.duration.is_finite()
                || !(0.05..=120.0).contains(&c.duration)
                || c.name.trim().is_empty()
                || c.name.len() > 48
                || !clips.insert(&c.name)
                || matches!(c.name.as_str(), "Sway_Idle" | "Bloom_Open")
                || c.tracks.is_empty()
            {
                return Err(err(format!(
                    "Invalid or duplicate clip '{}'. Give it tracks and a duration between 0.05 and 120 seconds.",
                    c.name
                )));
            }
            let mut used = BTreeSet::new();
            for track in &c.tracks {
                let target = self
                    .parts
                    .iter()
                    .find(|p| p.name == track.part)
                    .ok_or_else(|| err(format!("Unknown animation target {}", track.part)))?;
                let bad_keys = !(2..=256).contains(&track.keys.len())
                    || track.keys[0][0] != 0.0
                    || track.keys.last().is_none_or(|k| k[0] != c.duration)
                    || track.keys.windows(2).any(|q| q[0][0] >= q[1][0])
                    || track.keys.iter().any(|key| {
                        key.iter().any(|x| !x.is_finite() || x.abs() > 1e5)
                            || (track.path == "scale" && key[1..].iter().any(|v| *v <= 0.0))
                    });
                let bad_flex = track.path == "flex"
                    && (!matches!(target.shape, Shape::Oval | Shape::Capsule | Shape::Loft)
                        || track
                            .keys
                            .iter()
                            .any(|k| k[1..].iter().any(|v| !(0.0..=1.0).contains(v))));
                if !used.insert((&track.part, &track.path))
                    || !matches!(
                        track.path.as_str(),
                        "rotation" | "translation" | "scale" | "flex"
                    )
                    || bad_flex
                    || bad_keys
                {
                    return Err(err(format!(
                        "Invalid {} track for {} in {}. Use unique targets and ascending keys from 0 to {} seconds.",
                        track.path, track.part, c.name, c.duration
                    )));
                }
            }
        }
        Ok(())
    }

    /// Return the list of available clip names, including auto-generated
    /// `Sway_Idle` / `Bloom_Open` clips when matching plant parts are present.
    pub fn available_clips(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self
            .parts
            .iter()
            .any(|p| matches!(p.shape, Shape::Stem | Shape::Leaf))
        {
            names.push("Sway_Idle".to_string());
        }
        if self.parts.iter().any(|p| p.shape == Shape::Petal) {
            names.push("Bloom_Open".to_string());
        }
        for c in &self.clips {
            names.push(c.name.clone());
        }
        names
    }
}
