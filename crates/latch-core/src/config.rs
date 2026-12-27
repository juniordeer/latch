//! Persistent configuration. No model paths are required for typed commands.

use crate::vision::VisionModel;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_ALLOWED_APPS: usize = 2;
pub const DEFAULT_VISION_URL: &str = "http://127.0.0.1:8080";
pub const DEFAULT_VISION_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AllowedApp {
    pub bundle_id: String,
    #[serde(default)]
    pub name: String,
}

impl AllowedApp {
    pub fn new(bundle_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            bundle_id: bundle_id.into(),
            name: name.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VisionMode {
    /// Typed commands use Accessibility only. No screenshot is ever taken.
    #[default]
    Off,
    /// Use Accessibility first; if (and only if) no accessible control matches,
    /// capture the selected window on demand and ask the local vision server.
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisionConfig {
    pub mode: VisionMode,
    /// Must be a loopback HTTP origin. Non-local URLs are rejected.
    pub server_url: String,
    pub model: VisionModel,
    pub timeout_ms: u64,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            mode: VisionMode::Off,
            server_url: DEFAULT_VISION_URL.to_string(),
            model: VisionModel::UiTars2bSft,
            timeout_ms: DEFAULT_VISION_TIMEOUT_MS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeechConfig {
    /// Optional path to a local Cohere Transcribe 2.0 Nano model directory
    /// containing config.json, processor_config.json, tokenizer.json and
    /// model.safetensors. Push-to-talk stays unavailable until this is set and
    /// Latch is built with the `speech` feature.
    pub model_dir: Option<String>,
    /// A supported language code (`en`, `de`, ...) or `auto` for detection.
    pub language: String,
    /// `"clean"` drops fillers and repetitions (default for spoken commands);
    /// `"verbatim"` keeps them; `None` uses the model's default (verbatim).
    pub transcript_mode: Option<String>,
}

impl Default for SpeechConfig {
    fn default() -> Self {
        Self {
            model_dir: None,
            language: "en".to_string(),
            transcript_mode: Some("clean".to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    /// At most two explicitly selected apps. An empty list disables actions.
    pub allowlist: Vec<AllowedApp>,
    pub vision: VisionConfig,
    pub speech: SpeechConfig,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("allowlist may contain at most {MAX_ALLOWED_APPS} apps (found {0})")]
    TooManyApps(usize),
    #[error("allowlist entry {0} has an empty bundle id")]
    EmptyBundleId(usize),
    #[error("allowlist contains the same bundle id twice: {0}")]
    DuplicateBundleId(String),
    #[error("vision server URL must be loopback http:// (got {0})")]
    NonLoopbackVisionUrl(String),
    #[error("invalid speech configuration: {0}")]
    InvalidSpeech(String),
    #[error("could not read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid JSON in {path}: {source}")]
    Json {
        path: String,
        #[source]
        source: serde_json::Error,
    },
}

impl Config {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.allowlist.len() > MAX_ALLOWED_APPS {
            return Err(ConfigError::TooManyApps(self.allowlist.len()));
        }
        for (i, app) in self.allowlist.iter().enumerate() {
            if app.bundle_id.trim().is_empty() {
                return Err(ConfigError::EmptyBundleId(i));
            }
            if self.allowlist[..i]
                .iter()
                .any(|other| other.bundle_id == app.bundle_id)
            {
                return Err(ConfigError::DuplicateBundleId(app.bundle_id.clone()));
            }
        }
        if self.speech.language.trim().is_empty() {
            return Err(ConfigError::InvalidSpeech(
                "language must not be empty (use a language code or \"auto\")".into(),
            ));
        }
        if let Some(mode) = &self.speech.transcript_mode {
            if mode != "clean" && mode != "verbatim" {
                return Err(ConfigError::InvalidSpeech(format!(
                    "transcript_mode must be \"clean\" or \"verbatim\" (got {mode:?})"
                )));
            }
        }
        if let Some(dir) = &self.speech.model_dir {
            if dir.trim().is_empty() {
                return Err(ConfigError::InvalidSpeech(
                    "model_dir must not be empty when set".into(),
                ));
            }
        }
        if self.vision.mode == VisionMode::Fallback {
            crate::local_http::validate_base_url(&self.vision.server_url)
                .map_err(|_| ConfigError::NonLoopbackVisionUrl(self.vision.server_url.clone()))?;
            if self.vision.timeout_ms == 0 {
                return Err(ConfigError::NonLoopbackVisionUrl(format!(
                    "{} (timeout must be > 0)",
                    self.vision.server_url
                )));
            }
        }
        Ok(())
    }

    pub fn is_allowed(&self, bundle_id: &str) -> bool {
        self.allowlist.iter().any(|a| a.bundle_id == bundle_id)
    }

    pub fn allowed(&self, bundle_id: &str) -> Option<&AllowedApp> {
        self.allowlist.iter().find(|a| a.bundle_id == bundle_id)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let cfg: Config = serde_json::from_str(&text).map_err(|source| ConfigError::Json {
            path: path.display().to_string(),
            source,
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load_or_default(path: &Path) -> Self {
        match Config::load(path) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("latch: using default config ({}): {err}", path.display());
                Config::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let text = serde_json::to_string_pretty(self).expect("config serializes");
        fs::write(path, text + "\n").map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })
    }
}

/// `~/Library/Application Support/Latch/config.json` on macOS.
pub fn default_config_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Application Support/Latch/config.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_more_than_two_apps() {
        let mut cfg = Config::default();
        cfg.allowlist = vec![
            AllowedApp::new("a.one", "One"),
            AllowedApp::new("b.two", "Two"),
            AllowedApp::new("c.three", "Three"),
        ];
        assert!(matches!(cfg.validate(), Err(ConfigError::TooManyApps(3))));
    }

    #[test]
    fn rejects_duplicates_and_empty_ids() {
        let mut cfg = Config::default();
        cfg.allowlist = vec![
            AllowedApp::new("a.one", "One"),
            AllowedApp::new("a.one", "Dup"),
        ];
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::DuplicateBundleId(id)) if id == "a.one"
        ));
        cfg.allowlist = vec![AllowedApp::new("  ", "Empty")];
        assert!(matches!(cfg.validate(), Err(ConfigError::EmptyBundleId(0))));
    }

    #[test]
    fn vision_fallback_requires_loopback() {
        let mut cfg = Config::default();
        cfg.vision.mode = VisionMode::Fallback;
        cfg.vision.server_url = "https://api.example.com".into();
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::NonLoopbackVisionUrl(_))
        ));
        cfg.vision.server_url = DEFAULT_VISION_URL.into();
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn round_trip_save_load() {
        let dir = std::env::temp_dir().join(format!("latch-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = Config::default();
        cfg.allowlist = vec![
            AllowedApp::new("com.latch.fixture.desk", "DeskFixture"),
            AllowedApp::new("com.latch.fixture.inbox", "InboxFixture"),
        ];
        cfg.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded, cfg);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn default_config_is_typed_only() {
        let cfg = Config::default();
        assert_eq!(cfg.vision.mode, VisionMode::Off);
        assert!(cfg.allowlist.is_empty());
        assert!(cfg.speech.model_dir.is_none());
        assert_eq!(cfg.speech.transcript_mode.as_deref(), Some("clean"));
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn rejects_bad_speech_settings() {
        let mut cfg = Config::default();
        cfg.speech.transcript_mode = Some("loud".into());
        assert!(matches!(cfg.validate(), Err(ConfigError::InvalidSpeech(_))));
        cfg.speech.transcript_mode = None;
        cfg.speech.language = "  ".into();
        assert!(matches!(cfg.validate(), Err(ConfigError::InvalidSpeech(_))));
        cfg.speech.language = "en".into();
        cfg.speech.model_dir = Some("  ".into());
        assert!(matches!(cfg.validate(), Err(ConfigError::InvalidSpeech(_))));
    }
}
