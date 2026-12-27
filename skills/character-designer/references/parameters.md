# Papercraft Character Studio — Complete 167-Parameter Reference & Recipes

Single source of truth mirrored from `crates/slate-media/src/papercraft/character.rs` and `viewer/papercraft/studio/design.mjs`.

- **Format tag**: `"papercraft-character-v1"`
- **Character name**: non-empty trimmed string, max **24 characters** (default `"Milo"`).
- **Range sliders**: finite number in **`0..=100`** (studio maps `value / 100` into rig units).
- **Color fields (12)**: exact 7-character **`#RRGGBB`** hex string.
- **Text field (1)**: `text`, string **`<= 32` characters**.
- **Strict validation**: `PapercraftCharacterSpec::normalize_strict` and `apply_patch` reject unknown keys, out-of-range numbers, invalid hex strings, or oversized text.

## Built-in Swatch Palettes

| Palette | Swatches |
|---|---|
| **Skin** (`SKIN_PALETTE`) | `#ffdbbd`, `#f4bd91`, `#e79b6a`, `#cd8052`, `#a86240`, `#81452f`, `#573021`, `#392623` |
| **Hair / Iris / Frames** (`HAIR_PALETTE`) | `#201a24`, `#422631`, `#693d2d`, `#ae5031`, `#d5894c`, `#f6d491`, `#c5adf3`, `#de648a` |
| **Cloth / Shoes** (`CLOTH_PALETTE`) | `#ffb937`, `#fa674b`, `#f699b0`, `#a489e7`, `#4774cd`, `#329b91`, `#273855`, `#fff4d8` |

Any valid `#RRGGBB` hex color is accepted—these swatches are calibrated to the studio's matte paper lighting.

---

## Complete 167-Parameter Catalog

### 1. Body (18 parameters)

#### Shape (11)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `height` | Height | Range `0..100` | `46` | Overall leg + torso stature (`leg` & `trunk` length) |
| `head` | Head size | Range `0..100` | `58` | Head scale (`0.812 + 0.342 * p`); higher = chibi/youthful, lower = taller adult |
| `build` | Build | Range `0..100` | `46` | Core torso, limb, and hip girth |
| `shoulders` | Shoulder width | Range `0..100` | `50` | Upper-chest / shoulder breadth |
| `legs` | Leg length | Range `0..100` | `44` | Leg-to-torso split (higher = longer legs, slightly shorter trunk) |
| `calf` | Calf fullness | Range `0..100` | `39` | Lower leg curve fullness |
| `arms` | Arm length | Range `0..100` | `49` | Upper + forearm reach (`arm_reach = (0.308 + 0.21*arms + 0.079*height) * 1.87`) |
| `hands` | Hand size | Range `0..100` | `48` | Overall articulated hand scale (`0.76 + 0.57 * p`; prefer `48..58` for clear film-scale finger silhouettes) |
| `palm` | Palm width | Range `0..100` | `50` | Sculpted flattened palm breadth & finger spacing (`0.84 + 0.32 * p`) |
| `thumb` | Thumb spread | Range `0..100` | `43` | Opposable thumb abduction range & thenar mound fullness |
| `grip` | Finger curl | Range `0..100` | `32` | Resting 5-finger articulation (`0..20` = open splayed balance palm, `25..40` = relaxed natural curve, `78..100` = clenched defensive fist / firm prop grasp); overridden per frame at runtime by `applyHandGrip(rig, left, right)` from choreography `left_hand_grip` / `right_hand_grip` |

#### Skin (3)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `skin` | Skin tone | Color `#RRGGBB` | `#e79b6a` | Base portrait, neck, ear, hand, and exposed limb tone |
| `blush` | Rosy cheeks | Range `0..100` | `50` | Warm cheek blush wash intensity |
| `freckles` | Freckles | Range `0..100` | `44` | Cheek/bridge freckle count (`0` = none) |

