//! Native macOS layer for Latch: Accessibility, window identity, overlay,
//! global hotkeys, synthetic input, on-demand single-window capture, and
//! optional push-to-talk speech.
//!
//! This crate only compiles its native modules on macOS; on other hosts it is
//! an empty library so the workspace's portable crates stay testable.

#![cfg_attr(not(target_os = "macos"), allow(unused))]

#[cfg(target_os = "macos")]
pub mod ax;
#[cfg(target_os = "macos")]
pub mod capture;
#[cfg(target_os = "macos")]
pub mod hotkeys;
#[cfg(target_os = "macos")]
pub mod input;
#[cfg(target_os = "macos")]
pub mod overlay;
#[cfg(target_os = "macos")]
pub mod permissions;
#[cfg(target_os = "macos")]
pub mod speech;
#[cfg(target_os = "macos")]
pub mod util;
#[cfg(target_os = "macos")]
pub mod workspace;
