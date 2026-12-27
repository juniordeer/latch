<div align="center">
  <img src="docs/assets/latch-banner.svg" alt="Latch — offline-first, confirmation-first macOS desktop assistant" width="100%" />
  <h3>Point. Speak. Preview. Confirm.</h3>
  <p><strong>An offline-first, confirmation-first macOS desktop assistant for Apple Silicon —<br/>built with Rust, AppKit, and the Accessibility API.</strong></p>
  <p>
    <img src="https://img.shields.io/badge/Rust-1.80%2B-1f2937?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 1.80+" />
    <img src="https://img.shields.io/badge/macOS-13%2B%20%C2%B7%20Speech%2014%2B-111827?style=for-the-badge&logo=apple&logoColor=white" alt="macOS 13+, speech requires 14+" />
    <img src="https://img.shields.io/badge/Apple%20Silicon-arm64-0f172a?style=for-the-badge&logo=apple&logoColor=white" alt="Apple Silicon arm64" />
    <img src="https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-22c55e?style=for-the-badge" alt="MIT OR Apache-2.0" />
    <img src="https://img.shields.io/badge/Telemetry-none-ef4444?style=for-the-badge" alt="No telemetry" />
    <img src="https://img.shields.io/badge/Stage-MVP-3b82f6?style=for-the-badge" alt="Stage MVP" />
    <a href="https://github.com/juniordeer/latch/actions/workflows/build.yml"><img src="https://github.com/juniordeer/latch/actions/workflows/build.yml/badge.svg?branch=main" alt="Build macOS app" /></a>
  </p>
  <p>
    <a href="#-quick-start"><strong>Quick start</strong></a> &nbsp;·&nbsp;
    <a href="#-how-it-works"><strong>How it works</strong></a> &nbsp;·&nbsp;
    <a href="#-models"><strong>Models</strong></a> &nbsp;·&nbsp;
    <a href="#-benchmarks"><strong>Benchmarks</strong></a> &nbsp;·&nbsp;
    <a href="#-docs"><strong>Docs</strong></a>
  </p>
</div>

> [!IMPORTANT]
> **Verification status.** **GitHub Actions builds both Latch variants on a real Apple Silicon `macos-15` runner.** The typed-only job passes the unit tests, compiles and ad-hoc signs `Latch.app`, verifies the `arm64` Mach-O, and uploads a zip. The full job compiles and links the vision + **Cohere Transcribe 2.0 Nano** speech build (MLX/Metal), signs `mlx.metallib` and the bundle, then verifies the signature after a DMG round-trip. On the Linux arm64 host, `cargo test --workspace` passes 49 tests and the real Cohere weights transcribed an official English clip with WER 0.0 using the crate's CPU backend. **Interactive macOS behavior (TCC prompts, hotkeys, overlay, live MLX transcription) and benchmark numbers are not measured yet** — no numbers are fabricated. See [Verification](#-verification).

## ✨ Why Latch?

| 🖥️ Native, not a browser | 🎯 Deterministic by default |
|:--|:--|
| A real AppKit menu-bar app with `NSStatusItem`, an `NSPanel` command/HUD surface, and a click-through highlight overlay built from `NSWindow` + `CALayer`. No Electron, no WebView, no bundled runtime. | Typed commands are parsed by a tiny grammar and resolved against the focused window's Accessibility tree with explicit, inspectable scoring. No LLM is involved in the typed path. |
| **🛡️ Safe by construction** | **📴 Offline by choice** |
| Nothing clicks or types until you confirm. An ambiguous match, a moved window, a switched app, or a changed control cancels the pending action. Latch never guesses. | No cloud APIs, no telemetry, no update checks, no continuous recording, no background screenshots. Screenshots happen on demand for one window; audio lives in memory only. |

## 🧩 How it works

<div align="center">
  <img src="docs/assets/workflow.svg" alt="The Latch workflow: Aim and invoke, Locate, Preview, Confirm" width="100%" />
</div>

