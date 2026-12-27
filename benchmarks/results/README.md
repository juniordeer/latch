# Benchmark results

This directory holds outputs produced on Apple Silicon by
`scripts/run-benchmark.sh` and `scripts/run-speech-benchmark.sh`.

No numbers are committed here yet: the repository was authored and
cross-checked on a Linux arm64 host, where AppKit, Accessibility, the native
overlay, the fixtures and llama.cpp/Metal cannot execute. Nothing in this
folder should be read as a measured result until a run directory exists.

Each `run-<UTC timestamp>/` contains:

- `ax.json` — 20-task result, Accessibility only
- `ui-tars-2b-sft.json`, `qwen3-vl-2b-instruct.json` — 20-task results, AX + local vision fallback
- `report.md` — success rates, wrong-target rates, median / p95 time to preview, peak RSS, app and model sizes
- `gate.json` — ship/no-ship decision from the pre-registered criteria
- `environment.txt` — hardware, OS, Rust, llama.cpp version, high-level build info
- `llama-server-<model>.log` — local server log (Metal offload, load time, errors)

`scripts/run-speech-benchmark.sh` writes `cohere-transcribe-2.0-nano.json` here (raw per-phrase transcripts, WER, latency, peak RSS).

See `docs/BENCHMARK.md` for metric definitions and the exact commands.
