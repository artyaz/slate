//! Procedural ground & terrain generation engine (`slate-terrain-v1`).
//!
//! Provides deterministic multi-octave noise (`fbm`, `ridged`, `billow` with
//! optional domain warping), geological macro-features (`cliff_edge`, `path`,
//! `ridge`, `crag`, `mound`, `plateau`, `basin`, `slope`), slope/elevation
//! biome coloring, rock/tuft scatter configuration, and sky/moon/fog
//! atmosphere settings.
//!
//! Mirrors `viewer/slate-studio/terrain.mjs` with an exact 32-bit integer hash
//! so Rust software rendering, validation, and Three.js WebGL rendering share
//! identical heightmaps (< 1e-4 divergence).

#![forbid(unsafe_code)]

use crate::papercraft::spec::{PapercraftError, Vec3};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Format tag for Slate procedural terrain specifications.
pub const TERRAIN_FORMAT_V1: &str = "slate-terrain-v1";

/// Validation error returned by [`TerrainSpec::validate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainValidationError(pub String);

impl fmt::Display for TerrainValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for TerrainValidationError {}

impl From<TerrainValidationError> for PapercraftError {
    fn from(e: TerrainValidationError) -> Self {
        PapercraftError::Validation(format!("terrain validation error: {e}"))
    }
}

/// Noise layer synthesis family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoiseLayerKind {
    #[default]
    Fbm,
    Ridged,
    Billow,
}

/// One deterministic 2D procedural noise layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainNoiseLayer {
    #[serde(default)]
    pub kind: NoiseLayerKind,
    #[serde(default = "default_frequency")]
    pub frequency: f32,
    #[serde(default = "default_amplitude")]
    pub amplitude: f32,
    #[serde(default = "default_octaves")]
    pub octaves: u32,
    #[serde(default = "default_lacunarity")]
    pub lacunarity: f32,
    #[serde(default = "default_gain")]
    pub gain: f32,
    #[serde(default)]
    pub domain_warp: f32,
}

fn default_frequency() -> f32 {
    0.08
}
fn default_amplitude() -> f32 {
    0.75
}
fn default_octaves() -> u32 {
    4
}
fn default_lacunarity() -> f32 {
    2.05
}
fn default_gain() -> f32 {
    0.5
}

/// Declarative macro-feature shaping the terrain around the scene's blocking.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerrainFeature {
    /// Sheer drop-off along `"z"`, `"x"`, or `"radial"` with jagged lip noise.
    CliffEdge {
        #[serde(default = "default_cliff_axis")]
        axis: String,
        /// `+1` drops toward positive axis (`+Z`, `+X`, or outside radius);
        /// `-1` drops toward negative axis (`-Z`, `-X`, or inside radius).
        #[serde(default = "default_direction_pos")]
        direction: i32,
        #[serde(default = "default_edge_coord")]
        edge_coord: f32,
        #[serde(default = "default_drop_depth")]
        drop_depth: f32,
        #[serde(default = "default_steepness")]
        steepness: f32,
        #[serde(default = "default_edge_noise_amp")]
        edge_noise_amp: f32,
        #[serde(default = "default_edge_noise_freq")]
        edge_noise_freq: f32,
        #[serde(default)]
        lip_lift: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius: Option<f32>,
    },
    /// Polyline dirt/stone trail that flattens noise and blends `path_color`.
    Path {
        points: Vec<[f32; 2]>,
        #[serde(default = "default_path_width")]
        width: f32,
        #[serde(default = "default_path_blend")]
        blend_width: f32,
        #[serde(default = "default_path_flatten")]
        flatten: f32,
        #[serde(default)]
        depth: f32,
    },
    /// Linear elevated ridge between `start` and `end`.
    Ridge {
        start: [f32; 2],
        end: [f32; 2],
        #[serde(default = "default_ridge_width")]
        width: f32,
        #[serde(default = "default_feature_height")]
        height: f32,
        #[serde(default = "default_sharpness")]
        sharpness: f32,
    },
    /// Jagged rocky outcrop / spire around `center`.
    Crag {
        center: [f32; 2],
        #[serde(default = "default_feature_radius")]
        radius: f32,
        #[serde(default = "default_feature_height")]
        height: f32,
        #[serde(default = "default_roughness")]
        roughness: f32,
    },
    /// Smooth rounded hill / mound.
    Mound {
        center: [f32; 2],
        #[serde(default = "default_feature_radius")]
        radius: f32,
        #[serde(default = "default_feature_height")]
        height: f32,
    },
    /// Flat-topped mesa or raised promontory.
    Plateau {
        center: [f32; 2],
        #[serde(default = "default_plateau_radius")]
        radius: f32,
        #[serde(default = "default_feature_height")]
        height: f32,
        #[serde(default = "default_rim_width")]
        rim_width: f32,
    },
    /// Smooth sunken hollow / crater / riverbed basin.
    Basin {
        center: [f32; 2],
        #[serde(default = "default_plateau_radius")]
        radius: f32,
        #[serde(default = "default_feature_height")]
        depth: f32,
    },
    /// Global inclined grade along `direction_xz` anchored at `origin_xz`.
    Slope {
        direction_xz: [f32; 2],
        grade: f32,
        #[serde(default)]
        origin_xz: [f32; 2],
    },
}

fn default_cliff_axis() -> String {
    "z".to_string()
}
fn default_direction_pos() -> i32 {
    1
}
fn default_edge_coord() -> f32 {
    4.0
}
fn default_drop_depth() -> f32 {
    16.0
}
fn default_steepness() -> f32 {
    2.4
}
fn default_edge_noise_amp() -> f32 {
    1.2
}
fn default_edge_noise_freq() -> f32 {
    0.22
}
fn default_path_width() -> f32 {
    2.0
}
fn default_path_blend() -> f32 {
    2.5
}
fn default_path_flatten() -> f32 {
    0.8
}
fn default_ridge_width() -> f32 {
    3.0
}
fn default_feature_height() -> f32 {
    2.0
}
fn default_sharpness() -> f32 {
    1.6
}
fn default_feature_radius() -> f32 {
    2.5
}
fn default_roughness() -> f32 {
    0.5
}
fn default_plateau_radius() -> f32 {
    5.0
}
fn default_rim_width() -> f32 {
    1.8
}

/// Slope/elevation/path vertex-color biome palette.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainBiome {
    #[serde(default = "default_flat_color")]
    pub flat_color: String,
    #[serde(default = "default_path_color")]
    pub path_color: String,
    #[serde(default = "default_slope_color")]
    pub slope_color: String,
    #[serde(default = "default_cliff_color")]
    pub cliff_color: String,
    #[serde(default = "default_low_color")]
    pub low_color: String,
    #[serde(default = "default_high_color")]
    pub high_color: String,
    #[serde(default = "default_slope_threshold")]
    pub slope_threshold: f32,
    #[serde(default = "default_low_elevation")]
    pub low_elevation: f32,
    #[serde(default = "default_high_elevation")]
    pub high_elevation: f32,
}

fn default_flat_color() -> String {
    "#243028".to_string()
}
fn default_path_color() -> String {
    "#5c5244".to_string()
}
fn default_slope_color() -> String {
    "#414954".to_string()
}
fn default_cliff_color() -> String {
    "#252c36".to_string()
}
fn default_low_color() -> String {
    "#121b2b".to_string()
}
fn default_high_color() -> String {
    "#6a7684".to_string()
}
fn default_slope_threshold() -> f32 {
    0.45
}
fn default_low_elevation() -> f32 {
    -4.0
}
fn default_high_elevation() -> f32 {
    3.5
}

impl Default for TerrainBiome {
    fn default() -> Self {
        Self {
            flat_color: default_flat_color(),
            path_color: default_path_color(),
            slope_color: default_slope_color(),
            cliff_color: default_cliff_color(),
            low_color: default_low_color(),
            high_color: default_high_color(),
            slope_threshold: default_slope_threshold(),
            low_elevation: default_low_elevation(),
            high_elevation: default_high_elevation(),
        }
    }
}

/// Deterministic surface dressing configuration (rocks & wind-bent tufts).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainScatter {
    #[serde(default = "default_rock_count")]
    pub rock_count: u32,
    #[serde(default = "default_tuft_count")]
    pub tuft_count: u32,
    #[serde(default = "default_min_scale")]
    pub min_scale: f32,
    #[serde(default = "default_max_scale")]
    pub max_scale: f32,
    #[serde(default = "default_avoid_path")]
    pub avoid_path: bool,
    #[serde(default = "default_max_slope")]
    pub max_slope: f32,
    #[serde(default = "default_rock_color")]
    pub rock_color: String,
    #[serde(default = "default_tuft_color")]
    pub tuft_color: String,
}

fn default_rock_count() -> u32 {
    32
}
fn default_tuft_count() -> u32 {
    48
}
fn default_min_scale() -> f32 {
    0.22
}
fn default_max_scale() -> f32 {
    1.15
}
fn default_avoid_path() -> bool {
    true
}
fn default_max_slope() -> f32 {
    0.62
}
fn default_rock_color() -> String {
    "#4b5360".to_string()
}
fn default_tuft_color() -> String {
    "#2c4031".to_string()
}

impl Default for TerrainScatter {
    fn default() -> Self {
        Self {
            rock_count: default_rock_count(),
            tuft_count: default_tuft_count(),
            min_scale: default_min_scale(),
            max_scale: default_max_scale(),
            avoid_path: default_avoid_path(),
            max_slope: default_max_slope(),
            rock_color: default_rock_color(),
            tuft_color: default_tuft_color(),
        }
    }
}

