//! Deterministic spatial layout & camera safety solver (Blender Z-up meters).
//!
//! Runs right before [`HeadlessBlenderAssembler`] to guarantee:
//! - Seated characters rest directly on actual barstool cushions (zero floating).
//! - Standing/dancing characters stay separated (`>= 0.85m`) and clear furniture.
//! - Cameras maintain eye-level framing, head clearance, and deflect laterally
//!   around foreground dancers and furniture AABBs (zero body wipes or table clips).

#![forbid(unsafe_code)]

use crate::blender_assembly::{AssemblyBodyMotion, AssemblyCameraCue, AssemblyInteriorSet};
use serde::{Deserialize, Serialize};

/// Named contact anchor in Y-up meters shared with Choreography and IK/HOI-Diff.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageContactAnchor {
    pub id: String,
    pub label: String,
    pub prop_id: String,
    pub position_yup: [f32; 3],
    pub interaction_kind: String,
}

/// Complete real-meter stage summary handed to the Choreographer BEFORE motion/camera generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageLayoutSummary {
    pub coordinate_system: String,
    pub bar_counter_yup_bounds: Option<([f32; 3], [f32; 3])>,
    pub seat_positions_yup: Vec<(String, [f32; 3], f32)>,
    pub contact_anchors: Vec<StageContactAnchor>,
    pub dance_floor_zone_yup: Option<([f32; 2], [f32; 2])>,
    pub off_limits_note: String,
}

impl StageLayoutSummary {
    /// Format a compact coordinate table for the Choreographer LLM prompt.
    pub fn to_prompt_notes(&self) -> String {
        let mut out = format!("SHARED STAGE LAYOUT ({}):\n", self.coordinate_system);
        if let Some((bmin, bmax)) = self.bar_counter_yup_bounds {
            out.push_str(&format!(
                "- bar_counter (prop_id='bar_counter', static furniture): x=[{:.2}, {:.2}], y=[{:.2}, {:.2}], z=[{:.2}, {:.2}] (bar front facing dancers is at z={:.2}, top surface y={:.2})\n",
                bmin[0], bmax[0], bmin[1], bmax[1], bmin[2], bmax[2], bmax[2], bmax[1]
            ));
        }
        for (id, pos, sh) in &self.seat_positions_yup {
            out.push_str(&format!(
                "- {id}: center=[{:.2}, 0.00, {:.2}], seat_top_y={:.2}\n",
                pos[0], pos[2], sh
            ));
        }
        for a in &self.contact_anchors {
            out.push_str(&format!(
                "- anchor '{}' (prop_id='{}', kind='{}'): [{:.2}, {:.2}, {:.2}] — {}\n",
                a.id,
                a.prop_id,
                a.interaction_kind,
                a.position_yup[0],
                a.position_yup[1],
                a.position_yup[2],
                a.label
            ));
        }
        if let Some((zmin, zmax)) = self.dance_floor_zone_yup {
            out.push_str(&format!(
                "- dance_floor_zone: x=[{:.2}, {:.2}], z=[{:.2}, {:.2}] (all dancers & opening camera start here)\n",
                zmin[0], zmax[0], zmin[1], zmax[1]
            ));
        }
        if !self.off_limits_note.is_empty() {
            out.push_str(&format!("- RULE: {}\n", self.off_limits_note));
        }
        out
    }
}

