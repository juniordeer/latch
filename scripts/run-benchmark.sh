#!/usr/bin/env bash
# Reproducible 20-task benchmark on Apple Silicon.
#
#   scripts/run-benchmark.sh [--ax-only] [--out-dir DIR]
#
# What it does:
#   1. starts the two native fixture apps (dist/fixtures/*.app) and waits for
#      their loopback control endpoints;
#   2. runs the real dist/Latch.app in automation mode against them with
#      Accessibility only (--mode ax), recording process RSS;
#   3. for each downloaded vision candidate, starts a loopback-only
#      llama-server (Metal), waits for /health, runs the same 20 tasks in
#      --mode ax+vision, samples the server's RSS separately, then stops it;
#   4. writes benchmarks/results/<run>/report.md and gate.json. Vision is only
#      recommended for shipping if gate.json says ship_vision=true.
#
# Prerequisites:
#   scripts/fetch-models.sh
#   scripts/build-macos.sh --with-vision --fixtures
#   cargo build --release --target aarch64-apple-darwin -p latch-bench
#   llama-server (llama.cpp with Metal, e.g. `brew install llama.cpp`)
#   Accessibility permission granted to dist/Latch.app
#
# Do not use the mouse/keyboard on the Mac while the benchmark is running.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TARGET="aarch64-apple-darwin"
APP_BIN="dist/Latch.app/Contents/MacOS/latch-app"
APP_BUNDLE="dist/Latch.app"
BENCH="target/$TARGET/release/latch-bench"
TASKS="benchmarks/tasks.json"
LLAMA_SERVER="${LLAMA_SERVER:-llama-server}"
VISION_PORT="${LATCH_VISION_PORT:-8080}"
VISION_URL="http://127.0.0.1:$VISION_PORT"
AX_ONLY=0
OUT_DIR=""

while [ $# -gt 0 ]; do
  case "$1" in
    --ax-only) AX_ONLY=1 ;;
    --out-dir) shift; OUT_DIR="${1:?--out-dir needs a directory}" ;;
    -h|--help) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

if [ "$(uname -s)" != "Darwin" ] || [ "$(uname -m)" != "arm64" ]; then
  echo "run-benchmark.sh must run on an Apple Silicon Mac." >&2
  exit 2
fi
[ -x "$APP_BIN" ] || { echo "Missing $APP_BIN. Run scripts/build-macos.sh --with-vision --fixtures first." >&2; exit 2; }
[ -x "dist/fixtures/DeskFixture.app/Contents/MacOS/latch-desk-fixture" ] || { echo "Missing DeskFixture.app. Rebuild with --fixtures." >&2; exit 2; }
[ -x "dist/fixtures/InboxFixture.app/Contents/MacOS/latch-inbox-fixture" ] || { echo "Missing InboxFixture.app. Rebuild with --fixtures." >&2; exit 2; }

if [ -z "$OUT_DIR" ]; then
  OUT_DIR="benchmarks/results/run-$(date -u +%Y%m%d-%H%M%S)"
fi
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

if [ ! -x "$BENCH" ]; then
  echo "==> Building latch-bench"
  cargo build --release --target "$TARGET" -p latch-bench
fi

