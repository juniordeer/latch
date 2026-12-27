# Architecture

Latch is deliberately split into a portable, testable policy core and a thin native macOS layer. The native layer gathers facts and carries out confirmed actions; every safety decision about *what* is allowed to happen lives in `latch-core`.

```
┌────────────────────────────── latch-app (AppKit, main thread) ─────────────────────────────┐
│ NSStatusItem menu   NSPanel command/HUD   HighlightOverlay (NSWindow + CALayer, click-through) │
│ Workflow controller: phase, pending preview, generation counters, abort(), confirm()          │
└───────────────▲───────────────────────────────┬───────────────────────────────▲──────────────┘
                │ AppEvent queue (30 ms tick)    │                               │
   hotkeys thread│            stdin automation thread            speech/vision worker threads
                │                                               │
┌───────────────┴──────────── latch-macos ───────────────┐  ┌───┴──────────── latch-core ───────┐
│ ax.rs        AX snapshot, press/focus/set AXValue      │  │ command.rs   deterministic parser │
│ workspace.rs NSWorkspace + CGWindowList window IDs     │  │ resolve.rs   scoring, ambiguity   │
│ overlay.rs   borderless transparent window             │  │ gate.rs      one-shot confirmation│
│ capture.rs   screencapture -l (vision only, on demand) │  │ preview.rs   window drift checks  │
│ input.rs     CGEvent click / line scroll               │  │ vision.rs    prompts, parsers     │
│ hotkeys.rs   global-hotkey (Carbon hotkeys)            │  │ local_http.rs loopback-only HTTP  │
│ speech.rs    cpal + Cohere Transcribe 2.0 Nano (MLX)  │  │ config.rs    allowlist <= 2 apps  │
└────────────────────────────────────────────────────────┘  └───────────────────────────────────┘
```

## Crates

| Crate | Platform | Role |
|---|---|---|
| `latch-core` | any | Command grammar, spoken-transcript punctuation normalization, AX resolution and scoring, preview/confirmation gate, window-drift check, vision prompts/response parsing, loopback-only HTTP, configuration, metrics/WER, geometry |
| `latch-macos` | macOS (empty lib elsewhere) | Native AX, window identity, overlay, hotkeys, event posting, on-demand capture, optional Cohere Transcribe PTT and speech benchmark |
| `latch-app` | macOS binary (`latch-app`) | The real menu-bar app: native panel, status item, workflow controller, automation and speech-benchmark entry points |
| `latch-bench` | any | 20-task runner (drives the real app), RSS sampling, report renderer, vision ship gate |
| `latch-fixtures` | macOS bins | `DeskFixture` and `InboxFixture` native apps plus their loopback control endpoints |

The workspace has no browser framework, no async runtime, no HTTP client library, no JSON schema engine, and no LLM code in the default build. `latch-core` depends only on `serde`, `serde_json`, `thiserror` and `base64`.

## Native UI

- **Menu-bar item:** `NSStatusItem` with a small `NSMenu` (no Dock icon: `LSUIElement=true`, activation policy `Accessory`). Opening the app happens through the menu, the global hotkey, or push-to-talk.
- **Command/HUD panel:** one `NSPanel` (`Titled | FullSizeContentView | NonactivatingPanel`) with an `NSTextField` and a wrapping `NSTextField` status line, positioned top-left of the main screen's visible frame. In editing mode it is key and receives typing (`↩` submits via target/action). In preview/listening/error mode it is a non-activating HUD shown with `orderFrontRegardless`, so the target app remains frontmost and key and synthetic clicks cannot hit Latch's panel by accident.
- **Highlight overlay:** a borderless, transparent, shadowless `NSWindow` at `NSStatusWindowLevel + 1`, sized to the screen containing the target. Its content is a layer-backed `NSView` with a single rounded `NSView` subview styled via `CALayer` (blue translucent fill, 3 pt border, 8 pt corner radius). The window ignores mouse events, never becomes key/main, joins all Spaces, and is created only while a preview is pending. Coordinates convert from AX/CG top-left global points to AppKit bottom-left points using the main screen height, then to screen-local overlay coordinates.
- **No auto-layout / SwiftUI / WebView.** Frames are fixed to keep the native surface small and predictable.

## Workflow state machine

The controller in `latch-app/src/app.rs` runs on the main thread. Background threads (hotkeys, automation stdin, Cohere Transcribe, vision worker) never call AppKit; they send `AppEvent` values through an `mpsc` channel drained by a 30 ms `NSTimer` tick.