/// Derive a [`StageLayoutSummary`] in Y-up meters from an [`AssemblyInteriorSet`].
/// Recall: Slate Y-up `(x, y, z)` maps to Blender Z-up `(x, -z, y)`.
pub fn build_stage_layout_summary(set: &AssemblyInteriorSet) -> StageLayoutSummary {
    let bar_bounds = set.bar_counter.as_ref().map(|b| {
        let hx = b.length * 0.5;
        let hy = b.depth * 0.5;
        let z_front = -(b.center_xy[1] - hy);
        let z_back = -(b.center_xy[1] + hy);
        (
            [b.center_xy[0] - hx, 0.0, z_back.min(z_front)],
            [b.center_xy[0] + hx, b.height, z_back.max(z_front)],
        )
    });
    let seat_positions_yup: Vec<(String, [f32; 3], f32)> = set
        .stools
        .iter()
        .map(|s| {
            (
                s.id.clone(),
                [s.position[0], s.seat_height, -s.position[1]],
                s.seat_height,
            )
        })
        .collect();
    let mut contact_anchors = Vec::new();
    if let Some(bt) = &set.bar_table {
        let top_y = bt.height + 0.025;
        let z_edge = -(bt.center_xy[1] + bt.radius * 0.42);
        for (idx, s) in set.stools.iter().enumerate() {
            let side_offset = if s.position[0] < bt.center_xy[0] {
                -bt.radius * 0.65
            } else {
                bt.radius * 0.65
            };
            let hand_lbl = if s.position[0] < bt.center_xy[0] {
                "left"
            } else {
                "right"
            };
            contact_anchors.push(StageContactAnchor {
                id: format!("bar_table_seat_{idx}_{hand_lbl}"),
                label: format!(
                    "Forward {hand_lbl}-hand rest on round high-top bar table (ONLY for actor on {})",
                    s.id
                ),
                prop_id: "bar_table".to_string(),
                position_yup: [bt.center_xy[0] + side_offset, top_y, z_edge],
                interaction_kind: "surface_contact".to_string(),
            });
        }
    } else if let Some(b) = &set.bar_counter {
        let top_y = b.height + 0.045;
        let z_edge = -(b.center_xy[1] - b.depth * 0.5 - 0.06);
        for (idx, s) in set.stools.iter().enumerate() {
            contact_anchors.push(StageContactAnchor {
                id: format!("bar_top_seat_{idx}_right"),
                label: format!(
                    "Right-hand rest on bar counter beside {} (use ONLY for the actor seated on {})",
                    s.id, s.id
                ),
                prop_id: "bar_counter".to_string(),
                position_yup: [s.position[0] - 0.28, top_y, z_edge],
                interaction_kind: "surface_contact".to_string(),
            });
            contact_anchors.push(StageContactAnchor {
                id: format!("bar_top_seat_{idx}_left"),
                label: format!(
                    "Left-hand rest on bar counter beside {} (use ONLY for the actor seated on {})",
                    s.id, s.id
                ),
                prop_id: "bar_counter".to_string(),
                position_yup: [s.position[0] + 0.28, top_y, z_edge],
                interaction_kind: "surface_contact".to_string(),
            });
        }
    }
    StageLayoutSummary {
        coordinate_system:
            "right-handed Y-up meters (+Z points from bar toward dance floor & camera)".to_string(),
        bar_counter_yup_bounds: bar_bounds,
        seat_positions_yup,
        contact_anchors,
        dance_floor_zone_yup: Some(([-2.6, 1.65], [2.6, 4.4])),
        off_limits_note: "Seated eye height on 0.72m stool is ~1.60m (standing eye ~1.40m). NEVER place dancers or standing actors behind the bar (z < -0.25). Keep the opening dance-floor glide lane x=[-0.65, +0.45] clear of dancers (±0.65m flanked by visible foreground dancers). Keep hero close-up cameras within the lead's front-3/4 cone (x=[-1.15, +0.55], z=[1.15, 2.25], y=[1.50, 1.84]).".to_string(),
    }
}

/// Axis-aligned bounding box in Blender Z-up meters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialBoxAabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl SpatialBoxAabb {
    pub fn expanded(self, margin: f32) -> Self {
        Self {
            min: [
                self.min[0] - margin,
                self.min[1] - margin,
                self.min[2] - margin,
            ],
            max: [
                self.max[0] + margin,
                self.max[1] + margin,
                self.max[2] + margin,
            ],
        }
    }

    pub fn contains_xy(self, p: [f32; 2]) -> bool {
        p[0] >= self.min[0] && p[0] <= self.max[0] && p[1] >= self.min[1] && p[1] <= self.max[1]
    }

    pub fn contains_3d(self, p: [f32; 3]) -> bool {
        p[0] >= self.min[0]
            && p[0] <= self.max[0]
            && p[1] >= self.min[1]
            && p[1] <= self.max[1]
            && p[2] >= self.min[2]
            && p[2] <= self.max[2]
    }

    /// Push a 2D point outside the box along the shallowest XY axis.
    pub fn push_out_xy(self, p: [f32; 2]) -> [f32; 2] {
        if !self.contains_xy(p) {
            return p;
        }
        let d_left = p[0] - self.min[0];
        let d_right = self.max[0] - p[0];
        let d_down = p[1] - self.min[1];
        let d_up = self.max[1] - p[1];
        let m = d_left.min(d_right).min(d_down).min(d_up);
        if m == d_left {
            [self.min[0], p[1]]
        } else if m == d_right {
            [self.max[0], p[1]]
        } else if m == d_down {
            [p[0], self.min[1]]
        } else {
            [p[0], self.max[1]]
        }
    }
}

