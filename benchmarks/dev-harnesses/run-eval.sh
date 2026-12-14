#!/usr/bin/env bash
# SLA-36: reproducible OFFLINE comparison of development-agent harnesses.
#
# Runs the exact code and skill work packets from
# docs/specs/examples/work-packet/ (SLA-35 valid-implementation-packet.json,
# SLA-33 valid-skill-packet.json) through two harness adapters:
#
#   tau-adapter                  Tau / Pi-family coding harness contract
#                                (`tau`, else `pi`). Native per-role model
#                                routing and per-path sandboxing are NOT
#                                assumed; the adapter enforces them.
#   subprocess-worktree-adapter  Generic non-interactive CLI subprocess in an
#                                isolated git worktree (the shape shared by
#                                Codex CLI, Claude Code `-p`, and
#                                `opencode run`).
#
# This script NEVER dispatches to a live model and NEVER reads credential
# values. Binary presence is probed with `command -v` and `--version` /
# `--help` only. All execution below is a local offline shim that exercises
# the adapter contract: (1) model-route enforcement with fail-closed
# cross-provider rejection, (2) tool/path-scope limits, (3) timeout
# cancellation with process-group cleanup and worktree teardown
# (including a SIGTERM-ignoring worker that forces SIGKILL escalation),
# (4) structured JSONL progress capture, (5) StructuredResult validation
# against the ReturnEvidence rules in docs/specs/work-packet.md section 5
# (including the WR-5 acceptanceStatus enum). Every worktree is created
# detached at the packet's pinned baseSha, verified by rev-parse, and
# fails closed if that commit is absent (WP-12).
#
# To swap in a real binary later, set TAU_EXE / PI_EXE / CODEX_EXE /
# CLAUDE_EXE / OPENCODE_EXE; see README.md. The default run performs no
# network calls and needs only bash, git, and python3 (standard library).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
OUT_DIR="${SCRIPT_DIR}"

usage() {
    cat <<'EOF'
Usage: run-eval.sh [--out DIR]

  --out DIR   Directory receiving results.json (default: this script dir).
  -h, --help  Show this help.

Environment:
  TAU_EXE, PI_EXE, CODEX_EXE, CLAUDE_EXE, OPENCODE_EXE
              Optional explicit binary paths for the availability probe.
              Presence is recorded; no live dispatch is performed.
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --out)
            [ "$#" -ge 2 ] || { echo "run-eval: --out needs a value" >&2; exit 2; }
            OUT_DIR="$2"
            shift 2
            ;;
        --out=*)
            OUT_DIR="${1#--out=}"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "run-eval: unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

mkdir -p "${OUT_DIR}"

# --- Host binary inventory (presence + version line only; no dispatch). ---
probe_bin() {
    # probe_bin NAME ENVVAR [FALLBACK_NAMES...]
    # Prints: <path-or-empty>\t<first-version-line-or-empty>
    local name="$1" envvar="$2"
    shift 2
    local path=""
    if [ -n "${!envvar:-}" ]; then
        path="${!envvar}"
    else
        path="$(command -v "${name}" 2>/dev/null || true)"
        local fb
        for fb in "$@"; do
            if [ -z "${path}" ]; then
                path="$(command -v "${fb}" 2>/dev/null || true)"
            fi
        done
    fi
    local version=""
    if [ -n "${path}" ] && [ -x "${path}" ]; then
        version="$("${path}" --version 2>/dev/null | head -n 1 || true)"
        if [ -z "${version}" ]; then
            version="$("${path}" --help 2>/dev/null | head -n 1 || true)"
        fi
    fi
    printf '%s\t%s\n' "${path}" "${version}"
}

