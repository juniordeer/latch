//! Platform-independent core for Latch: deterministic command parsing,
//! accessibility resolution rules, confirmation gate, optional vision fallback
//! protocol, loopback HTTP client and benchmark statistics.
//!
//! This crate has no macOS dependencies and is fully testable on any host.

pub mod command;
pub mod config;
pub mod gate;
pub mod geometry;
pub mod local_http;
pub mod metrics;
pub mod preview;
pub mod resolve;
pub mod vision;

pub use command::{
    normalize_spoken_command, parse as parse_command, Action, Command, ScrollDirection,
};
pub use config::{
    AllowedApp, Config, ConfigError, SpeechConfig, VisionConfig, VisionMode, MAX_ALLOWED_APPS,
};
pub use gate::{GateError, Phase, PreviewToken, WorkflowGate};
pub use geometry::{Point, Rect};
pub use preview::{check_window_unchanged, WindowChange, WindowRef};
pub use resolve::{resolve_command, resolve_command_with_hint, ElementInfo, MatchKind, Resolution};
pub use vision::VisionModel;
