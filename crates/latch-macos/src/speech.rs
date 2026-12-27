//! Push-to-talk speech capture and local transcription with Cohere Transcribe
//! 2.0 Nano (`CohereLabs/cohere-transcribe-2.0-nano`).
//!
//! Enabled with the `speech` Cargo feature. Without it these functions return a
//! clear error and typed commands continue to work with no model at all.
//!
//! On Apple Silicon the transcription engine is `cohere-transcribe-rs` with
//! its MLX backend (Apple GPU / Metal). Audio stays in memory; nothing is
//! written to disk or sent anywhere. The model directory is read-only.

#[cfg(feature = "speech")]
use latch_core::metrics::word_error_rate;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Files required by `cohere-transcribe-rs` for a Cohere Transcribe 2.0
/// checkpoint. Checked before loading so errors are actionable.
pub const MODEL_FILES: [&str; 4] = [
    "config.json",
    "processor_config.json",
    "tokenizer.json",
    "model.safetensors",
];

/// Default language/mode for the bundled benchmark. `auto` lets the model
/// detect one of its 14 languages.
pub const DEFAULT_LANGUAGE: &str = "en";
pub const DEFAULT_TRANSCRIPT_MODE: &str = "clean";

#[derive(Debug, Clone)]
pub enum SpeechEvent {
    Transcribed { text: String },
    Failed { message: String },
}

#[cfg(feature = "speech")]
mod imp {
    use super::*;
    use cohere_transcribe_rs::model::{Model, TranscribeOptions};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::time::Duration;

    pub struct Recorder {
        samples: Arc<Mutex<Vec<f32>>>,
        sample_rate: u32,
        _stream: cpal::Stream,
        started: std::time::Instant,
    }