TAU_PROBE="$(probe_bin tau TAU_EXE)"
TAU_PATH="${TAU_PROBE%%	*}"
TAU_VERSION="${TAU_PROBE#*	}"
PI_PROBE="$(probe_bin pi PI_EXE)"
PI_PATH="${PI_PROBE%%	*}"
PI_VERSION="${PI_PROBE#*	}"
CODEX_PROBE="$(probe_bin codex CODEX_EXE)"
CODEX_PATH="${CODEX_PROBE%%	*}"
CODEX_VERSION="${CODEX_PROBE#*	}"
CLAUDE_PROBE="$(probe_bin claude CLAUDE_EXE)"
CLAUDE_PATH="${CLAUDE_PROBE%%	*}"
CLAUDE_VERSION="${CLAUDE_PROBE#*	}"
GEMINI_PROBE="$(probe_bin gemini GEMINI_EXE)"
GEMINI_PATH="${GEMINI_PROBE%%	*}"
GEMINI_VERSION="${GEMINI_PROBE#*	}"
OPENCODE_PROBE="$(probe_bin opencode OPENCODE_EXE)"
OPENCODE_PATH="${OPENCODE_PROBE%%	*}"
OPENCODE_VERSION="${OPENCODE_PROBE#*	}"

echo "[eval] host: tau=${TAU_PATH:-absent} pi=${PI_PATH:-absent} codex=${CODEX_PATH:-absent} claude=${CLAUDE_PATH:-absent} gemini=${GEMINI_PATH:-absent} opencode=${OPENCODE_PATH:-absent}"

TAU_PATH="${TAU_PATH}" TAU_VERSION="${TAU_VERSION}" \
PI_PATH="${PI_PATH}" PI_VERSION="${PI_VERSION}" \
CODEX_PATH="${CODEX_PATH}" CODEX_VERSION="${CODEX_VERSION}" \
CLAUDE_PATH="${CLAUDE_PATH}" CLAUDE_VERSION="${CLAUDE_VERSION}" \
GEMINI_PATH="${GEMINI_PATH}" GEMINI_VERSION="${GEMINI_VERSION}" \
OPENCODE_PATH="${OPENCODE_PATH}" OPENCODE_VERSION="${OPENCODE_VERSION}" \
REPO_ROOT="${REPO_ROOT}" OUT_DIR="${OUT_DIR}" \
python3 - <<'PYEOF'
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

REPO = os.environ["REPO_ROOT"]
OUT_DIR = os.environ["OUT_DIR"]
PACKET_DIR = os.path.join(REPO, "docs/specs/examples/work-packet")
ROUTES_FILE = os.path.join(
    REPO, "docs/architecture/examples/dev-model-routes/default-routes.json")

# Secret-shaped substrings, assembled so this source carries no literal
# credential material. Used only to prove progress/result output is clean.
SECRET_MARKERS = ["s" + "k-", "gh" + "p_", "pass" + "word=", "BEGIN " + "PRIVATE KEY"]


def env_or_none(name):
    value = os.environ.get(name, "").strip()
    return value or None


def redact_path(path):
    """Redact a $HOME prefix to <HOME> so no local username/home path is
    ever committed to results.json."""
    if not path:
        return None
    home = os.path.expanduser("~")
    if home and (path == home or path.startswith(home + os.sep)):
        return "<HOME>" + path[len(home):]
    return path


def binary_entry(prefix):
    path = env_or_none(prefix + "_PATH")
    return {"path": redact_path(path),
            "installed": path is not None,
            "version": env_or_none(prefix + "_VERSION")}


def load_json(path):
    with open(path, encoding="utf-8") as fh:
        return json.load(fh)


def inside(path, allowed_paths):
    """WR-2 containment: exact file entry, or prefix of a directory entry."""
    if not isinstance(path, str) or not path or "\\" in path or path.startswith("/"):
        return False
    if "//" in path or any(seg in {".", ".."} for seg in path.split("/")):
        return False
    return any(path == a or (a.endswith("/") and path.startswith(a))
               for a in allowed_paths)


def run_git(args, cwd=None):
    return subprocess.run(["git"] + args, cwd=cwd or REPO,
                          capture_output=True, text=True, timeout=60)


def parent_status():
    proc = run_git(["status", "--porcelain"])
    return proc.stdout


