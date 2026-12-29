//! Native Rust Papercraft 3D modeling, animation, GLB export, and 3D software
//! rendering engine for Slate.
//!
//! Replaces the external Blender process dependency for props, characters,
//! environments, and animations:
//! - Declarative JSON [`PapercraftSpec`] models (`oval`, `capsule`, `loft`,
//!   `box`, `cylinder`, `card`, `leaf`, `petal`, `pot`, `soil`, `stem`, `head`,
//!   `center`, `joint`) with hierarchical pivots, anchors, custom keyframe
//!   clips, and local flex morphs (`Lift`, `Drop`, `Close`).
//! - Deterministic 1024x1024 UV template + grain-textured paper proof PNG
//!   generation ([`template_bytes`], [`paper_bytes`]) and glTF 2.0 `.glb`
//!   packing ([`pack_bytes`]).
//! - Multi-asset [`PapercraftScene`] composition for environments, props,
//!   characters, lights, cameras, and animations — plus a compiler from
//!   [`slate_domain::ShotDocument`] (`slate.shot.v1`) directly into a
//!   [`PapercraftScene`].
//! - Pure-Rust Z-buffered 3D perspective & orthographic renderer
//!   ([`PapercraftRenderer`]) implementing [`slate_ports::Renderer`] and
//!   [`crate::resumable_render::FrameRangeRenderer`] with zero Blender binary
//!   and `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

pub mod character;
pub mod glb;
pub mod mesh;
pub mod renderer;
pub mod scene;
pub mod spec;
pub mod template;
pub mod terrain;

pub use character::{
    default_character_settings_map, ActorChoreography, ActorWaypoint, BeatEasing, BrakingEvent,
    CameraBeat, CameraSupport, CharacterFieldKind, CharacterFieldMeta, CharacterValidationError,
    ChoreographyAction, ChoreographyScript, FacialActingBeat, FacialPerformanceTrack, HandBinding,
    InteractionPhase, LeadFoot, PapercraftCharacterSpec, PoseOffsets, PropInteraction,
    PropKeyframe, PropMotionTrack, StudioRng, ARKIT_CHANNELS, CHARACTER_ACTION_NAMES,
    CHARACTER_FIELDS, CHARACTER_FORMAT_V1, CLOTH_PALETTE, HAIR_PALETTE, RANDOM_CHARACTER_NAMES,
    SKIN_PALETTE,
};

pub use glb::pack as pack_glb;
pub use mesh::{
    apply_flex_morph, build_part_mesh, evaluate_part_transforms, EvaluatedPartTransform, Mesh,
};
pub use renderer::{
    render_orthographic_review_png, render_scene_frame, render_spec_frame, PapercraftRenderConfig,
    PapercraftRenderError, PapercraftRenderer, PapercraftShotFrameRenderer,
    PAPERCRAFT_RENDERER_VERSION, PAPERCRAFT_RENDER_STAGE,
};
pub use scene::{
    analyze_orthographic_review, compile_shot_to_papercraft_scene, AssetAnimationBinding,
    OrthographicReview, PapercraftAssetCatalog, PapercraftScene, PlacedAsset, ProjectedBounds,
    SceneCamera, SceneLight, SceneLightKind, SceneNodeTrack, SceneTrackKeyframe, SceneTrackPath,
    ViewProjectionReport,
};
pub use spec::{
    Clip, DesignBrief, Paint, PapercraftError, PapercraftSpec, Part, Shape, Track, UvMap, Vec3,
};
pub use template::{
    decode_png_rgba, encode_rgb_png, render_template, DecodedImage, PngError, TEMPLATE_SIZE,
};
pub use terrain::{
    export_terrain_glb, NoiseLayerKind, TerrainAtmosphere, TerrainBiome, TerrainFeature,
    TerrainMesh, TerrainNoiseLayer, TerrainSample, TerrainScatter, TerrainSpec,
    TerrainValidationError, TERRAIN_FORMAT_V1,
};

/// Generate the labeled 1024x1024 UV guide PNG and pretty-printed `uv_map.json`
/// bytes from raw Papercraft specification JSON.
pub fn template_bytes(json: &[u8]) -> Result<(Vec<u8>, Vec<u8>), PapercraftError> {
    let spec: PapercraftSpec = serde_json::from_slice(json)
        .map_err(|e| PapercraftError::InvalidJson(format!("invalid papercraft spec JSON: {e}")))?;
    let (png, map) = template::render_template(&spec, true)?;
    let map_bytes = serde_json::to_vec_pretty(&map)
        .map_err(|e| PapercraftError::Serialization(e.to_string()))?;
    Ok((png, map_bytes))
}

