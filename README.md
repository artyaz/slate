# Slate

Slate is a local-first, modular Rust application built on Laravel Rust for producing short vertical (9:16) 3D films and explainers with synchronized sound.

## Core Principles

- **AI handles creative decisions; Rust enforces correctness, state, permissions, budgets, and recovery.**
- **Shared projects, isolated shorts:** Projects own reusable cast, voices, environments, props, styles, and versioned skills. Shorts pin revisions and apply local overrides without mutating the project directory or other shorts.
- **Untimed Chunk 0 + timed story chunks:** Setup resolves recurring identities without adding screen time. Story timing uses integer frame ranges `[start, end)` up to 300 seconds (7,200 frames at 24 fps).
- **Offline-first verification:** Domain logic, fixtures, and recovery paths run without paid model credentials. The default 3D backend is Slate's native Rust **Papercraft 3D engine** (`SLATE_RENDER_BACKEND=papercraft`, zero Blender required); external media binaries (FFmpeg, optional Blender) and live OpenAI-compatible AI providers sit behind port traits.

## Repository Structure

- `docs/foundations.md` — Baseline v0.1 decision record and product/architecture foundations.
- `docs/architecture/` — Rust module boundaries, integration contracts, data contracts, Papercraft engine guide (`papercraft-engine.md`), and ADRs.
- `docs/specs/` — Product specifications, unattended run policies, and orchestration work packets.
- `fixtures/` — Model-free reference storyboards and fixtures (*The Last Drop* and its companion explainer).
- `skills/` — Portable creative skill contract schemas and versioned skill packages (including `skills/papercraft-model/`).
- `viewer/papercraft/` — Static browser viewer (`index.html` + `generator.wasm`) for inspecting Papercraft `.glb` models and UV templates.
- `crates/slate-desktop/` (`slate-studio`) — Native macOS desktop filmmaking, Metal 3D rendering, precision timeline review, and multi-agent AI app built in Rust + GPUI + Apple Metal (`docs/architecture/macos-gpui-studio.md`).
- [FilmStage production and shot review](docs/architecture/film-production.md) covers Studio blocking, camera direction, facial performance, retakes, and video export.
- `benchmarks/` — Reproducible framework and local TTS evaluation harnesses.

## Build & Smoke Run

Fresh checkout (Rust toolchain on `PATH`; no credentials or network needed
beyond the first dependency fetch):

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo tree -p slate-domain   # must show zero external crates
SLATE_RUN_MODE=offline SLATE_STORAGE_DIR=/tmp/slate-smoke-test cargo run -p slate-app -- smoke
```

`smoke` prints a structured summary (`run_id`, `artifact_hash`,
`verified_frame_count=360`, `mode=offline`, `paid_calls=0`) and exits 0.
Missing or invalid settings fail non-zero and name the exact setting, for
example `missing required setting: SLATE_STORAGE_DIR` or
`missing required setting for live-capped mode: SLATE_PROVIDER_API_KEY`;
secret values are never printed. See `.env.example` for all settings.
Copying `.env.example` to `.env` (`cp .env.example .env`) configures the
app out of the box: `.env` is loaded automatically without overwriting
explicit environment variables. You can also export it explicitly with
`set -a; source .env; set +a` before running.
Use `--help` for CLI usage: `cargo run -p slate-app -- --help`.

Workspace layout: `crates/slate-domain` (pure, zero dependencies),
`crates/slate-ports`, `crates/slate-workflow`, `crates/slate-storage`,
`crates/slate-agents`, `crates/slate-media`, and `app/` (`slate-app`,
the Laravel Rust entry point). The standalone benchmark crate under
`benchmarks/agent-frameworks` is excluded from this workspace.

## Offline CI & Local Verification

Run the full offline gate locally with one command — the same command
GitHub Actions runs on every pull request and push to `main` /
`development` (`.github/workflows/ci.yml`), so local and CI cannot drift:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
./scripts/ci-offline.sh
```

No model credentials are needed: `SLATE_PROVIDER_API_KEY` must be unset
and `SLATE_RUN_MODE=offline`. The script (fail-fast) runs:

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace` (ignored tests excluded by default)
4. Hexagonal purity guard: `cargo tree -p slate-domain --edges normal`
   must list only `slate-domain` (zero external crates).
5. Offline app smoke test into a temporary directory (cleaned up on
   exit), run twice: `slate-app -- smoke` must exit 0 with
   `verified_frame_count=360`, `mode=offline`, `paid_calls=0`, and
   identical idempotent replay output.
6. JSON/contract gate: every `.json` fixture under `fixtures/`, `docs/`,
   and `skills/` must parse with no duplicate keys (a malformed fixture
   blocks acceptance), plus `cargo test` for the standalone
   `benchmarks/agent-frameworks` crate when its `Cargo.lock` is present.

Tests requiring real media binaries (`ffmpeg`, `blender` — the documented
`real-media` feature gated behind `#[ignore]`) or live model providers
(`live-capped` mode, run with `--ignored`) are separated from this default
offline job: they run manually only, never in the default PR CI gate.

## Branch & Contribution Workflow

- `development` is the active integration branch.
- Every Linear issue is implemented on its own branch created from `development` and merged back into `development` via pull request after automated checks and independent review pass.
- Do not commit directly to `main` or `development`.
