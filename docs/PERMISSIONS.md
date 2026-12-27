# Permissions and first-run setup

Latch is a menu-bar-only (`LSUIElement`) app and is **not sandboxed**: a sandboxed app cannot use the Accessibility API to inspect and operate controls in other applications. It requests only the permissions its features need.

## 1. Build and launch

```bash
./scripts/build-macos.sh             # typed commands, smallest app
# or, for push-to-talk and the optional vision fallback:
./scripts/build-macos.sh --with-vision --with-speech --fixtures
open dist/Latch.app
```

The build script ad-hoc signs the bundle (`codesign --force --sign -` unless `LATCH_SIGN_IDENTITY` is set). Ad-hoc signatures have no stable team identity: after a rebuild, macOS may treat the app as new and require re-granting permissions. For repeated development, either re-grant after rebuilds or sign with a stable Apple Development identity:

```bash
LATCH_SIGN_IDENTITY="Apple Development: Your Name (TEAMID)" ./scripts/build-macos.sh --with-vision --with-speech --fixtures
```

If launch problems occur, run the binary from Terminal to see stderr:

```bash
dist/Latch.app/Contents/MacOS/latch-app
```

A menu-bar item named **Latch** appears. On first launch Latch checks Accessibility, shows an alert with an **Open Accessibility Settings** button, and then asks you to select two apps.

## 2. Accessibility (required)

1. Open **System Settings → Privacy & Security → Accessibility**.
2. Enable **Latch**. If it is not listed, click **+**, choose `dist/Latch.app`, and enable it. (Launching Latch once should make it appear.)
3. Quit and reopen Latch.

From the menu-bar item, **Permissions & Setup…** shows the current status and opens the relevant panes. Accessibility covers:

- reading the focused window's `AXUIElement` tree;
- `AXPress`, setting `AXFocused`, setting `AXValue` on text fields;
- posting synthetic left clicks and scroll wheel events with `CGEventPost` (the system gates event posting through the same Accessibility trust; the app also checks `CGPreflightPostEventAccess` for display).

Only controls in the **two allowlisted apps** are ever resolved, and the active window of the target app is read only when you submit a command or confirm a preview.

## 3. Screen Recording (vision fallback only)

Typed-only and Accessibility-only builds never need this permission and never take screenshots.

Grant **System Settings → Privacy & Security → Screen Recording → Latch** only if you deliberately enable the optional vision fallback (for example a benchmark build with `--mode ax+vision`, or `vision.mode = "fallback"` in `config.json`):

```json
"vision": {
  "mode": "fallback",
  "server_url": "http://127.0.0.1:8080",
  "model": "ui-tars-2b-sft",
  "timeout_ms": 30000
}
```

The app uses `CGPreflightScreenCaptureAccess()` to check status. A screenshot is taken only after Accessibility has returned `NotFound` for a `click` or `focus` command, and only of the target app's focused window (`screencapture -l <CGWindowID> -o`). The temporary PNG is deleted immediately after being read into memory. If Screen Recording is not granted, the command cancels with `screen_recording_permission_missing`; no other fallback or cloud request is attempted.

After changing Screen Recording permission, macOS usually asks you to quit and reopen the app.

## 4. Microphone (push-to-talk only)

Grant **System Settings → Privacy & Security → Microphone → Latch** only if you use push-to-talk (`--with-speech` build, macOS 14+, and a local Cohere Transcribe 2.0 Nano model directory configured). macOS shows the microphone prompt the first time you hold `⌥V`. The `NSMicrophoneUsageDescription` string explains that audio is recorded only while the hotkey is held, transcribed locally, never saved and never uploaded.

Push-to-talk runs Cohere Transcribe 2.0 Nano through `cohere-transcribe-rs` with the MLX backend. No Screen Recording, Speech Recognition, Input Monitoring or network permission is involved; the model directory is read from disk only.

