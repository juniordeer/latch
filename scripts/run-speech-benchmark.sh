#!/usr/bin/env bash
# Push-to-talk speech benchmark: Whisper Tiny via whisper-rs on a 20-command
# corpus synthesized locally with macOS `say`.
#
#   scripts/run-speech-benchmark.sh [--out path.json]
#
# Prerequisites:
#   scripts/fetch-models.sh whisper
#   scripts/build-macos.sh --with-whisper
#   (or build Latch.app with --with-vision --with-whisper)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

APP_BIN="dist/Latch.app/Contents/MacOS/latch-app"
MODEL="models/whisper/ggml-tiny.en.bin"
MANIFEST="benchmarks/speech/manifest.json"
OUT="benchmarks/results/whisper-tiny.json"
LANGUAGE="${LATCH_SPEECH_LANG:-en}"
THREADS="${LATCH_WHISPER_THREADS:-4}"

while [ $# -gt 0 ]; do
  case "$1" in
    --out) shift; OUT="${1:?--out needs a path}" ;;
    -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

if [ "$(uname -s)" != "Darwin" ]; then
  echo "run-speech-benchmark.sh must run on macOS." >&2
  exit 2
fi
[ -x "$APP_BIN" ] || { echo "Missing $APP_BIN. Run scripts/build-macos.sh --with-whisper first." >&2; exit 2; }
[ -f "$MODEL" ] || { echo "Missing $MODEL. Run scripts/fetch-models.sh whisper first." >&2; exit 2; }

if [ ! -f "benchmarks/speech/audio/s01.wav" ]; then
  echo "==> Generating 20-command speech corpus with macOS say"
  scripts/gen-speech-corpus.sh
fi

echo "==> Running Whisper Tiny benchmark (language=$LANGUAGE, threads=$THREADS)"
"$APP_BIN" \
  --speech-bench "$MANIFEST" \
  --whisper-model "$MODEL" \
  --language "$LANGUAGE" \
  --threads "$THREADS" \
  --out "$OUT"
echo "Wrote $OUT"