#### Stance (4)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `stance` | Foot spacing | Range `0..100` | `52` | Resting hip abduction / width between feet |
| `toe` | Toe angle | Range `0..100` | `42` | Outward foot turnout angle |
| `armAngle` | Arm spread | Range `0..100` | `22` | Resting outward angle of upper arms from torso |
| `tilt` | Head tilt | Range `0..100` | `45` | Resting neck roll (`50` = upright neutral) |

---

### 2. Face (32 parameters)

#### Contours (5)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `width` | Face width | Range `0..100` | `52` | Horizontal skull scale (`0.84 + 0.30 * p`) |
| `jaw` | Jaw fullness | Range `0..100` | `56` | Lower jaw breadth & roundness |
| `chin` | Chin length | Range `0..100` | `50` | Vertical skull scale (`0.90 + 0.20 * p`) |
| `ears` | Ear size | Range `0..100` | `50` | Ear shell scale (`0.60 + 0.79 * p`) |
| `earring` | Earrings | Range `0..100` | `0` | Gold ear stud size (`0` = off; **hidden when `length >= 43`**) |

#### Eyes (13)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `iris` | Iris | Color `#RRGGBB` | `#553325` | Mid-iris color (darkened at top, warm-tinted at bottom) |
| `eyeSize` | Eye size | Range `0..100` | `53` | Overall eye aperture width & height |
| `eyeHeight` | Eye height | Range `0..100` | `47` | Vertical placement on face (also caps max fringe drop) |
| `gap` | Spacing | Range `0..100` | `48` | Inter-ocular horizontal spacing |
| `lid` | Openness | Range `0..100` | `65` | Resting eyelid openness (lower = sleepy/cool, higher = alert) |
| `slant` | Outer tilt | Range `0..100` | `49` | Outer eye corner tilt (`50` = level) |
| `irisSize` | Iris size | Range `0..100` | `68` | Iris diameter inside eyeball |
| `pupil` | Pupil size | Range `0..100` | `60` | Pupil diameter inside iris |
| `lash` | Lash weight | Range `0..100` | `35` | Upper lid lash line thickness |
| `brow` | Brow thickness | Range `0..100` | `45` | Eyebrow brush thickness |
| `arch` | Brow arch | Range `0..100` | `58` | Upward curve height of brows |
| `browTilt` | Brow angle | Range `0..100` | `53` | Resting brow tilt (`< 45` = stern/focused, `> 55` = open/kind) |
| `browY` | Brow lift | Range `0..100` | `50` | Resting vertical brow offset above eyes |

#### Nose (5)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `nose` | Width | Range `0..100` | `40` | Nose bridge & tip breadth |
| `bridge` | Length | Range `0..100` | `36` | Vertical nose bridge length |
| `tip` | Projection | Range `0..100` | `36` | Forward Z nose tip projection |
| `wings` | Nostril width | Range `0..100` | `47` | Nostril wing spread |
| `noseY` | Placement | Range `0..100` | `46` | Vertical nose placement |

#### Mouth (5)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `smile` | Smile | Range `0..100` | `78` | Resting mouth corner lift (neutral/serious around `35..50`, warm `65..85`) |
| `mouth` | Width | Range `0..100` | `46` | Horizontal mouth width |
| `mouthY` | Placement | Range `0..100` | `48` | Vertical mouth placement |
| `open` | Openness | Range `0..100` | `8` | Resting lip parting (`0..15` recommended for neutral baseline) |
| `lip` | Lip thickness | Range `0..100` | `38` | Upper and lower lip fullness |

#### Glasses (4)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `frames` | Frame weight | Range `0..100` | `0` | `0` = no glasses; `> 0` builds glossy frame + bridge + temples (`castShadow = false`) |
| `lens` | Lens size | Range `0..100` | `51` | Rim width/height around eyes (clamped safely from nose bridge) |
| `square` | Squareness | Range `0..100` | `40` | Superellipse exponent: `0` = circular, `100` = rounded rectangle |
| `frameColor` | Frames | Color `#RRGGBB` | `#352539` | Glossy glasses frame color |