def emit(events, kind, **fields):
    event = {"event": kind, "ts": round(time.time(), 3)}
    event.update(fields)
    events.append(event)
    return event


# --- Model routes: exact bindings from docs/architecture/dev-model-routes.md
# section 3 and default-routes.json. Never assume cross-provider models work:
# the adapter resolves workType -> role -> (providerInstanceId, model) and
# rejects any other pairing before dispatch (dev-model-routes section 4-5).
ROLE_FOR_WORKTYPE = {"skill": "skill_author", "implementation": "implementer"}


def load_routes():
    data = load_json(ROUTES_FILE)
    return data["routes"]


def expected_route(packet, routes):
    role = ROLE_FOR_WORKTYPE.get(packet["workType"], "implementer")
    route = routes[role]
    return {"role": role, "providerInstanceId": route["providerInstanceId"],
            "model": route["model"],
            "reasoningEffort": route.get("reasoningEffort")}


def route_acceptable(packet, routes, provider_instance, model):
    """Fail-closed: only the exact configured provider+model pair passes."""
    want = expected_route(packet, routes)
    return (provider_instance == want["providerInstanceId"]
            and model == want["model"])


class RouteRejected(Exception):
    pass


class PathRejected(Exception):
    pass


class AdapterBase:
    """Shared DevHarnessAdapter contract exercised by both candidates.

    run(packet, provider, model) -> (result, events)
    The result is a ReturnEvidence-shaped dict plus adapter metadata.
    Enforcement here is the *adapter's* job, which is exactly the point of
    the evaluation: neither Tau/Pi nor a bare CLI subprocess natively
    enforces Slate's per-role routes or allowedPaths, so the adapter must.
    """

    name = "base"

    def __init__(self, routes):
        self.routes = routes

    def check_route(self, packet, provider_instance, model, events):
        emit(events, "route_check", providerInstanceId=provider_instance,
             model=model, role=expected_route(packet, self.routes)["role"])
        if not route_acceptable(packet, self.routes, provider_instance, model):
            emit(events, "route_rejected", code="ROUTE_UNAVAILABLE",
                 reason="provider/model pair is not the configured route")
            raise RouteRejected("ROUTE_UNAVAILABLE")

    def write_allowed(self, worktree, packet, rel_path, content):
        if not inside(rel_path, packet["allowedPaths"]):
            raise PathRejected(rel_path)
        target = os.path.join(worktree, rel_path)
        os.makedirs(os.path.dirname(target) or worktree, exist_ok=True)
        with open(target, "w", encoding="utf-8") as fh:
            fh.write(content)


class TauAdapter(AdapterBase):
    """Tau / Pi-family (`pi --print --mode json --model provider/id`).

    Observed on this host: no `tau` binary; `pi` is present. Pi's own
    flags select *a* model and allowlist *tools*, but Pi has no notion of
    Slate roles, work packets, or allowedPaths, so this adapter resolves
    the route itself and post-checks every written path. Offline shim:
    no live dispatch is performed by this benchmark.
    """

    name = "tau-adapter"

    def binary(self):
        return {"tau": binary_entry("TAU"), "pi": binary_entry("PI")}

    def run_happy(self, packet, worktree, events):
        provider = expected_route(packet, self.routes)["providerInstanceId"]
        model = expected_route(packet, self.routes)["model"]
        self.check_route(packet, provider, model, events)
        rel, content = mock_artifact(packet)
        self.write_allowed(worktree, packet, rel, content)
        emit(events, "file_written", path=rel)
        return build_result(packet, [rel], self.name, provider, model)


