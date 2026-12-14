# ADR: Local Kokoro speech evaluation for representative dialogue (SLA-34)

Status: accepted for the local MVP. Benchmark package:
[`benchmarks/speech-evaluation/`](../../benchmarks/speech-evaluation/)
(`lines.json`, `run-eval.sh`, `README.md`, `results.json`, `samples/`).
Every behavioral claim below is marked **observed** (measured by a run
recorded in `results.json` on the host named there) or **documented**
(published Kokoro-82M v1.0 facts, not measured here). Kokoro was **not
installed** on the recording host, so no Kokoro wall-clock, latency, or
quality number in this ADR is observed; the measured run is the real
local fallback (`macos-say` + `ffmpeg`), exactly as the zero-download
path in the benchmark harness will run it for anyone.

## Decision

Adopt **`LocalCommandSpeechBackend` wrapping Kokoro-82M ONNX as the
primary local backend for English and the other Kokoro-supported
languages**, invoked as an isolated subprocess (which also preserves
the GPL licensing boundary for `espeak-ng`, below), with:

1. **Deterministic fallback routing** for unsupported languages and
   voices: an explicitly registered fallback `VoiceProfile`
   (`MissingVoicePolicy::Fallback`) pointing at an OS/alternative local
   TTS (macOS `say` on Apple platforms, Piper where installed), or
   fail-closed (`MissingVoicePolicy::FailClosed`) when no fallback
   voice is registered. Never silently substitute a voice.
2. **`RecordedSpeechBackend` for all offline CI and deterministic
   rehearsals**, so the default test path needs zero model weights,
   zero network, and zero external TTS binaries (section
   "Offline test strategy").

The fallback measured here is a legitimate shipping-quality local
backend for English (real intelligible speech, sub-realtime cost), so
this decision does not block dialogue work today: Slate can ship
`say`-backed local speech now and swap the executable behind the same
`SpeechBackend` trait for Kokoro ONNX once weights are provisioned
per the benchmark `README.md`. The cache key already includes voice
identity, model revision, language, pitch, rate, delivery, and text
(`speech_cache_key` in `crates/slate-media/src/speech_adapter.rs`), so
swapping backends under a new `voice_id`/`model_revision` regenerates
clips cleanly instead of serving stale audio under a new voice.

## Representative dialogue corpus (observed inputs)

Four lines in [`benchmarks/speech-evaluation/lines.json`](../../benchmarks/speech-evaluation/lines.json),
mirroring the two Slate profiles in `fixtures/last-drop/` — the 15 s,
360-frame @ 24 fps short film *The Last Drop* and the companion
Input-to-Output Gauge Explainer (same timing: cuts at frames 120 and
240, bead contact at frame 228). Target windows use the fixture frame
ranges; `available_ms = floor(frames * 1000 / fps)`, the exact formula
`dialogue_timing.rs` uses (`frame_to_ms`).

| Line | Speaker / profile | Text | Window (frames @24fps) | Available |
| --- | --- | --- | --- | --- |
| `narrator-01` | Narrator, explainer, calm | "A cobalt bead waits above the chute, beside the gauge." | [0, 120) Shot 1 | 5000 ms |
| `character-urgent-01` | Mara, short-film character, urgent | "It is rolling now. Move, move, move!" | [120, 168) Shot 2 transfer | 2000 ms |
| `character-whisper-01` | Mara, short-film character, whispered | "Shh, listen. Almost in the basin." | [240, 312) Shot 3 | 3000 ms |
| `timing-tight-01` | Narrator, explainer, multi-clause hurried | "Input lands, the click sounds, and the amber segment lights." | [228, 288) contact beat | 2500 ms |

Voice fields in `lines.json` mirror `VoiceProfile`
(`voice_id`, `voice_revision`, `model_revision`, `base_pitch_hz`,
`speaking_rate_wpm`, `language`): narrator `kokoro-af_heart` (en-US,
110 Hz, 160 wpm), Mara `kokoro-am_fenrir` (en-US, 165 Hz; 210 wpm
urgent / 140 wpm whispered — same voice identity, different delivery,
as Slate requires one speaker to keep one voice across chunks), and
`kokoro-bf_emma` (en-GB, 120 Hz, 215 wpm) for the timing-tight line.
Each line also names the macOS fallback voice actually used in the
observed run (Samantha en-US, Fred en-US, Whisper en-US, Daniel
en-GB). Neither backend has a true whisper model: the fallback uses
Apple's novelty "Whisper" voice and Kokoro has no dedicated whisper
voicepack in v1.0, so whispered delivery is approximated by rate and
energy on both paths — recorded here as a limitation, not hidden.

