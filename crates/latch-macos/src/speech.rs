//! Push-to-talk speech capture and local Whisper Tiny transcription.
//!
//! Enabled with the `whisper` Cargo feature. Without it these functions return
//! a clear error and typed commands continue to work with no model at all.
//! Audio stays in memory; nothing is written to disk or sent anywhere.

#[cfg(feature = "whisper")]
use latch_core::metrics::word_error_rate;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Clone)]
pub enum SpeechEvent {
    Transcribed { text: String },
    Failed { message: String },
}

#[cfg(feature = "whisper")]
mod imp {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::time::Duration;
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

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

    pub struct Transcriber {
        ctx: WhisperContext,
        language: String,
        threads: i32,
    }

    impl Transcriber {
        pub fn new(model_path: &Path, language: &str, threads: u32) -> Result<Self, String> {
            if !model_path.is_file() {
                return Err(format!(
                    "Whisper model not found at {} (see docs/MODEL_EVALUATION.md)",
                    model_path.display()
                ));
            }
            let ctx =
                WhisperContext::new_with_params(model_path, WhisperContextParameters::default())
                    .map_err(|e| format!("could not load Whisper model: {e}"))?;
            Ok(Self {
                ctx,
                language: language.to_string(),
                threads: threads.clamp(1, 16) as i32,
            })
        }

        pub fn transcribe(&self, samples_16k: &[f32]) -> Result<String, String> {
            if samples_16k.is_empty() {
                return Err("no audio to transcribe".into());
            }
            let mut state = self
                .ctx
                .create_state()
                .map_err(|e| format!("Whisper state: {e}"))?;
            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            params.set_language(Some(self.language.as_str()));
            params.set_n_threads(self.threads);
            params.set_translate(false);
            params.set_no_context(true);
            params.set_single_segment(true);
            params.set_print_special(false);
            params.set_print_progress(false);
            params.set_print_realtime(false);
            params.set_print_timestamps(false);
            params.set_suppress_blank(true);
            state
                .full(params, samples_16k)
                .map_err(|e| format!("Whisper inference: {e}"))?;
            let mut text = String::new();
            for i in 0..state.full_n_segments() {
                if let Some(seg) = state.get_segment(i) {
                    if let Ok(part) = seg.to_str() {
                        text.push_str(part);
                    }
                }
            }
            Ok(text.trim().to_string())
        }
    }

    pub fn spawn_transcription(
        model_path: PathBuf,
        language: String,
        threads: u32,
        samples: Vec<f32>,
        tx: Sender<SpeechEvent>,
    ) {
        std::thread::Builder::new()
            .name("latch-whisper".into())
            .spawn(move || {
                let outcome = Transcriber::new(&model_path, &language, threads)
                    .and_then(|t| t.transcribe(&samples));
                let event = match outcome {
                    Ok(text) if text.trim().is_empty() => SpeechEvent::Failed {
                        message: "Whisper returned no text".into(),
                    },
                    Ok(text) => SpeechEvent::Transcribed { text },
                    Err(message) => SpeechEvent::Failed { message },
                };
                let _ = tx.send(event);
            })
            .ok();
    }
}

#[cfg(not(feature = "whisper"))]
mod imp {
    use super::*;

    pub struct Transcriber;

    impl Transcriber {
        pub fn new(_model_path: &Path, _language: &str, _threads: u32) -> Result<Self, String> {
            Err("this build has no speech support (rebuild with --features whisper)".into())
        }
        pub fn transcribe(&self, _samples_16k: &[f32]) -> Result<String, String> {
            Err("this build has no speech support (rebuild with --features whisper)".into())
        }
    }

    pub struct Recorder;
    impl Recorder {
        pub fn start() -> Result<Self, String> {
            Err("this build has no speech support (rebuild with --features whisper)".into())
        }
        pub fn finish(self) -> Result<Vec<f32>, String> {
            Err("this build has no speech support".into())
        }
    }

    pub fn spawn_transcription(
        _model_path: PathBuf,
        _language: String,
        _threads: u32,
        _samples: Vec<f32>,
        tx: Sender<SpeechEvent>,
    ) {
        let _ = tx.send(SpeechEvent::Failed {
            message: "this build has no speech support (rebuild with --features whisper)".into(),
        });
    }
}

