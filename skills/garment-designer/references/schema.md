# Exact `slate-garment-v1` JSON Schema Reference

## Top-Level Structure
```json
{
  "format": "slate-garment-v1",
  "id": "unique_slug_id",
  "title": "Human-Readable Garment Title",
  "slot": "top" | "bottom" | "dress" | "outer",
  "subcultureEra": "e.g. Y2K Street-Utility / 2000s Athleisure",
  "undergarment": "briefs" | "boyshorts" | "none",
  "undergarmentColor": "#242129" | "skin",
  "companionRise": "low" | "mid" | "high",
  "companionTopVBottom": 0.40,
  "showcaseBodies": ["petite_slim", "curvy_hourglass", "plus_soft"],
  "showcaseBackYaw": 150,
  "zones": { "<zoneName>": { "label": "...", "fabric": "<fabricId>", "color": "#RRGGBB" } },
  "anchors": { "<anchorName>": { "zone": "<zoneName>", "type": "...", "label": "...", "sideFilter": "outer_leg", "uvBox": [u0,v0,u1,v1], "vRange": [v0,v1], "uRange": [u0,u1] } },
  "pieces": [ ... ],
  "attachments": [ ... ],
  "paint": { "<zoneName>": [ ...paintLayers ] }
}
```

### Coordinate & Landmark Conventions (CRITICAL!)
- **Circumferential `u` in `[0, 1]`**:
  - `u = 0.50` → **Center FRONT** (`+Z`)
  - `u = 0.25` → **Performer's RIGHT** (`-X` = viewer's LEFT in a front photo!)
  - `u = 0.75` → **Performer's LEFT** (`+X` = viewer's RIGHT in a front photo!)
  - `u = 0.00` / `1.00` → **Center BACK** (`-Z`)
- **Vertical `v` in `[0, 1]`**:
  - `v = 0.0` → **Bottom hem** of the piece/leg
  - `v = 1.0` → **Top neckline / waistband / shoulder** of the piece/leg
- **Body Landmarks** (for `vBottom` on `bodice` or `rise` on bottoms):
  - `rise: "high"` = natural waist (`v = 0.41`)
  - `rise: "mid"` = mid-waist (`v = 0.335`)
  - `rise: "low"` = high-hip bone (`v = 0.26`)
  - Named torso landmarks: `"crotch"`, `"lowHip"`, `"hip"`, `"highHip"`, `"waist"`, `"underbust"`, `"bust"`, `"armpit"`, `"shoulder"`, `"neck"`.

---

## `pieces[]` Reference

### 1. `waistband`
Snug sculpted waistband sitting at `low`, `mid`, or `high` rise.
```json
{ "id": "wb", "kind": "waistband", "zone": "waistband", "rise": "low", "height": 0.065, "ruched": false, "rucheDepth": 0.010, "ease": 0.022 }
```

### 2. `skirt` (Real XPBD Simulated!)
```json
{
  "id": "hip_yoke",
  "kind": "skirt",
  "zone": "yoke",
  "rise": "low",
  "length": 0.28,
  "hemShape": "straight" | "asymmetric_diagonal" | "scalloped" | "handkerchief" | "sawtooth" | "high_low",
  "hemParams": { "slopeSide": "left_short", "slopeAmount": 0.22, "scallopCount": 14, "scallopDepth": 0.035, "pointDepth": 0.26, "slitLift": 0.22 },
  "pleats": { "count": 14, "depth": 0.014 },
  "fit": { "ease": 0.020, "flare": 0.06, "hipCling": 0.85 },
  "rucheZones": [{ "u": 0.75, "vRange": [0.05, 0.55], "strength": 0.40, "width": 0.12 }],
  "layer": 0,
  "simulate": { "enabled": true, "steps": 50 }
}
```
*Tip*: `length` is a fraction of `body.leg` below `lowHip` (`0.18..0.28` = hip yoke / micro mini, `0.32..0.44` = mini, `0.62..0.76` = midi, `0.94..1.00` = maxi).

### 3. `ruffle_tier` (XPBD Gathered Ruffle Flounce!)
Stitches directly onto a parent `skirt` or `dress` at `attachV` (`0` = parent bottom hem, `1` = parent top) and runs XPBD with expanded weft rest lengths (`gather > 1.0`) to produce genuine organic 3D ruffle folds!
```json
{
  "id": "ruffle_top",
  "kind": "ruffle_tier",
  "zone": "ruffles",
  "attachTo": "hip_yoke",
  "attachV": 0.22,
  "drop": 0.16,
  "gather": 1.80,
  "flare": 0.14,
  "hemShape": "wavy" | "scalloped" | "straight",
  "layer": 2,
  "simulate": { "enabled": true, "steps": 58 }
}
```
*Important*: For double-tiered ruffles, put the **upper** ruffle at a **higher `layer`** (e.g. `layer: 2`, `attachV: 0.36..0.44`) and the **lower** ruffle at `layer: 1`, `attachV: 0.14..0.22` so the upper flounce drapes cleanly OVER the lower flounce with zero clipping! Use `flare: 0.04..0.09` for soft knit/crochet ruffles (`0.12..0.18` for stiff organza/tulle), and keep `simulate.steps: 45..60` (XPBD automatically strain-limits stretch!).

