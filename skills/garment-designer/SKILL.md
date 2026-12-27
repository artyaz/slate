---
name: garment-designer
description: Design realistic, physically simulated clothing garments for Slate's Papercraft Character Studio using declarative `slate-garment-v1` JSON patterns, real built-in fabrics (silks, chiffon, organza, crochet, pointelle, knits, denim, cargo nylon, PVC), Base Cloth anchors, and the XPBD cloth-simulation harness.
---

# Slate Garment Designer (`slate.garment-designer`)

Turn a clothing reference photo (or garment brief) into a validated, physically draped `slate-garment-v1` JSON garment specification. You do **NOT** write 3D mesh math or Three.js code — you author a clean declarative sewing pattern + fabric assignment + surface paint JSON, and Slate's **XPBD Cloth Physics Simulator** drapes it across every character body shape automatically!

Read these references before authoring your JSON:
- [Complete Built-In Fabric Library](references/fabrics.md)
- [Exact `slate-garment-v1` Schema & Pitfalls](references/schema.md)
- [Annotated Valid JSON Examples](references/examples.md)

---

## Core Artistic Mandate — Capture the Piece's Soul (No Generic Shortcuts!)

Smaller or rushed models often fall into the trap of reducing a distinctive garment to a plain colored skirt/shirt/pant. **Do not generalize away the details that define the piece!**

Before writing JSON, study BOTH sides of the reference image (actor-worn + studio product photo) and explicitly list:
1. **Exact Silhouette & Proportions**: Rise (`low` / `mid` / `high`), length, bagginess/flare, asymmetrical slopes, curved/scalloped/jagged hems, necklines (`one_shoulder_right`, `sweetheart`, `deep_v`, etc.), or tiered layers!
2. **Real Material(s) per Zone**: Never default everything to `jersey_cotton`! Distinguish `silk_chiffon` (soft transparent silk) vs `silk_organza` (crisp transparent silk) vs `silk_satin` vs `stretch_satin` vs `pointelle_knit` (fine openwork eyelet knit) vs `crochet` (chunky openwork yarn) vs `cargo_nylon` vs `denim` vs `crinkle_gauze` vs `pvc_clear`. Our XPBD physics engine computes **real gravity, stretch, bending stiffness, transparency, sheen, and openwork alpha** from your `fabric` choice!
3. **3D Construction & Physics Details**:
   - Tiered ruffles? Add real `ruffle_tier` pieces stitched to the parent piece (`attachTo`, `attachV`, `gather: 1.65..2.10`) so XPBD physics buckles real 3D ruffle waves!
   - Gathered / ruched side seam? Add `rucheZones` so XPBD pulls the seam upward into real horizontal gathering folds!
   - One-shoulder flutter cap sleeve? Add a `flutter_sleeve` piece (`side: "right"` or `"left"`, `gather: 1.85`)!
   - Cargo bellows pockets? Add `cargo_pocket` attachments (`mount: "leg_outer"` or `"arm_outer"`), and carefully match pocket height `vPos`!
   - Hanging ties / bows? Add `ribbon_bow` attachments (`mount: "shoulder_right"`, `"hip_left"`, etc.)!
   - Elastic waistband? Set `ruched: true` on `waistband` or `trousers.waistband`!
4. **Two-Layer Design (Base Cloth First, Paint Second)**:
   - Always make the **Base Cloth** (`pieces[]` + `attachments[]` + `anchors`) unmistakably recognizable *even without prints*!
   - Declare 2–4 clean `anchors` (`pattern`, `stripes`, `text_or_graphic`, `badge`) so the unpainted Base Cloth Blueprint panel cleanly indicates where prints, stripes, or logos belong.
   - Then paint the exact colors, openwork cutouts, weaves, bounded stripes, motifs, and artwork in `paint`.
5. **Exact Graphic & Stripe Boundaries**:
   - Check WHERE stripes start and stop! For example, on cargo track pants, stripes often start **below** the cargo pocket (`vRange: [0.0, 0.52]`), NOT at the waistband — and ALWAYS use `sideFilter: "outer_leg"` on vertical trouser stripes so they appear ONLY on the outer seams (never the inner thighs!).
   - Check which side is performer's **LEFT (`+X`, `u = 0.75`)** vs performer's **RIGHT (`-X`, `u = 0.25`)**! Remember: in a front-facing photo, the viewer's LEFT is the **performer's RIGHT (`side: "right"`, `u = 0.25`)**, and the viewer's RIGHT is the **performer's LEFT (`side: "left"`, `u = 0.75`)**!

---

## Mandatory 4-Step Workflow

1. **Inspect Reference & Plan**: View the reference image (if provided) and list its exact zones, fabrics, pieces, attachments, and paint layers.
2. **Author `slate-garment-v1` JSON**: Save your clean JSON to the requested output path.
3. **Validate & Dry-Run Physics**:
   ```sh
   node viewer/papercraft/tools/garment_harness.mjs validate <spec.json>
   ```
   Fix EVERY error AND review every warning immediately before rendering!
4. **Render 6-Panel QA & Self-Critique**:
   ```sh
   node viewer/papercraft/tools/garment_harness.mjs render-qa <spec.json> --out <qa.png>
   ```
   Inspect `<qa.png>` visually (comparing side-by-side against the reference photo!):
   - Panel 1 (Base Cloth + Blueprint): Does the unpainted silhouette alone match the reference shape? Are anchor labels clean?
   - Panels 2–4 (Contrasting Body Shapes): Does the cloth drape/stretch naturally on Petite, Curvy, and Plus-Size/Tall bodies with ZERO skin poke-through?
   - Panel 5 (Back 3/4): Are back seams, hems, stripes, ruffles, and prints clean from behind?
   - Panel 6 (Walk Pose): Zero leg/arm clipping during motion?
   Fix any visual flaws, re-validate, and render the final 4-panel showcase:
   ```sh
   node viewer/papercraft/tools/garment_harness.mjs render-showcase <spec.json> --out <showcase.png>
   ```