---

### 3. Hair (15 parameters)

#### Hair (13)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `hair` | Hair color | Color `#RRGGBB` | `#502d26` | Base hair, brow tint, beard, and moustache color |
| `length` | Length | Range `0..100` | `21` | `0` = bald; `1..40` = short/bob (ears visible); `43..100` = mid-to-long (**hides ears/earrings**; `> 65` drops below shoulders) |
| `volume` | Volume | Range `0..100` | `57` | Crown loft and overall hair silhouette bulk |
| `curl` | Curl | Range `0..100` | `39` | Radial wave/curl amplitude along strands |
| `waves` | Wave frequency | Range `0..100` | `46` | Spatial frequency of curls/waves |
| `sweep` | Sweep | Range `0..100` | `84` | Directional side sweep across forehead/crown |
| `part` | Part position | Range `0..100` | `28` | Hair part location (`50` = center part, `< 35` or `> 65` = deep side part) |
| `bangs` | Fringe | Range `0..100` | `51` | Forehead fringe drop (also casts baked soft forehead contact shadow) |
| `density` | Strand grouping | Range `0..100` | `55` | Sculpted lock cluster density on draped/layered styles (balanced for film-scale readability without shimmer) |
| `taper` | Tip taper | Range `0..100` | `66` | Sharpness of sculpted lock tips |
| `rough` | Tousle | Range `0..100` | `60` | Lock irregularity, layer kick, and organic surface breakup |
| `shine` | Highlights | Range `0..100` | `53` | Keratin sheen & rim-highlight responsiveness (`roughness` 0.48..0.90, zero clearcoat; `45..68` helps dark hair catch moonlight/rim light) |
| `seed` | Growth seed | Range `0..100` | `34` | Deterministic phase/strand variation seed |

#### Facial hair (2)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `beard` | Beard length | Range `0..100` | `0` | `0` = clean-shaven; `10..60` = trimmed to full jaw/cheek beard with stubble texture |
| `stache` | Moustache | Range `0..100` | `0` | `0` = none; `> 0` = sculpted double-curve moustache |

#### Procedural Coherent Hair Engine: 6 Foundational Bases & Types 1A–4C (Studio Extensions)
> **Strict JSON compatibility note:** `PapercraftCharacterSpec::normalize_strict` accepts ONLY the 167 fields above; when only those 167 sliders are provided, `hair_math.mjs` (`resolveHairParams`) automatically infers `hairBase` using exact thresholds: `length === 0` = bald; `length < 20` = `tapered_crop`; `curlType` index `>= 8` (`3c`–`4c`, i.e. `0.74*curl + 0.26*waves >= 77`) with `volume >= 58` and `length <= 68` = `textured_halo`; `length < 39` with `rough > 46` or `bangs > 48` = `layered_fringe`; otherwise `draped_flow`. Every base renders as a single `Hair` mesh combining a coherent sculpted crown/fade base mass with wider 3-vertex arched ribbon locks or chunky coil tufts (4.4k–28k vertices total) so silhouettes stay solid and shimmer-free at film resolution. When calling the JS Papercraft Studio (`character()` / `hairdo()`) directly (or via `hair_presets.mjs` / `hair_style`), you may also pass these optional continuous hair-architecture keys:

| Key | Type | Values / Range | Visual Effect |
|---|---|---|---|
| `hairBase` | String | `'draped_flow'`, `'textured_halo'`, `'gathered_updo'`, `'braided_tracks'`, `'tapered_crop'`, `'layered_fringe'` | Selects one of the 6 mathematical foundational hair architectures |
| `curlType` | String / Range | `'1a'`..`'4c'` (or `0..100`) | Type 1 straight (`1a–1c`), Type 2 S-waves (`2a–2c`), Type 3 3D super-helix ringlets (`3a–3c`), Type 4A spring coils, Type 4B Z-pattern crimps, Type 4C dense shrinkage micro-coil tufts |
| `partStyle` | String | `'side'`, `'center'`, `'zigzag'`, `'none'`, `'tracks'` | Analytic scalp parting repulsion line & shaded recessed part crease (no bald crown gaps) |
| `braidStyle` | String | `'cornrows'`, `'box_braids'`, `'twists'`, `'locs'` | Active when `hairBase: 'braided_tracks'` (true 3-strand sinusoidal Lissajous braids, 2-strand helical rope twists, or organic textured locs over crisp skin parting tracks) |
| `braidCount` | Integer | `4..60` | Number of cornrow tracks (`6..16`) or sectioned box braids / twists / locs (`34..60`) |
| `fadeHeight` | Range | `0..100` | Seamless vertex-blended `skin` -> stubble -> `hair` barber fade height (`35..65` recommended for `tapered_crop` 3C crops & 4C high-top fades) |
| `gatherCount` | Integer | `1` or `2` | Single ponytail / pineapple puff / bun (`1`) or twin afro puffs / space buns (`2`) for `gathered_updo` |
| `gatherHeight` | Range | `0..100` | Vertical elevation of tie attractors along cranium (`gathered_updo`) |
| `frizz` | Range | `0..100` | Restrained outer wispy locks & perimeter coil breakup (keep `<= 60` for clean film silhouettes) |
| `hairLayers` | Range | `0..100` | Crown-to-nape length graduation across layered tiers |
| `tieColor` | Color | `#RRGGBB` | Optional sculpted hairband wrap color (`gathered_updo`) |
| `cuffAccent` | Boolean | `true` / `false` | Optional subtle gold cuff rings on select braids (`braided_tracks`) |

**Ear visibility rule**: When `hairBase` is unset (strict 167-field mode), `head.mjs` keeps the legacy `length >= 43` ear-hide rule. When `hairBase` is explicitly set to `'gathered_updo'`, `'braided_tracks'`, `'tapered_crop'`, `'textured_halo'`, or `'layered_fringe'`, ears and earrings remain visible even for long braids or ponytails!

---

### 4. Outfit (26 parameters)

#### Top (11)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `shirt` | Fabric | Color `#RRGGBB` | `#ffad22` | Upper sweater/top fabric color |
| `shirt2` | Gradient end | Color `#RRGGBB` | `#ef672c` | Lower fabric gradient color |
| `gradient` | Gradient | Range `0..100` | `44` | Vertical blend strength from `shirt` to `shirt2` (`0` = solid) |
| `fit` | Oversize | Range `0..100` | `50` | Sweater waist, shoulder, and sleeve fullness |
| `hem` | Shirt length | Range `0..100` | `48` | Vertical sweater hem drop |
| `sleeve` | Sleeve length | Range `0..100` | `94` | `0..30` = short tee, `50..65` = 3/4 sleeve, `85..100` = full long sleeve |
| `collar` | Collar height | Range `0..100` | `35` | Neckline rib height (`70+` = turtleneck feel) |
| `stripe` | Cuff stripes | Range `0..100` | `66` | Double accent stripes near sleeve cuffs (`0` = none) |
| `hood` | Hood volume | Range `0..100` | `0` | `0` = crewneck; `> 0` = draped hoodie cowl + drawstrings |
| `zip` | Front zipper | Range `0..100` | `0` | `0` = pullover; `> 0` = full center zipper + pull (**must set `text: ""` and `emblem: 0`**) |
| `pocket` | Pouch pocket | Range `0..100` | `0` | `0` = none; `> 0` = front kangaroo pocket (shifts chest print slightly upward) |