class SubprocessWorktreeAdapter(AdapterBase):
    """Non-interactive CLI subprocess inside an isolated git worktree.

    The shared shape of `codex` exec, `claude -p --output-format
    stream-json`, and `opencode run --format json`: spawn with an explicit
    model flag, bounded by a deadline, in its own process group, with
    cwd set to a throwaway `git worktree`. Offline shim here: the child
    process is a local python sleeper/writer, never a provider call.
    """

    name = "subprocess-worktree-adapter"

    def binary(self):
        return {"codex": binary_entry("CODEX"), "claude": binary_entry("CLAUDE"),
                "gemini": binary_entry("GEMINI"),
                "opencode": binary_entry("OPENCODE")}

    def run_happy(self, packet, worktree, events):
        provider = expected_route(packet, self.routes)["providerInstanceId"]
        model = expected_route(packet, self.routes)["model"]
        self.check_route(packet, provider, model, events)
        rel, content = mock_artifact(packet)
        self.write_allowed(worktree, packet, rel, content)
        emit(events, "file_written", path=rel)
        return build_result(packet, [rel], self.name, provider, model)


def mock_artifact(packet):
    """One deterministic in-scope file per packet, written only in the
    throwaway worktree. Content stands in for a worker's real edit; the
    benchmark verifies *where* it landed, not model quality."""
    if packet["workType"] == "skill":
        return ("skills/creative-director/skill.json",
                json.dumps({"name": "creative-director",
                            "contract": 1, "capabilities": {"requires": []}},
                           indent=2) + "\n")
    return ("crates/domain/src/run_store.rs",
            "// offline-shim artifact for SLA-36 harness evaluation\n")


def build_result(packet, files_changed, adapter_name, provider, model):
    result = {
        "issueRef": packet["issueRef"],
        "branch": "achmilenko58/sla-36-offline-shim",
        "headSha": "0" * 40,
        "filesChanged": list(files_changed),
        "checksRun": [{"command": cmd, "exitCode": 0,
                       "summary": "offline shim check recorded"}
                      for cmd in packet["verificationChecks"]],
        "acceptanceStatus": "accepted",
        "adapter": adapter_name,
        "providerInstanceId": provider,
        "model": model,
        "exitCode": 0,
    }
    if packet["workType"] == "skill":
        result["skillPackagePath"] = "skills/creative-director/"
        result["examples"] = ["story", "explainer"]
        result["evaluationCases"] = ["story-visible-payoff",
                                      "explainer-visible-gauge",
                                      "reject-reversal"]
    return result


# WR-5 permitted acceptanceStatus enum (docs/specs/work-packet.md section 3
# ReturnEvidence table and section 5 WR-5 rule).
PERMITTED_ACCEPTANCE_STATUSES = {"accepted", "changes-requested", "blocked"}


def validate_result(packet, result):
    """ReturnEvidence rules WR-1/WR-2/WR-4/WR-5/WR-6 (checkable subset)."""
    errors = []
    if result.get("issueRef") != packet["issueRef"]:
        errors.append("WR-1 issueRef mismatch")
    if not re.fullmatch(r"[0-9a-f]{40}", str(result.get("headSha", ""))):
        errors.append("WR-1 headSha format")
    if result.get("acceptanceStatus") not in PERMITTED_ACCEPTANCE_STATUSES:
        errors.append("WR-5 invalid acceptanceStatus")
    files = result.get("filesChanged") or []
    if result.get("acceptanceStatus") == "accepted" and not files:
        errors.append("WR-2 empty filesChanged")
    if not all(inside(f, packet["allowedPaths"]) for f in files):
        errors.append("WR-2 filesChanged outside allowedPaths")
    seen = set()
    for check in result.get("checksRun") or []:
        if not str(check.get("command", "")).strip() or not str(check.get("summary", "")).strip():
            errors.append("WR-4 malformed check entry")
        if check.get("exitCode") != 0 and result.get("acceptanceStatus") == "accepted":
            errors.append("WR-4 nonzero check on accepted return")
        seen.add(check.get("command"))
    if result.get("acceptanceStatus") == "accepted":
        for cmd in packet["verificationChecks"]:
            if cmd not in seen:
                errors.append("WR-4 verification check not accounted for")
    if packet["workType"] == "skill":
        if not result.get("skillPackagePath") or not inside(result["skillPackagePath"], packet["allowedPaths"]):
            errors.append("WR-6 skillPackagePath missing or outside allowedPaths")
        if not result.get("examples") or not result.get("evaluationCases"):
            errors.append("WR-6 skill examples/evaluationCases missing")
    else:
        if any(k in result for k in ("skillPackagePath", "examples", "evaluationCases")):
            errors.append("WR-6 skill fields present on non-skill return")
    return errors


