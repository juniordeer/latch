# Latch

**Offline-first, confirmation-first macOS desktop assistant in Rust for Apple Silicon.**

Type a command or hold a hotkey to speak. Latch locates the intended control with the macOS Accessibility API, dims nothing and changes nothing yet: it draws a native highlight around the control and waits. `⌥↩` confirms; `⌃⌥⌘.` (global Stop) cancels anything pending. Only after confirmation does Latch click, type, scroll, or focus.

- **Native, not a browser.** AppKit + CoreGraphics overlay, `AXUIElement` accessibility, Carbon global hotkeys. No Electron, no WebView, no bundled runtime.
- **Typed commands need no models.** The default build is a small AX-only app. Models are optional Cargo features used only for push-to-talk and an opt-in vision fallback.
- **Deterministic core.** One small command grammar, explicit scoring, and a hard rule: an ambiguous target or a changed active window cancels instead of guessing.
- **Offline by default.** No cloud APIs, no telemetry, no continuous recording, no background screenshots. The optional vision client refuses any non-loopback URL. Screenshots are captured only on demand for the selected window; audio is kept in memory.

> **Verification status.** The workspace was authored and tested on a Linux arm64 host. `cargo test --workspace` passes there; the macOS binaries (`latch-app`, both fixtures) type-check and link-check against `aarch64-apple-darwin` with `cargo check --target aarch64-apple-darwin`, and the Whisper module compiles on the host against `whisper-rs 0.16`. **Nothing in this repository has been executed on macOS yet** (no AppKit, TCC, Metal or `llama.cpp` runtime was available here), and no benchmark numbers are claimed. `scripts/build-macos.sh` and `scripts/run-benchmark.sh` are the runnable hand-off for an Apple Silicon Mac.

## The workflow

1. **Aim at an allowlisted app.** Click its window, then press `⌥Space` (or choose *Open Latch* from the menu bar item). The panel records that frontmost app as the target. The MVP allowlist holds exactly **two explicitly selected apps**.
2. **Say or type one command.** Type `click Save Draft` and press `↩`; or hold `⌥V`, speak, and release. Push-to-talk transcribes locally with Whisper Tiny (`whisper` feature + model file) and submits the text.
3. **Preview.** Latch activates the target app, reads only its focused window's accessibility tree, resolves the target, and highlights it with a click-through overlay. The target app stays frontmost and key. The HUD shows the command, the resolved control, and the confirm/stop shortcuts.
4. **Confirm or cancel.** `⌥↩` re-checks the frontmost app, focused window, window geometry, and (for AX targets) the control itself. If anything changed while the preview was open, Latch cancels without acting. `⌃⌥⌘.` cancels from any state. Only then does the action execute.

### Hotkeys

| Shortcut | Action |
|---|---|
| `⌥Space` | Open Latch's command panel |
| hold `⌥V` | Push-to-talk (release to transcribe and submit) |
| `⌥↩` | Confirm the pending preview |
| `⌃⌥⌘.` | **Global Stop** — cancel a pending preview, in-flight vision request, recording, or transcription |

### Commands

| Command | Behavior |
|---|---|
| `click <target>` (aliases `press`, `tap`) | Find an actionable control by title/description/identifier in the active window |
| `focus <target>` | Focus a labelled editable text field |
| `type <text>` or `type "<text>"` | Write text to the currently focused editable text field |
| `scroll up\|down [by] [N] [lines]` | Scroll the unique scroll area; `N` defaults to 3, max 20 |

One command at a time. Semicolons and newlines in `click`/`focus` are rejected rather than treated as multiple steps. Matching is case-insensitive with collapsed whitespace, prefers exact labels, then whole-word phrase matches, and **cancels on a tie**. `type` requires exactly one focused text field; `scroll` requires exactly one scroll area in the active window (otherwise it cancels as ambiguous).

## Build and run on Apple Silicon

Requirements: macOS 13+, Apple Silicon, Xcode Command Line Tools, Rust (`rustup target add aarch64-apple-darwin`), and `cmake` only if you want push-to-talk.

```bash
# Typed-only build: smallest app, no model runtime, no model downloads.
./scripts/build-macos.sh
open dist/Latch.app
```

For the optional features and benchmark harness:

```bash
./scripts/build-macos.sh --with-vision --with-whisper --fixtures
```

- `--with-vision` compiles the local vision fallback client (still off in `config.json` until enabled or gated on).
- `--with-whisper` compiles push-to-talk (`cpal` + `whisper-rs`); requires `cmake`.
- `--fixtures` builds the two benchmark apps into `dist/fixtures/`.