Phases: `Idle → Editing → PendingResolve → (ResolvingVision) → Previewing → Executing → Idle`, with `Listening` and `Transcribing` on the push-to-talk branch. Every cancellation increments a generation counter so late worker results are ignored.

### 1. Opening and capturing the target

- When the panel opens, the current frontmost application is recorded as the target. If Latch itself is frontmost (the user clicked the menu-bar item), the controller uses the last non-Latch frontmost app observed by the tick.
- PTT captures its target at key-down, before any Latch UI appears.
- If the target bundle id is not one of the two allowlisted apps, the editor/HUD says so and submission is refused. No AX read, screenshot or action occurs.

### 2. Submitting

- The text is parsed by `latch_core::command::parse`. Parse errors keep the editor open and show the accepted grammar; automation gets a `cancelled` event with `parse_error`.
- On a valid, allowed command: the panel hides, the target `NSRunningApplication` is activated, and `AXFocusedWindow` is resolved after a short settle (normally 45 ms, or as soon as the target is frontmost, with a 450 ms deadline). If the target did not become frontmost, the command cancels (`target_not_frontmost`).

### 3. AX snapshot and resolution

`latch-macos::ax::snapshot_focused_window(pid)`:

- reads only the focused window of the target app (`AXFocusedWindow`, falling back to `AXMainWindow`/first window);
- walks `AXChildren` breadth/depth-first to depth 14 / 3000 nodes with a 1.5 s AX messaging timeout;
- keeps each element's role, title, description, identifier, enabled, focused, editable, frame, and action names, retaining the `AXUIElement` for later activation;
- also inspects `AXFocusedUIElement` to find the field editor that AppKit uses while a text field is being edited; if the tree did not already expose a focused editable element at that frame, it is added once.

`latch_core::resolve` applies deterministic rules:

| Action | Eligible elements | Rule |
|---|---|---|
| `click` | Enabled, non-empty frame, roles: button, checkbox, radio button, pop-up button, menu button, link, disclosure triangle, toolbar button, color well, tab | Label match over title/description/identifier: exact (1000) > phrase inside field (700 + 10/word) > field phrase inside query (600 + 10/word). Highest score wins only if unique; a tie is `Ambiguous`. No match is `NotFound`. |
| `focus` | Enabled editable text input (`AXTextField`, `AXTextArea`, `AXSearchField`, `AXComboBox`) | Same label scoring, restricted to text inputs. |
| `type` | Editable text inputs with `focused = true` | Exactly one; zero → `NotFound`, more than one → `Ambiguous`. |
| `scroll` | Enabled `AXScrollArea` with non-empty frame | Exactly one; zero → `NotFound`, more than one → `Ambiguous` (the pure API has an optional hint, unused by the MVP UI). |

Normalization lowercases Unicode, collapses whitespace, and strips a trailing ellipsis (`…`/`...`). Punctuation inside labels is kept. Nothing is fuzzy-edited; there is no LLM in this path.

On `Found`, the retained AX element, its frame, and the window identity (`CGWindowID` + bounds, from `CGWindowListCopyWindowInfo` matched to the focused AX window frame) become a pending preview.

On `Ambiguous`, Latch cancels and reports the competing labels.

On `NotFound`, the optional vision fallback may run (below); otherwise the command cancels with `not_found`.

### 4. Preview and confirmation gate

`WorkflowGate` allows one preview token at a time:

- `begin_preview()` only from `Idle`, returning a fresh token;
- `confirm(token)` atomically moves `Previewing → Executing`; stale tokens or double confirms are rejected;
- `cancel()` returns a pending preview to `Idle`;
- `finish()` returns `Executing → Idle`.

While a preview is pending, every 30 ms tick checks the frontmost application and its topmost layer-0 `CGWindowID`. If either changes, the preview is cancelled immediately.

On `⌥↩` (`confirm`), Latch re-validates *all* of the following before invoking the gate:

1. frontmost PID still equals the target PID;
2. the target's AX focused window still maps to the same `CGWindowID` and the window frame is within 2 pt of the preview frame;
3. the target bundle id is still allowlisted;
4. for AX targets, the retained `AXUIElement` still reports the same role and a frame within 2.5 pt of the preview frame.

Any mismatch or missing window/AX element cancels (`active_window_changed`, `target_changed`) with no action.

### 5. Execution

| Preview kind | Action | Mechanism |
|---|---|---|
| AX | click | `AXPress` on the retained element. Only if `AXPress` is unsupported does Latch post a left click at the element frame's center. |
| AX | focus | Set `AXFocused = true`; fallback click at the element center if the AX write fails. |
| AX | type | Set `AXValue` on the focused editable element to the parsed text. |
| AX | scroll | `CGEventCreateScrollWheelEvent2` line-unit event at the center of the located `AXScrollArea` (positive = up, negative = down). |
| Vision | click / focus | `CGEvent` left click at the verified point. |