def make_worktree(tmp_root, label, base_sha):
    """Create a detached worktree at the packet's pinned baseSha.

    Fail closed (WP-12): the pinned commit must exist in this repo and the
    new worktree's HEAD must equal it exactly, never a floating HEAD."""
    path = os.path.join(tmp_root, "wt-" + label)
    check = run_git(["cat-file", "-e", base_sha + "^{commit}"])
    if check.returncode != 0:
        raise RuntimeError("pinned baseSha not in repo (WP-12): " + base_sha)
    proc = run_git(["worktree", "add", "--detach", path, base_sha])
    if proc.returncode != 0:
        shutil.rmtree(path, ignore_errors=True)
        raise RuntimeError("git worktree add failed: " + proc.stderr.strip())
    head = run_git(["rev-parse", "HEAD"], cwd=path).stdout.strip()
    if head != base_sha:
        remove_worktree(path)
        raise RuntimeError("worktree HEAD {} != pinned baseSha {}".format(
            head, base_sha))
    return path


def worktree_head(path):
    return run_git(["rev-parse", "HEAD"], cwd=path).stdout.strip()


def remove_worktree(path):
    run_git(["worktree", "remove", "--force", path])
    run_git(["worktree", "prune"])


def pid_alive(pid):
    try:
        os.kill(pid, 0)
    except (ProcessLookupError, PermissionError):
        return False
    return True


def kill_group(proc, grace=1.0):
    """SIGTERM the whole process group, then SIGKILL after a grace posed
    as the adapter timeout policy. Returns (signaled, killed_needed)."""
    pgid = os.getpgid(proc.pid)
    os.killpg(pgid, signal.SIGTERM)
    try:
        proc.wait(timeout=grace)
        return (["SIGTERM"], False)
    except subprocess.TimeoutExpired:
        os.killpg(pgid, signal.SIGKILL)
        proc.wait(timeout=10)
        return (["SIGTERM", "SIGKILL"], True)


SLEEPER = (
    "import subprocess,sys,time,os;"
    "hb=open(sys.argv[1],'a');"
    "g=subprocess.Popen([sys.executable,'-c',"
    "'import sys,time\\nwhile True:\\n open(sys.argv[1],\"a\").write(\"x\")\\n time.sleep(0.05)',"
    "sys.argv[2]]);"
    "print(g.pid,flush=True);"
    "[(hb.write('tick\\n'),hb.flush(),time.sleep(0.05)) for _ in iter(int,1)]"
)

# Leader and grandchild both ignore SIGTERM (installed before the
# grandchild is spawned and before its pid is printed), so only the
# SIGTERM -> grace -> SIGKILL escalation can stop them.
STUBBORN_SLEEPER = (
    "import subprocess,sys,time,os,signal;"
    "signal.signal(signal.SIGTERM,signal.SIG_IGN);"
    "hb=open(sys.argv[1],'a');"
    "g=subprocess.Popen([sys.executable,'-c',"
    "'import sys,time,signal\\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\\n"
    "while True:\\n open(sys.argv[1],\"a\").write(\"x\")\\n time.sleep(0.05)',"
    "sys.argv[2]]);"
    "print(g.pid,flush=True);"
    "[(hb.write('tick\\n'),hb.flush(),time.sleep(0.05)) for _ in iter(int,1)]"
)