1. **Aim at an allowlisted app.** Click its window, then press <kbd>⌥</kbd><kbd>Space</kbd> — or choose **Open Latch** from the menu-bar item. Latch records that frontmost app as the target. The allowlist holds exactly **two explicitly selected apps**.
2. **Say or type one command.** Type `click Save Draft` and press <kbd>↩</kbd>; or hold <kbd>⌥</kbd><kbd>V</kbd>, speak, and release. Push-to-talk transcribes locally with **Cohere Transcribe 2.0 Nano**, strips trailing sentence punctuation, and submits the text.
3. **Preview.** Latch activates the target app, reads *only* its focused window's Accessibility tree, resolves one control, and draws a native blue highlight around it. The target app stays frontmost and key. The HUD shows the command, the resolved control, and the confirm/stop shortcuts.
4. **Confirm or cancel.** <kbd>⌥</kbd><kbd>↩</kbd> re-checks the frontmost app, focused window, window geometry, and — for Accessibility targets — the control itself. If anything drifted, Latch cancels without acting. <kbd>⌃</kbd><kbd>⌥</kbd><kbd>⌘</kbd><kbd>.</kbd> cancels from any state. Only then does the action run.

### ⌨️ Hotkeys

| Shortcut | Action |
|:--|:--|
| <kbd>⌥</kbd> <kbd>Space</kbd> | Open Latch's command panel |
| Hold <kbd>⌥</kbd> <kbd>V</kbd> | Push-to-talk — release to transcribe and submit |
| <kbd>⌥</kbd> <kbd>↩</kbd> | **Confirm** the pending preview |
| <kbd>⌃</kbd> <kbd>⌥</kbd> <kbd>⌘</kbd> <kbd>.</kbd> | **Global Stop** — cancel a preview, pending vision request, recording, or transcription |

### 💬 Commands

| Command | What it does |
|:--|:--|
| `click <target>` · aliases `press`, `tap` | Find an actionable control by title, description, or identifier in the active window |
| `focus <target>` | Focus a labelled editable text field |
| `type <text>` · `type "<text>"` | Write text to the currently focused editable text field |
| `scroll up\|down [by] [N] [lines]` | Scroll the unique scroll area; `N` defaults to 3, max 20. Digits or English number words (`three` … `twenty`) work, so spoken “scroll down three” is valid |

> **One command at a time.** Semicolons and newlines in `click`/`focus` are rejected rather than treated as multiple steps. Matching is case-insensitive with collapsed whitespace, prefers exact labels, then whole-word phrase matches, and **cancels on a tie**. `type` needs exactly one focused text field; `scroll` needs exactly one scroll area — otherwise Latch cancels as ambiguous.

## 🚀 Quick start

**Requirements:** macOS 13+, Apple Silicon, Xcode Command Line Tools, Rust with the `aarch64-apple-darwin` target.

```bash
rustup target add aarch64-apple-darwin

# Typed-only build: smallest app, no model runtime, no model downloads.
./scripts/build-macos.sh
open dist/Latch.app
```

On first launch, grant **Accessibility** access, then pick two apps via **Choose Allowed Apps…**. Full permission walkthrough: [docs/PERMISSIONS.md](docs/PERMISSIONS.md).