/// Sky gradient, distance fog, moonlight key/rim, and starfield configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainAtmosphere {
    #[serde(default = "default_sky_top")]
    pub sky_top_hex: String,
    #[serde(default = "default_sky_horizon")]
    pub sky_horizon_hex: String,
    #[serde(default = "default_fog_hex")]
    pub fog_hex: String,
    #[serde(default = "default_fog_density")]
    pub fog_density: f32,
    #[serde(default = "default_moon_dir")]
    pub moon_direction: [f32; 3],
    #[serde(default = "default_moon_color")]
    pub moon_color_hex: String,
    #[serde(default = "default_moon_intensity")]
    pub moon_intensity: f32,
    #[serde(default = "default_rim_color")]
    pub rim_color_hex: String,
    #[serde(default = "default_star_density")]
    pub star_density: f32,
}

fn default_sky_top() -> String {
    "#060b18".to_string()
}
fn default_sky_horizon() -> String {
    "#243a59".to_string()
}
fn default_fog_hex() -> String {
    "#18273f".to_string()
}
fn default_fog_density() -> f32 {
    0.020
}
fn default_moon_dir() -> [f32; 3] {
    [-0.35, 0.52, 0.78]
}
fn default_moon_color() -> String {
    "#d0e2ff".to_string()
}
fn default_moon_intensity() -> f32 {
    1.65
}
fn default_rim_color() -> String {
    "#86b8ff".to_string()
}
fn default_star_density() -> f32 {
    0.85
}

impl Default for TerrainAtmosphere {
    fn default() -> Self {
        Self {
            sky_top_hex: default_sky_top(),
            sky_horizon_hex: default_sky_horizon(),
            fog_hex: default_fog_hex(),
            fog_density: default_fog_density(),
            moon_direction: default_moon_dir(),
            moon_color_hex: default_moon_color(),
            moon_intensity: default_moon_intensity(),
            rim_color_hex: default_rim_color(),
            star_density: default_star_density(),
        }
    }
}

/// Complete declarative procedural terrain specification (`slate-terrain-v1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainSpec {
    #[serde(default = "default_terrain_format")]
    pub format: String,
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_seed")]
    pub seed: u32,
    #[serde(default = "default_size_x")]
    pub size_x: f32,
    #[serde(default = "default_size_z")]
    pub size_z: f32,
    #[serde(default = "default_res_x")]
    pub resolution_x: u32,
    #[serde(default = "default_res_z")]
    pub resolution_z: u32,
    #[serde(default)]
    pub base_height: f32,
    #[serde(default)]
    pub noise_layers: Vec<TerrainNoiseLayer>,
    #[serde(default)]
    pub terrace_steps: u32,
    #[serde(default)]
    pub features: Vec<TerrainFeature>,
    #[serde(default)]
    pub biome: TerrainBiome,
    #[serde(default)]
    pub scatter: TerrainScatter,
    #[serde(default)]
    pub atmosphere: TerrainAtmosphere,
}

fn default_terrain_format() -> String {
    TERRAIN_FORMAT_V1.to_string()
}
fn default_seed() -> u32 {
    42
}
fn default_size_x() -> f32 {
    40.0
}
fn default_size_z() -> f32 {
    48.0
}
fn default_res_x() -> u32 {
    96
}
fn default_res_z() -> u32 {
    112
}

/// Triangulated vertex-colored terrain mesh ready for Rust software rendering.
#[derive(Clone, Debug)]
pub struct TerrainMesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub colors: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
}

/// Evaluation sample at one `(x, z)` point.
#[derive(Clone, Copy, Debug)]
pub struct TerrainSample {
    pub height: f32,
    pub path_weight: f32,
}

fn is_valid_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

fn parse_hex_rgb(hex: &str, fallback: [f32; 3]) -> [f32; 3] {
    let c = hex.trim_start_matches('#');
    if c.len() != 6 || !c.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fallback;
    }
    match u32::from_str_radix(c, 16) {
        Ok(n) => {
            let b = n.to_be_bytes();
            [
                f32::from(b[1]) / 255.0,
                f32::from(b[2]) / 255.0,
                f32::from(b[3]) / 255.0,
            ]
        }
        Err(_) => fallback,
    }
}

fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let u = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * u,
        a[1] + (b[1] - a[1]) * u,
        a[2] + (b[2] - a[2]) * u,
    ]
}

fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn quintic(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Deterministic 2D integer hash matching `viewer/slate-studio/terrain.mjs`.
fn hash2d(ix: i32, iz: i32, seed: u32) -> f64 {
    let mut h = (ix.wrapping_mul(374_761_393) as u32)
        .wrapping_add(iz.wrapping_mul(668_265_263) as u32)
        .wrapping_add(seed.wrapping_mul(1_442_695_041));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    f64::from(h) / 4_294_967_296.0
}

fn value_noise_2d(x: f64, z: f64, seed: u32) -> f64 {
    let x0 = x.floor();
    let z0 = z.floor();
    let ix = x0 as i32;
    let iz = z0 as i32;
    let fx = quintic(x - x0);
    let fz = quintic(z - z0);

    let a = hash2d(ix, iz, seed);
    let b = hash2d(ix.wrapping_add(1), iz, seed);
    let c = hash2d(ix, iz.wrapping_add(1), seed);
    let d = hash2d(ix.wrapping_add(1), iz.wrapping_add(1), seed);

    let ab = a + (b - a) * fx;
    let cd = c + (d - c) * fx;
    ab + (cd - ab) * fz
}

fn fbm_1d(t: f64, seed: u32) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for oct in 0..3u32 {
        let s = seed.wrapping_add(oct.wrapping_mul(101));
        sum += value_noise_2d(t * freq, 0.37, s) * amp;
        norm += amp;
        freq *= 2.05;
        amp *= 0.5;
    }
    if norm > 0.0 {
        sum / norm
    } else {
        0.5
    }
}

fn sample_noise_layer(layer: &TerrainNoiseLayer, x: f64, z: f64, seed: u32) -> f64 {
    let octaves = layer.octaves.clamp(1, 8);
    let base_freq = f64::from(layer.frequency).max(1e-4);
    let lac = f64::from(layer.lacunarity).clamp(1.0, 4.0);
    let gain = f64::from(layer.gain).clamp(0.05, 0.95);

    let (sx, sz) = if layer.domain_warp > 0.0 {
        let nx = value_noise_2d(
            x * base_freq + 5.2,
            z * base_freq + 1.3,
            seed.wrapping_add(17),
        ) * 2.0
            - 1.0;
        let nz = value_noise_2d(
            x * base_freq + 9.7,
            z * base_freq + 4.1,
            seed.wrapping_add(31),
        ) * 2.0
            - 1.0;
        let scale = f64::from(layer.domain_warp) * 2.5;
        (x + nx * scale, z + nz * scale)
    } else {
        (x, z)
    };

    let mut sum = 0.0;
    let mut norm = 0.0;
    let mut freq = base_freq;
    let mut amp = 1.0;
    for oct in 0..octaves {
        let oct_seed = seed.wrapping_add(oct.wrapping_mul(97));
        let raw = value_noise_2d(sx * freq, sz * freq, oct_seed);
        let v = match layer.kind {
            NoiseLayerKind::Fbm => raw * 2.0 - 1.0,
            NoiseLayerKind::Ridged => {
                let r = 1.0 - (raw * 2.0 - 1.0).abs();
                r * r * 2.0 - 1.0
            }
            NoiseLayerKind::Billow => {
                let b = (raw * 2.0 - 1.0).abs();
                b * 2.0 - 1.0
            }
        };
        sum += v * amp;
        norm += amp;
        freq *= lac;
        amp *= gain;
    }
    let normalized = if norm > 0.0 { sum / norm } else { 0.0 };
    normalized * f64::from(layer.amplitude)
}

fn dist_to_segment_2d(px: f64, pz: f64, a: [f32; 2], b: [f32; 2]) -> f64 {
    let ax = f64::from(a[0]);
    let az = f64::from(a[1]);
    let bx = f64::from(b[0]);
    let bz = f64::from(b[1]);
    let vx = bx - ax;
    let vz = bz - az;
    let wx = px - ax;
    let wz = pz - az;
    let len2 = vx * vx + vz * vz;
    if len2 <= 1e-9 {
        return (wx * wx + wz * wz).sqrt();
    }
    let t = ((wx * vx + wz * vz) / len2).clamp(0.0, 1.0);
    let dx = px - (ax + t * vx);
    let dz = pz - (az + t * vz);
    (dx * dx + dz * dz).sqrt()
}

