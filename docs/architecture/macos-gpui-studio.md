# Slate Studio for macOS (GPUI + Apple Metal)

`crates/slate-desktop` (`slate-studio`) is a native macOS desktop filmmaking, 3D rendering, timeline review, and automated multi-agent studio built in Rust with **GPUI 0.3.0** and **Apple Metal (`wgpu`)** — zero Chromium, zero Electron, zero WebView.

## Architecture

- **Clean macOS-First Interface (`studio_app.rs`, `modals.rs`, `main.rs`)**:
  - Settings and project/scene actions live cleanly in the native macOS menu bar (`Slate Studio`, `File`, `Scene`, `Playback`) and focused modal sheets (`New Film Project`, `New Scene`, `Models & Endpoints`, `Film Projects`) instead of developer sidebars or tabs.
  - Main window stays focused on filmmaking: slim top film/scene bar (`Scene 1`, `Scene 2`, … `+ Scene`), full-width Metal video stage, unified timestamped comments directly below the video, and a clean precision timeline at the bottom.
- **Automated End-to-End Multi-Agent Pipeline (`backend.rs`, `viewer/papercraft/tools/studio-scene-pipeline.mjs`)**:
  - Creating a film or adding Scene N launches all Slate agents automatically in the background: Director, Character Designer, Garment Designer (top/bottom cloth patterns), 3D Hair Designer, Terrain Designer, Prop Generators & Critics, Continuity, Layout, Choreographer, Camera Operator (+ sightline coverage audit), and 52-channel ARKit Facial Acting Director.
  - Subsequent scenes (`Scene 2`, `Scene 3`, …) automatically preserve lead character identity, 3D hair, cloth wardrobe, and style continuity.
  - One-click **Revise Scene** feeds open timestamped review comments into an automated choreography, camera coverage, and facial acting revision pass.
  - Includes built-in **Models & Endpoints (`⌘,`)** presets with **Command Code · Muse Ember 1.1** (`https://api.commandcode.ai/provider/v1`, `meta/muse-ember-1.1`), OpenAI, OpenRouter, Ollama, and LM Studio, with masked API keys saved locally (`0600`).
- **Real Slate 3D Engine on Apple Metal (`metal_renderer.rs`, `viewer/papercraft/tools/metal-scene-bridge.mjs`)**:
  - Runs Slate's full procedural 3D character engine (8,005-vertex sculpted human portrait + 52 ARKit blend shapes, procedural 3D hair curls, pattern-compiled cloth-simulated wardrobe garments, sculpted anatomical body, articulated fingers & shoes, locomotion, braking stops, procedural terrain, water, and cinematography) headlessly with zero browser and streams world-space triangle buffers directly into `wgpu` (`Backends::METAL`) on macOS.
  - Pipes rendered BGRA frames straight into GPUI `RenderImage` for instant scrubbing and `ffmpeg` (`h264_videotoolbox` on macOS) for MP4 export.
- **Clean Precision Timeline & Unified Timestamped Review Comments (`timeline_view.rs`, `telemetry.rs`)**:
  - Rounded span tiles (`Shots`, `Camera`, `Cast & Blocking`, `Props`), dense expression micro-bars, interactive comment pins/spans, and an optional collapsible `Sound Mix` waveform strip.
  - Unified review comments panel directly under the video shows all comments together with clickable visual timestamp badges (`00:02.40 · f58`) that seek the video and timeline.

## Building & Running on macOS

```sh
# Development launch (Apple Metal UI + Apple Metal 3D renderer)
cargo run --release -p slate-desktop --bin slate-studio

# Package as a native macOS `.app` bundle (target/macos/Slate Studio.app)
./scripts/build-macos-app.sh
open "target/macos/Slate Studio.app"
```
