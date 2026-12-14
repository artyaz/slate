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
   the base commit the worker branches from.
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
| `relevantContracts` | string[] | At least 1 entry. Pinned file or document references, format `<repo-relative path>@<full 40-hex commit>` (rule WP-8). |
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
- Wildcards are not part of v1. List each writable file, or the containing
  directory, explicitly. This is deliberate: containment of `filesChanged`
  (Section 5) is then a plain string-prefix check the orchestrator can
  recompute from `git diff --name-only`, with no glob semantics to dispute.

`relevantContracts` pins a path to a commit so the worker and the orchestrator
read the same revision. The pin is the treeish the packet was issued against,
for example `docs/foundations.md@2571a0bd9b6c704b0c6c6675c44e1c1d5935cd0c`.

## 3. `ReturnEvidence`

The `WorkPacket` schema validates packets only. `ReturnEvidence` has no
separate schema file in v1; this section is its normative shape, and the
orchestrator applies Section 5 to every return.

| Field | Type | Constraints |
| -- | -- | -- |
| `issueRef` | string | Must equal the packet `issueRef`. |
| `branch` | string | The worker branch carrying the work, e.g. `achmilenko58/sla-35-<slug>`. |
| `headSha` | string | Full 40-hex commit the evidence describes (`git rev-parse HEAD` at return). |
| `filesChanged` | string[] | Repo-relative paths changed. Every entry must be inside `allowedPaths` (Section 5). |
| `checksRun` | object[] | Each entry is `{command, exitCode, summary}`: the exact command run, its integer exit code, and a one-line outcome summary. |
| `acceptanceStatus` | string enum | `accepted` (worker claims every criterion is met), `changes-requested`, or `blocked`. |
| `skillPackagePath` | string | **Required iff `workType == "skill"`.** Path of the delivered skill package. Absent otherwise. |
| `examples` | string[] | **Required iff `workType == "skill"`**, at least 1 entry (example IDs or paths shipped with the package). Absent otherwise. |
| `evaluationCases` | string[] | **Required iff `workType == "skill"`**, at least 1 entry (evaluation case IDs). Absent otherwise. |

`acceptanceStatus: "accepted"` is the worker's claim that all
`acceptanceCriteria` are met and every `verificationChecks` command passed.
It never merges anything by itself; the orchestrator still verifies and
reviews (Section 1, step 4).

Example SHAs in `docs/specs/examples/work-packet/` are illustrative 40-hex
placeholders. Real evidence must carry the actual `headSha` of the returned
branch.

## 4. Pre-dispatch validation

The orchestrator must reject the packet **before spawning any worker** if any
rule below fails. The JSON Schema enforces WP-1 to WP-5 and the schema parts
of WP-4, WP-6, and WP-9 noted in the table; the remaining checks are semantic
checks the orchestrator applies after schema validation. Both layers are part
of pre-dispatch validation: passing the schema alone is not dispatchable.

| Rule | Rejects when | Layer |
| -- | -- | -- |
| WP-1 | The packet is not valid JSON, fails `work-packet.v1.schema.json`, omits any required field, or carries an unknown field. | Schema |
| WP-2 | `issueRef` does not match the Linear pattern, or `workType` is outside the enum. | Schema |
| WP-3 | `allowedPaths` is missing or empty. A packet with nowhere it may write cannot be dispatched. | Schema (`minItems: 1`) |
| WP-4 | Any `allowedPaths` entry is a wildcard or root path: it contains `*`, or equals `.`, `./`, `/`, or `**`, or is an absolute path, or contains a `..` segment. v1 allows literal file and directory paths only. | Schema + semantic |
| WP-5 | `acceptanceCriteria` is missing or empty, or `verificationChecks` is missing or empty. Work with no stated completion condition or no runnable check cannot be dispatched. | Schema (`minItems: 1`) |
| WP-6 | **Ambiguous scope.** The `objective` is under 20 characters, or is a generic phrase with no specific object or outcome (for example `Improve things.`, `Fix the code.`, `Make it better.`), or `outOfScope` is empty so the work has no stated boundary. | Schema + semantic |
| WP-7 | Any `allowedPaths` entry is empty, duplicated, contains whitespace or a `//` or `.` segment, or escapes the repository (`..` or a leading `/`). | Semantic |
| WP-8 | Any `relevantContracts` entry is not a pinned reference of the form `<path>@<40-hex commit>`, or the pinned path does not exist at that commit. Floating references are rejected so the worker reads the revision the orchestrator intended. | Semantic |
| WP-9 | Any `prerequisites` entry has a `status` other than `resolved`, an empty `evidence`, or an `issueRef` that does not match the Linear pattern. Unresolved blockers are never dispatched around. | Schema + semantic |
| WP-10 | Any `acceptanceCriteria`, `verificationChecks`, `relevantContracts`, or `outOfScope` entry is empty or a duplicate of another entry in the same list. | Semantic |
| WP-11 | `workType` is `skill` but `allowedPaths` contains no directory entry (ending `/`) under which a skill package could be delivered. | Semantic |

