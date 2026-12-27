# Optional model evaluation

Checked on **2026-12-27** against Hugging Face model-card metadata/API and crate metadata. Latch bundles **no** model weights. The default build is typed-command-only and downloads nothing.

## Summary of decisions

| Role | Choice | License | Runtime in Latch | Why |
|---|---|---|---|---|
| Push-to-talk ASR | **Cohere Transcribe 2.0 Nano** (`CohereLabs/cohere-transcribe-2.0-nano`) via `cohere-transcribe-rs 2.0.1` (MLX backend) | Apache-2.0 (model and Rust crate); MLX/mlx-c MIT | In-process Rust crate on Apple GPU/Metal; behind `speech` feature; macOS 14+ | 450M-parameter ASR, 14 languages, clean/verbatim modes, Rust-native runtime listed on the model card, no Python service at runtime; replaces the earlier Whisper Tiny choice |
| Vision fallback candidate A | **UI-TARS-2B-SFT** (`ByteDance-Seed/UI-TARS-2B-SFT`) | Apache-2.0 | Local `llama-server` (llama.cpp, Metal) on loopback | GUI-grounding specialist in the 2B class; GGUF + mmproj conversions exist; benchmark target required by the brief |
| Vision fallback candidate B (current lightweight alternative) | **Qwen3-VL-2B-Instruct** (`Qwen/Qwen3-VL-2B-Instruct`) | Apache-2.0 | Local `llama-server` (llama.cpp, Metal) on loopback | Current 2B-class general VLM with an official GGUF + mmproj repo; Apache-2.0; same runtime as candidate A |
| Vision runtime | **llama.cpp / Metal** (`llama-server` sidecar) | MIT | Separate local process, loopback HTTP | One runtime for both candidates; Metal on Apple Silicon; mature multimodal chat endpoint; Rust-reachable (see below) |

**Ship rule:** vision is optional and off by default. It is only recommended if the benchmark shows a measurable gain on the same 20 tasks under the pre-registered gate. Until that benchmark is run on Apple Silicon, Latch ships typed-only.

## Model cards and licenses (verified)

### Cohere Transcribe 2.0 Nano

- Repository: <https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano>; Hugging Face metadata checked 2026-12-27: `license: apache-2.0`, `pipeline_tag: automatic-speech-recognition`, `library_name: transformers`, ungated, last modified 2026-12-14. Languages: Arabic, German, Greek, English, Spanish, French, Italian, Japanese, Korean, Dutch, Polish, Portuguese, Vietnamese, Chinese (14).
- Model facts from the card: 450M parameters; FastConformer encoder with rotary position embeddings, QK normalization, SwiGLU and RMSNorm plus a lightweight Transformer decoder with grouped-query attention (`cohere_asr_v2`); trained from scratch with cross-entropy plus CTC/boundary heads for timestamps. It supports automatic language detection (best on clips ≥ 4 s; pass a language explicitly for short utterances), `verbatim` or `clean` transcript modes, optional word timestamps (10 ms) and forced alignment. **No native streaming**: it transcribes audio offline after release. Cohere always punctuates.
- Card-reported accuracy (not re-measured here): 5.77% average English WER on the Open ASR Leaderboard 9-set average, 4.51% average FLEURS error across 14 languages, 0.61% HushBench non-speech output. These are vendor/leaderboard figures, not this project's benchmark.
- Files used by `cohere-transcribe-rs` (the crate reads four files directly; no Python vocabulary-extraction step):

| File | Bytes | SHA-256 (pinned in `scripts/fetch-models.sh`) |
|---|---:|---|
| `config.json` | 1,936 | `257e3681520efc671c34dc065cb04efdb93cb0688ace7654ea2662e5ee506d95` |
| `processor_config.json` | 1,187 | `c6b8badb39b4621af0348edf9c2fca088ff178d8b6e664933c5023ced493b773` |
| `tokenizer.json` | 1,816,684 | `e1d0e811976d86979b8d4320d26b52c626b45588b1d9bb39846613bdb054fee5` |
| `model.safetensors` | 912,147,414 | `4b59b6cec716eb988ac7e2e519293d42c5ddd6c615f58914849508f6d2bedc14` |
| **Total directory** | **913,967,221** | 914.0 MB decimal / 871.6 MiB |

