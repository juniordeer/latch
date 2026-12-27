#!/usr/bin/env bash
# Build Apple Silicon (arm64) Latch and optionally the two benchmark fixtures.
#
#   scripts/build-macos.sh                         # typed commands only, smallest app
#   scripts/build-macos.sh --with-vision           # + local vision fallback client
#   scripts/build-macos.sh --with-whisper          # + push-to-talk (whisper-rs / cmake)
#   scripts/build-macos.sh --with-vision --with-whisper --fixtures
#
# Outputs:
#   dist/Latch.app
#   dist/fixtures/DeskFixture.app, dist/fixtures/InboxFixture.app (with --fixtures)
#
# Requirements: macOS 13+, Apple Silicon, Xcode Command Line Tools, Rust with the
# aarch64-apple-darwin target (`rustup target add aarch64-apple-darwin`), cmake
# when --with-whisper is used. No browser runtime and no model downloads occur here.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TARGET="aarch64-apple-darwin"
FEATURES=""
BUILD_FIXTURES=0
PROFILE="release"
SIGN_IDENTITY="${LATCH_SIGN_IDENTITY:--}"

while [ $# -gt 0 ]; do
  case "$1" in
    --with-vision) FEATURES="${FEATURES:+$FEATURES,}vision" ;;
    --with-whisper) FEATURES="${FEATURES:+$FEATURES,}whisper" ;;
    --fixtures) BUILD_FIXTURES=1 ;;
    --debug) PROFILE="debug" ;;
    --sign) shift; SIGN_IDENTITY="${1:?--sign needs an identity}" ;;
    -h|--help)
      sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

if [ "$(uname -s)" != "Darwin" ] || [ "$(uname -m)" != "arm64" ]; then
  echo "build-macos.sh must run on an Apple Silicon Mac (found $(uname -s) $(uname -m))." >&2
  echo "The source can be cross-checked elsewhere with: cargo check --workspace --target aarch64-apple-darwin" >&2
  exit 2
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust from https://rustup.rs and run: rustup target add aarch64-apple-darwin" >&2
  exit 2
fi
if command -v rustup >/dev/null 2>&1; then
  if ! rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
    echo "Rust target $TARGET is missing. Run: rustup target add $TARGET" >&2
    exit 2
  fi
fi
if printf '%s' "$FEATURES" | grep -q whisper && ! command -v cmake >/dev/null 2>&1; then
  echo "--with-whisper needs cmake (brew install cmake) to build whisper.cpp through whisper-rs." >&2
  exit 2
fi

CARGO_FLAGS=(build --locked --target "$TARGET")
if [ "$PROFILE" = "release" ]; then
  CARGO_FLAGS+=(--release)
fi

echo "==> Building latch-app ($TARGET, profile=$PROFILE, features=${FEATURES:-none})"
if [ -n "$FEATURES" ]; then
  cargo "${CARGO_FLAGS[@]}" -p latch-app --features "$FEATURES"
else
  cargo "${CARGO_FLAGS[@]}" -p latch-app
fi

PROFILE_DIR="$PROFILE"
APP_SRC="target/$TARGET/$PROFILE_DIR/latch-app"
APP_DST="dist/Latch.app"
rm -rf "$APP_DST"
mkdir -p "$APP_DST/Contents/MacOS" "$APP_DST/Contents/Resources"
cp "$APP_SRC" "$APP_DST/Contents/MacOS/latch-app"
cp packaging/Latch-Info.plist "$APP_DST/Contents/Info.plist"
printf 'Latch %s (%s, features: %s)\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$TARGET" "${FEATURES:-typed-only}" > "$APP_DST/Contents/Resources/build-info.txt"
codesign --force --sign "$SIGN_IDENTITY" --timestamp=none "$APP_DST" >/dev/null
echo "    $APP_DST ($(du -sh "$APP_DST" | awk '{print $1}'))"

if [ "$BUILD_FIXTURES" = "1" ]; then
  echo "==> Building benchmark fixture apps"
  cargo "${CARGO_FLAGS[@]}" -p latch-fixtures --bins
  for pair in "Desk:latch-desk-fixture" "Inbox:latch-inbox-fixture"; do
    NAME="${pair%%:*}"
    BIN="${pair##*:}"
    DST="dist/fixtures/${NAME}Fixture.app"
    rm -rf "$DST"
    mkdir -p "$DST/Contents/MacOS"
    cp "target/$TARGET/$PROFILE_DIR/$BIN" "$DST/Contents/MacOS/$BIN"
    cp "packaging/${NAME}Fixture-Info.plist" "$DST/Contents/Info.plist"
    codesign --force --sign "$SIGN_IDENTITY" --timestamp=none "$DST" >/dev/null
    echo "    $DST"
  done
fi

echo "Done. Launch with: open dist/Latch.app   (see docs/PERMISSIONS.md for first-run permissions)"