## Model and voice license / terms

**Kokoro-82M v1.0 (documented).** Weights (`hexgrad/Kokoro-82M`) and
the `kokoro` inference code are **Apache-2.0**: commercial use,
modification, and redistribution are permitted with attribution and
the standard Apache-2.0 notice. The 54 preset voicepacks ship with
the v1.0 release; most are part of that Apache-2.0 release, but
third-party/community voicepacks in the wider ecosystem can carry
their own terms (some are published under CC BY variants distinct
from Apache-2.0). Rule for Slate: pin voicepack files by hash, ship
only voicepacks whose license has been verified per file, and record
the attribution in the project provenance — do not assume every
voicepack found online inherits the weights license.

**Phonemizer boundary — the distribution-critical point
(documented).** Kokoro's English front end (Misaki grapheme-to-phoneme)
is hexgrad's own and is used with `espeak-ng` only as an
out-of-dictionary fallback; the common Kokoro pipelines for the other
eight language codes phonemize through **`espeak-ng`, which is
GPL-3.0**. Linking `espeak-ng` (or a copy of its code/voices) into a
distributed Slate binary would subject that binary to GPLv3 copyleft
obligations. Slate therefore keeps the boundary structural, not
promissory:

- Kokoro runs as a **separate local subprocess** behind the existing
  `LocalCommandSpeechBackend` (direct spawn, strict argv, no shell —
  `build_local_speech_args`), exactly the seam the codebase already
  provides. A subprocess Slate invokes is not linked into Slate.
- `espeak-ng` is a **host prerequisite** (installed by the operator,
  e.g. `brew install espeak-ng`), never a vendored Slate dependency
  and never committed to this repository.
- Some community ONNX exports bundle self-contained text front ends
  with no external GPL phoneme library (all-Apache-2.0 stacks are
  advertised by those exports). That route is attractive but is a
  third-party artifact: only prefer it after verifying that specific
  file's provenance and license, and record the pinned file hash.
  This ADR does not depend on it.

**Fallback terms (documented).** macOS `say` voices are Apple OS
components: usable locally on the host, not redistributable as a
standalone engine, and not present on non-Apple platforms. Piper
(code MIT) is a viable cross-platform fallback, but its voice models
carry per-voice licenses that vary by voice — same pin-and-verify
rule as Kokoro voicepacks. `ffmpeg` (used only to resample/trim in
the harness) is LGPL/GPL depending on build configuration; Slate's
own media pipeline already treats ffmpeg as an external binary, and
the harness follows that pattern.

## Language and voice coverage

**Kokoro-82M v1.0 supported languages (documented):** American
English and British English, Spanish, French, Hindi, Italian,
Brazilian Portuguese, Japanese, and Mandarin Chinese — nine
language/dialect codes (`a`, `b`, `e`, `f`, `h`, `i`, `j`, `p`, `z`)
and 54 fixed preset voices in v1.0. English coverage is the deepest
(20 American + 8 British voices); several non-English languages have
only a handful of voices, and the upstream voice list itself warns
that some non-English support may be thin. Slate must therefore pin
per-language voice availability in its registry rather than assume
every supported language offers every voice type.

**Unsupported — must route to fallback or fail closed (documented
absence):** Ukrainian, German, Korean, Arabic, Polish, and every
other language outside the nine codes above (including, explicitly,
Dutch, Russian, Swedish, Turkish, Vietnamese, and Indonesian).
Sending such a line to Kokoro is not a quality risk but a correctness
error: there is no voicepack or phonemizer for it in v1.0.

**Custom and cloned character voices (documented absence):**
Kokoro v1.0 has **no zero-shot voice cloning** in the base release —
voices are fixed preset voicepacks (weighted blending of presets
exists, but it cannot reproduce an actor's or a user's voice from a
reference recording). A Slate character defined by a recorded
performance therefore cannot be a Kokoro voice. That case is already
served by `RecordedSpeechBackend` registered clips
(`register_recorded_clip` / `register_recorded_text_clip` in
`speech_adapter.rs`), which replay real recorded WAV verbatim in
offline rehearsals and CI.

