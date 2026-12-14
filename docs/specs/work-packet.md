# Work packet and return evidence contract (SLA-30)

**Status · v1.** This document is the formal handoff contract between the
Development Orchestrator and a development worker. It is a development-process
contract, not a production runtime type: the orchestrator is not part of the
Slate binary (see `docs/foundations.md` §2). The normative machine-readable
schema for `WorkPacket` is
[`work-packet.v1.schema.json`](examples/work-packet/work-packet.v1.schema.json).
Validated examples live beside it in `docs/specs/examples/work-packet/`.

A handoff fails closed. A packet that fails pre-dispatch validation (Section 4)
is rejected before any worker is spawned. Evidence that fails return
validation (Section 5) is not accepted, however plausible its prose reads.

## 1. Lifecycle

1. The orchestrator assembles a `WorkPacket` for one Linear issue, pinned to
   the base commit the worker branches from. That commit is recorded in the
   required `baseSha` field (Section 2) so return validation can recompute
   the changed-file set against a fixed diff base (WR-3).
2. The orchestrator runs pre-dispatch validation (Section 4). Any rejection
   stops dispatch; the packet is fixed and re-validated, never spawned as-is.
3. The worker works only inside `allowedPaths`, on its issue branch, and
   returns one `ReturnEvidence` object (Section 3).
4. The orchestrator independently verifies the evidence (Section 5): it
   recomputes the changed-file set from git, re-checks `allowedPaths`
   containment, and confirms the claimed checks. `ReturnEvidence` is a worker
   claim, not self-approval. Acceptance and merging still follow the
   repository workflow: automated checks and independent review pass before a
   pull request merges into `development` (see `README.md`).

## 2. `WorkPacket`

All fields are required. Unknown fields are rejected
(`additionalProperties: false` in the v1 schema), so a misspelled field name
fails validation instead of being silently ignored.

| Field | Type | Constraints |
| -- | -- | -- |
| `issueRef` | string | Linear ID matching `^[A-Z][A-Z0-9]{1,9}-[0-9]+$`, e.g. `SLA-35`. |
| `workType` | string enum | One of `architecture`, `research`, `implementation`, `skill`, `integration`, `evaluation`, `testing`, `documentation`, `creative`. |
| `objective` | string | Specific outcome, at least 20 characters. Vague objectives are rejected by rule WP-6. |
| `baseSha` | string | Full 40-hex lowercase commit SHA matching `^[0-9a-f]{40}$`, pinned to the commit from which the worker worktree is created (rule WP-12). This is the fixed diff base for rule WR-3. |
| `relevantContracts` | string[] | At least 1 entry. Pinned file or document references, format `<repo-relative path>@<full 40-hex commit>` (rule WP-8). The path may contain spaces; line-break characters are rejected. |
| `allowedPaths` | string[] | At least 1 entry. Strict allowlist of writable paths; literal paths only, no wildcards (rules WP-3, WP-4). |
| `prerequisites` | object[] | Each entry is `{issueRef, status, evidence}` with `status` exactly `resolved` and non-empty `evidence` naming the resolution. May be empty only when the packet declares no blockers. |
| `verificationChecks` | string[] | At least 1 entry. Each entry is an exact command or an exact acceptance check the worker and orchestrator can run verbatim. |
| `acceptanceCriteria` | string[] | At least 1 entry. Each entry is one testable completion condition. |
| `outOfScope` | string[] | At least 1 entry. Explicit non-goals that bound the work. |

### Path semantics

`allowedPaths` entries are repository-relative **literal** paths:

- An entry ending in `/` names a directory: every file under that directory
  subtree is allowed.