## Quick Pitfall Checklist
- **Film-Scale Outerwear & Full-Outfit Silhouette Contrast (CRITICAL for Film / Night Scenes!)**:
  - **Avoid the "Wetsuit / Jumpsuit Merge"**: In `body.mjs` / `garment_compiler.mjs`, a `bodice` with `mode: "structured"`, `ease <= 0.038`, `waistBridge <= 0.25`, and `hipFlare <= 0.02` cinches tight to the waist and merges visually into high-rise trousers (`rise: "high"`, `v = 0.41`). For any jacket, field coat, overshirt, or outer layer, step the silhouette clearly OUTSIDE the trousers using `fit.mode: "drape"` or `"oversized"` (or `"structured"` with **`ease: 0.055..0.078`**, **`waistBridge: 0.55..0.82`**, **`hipFlare: 0.05..0.09`**, **`dropShoulder: 0.22..0.48`**), outer sleeves with **`ease: 0.048..0.068`**, and a bold 3D collar (`style: "hood"`, `"wide_lapel"`, `"dagger_70s"`, or tall contrasting `"rib_crew"` with `height: 0.12..0.16`, `spread: 0.055..0.085` — short dark `height <= 0.095` collars vanish beneath the jaw!).
  - **Use 3D Silhouette Landmarks, Not Hairline Seam Paint**: Thin painted `seam_lines` (`width: 0.004`) vanish at wide/medium film scale. Carry the silhouette with real 3D geometry: `belt_buckle` at the waist break, `cargo_pocket` with `depth: 0.045..0.060` + contrasting flap tone, `strip_grid` webbing/harness straps (`lift: 0.010..0.014`), `openFront` lapels over a contrasting base, or flared/tiered hems.
  - **Top vs. Bottom & Night-Scene Value Separation**: When pairing a top and bottom for a film character (especially in nocturnal/foggy/low-key sets), NEVER assign near-identical dark hexes to both pieces (e.g. `#23424e` jacket + `#252c36` pants). Maintain **20–35% luminance contrast** between top and bottom (or anchor a bright contrasting yoke, collar lining, waistband/belt, or cuffed hem) so the waist break and body pose read immediately in silhouette.
  - **Hand & Cuff Clearance**: Articulated 5-finger hands (`Hand-1`/`Hand1`) extend from `Wrist` (`sleeve.length = 1.0`). Keep full-length jacket/shirt sleeves at `length: 0.90..0.95` (with `cuffFlare` `-0.01..+0.03`) so the wrist/thumb base stays unobscured during open-balance splays and clenched defensive grips.
- **Left vs Right**: Viewer's left in a front photo = performer's **right** (`u = 0.25`, `side: "right"`). Viewer's right = performer's **left** (`u = 0.75`, `side: "left"`).
- **UV Vertical Axis**: `v = 0.0` is the **bottom hem**, `v = 1.0` is the **top neckline / waistband**!
- **Openwork Fabrics & Skin Tone**: When using `pointelle_knit`, `crochet`, `crochet_granny`, or `lace`, add an explicit `openwork_crochet` paint layer tuned to the reference's hole size (`holeRatio`), `aspect` (e.g. `2.0..2.4` for horizontally elongated diamond crochet!), yarn color, and stitch scale. For openwork bottoms/dresses where skin shows through, ALWAYS set `"undergarment": "none"` or `"undergarmentColor": "skin"` (which auto-matches each character's skin tone — NEVER hardcode a single fair/tan hex!).
- **Tiered Ruffles**: Always set `attachTo` to the parent piece's `id`, stagger `attachV` (e.g., `0.38..0.44` upper tier, `0.14..0.22` lower tier), set ascending `layer` (`layer: 2` for upper overlapping tier, `layer: 1` for lower tier!), keep `flare: 0.04..0.09` for soft knit/crochet ruffles (use `0.12..0.18` only for stiff tulle/organza), and run full `simulate.steps: 45..60` (XPBD has built-in strain limiting — never drop steps below 25!).
- **Invisible Zippers**: Do NOT add a `hardware_metal` 3D `zipper` attachment for invisible seam zippers — only use `zipper` for exposed/decorative zippers!
- **Procedural Paint Before Manual Polygons**: Prefer built-in procedural paint layers (`butterfly_wing` with `mode: "dress"` or `"sleeve_wing"`, `openwork_crochet`, `weave`, `stripe_band`, `motif`, `seam_lines`) plus targeted accent overlays rather than emitting hundreds of raw polygons.
- **Anchor Completeness & Trousers**: Every declared anchor should specify `uvBox`, `vRange`, or `uRange` (and trouser leg stripe anchors should include `uRange` + `sideFilter: "outer_leg"`). On trousers, `"outer_leg"`, `"outer_front_left"`, `"left_only"`, and `"right_only"` automatically exclude the pelvis/seat — always use clean `[0, 1]` UVs!
- **Clean Zones**: Remove any zone from `zones` that isn't referenced by a piece or attachment.
- **Companion Styling**: For bottoms (`slot: "bottom"`), set `companionTopVBottom: 0.42` (high rise) or `0.38` (low rise) so the companion tank never hides your waistband! For tops (`slot: "top"`), set `companionRise: "low"` if the top is cropped or curved-hem!
