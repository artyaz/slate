---
name: character-designer
description: Design realistic stylized human characters for Slate's Papercraft Character Studio (`papercraft-character-v1`) with exact 167-parameter control, strong 9:16 silhouette contrast, curated palettes, and pitfall-free geometry.
---

# Slate Character Designer (`slate.character-designer`)

Use this skill to turn a character brief into a validated `papercraft-character-v1` specification ready for the Papercraft Character Studio, downstream Facial Acting (`slate.facial-acting`), and Choreography (`slate.choreographer`).

Read [the full 167-parameter catalog and design recipes](references/parameters.md) before setting slider values.

## Workflow

1. **Lock the silhouette first (9:16 and wide film-scale readability).**
   Choose 3–4 dominant visual anchors that distinguish this character from the rest of the cast even as a small silhouette:
   - **Proportion ratio**: `height`, `head`, `build`, `shoulders`, `legs`.
   - **Articulated hands & rest grip**: `hands`, `palm`, `thumb`, `grip` drive a sculpted flattened palm + 5 two-joint articulated digits (`Thumb`, `Index`, `Middle`, `Ring`, `Pinky` in `limbs.mjs`). Runtime choreography drives per-frame `left_hand_grip` / `right_hand_grip` (`0.0..1.0`) via `applyHandGrip(rig, left, right)`. Keep resting `grip` in **`25..40`** (`hands: 48..58`, `thumb: 42..55`) for versatile characters so choreography can cleanly open hands to `0.05..0.20` (wide splayed fingers for balance/reach) or clench to `0.80..1.00` (tight defensive fist / firm prop grasp with thumb locked over knuckles).
   - **Hair mass & outline**: `length`, `volume`, `curl`, `bangs`, `rough`, plus optional `beard` / `stache`. The Papercraft Studio hair engine (`hair.mjs` + `hair_math.mjs`) combines a **coherent sculpted crown/fade base mass** with **restrained 3-vertex arched ribbon locks / chunky coil tufts** across **6 foundational hair bases** (`draped_flow`, `textured_halo`, `gathered_updo`, `braided_tracks`, `tapered_crop`, `layered_fringe`) and hair types **1A–4C**. This prevents patchy scalp bleed-through and sub-pixel shimmering at film scale. See `references/parameters.md` for exact 167-parameter auto-inference thresholds and explicit studio hair extensions (`hairBase`, `curlType`, `braidStyle`, `braidCount`, `fadeHeight`, `gatherCount`, `gatherHeight`, `partStyle`).
   - **Garment silhouette contrast**: `fit`, `hem`, `sleeve`, `collar`, `hood`, `zip`, `pocket`, `skirt`, `flare`, `baggy`, `shorts`, `high`, `soleHeight`. Avoid uniform tube silhouettes: contrast upper vs. lower volume (e.g., boxy top `fit: 64..80` over slimmer trousers `baggy: 34..48`, OR fitted top `fit: 30..44` over wide trousers `baggy: 70..86` or flared `skirt: 42..75`), and use `hood >= 45`, `collar >= 55`, or `pocket >= 50` to break the shoulder/waist line.
   - **Iconic facial accent**: `frames` + `lens` + `square` (glasses), `earring`, `freckles`, or `brow` shape.

2. **Curate a 3-color + neutral palette with strong figure/ground & top/bottom value contrast.**
   - Anchor `skin`, `hair`, `iris`, and primary `shirt` / `pants` / `shoe` colors so the figure separates cleanly from the set background at wide and medium film scale.
   - **Never merge top, bottom, and background into one dark value**: in nocturnal, foggy, or low-key scenes, keep at least **20–35% luminance separation** between `shirt` and `pants` (e.g., muted rust, warm ochre, slate-blue, or stone-grey top over charcoal trousers — never near-identical dark teal + dark charcoal against a midnight sky), and give dark hair (`#1b141a`–`#241820`) enough `volume` (`60..82`) and `shine` (`45..68`) so rim lighting catches the sculpted crown lobes cleanly.
   - Always check `ink` vs. `shirt` contrast: use light ink (`#fff4d8`, `#fff5d5`) on dark fabrics (`#273855`, `#4774cd`, `#329b91`, `#a489e7`) and dark ink (`#392543`, `#512d31`) on light/warm fabrics (`#ffb937`, `#fa674b`, `#f699b0`, `#fff4d8`).
   - All color keys MUST be valid 7-character `#RRGGBB` hex strings.