/// Whether an actor sits on a parametric stool or stands/dances freely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorSpatialRole {
    Seated { seat_index: usize },
    Standing,
}

/// Input actor metadata handed to [`solve_actor_placements`].
#[derive(Clone, Debug)]
pub struct SpatialActorInput {
    pub actor_id: String,
    pub role: ActorSpatialRole,
    pub hip_height_m: f32,
    pub eye_height_m: f32,
    pub desired_xy: [f32; 2],
}

/// Tunable clearance parameters in meters.
#[derive(Clone, Copy, Debug)]
pub struct SpatialSolveConfig {
    pub min_actor_spacing_m: f32,
    pub furniture_actor_margin_m: f32,
    pub furniture_camera_margin_m: f32,
    pub actor_camera_clearance_m: f32,
}

impl Default for SpatialSolveConfig {
    fn default() -> Self {
        Self {
            min_actor_spacing_m: 0.85,
            furniture_actor_margin_m: 0.35,
            furniture_camera_margin_m: 0.35,
            actor_camera_clearance_m: 0.55,
        }
    }
}

/// Extract furniture collision AABBs from an [`AssemblyInteriorSet`].
pub fn furniture_aabbs_from_interior(set: Option<&AssemblyInteriorSet>) -> Vec<SpatialBoxAabb> {
    let Some(set) = set else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(bar) = &set.bar_counter {
        let hx = bar.length * 0.5;
        let hy = bar.depth * 0.5;
        out.push(SpatialBoxAabb {
            min: [bar.center_xy[0] - hx, bar.center_xy[1] - hy, 0.0],
            max: [bar.center_xy[0] + hx, bar.center_xy[1] + hy, bar.height],
        });
    }
    out
}

