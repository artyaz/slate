#!/usr/bin/env bash
# SLA-34: Kokoro-82M vs local fallback speech evaluation harness.
#
# --mode fallback (default, zero network, zero downloads):
#   macOS `say` -> ffmpeg 16 kHz mono 16-bit WAV per line in lines.json,
#   or a deterministic PCM tone fallback (stdlib python3) when say or
#   ffmpeg is unavailable. Every line is labelled with the backend that
#   actually produced it; nothing is fabricated.
# --mode kokoro:
#   Requires a Kokoro executable (default: $KOKORO_EXE, else `kokoro` or
#   `kokoro-onnx` on PATH) that accepts the exact argv contract of
#   crates/slate-media/src/speech_adapter.rs `build_local_speech_args`
#     -nostdin --voice <id> --model-revision <rev> --language <lang>
#     --pitch-hz <hz> --rate-wpm <wpm> --delivery <delivery> --text <text>
#   and writes mono 16-bit PCM WAV to stdout (see README.md for a
#   kokoro-onnx wrapper). If no executable is found this exits 2 with
#   setup instructions and writes no results -- it never invents Kokoro
#   numbers.
#
# Measurements per line: wall-clock synthesis seconds, RTF (wall /
# audio duration), sample rate, duration vs target window, timing
# verdict under dialogue_timing.rs policy, peak/RMS dBFS. Output:
# <out>/samples/<line>.wav and <out>/results.json.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

MODE="fallback"
OUT_DIR="${SCRIPT_DIR}"
SAMPLE_RATE="${SPEECH_EVAL_SAMPLE_RATE:-16000}"

usage() {
    cat <<'EOF'
Usage: run-eval.sh [--mode fallback|kokoro] [--out DIR]

  --mode fallback   Zero-download local synthesis (macOS say + ffmpeg,
                    else deterministic PCM tone). Default.
  --mode kokoro     Real Kokoro via $KOKORO_EXE or `kokoro` on PATH,
                    using the LocalCommandSpeechBackend argv contract.
                    Exits 2 with setup instructions if not installed.
  --out DIR         Output directory (samples/ + results.json).
                    Default: this script's directory.
  -h, --help        Show this help.

Environment:
  KOKORO_EXE               Path to a Kokoro CLI honoring the argv contract.
  SPEECH_EVAL_SAMPLE_RATE  Sample rate for committed samples (default 16000).
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --mode)
            [ "$#" -ge 2 ] || { echo "run-eval: --mode needs a value" >&2; exit 2; }
            MODE="$2"
            shift 2
            ;;
        --mode=*)
            MODE="${1#--mode=}"
            shift
            ;;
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

case "${MODE}" in
    fallback|kokoro) ;;
    *)
        echo "run-eval: --mode must be 'fallback' or 'kokoro', got '${MODE}'" >&2
        exit 2
        ;;
esac

command -v python3 >/dev/null 2>&1 || {
    echo "run-eval: python3 is required (stdlib only, no network)" >&2
    exit 2
}

exec python3 - "${SCRIPT_DIR}" "${MODE}" "${OUT_DIR}" "${SAMPLE_RATE}" <<'PY'
import array
import json
import math
import os
import platform
import resource
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import wave
from datetime import datetime, timezone
from pathlib import Path

script_dir = Path(sys.argv[1])
mode = sys.argv[2]
out_dir = Path(sys.argv[3])
sample_rate = int(sys.argv[4])
samples_dir = out_dir / "samples"
samples_dir.mkdir(parents=True, exist_ok=True)

DEFAULT_MAX_SPEEDUP = 1.15   # dialogue_timing.rs DEFAULT_MAX_SPEEDUP_RATIO
HARD_MAX_SPEEDUP = 1.25      # dialogue_timing.rs MAX_SPEEDUP_RATIO_LIMIT