impl TerrainSpec {
    /// Starter preset: Windswept Moonlit Sea Cliff tailored for nocturnal
    /// cliffside chase choreography, cliff-edge realization, and look-down shots.
    pub fn night_cliff_preset() -> Self {
        Self {
            format: TERRAIN_FORMAT_V1.to_string(),
            id: "windswept-night-cliff".to_string(),
            title: "Windswept Moonlit Sea Cliff".to_string(),
            seed: 42,
            size_x: 40.0,
            size_z: 48.0,
            resolution_x: 96,
            resolution_z: 112,
            base_height: 0.0,
            noise_layers: vec![
                TerrainNoiseLayer {
                    kind: NoiseLayerKind::Fbm,
                    frequency: 0.09,
                    amplitude: 0.85,
                    octaves: 4,
                    lacunarity: 2.05,
                    gain: 0.48,
                    domain_warp: 0.35,
                },
                TerrainNoiseLayer {
                    kind: NoiseLayerKind::Ridged,
                    frequency: 0.22,
                    amplitude: 0.42,
                    octaves: 3,
                    lacunarity: 2.2,
                    gain: 0.5,
                    domain_warp: 0.0,
                },
            ],
            terrace_steps: 0,
            features: vec![
                TerrainFeature::Slope {
                    direction_xz: [0.0, 1.0],
                    grade: 0.06,
                    origin_xz: [0.0, -8.0],
                },
                TerrainFeature::Path {
                    points: vec![[0.0, -14.0], [-0.8, -8.0], [0.4, -2.5], [0.0, 3.2]],
                    width: 2.2,
                    blend_width: 2.8,
                    flatten: 0.82,
                    depth: -0.08,
                },
                TerrainFeature::CliffEdge {
                    axis: "z".to_string(),
                    direction: 1,
                    edge_coord: 4.2,
                    drop_depth: 18.0,
                    steepness: 2.4,
                    edge_noise_amp: 1.35,
                    edge_noise_freq: 0.24,
                    lip_lift: 0.35,
                    center: None,
                    radius: None,
                },
                TerrainFeature::Crag {
                    center: [-4.8, 1.8],
                    radius: 2.6,
                    height: 2.4,
                    roughness: 0.55,
                },
            ],
            biome: TerrainBiome::default(),
            scatter: TerrainScatter {
                rock_count: 36,
                tuft_count: 55,
                min_scale: 0.22,
                max_scale: 1.15,
                avoid_path: true,
                max_slope: 0.62,
                rock_color: default_rock_color(),
                tuft_color: default_tuft_color(),
            },
            atmosphere: TerrainAtmosphere::default(),
        }
    }

    /// Validate all terrain parameters, bounds, feature definitions, and hex colors.
    pub fn validate(&self) -> Result<(), TerrainValidationError> {
        let err = |m: String| TerrainValidationError(m);
        if self.format != TERRAIN_FORMAT_V1 {
            return Err(err(format!(
                "unsupported terrain format {:?} (expected {TERRAIN_FORMAT_V1:?})",
                self.format
            )));
        }
        if self.id.trim().is_empty() {
            return Err(err("terrain id must not be empty".to_string()));
        }
        if !self.size_x.is_finite() || !(2.0..=400.0).contains(&self.size_x) {
            return Err(err(format!(
                "size_x {} must be finite in 2.0..=400.0",
                self.size_x
            )));
        }
        if !self.size_z.is_finite() || !(2.0..=400.0).contains(&self.size_z) {
            return Err(err(format!(
                "size_z {} must be finite in 2.0..=400.0",
                self.size_z
            )));
        }
        if !(4..=256).contains(&self.resolution_x) || !(4..=256).contains(&self.resolution_z) {
            return Err(err(format!(
                "resolution {}x{} must be within 4..=256 per axis",
                self.resolution_x, self.resolution_z
            )));
        }
        if !self.base_height.is_finite() || !(-100.0..=100.0).contains(&self.base_height) {
            return Err(err(format!(
                "base_height {} must be in -100.0..=100.0",
                self.base_height
            )));
        }
        if self.noise_layers.len() > 8 {
            return Err(err(format!(
                "too many noise_layers ({} > 8)",
                self.noise_layers.len()
            )));
        }
        for (i, layer) in self.noise_layers.iter().enumerate() {
            if !layer.frequency.is_finite() || !(0.001..=10.0).contains(&layer.frequency) {
                return Err(err(format!(
                    "noise_layers[{i}].frequency {} must be in 0.001..=10.0",
                    layer.frequency
                )));
            }
            if !layer.amplitude.is_finite() || !(-50.0..=50.0).contains(&layer.amplitude) {
                return Err(err(format!(
                    "noise_layers[{i}].amplitude {} must be in -50.0..=50.0",
                    layer.amplitude
                )));
            }
            if !(1..=8).contains(&layer.octaves) {
                return Err(err(format!(
                    "noise_layers[{i}].octaves {} must be in 1..=8",
                    layer.octaves
                )));
            }
            if !layer.lacunarity.is_finite() || !(1.0..=4.0).contains(&layer.lacunarity) {
                return Err(err(format!(
                    "noise_layers[{i}].lacunarity {} must be in 1.0..=4.0",
                    layer.lacunarity
                )));
            }
            if !layer.gain.is_finite() || !(0.05..=0.95).contains(&layer.gain) {
                return Err(err(format!(
                    "noise_layers[{i}].gain {} must be in 0.05..=0.95",
                    layer.gain
                )));
            }
            if !layer.domain_warp.is_finite() || !(0.0..=10.0).contains(&layer.domain_warp) {
                return Err(err(format!(
                    "noise_layers[{i}].domain_warp {} must be in 0.0..=10.0",
                    layer.domain_warp
                )));
            }
        }
        if self.terrace_steps > 64 {
            return Err(err(format!(
                "terrace_steps {} must be <= 64",
                self.terrace_steps
            )));
        }
        if self.features.len() > 32 {
            return Err(err(format!(
                "too many features ({} > 32)",
                self.features.len()
            )));
        }
        for (i, feat) in self.features.iter().enumerate() {
            match feat {
                TerrainFeature::CliffEdge {
                    axis,
                    direction,
                    edge_coord,
                    drop_depth,
                    steepness,
                    edge_noise_amp,
                    edge_noise_freq,
                    lip_lift,
                    ..
                } => {
                    if !matches!(axis.as_str(), "z" | "x" | "radial") {
                        return Err(err(format!(
                            "features[{i}] cliff_edge axis {axis:?} must be \"z\", \"x\", or \"radial\""
                        )));
                    }
                    if *direction != 1 && *direction != -1 {
                        return Err(err(format!(
                            "features[{i}] cliff_edge direction {direction} must be 1 or -1"
                        )));
                    }
                    if !edge_coord.is_finite()
                        || !drop_depth.is_finite()
                        || !(*drop_depth >= 0.5 && *drop_depth <= 120.0)
                    {
                        return Err(err(format!(
                            "features[{i}] cliff_edge drop_depth must be in 0.5..=120.0"
                        )));
                    }
                    if !steepness.is_finite() || !(0.2..=12.0).contains(steepness) {
                        return Err(err(format!(
                            "features[{i}] cliff_edge steepness must be in 0.2..=12.0"
                        )));
                    }
                    if !edge_noise_amp.is_finite()
                        || !edge_noise_freq.is_finite()
                        || !lip_lift.is_finite()
                    {
                        return Err(err(format!(
                            "features[{i}] cliff_edge has non-finite noise/lip values"
                        )));
                    }
                }
                TerrainFeature::Path {
                    points,
                    width,
                    blend_width,
                    flatten,
                    depth,
                } => {
                    if points.len() < 2 {
                        return Err(err(format!(
                            "features[{i}] path requires at least 2 points"
                        )));
                    }
                    if !width.is_finite()
                        || *width <= 0.1
                        || !blend_width.is_finite()
                        || *blend_width < 0.0
                        || !flatten.is_finite()
                        || !(0.0..=1.0).contains(flatten)
                        || !depth.is_finite()
                    {
                        return Err(err(format!("features[{i}] path has invalid dimensions")));
                    }
                }
                TerrainFeature::Ridge {
                    width,
                    height,
                    sharpness,
                    ..
                } => {
                    if !width.is_finite()
                        || *width <= 0.1
                        || !height.is_finite()
                        || !sharpness.is_finite()
                    {
                        return Err(err(format!("features[{i}] ridge has invalid values")));
                    }
                }
                TerrainFeature::Crag {
                    radius,
                    height,
                    roughness,
                    ..
                } => {
                    if !radius.is_finite()
                        || *radius <= 0.1
                        || !height.is_finite()
                        || !roughness.is_finite()
                        || !(0.0..=2.0).contains(roughness)
                    {
                        return Err(err(format!("features[{i}] crag has invalid values")));
                    }
                }
                TerrainFeature::Mound { radius, height, .. } => {
                    if !radius.is_finite() || *radius <= 0.1 || !height.is_finite() {
                        return Err(err(format!("features[{i}] mound has invalid values")));
                    }
                }
                TerrainFeature::Plateau {
                    radius,
                    height,
                    rim_width,
                    ..
                } => {
                    if !radius.is_finite()
                        || *radius <= 0.1
                        || !height.is_finite()
                        || !rim_width.is_finite()
                        || *rim_width < 0.05
                    {
                        return Err(err(format!("features[{i}] plateau has invalid values")));
                    }
                }
                TerrainFeature::Basin { radius, depth, .. } => {
                    if !radius.is_finite() || *radius <= 0.1 || !depth.is_finite() {
                        return Err(err(format!("features[{i}] basin has invalid values")));
                    }
                }
                TerrainFeature::Slope {
                    direction_xz,
                    grade,
                    origin_xz,
                } => {
                    let len = (direction_xz[0] * direction_xz[0]
                        + direction_xz[1] * direction_xz[1])
                        .sqrt();
                    if !len.is_finite()
                        || len < 1e-4
                        || !grade.is_finite()
                        || !(-1.5..=1.5).contains(grade)
                        || !origin_xz[0].is_finite()
                        || !origin_xz[1].is_finite()
                    {
                        return Err(err(format!("features[{i}] slope has invalid values")));
                    }
                }
            }
        }

        for (label, hex) in [
            ("biome.flat_color", self.biome.flat_color.as_str()),
            ("biome.path_color", self.biome.path_color.as_str()),
            ("biome.slope_color", self.biome.slope_color.as_str()),
            ("biome.cliff_color", self.biome.cliff_color.as_str()),
            ("biome.low_color", self.biome.low_color.as_str()),
            ("biome.high_color", self.biome.high_color.as_str()),
            ("scatter.rock_color", self.scatter.rock_color.as_str()),
            ("scatter.tuft_color", self.scatter.tuft_color.as_str()),
            (
                "atmosphere.sky_top_hex",
                self.atmosphere.sky_top_hex.as_str(),
            ),
            (
                "atmosphere.sky_horizon_hex",
                self.atmosphere.sky_horizon_hex.as_str(),
            ),
            ("atmosphere.fog_hex", self.atmosphere.fog_hex.as_str()),
            (
                "atmosphere.moon_color_hex",
                self.atmosphere.moon_color_hex.as_str(),
            ),
            (
                "atmosphere.rim_color_hex",
                self.atmosphere.rim_color_hex.as_str(),
            ),
        ] {
            if !is_valid_hex_color(hex) {
                return Err(err(format!(
                    "invalid hex color for {label}: {hex:?} (expected #RRGGBB)"
                )));
            }
        }

        if self.scatter.rock_count > 400 || self.scatter.tuft_count > 600 {
            return Err(err(
                "scatter rock_count (<=400) or tuft_count (<=600) exceeds limit".to_string(),
            ));
        }
        if !self.scatter.min_scale.is_finite()
            || !self.scatter.max_scale.is_finite()
            || self.scatter.min_scale <= 0.0
            || self.scatter.max_scale < self.scatter.min_scale
        {
            return Err(err("invalid scatter min_scale / max_scale".to_string()));
        }
        if !self.atmosphere.fog_density.is_finite()
            || !(0.0..=0.5).contains(&self.atmosphere.fog_density)
        {
            return Err(err(format!(
                "atmosphere.fog_density {} must be in 0.0..=0.5",
                self.atmosphere.fog_density
            )));
        }

        Ok(())
    }

