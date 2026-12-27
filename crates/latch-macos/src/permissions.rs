//! TCC status helpers and Settings deep links. Latch never asks for
//! Screen Recording or Microphone unless those optional features are used.

use crate::util::open_system_settings;
use objc2_application_services::AXIsProcessTrustedWithOptions;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFString, CFType};
use objc2_core_graphics::{CGPreflightPostEventAccess, CGPreflightScreenCaptureAccess};

pub fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrustedWithOptions(None) }
}

/// Ask macOS to show the Accessibility consent prompt (non-blocking).
pub fn prompt_accessibility() {
    let key = CFString::from_static_str("AXTrustedCheckOptionPrompt");
    let value = CFBoolean::new(true);
    let keys: [&CFString; 1] = [&key];
    let values: [&CFType; 1] = [value.as_ref()];
    let options = CFDictionary::from_slices(&keys, &values);
    let _ = unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
}

/// Posting synthetic mouse/scroll events uses the same Accessibility trust as
/// AX, but a separate preflight exists for event posting.
pub fn post_event_access() -> bool {
    unsafe { CGPreflightPostEventAccess() }
}

pub fn screen_capture_access() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn open_accessibility_settings() -> bool {
    open_system_settings("Privacy_Accessibility")
}

pub fn open_input_monitoring_settings() -> bool {
    open_system_settings("Privacy_ListenEvent")
}

pub fn open_screen_recording_settings() -> bool {
    open_system_settings("Privacy_ScreenCapture")
}

pub fn open_microphone_settings() -> bool {
    open_system_settings("Privacy_Microphone")
}