def measure_wav(path):
    with wave.open(str(path), "rb") as wf:
        channels = wf.getnchannels()
        rate = wf.getframerate()
        frames = wf.getnframes()
        raw = wf.readframes(frames)
    samples = array.array("h")
    samples.frombytes(raw[: len(raw) - (len(raw) % 2)])
    if sys.byteorder == "big":
        samples.byteswap()
    peak = max((abs(int(s)) for s in samples), default=0)
    if samples:
        rms = math.sqrt(sum(float(s) * float(s) for s in samples) / len(samples))
    else:
        rms = 0.0
    def dbfs(value):
        return round(20.0 * math.log10(value / 32767.0), 2) if value > 0 else None
    return {
        "sample_rate_hz": rate,
        "channels": channels,
        "duration_ms": round(frames * 1000.0 / rate) if rate else 0,
        "peak_dbfs": dbfs(peak),
        "rms_dbfs": dbfs(rms),
        "bytes": path.stat().st_size,
    }


def verdict(duration_ms, available_ms):
    if available_ms <= 0:
        return "invalid_target_window"
    ratio = duration_ms / available_ms
    if ratio <= 1.0:
        return "fits"
    if ratio <= DEFAULT_MAX_SPEEDUP:
        return "retimed_within_default_policy"
    if ratio <= HARD_MAX_SPEEDUP:
        return "retimed_within_hard_ceiling_only"
    return "needs_shorter_line"