**Fallback routing policy (Slate mechanism, inspected).** Voice
resolution lives in `CachingSpeechAdapter` via
`VoiceProfileRegistry` + `MissingVoicePolicy`:
`FailClosed` returns `SoundError::VoiceNotFound` and makes **no
backend call** (no invented voice — the correct posture for a pinned
production voice); `Fallback(profile)` synthesizes with the
configured fallback profile and records `used_fallback = true` in
the returned `SynthesisOutcome`, so provenance always shows which
voice actually spoke. Slate's routing rule for the decision above:

1. Language in the Kokoro nine **and** a pinned Kokoro voicepack is
   registered for the speaker → Kokoro via `LocalCommandSpeechBackend`.
2. Language/voice unsupported by Kokoro (e.g. Ukrainian narration, a
   cloned character voice) → fallback only if a fallback profile is
   deliberately registered for that speaker/language (OS TTS or
   Piper), with `used_fallback` visible in provenance; otherwise
   fail closed and surface `VoiceNotFound` to the caller.
3. Offline CI and deterministic rehearsals → `RecordedSpeechBackend`
   regardless of language, so tests never depend on any of the above.

Because the cache key includes the resolved voice, model revision,
and language, a fallback synthesis can never be served later as if
it were the pinned Kokoro voice (and vice versa).

## Observed measurements: local fallback run (this host)

Host (recorded in `results.json`): Apple M4 Pro, 12 CPUs, macOS
27.2.1 arm64, ffmpeg 9.0.1, system Python 3.9.6, `/usr/bin/say`
present; `kokoro`, `kokoro-onnx`, `piper`, and `espeak-ng` all
**absent** (`null` in `results.json`). Command:
`./benchmarks/speech-evaluation/run-eval.sh` (`--mode fallback`).
Samples are 16 kHz mono 16-bit PCM WAV (the
`RecordedSpeechBackend` rate), near-silence trimmed, total
378,938 bytes (370 KiB) for 11,833 ms of audio; every sample is
≤ 150 KiB. Peak child RSS for `say`+`ffmpeg` processes:
27,983,872 bytes (~26.7 MiB).

| Line | Backend (observed) | Wall | RTF | Duration vs target | Verdict | Peak / RMS dBFS |
| --- | --- | --- | --- | --- | --- | --- |
| `narrator-01` | say Samantha @160wpm + ffmpeg | 0.944 s | 0.306 | 3086 / 5000 ms (0.617) | fits | −2.07 / −16.85 |
| `character-urgent-01` | say Fred @210wpm + ffmpeg | 0.454 s | 0.179 | 2533 / 2000 ms (1.267) | needs_shorter_line | −7.71 / −19.83 |
| `character-whisper-01` | say Whisper @140wpm + ffmpeg | 0.547 s | 0.202 | 2700 / 3000 ms (0.900) | fits | −4.34 / −22.34 |
| `timing-tight-01` | say Daniel @215wpm + ffmpeg | 0.698 s | 0.199 | 3514 / 2500 ms (1.406) | needs_shorter_line | −2.60 / −21.33 |

Summary (observed): 2.643 s total wall-clock for 11.833 s of audio,
overall RTF 0.2234 — the fallback synthesizes roughly 4.5× faster
than realtime on this host, at ~27 MiB peak child memory. Levels are
healthy speech levels (peaks between −7.7 and −2.1 dBFS, no clipping;
the whispered line is correctly the quietest in RMS terms).

Timing findings (observed, and the reason `dialogue_timing.rs`
exists): even an urgent 7-word line overshoots a 2000 ms slot
(ratio 1.267, just past the 1.25 hard ceiling), and the hurried
three-clause line needs 1.406× its 2500 ms beat — both correctly
classified `needs_shorter_line`, never truncated. Note that `say`'s
effective spoken rate is slower than its `-r` setting (clause pauses
included): 215 wpm requested produced ~170 wpm effective. Do not
trust requested wpm for timing decisions on any backend; trust only
measured WAV duration, which is what `fit_dialogue_and_subtitles`
consumes via `measured_audio_ms_from_wav`.

