# Slate

Slate is a local-first, modular Rust application built on Laravel Rust for producing short vertical (9:16) 3D films and explainers with synchronized sound.

## Core Principles

- **AI handles creative decisions; Rust enforces correctness, state, permissions, budgets, and recovery.**
- **Shared projects, isolated shorts:** Projects own reusable cast, voices, environments, props, styles, and versioned skills. Shorts pin revisions and apply local overrides without mutating the project directory or other shorts.
- **Untimed Chunk 0 + timed story chunks:** Setup resolves recurring identities without adding screen time. Story timing uses integer frame ranges `[start, end)` up to 300 seconds (7,200 frames at 24 fps).
- **Offline-first verification:** Domain logic, fixtures, and recovery paths run without paid model credentials. Real media binaries (Blender, FFmpeg) and live model providers sit behind port traits.

## Repository Structure

- `docs/foundations.md` — Baseline v0.1 decision record and product/architecture foundations.
- `docs/architecture/` — Rust module boundaries, integration contracts, data contracts, and ADRs.
- `docs/specs/` — Product specifications, unattended run policies, and orchestration work packets.
- `fixtures/` — Model-free reference storyboards and fixtures (*The Last Drop* and its companion explainer).
- `skills/` — Portable creative skill contract schemas and versioned skill packages.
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

## Branch & Contribution Workflow

- `development` is the active integration branch.
- Every Linear issue is implemented on its own branch created from `development` and merged back into `development` via pull request after automated checks and independent review pass.
- Do not commit directly to `main` or `development`.
