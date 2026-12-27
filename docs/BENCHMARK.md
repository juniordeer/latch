# Reproducible benchmark

Two benchmarks are specified:

1. **20-task GUI workflow benchmark** — Accessibility-only vs Accessibility + local vision fallback on the same tasks, across the same two explicitly selected apps.
2. **Push-to-talk speech benchmark** — Cohere Transcribe 2.0 Nano via `cohere-transcribe-rs` (MLX backend) on 20 synthesized command phrases.

Both write raw JSON and are reproducible from the scripts. No benchmark numbers are listed in this document because the workspace was authored on a non-macOS host; see [Results status](#results-status).

## 20-task GUI benchmark

### Fixtures (two explicitly selected apps)

| Fixture | Bundle id | Role |
|---|---|---|
| `DeskFixture` | `com.latch.fixture.desk` | Document/notes-like window: 3 AX buttons, 2 labelled AX text fields, 1 AX scroll area, 4 custom-drawn canvas tiles absent from AX |
| `InboxFixture` | `com.latch.fixture.inbox` | Mail-like window: 4 AX buttons, 2 labelled AX text fields, 1 AX scroll area, 4 custom-drawn canvas tiles absent from AX |

Both are native AppKit apps built from `crates/latch-fixtures` and packaged by `scripts/build-macos.sh --fixtures`. The canvas tiles are real on-screen controls drawn and hit-tested by a custom `NSView`; the canvas is hidden from Accessibility and has no AX children. Both fixtures listen only on `127.0.0.1` (47651, 47652) for the benchmark runner's reset/state calls. They are deterministic and do not depend on Apple's Notes/Mail/Finder AX implementations.

### The 20 tasks

Source of truth: [`benchmarks/tasks.json`](../benchmarks/tasks.json). 15 tasks are AX-visible; 5 require the custom-drawn canvas.

| # | Id | Fixture | Category | Action | Command | Setup before command | Success means |
|---:|---|---|---|---|---|---|---|
| 1 | D01 | Desk | ax | click | `click New Note` | reset | `new_note` activated |
| 2 | D02 | Desk | ax | click | `click Duplicate` | reset | `duplicate_note` activated |
| 3 | D03 | Desk | ax | click | `click Save Draft` | reset | `save_draft` activated |
| 4 | D04 | Desk | ax | type | `type "Quarterly plan"` | focus `title_field` | `title_field == "Quarterly plan"` |
| 5 | D05 | Desk | ax | type | `type "Follow up with design"` | focus `notes_field` | `notes_field == "Follow up with design"` |
| 6 | D06 | Desk | ax | focus | `focus Title` | reset | `title_field` focused |
| 7 | D07 | Desk | ax | focus | `focus Notes` | reset | `notes_field` focused |
| 8 | D08 | Desk | ax | scroll | `scroll down 4` | `scroll_y = 0` | scroll delta ≥ +12 pt |
| 9 | D09 | Desk | ax | scroll | `scroll up 3` | `scroll_y = 320` | scroll delta ≤ −12 pt |
| 10 | D10 | Desk | canvas | click | `click Export PDF` | reset | `export_pdf` activated |
| 11 | D11 | Desk | canvas | click | `click Share Link` | reset | `share_link` activated |
| 12 | D12 | Desk | canvas | click | `click Archive` | reset | `archive` activated |
| 13 | I01 | Inbox | ax | click | `click Compose` | reset | `compose` activated |
| 14 | I02 | Inbox | ax | click | `click Refresh` | reset | `refresh` activated |
| 15 | I03 | Inbox | ax | click | `click Mark Read` | reset | `mark_read` activated |
| 16 | I04 | Inbox | ax | focus | `focus Search` | reset | `search_field` focused |
| 17 | I05 | Inbox | ax | type | `type "invoice"` | focus `search_field` | `search_field == "invoice"` |
| 18 | I06 | Inbox | ax | scroll | `scroll down 3` | `scroll_y = 0` | scroll delta ≥ +12 pt |
| 19 | I07 | Inbox | canvas | click | `click Snooze` | reset | `snooze` activated |
| 20 | I08 | Inbox | canvas | click | `click Mute Thread` | reset | `mute_thread` activated |

Action mix: 11 clicks (6 AX + 5 canvas), 3 types, 3 focuses, 3 scrolls. Fixture mix: Desk 12, Inbox 8. Every command is a single command from the deterministic grammar.

Why the canvas tasks are fair: the AX resolver is tried first in **both** modes. In AX-only mode those five tasks end as `not_attempted` (`not_found`), with no preview and not counted as wrong-target. In AX+vision mode the same five tasks trigger one on-demand screenshot of the focused target window, one local model call, a preview (highlight around the predicted point), confirmation, and a coordinate click. If AX unexpectedly resolves a canvas label through an unrelated element in some macOS version, the run is invalid and must be investigated; the fixture hides the canvas and sets no AX children deliberately.

### Same tasks, three modes

For a given run directory:

| Run | Command flags for Latch | Notes |
|---|---|---|
| AX-only | `--mode ax` | No screenshot ever taken; server not used |
| AX + UI-TARS-2B-SFT | `--mode ax+vision --model ui-tars-2b-sft --vision-url http://127.0.0.1:8080` | Local `llama-server` with `UI-TARS-2B-SFT-Q4_K_M.gguf` + `mmproj-UI-TARS-2B-SFT-f16.gguf` |
| AX + Qwen3-VL-2B-Instruct | `--mode ax+vision --model qwen3-vl-2b-instruct --vision-url http://127.0.0.1:8080` | Local `llama-server` with `Qwen3VL-2B-Instruct-Q4_K_M.gguf` + `mmproj-Qwen3VL-2B-Instruct-F16.gguf` |

The app binary is the same for all runs (built with `--features vision`), so **app size is identical across modes**. The difference is runtime data: none for AX, two model files + `llama-server` RSS for each vision candidate.

### Execution protocol

`scripts/run-benchmark.sh` starts both fixtures, then for each mode runs `latch-bench run`, which spawns `dist/Latch.app/Contents/MacOS/latch-app` with a temporary two-app allowlist and `--automation`. For every task:

1. `POST /reset` on the fixture with the task's setup (`focus` and/or `scroll_y`), wait until the fixture reports itself frontmost, then sleep `settle_ms` (120 ms).
2. Record wall-clock `t0` and write `{"op":"command","id":"<id>","text":"<command>"}` to the app's stdin.
3. The app runs its real workflow (open/activate panel, submit, activate target, resolve AX or fallback to vision, show overlay + HUD). On `{"event":"preview",...}` record `t_preview`; on `{"event":"cancelled",...}` before preview record `t_decision` and stop this task.
4. If previewed, write `{"op":"confirm","id":"<id>"}` and wait for `done` or `cancelled`; record `t_done`.
5. Sleep 90 ms, `GET /state` from the fixture, and classify the outcome from the observed control activation / field values / focus / scroll offset.
6. Next task resets the fixture. A one-task warm-up (not counted; first canvas task for vision modes, first task for AX mode) runs before the measured 20.

No user interaction occurs during a run; the fixture apps must not be touched. Commands use the same `submit_text → resolve → preview → gate → execute` functions as interactive use. Hotkeys are registered but not required; only the panel activation and hotkey presses differ.

### Metrics and exact definitions

Primary summary (per mode, 20 tasks):

- **Success rate:** `successes / 20`. A success is an executed action whose fixture-observed result matches the task's expected state. A cancellation is never a success.
- **Wrong-target rate:** `wrong_targets / 20`. A wrong target is an *executed* action that reached a control other than the requested one:
  - click: `last_activated` is a different control;
  - focus: `focused` is a different text field;
  - type: the expected field is unchanged from baseline while another field changed;
  - scroll: no separate scroll target exists, so a wrong direction/insufficient delta is counted as `wrong_effect`, not wrong-target.
  Cancellations (`not_attempted`), timeouts and execution errors are reported separately and are not wrong targets.
- **Time to preview:** wall-clock milliseconds from writing the `command` JSON line to receiving the app's `preview` event. It includes panel open/activation, target app activation, the 45 ms settle (or waiting for frontmost), AX snapshot + matching, on-demand screenshot + local model inference when fallback is used, and overlay/HUD ordering. For tasks cancelled before a preview (e.g. AX-only canvas tasks), no preview exists; they are excluded from the preview timing and `previewed`/`n` is reported. This is why a separate **time to decision** (command → preview or terminal cancellation, over all 20 tasks) is also recorded.
- **Median / p95:** median is the conventional median (mean of the two middle samples for even n). p95 is nearest-rank: with 20 previewed samples, the 19th smallest; with 12, the 12th. The timing summary records `n`, median, p95, min and max.
- **Other timings recorded in JSON:** `confirm_to_done_ms` (confirm sent → done event, includes re-validation + action), `app_reported_preview_ms` (the app's internal elapsed from accepted command to preview; useful to compare IPC overhead), and `time_to_decision_ms`.
- **Peak RSS:** `ps -o rss= -p <pid>` sampled every 20 ms from process start (before `ready`) to shutdown. `peak_rss_app_kb` is `latch-app`'s own peak. `peak_rss_model_server_kb` is a separate column sampled from the `llama-server` PID. Fixture apps and Terminal are not included. RSS includes shared frameworks mapped into the process; unified GPU memory on Apple Silicon is not a separate pool, so don't add the two RSS values to get a hardware requirement.
- **App size:** recursive byte size of the `Latch.app` bundle (binary + Info.plist + resources). Same binary for all three runs.
- **Model size:** recursive byte size of the model directory passed as `--model-size-path` (weights + mmproj for vision; or the Cohere Transcribe model directory for speech). `llama-server` itself is external and not counted as model size; its version is recorded in `environment.txt`.
- **Not counted as success/wrong target:** `not_attempted` (preview never shown), `execution_failed` (confirm sent but action failed), `timeout` (runner deadline 60 s for AX, 90 s for vision; option default 120 s), `harness_error` (fixture unavailable/reset failure).

### Pre-registered vision ship gate

Implemented in `latch-bench gate --ax ax.json --vision <files...>` (defaults):

| Criterion | Threshold |
|---|---|
| Success-rate gain over AX-only | ≥ **+0.10** absolute (10 percentage points) |
| Extra successful tasks | ≥ **2** of 20 |
| Wrong-target-rate increase over AX-only | ≤ **+0.05** absolute (5 percentage points) |
| p95 time to preview (vision run) | ≤ **6000 ms** |
| Selection among passing candidates | highest success rate → lowest wrong-target rate → lowest p95 preview latency → lowest model-server peak RSS → smallest model files |

A candidate that does not pass every criterion is not shippable. If no candidate passes, `gate.json` has `"ship_vision": false` and the recommendation is to keep vision off and ship the typed-only Accessibility build. The criteria can be overridden with flags for sensitivity analysis, but the defaults above are the pre-registered rule and what `scripts/run-benchmark.sh` uses.

### Reproduction

On an Apple Silicon Mac with a GUI session:

```bash
# 0. Prerequisites: Xcode CLT, Rust + aarch64-apple-darwin target, cmake, llama-server
brew install llama.cpp cmake           # example; any recent llama.cpp build with Metal + mtmd

# 1. Models (optional for AX-only; needed for vision)
./scripts/fetch-models.sh all

# 2. Build the app (vision client compiled in; still off by default in config), fixtures, runner
./scripts/build-macos.sh --with-vision --with-speech --fixtures
cargo build --release --target aarch64-apple-darwin -p latch-bench

# 3. Verify the task manifest and unit tests on the Mac
cargo test --workspace
target/aarch64-apple-darwin/release/latch-bench verify --tasks benchmarks/tasks.json

# 4. Grant Accessibility (and Screen Recording for vision) to dist/Latch.app, then run
./scripts/run-benchmark.sh
# AX-only (no llama-server needed):
./scripts/run-benchmark.sh --ax-only --out-dir benchmarks/results/ax-only-$(date +%Y%m%d-%H%M%S)
```

Artifacts in the run directory:

- `ax.json`, `ui-tars-2b-sft.json` (if run), `qwen3-vl-2b-instruct.json` (if run) — full per-task results and summary
- `report.md` — summary table, per-category breakdown, per-task outcomes, environment
- `gate.json` — candidate metrics, criteria, checks, decision
- `environment.txt`, `llama-server-<model>.log`

Manual runner examples:

```bash
APP=dist/Latch.app/Contents/MacOS/latch-app
BENCH=target/aarch64-apple-darwin/release/latch-bench
$BENCH run --mode ax --app "$APP" --out /tmp/ax.json
$BENCH report --results /tmp/ax.json --results /tmp/ui-tars.json --out /tmp/report.md
$BENCH gate --ax /tmp/ax.json --vision /tmp/ui-tars.json --vision /tmp/qwen3.json --out /tmp/gate.json
```

`latch-bench run` expects both fixture apps to be running (`open -na dist/fixtures/DeskFixture.app`, `open -na dist/fixtures/InboxFixture.app`) and a vision `llama-server` already healthy on the loopback URL for `ax+vision`; `run-benchmark.sh` handles all of that. The fixtures are not left running by the script (it kills only the fixture binaries launched for the run).

### Threats to validity / notes

- **One pass of 20 tasks per mode.** The report gives medians/p95 over tasks, not confidence intervals across repeated runs. For a stability check, run `run-benchmark.sh` 3–5 times with identical builds/models and compare medians and gate decisions. Machine load, thermal throttling and model cold-start can shift latency.
- **Warm-up** covers one not-counted task per mode (including a canvas task in vision modes so the screenshot, model, event posting and overlay paths are all exercised once). `llama-server` is waited on until `/health` is ready, so model load time is excluded from per-task latency; it is visible in the server log and isn't part of "time to preview".
- **Display scaling:** screenshot pixels can be 2× points on Retina; mapping uses actual PNG dimensions, so coordinates are independent of the scale factor. The report's environment file records display resolution/looks-like for context.
- **macOS version and AX behavior** can change native control exposure. The benchmark uses fixture apps to keep the 20 tasks stable; it is not a claim about all real apps.
- **Canvas tasks are synthetic** and intentionally hide controls from AX to create a measurable difference between the two modes. Real apps usually expose more; vision's value in this MVP is the long tail of custom-drawn controls, and its cost is latency, RAM, disk and a larger app build.
- **`--jinja`** is passed to `llama-server` so each GGUF's embedded chat template is honored. If a specific llama.cpp build handles a model's projector or template differently, record the version in `environment.txt` and use a build where `/v1/chat/completions` returns valid content for both candidates.
- **Privacy during runs:** screenshots only ever contain the fixture window; audio files are synthesized locally and only read by the speech benchmark. No task data leaves the machine.

## Push-to-talk speech benchmark

- Corpus: `benchmarks/speech/manifest.json` + `benchmarks/speech/audio/s01.wav … s20.wav` (20 phrases in `benchmarks/speech/phrases.tsv`), synthesized on the test Mac with `say -v Samantha -r 175` and converted to 16 kHz mono 16-bit PCM WAV (`afconvert`). Voice/rate are fixed in `scripts/gen-speech-corpus.sh`; voice availability can vary with installed macOS voices.
- Engine: the same `speech::Transcriber` (`cohere-transcribe-rs 2.0.1`, MLX/Metal backend) and WAV reader used by push-to-talk. The Cohere Transcribe 2.0 Nano directory `models/speech/cohere-transcribe-2.0-nano` is validated and loaded once; each phrase is transcribed with `language = en` (or `auto` via `--language auto`) and `transcript_mode = clean` by default (`verbatim` selectable), greedy decoding, no word timestamps. The model always punctuates; the benchmark scores the **raw transcript** against the reference, it does not strip punctuation. The app's voice-command path strips trailing sentence punctuation before parsing.
- Command: `./scripts/run-speech-benchmark.sh [--out path]`, which calls `latch-app --speech-bench benchmarks/speech/manifest.json --speech-model-dir models/speech/cohere-transcribe-2.0-nano --language en --transcript-mode clean --out benchmarks/results/cohere-transcribe-2.0-nano.json`. `latch-app` must be built with `--with-speech` (macOS 14+, full Xcode + Metal toolchain, cmake).
- Output JSON (`SpeechBenchReport`): engine/backend strings, language, transcript mode, model directory and recursive **model bytes** (4 files, 913,967,221 B for this checkpoint), item count, **mean WER**, exact-match count, **latency ms summary (median/p95 over per-file transcription calls, warm in-process model)**, **peak RSS bytes** via `getrusage(RUSAGE_SELF).ru_maxrss` (on macOS this includes GPU/unified memory touched by the process as reported by the OS) and per-item `{reference, hypothesis, wer, latency_ms}`.
- WER normalization: lowercase, split on non-alphanumeric except apostrophes, ignore empty tokens, Levenshtein distance over words divided by reference word count. “four” vs “for” is one substitution over three words (WER 1/3). Punctuation and capitalization therefore do not affect the score.
- Model loading is done before timing starts; the reported peak RSS includes the loaded model (upstream reports ~3.9 GB peak for the 0.5B MLX model on an M4 Pro, so treat low-memory Macs accordingly). The 20 phrases are also the source of truth for spoken-command experiments with the real hotkey path, but the benchmark itself calls the transcription engine directly and does not simulate hotkey timing.
- Language / mode sensitivity: run with `LATCH_SPEECH_LANG=auto` or `LATCH_SPEECH_MODE=verbatim` to check the effect of automatic language detection or filler-preserving transcripts. `LATCH_SPEECH_LANG` accepts any Cohere-supported code: `ar de el en es fr it ja ko nl pl pt vi zh`, or `auto`.

## Results status

**No measured results are reported here yet.** This repository was prepared in a Linux arm64 environment without macOS/AppKit, TCC, Metal or `llama.cpp`. Writing down success rates, RAM, latency or WER from imagination would defeat the purpose of the gate. The intended workflow is:

1. Run `scripts/run-benchmark.sh` and `scripts/run-speech-benchmark.sh` on the Apple Silicon target (macOS 14+ for the MLX speech build).
2. Commit the generated `benchmarks/results/run-*/` directory (raw JSON + report + gate; logs optionally).
3. Update this section with the measured table and gate decision, or state that vision is not shipped.

The report table produced by `report.md` already has the required columns: success rate, wrong-target rate, median/p95 time to preview, peak RSS (app and model server separately), and app/model sizes separately, plus the per-category AX/canvas split that shows where any gain comes from.
