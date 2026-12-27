//! Frontmost application and on-screen window identity via NSWorkspace and
//! CGWindowList. No screenshots are taken here.

use latch_core::{Rect, WindowRef};
use objc2::rc::Retained;
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_core_foundation::CGRect;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowName, kCGWindowNumber,
    kCGWindowOwnerPID, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};

#[derive(Debug, Clone)]
pub struct FrontApp {
    pub pid: i32,
    pub bundle_id: String,
    pub name: String,
    pub application: Retained<NSRunningApplication>,
}

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub window_id: u64,
    pub owner_pid: i32,
    pub layer: i32,
    pub bounds: Rect,
    pub title: String,
    pub on_screen: bool,
}

impl WindowInfo {
    pub fn as_window_ref(&self) -> WindowRef {
        WindowRef {
            window_id: self.window_id,
            frame: self.bounds,
            title: self.title.clone(),
        }
    }
}

pub fn frontmost_application() -> Option<FrontApp> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let pid = app.processIdentifier();
    let bundle_id = app
        .bundleIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let name = app
        .localizedName()
        .map(|s| s.to_string())
        .unwrap_or_else(|| bundle_id.clone());
    Some(FrontApp {
        pid,
        bundle_id,
        name,
        application: app,
    })
}

pub fn activate_pid(pid: i32) -> bool {
    let Some(app) = (unsafe { NSRunningApplication::runningApplicationWithProcessIdentifier(pid) })
    else {
        return false;
    };
    app.activateWithOptions(
        objc2_app_kit::NSApplicationActivationOptions::ActivateAllWindows
            | objc2_app_kit::NSApplicationActivationOptions::ActivateIgnoringOtherApps,
    )
}

pub fn activate_application(app: &NSRunningApplication) -> bool {
    app.activateWithOptions(
        objc2_app_kit::NSApplicationActivationOptions::ActivateAllWindows
            | objc2_app_kit::NSApplicationActivationOptions::ActivateIgnoringOtherApps,
    )
}

fn num_i64(value: &CFType) -> Option<i64> {
    value.downcast_ref::<CFNumber>().and_then(|n| n.as_i64())
}

fn str_value(value: &CFType) -> Option<String> {
    value.downcast_ref::<CFString>().map(|s| s.to_string())
}

fn bool_value(value: &CFType) -> bool {
    value
        .downcast_ref::<objc2_core_foundation::CFBoolean>()
        .map(|b| b.as_bool())
        .unwrap_or(false)
}

/// All on-screen windows in front-to-back order. Titles may be absent without
/// Screen Recording permission, which does not affect AX-only operation.
pub fn on_screen_windows() -> Vec<WindowInfo> {
    unsafe {
        let mut out = Vec::new();
        let Some(array) = CGWindowListCopyWindowInfo(
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
            0,
        ) else {
            return out;
        };
        let array: CFRetained<CFArray<CFType>> =
            unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(array) };
        for item in array.iter() {
            let Ok(dict) = item.downcast::<CFDictionary>() else {
                continue;
            };
            // CGWindowListCopyWindowInfo always returns an array of CFDictionary
            // with CFString keys and CFType values.
            let dict: &CFDictionary<CFString, CFType> =
                unsafe { dict.cast_unchecked::<CFString, CFType>() };
            let Some(pid) = dict
                .get(kCGWindowOwnerPID)
                .and_then(|v| num_i64(&v))
                .map(|v| v as i32)
            else {
                continue;
            };
            let Some(window_id) = dict
                .get(kCGWindowNumber)
                .and_then(|v| num_i64(&v))
                .map(|v| v as u64)
            else {
                continue;
            };
            let layer = dict
                .get(kCGWindowLayer)
                .and_then(|v| num_i64(&v))
                .unwrap_or(0) as i32;
            let title = dict
                .get(kCGWindowName)
                .and_then(|v| str_value(&v))
                .unwrap_or_default();
            let on_screen = dict
                .get(kCGWindowIsOnscreen)
                .map(|v| bool_value(&v))
                .unwrap_or(true);
            let bounds = dict
                .get(kCGWindowBounds)
                .and_then(|v| {
                    let bd = v.downcast::<CFDictionary>().ok()?;
                    let mut rect = CGRect::ZERO;
                    let ok = CGRectMakeWithDictionaryRepresentation(Some(&bd), &mut rect);
                    if ok {
                        Some(Rect::new(
                            rect.origin.x,
                            rect.origin.y,
                            rect.size.width,
                            rect.size.height,
                        ))
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            out.push(WindowInfo {
                window_id,
                owner_pid: pid,
                layer,
                bounds,
                title,
                on_screen,
            });
        }
        out
    }
}

fn has_area(w: &WindowInfo) -> bool {
    w.bounds.width > 80.0 && w.bounds.height > 60.0
}

/// The topmost normal (layer 0) on-screen window owned by `pid`.
pub fn front_window_for_pid(pid: i32) -> Option<WindowInfo> {
    on_screen_windows()
        .into_iter()
        .find(|w| w.owner_pid == pid && w.layer == 0 && w.on_screen && has_area(w))
}

/// Pick the window whose frame best matches an Accessibility focused-window
/// frame. This binds AX elements to a concrete CGWindowID for capture and
/// change detection.
pub fn window_for_ax_frame(pid: i32, ax_frame: Rect) -> Option<WindowInfo> {
    let candidates: Vec<WindowInfo> = on_screen_windows()
        .into_iter()
        .filter(|w| w.owner_pid == pid && w.layer == 0 && w.on_screen && has_area(w))
        .collect();
    let mut best: Option<(f64, WindowInfo)> = None;
    for w in candidates {
        let area = w
            .bounds
            .intersection(&ax_frame)
            .map(|r| r.width * r.height)
            .unwrap_or(0.0);
        // Prefer near-exact frame matches, then largest overlap.
        let exact_bonus = if w.bounds.approx_eq(&ax_frame, 3.0) {
            1.0e9
        } else {
            0.0
        };
        let score = exact_bonus + area;
        if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
            best = Some((score, w));
        }
    }
    best.map(|(_, w)| w)
}

pub fn window_ref_for_ax_frame(pid: i32, ax_frame: Rect) -> Option<WindowRef> {
    window_for_ax_frame(pid, ax_frame).map(|w| w.as_window_ref())
}
