# Declarative 3D shot format: `slate.shot.v1` (SLA-51)

**Status:** normative specification, SLA-51. This document and its examples
define the versioned declarative scene data that the Slate renderer consumes
for one shot: primitive geometry, immutable pinned asset references,
transforms, camera, lighting, materials, and keyframes over an absolute frame
interval. The format is **pure data**. Model output can fill declared data
fields only; there is no field in v1 that can carry a script, an expression, a
driver formula, a shader program, a file path, or a network URI into the
renderer.

This specification sits below the production handoff contract
([production-data-contracts.md](./production-data-contracts.md)): a handoff
shot plan (`shotId`, frame range, beats, subject and audio references) says
*which* shots exist and *when*; a `slate.shot.v1` document says what one of
those shots contains and how its subjects move. Chunk, beat, speaker, grant,
and coverage rules remain owned by the handoff pipeline (its steps 1–15).
The renderer boundary is the one fixed in
[ports-and-contracts.md](./ports-and-contracts.md) §6 (`Renderer`, §2
`RenderRequest`): validated declarative scene data in, frame manifest out, no
model-authored executable scripts by construction. Timing rules follow
[foundations.md](../foundations.md) §1: integer frames `[start, end)`, cuts
only at shot boundaries, at most 300 seconds.

The format lives under `docs/architecture/examples/shot-format/`:

| File | Role |
| --- | --- |
| `shot.v1.schema.json` | JSON Schema (Draft 2020-12) for `slate.shot.v1`, `schemaVersion: 1` |
| `valid-shot-01-opening.json` | Benchmark Shot 1 `[0, 120)`: bead waits above the chute, flower droops at 0° |
| `valid-shot-02-descent-contact.json` | Benchmark Shot 2 `[120, 240)`: bead rolls left→right, basin contact at frame 228 |
| `valid-shot-03-payoff-hold.json` | Benchmark Shot 3 `[240, 360)`: petals bloom 0°→75°, final hold `[336, 360)` |
| `invalid-unknown-asset.json` | `bead@99` against a manifest holding `bead@3`; rejected `UNKNOWN_ASSET_REF` |
| `invalid-unsupported-operation.json` | A `metaball` geometry node; rejected `UNSUPPORTED_OPERATION` |
| `invalid-out-of-range-keyframe.json` | Keyframe at frame 240 in a `[120, 240)` shot; rejected `KEYFRAME_OUT_OF_RANGE` |
| `invalid-arbitrary-script.json` | A Blender Python `script` field on a node; rejected `ARBITRARY_SCRIPT_FORBIDDEN` |
| `expected-outcomes.json` | Every fixture mapped to its exact validity, pipeline stage, and error code (§10) |

## 1. Coordinate system, units, and rotation

### 1.1 Canonical v1 frame (normative)

Every v1 document declares, and the schema pins by `const`, exactly one
coordinate system (`coordinateSystem`):

| Aspect | v1 rule |
| --- | --- |
| Handedness | right-handed |
| Axes | `x` right, `y` forward (away from the camera, into the scene), `z` up |
| Units | meters |
| Origin | Shot-local scene origin; benchmark shots use the bench centre at bead depth as in `fixtures/last-drop/` |
| Vectors | `[x, y, z]` arrays of finite numbers, each component in `[-1000, 1000]` (schema bounds) |

This is the Blender world convention (Z-up, Y-forward), so a renderer can map
v1 data onto Blender objects without an axis conversion. A shot that declares
any other handedness, up axis, forward axis, or unit is schema-invalid; v1 has
no per-shot axis options.

### 1.2 Rotation representation (normative)

The one canonical rotation form in v1 is **Euler XYZ in degrees**:
`rotationEulerDeg: [rx, ry, rz]`, applied X first, then Y, then Z (the Blender
`'XYZ'` Euler order), each component finite and in `[-360, 360]`. Quaternions,
axis-angle arrays, and rotation matrices are not accepted in v1. One form only
keeps evaluation deterministic and identical across readers: the same
`rotationEulerDeg` always means the same orientation.

### 1.3 Converting the `fixtures/last-drop/` data

The reference fixtures use the screen-facing convention of
`primitive-assets.json`: `x` right, `y` up, `z` toward the camera, scene units
for a miniature set. Because that convention is a proper rotation of the v1
frame, fixture values convert exactly:

```text
v1.x = fixture.x
v1.y = -fixture.z        (toward camera becomes negative forward)
v1.z = fixture.y         (up stays up)
```

Positions convert component-wise by that formula. Every fixture rotation is
single-axis, so the conversion is exact as well: a fixture rotation about `x`
keeps its angle about v1 `x`; about fixture `y` (up) becomes the same angle
about v1 `z`; about fixture `z` (toward camera) becomes the negated angle
about v1 `y`. Example: the chute slab's fixture `rotationDegrees [0, 0, -18]`
descending left→right becomes v1 `[0, 18, 0]` — a positive rotation about the
forward axis tips `+x` downward, which is exactly the left-high,
right-low slab. Multi-axis fixture rotations (none occur in the benchmark)
must be converted through their rotation matrices and re-expressed as v1
Euler XYZ; they are never converted component-wise by guesswork.

Worked conversions used by the benchmark fixtures:

| Fixture value | v1 value | Meaning |
| --- | --- | --- |
| Bead start `[-0.82, 0.62, 0]` | `[-0.82, 0, 0.62]` | Balanced above the chute's high end |
| Bead basin rest `[0.62, -0.56, 0]` | `[0.62, 0, -0.56]` | Resting in the basin from frame 228 |
| Bench top `y = -0.83` | `z = -0.83` | Bench surface plane |
| Basin interior floor `y = -0.69` | `z = -0.69` | Bead centre `-0.69 + 0.13 = -0.56` (radius 0.13) |
| Camera Shot 1 `[0, 0.25, 3.4]` | `[0, -3.4, 0.25]` | Wide, in front of the bench (`-y`), slightly above |
| Key light `[1.6, 2.2, 2.4]` | `[1.6, -2.4, 2.2]` | `light:key@1` anchor of `set:workshop-chute@1` |

Petal azimuths in `flower@1` (`petalAzimuthDegrees [90, 162, 234, 306, 18]`,
measured in the fixture `x`/`y` plane from `+x`) become directions
`(cos θ, 0, sin θ)` in the v1 `x`/`z` plane. A petal box whose length lies
along local `x` therefore carries v1 rotation `[0, -θ, 0]` and a local offset
along that direction from the hub centre. The shared opening angle itself is
data, not geometry (§7): the `petalOpeningAngleDeg` channel carries the
0°→75° values of `expected-poses.json` unchanged.

## 2. Time: absolute frames, `fps`, and the 300-second ceiling

All timing in v1 is **absolute integer frames** inside one half-open interval:

- `frameInterval: { startFrame, endFrame }` denotes `[startFrame, endFrame)`:
  `startFrame` is included, `endFrame` is exclusive, the frame count is
  `endFrame - startFrame`, and the last displayed frame is `endFrame - 1`.
  Benchmark: Shot 1 `[0, 120)`, Shot 2 `[120, 240)`, Shot 3 `[240, 360)`;
  frame 120 belongs only to Shot 2, frame 228 (contact) is displayed inside
  Shot 2 (`120 <= 228 < 240`), and the final hold `[336, 360)` is displayed
  inside Shot 3.
- `fps` is a positive integer (schema `1..240`). Durations are frame counts,
  never wall-clock floats (ports §1 rule 6).
- The ceiling is normative: `1 <= endFrame - startFrame <= fps * 300`. A
  short may last any positive duration up to and including 300 seconds. At
  24 fps, 7,200 frames pass and 7,201 fail (`DURATION_OUT_OF_RANGE`, §10
  step 5). `endFrame` carries only schema `minimum: 0`, so an empty or
  reversed interval reaches the semantic step and is reported as
  `INVALID_FRAME_INTERVAL`, not as a generic schema error.
- **Cut boundaries are deterministic and live between shots.** A shot
  document contains no incoming or outgoing cut fields and no camera
  animation (§6): the hard cuts at frames 120 and 240 of the benchmark are
  simply the shared boundaries of adjacent shot intervals, reconciled by the
  handoff timeline coverage check. Inside a shot, nothing reframes, resets,
  or jumps: every animated value is a pure function of the absolute frame
  (§7).