/// Adjust actor root translations in Blender Z-up meters so seated actors sit
/// directly on their assigned barstool cushions and standing actors maintain
/// clean separation from each other and furniture.
pub fn solve_actor_placements(
    actors: &[SpatialActorInput],
    motions: &mut [Option<AssemblyBodyMotion>],
    interior: Option<&AssemblyInteriorSet>,
    cfg: SpatialSolveConfig,
) -> Vec<[f32; 2]> {
    let count = actors.len();
    let mut xy: Vec<[f32; 2]> = actors.iter().map(|a| a.desired_xy).collect();
    let bar_aabbs = furniture_aabbs_from_interior(interior);

    // 1. Snap seated actors directly onto stool centers
    if let Some(set) = interior {
        for (i, actor) in actors.iter().enumerate() {
            if let ActorSpatialRole::Seated { seat_index } = actor.role {
                if let Some(stool) = set.stools.get(seat_index) {
                    xy[i] = [stool.position[0], stool.position[1]];
                }
            }
        }
    }

    // 2. Iteratively separate overlapping actors and push standing actors out of counters
    for _ in 0..8 {
        for i in 0..count {
            for j in (i + 1)..count {
                let dx = xy[j][0] - xy[i][0];
                let dy = xy[j][1] - xy[i][1];
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < cfg.min_actor_spacing_m {
                    let (nx, ny) = if dist > 1e-4 {
                        (dx / dist, dy / dist)
                    } else {
                        (1.0, 0.0)
                    };
                    let push = cfg.min_actor_spacing_m - dist;
                    match (actors[i].role, actors[j].role) {
                        (ActorSpatialRole::Seated { .. }, ActorSpatialRole::Standing) => {
                            xy[j][0] += nx * push;
                            xy[j][1] += ny * push;
                        }
                        (ActorSpatialRole::Standing, ActorSpatialRole::Seated { .. }) => {
                            xy[i][0] -= nx * push;
                            xy[i][1] -= ny * push;
                        }
                        _ => {
                            xy[i][0] -= nx * push * 0.5;
                            xy[i][1] -= ny * push * 0.5;
                            xy[j][0] += nx * push * 0.5;
                            xy[j][1] += ny * push * 0.5;
                        }
                    }
                }
            }
        }
        for (i, actor) in actors.iter().enumerate() {
            if matches!(actor.role, ActorSpatialRole::Standing) {
                for box_a in &bar_aabbs {
                    let pushed = box_a
                        .expanded(cfg.furniture_actor_margin_m)
                        .push_out_xy(xy[i]);
                    xy[i] = pushed;
                }
                // Keep standing dancers strictly on the dance floor (Blender y <= -1.65),
                // NEVER behind the bar counter where the bar slices their torso.
                if interior.is_some() && xy[i][1] > -1.65 {
                    xy[i][1] = -1.85;
                }
            }
        }
    }

    // 3. Apply solved XY + seat/floor Z onto each actor's Blender Z-up root translations
    for (i, actor) in actors.iter().enumerate() {
        let Some(Some(motion)) = motions.get_mut(i) else {
            continue;
        };
        let Some(first) = motion.root_translations.first().copied() else {
            continue;
        };
        let dx = xy[i][0] - first[0];
        let dy = xy[i][1] - first[1];
        let target_z = match (actor.role, interior) {
            (ActorSpatialRole::Seated { seat_index }, Some(set)) => set
                .stools
                .get(seat_index)
                .map(|s| s.seat_height + 0.14)
                .unwrap_or(actor.hip_height_m),
            (ActorSpatialRole::Seated { .. }, None) => 0.72 + 0.14,
            (ActorSpatialRole::Standing, _) => actor.hip_height_m,
        };
        for p in &mut motion.root_translations {
            p[0] += dx;
            p[1] += dy;
            if matches!(actor.role, ActorSpatialRole::Seated { .. }) {
                let delta = (p[2] - first[2]).clamp(-0.03, 0.03);
                p[2] = target_z + delta;
            } else if interior.is_some() {
                // Keep HY-Motion's dance steps, sway, and upper-body groove while tethering
                // horizontal drift around the solved flank origin so dancers never walk across
                // the center camera glide lane into the lens.
                let ox = p[0] - xy[i][0];
                let oy = p[1] - xy[i][1];
                let dist = (ox * ox + oy * oy).sqrt();
                if dist > 0.28 {
                    let s = 0.28 / dist;
                    p[0] = xy[i][0] + ox * s;
                    p[1] = xy[i][1] + oy * s;
                }
                if p[1] > -1.75 {
                    p[1] = -1.75;
                }
                let delta = (p[2] - first[2]).clamp(-0.08, 0.12);
                p[2] = target_z + delta;
            }
            // Outdoor scenes preserve ground-snapped Z elevation from ground_snap_motion_clip.
        }
    }

    xy
}

fn push_point_out_of_cylinder_xy(p: [f32; 3], center_xy: [f32; 2], radius: f32) -> [f32; 3] {
    let dx = p[0] - center_xy[0];
    let dy = p[1] - center_xy[1];
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < radius {
        let (nx, ny) = if dist > 1e-4 {
            (dx / dist, dy / dist)
        } else {
            (1.0, 0.0)
        };
        [center_xy[0] + nx * radius, center_xy[1] + ny * radius, p[2]]
    } else {
        p
    }
}