A rejection names the rule IDs that failed. The orchestrator fixes the packet
and re-runs the whole validation; it does not spawn a worker on a rejected
packet and sort the scope out afterwards.

## 5. Return validation

Applied to every `ReturnEvidence`, paired with its packet by `issueRef`:

| Rule | Requirement |
| -- | -- |
| WR-1 | `issueRef` equals the packet `issueRef`; `branch` is non-empty; `headSha` is a full 40-hex SHA and equals the tip of `branch` as recomputed by the orchestrator. |
| WR-2 | `filesChanged` is non-empty for an `accepted` return, and every entry lies inside `allowedPaths`: the entry equals a file entry, or starts with a directory entry (including its trailing `/`). Wildcard entries in the packet were already rejected by WP-4, so this check needs no glob logic. |
| WR-3 | The orchestrator recomputes the changed set with `git diff --name-only <base>..<headSha>` and requires it to equal `filesChanged` (as a set). Undisclosed changes are a rejection, not a warning. |
| WR-4 | Every `checksRun` entry carries a non-empty `command`, an integer `exitCode`, and a non-empty `summary`. For `accepted`, every entry has `exitCode` 0 and every packet `verificationChecks` command is accounted for in `checksRun`. |
| WR-5 | `acceptanceStatus` is one of `accepted`, `changes-requested`, `blocked`. `accepted` requires WR-2 to WR-4 to pass; a `blocked` return must say what blocks it in the relevant `summary` fields. |
| WR-6 | If the packet `workType` is `skill`, `skillPackagePath`, `examples`, and `evaluationCases` are all present and non-empty, and `skillPackagePath` lies inside `allowedPaths`. If `workType` is not `skill`, none of the three fields is present. |

## 6. Examples

All examples are in `docs/specs/examples/work-packet/`. Packet and evidence
examples pair by `issueRef` (`SLA-35` implementation, `SLA-33` skill).

| File | Expected result |
| -- | -- |
| `valid-implementation-packet.json` | Passes schema and WP-1 to WP-11. |
| `valid-implementation-evidence.json` | Passes WR-2 and WR-4 to WR-6 against the implementation packet (the checkable rules for an illustrative return); both `filesChanged` entries are exact allowlisted files. WR-1 branch-tip and WR-3 git-diff recomputation apply to real returns only. |
| `valid-skill-packet.json` | Passes schema and WP-1 to WP-11, including WP-11 (directory allowlist entry for the package). |
| `valid-skill-evidence.json` | Passes WR-2 and WR-4 to WR-6 against the skill packet (same WR-1 and WR-3 caveat as above); carries `skillPackagePath`, `examples`, and `evaluationCases` as WR-6 requires. Case IDs mirror `docs/foundations.md` §4. |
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

Schema and semantic check, where a `jsonschema` library is available:

```sh
python3 - <<'PY'
import json
from jsonschema import Draft202012Validator

base = "docs/specs/examples/work-packet"
schema = json.load(open(f"{base}/work-packet.v1.schema.json"))
validator = Draft202012Validator(schema)
for name in ("valid-implementation-packet", "valid-skill-packet"):
    errors = list(validator.iter_errors(json.load(open(f"{base}/{name}.json"))))
    assert not errors, (name, errors)
for name in ("invalid-ambiguous-scope", "invalid-missing-acceptance"):
    errors = list(validator.iter_errors(json.load(open(f"{base}/{name}.json"))))
    assert errors, name  # must fail pre-dispatch validation
print("work-packet examples behave as documented")
PY
```

Note that `invalid-ambiguous-scope.json` also fails WP-6, which no schema can
fully express: the orchestrator applies WP-1 to WP-11 together, as Section 4
states.

## 8. Versioning

This is contract v1, named by `work-packet.v1.schema.json`. A change to a
field name, type, enum, or validation rule requires a new schema version
(`work-packet.v2.schema.json`) and new examples; packets in flight finish
under the version they were dispatched with. Additive, optional fields are
still a version change, because v1 rejects unknown fields.