### 4. `dress` (Continuous XPBD Simulated Bodice + Skirt!)
```json
{
  "id": "main_dress",
  "kind": "dress",
  "zone": "primary",
  "neckline": "one_shoulder_right" | "one_shoulder_left" | "sweetheart" | "v_neck" | "deep_v" | "scoop" | "square" | "strapless" | "halter" | "crew",
  "neckDepth": 0.12,
  "length": 0.44,
  "hemShape": "asymmetric_diagonal",
  "hemParams": { "slopeSide": "left_short", "slopeAmount": 0.26, "scallopCount": 14, "scallopDepth": 0.032 },
  "fit": { "mode": "cling", "ease": 0.020, "bustBridge": 0.48, "waistBridge": 0.14, "flare": 0.11, "hipCling": 0.72 },
  "rucheZones": [{ "u": 0.75, "vRange": [0.05, 0.52], "strength": 0.42, "width": 0.13 }],
  "simulate": { "enabled": true, "steps": 54 }
}
```

### 5. `trousers` (Wide/Straight/Fitted + Ruched Waistband + XPBD Drape!)
```json
{
  "id": "cargo_pants",
  "kind": "trousers",
  "zone": "primary",
  "rise": "high",
  "length": 0.98,
  "baggy": 0.82,
  "flare": 0.05,
  "ease": 0.028,
  "waistband": { "height": 0.088, "ruched": true, "rucheDepth": 0.011, "zone": "waistband" },
  "simulate": { "enabled": true, "steps": 26 }
}
```
*Tip*: `trousers` renders the pelvis/seat separately (`side=0`) and each leg with a side-aware material (`side=±1`)! Any `stripe_band` or `motif` with `"sideFilter": "outer_leg"`, `"outer_front_left"`, `"left_only"`, or `"right_only"` automatically **excludes the pelvis/seat** and maps cleanly onto the outer legs (always use clean `[0, 1]` UVs!). For straight wide-leg cargo pants, use `baggy: 0.78..0.92, flare: 0.02..0.06` (reserve `flare > 0.10` for bell-bottoms!), and paint vertical `rib_lines` + 2–3 horizontal `seam_lines` on `ruched: true` elastic waistbands!

### 6. `bodice`, `sleeve`, `flutter_sleeve`, `collar`
- `bodice`: `vBottom`, `hemShape` (`"straight"|"curved_corset"|"basque_point"|"sawtooth"`), `hemParams`, `neckline`, `openFront`, `fit: { mode, ease, bustBridge, waistBridge, hipFlare, dropShoulder }`.
  - *Actual rig fit modes (`body.mjs`)*: `cling` (`minEase: 0.014`, `wBridge: 0.06`), `stretch` (`0.018`, `0.14`), `structured` (`0.028`, `0.42`), `drape` (`0.036`, `0.68`), `oversized` (`0.062`, `0.88`). For **outerwear jackets/coats** worn over trousers, use `mode: "drape"`/`"oversized"` or `structured` with `ease: 0.055..0.078`, `waistBridge: 0.55..0.82`, `hipFlare: 0.05..0.09`, and `dropShoulder: 0.22..0.48` so the hem steps cleanly outside the trouser waist instead of reading like a tight jumpsuit!
- `sleeve`: `sides: ["left","right"]`, `length` (`0.2..1.02`; use `0.90..0.95` on full-length sleeves to keep articulated hand wrists/thumbs unobstructed), `ease` (`0.024..0.036` fitted, `0.048..0.068` outerwear/jacket sleeves), `cuffFlare`, `jaggedCuff: { peaks, depth }`.
- `flutter_sleeve`: `side: "right"|"left"|"both"`, `arcSpan` (`1.15`), `drop` (`0.32`), `gather` (`1.85`), `simulate: { enabled: true, steps: 45 }`.
- `collar`: `style: "hood"|"wide_lapel"|"dagger_70s"|"sailor_flap"|"v_rib"|"rib_crew"`, `spread`, `height`, `volume`. *(For outer jackets/coats, prefer `hood`, `wide_lapel`, `dagger_70s`, or tall contrasting `rib_crew` with `height: 0.12..0.16, spread: 0.055..0.085` so the collar reads clearly above the shoulders and beneath the jaw!)*

---