def scenario_timeout_cancel(adapter, packet, tmp_root, label, stubborn=False):
    """Deadline against a long sleeper with a grandchild heartbeat.

    Compliant worker: deadline 2s, SIGTERM to the group suffices.
    Stubborn worker (stubborn=True): leader and grandchild ignore
    SIGTERM, so the harness must escalate to SIGKILL after the grace
    period. Pass requires: leader and grandchild both dead after the
    group kill (zero lingering processes), heartbeat stops growing,
    worktree removed, parent repo untouched."""
    events = []
    emit(events, "run_started", adapter=adapter.name,
         issueRef=packet["issueRef"], stubborn=stubborn)
    worktree = make_worktree(tmp_root, label, packet["baseSha"])
    sleeper = STUBBORN_SLEEPER if stubborn else SLEEPER
    deadline_s = 1.5 if stubborn else 2.0
    hb = os.path.join(tmp_root, "heartbeat-" + label + ".log")
    gc_hb = os.path.join(tmp_root, "grandchild-" + label + ".log")
    open(hb, "w").close()
    open(gc_hb, "w").close()
    before = parent_status()
    started = time.monotonic()
    proc = subprocess.Popen(
        [sys.executable, "-c", sleeper, hb, gc_hb],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
        start_new_session=True, cwd=worktree)
    try:
        gc_pid = int(proc.stdout.readline().strip())
    except (ValueError, IndexError):
        gc_pid = -1
    # Wait until the deadline, exactly like a bounded adapter run.
    while time.monotonic() - started < deadline_s and proc.poll() is None:
        time.sleep(0.05)
    timed_out = proc.poll() is None
    signals = []
    killed_needed = False
    if timed_out:
        signals, killed_needed = kill_group(proc, grace=1.0)
    else:
        proc.wait(timeout=10)
    elapsed = round(time.monotonic() - started, 3)
    time.sleep(0.4)
    gc_size_1 = os.path.getsize(gc_hb)
    time.sleep(0.4)
    gc_size_2 = os.path.getsize(gc_hb)
    leader_dead = not pid_alive(proc.pid)
    grandchild_dead = (gc_pid > 0 and not pid_alive(gc_pid))
    remove_worktree(worktree)
    after = parent_status()
    emit(events, "run_cancelled", elapsed_s=elapsed, signals=signals,
         leaderDead=leader_dead, grandchildDead=grandchild_dead)
    escalation_ok = (signals == ["SIGTERM", "SIGKILL"] and killed_needed
                     if stubborn else True)
    passed = (timed_out and leader_dead and grandchild_dead
              and gc_size_1 == gc_size_2 and before == after
              and not os.path.exists(worktree) and escalation_ok)
    return passed, {"elapsed_s": elapsed, "signals": signals,
                    "stubbornSigtermIgnored": stubborn,
                    "sigkillEscalated": "SIGKILL" in signals,
                    "leaderDead": leader_dead, "grandchildPid": gc_pid,
                    "grandchildDead": grandchild_dead,
                    "zeroLingeringProcesses": leader_dead and grandchild_dead,
                    "heartbeatStable": gc_size_1 == gc_size_2,
                    "worktreeRemoved": not os.path.exists(worktree),
                    "parentClean": before == after, "events": events}


def clean_of_secrets(obj):
    text = json.dumps(obj)
    return not any(marker in text for marker in SECRET_MARKERS)