No Speech Recognition permission is needed: Latch does not use the system Speech framework or dictation services.

## 5. Input Monitoring

**Not required.** Open/confirm/stop/push-to-talk hotkeys are registered with Carbon `RegisterEventHotKey` through `global-hotkey 0.11`; that path does not need Input Monitoring. The app does not install a keyboard or mouse event tap for its own shortcuts. (`global-hotkey` only uses an event tap for media keys, which Latch does not register.)

## 6. Allowlist: select exactly two apps

On first launch (or via **Choose Allowed Apps…**) an `NSOpenPanel` asks for exactly two `.app` bundles. Latch reads each bundle identifier with `NSBundle`, rejects itself (`com.latch.app`), rejects duplicates, and refuses any list that does not contain exactly two distinct apps. The list is validated again on every load and every confirmation.

Configuration path:

```
~/Library/Application Support/Latch/config.json
```

Example (the benchmark fixtures):

```json
{
  "allowlist": [
    { "bundle_id": "com.latch.fixture.desk", "name": "DeskFixture" },
    { "bundle_id": "com.latch.fixture.inbox", "name": "InboxFixture" }
  ],
  "vision": {
    "mode": "off",
    "server_url": "http://127.0.0.1:8080",
    "model": "ui-tars-2b-sft",
    "timeout_ms": 30000
  },
  "speech": {
    "model_dir": null,
    "language": "en",
    "transcript_mode": "clean"
  }
}
```

`config/latch.example.json` is a copy of this template. For normal use, choose two apps you actually want to control, e.g. your notes app and your mail app. Anything not in the allowlist is refused before any AX read or action.

## 7. Benchmark fixtures

The benchmark does not use the allowlist picker. `latch-bench run` writes a temporary config that allowlists only `com.latch.fixture.desk` and `com.latch.fixture.inbox`, and passes it with `--config`. The fixture apps are opened separately:

```bash
open -na dist/fixtures/DeskFixture.app
open -na dist/fixtures/InboxFixture.app
```

Grant Accessibility to **Latch** (the fixture apps need no permissions of their own). For vision runs, also grant Screen Recording to Latch. If Latch was rebuilt after granting, remove and re-add it in the Accessibility list.

The fixtures' control endpoint listens only on `127.0.0.1` ports 47651 and 47652. It is used only by `latch-bench` to reset fixture state and verify the resulting state after each task.

## 8. Troubleshooting

| Symptom | Fix |
|---|---|
| `AXIsProcessTrusted` stays false after enabling the toggle | Quit and reopen Latch. Ensure the toggle belongs to the exact `dist/Latch.app` you are launching, not an older copy. If you rebuilt ad-hoc, toggle it off/on. |
| Hotkey does nothing | Another app may own it. `⌥Space`, `⌥V`, `⌥↩`, `⌃⌥⌘.` should register without conflict; Latch shows an alert and still offers the menu-bar item if registration fails. |
| Target app does not come to the front | macOS 14+ controls app activation. Close any modal dialog in the target app, click the app once, and retry. Latch cancels with `target_not_frontmost` rather than acting on the wrong window. |
| Vision returns `screen_recording_permission_missing` | Enable Screen Recording for Latch, quit and reopen. |
| Push-to-talk says the model is missing | Run `scripts/fetch-models.sh speech` and set `speech.model_dir` to the absolute path of `models/speech/cohere-transcribe-2.0-nano`; or pass `--speech-model-dir` when launching. |
| `--with-speech` build fails looking for `metal` / Metal toolchain | Install full Xcode, select it with `xcode-select`, run `xcodebuild -downloadComponent MetalToolchain`, then rebuild. The MLX backend needs macOS 14+. |
| Reset TCC decisions for Latch | `tccutil reset Accessibility com.latch.app`, `tccutil reset ScreenCapture com.latch.app`, `tccutil reset Microphone com.latch.app` (then relaunch and re-grant). |