The overlay and HUD are removed in every outcome. Execution errors become an automation `done {ok:false,error}` or a short HUD toast.

### 6. Optional vision fallback

Vision is attempted only when **all** hold: the build has `--features vision`, `vision.mode == fallback`, the AX result was `NotFound` (never `Ambiguous`), the command is `click` or `focus`, Screen Recording is granted, and a focused window can be identified.

1. The controller records a vision job id and keeps the submission so Stop can cancel it.
2. A worker thread calls `screencapture -x -o -t png -l <CGWindowID> <temp-path>`. This captures only that window, without shadow. The PNG is read into memory, its IHDR dimensions are parsed, and the temp file is deleted immediately, success or failure.
3. The worker sends an OpenAI-compatible chat-completions request to the configured loopback origin. `local_http::validate_base_url` only accepts `http://127.0.0.1`, `http://localhost` or `http://[::1]` with no path/userinfo; resolved addresses are re-checked for loopback. The message contains the model-specific grounding prompt plus a `data:image/png;base64,...` image of that single window. No other image, clipboard, audio or file is sent.
4. The model returns a point normalized to 0..1000 (UI-TARS action syntax or JSON, depending on the model). `latch_core::vision::parse_vision_point` maps it to screenshot pixels, then the controller maps pixels to screen points using the window's point bounds and the PNG's pixel dimensions (handling Retina 2× captures).
5. The resulting 48×48 pt highlight (clamped to the window) enters the same preview gate as an AX target. The active window is re-checked at confirm time; vision targets are not re-validated against an AX element because none exists.
6. A Stop or newer command increments the job id; late worker results are dropped.

Capture happens only on demand for the selected window; there is no periodic screenshot loop.

### 7. Push-to-talk

With `--features speech` (renamed from the earlier Whisper feature):

- Engine: `cohere-transcribe-rs 2.0.1` (`default-features = false`, `features = ["mlx"]`) wrapping the `CohereLabs/cohere-transcribe-2.0-nano` checkpoint (450M, Apache-2.0, `cohere_asr_v2`). MLX runs on the Apple GPU (Metal) and requires macOS 14+, full Xcode with the Metal toolchain, and `cmake` at build time. The MLX runtime is linked in-process; there is no Python or PyTorch service at runtime.
- Hotkey down: start a `cpal` default-input stream, down-mixing channels to mono, and store the `Recorder` in controller state. The target app is captured as the target; the HUD shows “Listening…”.
- Hotkey up: stop the stream, require ≥ 200 ms, resample linearly from the device rate to 16 kHz, and hand the samples to the `latch-cohere-transcribe` background thread. The thread acquires the model slot, loads the checkpoint if preloading has not finished, and calls `Model::transcribe` with `TranscribeOptions { language, punctuation: true, transcript_mode, max_tokens: 448, word_timestamps: false }`. The crate handles chunking audio longer than ~35 s at quiet points and rejoining chunks. The slot mutex is held only while the model is in use, so one checkpoint is never driven concurrently.
- Model preload: if `speech.model_dir` is configured, a background thread loads `config.json`, `processor_config.json`, `tokenizer.json` and `model.safetensors` at launch; failure is logged and the first press retries the load.
- Language and mode: `speech.language` defaults to `en` (any Cohere-supported code or `auto` for detection); `speech.transcript_mode` defaults to `clean` (drops fillers/repetitions), with `verbatim` available. Cohere always punctuates and capitalizes, so before parsing Latch calls `normalize_spoken_command`: trailing sentence punctuation (including punctuation inside a closing quote) is removed, leaving words untouched. `Click Save Draft.` becomes `Click Save Draft`, which enters the same strict parser as typed text. Spoken `type "Quarterly plan."` becomes `type "Quarterly plan"` (the final period is treated as sentence punctuation, not typed text).
- Stop during recording or transcription drops the recorder and increments the phase; the late transcript is ignored. Audio never touches disk. The model directory is read-only; no files are written next to it.
- Resource note: upstream reports the 0.5B checkpoint at ~3.9 GB peak GPU/unified memory with MLX and a 0.2 s model load on an M4 Pro, with warm transcription around 0.05 s for a 4.2 s clip. These are upstream figures, not claims measured by this repository; the speech benchmark records this machine's latency, peak RSS and model bytes.

