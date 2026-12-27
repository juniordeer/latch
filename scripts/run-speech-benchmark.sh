#!/usr/bin/env bash
# Push-to-talk speech benchmark: Cohere Transcribe 2.0 Nano through
# cohere-transcribe-rs (MLX backend) on a 20-command corpus synthesized locally
# with macOS `say`.
#
#   scripts/run-speech-benchmark.sh [--out path.json]
#
# Prerequisites:
#   scripts/fetch-models.sh speech
#   scripts/build-macos.sh --with-speech
#   (macOS 14+, full Xcode with the Metal toolchain, cmake)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

APP_BIN="dist/Latch.app/Contents/MacOS/latch-app"
MODEL_DIR="models/speech/cohere-transcribe-2.0-nano"
MANIFEST="benchmarks/speech/manifest.json"
OUT="benchmarks/results/cohere-transcribe-2.0-nano.json"
LANGUAGE="${LATCH_SPEECH_LANG:-en}"
TRANSCRIPT_MODE="${LATCH_SPEECH_MODE:-clean}"

while [ $# -gt 0 ]; do
  case "$1" in
    --out) shift; OUT="${1:?--out needs a path}" ;;
    -h|--help) sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

if [ "$(uname -s)" != "Darwin" ] || [ "$(uname -m)" != "arm64" ]; then
  echo "run-speech-benchmark.sh must run on an Apple Silicon Mac (macOS 14+)." >&2
  exit 2
fi
[ -x "$APP_BIN" ] || { echo "Missing $APP_BIN. Run scripts/build-macos.sh --with-speech first." >&2; exit 2; }
for f in config.json processor_config.json tokenizer.json model.safetensors; do
  [ -f "$MODEL_DIR/$f" ] || { echo "Missing $MODEL_DIR/$f. Run scripts/fetch-models.sh speech first." >&2; exit 2; }
done

if [ ! -f "benchmarks/speech/audio/s01.wav" ]; then
  echo "==> Generating 20-command speech corpus with macOS say"
  scripts/gen-speech-corpus.sh
fi

echo "==> Running Cohere Transcribe 2.0 Nano benchmark (language=$LANGUAGE, transcript_mode=$TRANSCRIPT_MODE)"
"$APP_BIN" \
  --speech-bench "$MANIFEST" \
  --speech-model-dir "$MODEL_DIR" \
  --language "$LANGUAGE" \
  --transcript-mode "$TRANSCRIPT_MODE" \
  --out "$OUT"
echo "Wrote $OUT"