    impl Recorder {
        pub fn start() -> Result<Self, String> {
            let host = cpal::default_host();
            let device = host
                .default_input_device()
                .ok_or_else(|| "no default microphone input device".to_string())?;
            let config = device
                .default_input_config()
                .map_err(|e| format!("microphone config: {e}"))?;
            let sample_rate = config.sample_rate().0;
            let channels = config.channels() as usize;
            let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
            let sink = samples.clone();
            let err_fn = |e| eprintln!("latch: microphone stream error: {e}");
            let stream =
                match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_input_stream(
                        &config.into(),
                        move |data: &[f32], _| {
                            if let Ok(mut buf) = sink.lock() {
                                buf.extend(data.chunks(channels).map(|frame| {
                                    frame.iter().copied().sum::<f32>() / channels as f32
                                }));
                            }
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I16 => device.build_input_stream(
                        &config.into(),
                        move |data: &[i16], _| {
                            if let Ok(mut buf) = sink.lock() {
                                buf.extend(data.chunks(channels).map(|frame| {
                                    frame.iter().map(|&s| s as f32 / 32768.0).sum::<f32>()
                                        / channels as f32
                                }));
                            }
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::U16 => device.build_input_stream(
                        &config.into(),
                        move |data: &[u16], _| {
                            if let Ok(mut buf) = sink.lock() {
                                buf.extend(data.chunks(channels).map(|frame| {
                                    frame
                                        .iter()
                                        .map(|&s| (s as f32 - 32768.0) / 32768.0)
                                        .sum::<f32>()
                                        / channels as f32
                                }));
                            }
                        },
                        err_fn,
                        None,
                    ),
                    other => return Err(format!("unsupported microphone sample format {other:?}")),
                }
                .map_err(|e| format!("could not open microphone: {e}"))?;
            stream
                .play()
                .map_err(|e| format!("could not start microphone: {e}"))?;
            Ok(Self {
                samples,
                sample_rate,
                _stream: stream,
                started: std::time::Instant::now(),
            })
        }

        /// Stop recording and return mono samples resampled to 16 kHz.
        pub fn finish(self) -> Result<Vec<f32>, String> {
            let duration = self.started.elapsed();
            if duration < Duration::from_millis(200) {
                return Err("push-to-talk press was too short".into());
            }
            let raw = self
                .samples
                .lock()
                .map_err(|_| "microphone buffer poisoned".to_string())?
                .clone();
            if raw.len() < (self.sample_rate as usize / 5) {
                return Err("no audio captured".into());
            }
            Ok(super::resample_linear(
                &raw,
                self.sample_rate,
                TARGET_SAMPLE_RATE,
            ))
        }
    }

    /// Loaded Cohere Transcribe 2.0 Nano model plus per-dictation options.
    ///
    /// `Transcriber` is loaded once and reused. Callers serialize access (the
    /// app stores it behind a `Mutex`), because one MLX model should not be
    /// driven concurrently.
    pub struct Transcriber {
        model: Model,
        language: String,
        transcript_mode: Option<String>,
    }

    impl Transcriber {
        pub fn new(
            model_dir: &Path,
            language: &str,
            transcript_mode: Option<&str>,
        ) -> Result<Self, String> {
            if !model_dir.is_dir() {
                return Err(format!(
                    "Cohere Transcribe model directory not found at {} (run scripts/fetch-models.sh speech)",
                    model_dir.display()
                ));
            }
            for required in MODEL_FILES {
                if !model_dir.join(required).is_file() {
                    return Err(format!(
                        "Cohere Transcribe model is missing '{required}' in {} (run scripts/fetch-models.sh speech)",
                        model_dir.display()
                    ));
                }
            }
            let model = Model::load(model_dir).map_err(|e| {
                format!(
                    "could not load Cohere Transcribe 2.0 Nano from {}: {e:#}",
                    model_dir.display()
                )
            })?;
            model
                .validate_language(language)
                .map_err(|e| format!("unsupported Cohere Transcribe language: {e:#}"))?;
            if let Some(mode) = transcript_mode {
                model
                    .validate_transcript_mode(mode)
                    .map_err(|e| format!("unsupported transcript mode: {e:#}"))?;
            }
            Ok(Self {
                model,
                language: language.to_string(),
                transcript_mode: transcript_mode.map(str::to_string),
            })
        }

        pub fn supported_languages(&self) -> &[String] {
            &self.model.supported_languages
        }

        /// Transcribe mono 16 kHz samples. Audio longer than the model's chunk
        /// limit is split at quiet points and rejoined by the crate.
        pub fn transcribe(&self, samples_16k: &[f32]) -> Result<String, String> {
            if samples_16k.is_empty() {
                return Err("no audio to transcribe".into());
            }
            let opts = TranscribeOptions {
                language: &self.language,
                punctuation: true,
                transcript_mode: self.transcript_mode.as_deref(),
                max_tokens: 448,
                word_timestamps: false,
            };
            let text = self
                .model
                .transcribe(samples_16k, &opts)
                .map_err(|e| format!("Cohere Transcribe inference: {e:#}"))?;
            Ok(text.trim().to_string())
        }
    }
}

#[cfg(not(feature = "speech"))]
mod imp {
    use super::*;

    pub struct Transcriber;

    impl Transcriber {
        pub fn new(
            _model_dir: &Path,
            _language: &str,
            _transcript_mode: Option<&str>,
        ) -> Result<Self, String> {
            Err("this build has no speech support (rebuild with --with-speech)".into())
        }

        pub fn supported_languages(&self) -> &[String] {
            &[]
        }

        pub fn transcribe(&self, _samples_16k: &[f32]) -> Result<String, String> {
            Err("this build has no speech support (rebuild with --with-speech)".into())
        }
    }

    pub struct Recorder;

    impl Recorder {
        pub fn start() -> Result<Self, String> {
            Err("this build has no speech support (rebuild with --with-speech)".into())
        }

        pub fn finish(self) -> Result<Vec<f32>, String> {
            Err("this build has no speech support".into())
        }
    }
}

pub use imp::{Recorder, Transcriber};

pub type TranscriberSlot = Arc<Mutex<Option<Transcriber>>>;

pub fn speech_available() -> bool {
    cfg!(feature = "speech")
}

/// Transcribe on a background thread using a possibly preloaded model. If the
/// slot is still empty, the model is loaded there first. The slot mutex is held
/// for the transcription so one model is never driven concurrently.
pub fn spawn_transcription_job(
    slot: TranscriberSlot,
    model_dir: PathBuf,
    language: String,
    transcript_mode: Option<String>,
    samples: Vec<f32>,
    tx: Sender<SpeechEvent>,
) {
    let _ = std::thread::Builder::new()
        .name("latch-cohere-transcribe".into())
        .spawn(move || {
            let outcome = (|| -> Result<String, String> {
                let mut guard = slot
                    .lock()
                    .map_err(|_| "speech model lock was poisoned".to_string())?;
                if guard.is_none() {
                    *guard = Some(Transcriber::new(
                        &model_dir,
                        &language,
                        transcript_mode.as_deref(),
                    )?);
                }
                let text = guard
                    .as_ref()
                    .expect("transcriber was just loaded")
                    .transcribe(&samples)?;
                drop(guard);
                Ok(text)
            })();
            let event = match outcome {
                Ok(text) if text.trim().is_empty() => SpeechEvent::Failed {
                    message: "Cohere Transcribe returned no text".into(),
                },
                Ok(text) => SpeechEvent::Transcribed { text },
                Err(message) => SpeechEvent::Failed { message },
            };
            let _ = tx.send(event);
        });
}

/// Load the Cohere Transcribe model on a background thread at launch so the
/// first push-to-talk does not pay the weight-loading cost.
pub fn spawn_transcriber_load(
    model_dir: PathBuf,
    language: String,
    transcript_mode: Option<String>,
    slot: TranscriberSlot,
) {
    let _ = std::thread::Builder::new()
        .name("latch-cohere-load".into())
        .spawn(
            move || match Transcriber::new(&model_dir, &language, transcript_mode.as_deref()) {
                Ok(loaded) => {
                    if let Ok(mut guard) = slot.lock() {
                        if guard.is_none() {
                            *guard = Some(loaded);
                        }
                    }
                }
                Err(err) => eprintln!("latch: could not preload Cohere Transcribe model: {err}"),
            },
        );
}

/// Simple linear-interpolation resampler, adequate for speech at 16 kHz.
pub fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = input.get(idx).copied().unwrap_or(0.0);
        let b = input.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

fn to_16k(input: &[f32], from_rate: u32) -> Vec<f32> {
    resample_linear(input, from_rate, TARGET_SAMPLE_RATE)
}

// ---------------------------------------------------------------------------
// WAV decoding + speech benchmark
// ---------------------------------------------------------------------------

/// Minimal RIFF/WAVE reader supporting 16-bit PCM mono/stereo and 32-bit float
/// mono/stereo, at any sample rate; output is mono 16 kHz.
pub fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>, String> {
    let data = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(format!("{} is not a RIFF/WAVE file", path.display()));
    }
    let mut pos = 12usize;
    let mut format_tag = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits = 0u16;
    let mut pcm: Option<&[u8]> = None;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size).min(data.len());
        match id {
            b"fmt " if body_end - body_start >= 16 => {
                let b = &data[body_start..body_end];
                format_tag = u16::from_le_bytes([b[0], b[1]]);
                channels = u16::from_le_bytes([b[2], b[3]]);
                sample_rate = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                bits = u16::from_le_bytes([b[14], b[15]]);
            }
            b"data" => pcm = Some(&data[body_start..body_end]),
            _ => {}
        }
        pos = body_start + size + (size & 1);
    }
    let pcm = pcm.ok_or_else(|| "WAV has no data chunk".to_string())?;
    if channels == 0 || sample_rate == 0 {
        return Err("WAV has no valid fmt chunk".into());
    }
    let mut mono: Vec<f32> = Vec::new();
    match (format_tag, bits) {
        (1, 16) => {
            for frame in pcm.chunks_exact(2 * channels as usize) {
                let mut sum = 0.0f32;
                for c in 0..channels as usize {
                    let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]) as f32 / 32768.0;
                    sum += s;
                }
                mono.push(sum / channels as f32);
            }
        }
        (3, 32) => {
            for frame in pcm.chunks_exact(4 * channels as usize) {
                let mut sum = 0.0f32;
                for c in 0..channels as usize {
                    let s = f32::from_le_bytes([
                        frame[c * 4],
                        frame[c * 4 + 1],
                        frame[c * 4 + 2],
                        frame[c * 4 + 3],
                    ]);
                    sum += s;
                }
                mono.push(sum / channels as f32);
            }
        }
        _ => {
            return Err(format!(
                "unsupported WAV encoding (format tag {format_tag}, {bits}-bit); expected 16-bit PCM or 32-bit float"
            ))
        }
    }
    Ok(to_16k(&mono, sample_rate))
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SpeechBenchItem {
    pub id: String,
    pub reference: String,
    pub wav: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SpeechBenchManifest {
    pub items: Vec<SpeechBenchItem>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SpeechBenchItemResult {
    pub id: String,
    pub reference: String,
    pub hypothesis: String,
    pub wer: f64,
    pub latency_ms: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SpeechBenchReport {
    pub engine: &'static str,
    pub backend: &'static str,
    pub language: String,
    pub transcript_mode: Option<String>,
    pub model_dir: String,
    pub model_bytes: u64,
    pub items: usize,
    pub mean_wer: f64,
    pub exact_matches: usize,
    pub latency_ms: latch_core::metrics::TimingSummary,
    pub peak_rss_bytes: u64,
    pub results: Vec<SpeechBenchItemResult>,
}

fn directory_bytes(path: &Path) -> u64 {
    fn walk(path: &Path, total: &mut u64) {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    walk(&entry.path(), total);
                }
            }
        } else if meta.is_file() {
            *total += meta.len();
        }
    }
    let mut total = 0;
    walk(path, &mut total);
    total
}