#### Print (9)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `text` | Lettering | Text `<= 32` | `"SUN CLUB"` | Curved bold chest lettering (`""` = none; always `""` when `zip > 0`) |
| `ink` | Ink | Color `#RRGGBB` | `#512d31` | Lettering, pattern, sun stroke, and zipper color |
| `typeSize` | Text size | Range `0..100` | `60` | Chest lettering scale |
| `printY` | Placement | Range `0..100` | `48` | Vertical chest print placement |
| `emblem` | Sun graphic | Range `0..100` | `72` | Smiling sun badge size (`0` = off; always `0` when `zip > 0`) |
| `pattern` | Pattern coverage | Range `0..100` | `0` | All-over fabric stripe/dot opacity (`0` = plain) |
| `repeat` | Repeat density | Range `0..100` | `47` | Pattern repeat frequency |
| `angle` | Stripe angle | Range `0..100` | `50` | Pattern rotation (`50` = horizontal, `0`/`100` = vertical) |
| `dots` | Stripes to dots | Range `0..100` | `0` | `0` = stripes, `100` = polka dots |

#### Pants (6)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `pants` | Fabric | Color `#RRGGBB` | `#354d70` | Trousers, shorts, and skirt base color |
| `baggy` | Leg width | Range `0..100` | `52` | Trouser leg fullness |
| `shorts` | Shorten legs | Range `0..100` | `5` | `0..10` = full pants, `45..70` = shorts (overridden if `skirt > 0`) |
| `cuff` | Rolled cuffs | Range `0..100` | `46` | Turned-up cuff height (`0` = none; ignored if `skirt > 0`) |
| `skirt` | Skirt length | Range `0..100` | `0` | `0` = trousers/shorts; `25..85` = dynamic pleated skirt with leg-clear morphs |
| `flare` | Skirt flare | Range `0..100` | `55` | A-line hem flare width when `skirt > 0` |

---

### 5. Shoes (12 parameters)

#### Sneakers (9)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `shoe` | Uppers | Color `#RRGGBB` | `#fcf0d7` | Main sneaker upper color |
| `accent` | Panels | Color `#RRGGBB` | `#ed5937` | Heel/side trim & sock stripe color |
| `sole` | Soles | Color `#RRGGBB` | `#ffe7bf` | Midsole/outsole color |
| `feet` | Shoe size | Range `0..100` | `51` | Overall foot & shoe scale (`0.79 + 0.41 * p`) |
| `high` | High tops | Range `0..100` | `23` | Collar height (`0..25` = low-top, `60..90` = high-top/boot silhouette) |
| `soleHeight` | Sole thickness | Range `0..100` | `42` | Platform/sole thickness (affects `ankleH` and standing height) |
| `toeBox` | Toe roundness | Range `0..100` | `60` | Chunky rounded vs. sleek toe box |
| `trim` | Side stripes | Range `0..100` | `63` | Side panel stripe weight |
| `laces` | Lace count | Range `0..100` | `56` | Number/prominence of sneaker laces |

#### Socks (3)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `sock` | Socks | Color `#RRGGBB` | `#fff7dc` | Sock knit base color |
| `sockH` | Sock height | Range `0..100` | `51` | Sock rise up the calf (visible when `shorts > 15` or `skirt > 0`) |
| `sockBands` | Stripes | Range `0..100` | `72` | Athletic cuff band thickness (colored by `accent`) |

---

### 6. Acting (54 parameters — keep at `0` for neutral character sheets)

#### Head shape (2)
| Key | Label | Type | Default | Notes |
|---|---|---|---|---|
| `stretch` | Stretch | Range `0..100` | `0` | Static elastic head stretch bias (`+0.12 * p` in `motion.mjs`) |
| `squash` | Squash | Range `0..100` | `0` | Static elastic head squash bias (`-0.09 * p` in `motion.mjs`) |