/// Generate a clean grain-textured paper proof PNG using the spec's declared
/// palette colors (or default pastel colors) with no registration marks.
pub fn paper_bytes(json: &[u8]) -> Result<Vec<u8>, PapercraftError> {
    let spec: PapercraftSpec = serde_json::from_slice(json)
        .map_err(|e| PapercraftError::InvalidJson(format!("invalid papercraft spec JSON: {e}")))?;
    Ok(template::render_template(&spec, false)?.0)
}

/// Validate the spec, UV map, and PNG texture, then pack them into a complete
/// animated glTF 2.0 binary (`.glb`).
pub fn pack_bytes(json: &[u8], uv: &[u8], png: &[u8]) -> Result<Vec<u8>, PapercraftError> {
    let spec: PapercraftSpec = serde_json::from_slice(json)
        .map_err(|e| PapercraftError::InvalidJson(format!("invalid papercraft spec JSON: {e}")))?;
    let map: UvMap = serde_json::from_slice(uv)
        .map_err(|e| PapercraftError::InvalidJson(format!("invalid UV map JSON: {e}")))?;
    spec.validate(&map)?;
    // Verify the PNG decodes cleanly before embedding it in the GLB.
    template::decode_png_rgba(png)
        .map_err(|e| PapercraftError::InvalidTexture(format!("invalid PNG texture: {e}")))?;
    glb::pack(&spec, &map, png)
}

/// Build the full paint brief prompt for an image generator or texture artist,
/// grouped by UV island.
pub fn build_paint_brief(spec: &PapercraftSpec, map: &UvMap, include_json: bool) -> String {
    let mut out = String::new();
    out.push_str(
        "Paint a 1024x1024 papercraft texture matching the exact UV island rectangles below. \
         Keep the layout fixed, paint fully to the edges of every island, and replace all guide \
         borders and labels with tactile colored paper grain.\n",
    );
    if !spec.title.is_empty() {
        out.push_str(&format!("\nSubject: {}", spec.title));
    }
    if !spec.style.is_empty() {
        out.push_str(&format!("\nStyle: {}", spec.style));
    }
    out.push('\n');

    let mut animated_parts = std::collections::BTreeSet::new();
    for clip in &spec.clips {
        for track in &clip.tracks {
            animated_parts.insert(track.part.as_str());
        }
    }

    for (island, rect) in map {
        let px = [
            (rect[0] * f64::from(TEMPLATE_SIZE)).round() as u32,
            (rect[1] * f64::from(TEMPLATE_SIZE)).round() as u32,
            (rect[2] * f64::from(TEMPLATE_SIZE)).round() as u32,
            (rect[3] * f64::from(TEMPLATE_SIZE)).round() as u32,
        ];
        out.push_str(&format!(
            "\nIsland {island} [{}, {}, {}, {}]:\n",
            px[0], px[1], px[2], px[3]
        ));
        if let Some(paint) = spec.palette.get(island) {
            out.push_str(&format!(
                "  Base color: {} — {}\n",
                paint.color, paint.paint
            ));
        }
        for part in &spec.parts {
            let uses_island =
                part.uv_island == *island || part.rim_island.as_deref() == Some(island.as_str());
            if !uses_island {
                continue;
            }
            let note = if part.rim_island.as_deref() == Some(island.as_str()) {
                part.rim_paint.as_deref().unwrap_or(part.paint.as_str())
            } else {
                part.paint.as_str()
            };
            let motion_tag = if animated_parts.contains(part.name.as_str())
                || matches!(part.shape, Shape::Stem | Shape::Leaf | Shape::Petal)
            {
                " (animated)"
            } else {
                ""
            };
            if note.is_empty() {
                out.push_str(&format!("  - {}{motion_tag}\n", part.name));
            } else {
                out.push_str(&format!("  - {}{motion_tag}: {note}\n", part.name));
            }
        }
    }

    if include_json {
        if let Ok(raw) = serde_json::to_string(spec) {
            out.push_str("\nSource specification JSON:\n");
            out.push_str(&raw);
        }
    }
    out
}
