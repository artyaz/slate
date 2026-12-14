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

## Branch & Contribution Workflow

- `development` is the active integration branch.
- Every Linear issue is implemented on its own branch created from `development` and merged back into `development` via pull request after automated checks and independent review pass.
- Do not commit directly to `main` or `development`.
