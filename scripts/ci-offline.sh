#!/usr/bin/env bash
# SLA-44: single source of truth for offline Rust checks.
#
# Run BOTH locally and by GitHub Actions (`.github/workflows/ci.yml`) so the
# local and CI commands are identical. The default job needs no model
# credentials and no network beyond dependency fetching/caching:
# formatting, linting, offline workspace tests, the hexagonal `slate-domain`
# purity guard, the offline application smoke test (run twice), JSON fixture
# validation, and the standalone benchmark crate tests.
#
# Tests requiring real media binaries (ffmpeg, blender; the documented
# `real-media` feature gated behind `#[ignore]`) or live model providers
# (`live-capped` mode, `--ignored`) are deliberately EXCLUDED here:
# `cargo test --workspace` skips ignored tests by default. Run those
# manually only; never add them to this script or the default PR job.

set -euo pipefail

# Resolve the repository root from this script's location so the script
# works from any working directory, locally and in CI alike.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

# Zero model credentials are required (or allowed) for the offline path.
unset SLATE_PROVIDER_API_KEY

# Temporary storage/log directories, always cleaned up on exit.
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/slate-ci-offline.XXXXXX")"
LOG_DIR="$(mktemp -d "${TMPDIR:-/tmp}/slate-ci-offline-logs.XXXXXX")"
cleanup() {
    rm -rf "${TMP_DIR}" "${LOG_DIR}"
}
trap cleanup EXIT

fail() {
    echo "ci-offline: ERROR: $*" >&2
    exit 1
}

echo "==> [1/6] Formatting: cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "==> [2/6] Linting: cargo clippy --workspace --all-targets -- -D warnings"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> [3/6] Offline workspace tests: cargo test --workspace"
# Ignored tests (real-media binaries, live providers) are excluded by
# default; do not pass --ignored here.
cargo test --workspace

echo "==> [4/6] Hexagonal purity guard: slate-domain must have no external crates"
domain_tree="$(cargo tree -p slate-domain --edges normal --prefix none)"
printf '%s\n' "${domain_tree}"
case "${domain_tree}" in
    "slate-domain "*) ;;
    *) fail "slate-domain purity guard: unexpected cargo tree output: ${domain_tree}" ;;
esac
domain_line_count="$(printf '%s\n' "${domain_tree}" | awk 'END { print NR }')"
if [ "${domain_line_count}" != "1" ]; then
    fail "slate-domain purity guard: expected exactly 1 crate (slate-domain only), got ${domain_line_count} lines"
fi

echo "==> [5/6] Application offline smoke test (run twice, idempotent replay)"
if [ -n "${SLATE_PROVIDER_API_KEY+x}" ]; then
    fail "SLATE_PROVIDER_API_KEY must be unset for the offline smoke test"
fi

run_smoke() {
    # $1 = stdout log, $2 = stderr log
    if ! env -u SLATE_PROVIDER_API_KEY \
            SLATE_RUN_MODE=offline \
            SLATE_STORAGE_DIR="${TMP_DIR}" \
            SLATE_DATABASE_PATH="${TMP_DIR}/slate.sqlite" \
            SLATE_ARTIFACTS_DIR="${TMP_DIR}/artifacts" \
            cargo run -p slate-app -- smoke >"$1" 2>"$2"; then
        cat "$2" >&2 || true
        fail "offline smoke test failed (see stderr above)"
    fi
    cat "$1"
    cat "$2" >&2 || true
}

run_smoke "${LOG_DIR}/smoke-first.out" "${LOG_DIR}/smoke-first.err"
run_smoke "${LOG_DIR}/smoke-second.out" "${LOG_DIR}/smoke-second.err"

for run in 1 2; do
    if [ "${run}" = "1" ]; then
        smoke_out="${LOG_DIR}/smoke-first.out"
    else
        smoke_out="${LOG_DIR}/smoke-second.out"
    fi
    grep -qx 'verified_frame_count=360' "${smoke_out}" \
        || fail "smoke run ${run}: expected verified_frame_count=360"
    grep -qx 'mode=offline' "${smoke_out}" \
        || fail "smoke run ${run}: expected mode=offline"
    grep -qx 'paid_calls=0' "${smoke_out}" \
        || fail "smoke run ${run}: expected paid_calls=0"
done

if ! cmp -s "${LOG_DIR}/smoke-first.out" "${LOG_DIR}/smoke-second.out"; then
    echo "ci-offline: first smoke output:" >&2
    cat "${LOG_DIR}/smoke-first.out" >&2 || true
    echo "ci-offline: second smoke output:" >&2
    cat "${LOG_DIR}/smoke-second.out" >&2 || true
    fail "smoke replay is not idempotent: outputs differ between runs"
fi
echo "ci-offline: smoke replay verified (identical outputs, paid_calls=0, no credentials)"

echo "==> [6/6] Benchmark & JSON/contract fixture gate"
command -v python3 >/dev/null 2>&1 || fail "python3 is required for JSON fixture validation"

python3 - <<'PY'
"""Parse-validate every repository JSON fixture.

Rejects both syntax errors and duplicate JSON keys (which the default
`json` parser silently overwrites). Covers fixtures/, docs/, and
skills/; a failing fixture must block acceptance.
"""

import json
import pathlib
import sys


def reject_duplicates(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON key: {key!r}")
        obj[key] = value
    return obj


def main():
    roots = ["fixtures", "docs", "skills"]
    files = []
    for root in roots:
        files.extend(pathlib.Path(root).rglob("*.json"))
    files = sorted(files)
    if not files:
        print("ci-offline: ERROR: no JSON fixtures found", file=sys.stderr)
        return 1
    failures = []
    for path in files:
        try:
            json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=reject_duplicates)
        except Exception as exc:  # syntax error or duplicate key
            failures.append(f"{path}: {exc}")
    if failures:
        for failure in failures:
            print(f"ci-offline: invalid JSON fixture: {failure}", file=sys.stderr)
        return 1
    print(f"ci-offline: validated {len(files)} JSON fixtures (syntax + duplicate keys)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
PY

# Standalone benchmark crate: excluded from the main workspace, with its own
# pinned Cargo.lock. Run its offline (fake-model) tests only when the lockfile
# is present so the pinned resolution is used; skip cleanly otherwise.
if [ -f "benchmarks/agent-frameworks/Cargo.toml" ] && [ -f "benchmarks/agent-frameworks/Cargo.lock" ]; then
    echo "==> Benchmark tests: cargo test --manifest-path benchmarks/agent-frameworks/Cargo.toml"
    cargo test --manifest-path benchmarks/agent-frameworks/Cargo.toml
else
    echo "ci-offline: benchmark crate or Cargo.lock not present; skipping benchmark tests"
fi

echo "ci-offline: all offline checks passed"