def tone_wav(path, text, pitch_hz, rate_wpm):
    # Deterministic PCM-tone fallback in the spirit of
    # RecordedSpeechBackend: word bursts at the profile pitch/rate.
    # Clearly NOT intelligible speech; used only when no TTS exists.
    words = max(1, len(text.split()))
    duration_ms = max(1, words * 60000 // max(1, int(rate_wpm)))
    total = duration_ms * sample_rate // 1000
    fade = max(1, sample_rate // 50)
    word_frames = max(1, total // words)
    out = array.array("h", bytes(2 * total))
    for i in range(total):
        t = i / sample_rate
        within = i % word_frames
        burst = 1.0 if within < word_frames * 0.85 else 0.25
        env = burst * min(1.0, i / fade) * min(1.0, (total - i) / fade)
        value = 9000.0 * env * (math.sin(2 * math.pi * pitch_hz * t)
                                + 0.35 * math.sin(4 * math.pi * pitch_hz * t)) / 1.35
        out[i] = max(-32767, min(32767, round(value)))
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(out.tobytes())
    return "deterministic-tone (no TTS backend available)"


def synthesize_fallback(line, dest, tmpdir):
    say = shutil.which("say")
    ffmpeg = shutil.which("ffmpeg")
    voice = line["fallbackVoice"].split(" (")[0]
    rate = line.get("fallbackRateWpm") or line["voiceProfile"]["speaking_rate_wpm"]
    if say and ffmpeg:
        aiff = Path(tmpdir) / (line["id"] + ".aiff")
        proc = subprocess.run(
            [say, "-v", voice, "-r", str(int(rate)), "-o", str(aiff), line["text"]],
            capture_output=True, text=True, timeout=120)
        if proc.returncode != 0:
            raise RuntimeError(f"say failed for voice {voice!r}: {proc.stderr.strip()}")
        # Trim leading/trailing near-silence so committed samples stay
        # compact; 16 kHz mono 16-bit matches RecordedSpeechBackend rate.
        proc = subprocess.run(
            [ffmpeg, "-y", "-v", "error", "-i", str(aiff),
             "-af", "silenceremove=start_periods=1:start_threshold=-50dB:start_silence=0.05,"
                    "areverse,silenceremove=start_periods=1:start_threshold=-50dB:start_silence=0.05,areverse",
             "-ar", str(sample_rate), "-ac", "1", "-c:a", "pcm_s16le", str(dest)],
            capture_output=True, text=True, timeout=120)
        if proc.returncode != 0:
            raise RuntimeError(f"ffmpeg failed: {proc.stderr.strip()}")
        return f"macos-say ({voice} @ {int(rate)} wpm) + ffmpeg resample"
    if say:
        raise RuntimeError("say present but ffmpeg missing; cannot produce WAV")
    return tone_wav(dest, line["text"], line["voiceProfile"]["base_pitch_hz"], rate)


def synthesize_kokoro(line, dest, tmpdir, exe):
    vp = line["voiceProfile"]
    argv = [exe, "-nostdin",
            "--voice", vp["voice_id"],
            "--model-revision", vp["model_revision"],
            "--language", vp["language"],
            "--pitch-hz", str(vp["base_pitch_hz"]),
            "--rate-wpm", str(vp["speaking_rate_wpm"]),
            "--delivery", line["delivery"],
            "--text", line["text"]]
    proc = subprocess.run(argv, capture_output=True, timeout=300)
    if proc.returncode != 0:
        tail = proc.stderr.decode("utf-8", "replace").strip()[-500:]
        raise RuntimeError(f"kokoro executable exited {proc.returncode}: {tail}")
    raw = Path(tmpdir) / (line["id"] + ".raw.wav")
    raw.write_bytes(proc.stdout)
    info = measure_wav(raw)  # validate before resampling
    if info["channels"] != 1:
        raise RuntimeError(f"kokoro output must be mono, got {info['channels']} channels")
    ffmpeg = shutil.which("ffmpeg")
    if ffmpeg and info["sample_rate_hz"] != sample_rate:
        proc = subprocess.run(
            [ffmpeg, "-y", "-v", "error", "-i", str(raw),
             "-ar", str(sample_rate), "-ac", "1", "-c:a", "pcm_s16le", str(dest)],
            capture_output=True, text=True, timeout=120)
        if proc.returncode != 0:
            raise RuntimeError(f"ffmpeg resample failed: {proc.stderr.strip()}")
        return f"kokoro ({exe}) native {info['sample_rate_hz']} Hz resampled"
    shutil.copyfile(raw, dest)
    return f"kokoro ({exe}) native {info['sample_rate_hz']} Hz"


def host_info(kokoro_exe):
    info = {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "cpu_count": os.cpu_count(),
        "python": platform.python_version(),
        "say": shutil.which("say"),
        "ffmpeg": shutil.which("ffmpeg"),
        "kokoro_executable": kokoro_exe,
        "piper": shutil.which("piper"),
        "espeak_ng": shutil.which("espeak-ng"),
    }
    if sys.platform == "darwin":
        for key, args in (
            ("cpu_brand", ["sysctl", "-n", "machdep.cpu.brand_string"]),
            ("product_version", ["sw_vers", "-productVersion"]),
        ):
            try:
                out = subprocess.run(args, capture_output=True, text=True, timeout=10)
                if out.returncode == 0 and out.stdout.strip():
                    info[key] = out.stdout.strip()
            except Exception:
                pass
    ffmpeg = shutil.which("ffmpeg")
    if ffmpeg:
        try:
            out = subprocess.run([ffmpeg, "-version"], capture_output=True, text=True, timeout=10)
            info["ffmpeg_version"] = out.stdout.splitlines()[0] if out.stdout else None
        except Exception:
            pass
    return info


def main():
    corpus = json.loads((script_dir / "lines.json").read_text(encoding="utf-8"))
    kokoro_exe = None
    if mode == "kokoro":
        env_exe = os.environ.get("KOKORO_EXE")
        kokoro_exe = env_exe or shutil.which("kokoro") or shutil.which("kokoro-onnx")
        if not kokoro_exe or not os.path.isfile(kokoro_exe):
            print("run-eval: --mode kokoro requires a Kokoro executable.", file=sys.stderr)
            print("  Set KOKORO_EXE=/path/to/kokoro-cli or put `kokoro` on PATH.", file=sys.stderr)
            print("  See benchmarks/speech-evaluation/README.md for the exact", file=sys.stderr)
            print("  kokoro-onnx setup (uv venv + ONNX weights + espeak-ng).", file=sys.stderr)
            print("  No results were written; no Kokoro numbers are fabricated.", file=sys.stderr)
            return 2

    results = []
    total_wall = 0.0
    total_audio_ms = 0
    total_bytes = 0
    with tempfile.TemporaryDirectory(prefix="slate-speech-eval-") as tmpdir:
        for line in corpus["lines"]:
            dest = samples_dir / line["file"]
            available_ms = int(line["targetWindow"]["available_ms"])
            wall0 = time.perf_counter()
            backend_note = ""
            fallback_note = None
            try:
                if mode == "kokoro":
                    backend_note = synthesize_kokoro(line, dest, tmpdir, kokoro_exe)
                else:
                    backend_note = synthesize_fallback(line, dest, tmpdir)
            except Exception as exc:
                if mode != "fallback":
                    raise
                fallback_note = f"primary fallback failed ({exc}); deterministic tone used"
                backend_note = tone_wav(
                    dest, line["text"], line["voiceProfile"]["base_pitch_hz"],
                    line.get("fallbackRateWpm") or line["voiceProfile"]["speaking_rate_wpm"])
            wall_s = time.perf_counter() - wall0
            measured = measure_wav(dest)
            duration_s = measured["duration_ms"] / 1000.0
            ratio = round(measured["duration_ms"] / available_ms, 4) if available_ms else None
            row = {
                "id": line["id"],
                "file": f"samples/{line['file']}",
                "speaker_id": line["speaker_id"],
                "speaker_role": line["speaker_role"],
                "profile": line["profile"],
                "language": line["language"],
                "text": line["text"],
                "delivery": line["delivery"],
                "voice_id": line["voiceProfile"]["voice_id"],
                "model_revision": line["voiceProfile"]["model_revision"],
                "speaking_rate_wpm": line["voiceProfile"]["speaking_rate_wpm"],
                "backend": backend_note,
            }
            if fallback_note:
                row["fallback_note"] = fallback_note
            row.update({
                "wall_clock_seconds": round(wall_s, 4),
                "rtf": round(wall_s / duration_s, 4) if duration_s > 0 else None,
                "sample_rate_hz": measured["sample_rate_hz"],
                "channels": measured["channels"],
                "duration_ms": measured["duration_ms"],
                "target_available_ms": available_ms,
                "duration_ratio_to_target": ratio,
                "timing_verdict": verdict(measured["duration_ms"], available_ms),
                "peak_dbfs": measured["peak_dbfs"],
                "rms_dbfs": measured["rms_dbfs"],
                "bytes": measured["bytes"],
            })
            results.append(row)
            total_wall += wall_s
            total_audio_ms += measured["duration_ms"]
            total_bytes += measured["bytes"]
            print(f"[eval] mode={mode} id={row['id']} backend={backend_note!r} "
                  f"wall={wall_s:.3f}s rtf={row['rtf']} rate={measured['sample_rate_hz']} "
                  f"duration_ms={measured['duration_ms']} target_ms={available_ms} "
                  f"ratio={ratio} verdict={row['timing_verdict']} "
                  f"peak_dbfs={measured['peak_dbfs']} rms_dbfs={measured['rms_dbfs']} "
                  f"bytes={measured['bytes']}")

    rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    # ru_maxrss is bytes on macOS and KiB on Linux.
    rss_bytes = rss if sys.platform == "darwin" else rss * 1024
    report = {
        "schema": "slate.speech-evaluation-results",
        "schemaVersion": 1,
        "issue": "SLA-34",
        "mode": mode,
        "generated_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "lines_source": "lines.json",
        "sample_rate_hz_for_samples": sample_rate,
        "timing_policy": {
            "default_max_speedup_ratio": DEFAULT_MAX_SPEEDUP,
            "hard_max_speedup_ratio": HARD_MAX_SPEEDUP,
            "source": "crates/slate-media/src/dialogue_timing.rs",
        },
        "host": host_info(kokoro_exe if mode == "kokoro" else
                          (os.environ.get("KOKORO_EXE") or shutil.which("kokoro")
                           or shutil.which("kokoro-onnx"))),
        "child_max_rss_bytes": int(rss_bytes),
        "summary": {
            "lines": len(results),
            "total_wall_clock_seconds": round(total_wall, 4),
            "total_audio_ms": total_audio_ms,
            "overall_rtf": round(total_wall / (total_audio_ms / 1000.0), 4)
                           if total_audio_ms else None,
            "total_sample_bytes": total_bytes,
        },
        "results": results,
    }
    out_path = out_dir / "results.json"
    out_path.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"[eval] wrote {out_path} (mode={mode}, lines={len(results)}, "
          f"total_wall={report['summary']['total_wall_clock_seconds']}s, "
          f"overall_rtf={report['summary']['overall_rtf']}, "
          f"sample_bytes={total_bytes})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
PY