`dist/Latch.app` is an ad-hoc signed, menu-bar-only (`LSUIElement`) app bundle. After it opens, select the two allowed apps from the Latch menu: **Choose Allowed Apps…**. The allowlist and all settings are stored at `~/Library/Application Support/Latch/config.json` (see `config/latch.example.json`). First-run permission steps are in [docs/PERMISSIONS.md](docs/PERMISSIONS.md).

If macOS does not show the Latch item, launch from Terminal to see diagnostics:

```bash
dist/Latch.app/Contents/MacOS/latch-app
```

### Permissions

| Permission | When it is needed |
|---|---|
| **Accessibility** | Always: read the focused window's AX tree, press/focus controls, write text values, post synthetic clicks/scroll events, draw/confirm previews |
| **Screen Recording** | Only when the optional vision fallback is enabled and the AX tree has no matching control |
| **Microphone** | Only when holding push-to-talk |
| Input Monitoring | Not required: global shortcuts use Carbon `RegisterEventHotKey` through `global-hotkey` |

Details, Settings deep links, reset commands, and the ad-hoc signing caveat are in [docs/PERMISSIONS.md](docs/PERMISSIONS.md).

## Optional models

The default build is typed-only. The menu-bar app never downloads a model.

- **Push-to-talk:** Whisper Tiny via [`whisper-rs`](https://crates.io/crates/whisper-rs) `0.16.0` (`ggml-tiny.en.bin`, 77.7 MB, MIT). Enable with `--with-whisper`, download with `scripts/fetch-models.sh whisper`, and point `speech.whisper_model` at the file. The model is preloaded in the background; recordings stay in memory and are resampled to 16 kHz mono before transcription.
- **Vision fallback (benchmark-gated):** AX is always tried first. Only when no accessible control matches a `click`/`focus` command, and only if `vision.mode` is `fallback`, Latch captures **that one window** on demand, sends it to a loopback-only OpenAI-compatible server, highlights the returned point, and still requires confirmation. The two candidates are **UI-TARS-2B-SFT** and **Qwen3-VL-2B-Instruct**, both Apache-2.0, both served locally by `llama.cpp`/Metal. Rationale, model cards, licenses, disk sizes and runtime trade-offs are in [docs/MODEL_EVALUATION.md](docs/MODEL_EVALUATION.md).

Vision ships only if it beats Accessibility-only on the same 20 tasks under pre-registered criteria (≥ +10 percentage points success and ≥ +2 tasks, wrong-target rate increase ≤ 5 points, p95 time to preview ≤ 6000 ms). `latch-bench gate` applies that rule and records the decision. Until the benchmark has been run on Apple Silicon, the default and recommended build keeps vision off.

## Benchmarks

Everything is scripted:

```bash
# 1. Optional models (network is used only by this download script)
./scripts/fetch-models.sh all

# 2. Build benchmark-capable app, fixtures and runner
./scripts/build-macos.sh --with-vision --with-whisper --fixtures
cargo build --release --target aarch64-apple-darwin -p latch-bench
# also needs `llama-server` (llama.cpp with Metal) on PATH for vision runs

# 3. Push-to-talk: 20 synthesized commands through Whisper Tiny
./scripts/run-speech-benchmark.sh

# 4. 20 GUI tasks: AX-only, then AX + UI-TARS-2B-SFT, then AX + Qwen3-VL-2B-Instruct
./scripts/run-benchmark.sh

# 5. Read the generated artifacts
cat benchmarks/results/run-*/report.md
cat benchmarks/results/run-*/gate.json
```

The runner starts the two fixture apps, runs the real `dist/Latch.app` (automation JSONL protocol, same resolution/overlay/confirmation/execution code), measures wall-clock time to preview, samples peak RSS every 20 ms, verifies fixture state after every task, and writes raw JSON plus a Markdown report. Metrics and protocol are specified in [docs/BENCHMARK.md](docs/BENCHMARK.md). The task set: 15 AX-target tasks (click, type, focus, scroll across both fixtures) and 5 click tasks on controls drawn in a custom canvas and deliberately absent from the AX tree.

`benchmarks/results/README.md` explains why no measured numbers are committed yet and exactly what a real run produces.

## Safety and privacy properties

- **Confirm before acting** is enforced by `WorkflowGate` (`latch-core`): one preview token, one confirmation, execution only after re-validation. A second confirm is rejected.
- **Cancel rather than guess** on equal-scoring AX matches, multiple focused text fields, multiple scroll areas, missing targets, or any frontmost-app / focused-window / window-frame / control-frame change during preview. A 30 ms main-loop tick watches the active window while a preview is pending.
- **Two apps only.** The allowlist is validated to at most two distinct bundle IDs; commands in any other app are refused before preview.
- **One step only.** No loops, no action history, no multi-step automation, no continuous recording.
- **Screenshots:** only the selected window (`screencapture -l <CGWindowID> -o`), only on demand when AX has no match and vision fallback is enabled. The temporary PNG is read into memory and deleted immediately; it is never written anywhere else.
- **Audio:** held in an in-memory `Vec<f32>` while the push-to-talk key is down; never saved. No speech model runs unless push-to-talk is used. No Speech Recognition framework, no cloud speech API.
- **Network:** there is no network code in the typed-only build. The vision client is loopback-only (`127.0.0.1`, `localhost`, `::1`), rejects HTTPS, paths, userinfo and other hosts, and refuses non-loopback resolved addresses. Only the build-time `fetch-models.sh` script downloads models.
- **No telemetry, no analytics, no update check.**

## MVP limits (on purpose)

- Exactly two allowlisted apps; one command; one confirmation; click, type, scroll, focus.
- `focus` is limited to editable text fields so the target is unambiguous.
- `type` writes the `AXValue` of the focused text field; it does not synthesize per-character keyboard events.
- `scroll` needs a unique `AXScrollArea`; if an app exposes several, the command cancels rather than guessing. There is no scroll-target syntax in this MVP.
- Vision fallback is attempted only for `click` and `focus` commands and only after an AX `NotFound`; AX ambiguity cancels immediately and never asks a model.
- Conversations/chat UI, multi-monitor edge cases beyond screen selection, menu-bar item automation, and non-text controls for `focus` are out of scope.
- Verified native behavior depends on macOS's TCC permissions and on each target app's AX implementation. The reproducible fixtures define the benchmark's 20 tasks, not all real-world apps.

## Workspace

```
crates/
  latch-core/      portable: command parser, AX resolver + scoring, confirmation gate,
                   window-change check, vision prompts/parsers, loopback HTTP client,
                   metrics + WER, config
  latch-macos/     native layer: AX snapshot/write, NSWorkspace/CGWindowList identity,
                   AppKit+CALayer highlight overlay, global hotkeys, CGEvent click/scroll,
                   on-demand single-window capture, optional Whisper PTT
  latch-app/       native AppKit menu-bar app, command/HUD panel, workflow controller,
                   automation protocol, speech benchmark entry point
  latch-bench/     20-task runner, RSS sampler, report renderer, vision ship gate
  latch-fixtures/  two native fixture apps (DeskFixture, InboxFixture) + loopback control API
benchmarks/        tasks.json, speech corpus inputs, results/ (generated)
packaging/         Info.plist files for the app bundles
scripts/           build-macos, fetch-models, gen-speech-corpus, run-speech-benchmark, run-benchmark
docs/              ARCHITECTURE.md, PERMISSIONS.md, MODEL_EVALUATION.md, BENCHMARK.md
```

More detail: [ARCHITECTURE.md](docs/ARCHITECTURE.md) · [PERMISSIONS.md](docs/PERMISSIONS.md) · [MODEL_EVALUATION.md](docs/MODEL_EVALUATION.md) · [BENCHMARK.md](docs/BENCHMARK.md).

## Verification performed in this workspace

On Linux arm64 (`aarch64-unknown-linux-gnu`, Rust 1.101):

- `cargo test --workspace` — passes: parser, resolver/ambiguity, confirmation gate, window-change checks, loopback HTTP, vision parsing, metrics/WER, config validation, task manifest validation, benchmark classification.
- `cargo check --workspace --target aarch64-apple-darwin` — passes for `latch-macos`, `latch-app`, `latch-bench`, `latch-fixtures`, including the AppKit/AX/overlay/fixture code.
- `cargo check -p latch-app --features vision --target aarch64-apple-darwin` — passes.
- The `speech.rs` module compiles with `whisper` enabled in a host harness against `whisper-rs 0.16.0`, and the real `ggml-tiny.en.bin` loaded and transcribed through it on the host (silence WAV; no macOS microphone path was exercised).
- Not performed here: linking an Apple Silicon binary, `codesign`, TCC permission prompts, launching the UI, Metal/llama.cpp inference, Whisper runtime benchmark, the 20-task benchmark. Those require an Apple Silicon Mac.

## License

Source is dual-licensed under MIT OR Apache-2.0 (see `LICENSE-MIT` and `LICENSE-APACHE`). Models are **not** bundled and keep their own licenses: Whisper Tiny (MIT), UI-TARS-2B-SFT (Apache-2.0), Qwen3-VL-2B-Instruct (Apache-2.0).
