#!/usr/bin/env bash
# Reproducible push-to-talk command corpus, synthesized locally with macOS
# `say` (voice Samantha) and converted to 16 kHz mono 16-bit PCM WAV.
#   scripts/gen-speech-corpus.sh
# Output: benchmarks/speech/audio/s01.wav ... s20.wav
# The reference transcripts live in benchmarks/speech/manifest.json.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
if [ "$(uname -s)" != "Darwin" ]; then
  echo "gen-speech-corpus.sh uses macOS say/afconvert and must run on macOS." >&2
  exit 2
fi
VOICE="${LATCH_SAY_VOICE:-Samantha}"
OUT="benchmarks/speech/audio"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/latch-speech.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$OUT"
while IFS=$'\t' read -r id text; do
  [ -n "${id:-}" ] || continue
  say -v "$VOICE" -r 175 -o "$TMP/$id.aiff" --data-format=LEI16@16000 "$text"
  afconvert -f WAVE -d LEI16@16000 -c 1 "$TMP/$id.aiff" "$OUT/$id.wav"
  echo "generated $OUT/$id.wav  ($text)"
done < benchmarks/speech/phrases.tsv
echo "Done: 20 WAV files in $OUT. Manifest: benchmarks/speech/manifest.json"
