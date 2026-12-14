# The Last Drop — reference fixtures (SLA-27)

Fixed, model-free, deterministic reference storyboard for *The Last Drop*
(story) and its companion *Input-to-Output Gauge Explainer*. One shared
world, two cuts, 360 frames at 24 fps (15.0 s, 9:16 vertical, 1080×1920).
No model credentials, no executable scripts — pure declarative JSON. A
renderer reads these files; a checker verifies renders against
`expected-poses.json` and `audio-cues.json`.

## Files

| File | Owns |
| --- | --- |
| `project-directory.json` | Shared project `proj:last-drop-world` rev 1: set `set:workshop-chute@1`, lighting anchors, camera rig (`9:16`, `1080x1920`, `24 fps`), motion rule `motion-ltr@1`, primitive and reusable sound asset refs. |
| `primitive-assets.json` | Declarative geometry only: dimensions, materials/palette (cobalt `#1E56D9`, matte gray `#6E737B`, amber `#E89B2D`), initial transforms for `chute@2`, `basin@1`, `bead@3`, `flower@1`, plus the explainer-local `local:gauge@1`. |
| `story-storyboard.json` | *The Last Drop*: untimed Chunk 0 + Chunk 1 `[0,120)` + Chunk 2 `[120,360)`, three shots, contact at frame 228. |
| `explainer-storyboard.json` | Companion explainer: same pinned refs, timing, cuts and bead path; Chunk 0 local override replaces `flower@1` with `local:gauge@1`. |
| `audio-cues.json` | Full-length 15.0 s stereo (48 kHz) cue sheet for both cuts; click sample-locked to frame 228. |
| `expected-poses.json` | Keyframe pose assertions for automated render verification. |

## Shot table (both cuts)

| Shot | Frames | Story — *The Last Drop* | Explainer — *Gauge* | Audio |
| --- | --- | --- | --- | --- |
| 1 | `[0,120)` (0–119) | Cobalt bead waits balanced above the chute; mechanical flower droops, petals closed (0°). | Same set and waiting bead; empty 1-segment gauge beside it, segment off. | Room tone. |
| 2 | `[120,240)` (120–239) | Hard cut at 120. Bead rolls left→right down the chute, lands in the basin. **Contact + click at frame 228.** | Identical input transfer, left→right, basin contact at 228, click at 228. | Room tone, bead roll `[120,228)`, click at 228. |
| 3 | `[240,360)` (240–359) | Hard cut at 240. Five petals unfold 0°→75° after contact; bloom pose held `[336,360)`. | One amber segment lights at 240 after contact; lit state held `[336,360)`. | Room tone; bloom chime (story) or relay tone (explainer) `[240,336)`. |

## Chunk breakdown

| Chunk | Timing | Frames | Resolves / does |
| --- | --- | --- | --- |
| 0 | Untimed — **zero screen time** | — | Pins `proj:last-drop-world@1`, `set:workshop-chute@1`, `camera:vertical-9x16@1`, `motion-ltr@1`, `chute@2`, `basin@1`, `bead@3`, `flower@1` and the sound assets. The explainer additionally applies its local override here (below). No setup frames, speech or captions. |
| 1 | Timed | `[0,120)` | Shot 1 only: the waiting opening tableau. |
| 2 | Timed | `[120,360)` | Shot 2 (`[120,240)`, transfer + contact at 228) and Shot 3 (`[240,360)`, payoff + final hold). |

The gauge is a *short-local* override, declared in the explainer's Chunk 0
only: `local:gauge@1` replaces `flower@1` for that short. It does not
mutate `proj:last-drop-world@1` and does not change the story cut. The
explainer reuses the exact same pinned set, `chute@2`, `basin@1`, `bead@3`,
`motion-ltr@1`, timing, cuts and contact frame; only the Shot 3 indicator
and its tone differ.

## Timing & camera overview

- Format: `9:16`, `1080×1920`, `24 fps`, integer frame ranges `[start, end)`.
  Displayed frames `0..=359`; 360 frames = 15.0 s; 48 kHz stereo = 720,000
  samples per channel (2,000 samples per frame).
- Cuts: hard cuts at frames **120** and **240** only. Coverage:
  `[0,120) + [120,240) + [240,360) == [0,360)` — zero gaps, zero overlaps.
- Contact: frame **228** (sample 456,000). Before it, the bead travels;
  from it on, the bead rests in the basin at `[0.62, -0.56, 0]`.
- Camera: one locked-off rig per shot (`camera:vertical-9x16@1`), reframed
  only on the cuts — wide establishing (Shot 1), medium on chute+basin
  keeping the whole left→right path in frame (Shot 2), medium-close on the
  indicator with the resting bead still visible (Shot 3). No pan, tilt or
  zoom inside a shot, so direction reversal is detectable, not hidable.
- Final hold: frames **336–359** (`[336,360)`, the last 24 frames / 1.0 s)
  render one unchanged, readable pose in both cuts — bloom open at 75°, or
  gauge segment lit amber.

## Verification checklist

- [ ] Every JSON file parses: `python3 -m json.tool <file>` exits cleanly.
- [ ] Frame coverage: `[0,120) + [120,240) + [240,360) == [0,360)`, no gaps
      or overlaps; last displayed frame is 359; Chunk 0 has zero duration.
- [ ] Both storyboards pin `proj:last-drop-world@1`, `set:workshop-chute@1`,
      `chute@2`, `basin@1`, `bead@3`, `motion-ltr@1`; only the explainer
      declares `local:gauge@1` (replacing `flower@1`, short-local scope).
- [ ] Bead x increases monotonically left→right over `[120,228)` and is
      constant outside it; bead rests in the basin from frame 228 onward.
- [ ] Story: petal opening angle 0° on `[0,240)`, 75° held on `[336,360)`.
      Explainer: segment off on `[0,240)`, lit amber `#E89B2D` from frame
      240, held through `[336,360)`.
- [ ] Audio: room tone on `[0,360)`; roll only on `[120,228)`; click onset
      at frame 228 / sample 456,000; chime (story) or relay tone
      (explainer) on `[240,336)`; total mix 15.0 s stereo, never silent.
- [ ] Render check (when a renderer exists): sample
      `expected-poses.json` frames — poses at 336 and 359 identical in each
      cut; verify the *decoded* file (360 frames, 24 fps, audio present),
      not just the planned length. See `docs/foundations.md` §1.

## Assets & palette

Primitives (`primitive-assets.json`, scene units; x right, y up, z toward
camera, bench top at y=-0.83): `chute@2` inclined slab (1.6 long, -18°),
`basin@1` open box (interior floor y=-0.69), `bead@3` cobalt sphere
(r=0.13), `flower@1` stem + hub + 5 amber petals sharing one opening
angle, `local:gauge@1` housing + exactly 1 segment (off `#6E737B` → lit
`#E89B2D`) on the flower's bench spot. Palette: cobalt `#1E56D9` (bead),
matte gray `#6E737B` (chute, basin, stem, housing, unlit segment), amber
`#E89B2D` (petals, lit segment). Lighting anchors (key/fill/rim) live in
`project-directory.json` under `set:workshop-chute@1`.