/// Run the reproducible Cohere Transcribe 2.0 Nano command benchmark. The
/// model is loaded once; each WAV is transcribed with the same `Transcriber`
/// and options used for push-to-talk.
#[cfg(feature = "speech")]
pub fn run_speech_benchmark(
    manifest_path: &Path,
    model_dir: &Path,
    language: &str,
    transcript_mode: Option<&str>,
) -> Result<SpeechBenchReport, String> {
    let manifest_text = std::fs::read_to_string(manifest_path)
        .map_err(|e| format!("read {}: {e}", manifest_path.display()))?;
    let manifest: SpeechBenchManifest = serde_json::from_str(&manifest_text)
        .map_err(|e| format!("parse {}: {e}", manifest_path.display()))?;
    let base = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let transcriber = Transcriber::new(model_dir, language, transcript_mode)?;
    let mut results = Vec::new();
    let mut latencies = Vec::new();
    for item in &manifest.items {
        let wav_path = if Path::new(&item.wav).is_absolute() {
            PathBuf::from(&item.wav)
        } else {
            base.join(&item.wav)
        };
        let samples = read_wav_16k_mono(&wav_path)?;
        let t0 = std::time::Instant::now();
        let hypothesis = transcriber.transcribe(&samples)?;
        let latency_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let wer = word_error_rate(&item.reference, &hypothesis);
        latencies.push(latency_ms);
        results.push(SpeechBenchItemResult {
            id: item.id.clone(),
            reference: item.reference.clone(),
            hypothesis,
            wer,
            latency_ms,
        });
    }
    let mean_wer = if results.is_empty() {
        0.0
    } else {
        results.iter().map(|r| r.wer).sum::<f64>() / results.len() as f64
    };
    let exact_matches = results.iter().filter(|r| r.wer == 0.0).count();
    let latency_ms = latch_core::metrics::summarize_ms(&latencies)
        .ok_or_else(|| "speech manifest has no items".to_string())?;
    Ok(SpeechBenchReport {
        engine: "cohere-transcribe-rs 2.0.1 / Cohere Transcribe 2.0 Nano",
        backend: "MLX (Apple GPU / Metal)",
        language: language.to_string(),
        transcript_mode: transcript_mode.map(str::to_string),
        model_dir: model_dir.display().to_string(),
        model_bytes: directory_bytes(model_dir),
        items: results.len(),
        mean_wer,
        exact_matches,
        latency_ms,
        peak_rss_bytes: peak_rss_bytes(),
        results,
    })
}