> [!TIP]
> **Prebuilt app bundles are produced by GitHub Actions.** Every push to `main` (and every pull request / manual run) triggers [**Build macOS app**](.github/workflows/build.yml) on an Apple Silicon `macos-15` runner. It tests the workspace, builds and signs `Latch.app`, verifies the `arm64` Mach-O and code signature, and uploads zipped artifacts under the run's **Artifacts** section:
> - `latch-typed-macos-arm64` — typed-only `Latch.app`, fixtures, SHA-256 checksums
> - `latch-full-macos-arm64` — vision + Cohere Transcribe 2.0 Nano speech build, with signed `mlx.metallib`, fixtures, SHA-256 checksums (shipped as a `.dmg` so the metallib's detached signature survives)

```text
click Save Draft        → highlight Save Draft → ⌥↩ → clicks it
type "Quarterly plan"   → highlight Title      → ⌥↩ → writes the text
focus Notes             → highlight Notes      → ⌥↩ → focuses it
scroll down 3           → highlight log        → ⌥↩ → scrolls 3 lines
```

<details>
<summary><b>🎙️ Enable push-to-talk — Cohere Transcribe 2.0 Nano</b></summary>

<br/>

Push-to-talk needs **macOS 14+**, full Xcode with the Metal toolchain, `cmake`, and the model directory (~914 MB). The MLX C library is compiled during the build; the first build fetches MLX via CMake and needs network access once.

```bash
brew install cmake
sudo xcode-select -s /Applications/Xcode.app/Contents/Developer
xcodebuild -downloadComponent MetalToolchain

./scripts/fetch-models.sh speech          # CohereLabs/cohere-transcribe-2.0-nano
./scripts/build-macos.sh --with-speech --fixtures
```

Set the model path in `~/Library/Application Support/Latch/config.json` (or pass `--speech-model-dir` when launching):

```json
"speech": {
  "model_dir": "/absolute/path/to/models/speech/cohere-transcribe-2.0-nano",
  "language": "en",
  "transcript_mode": "clean"
}
```

Grant **Microphone** access on the first hold of <kbd>⌥</kbd><kbd>V</kbd>. Audio is recorded only while the key is held, resampled to 16 kHz mono in memory, transcribed locally, and never saved.

</details>

<details>
<summary><b>🧪 Build the full benchmark edition — vision + speech + fixtures</b></summary>

<br/>

```bash
./scripts/fetch-models.sh all
./scripts/build-macos.sh --with-vision --with-speech --fixtures
cargo build --release --target aarch64-apple-darwin -p latch-bench
```

Vision runs also need [`llama-server`](https://github.com/ggml-org/llama.cpp) (Metal build) on `PATH`; see [Benchmarks](#-benchmarks).

</details>

### 🔐 Permissions at a glance

| Permission | When Latch needs it |
|:--|:--|
| **Accessibility** | Always — read the focused window's AX tree, press/focus controls, write text values, post synthetic clicks/scrolls |
| **Screen Recording** | Only when the optional vision fallback is enabled **and** AX found no matching control; one window, on demand |
| **Microphone** | Only while holding push-to-talk |
| Input Monitoring | **Not required** — global shortcuts use Carbon `RegisterEventHotKey` via `global-hotkey` |

## 🛡️ Safety, privacy & the confirmation gate

| Guardrail | How it works |
|:--|:--|
| **One preview → one confirmation** | `WorkflowGate` issues a single-use preview token. Confirmation atomically moves `Previewing → Executing`; stale tokens and double confirms are rejected. |
| **Ambiguity cancels** | Two buttons called “Archive” (or two scroll areas, or two focused fields) produce `Ambiguous` and a cancellation — never a pick. |
| **Drift cancels** | While a preview is pending, a 30 ms tick watches the frontmost app and window. At confirm time Latch re-checks the app, window ID, window frame, allowlist, and AX control frame. |
| **Two apps, one step** | The allowlist is validated to at most two distinct bundle IDs. There are no loops, no action history, and no multi-step automation. |
| **Screenshots are surgical** | Only the selected window (`screencapture -l <CGWindowID> -o`), only on demand, only after AX `NotFound`, and only if vision fallback is enabled. The temporary PNG is read into memory and deleted immediately. |
| **Audio & network stay local** | Audio is an in-memory `Vec<f32>`; no file writer exists. The optional vision client accepts only `http://127.0.0.1`, `localhost`, or `[::1]`, and only the download script touches the network. |

> [!NOTE]
> **Confirm is more than a button press.** Before executing, Latch re-validates that the target app is still frontmost, its focused `CGWindowID` and frame are unchanged, the target is still allowlisted, and — for AX targets — the control still reports the same role and a frame within 2.5 pt of the preview. Any mismatch cancels with no action.

## 🧠 Models

**Typed commands need no model at all.** Models are optional Cargo features; the app never downloads them. Rationale, licenses, model cards, disk sizes and runtime trade-offs live in [docs/MODEL_EVALUATION.md](docs/MODEL_EVALUATION.md).

### 🎙️ Push-to-talk — Cohere Transcribe 2.0 Nano

| | |
|:--|:--|
| **Model** | [**CohereLabs/cohere-transcribe-2.0-nano**](https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano) — 450M parameters, FastConformer encoder + lightweight Transformer decoder (`cohere_asr_v2`) |
| **License** | Apache-2.0 |
| **Languages** | 14: `ar de el en es fr it ja ko nl pl pt vi zh`, with optional `auto` detection |
| **Modes** | `clean` (default for commands; drops fillers) or `verbatim`; always punctuated |
| **Runtime** | [`cohere-transcribe-rs`](https://crates.io/crates/cohere-transcribe-rs) `2.0.1` (Apache-2.0) with its **MLX / Metal** backend on Apple Silicon — in-process Rust, no Python/PyTorch service |
| **Footprint** | 4 files · **913,967,221 bytes** (~914 MB / 872 MiB); upstream reports ~3.9 GB peak memory with MLX |
| **Build** | `--with-speech` · macOS 14+ · full Xcode + Metal toolchain · `cmake` |
| **Download** | `./scripts/fetch-models.sh speech` (SHA-256 pinned for every file) |

Cohere always punctuates and capitalizes. Latch normalizes spoken transcripts before the strict parser (`Click Save Draft.` → `Click Save Draft`) and accepts English number words for scroll amounts. Model preload happens in the background; one model instance is shared behind a mutex; the mutex is held only while transcribing. Stop during recording or transcription discards the pending result.

### 👁️ Vision fallback — benchmark-gated, off by default

Accessibility is always tried first. Only when no accessible control matches a `click` or `focus` command — and only if `vision.mode = "fallback"` — Latch captures **one window** and asks a local model for a point. The point becomes a highlight and still requires confirmation. AX ambiguity never reaches the model.

| Candidate | Role | Weights + projector | Total disk | License |
|:--|:--|--:|--:|:--|
| **UI-TARS-2B-SFT** | GUI-grounding specialist | 1,117.3 MB + 1,331.7 MB | 2.28 GiB | Apache-2.0 |
| **Qwen3-VL-2B-Instruct** | Current lightweight general-VLM alternative | 1,107.4 MB + 819.4 MB | 1.79 GiB | Apache-2.0 |

Both are served by a **loopback-only** `llama-server` (llama.cpp, Metal). The server's RSS and model disk size are measured and reported separately from the app. Vision is recommended only if the benchmark passes every gate criterion:

| Gate | Threshold |
|:--|:--|
| Success-rate gain over Accessibility-only | **≥ +10 percentage points** |
| Extra successful tasks | **≥ 2 of 20** |
| Wrong-target-rate increase | **≤ +5 percentage points** |
| p95 time to preview | **≤ 6,000 ms** |

If no candidate passes, `gate.json` says `"ship_vision": false` and Latch stays typed-only.

## 🏗️ Architecture

```mermaid
flowchart LR
    subgraph APP["latch-app · native AppKit shell"]
        direction TB
        UI["Menu-bar item · command/HUD panel<br/>click-through highlight overlay"]
        HK["Global hotkeys · Carbon via global-hotkey"]
        CTRL["Workflow controller<br/>preview gate · generations · abort/confirm"]
        UI --> CTRL
        HK --> CTRL
    end

    subgraph CORE["latch-core · deterministic policy"]
        direction TB
        PARSE["Command parser<br/>+ spoken punctuation cleanup"] --> RESOLVE["AX resolver<br/>explicit scoring · ambiguity = cancel"]
        RESOLVE --> GATE["WorkflowGate<br/>one preview → one confirm"]
        DRIFT["Window drift checks"]
    end

    subgraph MAC["latch-macos · native facts and actions"]
        direction TB
        AX["Accessibility<br/>AXUIElement snapshot + writes"]
        WIN["Window identity<br/>NSWorkspace + CGWindowList"]
        INPUT["Input<br/>CGEvent click + line scroll"]
        CAP["On-demand capture<br/>screencapture -l one window"]
        ASR["Push-to-talk<br/>cpal + cohere-transcribe-rs"]
    end

    subgraph LOCAL["Local-only optional backends"]
        direction TB
        LLAMA["llama-server · 127.0.0.1<br/>UI-TARS-2B-SFT or Qwen3-VL-2B-Instruct"]
        MODEL["Cohere Transcribe 2.0 Nano<br/>Apple GPU via MLX / Metal"]
    end

    CTRL --> PARSE
    GATE --> AX
    AX --> INPUT
    CTRL --> WIN
    CTRL --> DRIFT
    CTRL --> CAP
    CAP -.->|"loopback HTTP · PNG + prompt only"| LLAMA
    CTRL --> ASR
    ASR --> MODEL
```

| Crate | Platform | Superpower |
|:--|:--|:--|
| **`latch-core`** | any | Command grammar, spoken punctuation normalization, AX scoring and ambiguity rules, confirmation gate, window-drift checks, vision prompt/response parsing, loopback-only HTTP, config, WER/timing metrics |
| **`latch-macos`** | macOS | AX snapshot/activation, NSWorkspace + CGWindowList identity, AppKit/CALayer overlay, Carbon hotkeys, CGEvent input, single-window capture, Cohere speech capture + transcription |
| **`latch-app`** | macOS binary | Native menu-bar app, panel, workflow controller, automation JSONL protocol, speech-benchmark entry point |
| **`latch-bench`** | any | 20-task runner driving the real app, RSS sampler, Markdown report renderer, vision ship gate |
| **`latch-fixtures`** | macOS binaries | `DeskFixture` and `InboxFixture` native apps with loopback reset/state endpoints |

The default build has **no browser framework, no async runtime, no network client library, and no LLM code**. `latch-core` depends only on `serde`, `serde_json`, `thiserror`, and `base64`.

## 🔬 Verification

| Check | Result |
|:--|:--|
| GitHub Actions · **Test & build typed-only app (arm64)** on `macos-15` | ✅ Passes — `cargo test --workspace`, builds + ad-hoc signs `Latch.app`, verifies `arm64` Mach-O and code signature, packages `Latch-typed-macos-arm64.zip` + fixtures |
| GitHub Actions · **Build full app — vision + Cohere speech (arm64)** on `macos-15` | ✅ Passes — compiles and links `cohere-transcribe-rs`/MLX, signs `mlx.metallib` then the app, builds the fixtures, packages a `.dmg`, and verifies the app signature after mounting the DMG |
| `cargo test --workspace` on Linux arm64 | ✅ **49 tests pass** — parser, spoken normalization, resolver/ambiguity, gate, window-drift, loopback HTTP, vision parsing, metrics/WER, config, task manifest, benchmark classification |
| `cargo check --workspace --target aarch64-apple-darwin` / vision feature | ✅ Passes — AppKit/AX/overlay/fixtures/native app type-check |
| `speech.rs` against `cohere-transcribe-rs 2.0.1` on the host | ✅ Compiles; real Cohere Transcribe 2.0 Nano weights loaded and transcribed an official English model-repo clip with the CPU/libtorch backend — **WER 0.0** |
| Benchmark runner / report / gate | ✅ Runner protocol, report tables and gate decisions exercised end-to-end with mock fixtures on the host |
| Interactive macOS runtime — TCC prompts, hotkeys, overlay, live MLX transcription, `llama-server` vision, real 20-task + 20-phrase benchmarks | ⏳ **Not run** — requires an Apple Silicon Mac with model downloads and GUI permissions; CI intentionally stops at build/sign/package |

> [!NOTE]
> **What CI proves:** both executables compile and link for Apple Silicon, the Cohere MLX speech build builds and packages correctly, and the bundle signatures verify. **What CI does not prove:** live transcription accuracy/speed, interactive UX, TCC behavior, vision quality, or any benchmark number. Those come only from running the scripts in [Benchmarks](#-benchmarks) on an Apple Silicon Mac.

## 📊 Benchmarks

Latch ships two reproducible benchmarks, both scripted end to end.

| Benchmark | Size | What it measures |
|:--|--:|:--|
| **GUI workflow** | 20 tasks | Accessibility-only vs AX + UI-TARS-2B-SFT vs AX + Qwen3-VL-2B-Instruct on the same tasks |
| **Push-to-talk speech** | 20 phrases | Cohere Transcribe 2.0 Nano on `say`-synthesized commands: mean WER, exact matches, median/p95 latency, peak RSS, model bytes |

### 🧪 The 20-task GUI benchmark

- **Two explicitly selected fixture apps:** `DeskFixture` (12 tasks) and `InboxFixture` (8 tasks).
- **15 AX-visible tasks:** 6 clicks, 3 types, 3 focuses, 3 scrolls on native AppKit controls.
- **5 missing-from-AX tasks:** clicks on controls drawn in a custom `NSView` canvas with `accessibilityElement = false` and no AX children — visible on screen, clickable by real `CGEvent` clicks, invisible to AX.
- Every task is reset, triggered through the real app automation protocol, previewed, confirmed, executed, and verified against fixture state.

```mermaid
flowchart LR
    AX["Accessibility only<br/>20 tasks"]
    V["AX + local vision<br/>same 20 tasks"]
    G{"Pre-registered gate"}
    SHIP["Ship vision<br/>best passing candidate"]
    OFF["Keep vision off<br/>typed-only AX build"]

    AX --> G
    V --> G
    G -->|"≥ +10 pp success<br/>≥ +2 tasks<br/>wrong-target +≤ 5 pp<br/>p95 preview ≤ 6 s"| SHIP
    G -->|"otherwise"| OFF
```

The report generated by `latch-bench report` includes **success rate, wrong-target rate, median and p95 time to preview, time to decision, peak RSS (app and model server separately), and app and model sizes separately**, plus per-category AX/canvas breakdowns and a per-task outcome matrix.

```bash
./scripts/fetch-models.sh all
./scripts/build-macos.sh --with-vision --with-speech --fixtures
cargo build --release --target aarch64-apple-darwin -p latch-bench

./scripts/run-speech-benchmark.sh     # → benchmarks/results/cohere-transcribe-2.0-nano.json
./scripts/run-benchmark.sh            # → benchmarks/results/run-<UTC>/{report.md,gate.json,*.json}
```

Full metric definitions, protocol, fixture design, thresholds, and reproduction notes: [docs/BENCHMARK.md](docs/BENCHMARK.md). Raw results are intentionally not committed until the Apple Silicon run exists — see [benchmarks/results/README.md](benchmarks/results/README.md).

## 🗺️ Project map

```text
latch/
├── crates/
│   ├── latch-core/        portable policy: parser, resolver, gate, drift checks, metrics
│   ├── latch-macos/       native layer: AX, windows, overlay, hotkeys, input, capture, speech
│   ├── latch-app/         AppKit menu-bar app + workflow controller + automation/speech bench
│   ├── latch-bench/       20-task runner, RSS sampler, report renderer, vision gate
│   └── latch-fixtures/    DeskFixture + InboxFixture native apps
├── benchmarks/
│   ├── tasks.json         20 GUI tasks
│   ├── speech/            20-phrase corpus manifest + TSV
│   └── results/           generated reports (none checked in yet)
├── config/                example allowlist / vision / speech config
├── docs/
│   ├── assets/            README banner + workflow vector art
│   ├── ARCHITECTURE.md
│   ├── BENCHMARK.md
│   ├── MODEL_EVALUATION.md
│   └── PERMISSIONS.md
├── packaging/             Info.plist files for Latch + fixtures
├── .github/workflows/     build.yml — CI on Apple Silicon macOS runners
└── scripts/
    ├── build-macos.sh
    ├── fetch-models.sh
    ├── gen-speech-corpus.sh
    ├── run-benchmark.sh
    └── run-speech-benchmark.sh
```

## 📚 Docs

| Document | What you'll find |
|:--|:--|
| [**Architecture**](docs/ARCHITECTURE.md) | State machine, AX resolution rules, confirmation gate, vision fallback, overlay/coordinates, automation protocol, fixture internals |
| [**Permissions**](docs/PERMISSIONS.md) | Accessibility, Screen Recording, Microphone setup; TCC reset commands; ad-hoc signing caveat; config path |
| [**Model evaluation**](docs/MODEL_EVALUATION.md) | Model cards, licenses, SHA-256s, disk sizes, Apple Silicon runtime analysis, speech + vision decisions |
| [**Benchmark**](docs/BENCHMARK.md) | All 20 tasks, metric definitions, RSS sampling, vision ship gate, reproduction steps, threats to validity |
| [**Results status**](benchmarks/results/README.md) | Why results are not checked in yet and exactly what a run produces |

## 📄 License

Source is dual-licensed under **MIT OR Apache-2.0** — see [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).

Models are **not** bundled and keep their own licenses:

| Component | License |
|:--|:--|
| Cohere Transcribe 2.0 Nano | Apache-2.0 |
| `cohere-transcribe-rs` (with MLX and mlx-c) | Apache-2.0 / MIT |
| UI-TARS-2B-SFT | Apache-2.0 |
| Qwen3-VL-2B-Instruct | Apache-2.0 |

<div align="center">
  <br/>
  <sub><strong>One command. One highlight. One confirmation.</strong> Latch never guesses.</sub>
</div>