- Any other entry names one exact file.
- Entries use `/` separators only. Any entry containing a backslash (`\\`)
  or a Windows drive prefix (`^[A-Za-z]:`, with either separator after the
  colon) is rejected, so both `C:\outside\` and `C:/outside/` are rejected
  by the schema and by WP-4 (Section 4).
- Wildcards are not part of v1. List each writable file, or the containing
  directory, explicitly. This is deliberate: containment of `filesChanged`
  (Section 5) is then a plain string-prefix check the orchestrator can
  recompute from `git diff --no-renames --name-only`, with no glob semantics
  to dispute.

`relevantContracts` pins a path to a commit so the worker and the orchestrator
read the same revision. The pin is the treeish the packet was issued against,
for example `docs/foundations.md@2571a0bd9b6c704b0c6c6675c44e1c1d5935cd0c`.

`baseSha` pins the commit from which the worker worktree is created. It is the
fixed diff base for return validation: because the packet carries it,
`<packet.baseSha>..<evidence.headSha>` stays defined even if `development`
advances after dispatch (WR-3). At return, `baseSha` must be an ancestor of
`headSha`.

The `baseSha` and the pinned `relevantContracts` commit used in the packet
examples (`2571a0bd9b6c704b0c6c6675c44e1c1d5935cd0c`) are the actual initial
commit of this repository, not a nonexistent placeholder: that commit exists
in a full checkout, so the WP-8 and WP-12 `git cat-file -e` checks pass
against it. By contrast, `ReturnEvidence.headSha` in the example evidence
files is illustrative only (see Section 3).

## 3. `ReturnEvidence`

The `WorkPacket` schema validates packets only. `ReturnEvidence` has no
separate schema file in v1; this section is its normative shape, and the
orchestrator applies Section 5 to every return.

| Field | Type | Constraints |
| -- | -- | -- |
| `issueRef` | string | Must equal the packet `issueRef`. |
| `branch` | string | The worker branch carrying the work, e.g. `achmilenko58/sla-35-<slug>`. |
| `headSha` | string | Full 40-hex commit the evidence describes (`git rev-parse HEAD` at return). |
| `filesChanged` | string[] | Repo-relative paths changed, as reported by `git diff --no-renames --name-only <packet.baseSha>..<evidence.headSha>`: a rename contributes both its deleted source path and its added destination path. Every entry, including both sides of any rename, must be inside `allowedPaths` (Section 5). |
| `checksRun` | object[] | Each entry is `{command, exitCode, summary}`: the exact command run, its integer exit code, and a one-line outcome summary. |
| `acceptanceStatus` | string enum | `accepted` (worker claims every criterion is met), `changes-requested`, or `blocked`. |
| `skillPackagePath` | string | **Required iff `workType == "skill"`.** Path of the delivered skill package. Absent otherwise. |
| `examples` | string[] | **Required iff `workType == "skill"`**, at least 1 entry (example IDs or paths shipped with the package). Absent otherwise. |
| `evaluationCases` | string[] | **Required iff `workType == "skill"`**, at least 1 entry (evaluation case IDs). Absent otherwise. |

`acceptanceStatus: "accepted"` is the worker's claim that all
`acceptanceCriteria` are met and every `verificationChecks` command passed.
It never merges anything by itself; the orchestrator still verifies and
reviews (Section 1, step 4).

The packet examples' `baseSha` and pinned `relevantContracts` commit
(`2571a0bd9b6c704b0c6c6675c44e1c1d5935cd0c`) are the actual initial commit of
this repository, not placeholders: they exist in a full checkout and pass the
WP-8 and WP-12 `git cat-file -e` checks. By contrast, `ReturnEvidence.headSha`
in the example evidence files is illustrative only. Real evidence must carry
the actual `headSha` of the returned branch.

## 4. Pre-dispatch validation

The orchestrator must reject the packet **before spawning any worker** if any
rule below fails. The JSON Schema enforces WP-1 to WP-5 and the schema parts
of WP-4, WP-6, WP-9, and WP-12 noted in the table; the remaining checks are
semantic checks the orchestrator applies after schema validation. Both layers
are part of pre-dispatch validation: passing the schema alone is not
dispatchable.

| Rule | Rejects when | Layer |
| -- | -- | -- |
| WP-1 | The packet is not valid JSON, fails `work-packet.v1.schema.json`, omits any required field, or carries an unknown field. | Schema |
| WP-2 | `issueRef` does not match the Linear pattern, or `workType` is outside the enum. | Schema |
| WP-3 | `allowedPaths` is missing or empty. A packet with nowhere it may write cannot be dispatched. | Schema (`minItems: 1`) |
| WP-4 | Any `allowedPaths` entry is a wildcard or root path: it contains `*`, or equals `.`, `./`, `/`, or `**`, or is an absolute path, or contains a `..` segment, or contains a backslash (`\\`), or has a Windows drive prefix (`^[A-Za-z]:`). Both Windows forms are rejected, so `C:\outside\` (backslash separator) and `C:/outside/` (forward-slash separator) fail WP-4 in both the schema and the semantic validator: the schema main pattern excludes `\\` and its `not.anyOf` carries `{"pattern": "^[A-Za-z]:"}` and `{"pattern": "\\\\"}`, and the Section 7 validator rejects any entry containing `\` or matching `^[A-Za-z]:`. The schema `not.anyOf` also carries `{"pattern": "^/"}`, `{"pattern": "(^|/)\\.\\.(/|$)"}`, `{"pattern": "(^|/)\\.(/|$)"}`, and `{"pattern": "//"}`, so absolute paths (`/etc/`), parent-traversal and current-directory segments (`../outside/`, `docs/../etc`, `./docs/`), and empty segments (`docs//file.md`) are rejected at the JSON Schema stage as well as by the semantic WP-4 and WP-7 checks. v1 allows literal POSIX-style repository-relative file and directory paths only. | Schema + semantic |
| WP-5 | `acceptanceCriteria` is missing or empty, or `verificationChecks` is missing or empty. Work with no stated completion condition or no runnable check cannot be dispatched. | Schema (`minItems: 1`) |
| WP-6 | **Ambiguous scope.** The `objective` is under 20 characters (schema `minLength`), matches a generic-filler pattern with no specific object or outcome (for example `Do some work on this.`, `Fix stuff`, `Make improvements`, `Improve things.`), or names no concrete artifact, contract, path, or behaviour/deliverable, or `outOfScope` is empty so the work has no stated boundary. The concrete requirement is not satisfied by a bare generic action verb alone (for example `add` or `fix` with no concrete noun): the objective must name a concrete artifact, deliverable, contract, path, or identifier, such as a file path, a crate, module, trait, schema, contract, skill, fixture, endpoint, command, or test, or an issue ID. WP-6 combines these schema/length and `outOfScope` deliverable-boundary checks with automated heuristic checks (generic-filler pattern matching plus a concrete-signal requirement); it is not an exact-string blocklist, so paraphrases of a vague objective are rejected too. | Schema + semantic |
| WP-7 | Any `allowedPaths` entry is empty, duplicated, contains whitespace or a `//` or `.` segment, or escapes the repository (`..` or a leading `/`). | Semantic |
| WP-8 | Any `relevantContracts` entry is not a pinned reference of the form `<path>@<40-hex commit>`, or the pinned path does not exist at that commit. Floating references are rejected so the worker reads the revision the orchestrator intended. The path part may contain spaces, which the schema pattern allows, but it must contain no line-break characters (`\r`, `\n`, U+2028, or U+2029), which the schema `not` pattern and the single-line guard reject; the schema pattern and this rule therefore accept exactly the same pinned references. | Schema + semantic |
| WP-9 | Any `prerequisites` entry has a `status` other than `resolved`, an empty `evidence`, or an `issueRef` that does not match the Linear pattern. Unresolved blockers are never dispatched around. | Schema + semantic |
| WP-10 | Any `acceptanceCriteria`, `verificationChecks`, `relevantContracts`, or `outOfScope` entry is empty or a duplicate of another entry in the same list. | Semantic |
| WP-11 | `workType` is `skill` but `allowedPaths` contains no directory entry (ending `/`) under which a skill package could be delivered. | Semantic |
| WP-12 | `baseSha` is missing or is not a full 40-hex lowercase commit SHA, or is not an existing commit in the repository (`git cat-file -e <baseSha>^{commit}`). Without a pinned base commit, WR-3 has no defined diff base if the base branch advances after dispatch. | Schema + semantic |

