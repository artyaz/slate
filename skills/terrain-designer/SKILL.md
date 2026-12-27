---
name: terrain-designer
description: Author declarative procedural 3D terrain specifications (`slate-terrain-v1`) with deterministic multi-octave noise, geological macro-features (cliff edges, paths, ridges, crags, plateaus, basins, slopes), slope/elevation biome coloring, batched surface rock/foliage scatter, and day/twilight/night sky, mist, and lighting atmosphere for large outdoor scenes in Slate.
---

# Slate Terrain Designer (`slate.terrain-designer`)

Use this skill to shape procedural outdoor grounds for Slate's Papercraft 3D stage and Three.js Web Studio (`FilmStage`), replacing flat studio floors with sculptural landscapes tailored to actor blocking, grounded human scale, and clear silhouette readability across day, twilight, and night scenes.

Read [the full `slate-terrain-v1` schema and feature recipes](references/terrain-spec.md) before authoring a terrain.

## How Procedural Ground Fits Into Slate

- **Scene-Level Ground (`MovieScene.terrain` / `PapercraftScene.terrain`)**: Attach one `TerrainSpec` to a scene. Every shot inside that scene inherits the exact same deterministic landscape.
- **Automatic Character Foot-Grounding**: In `FilmStage`, actor waypoints use `position: [x, y_offset, z]`. When `scene.terrain` is present, each actor's world Y is computed automatically as `evaluateTerrainHeight(terrain, x, z) + y_offset`. Keep floor waypoints at `y = 0.0` so characters sprint up hills and halt cleanly on cliff edges with zero floating or sinking.
- **Exact Rust & Three.js Parity**: Both `crates/slate-media/src/papercraft/terrain.rs` and `viewer/slate-studio/terrain.mjs` share an identical deterministic 32-bit integer hash, noise synthesizer, and feature evaluator (`< 1e-4` height difference), plus contour-aligned mesh triangulation so cliff lips and ridge crests stay smooth without stair-stepping.
- **Batched CPU-Friendly Dressing & Distant Atmosphere**: `terrain.mjs` batches all scattered boulders, slabs, trail-verge stones, and multi-blade arched grass/scrub tufts into `InstancedMesh` draws, extends the perimeter seamlessly with a distant horizon landscape ring, and generates layered chasm/valley mist decks whenever a scene has substantial vertical drop-off relief (without assuming an ocean under every cliff).

## Shaping & Art-Direction Principles for Big Outdoor Scenes

1. **Sculpt Around Blocking First — Keep Paths Unmistakably Readable**:
   - Place a `"path"` feature along the character's running/walking waypoints with `flatten: 0.78..0.92`, `width: 2.0..2.6`, and subtle depression `depth: -0.05..-0.10` so footsteps land cleanly while surrounding ground stays wild.
   - Give `biome.path_color` clear **luminance separation** (`>= 0.14` lighter or warmer) from `biome.flat_color`—especially in nocturnal scenes where cool blue moonlight strips red warmth from dark browns and causes dark trails to vanish into turf.
   - Set `scatter.avoid_path: true` so procedural boulders and arched grass tufts naturally frame the trail shoulders as leading lines without obstructing legs.
2. **Stage Organic Cliff Edges & Varied Macro Landforms**:
   - Use `"cliff_edge"` with `axis: "z"` (or `"x"` / `"radial"`), `drop_depth: 14..24`, `steepness: 2.0..3.0`, `edge_noise_amp: 0.9..1.6`, and `lip_lift: 0.25..0.45` for a sweeping brow before the plunge. Keep cell size (`size_x / resolution_x`, `size_z / resolution_z`) at `<= 0.45u` for clean cliff silhouettes.
   - Leave `~1.2–1.6u` of solid trail margin between the actor's final stopping waypoint and `edge_coord`.
   - Avoid stamping identical repeating `"crag"` features at uniform radii/heights: vary `radius`, `height`, and `roughness`, and mix `"crag"` outcrops with `"ridge"` spurs, `"mound"` swells, or `"plateau"` shelves off to the sides (`±X`) for natural parallax depth.
3. **Avoid Uniform Murky Night Palettes — Separate Foreground, Midground & Sky**:
   - **Nocturnal scenes**: Keep `sky_top_hex` deep midnight (`#050a16`), lift `sky_horizon_hex` cleanly (`#203656..#2c4668`) so dark actors, trees, and crags silhouette crisply against a luminous horizon haze band, and keep `fog_hex` (`#16253d..#1f3350`, `fog_density: 0.016..0.026`) slightly lighter than deep foreground shadow troughs (`low_color: #101826`) so aerial perspective separates near and far planes instead of collapsing into flat navy soup.
   - Pair a crisp silver-blue moonlight key (`moon_color_hex: #cce0ff`, `moon_intensity: 1.55..1.85`) with a strong rim (`rim_color_hex: #80b4ff`) angled to cross-light the blocking path.
   - **Daylight & Golden-Hour scenes**: Use `moon_direction` and `moon_color_hex` for the sun (`#fff0d1` / `#ffd4a0`), set `star_density: 0.0`, match `fog_hex` to warm/cool atmospheric haze (`fog_density: 0.008..0.016`), and balance earthy `flat_color`, lighter `path_color`, and weathered stone `slope_color`/`high_color`.
4. **Match `low_elevation` & `high_elevation` to Actual Relief**:
   - Set `low_elevation` just below the upper ground lip (e.g. `-3.5..-5.0` for cliffs) so deep chasm faces and layered valley mist decks align naturally with the drop, and set `high_elevation` near crag/ridge crests (`2.8..4.5`) so wind-exposed rock crowns catch rim highlights.

See [examples/night-cliff-edge.json](examples/night-cliff-edge.json) for the complete reference Windswept Moonlit Sea Cliff terrain.
