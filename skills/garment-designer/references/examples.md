# Annotated `slate-garment-v1` Valid Examples

## Example 1 — Layered Sheer Silk-Organza & Velvet Belted Mini Skirt
Demonstrates: combining contrasting real fabrics (`velvet` waistband + `silk_organza` crisp sheer upper skirt + `silk_chiffon` soft flowing ruffle tier), Base Cloth anchors, and `belt_buckle` hardware.

```json
{
  "format": "slate-garment-v1",
  "id": "example_organza_layered_skirt",
  "title": "Midnight Velvet & Sheer Silk-Organza Layered Mini Skirt",
  "slot": "bottom",
  "subcultureEra": "90s Ethereal Goth / Coquette",
  "undergarment": "boyshorts",
  "undergarmentColor": "#1c1824",
  "companionTopVBottom": 0.44,
  "showcaseBodies": ["petite_slim", "curvy_hourglass", "plus_soft"],
  "zones": {
    "waistband": { "label": "Velvet Waistband", "fabric": "velvet", "color": "#261b32" },
    "overlay":   { "label": "Crisp Sheer Organza Skirt", "fabric": "silk_organza", "color": "#7b66a8" },
    "flounce":   { "label": "Soft Chiffon Hem Ruffle", "fabric": "silk_chiffon", "color": "#8f79bd" },
    "hardware":  { "label": "Silver Waist Buckle", "fabric": "hardware_metal", "color": "#d6dce4" }
  },
  "anchors": {
    "sheerPanel":  { "zone": "overlay", "type": "pattern", "label": "Sheer Silk Field" },
    "ruffleTrim":  { "zone": "flounce", "type": "stripes", "vRange": [0.0, 0.22], "label": "Hem Trim" }
  },
  "pieces": [
    { "id": "wb", "kind": "waistband", "zone": "waistband", "rise": "high", "height": 0.068, "ruched": false },
    {
      "id": "base_skirt", "kind": "skirt", "zone": "overlay", "rise": "high", "length": 0.34,
      "fit": { "ease": 0.024, "flare": 0.16, "hipCling": 0.55 },
      "simulate": { "enabled": true, "steps": 48 }
    },
    {
      "id": "chiffon_flounce", "kind": "ruffle_tier", "zone": "flounce",
      "attachTo": "base_skirt", "attachV": 0.06, "drop": 0.14, "gather": 1.90, "flare": 0.15, "layer": 1,
      "simulate": { "enabled": true, "steps": 56 }
    }
  ],
  "attachments": [
    { "id": "belt", "kind": "belt_buckle", "rise": "high", "beltZone": "waistband", "buckleZone": "hardware" }
  ],
  "paint": {
    "overlay": [
      { "type": "gradient", "direction": "vertical", "stops": [[0, "#5e4a8c"], [1, "#9882c8"]] }
    ]
  }
}
```

## Example 2 — Structured Boned Denim Basque Corset
Demonstrates: structured non-stretch `denim`, sweetheart neckline + basque pointed hem, wide shoulder straps, metallic back zipper, and topstitched boning seam lines.

```json
{
  "format": "slate-garment-v1",
  "id": "example_denim_basque_corset",
  "title": "Structured Boned Indigo Denim Corset",
  "slot": "top",
  "subcultureEra": "Y2K Indie-Pop Denim Revival",
  "undergarment": "briefs",
  "companionRise": "low",
  "showcaseBodies": ["curvy_hourglass", "petite_slim", "plus_soft"],
  "zones": {
    "primary":  { "label": "Washed Indigo Denim", "fabric": "denim", "color": "#4c729c" },
    "trim":     { "label": "Denim Straps", "fabric": "denim", "color": "#476b94" },
    "hardware": { "label": "Silver Back Zipper", "fabric": "hardware_metal", "color": "#d2d7df" }
  },
  "anchors": {
    "boningGrid": { "zone": "primary", "type": "pattern", "label": "Boning Channels" },
    "frontPanel": { "zone": "primary", "type": "graphic", "uvBox": [0.40, 0.24, 0.60, 0.78], "label": "Center Panel" }
  },
  "pieces": [
    {
      "id": "corset_body", "kind": "bodice", "zone": "primary",
      "vBottom": 0.32, "hemShape": "basque_point", "hemParams": { "dip": 0.08, "sideRise": 0.06 },
      "neckline": "sweetheart", "neckDepth": 0.09,
      "fit": { "mode": "structured", "ease": 0.020, "bustBridge": 0.24, "waistBridge": 0.08 }
    }
  ],
  "attachments": [
    { "id": "straps", "kind": "strap", "zone": "trim", "sides": ["left", "right"], "width": 0.062, "shoulderInset": 0.46 },
    { "id": "back_zip", "kind": "zipper", "zone": "hardware", "side": "back", "vStart": 0.34, "vEnd": 0.74, "pullT": 0.94 }
  ],
  "paint": {
    "primary": [
      { "type": "weave", "style": "denim_twill", "color": "#4c729c", "color2": "#84a8ce", "accentColor": "#2b496b", "scale": 18 },
      {
        "type": "seam_lines",
        "color": "#e5be7c", "width": 0.004, "dashed": true, "fadeWidth": 0.022, "fadeColor": "#90b5db",
        "lines": [
          { "from": [0.50, 0.02], "to": [0.50, 0.96] },
          { "from": [0.42, 0.04], "to": [0.40, 0.98] },
          { "from": [0.58, 0.04], "to": [0.60, 0.98] },
          { "from": [0.33, 0.05], "to": [0.32, 0.94] },
          { "from": [0.67, 0.05], "to": [0.68, 0.94] }
        ]
      }
    ]
  }
}
```

