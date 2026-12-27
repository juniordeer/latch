//! Small conversions between CoreGraphics top-left coordinates and AppKit
//! bottom-left coordinates, plus native-string helpers.

use latch_core::{Point, Rect};
use objc2::rc::Retained;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_core_foundation::CGRect;
use objc2_foundation::{MainThreadMarker, NSRect, NSString, NSURL};

pub fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

pub fn cg_rect_to_rect(r: CGRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

pub fn ns_rect_to_rect(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

/// Height of the primary screen in points. CoreGraphics/AX coordinates are
/// top-left relative to this screen; AppKit is bottom-left relative to it.
pub fn main_screen_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::mainScreen(mtm)
        .map(|s| s.frame().size.height)
        .unwrap_or(0.0)
}

/// Convert a top-left-origin global rect to AppKit global coordinates.
pub fn top_left_rect_to_appkit(rect: Rect, main_height: f64) -> NSRect {
    NSRect::new(
        objc2_foundation::NSPoint::new(rect.x, main_height - (rect.y + rect.height)),
        objc2_foundation::NSSize::new(rect.width, rect.height),
    )
}

/// Convert an AppKit global rect to top-left-origin screen coordinates.
pub fn appkit_rect_to_top_left(rect: NSRect, main_height: f64) -> Rect {
    Rect::new(
        rect.origin.x,
        main_height - (rect.origin.y + rect.size.height),
        rect.size.width,
        rect.size.height,
    )
}

/// The visible frame (menu bar + Dock excluded) of the screen containing a
/// top-left-origin point, in AppKit global coordinates. Falls back to the main
/// screen.
pub fn appkit_screen_for_top_left_point(
    point: Point,
    main_height: f64,
    mtm: MainThreadMarker,
) -> (NSRect, f64) {
    // Convert point to AppKit just for screen selection.
    let appkit_y = main_height - point.y;
    for screen in NSScreen::screens(mtm).iter() {
        let f = screen.frame();
        if point.x >= f.origin.x
            && point.x <= f.origin.x + f.size.width
            && appkit_y >= f.origin.y
            && appkit_y <= f.origin.y + f.size.height
        {
            return (screen.visibleFrame(), f.origin.y + f.size.height);
        }
    }
    let main = NSScreen::mainScreen(mtm);
    match main {
        Some(s) => (s.visibleFrame(), s.frame().origin.y + s.frame().size.height),
        None => (
            NSRect::new(
                objc2_foundation::NSPoint::new(0.0, 0.0),
                objc2_foundation::NSSize::new(1440.0, 900.0),
            ),
            900.0,
        ),
    }
}

/// Full AppKit frame of the screen containing a top-left-origin point.
pub fn appkit_full_screen_for_top_left_point(
    point: Point,
    main_height: f64,
    mtm: MainThreadMarker,
) -> NSRect {
    let appkit_y = main_height - point.y;
    for screen in NSScreen::screens(mtm).iter() {
        let f = screen.frame();
        if point.x >= f.origin.x
            && point.x <= f.origin.x + f.size.width
            && appkit_y >= f.origin.y
            && appkit_y <= f.origin.y + f.size.height
        {
            return f;
        }
    }
    NSScreen::mainScreen(mtm)
        .map(|s| s.frame())
        .unwrap_or(NSRect::new(
            objc2_foundation::NSPoint::new(0.0, 0.0),
            objc2_foundation::NSSize::new(1440.0, 900.0),
        ))
}

pub fn open_system_settings(pane: &str) -> bool {
    let url_str = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
    let Some(url) = NSURL::URLWithString(&ns(&url_str)) else {
        return false;
    };
    unsafe { NSWorkspace::sharedWorkspace().openURL(&url) }
}

pub fn open_url(url_str: &str) -> bool {
    let Some(url) = NSURL::URLWithString(&ns(url_str)) else {
        return false;
    };
    unsafe { NSWorkspace::sharedWorkspace().openURL(&url) }
}