#### 52 Apple ARKit Blend Shapes (all Range `0..100`, default `0`)
Performer-relative: `Left` = performer's left (`+X`), `Right` = performer's right (`-X`).
- **Jaw and tongue (5)**: `jawOpen`, `jawForward`, `jawLeft`, `jawRight`, `tongueOut`
- **Brows (5)**: `browInnerUp`, `browOuterUpLeft`, `browOuterUpRight`, `browDownLeft`, `browDownRight`
- **Lids (6)**: `eyeBlinkLeft`, `eyeBlinkRight`, `eyeSquintLeft`, `eyeSquintRight`, `eyeWideLeft`, `eyeWideRight`
- **Gaze (8)**: `eyeLookUpLeft`, `eyeLookUpRight`, `eyeLookDownLeft`, `eyeLookDownRight`, `eyeLookInLeft`, `eyeLookInRight`, `eyeLookOutLeft`, `eyeLookOutRight`
- **Cheeks and nose (5)**: `cheekPuff`, `cheekSquintLeft`, `cheekSquintRight`, `noseSneerLeft`, `noseSneerRight`
- **Smile and frown (10)**: `mouthSmileLeft`, `mouthSmileRight`, `mouthFrownLeft`, `mouthFrownRight`, `mouthDimpleLeft`, `mouthDimpleRight`, `mouthStretchLeft`, `mouthStretchRight`, `mouthPressLeft`, `mouthPressRight`
- **Speech (13)**: `mouthClose`, `mouthFunnel`, `mouthPucker`, `mouthLeft`, `mouthRight`, `mouthRollLower`, `mouthRollUpper`, `mouthShrugLower`, `mouthShrugUpper`, `mouthUpperUpLeft`, `mouthUpperUpRight`, `mouthLowerDownLeft`, `mouthLowerDownRight`

---

### 7. Motion (10 parameters)

#### Performance (6)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `speed` | Playback speed | Range `0..100` | `45` | Base tempo multiplier for built-in actions |
| `energy` | Energy | Range `0..100` | `56` | Amplitude multiplier (`0.36 + 1.08 * p`) for walk/dance/idle |
| `bounce` | Bounce | Range `0..100` | `50` | Vertical crouch/hop weight during locomotion & jump |
| `swing` | Arm swing | Range `0..100` | `55` | Arm counter-swing amplitude during Walk/Wave/Dance |
| `lean` | Forward lean | Range `0..100` | `49` | Resting chest pitch (`50` = upright, `> 55` = eager lean, `< 45` = laid back) |
| `nod` | Head movement | Range `0..100` | `44` | Expressive neck pitch amplitude |

#### Spontaneous gestures (4)
| Key | Label | Type | Default | Visual Effect |
|---|---|---|---|---|
| `chance` | Frequency | Range `0..100` | `44` | How frequently live idle glances/nods occur |
| `look` | Looking around | Range `0..100` | `56` | Horizontal gaze & head-turn curiosity range |
| `blink` | Blink rate | Range `0..100` | `50` | Natural live blink interval (`0` disables auto-blink) |
| `motionSeed` | Behavior seed | Range `0..100` | `31` | Deterministic seed for spontaneous gestures |

---

## Semantic-to-Slider Design Recipes

Use these starting patches (merged over studio defaults via `apply_patch`) and customize palette/hair to fit the story:

### 1. Expressive Warm Lead
Friendly, big-eyed protagonist who reads clearly in 9:16 medium and close-up shots.
```json
{
  "height": 46, "head": 62, "build": 46, "blush": 58, "freckles": 40,
  "eyeSize": 60, "lid": 72, "irisSize": 74, "lash": 46, "arch": 64, "browTilt": 56, "smile": 82,
  "length": 34, "volume": 64, "curl": 44, "sweep": 80, "bangs": 54, "shine": 62,
  "fit": 60, "sleeve": 86, "cuff": 56, "energy": 60, "look": 64
}
```

### 2. Stern Elder / Mentor
Grounded, composed authority figure with longer stature, heavier brows, and restrained motion.
```json
{
  "height": 74, "head": 44, "build": 52, "shoulders": 62, "legs": 60, "blush": 22, "freckles": 0,
  "width": 48, "jaw": 68, "chin": 62, "eyeSize": 44, "lid": 54, "brow": 72, "arch": 42, "browTilt": 36, "browY": 42,
  "bridge": 56, "tip": 50, "smile": 38, "open": 0, "frames": 48, "lens": 54, "square": 68,
  "hair": "#c5adf3", "length": 24, "volume": 50, "rough": 46, "beard": 42, "stache": 52,
  "zip": 68, "text": "", "emblem": 0, "collar": 60, "fit": 44, "cuff": 20,
  "speed": 34, "energy": 36, "bounce": 26, "nod": 34
}
```