- Keyframes always use absolute frames (never shot-relative offsets), so a
  keyframe at frame 228 means frame 228 in Shot 2, in the handoff, and in the
  rendered manifest alike. Each keyframe must satisfy
  `startFrame <= frame < endFrame` (`KEYFRAME_OUT_OF_RANGE`, §10 step 13);
  an out-of-range keyframe is rejected, never clamped into the interval.

## 3. Identifiers and pinned references

Every ID and reference in v1 is a single-line, typed, exact-match token:

| Field | Pattern | Meaning |
| --- | --- | --- |
| `shotId` | `shot:<n>`, `n >= 1` | The shot inside the short, e.g. `shot:2` |
| `nodeId` | `node:<slug>` | One scene node, unique in the shot (`DUPLICATE_NODE_ID`) |
| `materialId` | `mat:<slug>` | One declared material (`DUPLICATE_MATERIAL_ID`) |
| `lightId` | `light:<slug>` | One declared light (`DUPLICATE_LIGHT_ID`) |
| `cameraId` | `camera:<slug>` | The shot camera |
| `shortRef` / `projectRef` / `setRef` / `rigRef` | `pinnedRef`: `^(proj\|project\|short\|set\|rig\|camera\|asset\|local\|setup\|char\|voice\|beat\|mat\|light):[a-z][a-z0-9_-]*@[1-9][0-9]*$` | Revision-pinned parents, e.g. `short:last-drop@1`, `set:workshop-chute@1`, `camera:vertical-9x16@1` |
| `assetRef` | `asset:<id>@<rev>`, `local:<id>@<rev>`, or bare `<id>@<rev>` | Immutable pinned asset reference (below) |

Two rules apply to **every** ID and reference field without exception, exactly
as in the production-handoff schema:

- **No line terminators.** Each typed ID and pinned reference carries
  `"not": { "pattern": "[\\r\\n\\u2028\\u2029]" }`, so CR, LF, U+2028, or
  U+2029 anywhere — including a trailing terminator smuggled in by a text
  pipeline — is schema-invalid. IDs are never trimmed, escaped, or repaired
  into validity. (The anchored patterns alone are not sufficient: `$` can
  match before a trailing newline, which is why the explicit ban exists. The
  verification script in §11 probes a trailing-newline `nodeId`.)
- **Pinned, exact, closed.** References are matched by exact string equality
  only — never by prefix, family, case-folding, or "latest". Every
  fixed-shape object sets `additionalProperties: false`: an unknown field on
  a fixed-shape object is invalid in v1, and additive fields arrive only with
  a new schema version (§9). Resolution is semantic, not shape: a
  well-formed `bead@99` still fails when the shot manifest declares only
  `bead@3` (§10 step 8).

The exact `pinnedRef` syntax is normative and closed:

```text
^(proj|project|short|set|rig|camera|asset|local|setup|char|voice|beat|mat|light):[a-z][a-z0-9_-]*@[1-9][0-9]*$
```

That is, one namespace prefix from that closed list (`proj`, `project`,
`short`, `set`, `rig`, `camera`, `asset`, `local`, `setup`, `char`,
`voice`, `beat`, `mat`, `light`), a single `:`, a name starting with a
lowercase letter and continuing with lowercase letters, digits, `_`, or
`-`, then `@` and a positive integer revision with no leading zero. The
name character class contains no `.`, so `..` traversal is
unrepresentable; it contains no `/` and the pattern admits exactly one
`:`, so every matching string has zero slashes and zero `://`, and URI
forms such as `https://host@1` and path forms such as `../outside@1` are
schema-invalid at step 3, never merely unresolved references. The
explicit line-terminator ban above still applies on top of the anchored
pattern, so a trailing CR, LF, U+2028, or U+2029 is also schema-invalid.
Every other typed ID pattern (`nodeId`, `materialId`, `lightId`,
`cameraId`) and the `assetRef` pattern (§3.1) use the same dot-free,
slash-free name classes for the same reason. The verification script in
§12 probes both `https://host@1` and `../outside@1` in `pinnedRef`
fields and requires `SCHEMA_INVALID` for each.

### 3.1 Asset references and the shot asset manifest