#[cfg(not(feature = "speech"))]
pub fn run_speech_benchmark(
    _manifest_path: &Path,
    _model_dir: &Path,
    _language: &str,
    _transcript_mode: Option<&str>,
) -> Result<SpeechBenchReport, String> {
    Err("this build has no speech support (rebuild with --with-speech)".into())
}

/// Process peak resident set size. On macOS `ru_maxrss` is in bytes.
pub fn peak_rss_bytes() -> u64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc != 0 {
        return 0;
    }
    let raw = usage.ru_maxrss.max(0) as u64;
    if cfg!(target_os = "macos") {
        raw
    } else {
        raw * 1024
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_to_16k() {
        let input: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resample_linear(&input, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        let same = resample_linear(&input, 16_000, 16_000);
        assert_eq!(same.len(), 48_000);
    }

    #[test]
    fn wav_reader_handles_16bit_mono_and_resamples() {
        let dir = std::env::temp_dir().join(format!("latch-wav-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let mut wav = Vec::new();
        // 8 kHz mono, 0.2 s
        let samples: Vec<i16> = (0..1600)
            .map(|i| ((i as f32 * 0.1).sin() * 8000.0) as i16)
            .collect();
        let data_len = samples.len() * 2;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8_000u32.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_len as u32).to_le_bytes());
        for s in &samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let decoded = read_wav_16k_mono(&path).unwrap();
        assert_eq!(decoded.len(), 3200);
        assert!((decoded[0] - samples[0] as f32 / 32768.0).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(dir);
    }
}