Intelligibility (observed, limited): the four committed samples are
real, playable synthesized speech from production OS voices. No
formal intelligibility score (WER/MOS) was run in this evaluation —
no ASR stack was present on the host — so intelligibility claims
here are limited to "real speech at healthy levels, manually
playable samples committed for listening check." A WER pass
(e.g. whisper.cpp against `lines.json` transcripts) is a named
follow-up, not a claim.

## Kokoro-82M reference profile (documented, not observed here)

For planning capacity and integration; none of this was measured on
the recording host (weights not installed — see benchmark `README.md`
for the exact one-time setup that makes `--mode kokoro` produce real,
comparable numbers with this same harness):

- **Model:** Kokoro-82M v1.0 (`hexgrad/Kokoro-82M`), ~82M parameters,
  StyleTTS-2-derived decoder with iSTFTNet vocoder, phoneme-input
  synthesis with a per-segment phoneme-token cap (~510 tokens),
  **24 kHz mono** output natively. Slate's pipeline accepts any mono
  16-bit PCM WAV rate (`SynthesizedAudio.sample_rate_hz` carries the
  measured rate), so 24 kHz Kokoro output needs no resampling to be
  valid — the benchmark harness resamples committed samples to
  16 kHz only to keep them compact, and records the native rate.
- **Size:** fp32 weights ~327 MB (`kokoro-v1_0.pth`); ONNX exports
  range from ~310–326 MB (fp32) down to ~86–92 MB (int8), plus a
  small voicepack file carrying the 54 voices. Disk footprint is a
  one-time per-machine provision; nothing is downloaded at render
  time.
- **Latency / resources (third-party reports, unverified here):**
  Kokoro is widely reported to run faster than realtime on modern
  CPU (including Apple Silicon via ONNX) and comfortably on small
  GPUs, with per-instance resident memory reported in the low-GB
  range by hosting guides — materially heavier than the observed
  ~27 MiB `say` children. Treat any specific Kokoro RTF/RAM figure
  as unmeasured for Slate until `--mode kokoro` is run on a target
  host; the harness records wall-clock, RTF, and child RSS in the
  same units as the fallback run, so the comparison will be direct.
- **Intelligibility (documented):** phoneme-based synthesis with
  learned duration/prosody is the basis of Kokoro's strong reported
  English intelligibility and naturalness for its size. No Slate-side
  intelligibility score exists yet (same WER follow-up as above);
  the decision does not rest on an unmeasured quality claim — it
  rests on license, coverage, locality, and the existing trait seam,
  with the fallback measured as an acceptable interim backend.
- **Timing/alignment support (documented absence):** the common
  Kokoro pipelines consume text and emit a waveform; they do not
  expose word- or phoneme-level timestamps on the APIs Slate would
  use. Slate therefore must not budget for native alignment from
  Kokoro. Timing is handled post-hoc, as designed:
  `CachingSpeechAdapter`/`LocalCommandSpeechBackend` return measured
  WAV duration, `measured_audio_ms_from_wav` decodes it exactly, and
  `fit_dialogue_and_subtitles` in `dialogue_timing.rs` places the
  clip (fits at 1.0, bounded retiming ≤ 1.15 default / 1.25 hard, or
  a `LineRewriteRequest` — never truncation). The observed fallback
  verdicts above exercise exactly this path.

## Offline test strategy (no model downloads in CI)

Inspected in `crates/slate-media/src/speech_adapter.rs` and
`crates/slate-media/src/dialogue_timing.rs`; this is why
`./scripts/ci-offline.sh` stays deterministic with zero network and
zero weight dependencies while Kokoro remains an opt-in local backend:

- **`SpeechBackend` trait** (`synthesize_pcm` → mono 16-bit PCM WAV +
  measured duration) is the only seam. Backends are interchangeable
  behind `CachingSpeechAdapter` without caller changes.
- **`RecordedSpeechBackend`** (CI/rehearsal backend): deterministic
  offline double — valid 16 kHz mono WAV whose duration derives from
  profile rate (`recorded_duration_ms`) and whose bytes derive from
  voice/model/delivery/text, with exact per-line call counting and
  verbatim replay of registered clips. Tests assert cache hits,
  voice stability, and invocation counts without any TTS.
- **`CachingSpeechAdapter`**: SHA-256 `speech_cache_key` over project,
  speaker, voice + revision, model revision, pitch, rate, language,
  delivery, and text (deliberately excluding chunk/line IDs), backed
  by the artifact store; the same deterministic key in every chunk
  keeps one speaker in one voice.
