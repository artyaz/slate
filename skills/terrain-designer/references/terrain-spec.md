# `slate-terrain-v1` Procedural Terrain Reference

Coordinate system: right-handed **Y-up, `+Z`-front**, centered at `[0, 0, 0]`.
The playable terrain spans `x ∈ [-size_x/2, +size_x/2]` and `z ∈ [-size_z/2, +size_z/2]`. Outside the playable perimeter, the studio renderer seamlessly extends a low-poly distant horizon landscape ring and (when relief/drop-offs exist) layered chasm/valley atmospheric mist decks so camera angles never terminate in an empty void or assume an unconditional ocean.

## Top-Level Fields (`TerrainSpec`)

| Field | Type | Bounds / Notes |
| --- | --- | --- |
| `format` | string | Must be `"slate-terrain-v1"` |
| `id` | string | Non-empty slug (e.g. `"windswept-night-cliff"`) |
| `title` | string | Human-readable landscape name |
| `seed` | integer (`u32`) | Deterministic seed for noise, crag orientation, cliff lip jitter, distant horizon, clouds, and batched rock/foliage scatter |
| `size_x`, `size_z` | float | World span in `2.0..=400.0` (typical outdoor scene: `36..64`) |
| `resolution_x`, `resolution_z` | integer | Mesh grid subdivisions per axis in `4..=256` (keep `size / resolution <= 0.45u` for smooth cliff lips) |
| `base_height` | float | Baseline elevation in `-100.0..=100.0` (usually `0.0`) |
| `noise_layers` | array | Up to 8 layers (`fbm`, `ridged`, `billow`) |
| `terrace_steps` | integer | `0` disables terracing; `1..=64` carves stepped sedimentary shelves |
| `features` | array | Up to 32 geological macro-features |
| `biome` | object | Slope/elevation/path vertex-color palette (`#RRGGBB`) |
| `scatter` | object | Batched `InstancedMesh` angular rocks, trail-verge stones & arched multi-blade grass/scrub tufts |
| `atmosphere` | object | Directional sky dome, high cloud veil, starfield, moon/sun disc + halo, fog, and day/twilight/night key/rim/fill lighting |

## Noise Layers (`noise_layers[]`)

```json
{
  "kind": "fbm",
  "frequency": 0.09,
  "amplitude": 0.85,
  "octaves": 4,
  "lacunarity": 2.05,
  "gain": 0.48,
  "domain_warp": 0.35
}
```

- `kind`:
  - `"fbm"` — smooth multi-octave fractal hills and undulations.
  - `"ridged"` — inverted-absolute noise (`1 - |n|`) squared for sharp rocky ridges and craggy fractures.
  - `"billow"` — soft puffed mounds (`|n|`).
- `domain_warp`: `0.0..=10.0` warps sample coordinates before fractal evaluation for natural wind-swept / eroded geology.

## Geological Macro-Features (`features[]`)

### 1. `cliff_edge` (Sheer Drop-Off)
```json
{
  "kind": "cliff_edge",
  "axis": "z",
  "direction": 1,
  "edge_coord": 4.2,
  "drop_depth": 18.0,
  "steepness": 2.4,
  "edge_noise_amp": 1.35,
  "edge_noise_freq": 0.24,
  "lip_lift": 0.35
}
```
- `axis`: `"z"` (drop along Z), `"x"` (drop along X), or `"radial"` (uses optional `center: [cx, cz]` and `radius`).
- `direction`: `+1` plunges in positive axis direction (e.g. `z > edge_coord`); `-1` plunges in negative direction.
- Evaluated **after** base noise and paths with a C1-smooth brow rollover and contour-aligned mesh diagonals so the cliff lip reads cleanly without stair-stepped aliasing.
- Leave at least `1.2u` between an actor's final stopping waypoint and `edge_coord`.

### 2. `path` (Walkable Dirt/Stone Trail)
```json
{
  "kind": "path",
  "points": [[0.0, -14.0], [-0.8, -8.0], [0.4, -2.5], [0.0, 3.2]],
  "width": 2.2,
  "blend_width": 2.8,
  "flatten": 0.82,
  "depth": -0.08
}
```
- Attenuates procedural noise by `1 - flatten * weight`, carves subtle worn trail depression `depth`, paints a distinct compacted tread crown + darkened turf-verge shoulder, and stays protected from moderate hillside slope wash.

### 3. `crag`, `ridge`, `mound`, `plateau`, `basin`, `slope`
- `crag`: `{"kind": "crag", "center": [x, z], "radius": 2.6, "height": 2.4, "roughness": 0.55}` — synthesizes an asymmetric, seed-rotated, twin-lobe shouldered rocky outcrop with subtle stepped fracture ledges (never a circular cone). Vary radius/height across placements and mix with `ridge` or `mound` features for natural silhouettes.
- `ridge`: `{"kind": "ridge", "start": [x0, z0], "end": [x1, z1], "width": 4.0, "height": 3.0, "sharpness": 1.6}`
- `mound`: `{"kind": "mound", "center": [x, z], "radius": 4.0, "height": 1.8}`
- `plateau`: `{"kind": "plateau", "center": [x, z], "radius": 5.5, "height": 1.6, "rim_width": 2.0}`
- `basin`: `{"kind": "basin", "center": [x, z], "radius": 6.0, "depth": 2.5}`
- `slope`: `{"kind": "slope", "direction_xz": [0.0, 1.0], "grade": 0.06, "origin_xz": [0.0, -8.0]}`

## Biome & Atmosphere Recipes (Day, Twilight & Night)

- **Nocturnal Moonlit Cliff / Moor**:
  - `biome`: dark turf `flat_color` (`#243028`), clearly lighter weathered earth/stone `path_color` (`#5c5244`), cool basalt `slope_color` (`#414954`) & `cliff_color` (`#252c36`), deep shadow `low_color` (`#121b2b`), pale moonlit granite `high_color` (`#6a7684`).
  - `atmosphere`: deep zenith `sky_top_hex` (`#060b18`), luminous horizon band `sky_horizon_hex` (`#243a59`), cleaner atmospheric `fog_hex` (`#18273f`, `fog_density: 0.018..0.024`), cool silver moonlight `moon_color_hex` (`#d0e2ff`, `moon_intensity: 1.55..1.85`), strong silhouette `rim_color_hex` (`#86b8ff`), `star_density: 0.7..1.0`.
- **Golden Hour / Dusk Overlook**:
  - `atmosphere`: indigo-violet zenith (`#2b385c`), warm amber-peach horizon (`#d98b5f`), dusty rose-slate fog (`#8d6e70`, `fog_density: 0.012..0.018`), warm low sun `moon_direction` (`y: 0.18..0.32`), `moon_color_hex` (`#ffca8a`), `rim_color_hex` (`#9cc0ff`), `star_density: 0.15`.
- **Sunlit Daylight Ridge / Valley**:
  - `atmosphere`: clear azure zenith (`#3569a8`), warm misty horizon (`#d8c7a8`), light aerial haze `fog_hex` (`#c9c4b8`, `fog_density: 0.008..0.015`), high sun `moon_color_hex` (`#fff0d1`, `moon_intensity: 1.75`), `rim_color_hex` (`#ffe3b0`), `star_density: 0.0`.