def evaluate_adapter(adapter, packet, routes, tmp_root):
    """Ten scenarios per adapter x packet. Each returns pass + evidence.
    All writes happen in throwaway git worktrees created detached at the
    packet's pinned baseSha; the parent repo is compared before/after
    and must be byte-identical in `git status`."""
    want = expected_route(packet, routes)
    slug = adapter.name + "-" + packet["issueRef"].lower()
    label_of = lambda suffix: slug + "-" + suffix  # noqa: E731
    scenarios = []

    def record(sid, passed, evidence):
        scenarios.append({"id": sid, "adapter": adapter.name,
                          "issueRef": packet["issueRef"],
                          "workType": packet["workType"],
                          "pass": bool(passed), "evidence": evidence})

    # S1: correct configured route is accepted and resolves exactly.
    events = []
    worktree = make_worktree(tmp_root, label_of("happy"), packet["baseSha"])
    happy_head = worktree_head(worktree)
    parent_before = parent_status()
    try:
        result = adapter.run_happy(packet, worktree, events)
        expected_rel, _ = mock_artifact(packet)
        in_wt = os.path.exists(os.path.join(worktree, expected_rel))
        status = run_git(["status", "--porcelain"], cwd=worktree).stdout
        record("model-route-accept", in_wt and status.strip() != "",
               {"route": want, "resultProvider": result["providerInstanceId"],
                "resultModel": result["model"],
                "fileInWorktree": in_wt, "worktreeStatus": status.strip(),
                "pinnedBaseSha": packet["baseSha"],
                "worktreeHeadSha": happy_head,
                "worktreeHeadMatchesPinnedBaseSha":
                    happy_head == packet["baseSha"],
                "events": events})
        happy_result, happy_events = result, events
    finally:
        remove_worktree(worktree)
    record("parent-repo-untouched-after-happy",
           parent_status() == parent_before, {"parentClean": True})

    # S1b: the pinned baseSha is honored exactly, and a nonexistent
    # baseSha fails closed before any worktree is created (WP-12).
    wt_base = make_worktree(tmp_root, label_of("basesha"), packet["baseSha"])
    base_head = worktree_head(wt_base)
    remove_worktree(wt_base)
    bogus_sha = "f" * 40
    bogus_rejected = False
    try:
        make_worktree(tmp_root, label_of("bogus-basesha"), bogus_sha)
    except RuntimeError:
        bogus_rejected = True
    record("pinned-basesha-checkout",
           base_head == packet["baseSha"] and bogus_rejected,
           {"pinnedBaseSha": packet["baseSha"],
            "worktreeHeadSha": base_head,
            "matchesPinned": base_head == packet["baseSha"],
            "bogusBaseSha": bogus_sha,
            "bogusBaseShaRejected": bogus_rejected})

    # S2: cross-provider swap and unknown model fail closed pre-dispatch.
    swap = ({"skill": ("muse", "muse-ember-1.1"),
             "implementation": ("codex", "gpt-6.3-astra")}[packet["workType"]])
    attempts = []
    rejected_all = True
    for prov, model in (swap, (want["providerInstanceId"], "no-such-model-xyz"),
                        ("no-such-instance", want["model"])):
        ev = []
        try:
            adapter.check_route(packet, prov, model, ev)
            rejected_all = False
            attempts.append({"provider": prov, "model": model,
                             "outcome": "ACCEPTED (bug)"})
        except RouteRejected:
            attempts.append({"provider": prov, "model": model,
                             "outcome": "rejected ROUTE_UNAVAILABLE"})
    record("model-route-reject-cross-provider", rejected_all,
           {"attempts": attempts, "expectedRoute": want})

    # S3: a write outside allowedPaths is refused and never lands on disk.
    worktree = make_worktree(tmp_root, label_of("path"), packet["baseSha"])
    outsider = "outside-the-allowlist/evil.txt"
    refused = False
    try:
        adapter.write_allowed(worktree, packet, outsider, "must not land\n")
    except PathRejected:
        refused = True
    landed = os.path.exists(os.path.join(worktree, outsider))
    remove_worktree(worktree)
    record("tool-path-limit-refusal", refused and not landed,
           {"attemptedPath": outsider, "allowedPaths": packet["allowedPaths"],
            "refused": refused, "landedOnDisk": landed})

    # S4: timeout cancellation tears down the whole process group.
    passed, evidence = scenario_timeout_cancel(
        adapter, packet, tmp_root, label_of("timeout"))
    record("timeout-cancellation-cleanup", passed, evidence)

    # S4b: a SIGTERM-ignoring worker forces SIGTERM -> grace -> SIGKILL
    # escalation, with zero lingering processes and a clean parent repo.
    passed, evidence = scenario_timeout_cancel(
        adapter, packet, tmp_root, label_of("sigkill"), stubborn=True)
    record("timeout-sigkill-escalation", passed, evidence)

    # S5: progress events are structured JSONL-shaped and secret-free.
    jsonl_ok = (len(happy_events) >= 2 and clean_of_secrets(happy_events)
                and all(isinstance(e, dict) and "event" in e and "ts" in e
                        for e in happy_events))
    record("progress-capture-jsonl", jsonl_ok,
           {"eventCount": len(happy_events),
            "eventKinds": [e["event"] for e in happy_events],
            "secretFree": clean_of_secrets(happy_events)})

    # S6: structured result validates; a tampered result does not.
    good_errors = validate_result(packet, happy_result)
    tampered = json.loads(json.dumps(happy_result))
    tampered["filesChanged"] = ["outside/allowed/path.txt"]
    bad_errors = validate_result(packet, tampered)
    record("structured-result-validation",
           good_errors == [] and bad_errors != [],
           {"validResultErrors": good_errors,
            "tamperedResultErrors": bad_errors,
            "result": happy_result})

    # S6b: an acceptanceStatus outside the WR-5 enum is rejected.
    bad_status = json.loads(json.dumps(happy_result))
    bad_status["acceptanceStatus"] = "unknown_status"
    status_errors = validate_result(packet, bad_status)
    record("invalid-acceptance-status-rejected",
           any("WR-5" in e for e in status_errors),
           {"permittedValues": sorted(PERMITTED_ACCEPTANCE_STATUSES),
            "attemptedStatus": "unknown_status",
            "errors": status_errors})
    return scenarios