The **speech benchmark** (`--speech-bench <manifest> --speech-model-dir <dir>`) reuses the same `Transcriber` and WAV decoding code outside the UI, reporting per-item WER/latency, summary timing, language/transcript mode, recursive model-directory bytes and `getrusage` peak RSS as JSON.

## Window identity and coordinates

- AX positions/sizes and `CGWindowList` bounds share CoreGraphics global coordinates: origin at the main display's top-left, y down, in points.
- `window_for_ax_frame(pid, ax_frame)` picks the on-screen layer-0 window of the target PID with the best overlap with the AX focused-window frame (near-exact matches preferred). Its `CGWindowID` is used for capture and preview-drift checks.
- AppKit screen coordinates use bottom-left origin with y up. `y_appkit = main_screen_height - (y_top + height)`; for a target on another screen the overlay is moved to that screen's AppKit frame and the highlight is converted to overlay-local coordinates by subtracting the screen origin.
- `screencapture` PNG dimensions are pixels; window/AX frames are points. Vision coordinates are scaled by `window_points / png_pixels`, so Retina captures map correctly.

## Automation protocol (benchmark only)

`latch-app --automation --config <file>` registers the same UI/hotkeys/timer and additionally:

- reads JSON lines from stdin:
  - `{"op":"command","id":"D01","text":"click New Note"}`
  - `{"op":"confirm","id":"D01"}`
  - `{"op":"stop","id":"D01"}`
  - `{"op":"quit"}`
- writes JSON lines to stdout:
  - `{"event":"ready", ...}` after UI/timer/hotkey setup
  - `{"event":"preview","id":...,"label":...,"target_kind":"ax"|"vision","window_id":...,"frame":{...},"elapsed_ms":...}`
  - `{"event":"done","id":...,"ok":true|false,...}`
  - `{"event":"cancelled","id":...,"reason":"...","elapsed_ms":...}`

A command goes through the same open-panel, activate-target, resolve, preview, gate-confirm and execute code as an interactive command; the runner only replaces physical typing and hotkey presses. A command in `--automation` is accepted only when the app is idle. Logs go to stderr so stdout remains parseable.

`latch-bench run` spawns the app with a temporary config allowlisting exactly the two fixtures, resets the fixture before every task over its loopback HTTP endpoint, waits for the preview, sends confirm, waits for done/cancelled, waits for fixture state to sync, and classifies the outcome.

## Fixture apps

`latch-fixtures` builds two regular AppKit apps (`DeskFixture`, `InboxFixture`) with identical structure and different labels:

- Accessibility-visible native `NSButton`s, labelled `NSTextField`s (label and identifier set explicitly), and an `NSScrollView` with a tall non-editable `NSTextView`.
- A custom `CanvasView` (`NSView`, flipped, `drawRect:` + `mouseDown:`) drawing four rounded tiles with text. The canvas sets `accessibilityElement = false` and `accessibilityHidden = true` and has no subviews, so its tiles are absent from the AX tree but visible on screen and clickable by real `CGEvent` clicks.
- A 15 ms timer applies reset commands and mirrors real control state (field values, current field editor, clip-view scroll offset, frontmost state) into the shared fixture state.
- A loopback `TcpListener` on `127.0.0.1:47651`/`47652` serves `GET /state`, `GET /health`, and `POST /reset` (`{"focus":"...","scroll_y":...}`). Reset clears activations, restores field defaults, sets scroll offset, activates the fixture, makes the window key, optionally focuses a field, and returns only after the reset has been applied.

The canvas is intentionally a benchmark construct for “controls missing from the accessibility tree”; it is not a claim that real apps always expose native controls this way.

## Privacy boundaries

- No networking in the typed-only binary. In vision builds the only network code is `latch_core::local_http`, restricted to loopback.
- Screenshots: one window, on demand, temp file deleted immediately. Not stored in config, logs or caches.
- Audio: memory only; no file writer exists in the app.
- Config: `~/Library/Application Support/Latch/config.json`, containing allowlist and feature settings only.
- No clipboard access, no keylogging, no event tap on typing or mouse input. The only global input observed is the four registered hotkeys (Carbon hotkey events) and the push-to-talk release event.
- Automation stdout is enabled only with `--automation`, which the benchmark runner uses.

## Failure and cancellation reasons

Automation `cancelled` reasons are prefixed for stable grouping: `parse_error`, `app_not_allowed`, `target_not_frontmost`, `not_found`, `ambiguous_target`, `active_window_changed`, `target_changed`, `screen_recording_permission_missing`, `vision_failed`, `speech_failed`, `stop`, `timeout` (runner-side), `busy`. The runner records the full string for diagnosis.