A rejection names the rule IDs that failed. The orchestrator fixes the packet
and re-runs the whole validation; it does not spawn a worker on a rejected
packet and sort the scope out afterwards.

## 5. Return validation

Applied to every `ReturnEvidence`, paired with its packet by `issueRef`:

| Rule | Requirement |
| -- | -- |
| WR-1 | `issueRef` equals the packet `issueRef`; `branch` is non-empty; `headSha` is a full 40-hex SHA and equals the tip of `branch` as recomputed by the orchestrator. |
| WR-2 | `filesChanged` is non-empty for an `accepted` return, and every entry lies inside `allowedPaths`: the entry equals a file entry, or starts with a directory entry (including its trailing `/`). Wildcard entries in the packet were already rejected by WP-4, so this check needs no glob logic. |
| WR-3 | The orchestrator recomputes the changed set with `git diff --no-renames --name-only <packet.baseSha>..<evidence.headSha>` and requires it to equal `filesChanged` (as a set), where `filesChanged` is defined by that same `--no-renames` output. Rename detection is disabled so that a rename out of, or into, `allowedPaths` reports both the deleted source path and the added destination path instead of eliding them into one rename entry; each of those paths must then lie inside `allowedPaths` under WR-2, so deleting an out-of-scope file by renaming it into an allowed path (or renaming an allowed file out of scope) is caught. `packet.baseSha` is the required `baseSha` field pinned at dispatch, so the diff base stays fixed even if `development` advances; `git merge-base --is-ancestor <packet.baseSha> <evidence.headSha>` must also succeed, so `baseSha` is an ancestor of `headSha`. Undisclosed changes are a rejection, not a warning. |
| WR-4 | Every `checksRun` entry carries a non-empty `command`, an integer `exitCode`, and a non-empty `summary`. For `accepted`, every entry has `exitCode` 0 and every packet `verificationChecks` command is accounted for in `checksRun`. |
| WR-5 | `acceptanceStatus` is one of `accepted`, `changes-requested`, `blocked`. `accepted` requires WR-2 to WR-4 to pass; a `blocked` return must say what blocks it in the relevant `summary` fields. |
| WR-6 | If the packet `workType` is `skill`, `skillPackagePath`, `examples`, and `evaluationCases` are all present and non-empty, and `skillPackagePath` lies inside `allowedPaths`. If `workType` is not `skill`, none of the three fields is present. |