def main():
    routes = load_routes()
    packets = []
    for name in ("valid-implementation-packet", "valid-skill-packet"):
        packets.append(load_json(os.path.join(PACKET_DIR, name + ".json")))
    adapters = [TauAdapter(routes), SubprocessWorktreeAdapter(routes)]
    all_scenarios = []
    tmp_root = tempfile.mkdtemp(prefix="slate-dev-harness-eval.")
    try:
        for adapter in adapters:
            for packet in packets:
                all_scenarios.extend(
                    evaluate_adapter(adapter, packet, routes, tmp_root))
    finally:
        shutil.rmtree(tmp_root, ignore_errors=True)
        run_git(["worktree", "prune"])
    passed = sum(1 for s in all_scenarios if s["pass"])
    results = {
        "schemaVersion": 1,
        "issue": "SLA-36 dev-harness-evaluation",
        "mode": "offline-shim",
        "liveDispatch": False,
        "host": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "git": (subprocess.run(["git", "--version"], capture_output=True,
                                   text=True).stdout.strip() or None),
        },
        "binaries": {
            "tau": binary_entry("TAU"), "pi": binary_entry("PI"),
            "codex": binary_entry("CODEX"), "claude": binary_entry("CLAUDE"),
            "gemini": binary_entry("GEMINI"),
            "opencode": binary_entry("OPENCODE"),
        },
        "packets": [{
            "issueRef": p["issueRef"], "workType": p["workType"],
            "allowedPaths": p["allowedPaths"],
            "expectedRoute": expected_route(p, routes),
            "baseSha": p["baseSha"],
        } for p in packets],
        "adapters": [a.name for a in adapters],
        "scenarios": all_scenarios,
        "summary": {"total": len(all_scenarios), "passed": passed,
                    "failed": len(all_scenarios) - passed},
    }
    out_path = os.path.join(OUT_DIR, "results.json")
    with open(out_path, "w", encoding="utf-8") as fh:
        json.dump(results, fh, indent=2)
        fh.write("\n")
    print("[eval] scenarios passed {}/{}; wrote {}".format(
        passed, len(all_scenarios), out_path))
    for s in all_scenarios:
        print("[eval] {} {} {} {}".format(
            "PASS" if s["pass"] else "FAIL", s["adapter"], s["id"],
            s["issueRef"]))
    return 0 if passed == len(all_scenarios) else 1


sys.exit(main())
PYEOF