cleanup() {
  if [ -n "${SERVER_PID:-}" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  pkill -f "DeskFixture.app/Contents/MacOS/latch-desk-fixture" 2>/dev/null || true
  pkill -f "InboxFixture.app/Contents/MacOS/latch-inbox-fixture" 2>/dev/null || true
}
trap cleanup EXIT

wait_http() {
  local url="$1" tries="${2:-100}"
  local i=0
  while [ "$i" -lt "$tries" ]; do
    if curl -fsS --max-time 1 "$url" >/dev/null 2>&1; then
      return 0
    fi
    i=$((i + 1))
    sleep 0.2
  done
  return 1
}

echo "==> Starting fixture apps"
pkill -f "DeskFixture.app/Contents/MacOS/latch-desk-fixture" 2>/dev/null || true
pkill -f "InboxFixture.app/Contents/MacOS/latch-inbox-fixture" 2>/dev/null || true
sleep 0.5
open -na "$ROOT/dist/fixtures/DeskFixture.app"
open -na "$ROOT/dist/fixtures/InboxFixture.app"
wait_http "http://127.0.0.1:47651/state" 80 || { echo "DeskFixture control endpoint did not start." >&2; exit 1; }
wait_http "http://127.0.0.1:47652/state" 80 || { echo "InboxFixture control endpoint did not start." >&2; exit 1; }

# Record environment next to raw data.
{
  echo "date_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "hardware=$(sysctl -n machdep.cpu.brand_string 2>/dev/null || true)"
  echo "os=$(sw_vers -productVersion 2>/dev/null || true) ($(sw_vers -buildVersion 2>/dev/null || true))"
  echo "memory_bytes=$(sysctl -n hw.memsize 2>/dev/null || true)"
  echo "rustc=$(rustc --version 2>/dev/null || true)"
  echo "llama_server=$("$LLAMA_SERVER" --version 2>&1 | head -3 | tr '\n' ' ' || true)"
  echo "app_build=$(cat dist/Latch.app/Contents/Resources/build-info.txt 2>/dev/null || true)"
  echo "display=$(system_profiler SPDisplaysDataType 2>/dev/null | grep -E 'Resolution|UI Looks like' | head -4 | tr '\n' ' ' || true)"
} > "$OUT_DIR/environment.txt"

echo "==> Accessibility-only run (20 tasks)"
"$BENCH" run \
  --tasks "$TASKS" \
  --mode ax \
  --app "$APP_BIN" \
  --app-bundle "$APP_BUNDLE" \
  --out "$OUT_DIR/ax.json" \
  --timeout-ms 60000 \
  --settle-ms 120

VISION_RESULTS=()
VISION_COUNT=0
if [ "$AX_ONLY" = "0" ]; then
  if ! command -v "$LLAMA_SERVER" >/dev/null 2>&1; then
    echo "!! $LLAMA_SERVER not found; skipping vision runs (gate needs at least one)."
  else
    for model in ui-tars-2b-sft qwen3-vl-2b-instruct; do
      case "$model" in
        ui-tars-2b-sft)
          MDIR="$ROOT/models/vision/ui-tars-2b-sft"
          MODEL_FILE="$MDIR/UI-TARS-2B-SFT-Q4_K_M.gguf"
          MMPROJ="$MDIR/mmproj-UI-TARS-2B-SFT-f16.gguf"
          ;;
        qwen3-vl-2b-instruct)
          MDIR="$ROOT/models/vision/qwen3-vl-2b-instruct"
          MODEL_FILE="$MDIR/Qwen3VL-2B-Instruct-Q4_K_M.gguf"
          MMPROJ="$MDIR/mmproj-Qwen3VL-2B-Instruct-F16.gguf"
          ;;
      esac
      if [ ! -f "$MODEL_FILE" ] || [ ! -f "$MMPROJ" ]; then
        echo "!! Skipping $model: model files missing under $MDIR (run scripts/fetch-models.sh all)."
        continue
      fi

      echo "==> Starting local llama-server for $model on $VISION_URL (Metal)"
      SERVER_LOG="$OUT_DIR/llama-server-$model.log"
      "$LLAMA_SERVER" \
        -m "$MODEL_FILE" \
        --mmproj "$MMPROJ" \
        -c 4096 \
        -ngl 99 \
        --jinja \
        --host 127.0.0.1 \
        --port "$VISION_PORT" \
        >"$SERVER_LOG" 2>&1 &
      SERVER_PID=$!
      if ! wait_http "$VISION_URL/health" 1200; then
        echo "!! llama-server for $model did not become healthy; see $SERVER_LOG" >&2
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
        SERVER_PID=""
        continue
      fi

      echo "==> AX + vision run: $model (20 tasks)"
      "$BENCH" run \
        --tasks "$TASKS" \
        --mode ax+vision \
        --model "$model" \
        --app "$APP_BIN" \
        --app-bundle "$APP_BUNDLE" \
        --vision-url "$VISION_URL" \
        --model-server-pid "$SERVER_PID" \
        --model-size-path "$MDIR" \
        --out "$OUT_DIR/$model.json" \
        --timeout-ms 90000 \
        --settle-ms 120
      VISION_RESULTS+=("$OUT_DIR/$model.json")
      VISION_COUNT=$((VISION_COUNT + 1))

      kill "$SERVER_PID" 2>/dev/null || true
      wait "$SERVER_PID" 2>/dev/null || true
      SERVER_PID=""
      # Give the port and Metal memory a moment to settle before the next model.
      sleep 2
    done
  fi
fi

echo "==> Rendering report"
REPORT_ARGS=(--results "$OUT_DIR/ax.json")
if [ "$VISION_COUNT" -gt 0 ]; then
  for v in "${VISION_RESULTS[@]}"; do REPORT_ARGS+=(--results "$v"); done
fi
"$BENCH" report "${REPORT_ARGS[@]}" --out "$OUT_DIR/report.md"

if [ "$VISION_COUNT" -gt 0 ]; then
  GATE_ARGS=(--ax "$OUT_DIR/ax.json")
  for v in "${VISION_RESULTS[@]}"; do GATE_ARGS+=(--vision "$v"); done
  echo "==> Applying pre-registered vision ship gate"
  "$BENCH" gate "${GATE_ARGS[@]}" --out "$OUT_DIR/gate.json"
else
  echo "==> No vision results; skipping gate (vision stays off)."
fi

echo "Results: $OUT_DIR"
echo "  report: $OUT_DIR/report.md"
[ -f "$OUT_DIR/gate.json" ] && echo "  gate:   $OUT_DIR/gate.json"
