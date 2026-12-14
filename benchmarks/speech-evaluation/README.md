# SLA-34 — Speech evaluation benchmark package

Reproducible local evaluation of **Kokoro-82M (v1.0 / ONNX)** as a local
TTS candidate against the zero-download local fallback, on one shared
representative dialogue corpus ([`lines.json`](lines.json)). The
evaluation report and recommendation are in
[`docs/architecture/speech-evaluation.md`](../../docs/architecture/speech-evaluation.md).

## Run it (zero-download fallback, no network)

```sh
./benchmarks/speech-evaluation/run-eval.sh            # --mode fallback is the default
./benchmarks/speech-evaluation/run-eval.sh --mode fallback --out /tmp/speech-eval-out
```

Requirements: `python3` (standard library only) plus, on macOS, the
built-in `say` command and `ffmpeg`/`ffprobe` on `PATH`
(`brew install ffmpeg`). If `say` or `ffmpeg` is missing, the harness
falls back per line to a deterministic PCM tone (labelled
`deterministic-tone` in `results.json`) — never to fabricated speech.

Output: `samples/<line>.wav` (16 kHz mono 16-bit PCM, leading/trailing
near-silence trimmed) and `results.json` with per-line wall-clock
latency, RTF, duration vs target window, timing verdict under
`dialogue_timing.rs` policy (default speedup 1.15, hard ceiling 1.25),
peak/RMS dBFS, host facts, and child-process peak RSS. Re-running
overwrites both deterministically (same lines, same voices; timings
vary slightly run to run and are recorded honestly per run).

## Run it with real Kokoro-82M (`--mode kokoro`)

Kokoro weights are **not** downloaded by this package and are not
required for `--mode fallback` or for repo CI. To measure real Kokoro
on the same corpus:

1. Install `espeak-ng` (phonemizer dependency for the non-English
   Kokoro pipelines; GPLv3 — see the ADR's licensing section for why
   it must stay a separate subprocess, never linked into Slate):

   ```sh
   brew install espeak-ng        # macOS
   # apt-get install espeak-ng   # Debian/Ubuntu
   ```

2. Create an isolated environment and install the ONNX runner
   (example with `uv`, which needs no network beyond this one-time
   setup):

   ```sh
   uv venv /tmp/kokoro-env
   VIRTUAL_ENV=/tmp/kokoro-env uv pip install kokoro-onnx soundfile
   ```

3. Download the weights once into a local cache directory (network is
   used only here, never by `run-eval.sh` itself):

   - `hexgrad/Kokoro-82M` v1.0 ONNX export, e.g. `kokoro-v1.0.onnx`
     (~327 MB fp32) or a community int8 ONNX (~86–92 MB), plus the
     matching `voices-v1.0.bin` voicepack file, from
     <https://huggingface.co/hexgrad/Kokoro-82M>.

4. Point the harness at an executable that honors the exact argv
   contract of `LocalCommandSpeechBackend`
   ([`build_local_speech_args`](../../crates/slate-media/src/speech_adapter.rs)):
   `-nostdin --voice <id> --model-revision <rev> --language <lang>
   --pitch-hz <hz> --rate-wpm <wpm> --delivery <delivery> --text <text>`,
   writing mono 16-bit PCM WAV to **stdout**. The `kokoro-onnx`
   package is a library, not that CLI, so wrap it, for example:

   ```python
   #!/usr/bin/env python3  # kokoro-cli.py (example wrapper, not tested here)
   import argparse, sys
   import numpy as np, soundfile as sf
   from kokoro_onnx import Kokoro
   p = argparse.ArgumentParser()
   p.add_argument("-nostdin", action="store_true")
   for a in ("voice", "model-revision", "language", "pitch-hz", "rate-wpm", "delivery", "text"):
       p.add_argument(f"--{a}", required=True)
   args = p.parse_args()
   model = Kokoro("/path/to/kokoro-v1.0.onnx", "/path/to/voices-v1.0.bin")
   samples, rate = model.create(args.text, voice=args.voice.replace("kokoro-", ""), speed=1.0, lang=args.language)
   sf.write(sys.stdout.buffer, samples, rate, format="WAV", subtype="PCM_16")
   ```

5. Run:

   ```sh
   KOKORO_EXE=/tmp/kokoro-env/bin/python3 ./benchmarks/speech-evaluation/run-eval.sh --mode kokoro
   # (with the wrapper above made executable and passed as KOKORO_EXE)
   ```

   If no Kokoro executable is found, `--mode kokoro` exits `2`, prints
   these setup pointers, and writes no results. It never substitutes
   fallback numbers as Kokoro results.

## Files

| File | Role |
| --- | --- |
| `lines.json` | Corpus: narrator + character lines, `VoiceProfile` fields, Kokoro voice mapping, macOS fallback voice, frame-accurate target windows. |
| `run-eval.sh` | Harness (`set -euo pipefail`, stdlib-only python3 core): synthesis, measurement, verdicts, `results.json`. |
| `results.json` | Observed output of the committed fallback run on the recording host (see the ADR for host facts). |
| `samples/*.wav` | Real playable samples from that run (16 kHz mono 16-bit). |

The committed `results.json`/`samples/` are from `--mode fallback`
(macOS `say` + `ffmpeg`) on the host recorded inside `results.json`:
Kokoro was **not installed** on that host at recording time
(`kokoro_executable: null`), so no Kokoro wall-clock numbers are
claimed anywhere in this package. Kokoro figures in the ADR are
labelled as documented reference profile, with the exact commands
above to reproduce real ones.

## Offline CI note

Neither this harness nor repo CI (`./scripts/ci-offline.sh`) is part
of the default test path: offline Rust tests use
`RecordedSpeechBackend` + `CachingSpeechAdapter` from
`crates/slate-media/src/speech_adapter.rs`, which need zero model
weights, zero network, and zero external binaries. `LocalCommandSpeechBackend`
(including any Kokoro CLI) is constructed only by explicit opt-in
configuration.