3. **Author a sparse `settingsPatchJson` (and `characterSpecJson`).**
   - Specify only the keys that differ from Milo's studio defaults (or include the full 167-key map when explicitly requested). `PapercraftCharacterSpec::apply_patch` merges sparse patches over defaults and strictly rejects any misspelled key.
   - Keep `name` concise (1–24 trimmed characters) and `format` strictly `"papercraft-character-v1"`.
   - Keep all 52 ARKit Acting sliders and `stretch`/`squash` at `0` for neutral character sheets so downstream `FacialPerformanceTrack` clips animate from a clean baseline.
   - Tune the 10 `Motion` sliders (`speed`, `energy`, `bounce`, `swing`, `lean`, `nod`, `chance`, `look`, `blink`, `motionSeed`) to reflect the character's resting temperament.

4. **Run the mandatory pitfall checklist before output.**
   - **Hair vs. Ears/Earrings**: In strict 167-param mode (`hairBase` unset), `head.mjs` skips building ears and earrings whenever `length >= 43`. If earrings or visible ears are part of the design, keep `length <= 40` (or set explicit `hairBase` other than `draped_flow` when using studio extensions). If hair must be long (`>= 43`) in strict mode, set `earring: 0` so no hidden trait is promised.
   - **Long Hair vs. Arm Motion**: Hair drops past the shoulder line above `length > 65`. For active choreography (`Run`, `Wave`, `Jump`, `Dance`, overhead prop reaches), prefer `length <= 58` (or `tapered_crop` / `gathered_updo` / moderate `volume`) to avoid shoulder clipping.
   - **Film-Scale Hair & Fade Quality**: For short tapered cuts (`tapered_crop`), `fadeHeight` (`35..65`) blends `skin` smoothly into stubble and crown hair with zero bald crown gaps; keep `frizz <= 60` so silhouettes stay crisp at 960×540 without sub-pixel noise.
   - **Hand Readability & Rest Grip**: Avoid extreme `hands < 35` (too small to read finger spread) or `grip > 70` on neutral sheets (locks resting hands into permanent fists). Prefer `hands: 48..58`, `palm: 48..58`, `thumb: 42..55`, `grip: 25..40`.
   - **Costume Value & Silhouette Separation**: Confirm top vs. bottom value contrast and volume contrast (`fit` vs. `baggy`/`skirt`, collar/hood break, footwear `high` + `soleHeight`), especially for dark or night sets.
   - **Zipper vs. Chest Print**: Whenever `zip > 0`, ALWAYS set `text: ""` and `emblem: 0`. The center zipper tube runs directly through the chest print area.
   - **Glasses Shadow & Fit**: When `frames > 0`, `head.mjs` disables `castShadow` on the glasses tubes so frames never cast harsh shadow bars over the eyes. Pick a `frameColor` with clear value contrast against `skin` and `hair`, and tune `lens` + `square` (`0` = round, `100` = boxy squircle).
   - **Skirt vs. Pants/Cuffs**: When `skirt > 0`, `limbs.mjs` locks shorts to the upper thigh and suppresses rolled pant cuffs (`cuff` has no effect while `skirt > 0`).
   - **Pocket vs. Lettering**: `pocket > 0` automatically shifts chest `printY` slightly upward (`-0.064 * pocket/100`), so avoid setting `printY` near `0` when combining a pouch pocket with shirt lettering.
   - **Text Length**: `text` must be `<= 32` characters (keep it `<= 10` characters like `"SUN CLUB"` or `"N° 07"` for crisp readability across the sweater curve).

## Output Contract

Return declarative JSON matching `skill.json`:
- `canonUsed`: only canon refs actually referenced from `input.canon`.
- `name`: character name (`<= 24` chars).
- `format`: `"papercraft-character-v1"`.
- `silhouetteSummary`: 1–2 sentences describing 9:16 silhouette landmarks.
- `paletteSummary`: concise swatch breakdown (skin, hair/eyes, outfit, shoes).
- `settingsPatchJson`: compact JSON object string of non-default Character Studio parameters.
- `characterSpecJson`: compact JSON object string `{"format":"papercraft-character-v1","name":...,"settings":{...}}` passing `PapercraftCharacterSpec::normalize_strict`.
- `pitfallChecks`: explicit confirmations for hair/earrings, zipper/print, glasses/contrast, and neutral ARKit baseline.