An `assetRef` is an immutable pointer to one asset revision: `asset:<id>@<rev>`
for project assets, `local:<id>@<rev>` for short-local assets (the explainer's
`local:gauge@1`), and the bare pinned fixture form `<id>@<rev>` used throughout
`fixtures/last-drop/` (`chute@2`, `basin@1`, `bead@3`, `flower@1`). All three
forms are the same kind of reference — a name and a positive integer revision —
and the schema pattern admits no other form. The exact `assetRef` syntax is
`^(asset:|local:)?[a-z0-9][a-z0-9_-]*@[1-9][0-9]*$`: the name class contains
no `.`, `/`, or second `:`, so there is no `latest`, no path (`/`, `\`),
no `..` traversal, no URI scheme (`http:`, `file:`), and no content hash
standing in for a revision. A renderer resolves a pinned ref against the shot's own
`assetManifest`, never against the filesystem by name.

`assetManifest` is therefore part of the shot data: a list of
`{ ref, revision }` entries naming exactly the pinned assets this shot may
use. `ref` and `revision` must agree (`"<id>@<revision>"`, §10 step 7), refs
must be unique (§10 step 6), and every node `assetRef` must resolve into the
manifest (§10 step 8). The manifest is what makes shot 2 self-contained: it
declares `chute@2`, `basin@1`, `bead@3` and nothing else, because shot 2's
subjects in `story-storyboard.json` are exactly those three assets. Shot 1
and Shot 3 additionally declare `flower@1`.

## 4. Scene nodes, transforms, and hierarchy

`nodes` is the scene graph in declaration order. A node carries a `nodeId`, a
full `transform`, and at least one of:

- `assetRef` — a placed pinned asset. When `geometry` is also present, the
  geometry is the declared primitive realisation of that asset at that node
  (the benchmark's `node:chute` slab is `chute@2` realised as a box slab; its
  two rail children are the asset's rails). When `geometry` is absent, the
  node is a pinned-asset **group**: it places and transforms the asset's
  primitive parts, which are declared as its children (`node:basin` is
  `basin@1`; floor and wall children carry the boxes).
- `geometry` — a placed primitive with no asset identity of its own (the
  bench slab, which `primitive-assets.json` defines as part of
  `set:workshop-chute@1`, not a separately versioned asset).

`materialRef` (optional) names a declared material by exact equality (§5).
`parentNodeId` (optional) names exactly one declared node (§10 step 10).

### 4.1 Transforms

`transform` is always the full triple — no component may be omitted for a
renderer default to hide behind:

| Field | Type | Rule |
| --- | --- | --- |
| `location` | vec3 | Meters in the parent frame; components in `[-1000, 1000]` |
| `rotationEulerDeg` | vec3 | Euler XYZ degrees (§1.2), each in `[-360, 360]` |
| `scale` | vec3 | Strictly positive components (`> 0`), each `<= 1000` |

A child transform is **local** to its parent. The world transform of a node
is the parent's world transform composed with the node's local
`T(location) * R(rotationEulerDeg) * S(scale)`, recursively to the shot root
(identity). Parents must resolve and the parent graph must be acyclic
(`UNKNOWN_PARENT_NODE` / `NODE_PARENT_CYCLE`, §10 step 10). Composite
benchmark assets use this directly: basin floor and walls are children of
`node:basin` at offsets from the basin origin (the outer-box centre at v1
`[0.62, 0, -0.62]`; the floor box is placed so its top surface is the fixture
interior floor `z = -0.69`, which is authoritative for the resting bead
pose), and the flower's stem, hub, and five petals are children of
`node:flower` / `node:flower-hub`, preserving `flower@1`'s stem position,
hub position, petal count, azimuths, and dimensions from
`primitive-assets.json`.

### 4.2 Geometry: the closed primitive set

`geometry.shape` is a closed enum and the complete v1 operation set for
creating geometry. Each shape is a fixed-shape object with only its declared
size parameters (all sizes strictly positive finite numbers):

| `shape` | Parameters | Meaning |
| --- | --- | --- |
| `box` | `size` vec3 `[sx, sy, sz]` | Axis-aligned box centred on the node origin |
| `sphere` | `radius` | Sphere centred on the node origin |
| `cylinder` | `radius`, `depth` | Cylinder along local `z`, centred on the node origin |
| `cone` | `radius`, `depth` | Cone along local `z`, base radius `radius` |
| `plane` | `size` vec2 `[sx, sy]` | Flat plane in local `x`/`y` |
| `torus` | `majorRadius`, `minorRadius` | Torus in local `x`/`y`; `minorRadius < majorRadius` semantically (§10 step 11) |

Any other shape — `metaball`, curve, text, lattice, imported mesh, or a
script-built mesh — is an **unsupported operation** in v1
(`UNSUPPORTED_OPERATION`, §10 step 3). There are no modifier, bevel,
subdivision, boolean, skin, or constraint fields at any node. Tessellation,
segment counts, and smoothing are renderer-chosen quality settings, not shot
data: they must never change the declared dimensions, transforms, or
keyframe values, so two conforming renderers produce the same scene graph
from the same document even if their tessellation differs.

## 5. Materials: declarative PBR parameters only

`materials` declares the shot's materials by `materialId`. A v1 material is
exactly:

| Field | Rule |
| --- | --- |
| `materialId` | `mat:<slug>`, unique in the shot |
| `type` | Closed enum; v1 admits only `principled-pbr` |
| `baseColorHex` | `#RRGGBB` |
| `roughness` | Number in `[0, 1]` |
| `metallic` | Number in `[0, 1]` |
| `emissiveHex` | Optional `#RRGGBB` |
| `emissiveStrength` | Optional number in `[0, 100]` |

These are the declarative parameters of `primitive-assets.json` carried over
unchanged: cobalt `#1E56D9` roughness 0.25 metallic 0.1 for the bead, matte
gray `#6E737B` for chute, basin, stem, and bench at their declared
roughness/metallic values, amber `#E89B2D` for the petals. There is no shader
node graph, OSL, Python material, texture path, or image field in v1, and
`additionalProperties: false` rejects every attempt to add one. A node
without `materialRef` takes the renderer's neutral default material; a node
whose `materialRef` resolves nowhere is `UNKNOWN_MATERIAL_REF` (§10 step 9),
never silently assigned a substitute.

## 6. Lights and camera

### 6.1 Lights

`lights` is a list of fixed-shape light objects from the closed enum
`point | sun | spot | area`. Common fields: `lightId`, `location` (vec3),
`colorHex`, `energy` (finite, `0..1000000`; renderer units), `castShadow`
(boolean). Type-specific fields, and only those:

| `type` | Extra required fields | Aim |
| --- | --- | --- |
| `point` | — | None; emits in all directions, carries no rotation |
| `sun` | `rotationEulerDeg`; optional `angleDeg` in `[0, 180]` | Direction from Euler rotation |
| `spot` | `rotationEulerDeg`, `spotSizeDeg` in `(0, 180]`; optional `spotBlend` in `[0, 1]` | Direction from Euler rotation |
| `area` | `rotationEulerDeg`, `size` positive vec2 | Direction from Euler rotation; emitting rectangle has `size` |

A light type outside the enum is an unsupported operation (§10 step 3), and a
point light carrying a rotation is schema-invalid because its branch declares
none. The benchmark shots carry the three `set:workshop-chute@1` anchors of
`project-directory.json` as point lights (`light:key` white 5600K energy 3.0
casting shadow, `light:fill` `#DCE6F5` 0.8, `light:rim` `#FFD9A0` 1.2),
converted to v1 coordinates by §1.3. Colour temperature is a directory/provenance
fact and is deliberately not a shot field: the shot carries the resolved hex
colour the renderer must use.

### 6.2 Camera

`camera` is the shot's one camera. v1 cameras are **locked-off within a
shot** (`movement` is the const `"locked-off"`): reframing happens only on
cut boundaries between shot documents (§2), so direction reversal inside a
shot is detectable rather than hidable, and the camera can never be a
keyframe channel target (§7). Fields:

| Field | Rule |
| --- | --- |
| `cameraId` | `camera:<slug>` |
| `rigRef` | Optional pinned rig reference, e.g. `camera:vertical-9x16@1` |
| `location` | vec3, meters |
| `target` **xor** `rotationEulerDeg` | Exactly one aim form is required; both or neither is schema-invalid. `target` aims the camera at that location; the rotation form gives the Euler aim directly (§1.2) |
| `lensMm` | Number in `(0, 500]` |
| `sensorWidthMm` | Number in `(0, 200]`; the horizontal sensor dimension |
| `clipStart`, `clipEnd` | Numbers with `0 < clipStart < clipEnd`; semantic rule `camera.clipEnd > camera.clipStart` is required — equal or reversed planes (`clipStart >= clipEnd`) are rejected as `INVALID_CAMERA_CLIPPING` (§10 step 11) |
| `movement` | Const `"locked-off"` |

Horizontal field of view is derived, never declared:
`hfov = 2 * atan(sensorWidthMm / (2 * lensMm))`, and vertical field of view
follows from the shot aspect (`resolution`, §2 of the schema: vertical 9:16,
benchmark default `1080x1920`, equality `widthPx * 16 == heightPx * 9` checked
semantically as `INVALID_RESOLUTION`). There is no `fov` field to disagree
with the lens. Benchmark cameras keep the storyboard positions converted by
§1.3 (Shot 1 wide at `[0, -3.4, 0.25]`, Shot 2 medium at `[-0.15, -3, 0.15]`,
Shot 3 medium-close at `[0.55, -2.6, -0.1]` aimed at the flower hub
`[0.95, 0, 0.06]`), all at 35 mm on a 36 mm sensor with clips `0.1`/`100`.
A `target` equal to `location` aims nowhere and is `INVALID_CAMERA` (§10
step 11). Clipping planes are ordered, not two independent bounds:
`clipEnd > clipStart` must hold, and `clipStart >= clipEnd` (reversed or
equal planes) is `INVALID_CAMERA_CLIPPING` (§10 step 11) — a camera whose
far plane does not lie beyond its near plane has no valid viewing volume,
so the document is rejected rather than repaired by swapping the planes.

## 7. Animation: keyframe channels over absolute frames

`animation.channels` is the complete animation of the shot. A channel binds
one property of one node to an ordered keyframe list:

```json
{
  "nodeId": "node:bead",
  "property": "location",
  "interpolation": "linear",
  "keyframes": [
    { "frame": 120, "value": [-0.82, 0, 0.62] },
    { "frame": 228, "value": [0.62, 0, -0.56] }
  ]
}
```

| Field | Rule |
| --- | --- |
| `nodeId` | Must resolve to a declared node (§10 step 12). At most one channel per `(nodeId, property)` pair (`DUPLICATE_CHANNEL`) |
| `property` | Closed enum: `location`, `rotationEulerDeg`, `scale`, `petalOpeningAngleDeg`, `segmentLit` |
| `interpolation` | Closed enum: `constant`, `linear`, `bezier` — except `segmentLit`, which MUST use `constant` only (see below) |
| `keyframes` | Non-empty; `frame` is an absolute integer frame in `[startFrame, endFrame)` (§2), strictly increasing within the channel (§10 steps 13–14) |

Property value shapes (§10 step 15, `INVALID_KEYFRAME_VALUE`): every
keyframe endpoint value `k["value"]` **and** every Bézier handle
(`handleIn`/`handleOut`) is validated against `in_domain(prop, ...)` for
**all** properties — `location`, `rotationEulerDeg`, `scale`,
`petalOpeningAngleDeg`, and `segmentLit` alike — and any out-of-domain
endpoint value or handle is rejected with `INVALID_KEYFRAME_VALUE`:

| Property | Value | Range / meaning (`in_domain(prop, ...)` domain) |
| --- | --- | --- |
| `location` | vec3 | Meters, local to the parent (§4.1); each component in `[-1000, 1000]` |
| `rotationEulerDeg` | vec3 | Euler XYZ degrees (§1.2); each component in `[-360, 360]` |
| `scale` | vec3 | Strictly positive components, each in `(0, 1000]` |
| `petalOpeningAngleDeg` | One finite number | Shared mechanical-flower angle for all petals under the channel node: `0` closed and drooping, `75` fully open bloom (the `flower@1` / `expected-poses.json` convention; values outside `[0, 75]` are rejected). Benchmark channels target `node:flower-hub`, the petal pivot |
| `segmentLit` | One finite number | Explainer gauge segment of `local:gauge@1`: exactly `0` (off, matte gray `#6E737B`) or `1` (lit amber `#E89B2D`); strictly binary `{0, 1}` with no intermediate emissive state, so its channel MUST use `interpolation: "constant"` only — `linear` and `bezier` are disallowed (schema `allOf`/`if`-`then` at §10 step 3, semantic backstop `INVALID_KEYFRAME_VALUE` at step 15) |

Evaluation is a pure function of `(channel, absolute frame)` — no drivers,
expressions, constraints, or dependency graphs exist in v1 to make it
otherwise:

- **Before the first keyframe and after the last**, the nearest keyframe
  value holds. A channel therefore never needs filler keyframes at the
  interval edges, though the benchmark includes them where the storyboard
  poses are explicit.
- **`constant`** holds each keyframe's value until the next keyframe's
  frame, where the next value takes effect.
- **`linear`** interpolates component-wise between successive keyframes.
- **`bezier`** interpolates with the cubic Bézier segment whose endpoints
  are the successive keyframe `value`s and whose control values are the
  earlier keyframe's `handleOut` and the later keyframe's `handleIn`
  (absolute values with the same shape as `value`). Every bezier keyframe
  except the last must carry `handleOut`, and every one except the first
  must carry `handleIn` (`BEZIER_HANDLE_MISSING`, §10 step 15); handles on
  constant or linear channels are `INVALID_KEYFRAME_VALUE`.
- **`segmentLit` is binary, so interpolation is `constant` only.** Linear
  interpolation between `0` and `1` would evaluate to fractional emissive
  states, and a bezier segment would evaluate to a continuum, but the
  gauge segment has exactly two states (off `0`, lit `1`) and no
  intermediate emissive state exists to evaluate to. A `segmentLit`
  channel with `interpolation: "linear"` or `"bezier"` is therefore
  rejected: `SCHEMA_INVALID` at the schema step (§10 step 3, channel
  `allOf`/`if`-`then`), with the same rule restated semantically as
  `INVALID_KEYFRAME_VALUE` at step 15 as a backstop.
- **Endpoint values and bezier handles must respect the property domain
  (convex-hull guarantee).** Both the keyframe endpoint values
  `k["value"]` and the Bézier handles `handleIn`/`handleOut` are validated
  against `in_domain(prop, ...)` for every property (`INVALID_KEYFRAME_VALUE`,
  §10 step 15): for a bounded scalar property — `petalOpeningAngleDeg`
  in `[0, 75]`, `segmentLit` in `{0, 1}`, and likewise the bounded
  components of the vec3 properties (`location` in `[-1000, 1000]`,
  `rotationEulerDeg` in `[-360, 360]`, `scale` in `(0, 1000]`) —
  `k["value"]`, `handleIn`, and `handleOut` must each lie within the
  property's allowed domain `[min, max]` (or `(0, 1000]` for `scale`),
  not merely the keyframe `value`s checked for shape alone. This is
  sufficient, by the convex hull property of cubic Bézier curves: for `t` in `[0, 1]` the
  evaluated point is a Bernstein-weighted combination
  `(1-t)^3 * P0 + 3(1-t)^2 t * C1 + 3(1-t) t^2 * C2 + t^3 * P3` whose
  weights are non-negative and sum to 1, so if both endpoints `P0`, `P3`
  and both handles `C1`, `C2` lie in `[min, max]`, every evaluated point
  lies in `[min, max]` for all `t` in `[0, 1]`. A handle outside the
  domain (`petalOpeningAngleDeg` value `0` with `handleOut: -1000`, for
  example) breaks that guarantee and can pull the evaluated curve
  outside `[0, 75]` between keyframes even when every keyframe value is
  in range, so it is rejected rather than clamped.

A channel on `location`/`rotationEulerDeg`/`scale` overrides the node's
static transform component for every frame it covers; scalar channels drive
their declared renderer property (petal fold, segment emissive state) and
never alter declared geometry. Transform channels may target any node,
including group nodes. The camera is not a node and cannot be channelled:
locked-off means locked-off (§6.2).

Benchmark channels (all values converted by §1.3, frames absolute):

- **Shot 1:** bead `location` constant at `[-0.82, 0, 0.62]` (frames 0, 119);
  `petalOpeningAngleDeg` constant `0` on `node:flower-hub` (frames 0, 119).
- **Shot 2:** bead `location` linear through the `expected-poses.json` path —
  120 `[-0.82, 0, 0.62]`, 144, 168, 192, 216, 222, 227, contact 228
  `[0.62, 0, -0.56]`, held to 239. Bead `x` strictly increases on
  `[120, 228)` and is constant outside it, preserving `motion-ltr@1`.
- **Shot 3:** bead `location` constant at the basin rest pose (240, 359);
  `petalOpeningAngleDeg` linear 240:`0`, 264:`19`, 288:`38`, 312:`56`,
  335:`74`, 336:`75`, 359:`75` — bloom reached at frame 336 and held
  unchanged over `[336, 360)`.

## 8. Security boundary: no arbitrary scripts, ever

Model output reaches the renderer only as a validated `slate.shot.v1`
document. The boundary is structural, not a filter applied to text:

1. **No code field exists.** Every fixed-shape object in the schema sets
   `additionalProperties: false`. There is nowhere in v1 to put Python,
   JavaScript, a Blender `bpy` call, a driver expression (`#frame`,
   `sin(frame)`), an `eval`/`exec` string, a shader/OSL program, a node-graph
   dump, a command line, a callback, a modifier or constraint stack, or an
   import directive. Any of those field names — `script`, `python`, `code`,
   `expression`, `expressions`, `driver`, `drivers`, `eval`, `exec`,
   `shader`, `osl`, `bpy`, `command`, `path`, `uri`, `url`, `file`, `import`,
   `modifier`, `modifiers`, `constraint`, `constraints`, `callback`,
   `handler` — anywhere in the document is classified
   `ARBITRARY_SCRIPT_FORBIDDEN` at the schema step (§10 step 3). This
   enumerated list is exactly the `FORBIDDEN_KEYS` set of the embedded
   verifier in §12 and exactly the list in `expected-outcomes.json`
   (§10 step 3): 24 names, singular and plural forms alike, and the
   three must stay 1-to-1 identical.
2. **Closed operations.** Geometry creation is the six-shape enum (§4.2);
   materials are `principled-pbr` parameters (§5); lights are the four-type
   enum (§6.1); animation is keyframe channels over five transform/scalar
   properties with three interpolation modes (§7). Anything else — a
   `metaball`, a mesh import, a Boolean modifier, a text object, a skin — is
   `UNSUPPORTED_OPERATION`, never executed, approximated, or silently
   dropped into a nearest equivalent.
3. **No locations to read from.** Reference patterns admit only typed IDs and
   closed-namespace `<namespace>:<name>@<positive-revision>` pinned refs (§3). File paths, path traversal
   (`..`, `/`, `\`), URI schemes, globs, and `latest` are unrepresentable:
   they fail the anchored patterns at the schema step. Asset bytes are
   resolved by the trusted store from pinned refs after validation, exactly
   as the `Renderer` port requires (ports §6: fixed argument list built in
   Rust, scene materialised through checked adapter code, "no script field,
   no command field, and no path field that model output can fill").
4. **Numbers and enums only where behaviour is decided.** Interpolation,
   aiming, material response, and light shape are enum/number fields compared
   exactly; strings in value positions (a keyframe `value` of `"frame+1"`, a
   colour named `"reddish"`) fail their type, pattern, or shape checks.
   Evaluation (§7) is a pure function of frame and channel; there is no
   expression language to evaluate, so frame 228 means the same pose in
   validation, in Blender, and in the render checker.
5. **Nothing is repaired into validity.** Unknown fields are not stripped to
   salvage a loadable scene; out-of-range keyframes are not clamped;
   non-monotonic keyframes are not sorted; unknown assets are not
   substituted. Each rejection stops the pipeline at its ordered stage with
   one stable code (§10), so the smallest invalid part can be repaired by the
   producing stage and nothing invalid is published — the same rule the
   handoff contract applies upstream.

## 9. Versioning and upgrade policy

- **Explicit version.** Every shot document carries `schema: "slate.shot.v1"`
  and integer `schemaVersion: 1`. The `$id` of the schema is `slate.shot/v1`.
- **Dispatch before validation.** Readers read `schemaVersion` first and
  select the schema for that version. An unsupported version — `99`, a
  string, a missing field — is rejected with `UNSUPPORTED_SCHEMA_VERSION`
  **before** the v1 schema runs (§10 step 2). The schema's own
  `"const": 1` is a backstop, never the dispatch mechanism.
- **Strict rejection, never silent coercion.** Within v1, wrong types, string
  numbers, unknown fields, unpinned references where a pinned reference is
  required, line terminators in IDs, and non-finite numbers are invalid. No
  reader may default, coerce, trim, clamp, sort, or guess its way from an
  invalid shot to a valid one.
- **Additive migrations only, via documented migrators.** Schema change means
  a new `schemaVersion` plus a documented, tested migrator (`v1 -> v2`, then
  chained). A v1 reader rejects v2 documents at dispatch; a v2 reader reads
  v1 documents only through the migrator chain. There is no implicit forward
  or backward compatibility. This mirrors the production-handoff upgrade
  policy (production-data-contracts.md §7), so a handoff pinning
  `slate.shot.v1` never silently starts meaning something else.

## 10. Validation pipeline and structured error codes

Validation is a fixed, ordered pipeline, identical in structure to the
production-handoff pipeline. Earlier stages run first; the first failure
stops the pipeline with that stage's structured error code, so every invalid
shot produces exactly one declared code.

| Step | Stage | Error code | Rule |
| --- | --- | --- | --- |
| 1 | `json-parse` | `INVALID_JSON` | The file parses as JSON. Non-standard constants (`NaN`, `Infinity`, `-Infinity`) are rejected, never accepted as numbers |
| 2 | `version-dispatch` | `UNSUPPORTED_SCHEMA_VERSION` | `schemaVersion` is the integer 1, checked before any v1 schema work |
| 3 | `schema` | `SCHEMA_INVALID` / `ARBITRARY_SCRIPT_FORBIDDEN` / `UNSUPPORTED_OPERATION` | Validates against `shot.v1.schema.json` (§§3–7), including the channel `allOf`/`if`-`then` that a `segmentLit` channel MUST use `interpolation: "constant"` only (`linear`/`bezier` fail here as `SCHEMA_INVALID`; §7). Classification is 1-to-1 with the schema errors: a forbidden script/expression/driver/path field name anywhere → `ARBITRARY_SCRIPT_FORBIDDEN` (precedence first); else a geometry shape or light type outside the closed enums → `UNSUPPORTED_OPERATION`; else `SCHEMA_INVALID` |
| 4 | `semantic-finite-values` | `NON_FINITE_VALUE` | Every numeric value is finite (backstop for programmatically constructed values; parsed-JSON overflow is already rejected at steps 1/3) |
| 5 | `semantic-frame-interval` | `INVALID_FRAME_INTERVAL` / `DURATION_OUT_OF_RANGE` | `endFrame > startFrame`, and `1 <= endFrame - startFrame <= fps * 300` (300 s ceiling inclusive; at 24 fps 7200 passes, 7201 fails) |
| 6 | `semantic-duplicate-ids` | `DUPLICATE_NODE_ID` / `DUPLICATE_MATERIAL_ID` / `DUPLICATE_LIGHT_ID` / `DUPLICATE_ASSET_REF` / `DUPLICATE_CHANNEL` | `nodeId`s unique in the shot, `materialId`s unique in `materials`, `lightId`s unique in `lights`, manifest refs unique, at most one channel per `(nodeId, property)`; checked in that sub-order |
| 7 | `semantic-asset-manifest` | `ASSET_REVISION_MISMATCH` | Every manifest entry agrees with itself: `ref` equals `<id>@<revision>` for its own `revision` field |
| 8 | `semantic-unknown-asset-ref` | `UNKNOWN_ASSET_REF` | Every node `assetRef` resolves by exact string equality into `assetManifest` |
| 9 | `semantic-unknown-material-ref` | `UNKNOWN_MATERIAL_REF` | Every node `materialRef` resolves by exact string equality into `materials` |
| 10 | `semantic-hierarchy` | `UNKNOWN_PARENT_NODE` / `NODE_PARENT_CYCLE` | Every `parentNodeId` names a declared node other than the node itself; parent chains are acyclic |
| 11 | `semantic-camera-resolution-geometry` | `INVALID_RESOLUTION` / `INVALID_CAMERA_CLIPPING` / `INVALID_CAMERA` / `INVALID_GEOMETRY` | `widthPx * 16 == heightPx * 9` (vertical 9:16; default 1080×1920); `camera.clipEnd > camera.clipStart` required — equal or reversed planes (`clipStart >= clipEnd`) are `INVALID_CAMERA_CLIPPING`; `target != location` when aimed by target (`INVALID_CAMERA`); torus `minorRadius < majorRadius` |
| 12 | `semantic-channel-node-ref` | `UNKNOWN_NODE_REF` | Every channel `nodeId` resolves to a declared node |
| 13 | `semantic-keyframe-range` | `KEYFRAME_OUT_OF_RANGE` | Every keyframe satisfies `startFrame <= frame < endFrame` (absolute frames) |
| 14 | `semantic-keyframe-monotonic` | `NON_MONOTONIC_KEYFRAME` | Keyframe frames strictly increase within each channel |
| 15 | `semantic-keyframe-value` | `INVALID_KEYFRAME_VALUE` / `BEZIER_HANDLE_MISSING` | Value shape matches the property (vec3 vs scalar); every keyframe endpoint value `k["value"]` **and** every bezier `handleIn`/`handleOut` is validated against `in_domain(prop, ...)` for **all** properties (`location` components in `[-1000, 1000]`; `rotationEulerDeg` components in `[-360, 360]`; `scale` components in `(0, 1000]`; `petalOpeningAngleDeg` in `[0, 75]`; `segmentLit` exactly 0 or 1), rejecting any out-of-domain endpoint value or handle as `INVALID_KEYFRAME_VALUE`; `segmentLit` channels MUST use `interpolation: "constant"` only (`linear`/`bezier` are `INVALID_KEYFRAME_VALUE` here as the semantic backstop for the step-3 schema rule; §7); bezier handle completeness per §7, no handles on constant/linear channels, and bezier `handleIn`/`handleOut` must lie within the bounded property domain (`INVALID_KEYFRAME_VALUE`; convex-hull guarantee, §7) |

Steps 4–15 are semantic because JSON Schema cannot express them: cross-field
comparisons (interval length against `fps`, manifest self-agreement,
resolution aspect, clip ordering, torus radii), bundle-style uniqueness,
exact-equality resolution against shot-local declarations, acyclicity, and
per-channel frame ordering and value shapes. Each semantic step runs only if
every earlier step passed, which is why the invalid fixtures each surface
their own specific code: `invalid-unknown-asset.json` is schema-valid and
fails only at step 8; `invalid-out-of-range-keyframe.json` is schema-valid,
monotonic, and fails only at step 13; the two schema-step fixtures fail at
step 3 with their classified codes and never reach semantics.
`expected-outcomes.json` pins the exact stage and code for every fixture,
including the full validation-order table.

Two classification statements deserve precision. First, the step-3
classification matches the schema 1-to-1: **any** schema failure in a
document containing a forbidden field name (§8 list) is
`ARBITRARY_SCRIPT_FORBIDDEN`, never the generic `SCHEMA_INVALID` — the
security-relevant case must not be diluted into a shape error. Second,
`UNSUPPORTED_OPERATION` likewise covers exactly the closed-enum failures:
an unknown geometry `shape` or light `type` is an operation v1 does not
have, reported as such instead of a generic oneOf mismatch. Script
classification precedes unsupported-operation classification when both
markers are present, because rejecting executable content outranks
classifying an unknown primitive.

## 11. The three benchmark shots in v1 data

All three shots of `fixtures/last-drop/story-storyboard.json` are represented
as valid v1 documents (24 fps, 1080×1920, `proj:last-drop-world@1`,
`set:workshop-chute@1`, `camera:vertical-9x16@1`, hard cuts at 120 and 240
as interval boundaries, Chunk 0 untimed and therefore absent from shot data):

| Shot | Interval | Subjects (storyboard `subjectRefs`) | Decisive data |
| --- | --- | --- | --- |
| 1 `shot:1` | `[0, 120)` | `bead@3`, `chute@2`, `basin@1`, `flower@1` | Bead constant `[-0.82, 0, 0.62]`; petals constant 0°; wide camera `[0, -3.4, 0.25]` |
| 2 `shot:2` | `[120, 240)` | `bead@3`, `chute@2`, `basin@1` | Bead linear path from `expected-poses.json`; contact + rest at frame 228 `[0.62, 0, -0.56]`; medium camera `[-0.15, -3, 0.15]` |
| 3 `shot:3` | `[240, 360)` | `flower@1`, `bead@3`, `basin@1` | Petals linear 0°→75° reaching 75° at 336, held `[336, 360)`; bead resting constant; medium-close camera `[0.55, -2.6, -0.1]` → hub |

Node sets follow each storyboard shot's `subjectRefs` exactly (shot 2 omits
the flower; shot 3 omits the chute), plus the unversioned bench slab that is
part of the set in both. Geometry, materials, and initial transforms come
from `primitive-assets.json` converted by §1.3: chute slab 1.6 long tilted
18°, basin outer 0.72×0.56×0.42 with interior floor at `z = -0.69`, bead
sphere radius 0.13 cobalt, flower stem cylinder, hub sphere, and five petal
boxes at azimuths 90/162/234/306/18 sharing the one opening-angle channel.
Keyframe values and frames are those of `expected-poses.json` converted by
§1.3, so the render checker can sample the same poses (0/119 waiting,
228 contact, 336/359 identical hold) against either representation.

The companion explainer needs no format change: its shot 3 replaces the
flower nodes with `local:gauge@1` nodes (box housing, stand, one segment
box, all declared in the explainer shot's own manifest as the short-local
ref) and drives the segment with a `segmentLit` constant step channel
(0 before frame 240, 1 from 240, held through `[336, 360)`), per
`expected-poses.json` gauge keyframes. The three valid fixtures shipped here
are the story cut's three shots, which is the acceptance set for SLA-51.

## 12. Verification

Every JSON file must parse, and every fixture must produce exactly the
outcome pinned in `expected-outcomes.json`:

```bash
python3 -m json.tool docs/architecture/examples/shot-format/shot.v1.schema.json > /dev/null
for f in docs/architecture/examples/shot-format/*.json; do python3 -m json.tool "$f" > /dev/null || exit 1; done
uv run --with jsonschema python3 verify_shots.py   # script below, run from the repository root
```

The script below is the executable form of the §10 pipeline: it validates the
schema itself, runs every fixture through steps 1–15, checks each result
against `expected-outcomes.json`, and then runs negative probes that mutate
the valid shot 2 in memory — trailing newline in a `nodeId`
(`SCHEMA_INVALID`), duplicate node IDs (`DUPLICATE_NODE_ID`), non-monotonic
keyframes (`NON_MONOTONIC_KEYFRAME`), unsupported `schemaVersion: 99`
(`UNSUPPORTED_SCHEMA_VERSION`), unknown material ref, out-of-range keyframe
before the interval, duplicate channel, invalid frame interval, overlong
duration, unknown parent node, equal and reversed camera clipping planes
(`clipStart >= clipEnd`, `INVALID_CAMERA_CLIPPING`), `segmentLit` with
`linear` and with `bezier` interpolation (`SCHEMA_INVALID` at step 3; the
step-15 semantic backstop is `INVALID_KEYFRAME_VALUE`), a
`petalOpeningAngleDeg` bezier channel whose `handleOut`/`handleIn` of
`-1000` lie outside `[0, 75]` (`INVALID_KEYFRAME_VALUE`), an out-of-domain
`scale` keyframe endpoint value `[0, 1, 1]` and `[-1, 1, 1]`
(`INVALID_KEYFRAME_VALUE`), and an out-of-domain `rotationEulerDeg`
keyframe endpoint value `[0, 1000, 0]` (`INVALID_KEYFRAME_VALUE`) — both
endpoint values and bezier handles are validated against
`in_domain(prop, ...)` at step 15 — plus a `pinnedRef` URI form
(`projectRef: "https://host@1"`, `SCHEMA_INVALID`), a `pinnedRef` path
traversal form (`shortRef: "../outside@1"`, `SCHEMA_INVALID`), an
`assetRef` traversal form (`SCHEMA_INVALID`), and an injected `handler`
key on a node (`ARBITRARY_SCRIPT_FORBIDDEN`, the same classification the
§8 list and `expected-outcomes.json` step 3 both pin for that name). It
exits non-zero on any mismatch. Save
it as `verify_shots.py` in the repository root (scratch only; do not commit
it) and run it as above.

```python
"""Executable verification of the SLA-51 shot-format pipeline.

Implements docs/architecture/shot-format.md section 10 exactly:
1 json-parse, 2 version-dispatch, 3 schema (with UNSUPPORTED_OPERATION /
ARBITRARY_SCRIPT_FORBIDDEN classification and the segmentLit constant-only
allOf if-then), 4 finite, 5 frame-interval, 6 duplicates, 7 asset-manifest,
8 unknown asset, 9 unknown material, 10 hierarchy, 11 camera/resolution/
geometry (including clipEnd > clipStart as INVALID_CAMERA_CLIPPING),
12 channel node, 13 keyframe range, 14 monotonic, 15 keyframe value/bezier
(including segmentLit constant-only and in_domain(prop, ...) bounds on
both keyframe endpoint values and bezier handles for all properties).
"""
import copy, json, math, pathlib, sys

try:
    import jsonschema
except ImportError:
    jsonschema = None

DIR = pathlib.Path("docs/architecture/examples/shot-format")
SCHEMA = json.loads((DIR / "shot.v1.schema.json").read_text())

FORBIDDEN_KEYS = {"script", "python", "code", "expression", "expressions", "driver",
                  "drivers", "eval", "exec", "shader", "osl", "bpy", "command",
                  "path", "uri", "url", "file", "import", "modifier", "modifiers",
                  "constraint", "constraints", "callback", "handler"}
GEOM_SHAPES = {"box", "cylinder", "sphere", "cone", "plane", "torus"}
LIGHT_TYPES = {"point", "sun", "spot", "area"}
VEC_PROPS = {"location", "rotationEulerDeg", "scale"}
SCALAR_PROPS = {"petalOpeningAngleDeg", "segmentLit"}

def iter_keys(obj):
    if isinstance(obj, dict):
        for k, v in obj.items():
            yield k
            yield from iter_keys(v)
    elif isinstance(obj, list):
        for v in obj:
            yield from iter_keys(v)

def iter_numbers(obj):
    if isinstance(obj, bool):
        return
    if isinstance(obj, (int, float)):
        yield obj
    elif isinstance(obj, dict):
        for v in obj.values():
            yield from iter_numbers(v)
    elif isinstance(obj, list):
        for v in obj:
            yield from iter_numbers(v)

def has_bad_shape(doc):
    nodes = doc.get("nodes", []) if isinstance(doc, dict) else []
    for n in nodes if isinstance(nodes, list) else []:
        if isinstance(n, dict):
            g = n.get("geometry")
            if isinstance(g, dict) and isinstance(g.get("shape"), str) and g["shape"] not in GEOM_SHAPES:
                return True
    lights = doc.get("lights", []) if isinstance(doc, dict) else []
    for lt in lights if isinstance(lights, list) else []:
        if isinstance(lt, dict) and isinstance(lt.get("type"), str) and lt["type"] not in LIGHT_TYPES:
            return True
    return False

def reject_constant(x):
    raise ValueError(f"non-standard JSON constant {x}")

def validate(raw_text):
    # 1 json-parse
    try:
        doc = json.loads(raw_text, parse_constant=reject_constant)
    except Exception as e:
        return ("fail", "json-parse", "INVALID_JSON", str(e))
    # 2 version-dispatch
    sv = doc.get("schemaVersion") if isinstance(doc, dict) else None
    if sv != 1 or isinstance(sv, bool) or not isinstance(sv, int):
        return ("fail", "version-dispatch", "UNSUPPORTED_SCHEMA_VERSION", f"schemaVersion={sv!r}")
    # 3 schema (+ classification)
    if jsonschema is None:
        return ("fail", "schema", "SCHEMA_INVALID", "jsonschema not installed")
    validator = jsonschema.Draft202012Validator(SCHEMA)
    errors = sorted(validator.iter_errors(doc), key=lambda e: list(e.absolute_path))
    if errors:
        if FORBIDDEN_KEYS & set(iter_keys(doc)):
            return ("fail", "schema", "ARBITRARY_SCRIPT_FORBIDDEN", "; ".join(e.message for e in errors[:3]))
        if has_bad_shape(doc):
            return ("fail", "schema", "UNSUPPORTED_OPERATION", "; ".join(e.message for e in errors[:3]))
        return ("fail", "schema", "SCHEMA_INVALID", "; ".join(e.message for e in errors[:3]))
    # 4 finite
    for n in iter_numbers(doc):
        if isinstance(n, float) and not math.isfinite(n):
            return ("fail", "semantic-finite-values", "NON_FINITE_VALUE", "non-finite number")
    # 5 frame interval / duration
    fi = doc["frameInterval"]; fps = doc["fps"]
    if fi["endFrame"] <= fi["startFrame"]:
        return ("fail", "semantic-frame-interval", "INVALID_FRAME_INTERVAL",
                f"endFrame {fi['endFrame']} <= startFrame {fi['startFrame']}")
    if fi["endFrame"] - fi["startFrame"] > fps * 300:
        return ("fail", "semantic-frame-interval", "DURATION_OUT_OF_RANGE",
                f"{fi['endFrame']-fi['startFrame']} > fps*300={fps*300}")
    # 6 duplicates
    def dup(vals, code, stage):
        seen = set()
        for v in vals:
            if v in seen:
                return ("fail", stage, code, f"duplicate {v}")
            seen.add(v)
        return None
    r = (dup([n["nodeId"] for n in doc["nodes"]], "DUPLICATE_NODE_ID", "semantic-duplicate-ids")
         or dup([m["materialId"] for m in doc["materials"]], "DUPLICATE_MATERIAL_ID", "semantic-duplicate-ids")
         or dup([lt["lightId"] for lt in doc["lights"]], "DUPLICATE_LIGHT_ID", "semantic-duplicate-ids")
         or dup([a["ref"] for a in doc["assetManifest"]], "DUPLICATE_ASSET_REF", "semantic-duplicate-ids")
         or dup([(c["nodeId"], c["property"]) for c in doc["animation"]["channels"]], "DUPLICATE_CHANNEL", "semantic-duplicate-ids"))
    if r: return r
    # 7 asset manifest revision agreement
    for a in doc["assetManifest"]:
        if a["ref"].rsplit("@", 1)[1] != str(a["revision"]):
            return ("fail", "semantic-asset-manifest", "ASSET_REVISION_MISMATCH", a["ref"])
    known_assets = {a["ref"] for a in doc["assetManifest"]}
    # 8 unknown asset
    for n in doc["nodes"]:
        if "assetRef" in n and n["assetRef"] not in known_assets:
            return ("fail", "semantic-unknown-asset-ref", "UNKNOWN_ASSET_REF", f"{n['nodeId']} -> {n['assetRef']}")
    # 9 unknown material
    known_mats = {m["materialId"] for m in doc["materials"]}
    for n in doc["nodes"]:
        if "materialRef" in n and n["materialRef"] not in known_mats:
            return ("fail", "semantic-unknown-material-ref", "UNKNOWN_MATERIAL_REF", f"{n['nodeId']} -> {n['materialRef']}")
    # 10 hierarchy
    node_ids = [n["nodeId"] for n in doc["nodes"]]
    idset = set(node_ids)
    parent = {}
    for n in doc["nodes"]:
        p = n.get("parentNodeId")
        if p is not None:
            if p not in idset or p == n["nodeId"]:
                return ("fail", "semantic-hierarchy", "UNKNOWN_PARENT_NODE", f"{n['nodeId']} -> {p}")
            parent[n["nodeId"]] = p
    for start in parent:
        seen = set(); cur = start
        while cur in parent:
            if cur in seen:
                return ("fail", "semantic-hierarchy", "NODE_PARENT_CYCLE", start)
            seen.add(cur); cur = parent[cur]
    # 11 camera / resolution / geometry
    res = doc["resolution"]
    if res["widthPx"] * 16 != res["heightPx"] * 9:
        return ("fail", "semantic-camera-resolution-geometry", "INVALID_RESOLUTION", f"{res['widthPx']}x{res['heightPx']}")
    cam = doc["camera"]
    if cam["clipEnd"] <= cam["clipStart"]:
        return ("fail", "semantic-camera-resolution-geometry", "INVALID_CAMERA_CLIPPING", "clipEnd <= clipStart (clipStart >= clipEnd)")
    if "target" in cam and list(cam["target"]) == list(cam["location"]):
        return ("fail", "semantic-camera-resolution-geometry", "INVALID_CAMERA", "target equals location")
    for n in doc["nodes"]:
        g = n.get("geometry", {})
        if g.get("shape") == "torus" and g["minorRadius"] >= g["majorRadius"]:
            return ("fail", "semantic-camera-resolution-geometry", "INVALID_GEOMETRY", n["nodeId"])
    # 12 channel node refs
    for c in doc["animation"]["channels"]:
        if c["nodeId"] not in idset:
            return ("fail", "semantic-channel-node-ref", "UNKNOWN_NODE_REF", c["nodeId"])
    # 13 keyframe range
    lo, hi = fi["startFrame"], fi["endFrame"]
    for c in doc["animation"]["channels"]:
        for k in c["keyframes"]:
            if not (lo <= k["frame"] < hi):
                return ("fail", "semantic-keyframe-range", "KEYFRAME_OUT_OF_RANGE",
                        f"{c['nodeId']}.{c['property']} frame {k['frame']} outside [{lo}, {hi})")
    # 14 monotonic
    for c in doc["animation"]["channels"]:
        frames = [k["frame"] for k in c["keyframes"]]
        if any(b <= a for a, b in zip(frames, frames[1:])):
            return ("fail", "semantic-keyframe-monotonic", "NON_MONOTONIC_KEYFRAME", f"{c['nodeId']}.{c['property']} {frames}")
    # 15 keyframe values / bezier handles
    def shape_ok(prop, v):
        if prop in VEC_PROPS:
            return isinstance(v, list) and len(v) == 3 and all(isinstance(x, (int, float)) and not isinstance(x, bool) for x in v)
        return isinstance(v, (int, float)) and not isinstance(v, bool)
    # Bounded domains: every keyframe endpoint value k["value"] AND every
    # bezier handle must lie inside in_domain(prop, ...), for ALL properties.
    # Convex hull (Bernstein weights >= 0, sum 1 for t in [0, 1]) then
    # guarantees the whole evaluated curve stays inside [lo, hi].
    SCALAR_BOUNDS = {"petalOpeningAngleDeg": (0, 75), "segmentLit": (0, 1)}
    VEC_BOUNDS = {"location": (-1000, 1000), "rotationEulerDeg": (-360, 360), "scale": (0, 1000)}
    def in_domain(prop, v):
        if prop == "scale":
            return all(0 < x <= 1000 for x in v)
        if prop in VEC_BOUNDS:
            lo, hi = VEC_BOUNDS[prop]
            return all(lo <= x <= hi for x in v)
        lo, hi = SCALAR_BOUNDS[prop]
        return lo <= v <= hi
    for c in doc["animation"]["channels"]:
        prop = c["property"]
        # segmentLit is strictly binary {0, 1}: constant only, no linear/bezier
        # (schema step 3 already rejects this; this is the semantic backstop).
        if prop == "segmentLit" and c["interpolation"] != "constant":
            return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE",
                    f"segmentLit interpolation {c['interpolation']!r} != 'constant'")
        for i, k in enumerate(c["keyframes"]):
            if not shape_ok(prop, k["value"]):
                return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE", f"{c['nodeId']}.{prop} bad value shape at frame {k['frame']}")
            if not in_domain(prop, k["value"]):
                return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE", f"{c['nodeId']}.{prop} value={k['value']} outside property domain at frame {k['frame']}")
            if prop == "segmentLit" and k["value"] not in (0, 1):
                return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE", f"segmentLit {k['value']} not 0 or 1")
            if prop == "petalOpeningAngleDeg" and not (0 <= k["value"] <= 75):
                return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE", f"petalOpeningAngleDeg {k['value']} outside [0, 75]")
            for h in ("handleIn", "handleOut"):
                if h in k and not shape_ok(prop, k[h]):
                    return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE", f"{c['nodeId']}.{prop} bad {h} shape at frame {k['frame']}")
                if h in k and not in_domain(prop, k[h]):
                    return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE", f"{c['nodeId']}.{prop} {h}={k[h]} outside property domain at frame {k['frame']}")
            if c["interpolation"] == "bezier":
                if i > 0 and "handleIn" not in k:
                    return ("fail", "semantic-keyframe-value", "BEZIER_HANDLE_MISSING", f"frame {k['frame']} lacks handleIn")
                if i < len(c["keyframes"]) - 1 and "handleOut" not in k:
                    return ("fail", "semantic-keyframe-value", "BEZIER_HANDLE_MISSING", f"frame {k['frame']} lacks handleOut")
            elif "handleIn" in k or "handleOut" in k:
                return ("fail", "semantic-keyframe-value", "INVALID_KEYFRAME_VALUE", f"handle on {c['interpolation']} channel at frame {k['frame']}")
    return ("pass", None, None, "")

def main():
    # validate schema itself
    jsonschema.Draft202012Validator.check_schema(SCHEMA)
    outcomes = json.loads((DIR / "expected-outcomes.json").read_text()) if (DIR / "expected-outcomes.json").exists() else None
    expected = {}
    if outcomes:
        for case in outcomes["cases"]:
            expected[case["fixture"]] = (case["expected"], case["stage"], case["errorCode"])
    failures = 0
    for path in sorted(DIR.glob("*.json")):
        if path.name in ("shot.v1.schema.json", "expected-outcomes.json"):
            continue
        result = validate(path.read_text())
        exp = expected.get(path.name)
        line = f"{path.name}: {result}"
        if exp:
            want = ("pass" if exp[0] == "pass" else "fail", exp[1], exp[2])
            ok = result[:3] == want
            line += f"  expected={want}  {'OK' if ok else 'MISMATCH'}"
            if not ok: failures += 1
        print(line)

    # negative probes on valid shot 2 (in-memory mutations)
    base = json.loads((DIR / "valid-shot-02-descent-contact.json").read_text())
    probes = []
    def probe(name, mutate, want_code):
        doc = copy.deepcopy(base); mutate(doc)
        r = validate(json.dumps(doc))
        ok = r[2] == want_code
        probes.append(ok)
        print(f"probe {name}: code={r[2]} stage={r[1]} want={want_code}  {'OK' if ok else 'MISMATCH'}")

    probe("trailing-newline-nodeId", lambda d: d["nodes"][3].update(nodeId="node:bead\n"), "SCHEMA_INVALID")
    probe("duplicate-node-id", lambda d: d["nodes"].append(copy.deepcopy(d["nodes"][3])), "DUPLICATE_NODE_ID")
    probe("non-monotonic-keyframes", lambda d: d["animation"]["channels"][0]["keyframes"].reverse(), "NON_MONOTONIC_KEYFRAME")
    probe("unsupported-version-99", lambda d: d.update(schemaVersion=99), "UNSUPPORTED_SCHEMA_VERSION")
    probe("unknown-material-ref", lambda d: d["nodes"][3].update(materialRef="mat:missing"), "UNKNOWN_MATERIAL_REF")
    probe("keyframe-before-interval", lambda d: d["animation"]["channels"][0]["keyframes"].insert(0, {"frame": 119, "value": [-0.82, 0, 0.62]}), "KEYFRAME_OUT_OF_RANGE")
    probe("duplicate-channel", lambda d: d["animation"]["channels"].append(copy.deepcopy(d["animation"]["channels"][0])), "DUPLICATE_CHANNEL")
    probe("invalid-frame-interval", lambda d: d["frameInterval"].update(endFrame=120), "INVALID_FRAME_INTERVAL")
    probe("overlong-duration", lambda d: d["frameInterval"].update(endFrame=120 + 24 * 300 + 1), "DURATION_OUT_OF_RANGE")
    probe("unknown-parent", lambda d: d["nodes"][1].update(parentNodeId="node:ghost"), "UNKNOWN_PARENT_NODE")
    # Camera clipping planes must satisfy clipEnd > clipStart (step 11).
    probe("clip-end-equal-clip-start", lambda d: d["camera"].update(clipEnd=d["camera"]["clipStart"]), "INVALID_CAMERA_CLIPPING")
    probe("clip-end-before-clip-start", lambda d: d["camera"].update(clipStart=100, clipEnd=0.1), "INVALID_CAMERA_CLIPPING")
    # segmentLit is strictly binary {0, 1}: constant only (schema step 3 rejects
    # linear/bezier; step 15 restates it as INVALID_KEYFRAME_VALUE backstop).
    def add_segment_lit(mode):
        def mutate(d):
            if mode == "bezier":
                kfs = [{"frame": 120, "value": 0, "handleOut": 0}, {"frame": 121, "value": 1, "handleIn": 1}]
            else:
                kfs = [{"frame": 120, "value": 0}, {"frame": 121, "value": 1}]
            d["animation"]["channels"].append({"nodeId": "node:bead", "property": "segmentLit", "interpolation": mode, "keyframes": kfs})
        return mutate
    probe("segmentlit-linear-rejected", add_segment_lit("linear"), "SCHEMA_INVALID")
    probe("segmentlit-bezier-rejected", add_segment_lit("bezier"), "SCHEMA_INVALID")

    # Bezier handles must lie in the bounded property domain (convex hull, step 15):
    # petalOpeningAngleDeg values 0 with handleOut/handleIn -1000 are outside [0, 75].
    base3 = json.loads((DIR / "valid-shot-03-payoff-hold.json").read_text())
    def probe3(name, mutate, want_code):
        doc = copy.deepcopy(base3); mutate(doc)
        r = validate(json.dumps(doc))
        ok = r[2] == want_code
        probes.append(ok)
        print(f"probe {name}: code={r[2]} stage={r[1]} want={want_code}  {'OK' if ok else 'MISMATCH'}")
    def petal_bad_handles(d):
        for c in d["animation"]["channels"]:
            if c["property"] == "petalOpeningAngleDeg":
                c["interpolation"] = "bezier"
                c["keyframes"] = [{"frame": 240, "value": 0, "handleOut": -1000}, {"frame": 359, "value": 0, "handleIn": -1000}]
    probe3("petal-bezier-handle-out-of-domain", petal_bad_handles, "INVALID_KEYFRAME_VALUE")

    # Every keyframe endpoint value must lie in in_domain(prop, ...) too, for
    # ALL properties (not only segmentLit/petalOpeningAngleDeg handles).
    def add_vec_channel(prop, value):
        def mutate(d):
            d["animation"]["channels"].append({"nodeId": "node:bead", "property": prop, "interpolation": "constant", "keyframes": [{"frame": 120, "value": value}, {"frame": 239, "value": value}]})
        return mutate
    probe("scale-keyframe-zero-rejected", add_vec_channel("scale", [0, 1, 1]), "INVALID_KEYFRAME_VALUE")
    probe("scale-keyframe-negative-rejected", add_vec_channel("scale", [-1, 1, 1]), "INVALID_KEYFRAME_VALUE")
    probe("rotation-keyframe-out-of-domain-rejected", add_vec_channel("rotationEulerDeg", [0, 1000, 0]), "INVALID_KEYFRAME_VALUE")

    # pinnedRef is a closed namespace: exactly one ':' from the closed
    # namespace list, a dot-free/slash-free name, then @<positive rev>.
    # URI and path-traversal forms are schema-invalid, never unresolved.
    probe("pinnedref-uri-rejected", lambda d: d.update(projectRef="https://host@1"), "SCHEMA_INVALID")
    probe("pinnedref-traversal-rejected", lambda d: d.update(shortRef="../outside@1"), "SCHEMA_INVALID")
    probe("assetref-traversal-rejected", lambda d: d["nodes"][3].update(assetRef="../outside@1"), "SCHEMA_INVALID")

    # "handler" is in FORBIDDEN_KEYS (the set §8 and expected-outcomes.json
    # step 3 enumerate identically): injecting it on a node must classify
    # as ARBITRARY_SCRIPT_FORBIDDEN, not generic SCHEMA_INVALID.
    probe("handler-key-forbidden", lambda d: d["nodes"][3].update(handler="on_frame()"), "ARBITRARY_SCRIPT_FORBIDDEN")

    print(f"failures={failures} probes_failed={probes.count(False)}")
    sys.exit(1 if failures or not all(probes) else 0)

if __name__ == "__main__":
    main()
```