- Runtime chosen: [`cohere-transcribe-rs`](https://crates.io/crates/cohere-transcribe-rs) **2.0.1** (Apache-2.0, repository <https://github.com/second-state/cohere_transcribe_rs>), listed in the model card's ecosystem section as the Rust port by Second State/ByteFuture. It is a complete Rust implementation of the `cohere_asr_v2` architecture; no Python or PyTorch is needed. Latch depends on it with `default-features = false, features = ["mlx"]` behind its own `speech` Cargo feature:
  - **MLX backend (chosen for macOS Apple Silicon):** runs on the Apple GPU through Metal. The crate builds MLX (fetched by CMake at build time, so the first build needs network access) and the bundled mlx-c with CMake and copies `mlx.metallib` beside the executable; `scripts/build-macos.sh --with-speech` copies it into `Latch.app/Contents/MacOS/`.
  - **Build prerequisites:** macOS 14+, full Xcode with the Metal toolchain (`xcodebuild -downloadComponent MetalToolchain`), and `cmake`. The typed-only build keeps macOS 13+ and needs none of this.
  - **Behavior in Latch:** one `Model` is loaded per app launch (background preload when `speech.model_dir` is set) and reused behind a mutex; `TranscribeOptions` uses `language` from config (`en` by default, `auto` supported), `transcript_mode` (`clean` by default), `max_tokens = 448`, no word timestamps. `cohere-transcribe-rs` chunks audio longer than about 35 s at quiet points and rejoins transcripts, so push-to-talk is not limited to 30 s.
  - The crate's alternative `tch-backend` uses libtorch on CPU; Latch does not use it on macOS.
- Upstream performance reported in the `cohere-transcribe-rs` README (MacBook Pro M4 Pro, 64 GB, warm in-process times; **not measured by Latch**): 0.5B MLX transcribes a 4.2 s clip in ~0.05 s, 8.0 s in ~0.09 s, 44.6 s in ~0.42 s and 312 s in ~1.67 s, with ~0.2 s model load and **~3.9 GB peak memory (includes Metal/GPU memory)**; the libtorch CPU backend uses ~3.0 GB peak and ~0.15 s for the 4.2 s clip. The upstream table lists ~0.9 GB download and ~4 GB runtime RAM for Nano. Latch's own `run-speech-benchmark.sh` measures this machine's latency, peak RSS and model bytes separately.
- Why this model/runtime: it is a current (December 2026), Apache-2.0, 450M-parameter ASR model with a real Rust in-process runtime and a first-class Apple GPU path, replacing Whisper Tiny (`whisper-rs`, 77.7 MB, English-only `.en` checkpoint). The cost is a much larger download (~914 MB vs ~78 MB), a heavier build (Xcode Metal toolchain + MLX) and higher memory use (~4 GB vs a few hundred MB), which is why push-to-talk remains an optional Cargo feature and model download. Cohere's `clean` mode and low non-speech output rate are useful for dictation, but Latch still validates every transcript through its strict command parser and never guesses.
- Other Cohere runtimes checked and not chosen for this build:
  - `cohere-transcribe` 0.1.0 (`tyrchen/cohere-transcribe-rs`) — zero-MLX native Metal 4 Rust engine; very new (0.1.0, few downloads) compared with the model-card-listed `cohere-transcribe-rs 2.0.1`, which upstream reports as transcript-identical to the reference on all 56 nano test runs.
  - `mlx-audio` (Python/MLX), `transformers` (Python ≥ 3.11, `transformers ≥ 5.27.0`), vLLM, `transcribe.cpp`, `llama.cpp`, CrispASR GGUF, `cohere-asr.c`, `cohere-metal`, `cohere_transcribe_rs` CLI/server — listed on the model card; a separate Python service or external binary would need its RAM and disk counted separately. Cohere Transcribe 2 Nano's GGUF conversions (e.g. CrispASR) remain a possible later runtime to shrink disk/RAM if the Rust MLX path proves too heavy.
- Validation in this workspace (Linux arm64, not macOS): `speech.rs` compiled and ran against `cohere-transcribe-rs 2.0.1` with its CPU/libtorch backend, loaded the pinned `cohere-transcribe-2.0-nano` directory, and transcribed the official English test clip `tests/audio/en_us-1671__row_000110.wav` from the model repo as “Congress began funding the Obscenity Initiative in fiscal 2005 and specified that the FBI must devote 10 agents to adult pornography.” — WER 0.0 against the released reference transcript after normalization. The macOS MLX backend, Metal build, microphone capture and actual `say`-synthesized command corpus were not run here.

### UI-TARS-2B-SFT

- Repository: <https://huggingface.co/ByteDance-Seed/UI-TARS-2B-SFT>; metadata: `license: apache-2.0`, `pipeline_tag: image-text-to-text`, released 2025-01-20. The card describes a native GUI agent model trained for perception, grounding and action; its ScreenSpot v2 table reports 84.7 average for UI-TARS-2B (reported by the model card; not independently re-measured here).
- Architecture: Qwen2-VL-family multimodal model, 2B class. The official repository ships Transformers weights, not GGUF. The card links GGUF variants, but the vision projector (`mmproj`) and ready-to-run llama.cpp conversion used here come from Apache-2.0 community repositories (both verified to contain the model and mmproj files on 2026-12-27):
  - `bartowski/UI-TARS-2B-SFT-GGUF` (Apache-2.0): `UI-TARS-2B-SFT-Q4_K_M.gguf` + `mmproj-UI-TARS-2B-SFT-f16.gguf`
  - `mradermacher/UI-TARS-2B-SFT-GGUF` (Apache-2.0): equivalent files (`UI-TARS-2B-SFT.Q4_K_M.gguf`, `UI-TARS-2B-SFT.mmproj-fp16.gguf`)
- Latch's fetch script pins bartowski's files and SHA-256s them (see `scripts/fetch-models.sh`).
- Grounding convention: UI-TARS uses action syntax such as `click(start_box='<|box_start|>(x,y)<|box_end|>')`. With the official grounding/computer-use parser (`model_type="qwen25vl"`, factor 1000) coordinates are interpreted as **0..1000 normalized**. Latch's prompt pins the 0..1000 convention and its parser extracts the first `(x, y)` pair, accepting extra `Thought:`/`Action:` text.
- Apple Silicon runtime: no official MLX conversion was found in the model card or ByteDance repositories; an open feature request for official MLX support exists (<https://github.com/bytedance/UI-TARS/issues/193>). llama.cpp supports the Qwen2-VL architecture and the bartowski/mradermacher repos provide the matching `mmproj`, so **llama.cpp/Metal** is the supported local path used here.

### Qwen3-VL-2B-Instruct (lightweight local alternative)

- Repositories:
  - <https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct> (`license: apache-2.0`, released 2025-09-15 per model card / 2025-10 model card update)
  - Official GGUF: <https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF> (`license: apache-2.0`)
- Files used:
  - `Qwen3VL-2B-Instruct-Q4_K_M.gguf` — 1,107,409,952 bytes
  - `mmproj-Qwen3VL-2B-Instruct-F16.gguf` — 819,394,848 bytes
  - SHA-256s are pinned in `scripts/fetch-models.sh`.
- License is Apache-2.0 for both the original model and the official GGUF repo, commercial use permitted with notice; weights are ungated (at check time).
- Apple Silicon runtime: the official GGUF card explicitly lists llama.cpp/llama-server and Apple Silicon Metal among supported targets. MLX community conversions exist, but the same llama.cpp runtime can serve both candidates, so MLX was not selected.
- Prompting: Latch asks for JSON only (`{"x":0-1000,"y":0-1000}`), with the same top-left origin, 0..1000 normalization, and “center of the requested control” instruction as the UI-TARS prompt. The parser accepts JSON (with code fences/prose), plain `(x, y)`, or UI-TARS-style action syntax, and rejects values outside 0..1000.

### Why Qwen3-VL-2B-Instruct is the alternative (not a 3B/7B model)

- It is in the same 2B weight class and disk range as UI-TARS-2B-SFT while being newer and officially packaged for llama.cpp with a vision projector.
- Qwen2.5-VL-3B-Instruct has a larger footprint and the Hugging Face API listed no `license` field in its card metadata at check time; it predates the “current” 2025-09 Qwen3-VL line. Qwen3-VL-2B-Instruct is the cleaner, current, clearly Apache-2.0 2B choice.
- UI-TARS-1.5-7B / UI-TARS-7B are 7B-class and roughly 4 GB quantized; they are a different footprint class and not “lightweight 2B” comparisons. They are not part of this benchmark.

## Disk footprint (weights and projector only)

| Model | Main weights | Vision projector | Total | Decimal | Binary |
|---|---:|---:|---:|---:|---:|
| UI-TARS-2B-SFT (Q4_K_M + f16 mmproj) | 1,117.3 MB | 1,331.7 MB | 2,448,975,904 B | 2.45 GB | 2.28 GiB |
| Qwen3-VL-2B-Instruct (Q4_K_M + F16 mmproj) | 1,107.4 MB | 819.4 MB | 1,926,804,800 B | 1.93 GB | 1.79 GiB |
| Cohere Transcribe 2.0 Nano (`model.safetensors` + config/tokenizer/processor) | 912.1 MB | — | 913,967,221 B | 914.0 MB | 871.6 MiB |

These are **model** sizes and are reported separately from the Latch app bundle size. `latch-bench run --model-size-path <dir>` computes the actual recursive directory size and writes it to the result JSON so a report never depends on hand-typed numbers. Shared system/cache files (e.g. llama.cpp binaries) are not included in model size; `llama-server` is an externally installed executable and is not bundled in `Latch.app`.

## Runtime evaluation

### llama.cpp / local `llama-server` (chosen)

- **Apple Silicon support:** Metal backend is a first-class llama.cpp target; `llama-server` loads the Q4_K_M model and offloads layers with `-ngl 99` plus the multimodal projector (`--mmproj`). The benchmark script records `llama-server --version` and the server log.
- **Rust compatibility:** llama.cpp has Rust bindings (`llama-cpp-2 0.1.161`, MIT OR Apache-2.0; `mtmd` feature exists alongside `llama-cpp-sys-2`). Latch's **app** does not link it: the benchmark uses the `llama-server` sidecar because it gives one OpenAI-compatible multimodal endpoint for both model families and avoids coupling the small app to a large C++ build. The sidecar is local only (`--host 127.0.0.1`), and its memory and disk are counted separately:
  - **RSS:** `latch-bench run --model-server-pid <pid>` samples `/bin/ps -o rss= -p <pid>` every 20 ms for the duration of the 20-task run and records `peak_rss_model_server_kb` separately from `peak_rss_app_kb`.
  - **Disk:** model files are measured via `--model-size-path`; the llama.cpp install is external and documented with its version. No GPU/Metal memory is claimed to be disjoint from process RSS on unified-memory Macs; report both process RSS figures and the combined working-set caveat from `report.md`.
- **Why not an in-process Rust runtime for vision now?** The `llama-cpp-2` crate exposes `mtmd` types, but `llama-server` already handles model-specific chat templates, image preprocessing, sampling and context; wiring those manually is extra C++/Rust surface that does not change the benchmark question. If vision passes the gate, moving the inference behind `llama-cpp-2`/`mtmd` in-process is the natural next size reduction; the request/response boundary in `latch_core::vision` is deliberately a single function so that swap is local.
- **Why not MLX / mlx-vlm?** MLX is Apple's array framework and is fast on Apple Silicon, but `mlx-vlm` is a Python package/service requiring a separate Python environment and model conversion. UI-TARS-2B-SFT has no official MLX conversion; using MLX would mean a second runtime/service just for Qwen3-VL and two different stacks to benchmark. It remains a reasonable later candidate if llama.cpp latency or accuracy fails the gate.

### Memory accounting for a separate service

Because `llama-server` is a separate process, a vision-enabled setup has two processes:

1. `Latch.app` (menu-bar app, AX snapshots, overlay, PNG read/base64, HTTP client) — `peak_rss_app_kb`;
2. `llama-server` (weights + projector + KV cache + vision encoder) — `peak_rss_model_server_kb`.

`report.md` shows both columns and the model disk size; `gate.json` uses the model-server peak as a tie-breaker only after success rate, wrong-target rate and p95 latency. On unified memory, both processes share the same physical RAM; do not sum RSS as if it were a hardware requirement.

### Expected (not measured) memory

Weight files alone are 1.93 GB (Qwen3-VL) and 2.45 GB (UI-TARS), so a vision run cannot use less than that; KV cache, image tokens, Metal buffers and the OS add more. Latch intentionally does **not** quote a fabricated peak RSS: the harness measures it on the actual machine. For context, a 16 GB Apple Silicon Mac has enough unified memory to host either 2B-class model alongside the OS, while 8 GB machines are tight once the projector and KV cache are loaded. This is a sizing guideline, not a benchmark result.

## What the vision gate must show

The benchmark compares on the same 20 tasks:

- Accessibility only (`--mode ax`);
- Accessibility + UI-TARS-2B-SFT fallback;
- Accessibility + Qwen3-VL-2B-Instruct fallback.

A candidate passes only if all hold (implemented in `latch-bench gate`):

1. success rate gain ≥ **10 percentage points** over AX-only;
2. at least **2 extra successful tasks** out of 20;
3. wrong-target rate increase ≤ **5 percentage points** (wrong target is an executed action on the wrong control, not a cancellation);
4. p95 time to preview ≤ **6000 ms**.

If several pass, choose the highest success rate; tie-break by lower wrong-target rate, lower p95 preview latency, lower model-server peak RSS, then smaller model files. If none pass, vision does not ship: the typed-only Accessibility build is the product, and the optional `vision` Cargo feature remains benchmark-only. The full criteria and metric definitions are in [BENCHMARK.md](BENCHMARK.md).

## Push-to-talk decision

Push-to-talk is kept optional behind the `speech` Cargo feature because it now needs a 914 MB model download, a heavier native build (full Xcode + Metal toolchain + CMake + MLX), around 4 GB of runtime memory according to the upstream Rust port, and microphone permission. It is independent of the vision gate, but its benchmark must still be read before claiming reliability on spoken commands: ASR can mishear short words, and Latch never retries or guesses a fuzzy parse. Spoken text goes through the same strict parser after trailing sentence punctuation (which Cohere always emits) is stripped; if ASR produces something that is not one of the four commands, the editor shows the parse error and no action is prepared. The reported `mean WER`, exact-match count, latency, peak RSS and model bytes in `benchmarks/results/cohere-transcribe-2.0-nano.json` are the evidence for that trade-off.

## Provenance and reproducibility notes

- Model file SHA-256s in `scripts/fetch-models.sh` were taken from the Hugging Face tree API (`lfs.oid`) on 2026-12-27; the three small Cohere JSON files are non-LFS blobs, so their hashes were computed from the downloaded files and the download was re-verified. Re-check upstream if a repository is updated.
- Model repositories can change their README or files; pinning file names + hashes is why the fetch script is reproducible. Commit/ref pinning at the file level can be added by replacing `main` with a revision hash in the URLs.
- Model cards do not replace legal review. Apache-2.0 requires keeping notices; MIT requires the copyright/permission notice. `Latch.app` ships none of these model weights, so distribution of the app alone does not redistribute them. The speech build does link MLX/mlx-c and `cohere-transcribe-rs`; keep their MIT/Apache-2.0 notices when distributing binaries.
- Third-party indexes disagree about UI-TARS-2B-SFT's exact parameter count (roughly 2.2–2.4 B). This does not affect disk sizes, which are measured from the actual files.