## Example 3 — Wide-Leg Technical Nylon Cargo Track Pants (Bounded Outer Stripes & Shirred Waist)
Demonstrates: `cargo_nylon`, high shirred elastic waistband with horizontal stitching channels, simulated-cloth `cargo_pocket` wrapped forward onto front-outer thigh, outer-leg stripes starting strictly below the pocket (`sideFilter: "outer_leg"` + normal `[0,1]` UVs), and `outer_front_left` emblem motif.

```json
{
  "format": "slate-garment-v1",
  "id": "example_cargo_track_pants",
  "title": "Olive Technical Nylon Cargo 3-Stripe Wide Track Pants",
  "slot": "bottom",
  "subcultureEra": "2000s Terrace Athleisure / Street-Utility",
  "undergarment": "briefs",
  "companionTopVBottom": 0.45,
  "showcaseBodies": ["petite_slim", "curvy_hourglass", "plus_soft"],
  "zones": {
    "primary":   { "label": "Olive Cargo Nylon", "fabric": "cargo_nylon", "color": "#555c40" },
    "waistband": { "label": "Shirred Elastic Waistband", "fabric": "ribbed_knit", "color": "#4d5439" },
    "pockets":   { "label": "Bellows Cargo Pockets", "fabric": "cargo_nylon", "color": "#51583c" }
  },
  "anchors": {
    "outerStripes": { "zone": "primary", "type": "stripes", "sideFilter": "outer_leg", "uRange": [0.70, 0.80], "vRange": [0.0, 0.52], "label": "3 Outer Stripes" },
    "thighCrest":   { "zone": "primary", "type": "badge", "sideFilter": "outer_front_left", "uvBox": [0.60, 0.76, 0.76, 0.86], "label": "Trefoil Crest" },
    "shirredWaist": { "zone": "waistband", "type": "trim_guide", "uvBox": [0.30, 0.15, 0.70, 0.85], "label": "Shirred Elastic" }
  },
  "pieces": [
    {
      "id": "cargo_trousers", "kind": "trousers", "zone": "primary",
      "rise": "high", "length": 0.99, "baggy": 0.86, "flare": 0.04, "ease": 0.026,
      "waistband": { "height": 0.098, "ruched": true, "rucheDepth": 0.008, "zone": "waistband" },
      "simulate": { "enabled": true, "steps": 32 }
    }
  ],
  "attachments": [
    {
      "id": "thigh_pockets", "kind": "cargo_pocket", "zone": "pockets", "mount": "leg_outer",
      "sides": ["left", "right"], "vPos": 0.65, "width": 0.21, "height": 0.26, "depth": 0.048,
      "flapRatio": 0.34, "yawForward": 0.32, "zOffset": 0.008
    }
  ],
  "paint": {
    "primary": [
      { "type": "solid", "color": "#555c40" },
      { "type": "stripe_band", "orientation": "vertical", "sideFilter": "outer_leg", "uRange": [0.70, 0.80], "vRange": [0.0, 0.52], "count": 3, "color": "#f4f2ec", "gapRatio": 0.46 },
      { "type": "motif", "shape": "trefoil", "sideFilter": "outer_front_left", "u": 0.66, "v": 0.82, "size": 0.052, "color": "#f4f3ec", "cutColor": "#555c40" }
    ],
    "waistband": [
      { "type": "solid", "color": "#4d5439" },
      { "type": "weave", "style": "rib_lines", "color": "#4d5439", "accentColor": "#2e3322", "scale": 16 },
      { "type": "seam_lines", "color": "#2f3422", "width": 0.006, "dashed": false, "lines": [
        { "from": [0.0, 0.28], "to": [1.0, 0.28] },
        { "from": [0.0, 0.52], "to": [1.0, 0.52] },
        { "from": [0.0, 0.76], "to": [1.0, 0.76] }
      ]}
    ]
  }
}
```