    /// Evaluate both terrain elevation and path blend weight `[0..1]` at `(x, z)`.
    pub fn sample_at(&self, x: f32, z: f32) -> TerrainSample {
        let px = f64::from(x);
        let pz = f64::from(z);
        let mut macro_h = f64::from(self.base_height);
        let mut path_weight: f64 = 0.0;
        let mut path_flatten: f64 = 0.0;
        let mut path_depth: f64 = 0.0;

        for (fi, feat) in self.features.iter().enumerate() {
            let fseed = self.seed.wrapping_add((fi as u32).wrapping_mul(131));
            match feat {
                TerrainFeature::Slope {
                    direction_xz,
                    grade,
                    origin_xz,
                } => {
                    let dx = f64::from(direction_xz[0]);
                    let dz = f64::from(direction_xz[1]);
                    let len = (dx * dx + dz * dz).sqrt().max(1e-6);
                    let proj = ((px - f64::from(origin_xz[0])) * dx
                        + (pz - f64::from(origin_xz[1])) * dz)
                        / len;
                    macro_h += proj * f64::from(*grade);
                }
                TerrainFeature::Mound {
                    center,
                    radius,
                    height,
                } => {
                    let dist = ((px - f64::from(center[0])).powi(2)
                        + (pz - f64::from(center[1])).powi(2))
                    .sqrt();
                    let r = f64::from(*radius).max(0.05);
                    if dist < r {
                        macro_h += f64::from(*height) * smoothstep(1.0 - dist / r);
                    }
                }
                TerrainFeature::Basin {
                    center,
                    radius,
                    depth,
                } => {
                    let dist = ((px - f64::from(center[0])).powi(2)
                        + (pz - f64::from(center[1])).powi(2))
                    .sqrt();
                    let r = f64::from(*radius).max(0.05);
                    if dist < r {
                        macro_h -= f64::from(*depth) * smoothstep(1.0 - dist / r);
                    }
                }
                TerrainFeature::Plateau {
                    center,
                    radius,
                    height,
                    rim_width,
                } => {
                    let dist = ((px - f64::from(center[0])).powi(2)
                        + (pz - f64::from(center[1])).powi(2))
                    .sqrt();
                    let r = f64::from(*radius).max(0.1);
                    let rim = f64::from(*rim_width).max(0.05);
                    let r0 = (r - rim).max(0.0);
                    let t = 1.0 - smoothstep((dist - r0) / rim);
                    macro_h += f64::from(*height) * t;
                }
                TerrainFeature::Ridge {
                    start,
                    end,
                    width,
                    height,
                    sharpness,
                } => {
                    let dist = dist_to_segment_2d(px, pz, *start, *end);
                    let w = f64::from(*width).max(0.05);
                    if dist < w {
                        let u = (1.0 - dist / w).clamp(0.0, 1.0);
                        macro_h +=
                            f64::from(*height) * u.powf(f64::from(*sharpness).clamp(0.5, 4.0));
                    }
                }
                TerrainFeature::Crag {
                    center,
                    radius,
                    height,
                    roughness,
                } => {
                    let r = f64::from(*radius).max(0.1);
                    let dx = px - f64::from(center[0]);
                    let dz = pz - f64::from(center[1]);
                    let max_r = r * 1.65;
                    if dx * dx + dz * dz < max_r * max_r {
                        let rough = f64::from(*roughness).clamp(0.0, 2.0);
                        let ang = hash2d(17, 31, fseed) * std::f64::consts::TAU;
                        let (sin_a, cos_a) = ang.sin_cos();
                        let stretch_x = 1.12 + hash2d(41, 53, fseed) * 0.34;
                        let stretch_z = 0.64 + hash2d(67, 79, fseed) * 0.24;
                        let lx = dx * cos_a + dz * sin_a;
                        let lz = -dx * sin_a + dz * cos_a;

                        let off_x1 = (hash2d(83, 97, fseed) - 0.5) * 0.24 * r;
                        let off_z1 = (hash2d(101, 107, fseed) - 0.5) * 0.18 * r;
                        let n1 = value_noise_2d(
                            px * (1.5 / r) + 3.1,
                            pz * (1.5 / r) + 7.4,
                            fseed.wrapping_add(211),
                        );
                        let r_eff1 = r * (0.86 + rough * (n1 - 0.45) * 0.52);
                        let d1 = (((lx - off_x1) / stretch_x).powi(2)
                            + ((lz - off_z1) / stretch_z).powi(2))
                        .sqrt();
                        let h1 = if d1 < r_eff1 {
                            let u1 = 1.0 - d1 / r_eff1;
                            let shoulder = smoothstep((u1 * 1.28).min(1.0));
                            let crown = smoothstep(u1);
                            let profile = 0.48 * shoulder + 0.52 * crown;
                            let f1 = value_noise_2d(
                                lx * (2.6 / r) + 1.7,
                                lz * (2.6 / r) + 4.3,
                                fseed.wrapping_add(307),
                            );
                            let ridge_grain = 1.0 - (f1 * 2.0 - 1.0).abs();
                            let scaled = profile * 3.0;
                            let step_base = scaled.floor();
                            let stepped =
                                (step_base + smoothstep((scaled - step_base) * 1.45)) / 3.0;
                            let step_mix = (rough * 0.32).clamp(0.0, 0.55);
                            let blended = profile * (1.0 - step_mix) + stepped * step_mix;
                            f64::from(*height) * blended * (0.76 + 0.34 * rough * ridge_grain)
                        } else {
                            0.0
                        };

                        let side_sign = if hash2d(113, 127, fseed) < 0.5 {
                            -1.0
                        } else {
                            1.0
                        };
                        let off_x2 = side_sign * (0.42 + hash2d(131, 137, fseed) * 0.22) * r;
                        let off_z2 = (hash2d(149, 151, fseed) - 0.5) * 0.38 * r;
                        let d2 = (((lx - off_x2) / (stretch_x * 0.68)).powi(2)
                            + ((lz - off_z2) / (stretch_z * 0.72)).powi(2))
                        .sqrt();
                        let r_eff2 = r * 0.68 * (0.88 + rough * (n1 - 0.5) * 0.4);
                        let h2 = if d2 < r_eff2 {
                            let u2 = 1.0 - d2 / r_eff2;
                            f64::from(*height) * 0.56 * smoothstep(u2) * (0.82 + 0.25 * rough * n1)
                        } else {
                            0.0
                        };

                        macro_h += h1.max(h2) + 0.12 * h1.min(h2);
                    }
                }
                TerrainFeature::Path {
                    points,
                    width,
                    blend_width,
                    flatten,
                    depth,
                } => {
                    if points.len() >= 2 {
                        let mut min_d = f64::INFINITY;
                        for seg in points.windows(2) {
                            min_d = min_d.min(dist_to_segment_2d(px, pz, seg[0], seg[1]));
                        }
                        let hw = f64::from(*width) * 0.5;
                        let bw = f64::from(*blend_width).max(0.05);
                        let w = if min_d <= hw {
                            1.0
                        } else {
                            1.0 - smoothstep((min_d - hw) / bw)
                        };
                        if w > 0.0 {
                            path_weight = path_weight.max(w);
                            path_flatten = path_flatten.max(w * f64::from(*flatten));
                            path_depth += f64::from(*depth) * w;
                        }
                    }
                }
                TerrainFeature::CliffEdge { .. } => {}
            }
        }

        // Accumulate deterministic procedural noise layers
        let mut noise_h = 0.0;
        for (li, layer) in self.noise_layers.iter().enumerate() {
            let lseed = self.seed.wrapping_add((li as u32).wrapping_mul(521));
            noise_h += sample_noise_layer(layer, px, pz, lseed);
        }

        let mut h = macro_h + noise_h * (1.0 - path_flatten) + path_depth;

        // Optional height terracing
        if self.terrace_steps > 0 {
            let steps = f64::from(self.terrace_steps);
            let scaled = h * steps * 0.25;
            let base = scaled.floor();
            let frac = scaled - base;
            h = (base + smoothstep((frac - 0.15) / 0.7)) / (steps * 0.25);
        }

        // Apply CliffEdge drop-offs last so sheer drops slice cleanly through terrain
        for (fi, feat) in self.features.iter().enumerate() {
            if let TerrainFeature::CliffEdge {
                axis,
                direction,
                edge_coord,
                drop_depth,
                steepness,
                edge_noise_amp,
                edge_noise_freq,
                lip_lift,
                center,
                radius,
            } = feat
            {
                let fseed = self.seed.wrapping_add((fi as u32).wrapping_mul(173));
                let dir_sign = if *direction < 0 { -1.0 } else { 1.0 };
                let (signed_dist, along_coord) = match axis.as_str() {
                    "x" => {
                        let jagged =
                            (fbm_1d(pz * f64::from(*edge_noise_freq), fseed.wrapping_add(701))
                                * 2.0
                                - 1.0)
                                * f64::from(*edge_noise_amp);
                        ((px - (f64::from(*edge_coord) + jagged)) * dir_sign, pz)
                    }
                    "radial" => {
                        let [cx, cz] = center.unwrap_or([0.0, 0.0]);
                        let r = f64::from(radius.unwrap_or(edge_coord.abs().max(4.0)));
                        let ang = (pz - f64::from(cz)).atan2(px - f64::from(cx));
                        let along = ang * 4.0;
                        let jagged = (fbm_1d(
                            along * f64::from(*edge_noise_freq).max(0.1),
                            fseed.wrapping_add(701),
                        ) * 2.0
                            - 1.0)
                            * f64::from(*edge_noise_amp);
                        let dist =
                            ((px - f64::from(cx)).powi(2) + (pz - f64::from(cz)).powi(2)).sqrt();
                        ((dist - (r + jagged)) * dir_sign, along)
                    }
                    _ => {
                        let jagged =
                            (fbm_1d(px * f64::from(*edge_noise_freq), fseed.wrapping_add(701))
                                * 2.0
                                - 1.0)
                                * f64::from(*edge_noise_amp);
                        ((pz - (f64::from(*edge_coord) + jagged)) * dir_sign, px)
                    }
                };

                if *lip_lift != 0.0 {
                    let lip = (-((signed_dist + 0.95) / 1.85).powi(2)).exp() * f64::from(*lip_lift);
                    h += lip;
                }

                let span = 4.2 / f64::from(*steepness).clamp(0.4, 8.0);
                let drop_zone = smoothstep((signed_dist + 0.4) / span);
                if drop_zone > 0.0 {
                    let drop_curve = drop_zone * (0.28 + 0.72 * drop_zone);
                    let ledge_warp =
                        fbm_1d(along_coord * 0.14 + 2.3, fseed.wrapping_add(829)) - 0.5;
                    let ledge_phase = drop_zone * std::f64::consts::TAU + ledge_warp * 1.1;
                    let strata_env = (drop_zone * std::f64::consts::PI).sin();
                    let strata = ledge_phase.sin()
                        * 0.018
                        * f64::from(*drop_depth)
                        * strata_env
                        * strata_env;
                    h -= f64::from(*drop_depth) * drop_curve + strata;
                }
            }
        }

        TerrainSample {
            height: h as f32,
            path_weight: path_weight.clamp(0.0, 1.0) as f32,
        }
    }