pub use imp::{spawn_transcription, Recorder, Transcriber};

/// Transcribe on a background thread using an already-loaded Whisper context.
pub fn spawn_transcription_shared(
    transcriber: Arc<Transcriber>,
    samples: Vec<f32>,
    tx: Sender<SpeechEvent>,
) {
    let _ = std::thread::Builder::new()
        .name("latch-whisper".into())
        .spawn(move || {
            let event = match transcriber.transcribe(&samples) {
                Ok(text) if !text.trim().is_empty() => SpeechEvent::Transcribed { text },
                Ok(_) => SpeechEvent::Failed {
                    message: "Whisper returned no text".into(),
                },
                Err(message) => SpeechEvent::Failed { message },
            };
            let _ = tx.send(event);
        });
}

/// Load a Whisper context on a background thread (called at launch so the
/// first push-to-talk does not pay model-load latency).
pub fn spawn_transcriber_load(
    model_path: PathBuf,
    language: String,
    threads: u32,
    slot: Arc<Mutex<Option<Arc<Transcriber>>>>,
) {
    let _ = std::thread::Builder::new()
        .name("latch-whisper-load".into())
        .spawn(
            move || match Transcriber::new(&model_path, &language, threads) {
                Ok(t) => {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(Arc::new(t));
                    }
                }
                Err(err) => eprintln!("latch: could not preload Whisper model: {err}"),
            },
        );
}

pub fn speech_available() -> bool {
    cfg!(feature = "whisper")
}

pub fn spawn_transcription_job(
    model_path: PathBuf,
    language: String,
    threads: u32,
    samples: Vec<f32>,
    tx: Sender<SpeechEvent>,
) {
    spawn_transcription(model_path, language, threads, samples, tx);
}

// ---------------------------------------------------------------------------
// WAV decoding + speech benchmark (feature = "whisper")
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
    pub model_path: String,
    pub model_bytes: u64,
    pub items: usize,
    pub mean_wer: f64,
    pub exact_matches: usize,
    pub latency_ms: latch_core::metrics::TimingSummary,
    pub peak_rss_bytes: u64,
    pub results: Vec<SpeechBenchItemResult>,
}

/// Run the reproducible Whisper Tiny command benchmark. The model is loaded
/// once; each WAV is transcribed with the same `Transcriber` used for PTT.
#[cfg(feature = "whisper")]
pub fn run_speech_benchmark(
    manifest_path: &Path,
    model_path: &Path,
    language: &str,
    threads: u32,
) -> Result<SpeechBenchReport, String> {
    let manifest_text = std::fs::read_to_string(manifest_path)
        .map_err(|e| format!("read {}: {e}", manifest_path.display()))?;
    let manifest: SpeechBenchManifest = serde_json::from_str(&manifest_text)
        .map_err(|e| format!("parse {}: {e}", manifest_path.display()))?;
    let base = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let transcriber = imp::Transcriber::new(model_path, language, threads)?;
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
        engine: "whisper-rs / whisper.cpp (Whisper Tiny)",
        model_path: model_path.display().to_string(),
        model_bytes: std::fs::metadata(model_path).map(|m| m.len()).unwrap_or(0),
        items: results.len(),
        mean_wer,
        exact_matches,
        latency_ms,
        peak_rss_bytes: peak_rss_bytes(),
        results,
    })
}

#[cfg(not(feature = "whisper"))]
pub fn run_speech_benchmark(
    _manifest_path: &Path,
    _model_path: &Path,
    _language: &str,
    _threads: u32,
) -> Result<SpeechBenchReport, String> {
    Err("this build has no speech support (rebuild with --features whisper)".into())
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
    fn wav_reader_handles_16bit_mono() {
        let dir = std::env::temp_dir().join(format!("latch-wav-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let mut wav = Vec::new();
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
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&32_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_len as u32).to_le_bytes());
        for s in &samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let decoded = read_wav_16k_mono(&path).unwrap();
        assert_eq!(decoded.len(), samples.len());
        assert!((decoded[0] - samples[0] as f32 / 32768.0).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(dir);
    }
}
