# Papercraft 3D Engine & OpenAI-Compatible AI Studio

Slate uses a native Rust **Papercraft 3D engine** (`crates/slate-media/src/papercraft/`) as its default 3D modeling, animation, and rendering backend (`SLATE_RENDER_BACKEND=papercraft`), eliminating the external Blender binary requirement for props, characters, environments, and animations.

## 1. Architecture Fit

All hexagonal dependency boundaries from [rust-modules.md](./rust-modules.md) are preserved:

- **`slate-domain`**: Unchanged (zero external crates).
- **`slate-media::papercraft`**: Pure Rust (`#![forbid(unsafe_code)]`) engine integrating `papercraft-gen`:
  - `spec.rs`: Declarative `PapercraftSpec` (`oval`, `capsule`, `loft`, `box`, `cylinder`, `card`, `leaf`, `petal`, `pot`, `soil`, `stem`, `head`, `center`, `joint`), UV palette, rigid hierarchies, local flex morphs (`Lift`, `Drop`, `Close`), and custom/automatic animation clips.
  - `mesh.rs`: Procedural folded-paper geometry, flex morph deformation, and YXZ forward kinematics evaluator.
  - `template.rs`: 1024×1024 UV template + grain-textured paper proof PNG generator and pure-Rust PNG encoder/decoder (`miniz_oxide`).
  - `glb.rs`: glTF 2.0 binary (`.glb`) exporter with embedded texture, morph targets, and animations.
  - `scene.rs`: Multi-asset `PapercraftScene` composer (environments + props + characters + lights + 9:16 camera + transform tracks), `compile_shot_to_papercraft_scene` (`slate.shot.v1` -> `PapercraftScene`), and 3-view orthographic silhouette analyzer.
  - `renderer.rs`: Native Z-buffered 3D perspective & orthographic renderer implementing `slate_ports::Renderer` and `FrameRangeRenderer` (zero Blender).
- **`slate-agents`**:
  - `openai_llm.rs`: Real `OpenAiCompatibleLlm` implementing `adk_core::Llm` over `<endpoint>/chat/completions` (supporting tool calling, multimodal inline image inputs, structured JSON mode, usage metering, rate-limit classification, and optional `/images/generations` texture painting). Works with OpenAI, OpenRouter, Ollama, vLLM, LM Studio, LiteLLM, Groq, DeepSeek, etc.
  - `papercraft_agents.rs`: Multi-agent `PapercraftStudio` orchestrating:
    1. **Designer Sub-Agent** (`papercraft-designer`): compares silhouettes, sets proportions, pivots, support points, focal point, and motion beats.
    2. **Builder Agent** (`papercraft-builder`): generates raw `PapercraftSpec` JSON with a bounded Rust validation & repair loop.
    3. **Independent Critic Sub-Agent** (`papercraft-critic`): fresh session with real 3-view orthographic geometry measurements from Rust; triggers bounded revision on blocking findings.
    4. **Scene Director Sub-Agent** (`papercraft-scene-director`): composes environments, props, and animated characters into a 9:16 `PapercraftScene`.
    - Also exposes `DesignSubAgentTool` and `CriticSubAgentTool` as ADK-Rust `Tool`s for coordinator tool-calling delegation.
- **`slate-app`**:
  - Loads `.env` / environment configuration for any OpenAI-compatible endpoint (`SLATE_PROVIDER_ENDPOINT`, `SLATE_PROVIDER_MODEL`, `SLATE_PROVIDER_API_KEY`, per-subagent model overrides).
  - Exposes `slate-app papercraft <template|paper|pack|render|generate|compose>`.

## 2. Connecting an OpenAI-Compatible Endpoint

Copy `.env.example` to `.env` and set:

```sh
SLATE_RUN_MODE=live-capped
SLATE_STORAGE_DIR=./storage
SLATE_RENDER_BACKEND=papercraft
SLATE_PROVIDER_ENDPOINT=https://api.openai.com/v1   # or http://127.0.0.1:11434/v1 for local Ollama/vLLM
SLATE_PROVIDER_MODEL=gpt-4.1-mini
SLATE_PROVIDER_API_KEY=sk-...                       # omit for local loopback servers
# Optional per-subagent models:
# SLATE_SUBAGENT_DESIGNER_MODEL=gpt-4.1-mini
# SLATE_SUBAGENT_CRITIC_MODEL=gpt-4.1
# SLATE_SUBAGENT_SCENE_MODEL=gpt-4.1-mini
```

## 3. CLI Examples

```sh
# 1) Generate an animated prop/character/environment using AI + Designer/Critic sub-agents:
cargo run -p slate-app -- papercraft generate \
  --kind character \
  --prompt "A curious origami fox holding a brass paper lantern" \
  --output ./out/fox

# 2) Compose multiple generated assets (environment + props + characters) into an animated 9:16 scene and render frames:
cargo run -p slate-app -- papercraft compose \
  --prompt "The origami fox steps into a moonlit paper greenhouse and waves at the potted flowers" \
  --assets ./out \
  --output ./out/scene_01 \
  --frames 0:48 \
  --render

# 3) Render any Papercraft spec or scene offline (zero AI, zero Blender):
cargo run -p slate-app -- papercraft render skills/papercraft-model/examples/plant_spec.json \
  --output ./out/plant_frames --frames 0:24 --clip Bloom_Open --review-sheet
```

For character animation, model selection, camera and terrain review, and timed WebM export, see [FilmStage production and shot review](film-production.md).