## 6. Examples

All examples are in `docs/specs/examples/work-packet/`. Packet and evidence
examples pair by `issueRef` (`SLA-35` implementation, `SLA-33` skill).

| File | Expected result |
| -- | -- |
| `valid-implementation-packet.json` | Passes schema and WP-1 to WP-12. |
| `valid-implementation-evidence.json` | Passes WR-1 (the `issueRef` equality and ID/SHA format checks), WR-2, WR-4, WR-5, and WR-6 against the implementation packet (the checkable rules for an illustrative return); both `filesChanged` entries are exact allowlisted files. The WR-1 branch-tip equality check and WR-3 git-diff recomputation apply to real returns only. |
| `valid-skill-packet.json` | Passes schema and WP-1 to WP-12, including WP-11 (directory allowlist entry for the package). |
| `valid-skill-evidence.json` | Passes WR-1 (the `issueRef` equality and ID/SHA format checks), WR-2, WR-4, WR-5, and WR-6 against the skill packet (same WR-1 branch-tip and WR-3 caveat as above); carries `skillPackagePath`, `examples`, and `evaluationCases` as WR-6 requires. Case IDs mirror `docs/foundations.md` §4. |
| `invalid-ambiguous-scope.json` | **Rejected before dispatch.** Fails WP-4 (`allowedPaths: ["**"]` is a wildcard root), WP-6 (`objective` is the generic 15-character phrase `Improve things.` and `outOfScope` is empty). |
| `invalid-missing-acceptance.json` | **Rejected before dispatch.** Fails WP-1 and WP-5: the required `acceptanceCriteria` field is absent. Every other field is valid, so this is the only defect. |
| `work-packet.v1.schema.json` | JSON Schema (draft 2020-12) for `WorkPacket`. |