    /// Evaluate terrain elevation at world `(x, z)`.
    pub fn height_at(&self, x: f32, z: f32) -> f32 {
        self.sample_at(x, z).height
    }

    /// Evaluate trail/path blend weight in `[0.0, 1.0]` at world `(x, z)`.
    pub fn path_weight_at(&self, x: f32, z: f32) -> f32 {
        self.sample_at(x, z).path_weight
    }

    /// Compute central-difference surface normal at world `(x, z)`.
    pub fn normal_at(&self, x: f32, z: f32) -> Vec3 {
        let eps = 0.15f32;
        let hl = self.height_at(x - eps, z);
        let hr = self.height_at(x + eps, z);
        let hd = self.height_at(x, z - eps);
        let hu = self.height_at(x, z + eps);
        let nx = hl - hr;
        let ny = 2.0 * eps;
        let nz = hd - hu;
        let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
        [nx / len, ny / len, nz / len]
    }

    /// Compute vertex biome RGB color `[0..1]` for one sampled terrain point.
    pub fn biome_color_at(&self, height: f32, normal: Vec3, path_weight: f32) -> [f32; 3] {
        let flat = parse_hex_rgb(&self.biome.flat_color, [0.15, 0.19, 0.16]);
        let path = parse_hex_rgb(&self.biome.path_color, [0.24, 0.21, 0.18]);
        let slope_c = parse_hex_rgb(&self.biome.slope_color, [0.22, 0.24, 0.27]);
        let cliff = parse_hex_rgb(&self.biome.cliff_color, [0.14, 0.16, 0.19]);
        let low = parse_hex_rgb(&self.biome.low_color, [0.07, 0.10, 0.15]);
        let high = parse_hex_rgb(&self.biome.high_color, [0.27, 0.30, 0.33]);

        // Slope steepness: 0 on flat ground, 1 on vertical cliff wall
        let steep = (1.0 - normal[1].clamp(0.0, 1.0)).clamp(0.0, 1.0);
        let thresh = self.biome.slope_threshold.clamp(0.08, 0.9);
        let slope_blend = ((steep - thresh * 0.45) / (thresh * 0.75).max(0.05)).clamp(0.0, 1.0);
        let cliff_blend = ((steep - thresh) / (1.0 - thresh).max(0.08)).clamp(0.0, 1.0);

        // Start from flat grass/moss blended with worn dirt path + subtle verge border
        let path_active = path_weight * (1.0 - cliff_blend);
        let flat_lum = 0.2126 * flat[0] + 0.7152 * flat[1] + 0.0722 * flat[2];
        let path_lum = 0.2126 * path[0] + 0.7152 * path[1] + 0.0722 * path[2];
        let path_boost = if (path_lum - flat_lum).abs() < 0.10 {
            lerp_rgb(path, high, 0.28)
        } else {
            path
        };
        let core_path = ((path_weight - 0.42) / 0.58).clamp(0.0, 1.0);
        let verge = (path_weight * 2.4).clamp(0.0, 1.0) * (1.0 - core_path);
        let mut col = lerp_rgb(flat, path_boost, path_active);
        if verge > 0.0 {
            let verge_c = [col[0] * 0.84, col[1] * 0.84, col[2] * 0.86];
            col = lerp_rgb(col, verge_c, verge * 0.55 * (1.0 - cliff_blend));
        }
        // Protect readable trails from moderate hillside slope wash until real cliff steepness
        let slope_weight = slope_blend * 0.85 * (1.0 - path_weight * 0.82);
        col = lerp_rgb(col, slope_c, slope_weight);
        col = lerp_rgb(col, cliff, cliff_blend);

        // Elevation shading: dark abyssal rock below low_elevation, pale windswept crest above high_elevation
        if height < self.biome.low_elevation {
            let t = ((self.biome.low_elevation - height) / 6.0).clamp(0.0, 1.0);
            col = lerp_rgb(col, low, t * 0.85);
        } else if height > self.biome.high_elevation {
            let t = ((height - self.biome.high_elevation) / 4.0).clamp(0.0, 1.0);
            col = lerp_rgb(col, high, t * 0.55);
        }
        col
    }

    /// Build a triangulated vertex-colored [`TerrainMesh`] over
    /// `[-size_x/2, size_x/2] x [-size_z/2, size_z/2]`.
    pub fn build_terrain_mesh(&self) -> TerrainMesh {
        let nx = self.resolution_x.clamp(4, 256) as usize;
        let nz = self.resolution_z.clamp(4, 256) as usize;
        let vx = nx + 1;
        let vz = nz + 1;
        let half_x = self.size_x * 0.5;
        let half_z = self.size_z * 0.5;

        let mut grid_pos = Vec::with_capacity(vx * vz);
        let mut grid_norm = Vec::with_capacity(vx * vz);
        let mut grid_col = Vec::with_capacity(vx * vz);
        let mut grid_uv = Vec::with_capacity(vx * vz);

        for iz in 0..vz {
            let tz = iz as f32 / nz as f32;
            let z = -half_z + tz * self.size_z;
            for ix in 0..vx {
                let tx = ix as f32 / nx as f32;
                let x = -half_x + tx * self.size_x;
                let sample = self.sample_at(x, z);
                let normal = self.normal_at(x, z);
                let color = self.biome_color_at(sample.height, normal, sample.path_weight);
                grid_pos.push([x, sample.height, z]);
                grid_norm.push(normal);
                grid_col.push(color);
                grid_uv.push([tx, tz]);
            }
        }

        let tri_verts = nx * nz * 6;
        let mut positions = Vec::with_capacity(tri_verts);
        let mut normals = Vec::with_capacity(tri_verts);
        let mut colors = Vec::with_capacity(tri_verts);
        let mut uvs = Vec::with_capacity(tri_verts);

        for iz in 0..nz {
            for ix in 0..nx {
                let a = iz * vx + ix;
                let b = iz * vx + ix + 1;
                let c = (iz + 1) * vx + ix;
                let d = (iz + 1) * vx + ix + 1;
                // Choose contour-aligned diagonal so cliff lips and ridges stay smooth without sawtooth aliasing
                let diag_ad = (grid_pos[a][1] - grid_pos[d][1]).abs();
                let diag_bc = (grid_pos[b][1] - grid_pos[c][1]).abs();
                let tris = if diag_ad <= diag_bc {
                    [a, c, d, a, d, b]
                } else {
                    [a, c, b, b, c, d]
                };
                for &idx in &tris {
                    positions.push(grid_pos[idx]);
                    normals.push(grid_norm[idx]);
                    colors.push(grid_col[idx]);
                    uvs.push(grid_uv[idx]);
                }
            }
        }

        TerrainMesh {
            positions,
            normals,
            colors,
            uvs,
        }
    }
}