### 3. Sporty Teen
Energetic, lean silhouette with cropped sleeves/shorts, high-top sneakers, hoodie, and bouncy motion.
```json
{
  "height": 52, "head": 56, "build": 38, "shoulders": 52, "legs": 58, "arms": 56, "armAngle": 30,
  "eyeSize": 56, "lid": 70, "brow": 52, "smile": 86, "freckles": 54,
  "length": 18, "volume": 66, "curl": 60, "rough": 74, "bangs": 40,
  "hood": 72, "pocket": 68, "sleeve": 34, "hem": 44, "text": "98", "emblem": 0,
  "shorts": 62, "baggy": 58, "cuff": 24, "high": 74, "sockH": 76, "sockBands": 84,
  "speed": 62, "energy": 76, "bounce": 74, "swing": 72
}
```

### 4. Quirky Inventor
Distinctive tall-or-compact asymmetric look with round glasses, wild tousled volume, and utilitarian zip layer.
```json
{
  "height": 68, "head": 52, "build": 36, "tilt": 58, "armAngle": 26,
  "eyeSize": 54, "brow": 60, "arch": 66, "bridge": 52, "tip": 56, "smile": 68,
  "frames": 64, "lens": 68, "square": 16,
  "length": 30, "volume": 80, "curl": 52, "waves": 68, "rough": 86, "seed": 77,
  "zip": 72, "text": "", "emblem": 0, "collar": 52, "sleeve": 78, "baggy": 46, "cuff": 50,
  "high": 58, "soleHeight": 54, "lean": 58, "look": 74
}
```

### 5. Cozy Bookshop Keeper
Soft, tactile knitwear look with ear-clearing bob, optional earrings, warm knit skirt or cuffed trousers, and gentle gestures.
```json
{
  "height": 42, "head": 60, "build": 50, "blush": 56, "freckles": 48,
  "earring": 46, "eyeSize": 58, "lid": 68, "irisSize": 72, "lash": 46, "smile": 80, "lip": 44,
  "length": 38, "volume": 62, "curl": 48, "waves": 52, "part": 30, "bangs": 56, "shine": 60,
  "fit": 68, "hem": 56, "sleeve": 90, "collar": 48, "stripe": 64,
  "skirt": 54, "flare": 62, "cuff": 0, "sockH": 68, "sockBands": 48,
  "speed": 40, "energy": 46, "bounce": 38, "look": 62
}
```

---

## Curated Palette Pairings

| Mood / Role | `skin` | `hair` | `shirt` -> `shirt2` | `ink` | `pants` | `shoe` / `accent` |
|---|---|---|---|---|---|---|
| **Golden Hour Lead** | `#e79b6a` | `#422631` | `#ffb937` -> `#fa674b` | `#392543` | `#273855` | `#fff4d8` / `#fa674b` |
| **Botanical Cozy** | `#cd8052` | `#201a24` | `#329b91` -> `#273855` | `#fff4d8` | `#392623` | `#fff4d8` / `#ffb937` |
| **Studio Pop Teen** | `#81452f` | `#201a24` | `#a489e7` -> `#4774cd` | `#fff4d8` | `#273855` | `#fff4d8` / `#f699b0` |
| **Warm Atelier Elder** | `#a86240` | `#c5adf3` | `#ffb937` -> `#d5894c` | `#392543` | `#273855` | `#273855` / `#ffb937` |
| **Pastel Dreamer** | `#ffdbbd` | `#ae5031` | `#f699b0` -> `#a489e7` | `#392543` | `#4774cd` | `#fff4d8` / `#329b91` |
| **Midnight Courier** | `#573021` | `#201a24` | `#273855` -> `#4774cd` | `#fff4d8` | `#352539` | `#fa674b` / `#ffb937` |