## 7. Validating the examples

Every JSON file must parse, and each example must produce the result in
Section 6. Parse check (no dependencies):

```sh
python3 -m json.tool docs/specs/examples/work-packet/work-packet.v1.schema.json > /dev/null
python3 -m json.tool docs/specs/examples/work-packet/valid-implementation-packet.json > /dev/null
python3 -m json.tool docs/specs/examples/work-packet/valid-implementation-evidence.json > /dev/null
python3 -m json.tool docs/specs/examples/work-packet/valid-skill-packet.json > /dev/null
python3 -m json.tool docs/specs/examples/work-packet/valid-skill-evidence.json > /dev/null
python3 -m json.tool docs/specs/examples/work-packet/invalid-ambiguous-scope.json > /dev/null
python3 -m json.tool docs/specs/examples/work-packet/invalid-missing-acceptance.json > /dev/null
```

Schema and semantic check, where a `jsonschema` library is available.
Schema validation (`Draft202012Validator`) enforces WP-1 to WP-5 and the
shape parts of WP-4, WP-6, WP-9, and WP-12. Semantic validation then applies
WP-6 to WP-12, which no schema can fully express: generic objectives (WP-6
combines the schema length and `outOfScope` deliverable-boundary checks with
automated semantic heuristics — generic-filler patterns and a concrete
artifact/deliverable/contract/path noun or identifier signal, never a bare
generic action verb such as `add` or `fix` alone — so vague paraphrases are
rejected, not only exact example phrases),
path hygiene (WP-4, WP-7), pinned `relevantContracts` paths that exist at the
pinned commit (WP-8), unresolved prerequisites (WP-9), empty or duplicate
list entries (WP-10), the skill directory allowlist entry (WP-11), and
`baseSha` format and existence as a commit (WP-12). A packet is dispatchable
only when both layers pass.

`semantic_errors(p, check_git_objects: bool = True)` carries an optional
`check_git_objects` parameter (default `True`). The repository-dependent Git
object checks are exactly the `git cat-file -e` calls in WP-8 (pinned path at
the pinned commit) and WP-12 (`baseSha` exists as a commit); every other
check is pure syntax or semantics and needs no repository. Pass
`check_git_objects=False` to run only the pure checks, cleanly separated from
the Git object checks, in a shallow clone or an isolated environment where
the pinned objects may be absent. Run with `check_git_objects=True` (the
default, as the snippet below does) in a full repository checkout, where the
examples' `baseSha` and pinned contract commit
`2571a0bd9b6c704b0c6c6675c44e1c1d5935cd0c` — the actual initial commit of this
repository — exist. The examples' illustrative `ReturnEvidence.headSha`
values are not Git-checked here (see Sections 3 and 6).

