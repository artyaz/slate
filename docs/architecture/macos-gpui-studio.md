# Slate Studio for macOS (GPUI + Apple Metal)

`crates/slate-desktop` (`slate-studio`) is a native macOS desktop filmmaking, 3D rendering, timeline review, and multi-agent AI application built in pure Rust with **GPUI 0.3.0** and **Apple Metal (`wgpu`)** — zero Chromium, zero Electron, zero WebView.

## Architecture

- **Shared Slate Backend In-Process + Embedded Laravel Rust Server**:
  - Boots `slate_app::web_studio::StudioState` directly inside the macOS app (loading `.env`, `storage/studio/projects.json`, and `storage/studio/ai_config.json`) and serves the full Laravel Rust REST API on `127.0.0.1:8795` in the background.
  - All AI model & endpoint configuration (provider presets for OpenAI, OpenRouter, Command Code / Muse Ember, local Ollama, LM Studio, custom OpenAI-compatible endpoints, masked API key saved with `0600` permissions, and all 6 per-subagent model overrides) lives directly inside the **Models & Endpoints** tab.
- **Native Apple Metal 3D Frame Renderer (`metal_renderer.rs`)**:
  - Uses `wgpu` with `Backends::METAL` on macOS (`Depth32Float` + WGSL filmic matte-paper lighting + atmospheric fog + ACES tone-mapping) to render `MovieDocument` sequences directly into tightly packed `BGRA` buffers for zero-reencode GPUI `RenderImage` presentation.
  - Renders full sequences directly to RAM cache for instant 60–120fps scrubbing and pipes rendered BGRA frames straight to `ffmpeg` (`h264_videotoolbox` on macOS) with zero intermediate JPEG files.
  - Falls back automatically to a pure-Rust Z-buffered software rasterizer on headless Linux CI hosts without a GPU adapter.
- **Precision Multi-Track Timeline & Stacked Telemetry Graphs (`timeline_view.rs`, `telemetry.rs`)**:
  - Zoomable timecode ruler (`MM:SS.mmm`) with interactive scrubbing and colored review comment pin/span markers.
  - Collapsible multi-track swimlanes with rounded span tiles (`Shots & Cuts`, `Camera Setups`, `Actor Blocking`, `Props & Rig Clips`, `Dialogue & Voice`) and dense packed micro-bars (`ARKit Facial Beats`).
  - Bottom Metal-rendered vector area & stroke graphs (`Sound & Sidechain Mix`, `Performance & ARKit Acting`, `Camera Velocity & Cuts`, `Metal Render Frame Time`) with filter pills and synchronized playhead hairline.
- **Unified Timestamped Review Comments (`studio_app.rs`, `/api/projects/{project_id}/movies/{movie_id}/comments`)**:
  - Every comment posted under the video is automatically anchored to the current playhead timestamp (or a user-marked frame span `frame..=end_frame`) and persisted to `projects.json`.
  - All comments for the movie appear together in one unified, filterable stream (`All` / `Open` / `Resolved`), each carrying a clickable visual timestamp badge that seeks the video & timeline playhead, while illuminating live whenever the playhead passes near its timestamp.
  - One-click **Send Open Notes to AI Director** feeds all unresolved timestamped notes straight into Slate's AI Direction suite.

## Building & Running on macOS

```sh
# Development launch (Apple Metal UI + Apple Metal 3D renderer)
cargo run --release -p slate-desktop --bin slate-studio

# Package as a native macOS `.app` bundle (target/macos/Slate Studio.app)
./scripts/build-macos-app.sh
open "target/macos/Slate Studio.app"
```
