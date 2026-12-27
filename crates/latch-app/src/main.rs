//! Latch: offline-first, confirmation-first macOS desktop assistant.

use clap::Parser;
use std::path::PathBuf;

#[derive(Debug, Parser, Clone)]
#[command(
    name = "latch-app",
    version,
    about = "Offline-first macOS confirm-before-act helper"
)]
pub struct Args {
    /// Path to config.json (default: ~/Library/Application Support/Latch/config.json)
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// Benchmark/automation mode: JSONL commands on stdin, JSONL events on stdout
    #[arg(long)]
    pub automation: bool,
    /// Override vision mode for this run: ax (Accessibility only) or ax+vision
    #[arg(long)]
    pub mode: Option<String>,
    /// Loopback-only local llama-server origin, e.g. http://127.0.0.1:8080
    #[arg(long)]
    pub vision_url: Option<String>,
    /// Vision model: ui-tars-2b-sft or qwen3-vl-2b-instruct
    #[arg(long)]
    pub vision_model: Option<String>,
    /// Directory containing the local Cohere Transcribe 2.0 Nano model
    /// (config.json, processor_config.json, tokenizer.json, model.safetensors)
    #[arg(long)]
    pub speech_model_dir: Option<PathBuf>,
    /// Run the push-to-talk speech benchmark over a WAV manifest and exit
    #[arg(long)]
    pub speech_bench: Option<PathBuf>,
    /// Where to write the speech benchmark JSON (default: stdout)
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Language code for speech, or "auto" for detection (default: config, en)
    #[arg(long)]
    pub language: Option<String>,
    /// Transcript mode for speech: "clean" (default) drops fillers, "verbatim" keeps them
    #[arg(long, value_parser = ["clean", "verbatim"])]
    pub transcript_mode: Option<String>,
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!(
        "latch-app is a native macOS application (AppKit + Accessibility). Build it on Apple Silicon with scripts/build-macos.sh."
    );
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod panel;
#[cfg(target_os = "macos")]
mod util_ns;

#[cfg(target_os = "macos")]
fn main() {
    use app::AppDelegate;
    use latch_core::config::{default_config_path, Config, VisionMode};
    use latch_core::local_http;
    use latch_core::VisionModel;
    use latch_macos::speech;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::MainThreadMarker;

    let args = Args::parse();
    let config_path = args.config.clone().unwrap_or_else(default_config_path);
    let mut config = if config_path.exists() {
        match Config::load(&config_path) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("latch: invalid config: {err}");
                std::process::exit(2);
            }
        }
    } else {
        Config::default()
    };

    if let Some(dir) = &args.speech_model_dir {
        config.speech.model_dir = Some(dir.display().to_string());
    }
    if let Some(mode) = &args.transcript_mode {
        config.speech.transcript_mode = Some(mode.clone());
    }
    if let Some(language) = &args.language {
        config.speech.language = language.clone();
    }

    if let Some(manifest) = &args.speech_bench {
        let Some(model_dir) = config.speech.model_dir.clone() else {
            eprintln!(
                "latch: --speech-bench needs --speech-model-dir <dir> or speech.model_dir in config"
            );
            std::process::exit(2);
        };
        if let Err(err) = config.validate() {
            eprintln!("latch: invalid config: {err}");
            std::process::exit(2);
        }
        let language = config.speech.language.clone();
        let transcript_mode = config.speech.transcript_mode.clone();
        match speech::run_speech_benchmark(
            manifest,
            std::path::Path::new(&model_dir),
            &language,
            transcript_mode.as_deref(),
        ) {
            Ok(report) => {
                let json = serde_json::to_string_pretty(&report).expect("speech report serializes");
                if let Some(out) = &args.out {
                    if let Some(parent) = out.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Err(err) = std::fs::write(out, json + "\n") {
                        eprintln!("latch: could not write {}: {err}", out.display());
                        std::process::exit(1);
                    }
                    println!("wrote {}", out.display());
                } else {
                    println!("{json}");
                }
                return;
            }
            Err(err) => {
                eprintln!("latch: speech benchmark failed: {err}");
                std::process::exit(1);
            }
        }
    }

    if let Some(mode) = &args.mode {
        match mode.as_str() {
            "ax" => config.vision.mode = VisionMode::Off,
            "ax+vision" => {
                if !cfg!(feature = "vision") {
                    eprintln!("latch: --mode ax+vision requires a build with --features vision");
                    std::process::exit(2);
                }
                config.vision.mode = VisionMode::Fallback;
            }
            other => {
                eprintln!("latch: unknown --mode '{other}' (use ax or ax+vision)");
                std::process::exit(2);
            }
        }
    }
    if let Some(url) = &args.vision_url {
        match local_http::validate_base_url(url) {
            Ok(origin) => config.vision.server_url = origin,
            Err(err) => {
                eprintln!("latch: {err}");
                std::process::exit(2);
            }
        }
    }
    if let Some(model) = &args.vision_model {
        match VisionModel::from_id(model) {
            Some(m) => config.vision.model = m,
            None => {
                eprintln!("latch: unknown --vision-model '{model}' (use ui-tars-2b-sft or qwen3-vl-2b-instruct)");
                std::process::exit(2);
            }
        }
    }
    if let Err(err) = config.validate() {
        eprintln!("latch: invalid config: {err}");
        std::process::exit(2);
    }
    if args.automation && config.allowlist.len() != 2 {
        eprintln!("latch: --automation requires exactly two allowlisted apps in the config");
        std::process::exit(2);
    }

    let mtm = MainThreadMarker::new().expect("Latch must start on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = AppDelegate::new(mtm, args, config, config_path);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
