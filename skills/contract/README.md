# Portable Creative Skill Contract v1

Contract v1 defines a portable creative skill as an immutable, versioned data package. A package contains instructions and declarative input/output descriptors; it is **never executable code** and never grants tools, runtime permissions, or authority to publish or mutate project data. The runtime pins an exact package version, validates the package and its requested capabilities against the run policy, then validates inputs and outputs. Any validation failure stops execution. A runtime must fail closed and must never fall back to unvalidated instructions.

`skill-package.v1.schema.json` is the JSON Schema for the package envelope and Contract 1 descriptors. Semantic checks described below are part of Contract 1 validation and are not replaced by JSON Schema validation.

## Package fields

All fields below are required unless marked optional:

- `id`: namespaced identifier, such as `slate.creative-director`.
- `version`: immutable package version in SemVer form. A published version's contents never change; edits create a new version.
- `contract`: integer contract version. Contract 1 packages use `1`; reject unknown versions, including `99`, and reject a package whose version is incompatible with the runtime.
- `requires`: unique names from the supported capability allowlist below. Omission of a capability does not imply it. Reject unknown, unavailable, or policy-unauthorized capabilities, including `publish`, arbitrary writes, shell access, and tool names.
- `instructions`: nonempty, plain text describing the creative task. It is data for a compatible runtime to interpret, not code.
- `input` and `output`: recursive typed schema descriptors in Contract 1 notation.
- `examples`: a nonempty list of worked examples with unique `key`, typed `input` and corresponding `output` values.
- `evaluations`: a nonempty list of evaluation case definitions. Each case has a unique stable `id` and human-readable `given` and `expect` statements.
- `compatibility` (optional): `minRuntimeContract` and/or `maxRuntimeContract`, integer runtime contract bounds. Reject a package when the runtime contract is outside the declared range.

## Contract 1 type notation

- `text`: nonempty string.
- `positiveInteger`: integer greater than zero (not a numeric string or floating-point value).
- `ref`: nonempty identifier for a pinned project revision. In values, references must resolve against the package input's known canon references.
- `T[]`: list of values of type `T`, including `text[]`, `ref[]`, and `beat[]`.
- `a|b`: enum containing exactly the listed alternatives, such as `story|explainer`.
- An object descriptor maps field names to descriptors recursively. It declares the exact fields; unknown value fields are rejected.
- `beat`: object value with exactly `start`, `end`, and `beat`: non-negative integer frame index `start` (`>= 0`) and positive exclusive `end` (`> start`), plus a nonempty text description. It denotes `[start, end)`.

The v1 descriptor vocabulary is deliberately closed: `text`, `positiveInteger`, `ref`, `beat`, their supported `[]` forms, and the declared `story|explainer` enum. Invalid tokens such as `intish` are rejected. New notation requires a contract revision rather than an implementation-specific guess.

## Supported capability allowlist

Contract 1 runtimes may recognize only these declared read/pure capabilities:

- `project.read`: read pinned project metadata.
- `canon.read`: read explicitly pinned canon revisions.
- `assets.read`: read pinned asset descriptions and references.
- `short.read`: read the pinned short brief and plan.
- `timeline.read`: read the validated timeline and frame budget.
- `text.compose`: perform an in-memory text transformation without side effects.

The allowlist is not an automatic grant. The run policy must independently authorize every requested capability. `publish`, filesystem/database writes, shell commands, network access, and arbitrary tools are unsupported. A runtime must reject them before using package instructions.

## Validation and timing rules

1. Parse JSON and validate the complete package against `skill-package.v1.schema.json`; reject unknown fields, missing required fields, duplicate capability names, malformed identifiers/versions, and invalid descriptor tokens.
2. Accept only contract version `1` and compatible runtime bounds. Never reinterpret an unknown contract using the closest known version.
3. Require nonempty `instructions`, `examples`, and `evaluations`; examples and evaluation IDs must be unique within their respective lists.
4. Resolve every requested capability from the allowlist and current run policy before loading instructions. On any error, stop with a structured validation error; do not execute or fall back to raw instructions.
5. Validate example and runtime values against their input/output descriptors. Every `ref` must name a known pinned canon reference; `canonUsed` must be a subset of input `canon`.
6. Timed output uses integer frame intervals `[start, end)`. Require positive integer `fps` and `frameCount`; pacing begins at frame `0`, each beat starts at the previous beat's exclusive `end`, and the final beat ends at `frameCount`. Reject gaps, overlaps, reversed/empty beats, out-of-range frames, and unknown canon references.
7. Examples are normative worked cases, not merely labels. Check each example's input and output against the descriptors and timing rules. Evaluation cases are stable test definitions that a compatible runner can execute against the pinned package.

## Reference package

`fixtures/valid/creative-director.v1.json` is the complete Contract 1 reference package. Its two worked examples adapt the v0.1 Section 4 story, *The Last Drop*, and explainer, *Input-to-Output Gauge*. Both cover all 360 frames at 24 fps and cite only canon references declared by their own inputs. Its three evaluation cases are `story-visible-payoff`, `explainer-visible-gauge`, and `reject-reversal`.

The invalid fixtures and `fixtures/expected-outcomes.json` provide stable pass/fail cases and machine-readable error codes for Rust unit tests. Schema validation is necessary but does not replace capability authorization, reference resolution, or complete-timeline checks.