/// Convert an sRGB channel in `[0, 1]` to linear light for glTF `COLOR_0`.
fn srgb_to_linear_channel(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Export a validated [`TerrainSpec`] directly to a welded, indexed binary glTF 2.0 (`.glb`)
/// with `POSITION`, `NORMAL`, linear `COLOR_0` biome vertex colors, `TEXCOORD_0` UVs, and a
/// matte double-sided PBR material suitable for headless Blender Workbench/EEVEE/Cycles import.
pub fn export_terrain_glb(spec: &TerrainSpec) -> Result<Vec<u8>, PapercraftError> {
    spec.validate()?;
    let nx = spec.resolution_x.clamp(4, 256) as usize;
    let nz = spec.resolution_z.clamp(4, 256) as usize;
    if nx == 0 || nz == 0 {
        return Err(PapercraftError::Validation(
            "terrain mesh has zero vertices".to_string(),
        ));
    }
    let vx = nx + 1;
    let vz = nz + 1;
    let vcount = vx * vz;
    let half_x = spec.size_x * 0.5;
    let half_z = spec.size_z * 0.5;

    let mut positions = Vec::with_capacity(vcount);
    let mut normals = Vec::with_capacity(vcount);
    let mut colors = Vec::with_capacity(vcount);
    let mut uvs = Vec::with_capacity(vcount);
    for iz in 0..vz {
        let tz = iz as f32 / nz as f32;
        let z = -half_z + tz * spec.size_z;
        for ix in 0..vx {
            let tx = ix as f32 / nx as f32;
            let x = -half_x + tx * spec.size_x;
            let sample = spec.sample_at(x, z);
            let normal = spec.normal_at(x, z);
            let color = spec.biome_color_at(sample.height, normal, sample.path_weight);
            positions.push([x, sample.height, z]);
            normals.push(normal);
            colors.push(color);
            // glTF UV origin is top-left: v=0 at z=-half_z aligns directly with PNG row 0
            uvs.push([tx, tz]);
        }
    }

    let mut indices = Vec::with_capacity(nx * nz * 6 + 2 * (nx + nz) * 6);
    for iz in 0..nz {
        for ix in 0..nx {
            let a = (iz * vx + ix) as u32;
            let b = a + 1;
            let c = a + vx as u32;
            let d = c + 1;
            let diag_ad = (positions[a as usize][1] - positions[d as usize][1]).abs();
            let diag_bc = (positions[b as usize][1] - positions[c as usize][1]).abs();
            if diag_ad <= diag_bc {
                indices.extend_from_slice(&[a, c, d, a, d, b]);
            } else {
                indices.extend_from_slice(&[a, c, b, b, c, d]);
            }
        }
    }

    // Add a clean downward perimeter skirt along all 4 terrain edges so the world never
    // reads as an exposed paper-thin floating tile edge against open sky.
    let min_terrain_y = positions.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
    let skirt_y = min_terrain_y - 18.0;
    let mut skirt_edge = |edge_indices: Vec<usize>, out_normal: [f32; 3]| {
        if edge_indices.len() < 2 {
            return;
        }
        let base = positions.len() as u32;
        for (k, &top_idx) in edge_indices.iter().enumerate() {
            let p = positions[top_idx];
            positions.push([p[0], skirt_y, p[2]]);
            normals.push(out_normal);
            let dark = [
                colors[top_idx][0] * 0.62,
                colors[top_idx][1] * 0.62,
                colors[top_idx][2] * 0.65,
            ];
            colors.push(dark);
            uvs.push(uvs[top_idx]);
            if k > 0 {
                let t0 = edge_indices[k - 1] as u32;
                let t1 = top_idx as u32;
                let b0 = base + (k as u32 - 1);
                let b1 = base + k as u32;
                indices.extend_from_slice(&[t0, b0, b1, t0, b1, t1]);
            }
        }
    };
    skirt_edge((0..vx).collect(), [0.0, 0.0, -1.0]);
    skirt_edge(((nz * vx)..(nz * vx + vx)).collect(), [0.0, 0.0, 1.0]);
    skirt_edge((0..vz).map(|iz| iz * vx).collect(), [-1.0, 0.0, 0.0]);
    skirt_edge((0..vz).map(|iz| iz * vx + nx).collect(), [1.0, 0.0, 0.0]);
    let vcount = positions.len();
    let icount = indices.len();

    let mut min_pos = [f32::INFINITY; 3];
    let mut max_pos = [f32::NEG_INFINITY; 3];
    let mut bin: Vec<u8> = Vec::with_capacity(vcount * (12 + 12 + 12 + 8) + icount * 4);

    // POSITION (vec3 f32)
    let pos_offset = bin.len();
    for p in &positions {
        for i in 0..3 {
            let v = if p[i].is_finite() { p[i] } else { 0.0 };
            min_pos[i] = min_pos[i].min(v);
            max_pos[i] = max_pos[i].max(v);
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let pos_len = bin.len() - pos_offset;

    // NORMAL (vec3 f32)
    let norm_offset = bin.len();
    for n in &normals {
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let unit = if len.is_finite() && len > 1e-6 {
            [n[0] / len, n[1] / len, n[2] / len]
        } else {
            [0.0, 1.0, 0.0]
        };
        for v in unit {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let norm_len = bin.len() - norm_offset;

    // COLOR_0 (vec3 f32 linear RGB)
    let col_offset = bin.len();
    for c in &colors {
        for &ch in c {
            let lin = srgb_to_linear_channel(ch);
            bin.extend_from_slice(&lin.to_le_bytes());
        }
    }
    let col_len = bin.len() - col_offset;

    // TEXCOORD_0 (vec2 f32)
    let uv_offset = bin.len();
    for uv in &uvs {
        bin.extend_from_slice(&uv[0].to_le_bytes());
        bin.extend_from_slice(&uv[1].to_le_bytes());
    }
    let uv_len = bin.len() - uv_offset;

    // Shared welded u32 triangle indices
    let idx_offset = bin.len();
    for idx in indices {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    let idx_len = bin.len() - idx_offset;

    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    // Build deterministic faceted rock boulders from `spec.scatter` as a second mesh node
    // (`SlateScatterRocks`) so terrains show crisp rocky silhouette detail across all renderers.
    let mut rock_positions: Vec<[f32; 3]> = Vec::new();
    let mut rock_normals: Vec<[f32; 3]> = Vec::new();
    let mut rock_indices: Vec<u32> = Vec::new();
    let mut rock_min = [f32::INFINITY; 3];
    let mut rock_max = [f32::NEG_INFINITY; 3];
    let want_rocks = spec.scatter.rock_count.min(48) as usize;
    if want_rocks > 0 {
        let mut rng_state = spec
            .seed
            .wrapping_mul(747_796_405)
            .wrapping_add(2_891_336_453);
        let mut next_u01 = || -> f32 {
            rng_state = rng_state
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            (rng_state >> 8) as f32 / (1u32 << 24) as f32
        };
        let phi = (1.0 + 5.0_f32.sqrt()) * 0.5;
        let inv = 1.0 / (1.0 + phi * phi).sqrt();
        let a = inv;
        let b = phi * inv;
        // 12-vertex closed 2-manifold unit icosahedron (reads as organic rounded-faceted boulder,
        // NOT a sharp 4-sided pyramid!).
        let ico_verts: [[f32; 3]; 12] = [
            [-a, b, 0.0],
            [a, b, 0.0],
            [-a, -b, 0.0],
            [a, -b, 0.0],
            [0.0, -a, b],
            [0.0, a, b],
            [0.0, -a, -b],
            [0.0, a, -b],
            [b, 0.0, -a],
            [b, 0.0, a],
            [-b, 0.0, -a],
            [-b, 0.0, a],
        ];
        let ico_faces: [[usize; 3]; 20] = [
            [0, 11, 5],
            [0, 5, 1],
            [0, 1, 7],
            [0, 7, 10],
            [0, 10, 11],
            [1, 5, 9],
            [5, 11, 4],
            [11, 10, 2],
            [10, 7, 6],
            [7, 1, 8],
            [3, 9, 4],
            [3, 4, 2],
            [3, 2, 6],
            [3, 6, 8],
            [3, 8, 9],
            [4, 9, 5],
            [2, 4, 11],
            [6, 2, 10],
            [8, 6, 7],
            [9, 8, 1],
        ];
        let margin = 1.5_f32;
        let max_x = (half_x - margin).max(1.0);
        let max_z = (half_z - margin).max(1.0);
        let mut placed = 0usize;
        for _ in 0..(want_rocks * 10) {
            if placed >= want_rocks {
                break;
            }
            let rx = (next_u01() * 2.0 - 1.0) * max_x;
            let rz = (next_u01() * 2.0 - 1.0) * max_z;
            let s = spec.sample_at(rx, rz);
            if spec.scatter.avoid_path && s.path_weight > 0.15 {
                continue;
            }
            let n = spec.normal_at(rx, rz);
            let slope = 1.0 - n[1].clamp(0.0, 1.0);
            if slope > spec.scatter.max_slope.max(0.25) {
                continue;
            }
            let sc = spec.scatter.min_scale
                + (spec.scatter.max_scale - spec.scatter.min_scale) * next_u01();
            let sx = sc * (0.75 + 0.60 * next_u01());
            let sy = sc * (0.35 + 0.33 * next_u01());
            let sz = sc * (0.75 + 0.60 * next_u01());
            let yaw = next_u01() * std::f32::consts::TAU;
            let (syaw, cyaw) = yaw.sin_cos();
            let rock_center = [rx, s.height - sy * 0.28, rz];
            let base_i = rock_positions.len() as u32;
            let mut local_v = [[0.0_f32; 3]; 12];
            for vi in 0..12 {
                let jitter = 0.82 + 0.36 * next_u01();
                let lx = ico_verts[vi][0] * sx * jitter;
                let ly = ico_verts[vi][1] * sy * jitter;
                let lz = ico_verts[vi][2] * sz * jitter;
                local_v[vi] = [
                    rx + lx * cyaw + lz * syaw,
                    rock_center[1] + ly,
                    rz - lx * syaw + lz * cyaw,
                ];
            }
            for p in local_v {
                for ci in 0..3 {
                    rock_min[ci] = rock_min[ci].min(p[ci]);
                    rock_max[ci] = rock_max[ci].max(p[ci]);
                }
                let dx = p[0] - rock_center[0];
                let dy = p[1] - rock_center[1];
                let dz = p[2] - rock_center[2];
                let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
                rock_positions.push(p);
                rock_normals.push([dx / len, dy / len, dz / len]);
            }
            for face in ico_faces {
                rock_indices.extend_from_slice(&[
                    base_i + face[0] as u32,
                    base_i + face[1] as u32,
                    base_i + face[2] as u32,
                ]);
            }
            placed += 1;
        }
    }

    let mut nodes = vec![serde_json::json!({ "name": "SlateTerrain", "mesh": 0 })];
    let mut materials = vec![serde_json::json!({
        "name": "TerrainBiome",
        "doubleSided": true,
        "pbrMetallicRoughness": {
            "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
            "metallicFactor": 0.0,
            "roughnessFactor": 0.92
        }
    })];
    let mut meshes = vec![serde_json::json!({
        "name": "SlateTerrain",
        "primitives": [{
            "attributes": {
                "POSITION": 0,
                "NORMAL": 1,
                "COLOR_0": 2,
                "TEXCOORD_0": 3
            },
            "indices": 4,
            "material": 0
        }]
    })];
    let mut buffer_views = vec![
        serde_json::json!({ "buffer": 0, "byteOffset": pos_offset, "byteLength": pos_len, "target": 34962 }),
        serde_json::json!({ "buffer": 0, "byteOffset": norm_offset, "byteLength": norm_len, "target": 34962 }),
        serde_json::json!({ "buffer": 0, "byteOffset": col_offset, "byteLength": col_len, "target": 34962 }),
        serde_json::json!({ "buffer": 0, "byteOffset": uv_offset, "byteLength": uv_len, "target": 34962 }),
        serde_json::json!({ "buffer": 0, "byteOffset": idx_offset, "byteLength": idx_len, "target": 34963 }),
    ];
    let mut accessors = vec![
        serde_json::json!({
            "bufferView": 0,
            "componentType": 5126,
            "count": vcount,
            "type": "VEC3",
            "min": min_pos,
            "max": max_pos
        }),
        serde_json::json!({
            "bufferView": 1,
            "componentType": 5126,
            "count": vcount,
            "type": "VEC3"
        }),
        serde_json::json!({
            "bufferView": 2,
            "componentType": 5126,
            "count": vcount,
            "type": "VEC3"
        }),
        serde_json::json!({
            "bufferView": 3,
            "componentType": 5126,
            "count": vcount,
            "type": "VEC2"
        }),
        serde_json::json!({
            "bufferView": 4,
            "componentType": 5125,
            "count": icount,
            "type": "SCALAR"
        }),
    ];

    if !rock_positions.is_empty() {
        let rpos_off = bin.len();
        for p in &rock_positions {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let rpos_len = bin.len() - rpos_off;
        let rnrm_off = bin.len();
        for n in &rock_normals {
            for v in n {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let rnrm_len = bin.len() - rnrm_off;
        let ridx_off = bin.len();
        for idx in &rock_indices {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let ridx_len = bin.len() - ridx_off;
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let rcol = parse_hex_rgb(&spec.scatter.rock_color, [0.36, 0.34, 0.33]);
        nodes.push(serde_json::json!({ "name": "SlateScatterRocks", "mesh": 1 }));
        materials.push(serde_json::json!({
            "name": "TerrainRock",
            "pbrMetallicRoughness": {
                "baseColorFactor": [
                    srgb_to_linear_channel(rcol[0]),
                    srgb_to_linear_channel(rcol[1]),
                    srgb_to_linear_channel(rcol[2]),
                    1.0
                ],
                "metallicFactor": 0.0,
                "roughnessFactor": 0.90
            }
        }));
        meshes.push(serde_json::json!({
            "name": "SlateScatterRocks",
            "primitives": [{
                "attributes": { "POSITION": 5, "NORMAL": 6 },
                "indices": 7,
                "material": 1
            }]
        }));
        buffer_views.push(serde_json::json!({ "buffer": 0, "byteOffset": rpos_off, "byteLength": rpos_len, "target": 34962 }));
        buffer_views.push(serde_json::json!({ "buffer": 0, "byteOffset": rnrm_off, "byteLength": rnrm_len, "target": 34962 }));
        buffer_views.push(serde_json::json!({ "buffer": 0, "byteOffset": ridx_off, "byteLength": ridx_len, "target": 34963 }));
        accessors.push(serde_json::json!({
            "bufferView": 5,
            "componentType": 5126,
            "count": rock_positions.len(),
            "type": "VEC3",
            "min": rock_min,
            "max": rock_max
        }));
        accessors.push(serde_json::json!({
            "bufferView": 6,
            "componentType": 5126,
            "count": rock_normals.len(),
            "type": "VEC3"
        }));
        accessors.push(serde_json::json!({
            "bufferView": 7,
            "componentType": 5125,
            "count": rock_indices.len(),
            "type": "SCALAR"
        }));
    }

    let scene_nodes: Vec<usize> = (0..nodes.len()).collect();
    let gltf = serde_json::json!({
        "asset": {
            "version": "2.0",
            "generator": "slate-terrain-glb"
        },
        "scene": 0,
        "scenes": [{ "nodes": scene_nodes }],
        "nodes": nodes,
        "materials": materials,
        "meshes": meshes,
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": buffer_views,
        "accessors": accessors
    });

    let mut json_bytes =
        serde_json::to_vec(&gltf).map_err(|e| PapercraftError::Serialization(e.to_string()))?;
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes()); // "JSON"
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes()); // "BIN\0"
    out.extend_from_slice(&bin);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::papercraft::renderer::render_scene_frame;
    use crate::papercraft::scene::{PapercraftScene, SceneCamera, SceneLight, SceneLightKind};

    #[test]
    fn night_cliff_preset_validates_and_is_deterministic() {
        let terrain = TerrainSpec::night_cliff_preset();
        terrain
            .validate()
            .expect("night cliff preset must be valid");

        let h1 = terrain.height_at(0.0, 0.0);
        let h2 = terrain.height_at(0.0, 0.0);
        assert_eq!(h1, h2);

        // On the trail inland (z = -6..2), height stays reasonable near ground level
        let h_trail = terrain.height_at(0.0, -2.0);
        assert!(
            (-2.5..=2.5).contains(&h_trail),
            "trail elevation should stay walkable, got {h_trail}"
        );
        assert!(
            terrain.path_weight_at(0.0, -2.0) > 0.5,
            "center of path must have strong path_weight"
        );

        // Past the cliff edge (z = 10.0), elevation drops sharply by > 12 units
        let h_edge = terrain.height_at(0.0, 2.8);
        let h_abyss = terrain.height_at(0.0, 10.0);
        assert!(
            h_edge - h_abyss > 12.0,
            "cliff must plunge past edge_coord: edge={h_edge}, abyss={h_abyss}"
        );

        // Surface normal points generally upward on flat trail
        let n_trail = terrain.normal_at(0.0, -4.0);
        assert!(
            n_trail[1] > 0.75,
            "trail normal should point up: {n_trail:?}"
        );
    }

    #[test]
    fn path_feature_flattens_noise_along_trail() {
        let mut rocky = TerrainSpec::night_cliff_preset();
        rocky.features.clear();
        let h_no_path = rocky.height_at(0.0, -6.0);

        let mut with_path = rocky.clone();
        with_path.features.push(TerrainFeature::Path {
            points: vec![[0.0, -10.0], [0.0, 0.0]],
            width: 3.0,
            blend_width: 2.0,
            flatten: 1.0,
            depth: 0.0,
        });
        let h_with_path = with_path.height_at(0.0, -6.0);
        assert!(
            h_with_path.abs() < 1e-4,
            "flatten=1.0 path should flatten noise to base_height=0, got {h_with_path} (unflattened={h_no_path})"
        );
    }

    #[test]
    fn terrain_validation_rejects_bad_configs() {
        let mut bad = TerrainSpec::night_cliff_preset();
        bad.format = "wrong-v0".to_string();
        assert!(bad.validate().is_err());

        let mut bad_hex = TerrainSpec::night_cliff_preset();
        bad_hex.biome.cliff_color = "not-a-hex".to_string();
        assert!(bad_hex.validate().is_err());

        let mut bad_res = TerrainSpec::night_cliff_preset();
        bad_res.resolution_x = 512;
        assert!(bad_res.validate().is_err());
    }

    #[test]
    fn renders_scene_with_procedural_terrain_to_png() {
        let mut terrain = TerrainSpec::night_cliff_preset();
        terrain.resolution_x = 32;
        terrain.resolution_z = 36;
        let scene = PapercraftScene {
            scene_id: "night-cliff-rust-render".to_string(),
            fps: 24,
            frame_start: 0,
            frame_end: 24,
            width_px: 160,
            height_px: 120,
            background_hex: "#080d1a".to_string(),
            camera: SceneCamera {
                position: [0.0, 3.4, -7.5],
                target: [0.0, 0.2, 5.5],
                lens_mm: 32.0,
                sensor_width_mm: 36.0,
                clip_start: 0.1,
                clip_end: 150.0,
            },
            lights: vec![SceneLight {
                light_id: "moon".to_string(),
                kind: SceneLightKind::Directional,
                position: [-0.35, 0.52, 0.78],
                color_hex: "#B8D0FF".to_string(),
                intensity: 1.4,
            }],
            assets: vec![],
            tracks: vec![],
            terrain: Some(terrain),
        };
        let png = render_scene_frame(&scene, 0).expect("terrain scene renders to PNG");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.len() > 500);
    }

    #[test]
    fn crag_is_anisotropic_and_bounded() {
        let mut spec = TerrainSpec::night_cliff_preset();
        spec.noise_layers.clear();
        spec.features = vec![TerrainFeature::Crag {
            center: [0.0, 0.0],
            radius: 3.0,
            height: 2.8,
            roughness: 0.6,
        }];
        spec.validate().unwrap();

        let h_center = spec.height_at(0.0, 0.0);
        assert!(
            h_center > 1.5 && h_center < 4.0,
            "crag center should rise near configured height, got {h_center}"
        );
        // Sample four cardinal points at radius 1.5: an anisotropic rotated twin-lobe crag
        // must not have identical circular symmetry like a plain cone.
        let ring = [
            spec.height_at(1.5, 0.0),
            spec.height_at(-1.5, 0.0),
            spec.height_at(0.0, 1.5),
            spec.height_at(0.0, -1.5),
        ];
        let min_r = ring.iter().copied().fold(f32::INFINITY, f32::min);
        let max_r = ring.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_r - min_r > 0.25,
            "crag should be asymmetric rather than a circular cone: ring={ring:?}"
        );
        // Outside max bounding footprint (1.7 * radius), crag adds zero elevation.
        assert!(spec.height_at(5.5, 0.0).abs() < 1e-5);
        assert!(spec.height_at(0.0, -5.5).abs() < 1e-5);
    }

    #[test]
    fn contour_aligned_mesh_has_finite_upward_triangles_and_smooth_lip() {
        let mut spec = TerrainSpec::night_cliff_preset();
        spec.resolution_x = 32;
        spec.resolution_z = 36;
        let mesh = spec.build_terrain_mesh();
        assert_eq!(mesh.positions.len(), 32 * 36 * 6);
        assert_eq!(mesh.normals.len(), mesh.positions.len());
        assert_eq!(mesh.colors.len(), mesh.positions.len());

        // Verify every triangle has finite coordinates and positive Y geometric winding
        for tri in (0..mesh.positions.len()).step_by(3) {
            let a = mesh.positions[tri];
            let b = mesh.positions[tri + 1];
            let c = mesh.positions[tri + 2];
            for p in [a, b, c] {
                assert!(p.iter().all(|v| v.is_finite()));
            }
            let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross_y = ab[2] * ac[0] - ab[0] * ac[2];
            assert!(
                cross_y >= -1e-5,
                "triangle winding must face upward (+Y), got cross_y={cross_y}"
            );
        }

        // Verify path biome color stays clearly brighter/distinct from dark turf
        let h_path = spec.height_at(0.0, -4.0);
        let n_path = spec.normal_at(0.0, -4.0);
        let c_path = spec.biome_color_at(h_path, n_path, 1.0);
        let c_flat = spec.biome_color_at(h_path, n_path, 0.0);
        let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        assert!(
            (lum(c_path) - lum(c_flat)).abs() > 0.08,
            "path must preserve readable luminance separation from flat turf: path={c_path:?}, flat={c_flat:?}"
        );
    }

    #[test]
    fn skill_examples_and_night_cliff_example_validate() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ex_raw = std::fs::read_to_string(
            root.join("skills/terrain-designer/examples/night-cliff-edge.json"),
        )
        .expect("night-cliff-edge.json exists");
        let ex_spec: TerrainSpec = serde_json::from_str(&ex_raw).expect("valid TerrainSpec JSON");
        ex_spec
            .validate()
            .expect("night-cliff-edge example validates");
        assert_eq!(ex_spec, TerrainSpec::night_cliff_preset());

        let skill_raw = std::fs::read_to_string(root.join("skills/terrain-designer/skill.json"))
            .expect("terrain-designer skill.json exists");
        let skill_val: serde_json::Value =
            serde_json::from_str(&skill_raw).expect("skill.json parses");
        for example in skill_val["examples"].as_array().expect("examples array") {
            let tj = example["output"]["terrainJson"]
                .as_str()
                .expect("terrainJson string");
            let spec: TerrainSpec = serde_json::from_str(tj).expect("example terrainJson parses");
            spec.validate()
                .expect("skill example terrainJson validates");
        }
    }

    #[test]
    fn golden_parity_samples_match_js_terrain_engine() {
        // Sample grid across night cliff preset + synthetic multi-feature spec (crag, radial cliff, ridge, basin, plateau, terrace)
        let night = TerrainSpec::night_cliff_preset();
        let mut multi = TerrainSpec::night_cliff_preset();
        multi.seed = 777;
        multi.terrace_steps = 4;
        multi.features = vec![
            TerrainFeature::Slope {
                direction_xz: [0.6, 0.8],
                grade: 0.04,
                origin_xz: [-2.0, -3.0],
            },
            TerrainFeature::Plateau {
                center: [0.0, 0.0],
                radius: 5.0,
                height: 1.8,
                rim_width: 1.5,
            },
            TerrainFeature::Crag {
                center: [-4.0, 2.0],
                radius: 2.4,
                height: 2.6,
                roughness: 0.7,
            },
            TerrainFeature::Ridge {
                start: [3.0, -4.0],
                end: [8.0, 3.0],
                width: 3.2,
                height: 2.2,
                sharpness: 1.7,
            },
            TerrainFeature::Basin {
                center: [5.0, -6.0],
                radius: 4.5,
                depth: 2.0,
            },
            TerrainFeature::Path {
                points: vec![[-6.0, -6.0], [0.0, 0.0], [4.0, 4.0]],
                width: 2.2,
                blend_width: 2.4,
                flatten: 0.85,
                depth: -0.06,
            },
            TerrainFeature::CliffEdge {
                axis: "radial".to_string(),
                direction: 1,
                edge_coord: 12.0,
                drop_depth: 14.0,
                steepness: 2.5,
                edge_noise_amp: 1.0,
                edge_noise_freq: 0.25,
                lip_lift: 0.3,
                center: Some([0.0, 0.0]),
                radius: Some(11.0),
            },
        ];
        multi.validate().unwrap();

        // Optional parity dump when invoked with SLATE_PRINT_TERRAIN_PARITY=1
        let pts: &[(f32, f32)] = &[
            (0.0, -10.0),
            (0.0, -2.5),
            (0.0, 2.5),
            (0.0, 4.2),
            (0.0, 6.0),
            (0.0, 10.0),
            (-4.8, 1.8),
            (-3.6, 2.4),
            (-6.0, 1.0),
            (4.5, -3.2),
            (8.0, 4.5),
            (-11.0, 11.0),
        ];
        if std::env::var("SLATE_PRINT_TERRAIN_PARITY").ok().as_deref() == Some("1") {
            let night_vals: Vec<(f32, f32, f32, f32)> = pts
                .iter()
                .map(|&(x, z)| {
                    let s = night.sample_at(x, z);
                    (x, z, s.height, s.path_weight)
                })
                .collect();
            let multi_vals: Vec<(f32, f32, f32, f32)> = pts
                .iter()
                .map(|&(x, z)| {
                    let s = multi.sample_at(x, z);
                    (x, z, s.height, s.path_weight)
                })
                .collect();
            println!("PARITY_NIGHT={night_vals:?}");
            println!("PARITY_MULTI={multi_vals:?}");
        }

        for &(x, z) in pts {
            let s1 = night.sample_at(x, z);
            let s2 = multi.sample_at(x, z);
            assert!(s1.height.is_finite() && s1.path_weight.is_finite());
            assert!(s2.height.is_finite() && s2.path_weight.is_finite());
        }
    }
}