- **`LocalCommandSpeechBackend`** (the Kokoro/OS-TTS seam): built
  only from explicit configuration with a real executable path;
  spawns directly with strict argv (`-nostdin --voice … --text …`,
  text always exactly one argument, never shell-interpolated), stdin
  nulled, `kill_on_drop`, bounded timeout (default 120 s) and bounded
  output capture. Default offline tests never construct it, so CI
  needs no Kokoro weights, no `espeak-ng`, and no `say`.
- **`dialogue_timing.rs`** consumes only measured durations and frame
  arithmetic — pure integer computations, fully testable offline,
  including the `NeedsShorterLine` rewrite path.
- `scripts/ci-offline.sh` additionally excludes real-media and
  live-provider tests by design (ignored tests are skipped, never
  `--ignored` in CI), and unsets provider credentials for the offline
  path. This benchmark package follows the same rule: it is **not**
  wired into `ci-offline.sh`, its fallback mode needs no network, and
  `--mode kokoro` without an installed executable exits 2 without
  writing results (verified).

## Recommendation and limits

**Recommendation (restated):** provision Kokoro-82M ONNX (int8 export
preferred for size, fp32 acceptable) behind
`LocalCommandSpeechBackend` as the primary local backend for the nine
supported languages, as an isolated subprocess with `espeak-ng` as a
host prerequisite; register explicit OS-TTS/Piper fallback profiles
for unsupported languages/voices under `MissingVoicePolicy::Fallback`
(visible `used_fallback`), fail closed otherwise; keep
`RecordedSpeechBackend` for CI and rehearsals. The measured `say`
fallback (RTF 0.22 overall, ~27 MiB, intelligible English en-US/en-GB)
is approved as the interim/fallback backend on macOS hosts.

Limits of this evaluation:

- Kokoro itself was not run: no weights, `kokoro-onnx`, `piper`, or
  `espeak-ng` on the recording host. All Kokoro latency, resource,
  and quality statements above are labelled documented/third-party.
  The `--mode kokoro` path was exercised only for its guard (exit 2,
  no results written); a host with weights installed must produce
  the real Kokoro column before any capacity claim is made.
- Fallback measurements are macOS `say` only, one host, one run;
  `say` voices, rates, and effective wpm differ per OS release and
  voice. Piper was not installed or measured.
- No WER/MOS intelligibility scoring, no non-English synthesis (the
  corpus is en-US/en-GB by design; non-English Kokoro paths also
  carry the `espeak-ng` phonemizer requirement), and no whisper
  model on either backend (novelty voice / rate reduction only).
- Samples are silence-trimmed and resampled to 16 kHz for compact
  committing; production Kokoro clips should stay at native 24 kHz.

## Verification (observed)

```bash
./benchmarks/speech-evaluation/run-eval.sh
# [eval] mode=fallback id=narrator-01 ... verdict=fits ...
# [eval] mode=fallback id=character-urgent-01 ... verdict=needs_shorter_line ...
# [eval] mode=fallback id=character-whisper-01 ... verdict=fits ...
# [eval] mode=fallback id=timing-tight-01 ... verdict=needs_shorter_line ...
# [eval] wrote .../results.json (mode=fallback, lines=4, total_wall=2.643s,
#        overall_rtf=0.2234, sample_bytes=378938)

./benchmarks/speech-evaluation/run-eval.sh --mode kokoro
# exit 2 with setup instructions; results.json untouched (verified)

for f in benchmarks/speech-evaluation/samples/*.wav; do ffprobe "$f"; done
# each sample parses as pcm_s16le, 16000 Hz, 1 channel (see PR checks)

CARGO_TARGET_DIR="/tmp/slate-target-sla34" ./scripts/ci-offline.sh
# full offline gate green; target dir removed afterwards
git diff --check   # clean; only docs/architecture/ and
                   # benchmarks/speech-evaluation/ touched
```

The benchmark package is standalone (stdlib-only Python + host
`say`/`ffmpeg`, no Cargo crate, no root `Cargo.toml`/`Cargo.lock`
change), mirroring the standalone posture of
`benchmarks/agent-frameworks` without joining the workspace. The
root workspace is untouched.