## `attachments[]` Reference
- **`cargo_pocket`**: `{ "id": "pockets", "kind": "cargo_pocket", "zone": "pockets", "mount": "leg_outer" | "arm_outer", "sides": ["left","right"], "vPos": 0.62, "width": 0.19, "height": 0.23, "depth": 0.052, "flapRatio": 0.30, "yawForward": 0.28, "zOffset": 0.008 }`
  - `vPos` is vertical height along the trouser leg (`0.0` = ankle hem, `1.0` = upper hip). Mid-upper thigh is `vPos ≈ 0.60..0.68`. `yawForward: 0.25..0.38` wraps the bellows pocket onto the front-outer thigh directly on the live simulated cloth! If your pocket spans roughly `v ≈ 0.50..0.74`, start your outer stripes BELOW it at `vRange: [0.0, 0.52]`!
- **`ribbon_bow`**: `{ "id": "hip_bow", "kind": "ribbon_bow", "zone": "trim", "mount": "shoulder_right" | "shoulder_left" | "hip_left" | "hip_right" | "waist_front", "v": 0.28, "scale": 1.0, "loopScale": 1.28, "tailLen": 0.34, "tailSpread": 0.045, "thickness": 0.011 }`
- **`strap`**: `{ "kind": "strap", "zone": "trim", "sides": ["left","right"], "uFront": 0.635, "vFront": 0.74, "uBack": 0.865, "vBack": 0.76, "width": 0.056, "shoulderInset": 0.45 }`
- **`zipper`**: `{ "kind": "zipper", "zone": "hardware", "side": "front"|"back", "vStart": 0.24, "vEnd": 0.88, "pullT": 0.90 }` *(Use ONLY for exposed/decorative zippers — omit for invisible seam zippers!)*
- **`buttons`**: `{ "kind": "buttons", "zone": "hardware", "u": 0.5, "vStart": 0.32, "vEnd": 0.64, "count": 4, "radius": 0.020, "style": "dome"|"flower_crystal" }`
- **`belt_buckle`**: `{ "kind": "belt_buckle", "rise": "high", "beltZone": "trim", "buckleZone": "hardware" }`
- **`strip_grid`**: `{ "kind": "strip_grid", "zone": "trim", "strips": [{ "u0": 0.3, "v0": 0.6, "u1": 0.7, "v1": 0.6, "width": 0.022, "lift": 0.009 }] }`

---

## `paint.<zoneName>[]` Layer Types
Layers render in array order on a 1024×1024 UV canvas (`v=0` bottom, `v=1` top, `u=0.5` front):
1. `solid`: `{ "type": "solid", "color": "#535b43" }`
2. `gradient`: `{ "type": "gradient", "direction": "vertical"|"horizontal"|"diagonal", "stops": [[0, "#ffaa22"], [1, "#ee5511"]] }`
3. `openwork_crochet`: `{ "type": "openwork_crochet", "style": "diamond_mesh"|"fine_pointelle"|"granny_square"|"floral_lace"|"fishnet", "yarnColor": "#9ee3f3", "shadowColor": "#67b2c7", "accentColor": "#f4ecd8", "scale": 28, "aspect": 2.1, "holeRatio": 0.54, "vRange": [0, 1] }` *(set `aspect: 2.0..2.4` for wide horizontal diamond eyelets!)*
4. `weave`: `{ "type": "weave", "style": "denim_twill"|"tweed_boucle"|"plaid"|"gingham"|"rib_lines"|"leopard"|"mohair_fuzz"|"crinkle_gauze"|"checkerboard"|"tie_dye", "color": "#...", "color2": "#...", "accentColor": "#...", "scale": 16 }`
5. `butterfly_wing`: `{ "type": "butterfly_wing", "mode": "dress"|"sleeve_wing", "topBorder": false, "primaryColor": "#ef4c16", "secondaryColor": "#f79c1d", "tipColor": "#ffd94a", "borderColor": "#151218", "veinColor": "#17131a", "dotColor": "#fffdf7", "asymmetricSweep": true }` *(use `mode: "sleeve_wing"` on a `flutter_sleeve` zone!)*
6. `stripe_band`: `{ "type": "stripe_band", "orientation": "vertical"|"horizontal", "sideFilter": "outer_leg"|"all", "uRange": [0.70, 0.80], "vRange": [0.0, 0.52], "count": 3, "color": "#f4f2ec", "gapRatio": 0.48 }`
7. `seam_lines`: `{ "type": "seam_lines", "lines": [{ "from": [0.5, 0], "to": [0.5, 1] }], "color": "#e2bc78", "width": 0.004, "dashed": true, "fadeWidth": 0.02, "fadeColor": "#8cb2d8" }`
8. `motif`: `{ "type": "motif", "shape": "trefoil"|"star"|"heart"|"flower"|"jock_tag"|"butterfly", "sideFilter": "outer_front_left"|"outer_leg"|"all", "u": 0.68, "v": 0.78, "size": 0.055, "color": "#f5f4f0", "cutColor": "#535b43" }`
9. `text`: `{ "type": "text", "value": "13", "anchor": "chestNumber", "color": "#be2529", "outlineColor": "#f4efe6", "style": "varsity" }`
10. `polygon` / `circle` / `ellipse`: custom vector overlays (`points: [[u,v], ...]`, `fill`, `stroke`, `alpha`).
