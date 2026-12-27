#!/usr/bin/env bash
# Optional model downloader for benchmarks. The app itself never downloads
# anything, and typed commands do not need any of these files.
#
#   scripts/fetch-models.sh whisper        # ggml-tiny.en.bin (77.7 MB, MIT)
#   scripts/fetch-models.sh ui-tars        # UI-TARS-2B-SFT Q4_K_M + mmproj (2.45 GB, Apache-2.0)
#   scripts/fetch-models.sh qwen3-vl       # Qwen3-VL-2B-Instruct Q4_K_M + mmproj F16 (1.93 GB, Apache-2.0)
#   scripts/fetch-models.sh all
#
# Every file is checked against the SHA-256 from the Hugging Face LFS metadata
# recorded below. Downloads are resumable; nothing is executed.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MODELS_DIR="${LATCH_MODELS_DIR:-$ROOT/models}"
mkdir -p "$MODELS_DIR"

fetch() {
  local repo="$1" file="$2" dest="$3" sha="$4"
  mkdir -p "$(dirname "$dest")"
  if [ -f "$dest" ] && printf '%s  %s\n' "$sha" "$dest" | shasum -a 256 -c - >/dev/null 2>&1; then
    echo "ok (cached)  $dest"
    return 0
  fi
  echo "download     $repo/$file"
  curl --fail --location --retry 3 --retry-delay 2 --continue-at - \
    --output "$dest.part" \
    "https://huggingface.co/$repo/resolve/main/$file?download=true"
  mv "$dest.part" "$dest"
  if ! printf '%s  %s\n' "$sha" "$dest" | shasum -a 256 -c - >/dev/null 2>&1; then
    echo "SHA-256 mismatch for $dest" >&2
    rm -f "$dest"
    exit 1
  fi
  echo "verified     $dest"
}

fetch_whisper() {
  fetch "ggerganov/whisper.cpp" "ggml-tiny.en.bin" \
    "$MODELS_DIR/whisper/ggml-tiny.en.bin" \
    "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f"
}

fetch_ui_tars() {
  local dir="$MODELS_DIR/vision/ui-tars-2b-sft"
  fetch "bartowski/UI-TARS-2B-SFT-GGUF" "UI-TARS-2B-SFT-Q4_K_M.gguf" \
    "$dir/UI-TARS-2B-SFT-Q4_K_M.gguf" \
    "f316ecef2e2e8fa9a29e81ba2c9efa8ea6f408241e175331332960c7160e9c53"
  fetch "bartowski/UI-TARS-2B-SFT-GGUF" "mmproj-UI-TARS-2B-SFT-f16.gguf" \
    "$dir/mmproj-UI-TARS-2B-SFT-f16.gguf" \
    "b9c248c4ff9770b3cd82d0ed5b5d377ea02500d8d22368db9b7c2d4476b32ce8"
}

fetch_qwen3_vl() {
  local dir="$MODELS_DIR/vision/qwen3-vl-2b-instruct"
  fetch "Qwen/Qwen3-VL-2B-Instruct-GGUF" "Qwen3VL-2B-Instruct-Q4_K_M.gguf" \
    "$dir/Qwen3VL-2B-Instruct-Q4_K_M.gguf" \
    "089d75c52f4b7ffc56ba998ffc50aae89fcafc755f9e7208aacca281dca6c2ae"
  fetch "Qwen/Qwen3-VL-2B-Instruct-GGUF" "mmproj-Qwen3VL-2B-Instruct-F16.gguf" \
    "$dir/mmproj-Qwen3VL-2B-Instruct-F16.gguf" \
    "c3d5afbef5287953acd57b4043d2269456e5761a4eaccb3b71b062996970aea5"
}

case "${1:-all}" in
  whisper) fetch_whisper ;;
  ui-tars) fetch_ui_tars ;;
  qwen3-vl) fetch_qwen3_vl ;;
  all) fetch_whisper; fetch_ui_tars; fetch_qwen3_vl ;;
  *) echo "usage: $0 [whisper|ui-tars|qwen3-vl|all]" >&2; exit 2 ;;
esac

echo "Model licenses: Whisper Tiny (MIT, whisper.cpp); UI-TARS-2B-SFT (Apache-2.0, ByteDance-Seed); Qwen3-VL-2B-Instruct (Apache-2.0, Qwen). See docs/MODEL_EVALUATION.md."