/// Sanitize camera cues in Blender Z-up meters:
/// - Keeps camera eye-level (`[lead_eye_z - 0.10, lead_eye_z + 0.24]`).
/// - Keeps look target centered near eyes (`[lead_eye_z - 0.08, lead_eye_z + 0.04]`).
/// - Enforces front-3/4 readability cone on hero/close-up cues (`frame > 0`).
/// - Enforces minimum distance from target to avoid wide-angle head distortion.
/// - Deflects cues laterally around furniture AABBs and non-lead actors.
/// - Checks consecutive chord segments so Bezier paths never clip dancers' heads.
pub fn solve_safe_camera_cues(
    cues: &mut [AssemblyCameraCue],
    lead_eye_pos: [f32; 3],
    non_lead_positions_xy: &[[f32; 2]],
    furniture: &[SpatialBoxAabb],
    cfg: SpatialSolveConfig,
) {
    let eye_z = lead_eye_pos[2];
    for cue in cues.iter_mut() {
        // 1. Clamp target height around lead's eyes (prevents under-chin cropping)
        cue.target[2] = cue.target[2].clamp(eye_z - 0.08, eye_z + 0.04);

        // 2. Keep camera height eye-level (no worm's-eye shots)
        cue.position[2] = cue.position[2].clamp(eye_z - 0.10, eye_z + 0.24);

        // 3. Enforce front-3/4 readability cone on hero/close-up cues (never side/back or empty gap)
        let horiz_dist = ((cue.position[0] - lead_eye_pos[0]).powi(2)
            + (cue.position[1] - lead_eye_pos[1]).powi(2))
        .sqrt();
        let is_hero_closeup = cue.frame > 0 && (cue.lens_mm >= 40.0 || horiz_dist < 2.35);
        if is_hero_closeup {
            cue.target[0] = cue.target[0].clamp(lead_eye_pos[0] - 0.25, lead_eye_pos[0] + 0.25);
            cue.target[1] = cue.target[1].clamp(lead_eye_pos[1] - 0.25, lead_eye_pos[1] + 0.15);
            let mut dy = cue.position[1] - lead_eye_pos[1];
            if dy > -1.15 {
                dy = -1.15;
                cue.position[1] = lead_eye_pos[1] + dy;
            }
            let max_dx = 0.62 * (-dy);
            cue.position[0] =
                (cue.position[0] - lead_eye_pos[0]).clamp(-max_dx, max_dx) + lead_eye_pos[0];
        }

        // 4. Enforce focal-length head clearance distance
        let min_dist = (0.78 * (cue.lens_mm / 35.0).max(0.9)).max(0.85);
        let dx = cue.position[0] - cue.target[0];
        let dy = cue.position[1] - cue.target[1];
        let dz = cue.position[2] - cue.target[2];
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        if dist < min_dist {
            let (nx, ny, nz) = if dist > 1e-4 {
                (dx / dist, dy / dist, dz / dist)
            } else {
                (0.25, -0.96, 0.05)
            };
            cue.position = [
                cue.target[0] + nx * min_dist,
                cue.target[1] + ny * min_dist,
                (cue.target[2] + nz * min_dist).clamp(eye_z - 0.10, eye_z + 0.24),
            ];
        }

        // 5. Push camera outside furniture AABBs
        for box_a in furniture {
            let expanded = box_a.expanded(cfg.furniture_camera_margin_m);
            if expanded.contains_3d(cue.position) {
                let xy = expanded.push_out_xy([cue.position[0], cue.position[1]]);
                cue.position[0] = xy[0];
                cue.position[1] = xy[1];
            }
        }

        // 6. Deflect camera laterally away from non-lead actor cylinders
        for &act_xy in non_lead_positions_xy {
            cue.position =
                push_point_out_of_cylinder_xy(cue.position, act_xy, cfg.actor_camera_clearance_m);
        }
    }

    // 7. Continuous chord collision check so camera paths clear dancers between keyframes
    let chord_radius = cfg.actor_camera_clearance_m.clamp(0.50, 0.60);
    if cues.len() >= 2 && !non_lead_positions_xy.is_empty() {
        for _ in 0..2 {
            for i in 0..(cues.len() - 1) {
                for &t in &[0.25_f32, 0.50_f32, 0.75_f32] {
                    let sx =
                        cues[i].position[0] + (cues[i + 1].position[0] - cues[i].position[0]) * t;
                    let sy =
                        cues[i].position[1] + (cues[i + 1].position[1] - cues[i].position[1]) * t;
                    for &act_xy in non_lead_positions_xy {
                        let dx = sx - act_xy[0];
                        let dy = sy - act_xy[1];
                        let dist = (dx * dx + dy * dy).sqrt();
                        if dist < chord_radius {
                            let push = (chord_radius - dist) + 0.06;
                            let sign = if dx.abs() > 1e-3 {
                                dx.signum()
                            } else if sx >= act_xy[0] {
                                1.0
                            } else {
                                -1.0
                            };
                            cues[i].position[0] += sign * push * 0.6;
                            cues[i + 1].position[0] += sign * push * 0.6;
                        }
                    }
                }
            }
        }
    }
}