```sh
python3 - <<'PY'
import json, re, subprocess
from pathlib import PurePosixPath
from jsonschema import Draft202012Validator

SHA40 = re.compile(r"\A[0-9a-f]{40}\Z")
ISSUE = re.compile(r"\A[A-Z][A-Z0-9]{1,9}-[0-9]+\Z")


def _single_line(val):
    return isinstance(val, str) and not any(ch in val for ch in "\r\n\u2028\u2029")
# WP-6 heuristics (not an exact-string blocklist): generic filler verbs or
# phrases with no concrete object, plus a positive concrete-signal check.
# CONCRETE requires a concrete artifact/deliverable/contract/path noun or
# identifier (a path, a file name, an issue ID, or a noun such as crate,
# module, trait, schema, contract, skill, fixture, endpoint, command, or
# test); a bare generic action verb such as "add" or "fix" never matches.
GENERIC = re.compile(
    r"\b(do some work|do the work|work on (this|it)"
    r"|fix (stuff|things|the code|it)|improve (things|stuff|it|the code)"
    r"|make (it better|improvements?|changes|things better)"
    r"|handle (this|it|the task))\b",
    re.IGNORECASE,
)
CONCRETE = re.compile(
    r"([A-Za-z0-9_.\-]+/[A-Za-z0-9_.\-]+"
    r"|\b[A-Z][A-Z0-9]{1,9}-[0-9]+\b"
    r"|\b[A-Za-z0-9_\-]+\.(?:rs|md|json|toml|ya?ml)\b"
    r"|\b(crate|module|trait|schema|contract|skill|fixture|endpoint"
    r"|command|test|port|adapter|interface|package|store|validator"
    r"|migration)\b)",
    re.IGNORECASE,
)

def in_git(*args):
    return subprocess.run(["git", *args], capture_output=True).returncode == 0

def semantic_errors(p, check_git_objects: bool = True):
    errs = []
    if not _single_line(p.get("issueRef", "")) or not ISSUE.match(p.get("issueRef", "")):
        errs.append("WP-2")
    objective = p.get("objective", "")
    if (len(objective) < 20 or GENERIC.search(objective)
            or not CONCRETE.search(objective) or not p.get("outOfScope")):
        errs.append("WP-6")
    allowed = p.get("allowedPaths") or []
    if len(allowed) != len(set(allowed)):
        errs.append("WP-7")
    for path in allowed:
        segments = path.split("/")
        if ("*" in path or path in {".", "./", "/", "**", "*"}
                or path.startswith("/") or "\\" in path
                or re.match(r"\A[A-Za-z]:", path)):
            errs.append("WP-4")
        if (not path or any(c.isspace() for c in path) or "//" in path
                or ".." in segments or "." in segments):
            errs.append("WP-7")
    for ref in p.get("relevantContracts") or []:
        m = re.match(r"\A(.+)@([0-9a-f]{40})\Z", ref) if _single_line(ref) else None
        if not m or (check_git_objects
                     and not in_git("cat-file", "-e", f"{m.group(2)}:{m.group(1)}")):
            errs.append("WP-8")
    for pre in p.get("prerequisites") or []:
        if (pre.get("status") != "resolved" or not (pre.get("evidence") or "").strip()
                or not _single_line(pre.get("issueRef", ""))
                or not ISSUE.match(pre.get("issueRef", ""))):
            errs.append("WP-9")
    for field in ("acceptanceCriteria", "verificationChecks", "relevantContracts", "outOfScope"):
        entries = p.get(field) or []
        if any(not e.strip() for e in entries) or len(entries) != len(set(entries)):
            errs.append("WP-10")
    if p.get("workType") == "skill" and not any(a.endswith("/") for a in allowed):
        errs.append("WP-11")
    base_sha = p.get("baseSha", "")
    if (not _single_line(base_sha) or not SHA40.match(base_sha)
            or (check_git_objects
                and not in_git("cat-file", "-e", f"{base_sha}^{{commit}}"))):
        errs.append("WP-12")
    return sorted(set(errs))

base = "docs/specs/examples/work-packet"
schema = json.load(open(f"{base}/work-packet.v1.schema.json"))
validator = Draft202012Validator(schema)
for name in ("valid-implementation-packet", "valid-skill-packet"):
    packet = json.load(open(f"{base}/{name}.json"))
    schema_errors = list(validator.iter_errors(packet))
    assert not schema_errors, (name, schema_errors)
    assert not semantic_errors(packet), (name, semantic_errors(packet))
for name in ("invalid-ambiguous-scope", "invalid-missing-acceptance"):
    packet = json.load(open(f"{base}/{name}.json"))
    rejected = list(validator.iter_errors(packet)) or semantic_errors(packet)
    assert rejected, name  # must fail pre-dispatch validation
# WP-6 probe: a generic objective is rejected even though it is a paraphrase
# of none of the examples above, while both valid packets pass WP-6.
probe = json.load(open(f"{base}/valid-implementation-packet.json"))
probe["objective"] = "Do some work on this."
assert "WP-6" in semantic_errors(probe), semantic_errors(probe)
# WP-6 negative probe: a bare generic action verb with no concrete noun,
# path, or identifier is rejected ("add" alone is not a concrete signal).
probe = json.load(open(f"{base}/valid-implementation-packet.json"))
probe["objective"] = "Add something useful to the project."
assert "WP-6" in semantic_errors(probe), semantic_errors(probe)
# WP-4 Windows-path probes: a backslash path and a drive-prefix path with
# forward slashes are both rejected by the schema and by WP-4.
for windows_path in ("C:\\outside\\", "C:/outside/"):
    win_probe = json.load(open(f"{base}/valid-implementation-packet.json"))
    win_probe["allowedPaths"] = [windows_path]
    assert list(validator.iter_errors(win_probe)), windows_path
    assert "WP-4" in semantic_errors(win_probe), (windows_path, semantic_errors(win_probe))
    assert "WP-4" in semantic_errors(win_probe, check_git_objects=False), windows_path
# WP-4/WP-7 path probes: absolute, parent-traversal, current-directory,
# and empty-segment paths are rejected by the JSON Schema as well as by
# the semantic validator.
for bad_path in ("/etc/", "../outside/", "docs/../etc", "./docs/", "docs//file.md"):
    bad_probe = json.load(open(f"{base}/valid-implementation-packet.json"))
    bad_probe["allowedPaths"] = [bad_path]
    assert list(validator.iter_errors(bad_probe)), bad_path
    assert semantic_errors(bad_probe), bad_path
    assert semantic_errors(bad_probe, check_git_objects=False), bad_path
# WR-1, WR-2, WR-4, WR-5, and WR-6: the checkable return rules for both
# valid pairs. (Section 5 numbers the skill-field rule WR-6 and the
# acceptanceStatus rule WR-5.) The WR-1 branch-tip equality check and the
# WR-3 git-diff recomputation apply to real returns only, not examples.
def _inside(path, allowed_paths):
    # Reject unnormalized or escaping paths before any containment check:
    # line terminators, backslashes, a leading /, empty segments (//), or
    # any "." / ".." component must never pass merely by prefix matching.
    if not isinstance(path, str) or not path or not _single_line(path):
        return False
    if "\\" in path or path.startswith("/") or "//" in path:
        return False
    segments = path.split("/")
    if any(segment in {".", ".."} for segment in segments):
        return False
    if any(part in {".", ".."} for part in PurePosixPath(path).parts):
        return False
    return any(path == a or (a.endswith("/") and path.startswith(a))
               for a in allowed_paths)

def _accepted_checks_ok(packet, evidence):
    # WR-4 for an "accepted" return: EVERY checksRun entry must have
    # exitCode 0 (including duplicates and extra checks beyond
    # verificationChecks), and every required command must appear.
    checks = evidence.get("checksRun") or []
    if not checks:
        return False
    seen = set()
    for check in checks:
        if not (_single_line(check.get("command", ""))
                and check.get("command", "").strip()):
            return False
        if type(check.get("exitCode")) is not int or check.get("exitCode") != 0:
            return False
        if not (_single_line(check.get("summary", ""))
                and check.get("summary", "").strip()):
            return False
        seen.add(check["command"])
    return all(cmd in seen for cmd in packet.get("verificationChecks") or [])

for packet_name, evidence_name in (
    ("valid-implementation-packet", "valid-implementation-evidence"),
    ("valid-skill-packet", "valid-skill-evidence"),
):
    packet = json.load(open(f"{base}/{packet_name}.json"))
    evidence = json.load(open(f"{base}/{evidence_name}.json"))
    # WR-1: issueRef equality plus single-line valid ID and SHA formats.
    assert evidence.get("issueRef") == packet["issueRef"], evidence_name
    assert (_single_line(evidence.get("issueRef", ""))
            and ISSUE.match(evidence.get("issueRef", ""))), evidence_name
    assert (_single_line(evidence.get("branch", ""))
            and evidence.get("branch", "").strip()), evidence_name
    assert (_single_line(evidence.get("headSha", ""))
            and SHA40.match(evidence.get("headSha", ""))), evidence_name
    # WR-2: non-empty filesChanged, every entry inside allowedPaths.
    files_changed = evidence.get("filesChanged") or []
    assert files_changed, evidence_name
    assert all(_single_line(f) and _inside(f, packet["allowedPaths"])
               for f in files_changed), evidence_name
    # WR-4: every checksRun entry is well formed and has exitCode 0
    # (no failed duplicates or extra checks), and every packet
    # verificationCheck appears in checksRun.
    assert _accepted_checks_ok(packet, evidence), evidence_name
    # WR-5: acceptanceStatus is in the valid enum; these fixtures claim accepted.
    assert evidence.get("acceptanceStatus") in {"accepted", "changes-requested", "blocked"}, evidence_name
    assert evidence.get("acceptanceStatus") == "accepted", evidence_name
    # WR-6: skill returns carry skillPackagePath (inside allowedPaths),
    # non-empty examples, and non-empty evaluationCases; others carry none.
    if packet.get("workType") == "skill":
        assert evidence.get("skillPackagePath"), evidence_name
        assert _inside(evidence["skillPackagePath"], packet["allowedPaths"]), evidence_name
        assert evidence.get("examples"), evidence_name
        assert evidence.get("evaluationCases"), evidence_name
    else:
        assert not any(k in evidence for k in ("skillPackagePath", "examples", "evaluationCases")), evidence_name
# Path-traversal probe: prefix matching alone would accept the escaping
# path; the hardened _inside must reject it before containment is checked.
assert _inside("skills/creative-director/../../outside",
               ["skills/creative-director/"]) is False
assert _inside("skills/creative-director\\..\\..\\outside",
               ["skills/creative-director/"]) is False
assert _inside("/skills/creative-director/skill.json",
               ["skills/creative-director/"]) is False
assert _inside("skills//creative-director/skill.json",
               ["skills/creative-director/"]) is False
assert _inside("skills/./creative-director/skill.json",
               ["skills/creative-director/"]) is False
# WR-4 negative probes: an extra failed check, and a failed duplicate
# followed by a passing duplicate, must both be rejected even though
# every required verificationCheck otherwise appears with exitCode 0.
probe_packet = json.load(open(f"{base}/valid-implementation-packet.json"))
probe_evidence = json.load(open(f"{base}/valid-implementation-evidence.json"))
probe_evidence["checksRun"].append(
    {"command": "extra-check", "exitCode": 1, "summary": "Extra check failed."})
assert not _accepted_checks_ok(probe_packet, probe_evidence)
probe_evidence = json.load(open(f"{base}/valid-implementation-evidence.json"))
first_command = probe_evidence["checksRun"][0]["command"]
probe_evidence["checksRun"] = [
    {"command": first_command, "exitCode": 1, "summary": "First run failed."},
    {"command": first_command, "exitCode": 0, "summary": "Second run passed."},
    *probe_evidence["checksRun"][1:],
]
assert not _accepted_checks_ok(probe_packet, probe_evidence)
# Trailing-newline probe: \Z (not $) and the single-line guard reject it.
assert not ISSUE.match("SLA-35\n") and not _single_line("SLA-35\n")
assert "WP-2" in semantic_errors({**probe, "objective": probe["objective"], "issueRef": "SLA-35\n"})
print("work-packet examples behave as documented")
PY
```

Note that `invalid-ambiguous-scope.json` also fails WP-6, which no schema can
fully express: the orchestrator applies the schema layer and the semantic
layer (WP-1 to WP-12 together), as Section 4 states.

## 8. Versioning

This is contract v1, named by `work-packet.v1.schema.json`. A change to a
field name, type, enum, or validation rule requires a new schema version
(`work-packet.v2.schema.json`) and new examples; packets in flight finish
under the version they were dispatched with. Additive, optional fields are
still a version change, because v1 rejects unknown fields.
