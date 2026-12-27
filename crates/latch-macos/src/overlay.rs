//! Click-through, borderless highlight overlay built with AppKit + CALayer.
//! It never becomes key or main and ignores all mouse events.

use crate::util::{
    appkit_full_screen_for_top_left_point, main_screen_height, top_left_rect_to_appkit,
};
use latch_core::Rect;
use objc2::rc::Retained;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSStatusWindowLevel, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};

pub struct HighlightOverlay {
    window: Option<Retained<NSWindow>>,
}

impl HighlightOverlay {
    pub fn new() -> Self {
        Self { window: None }
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_some()
    }

    /// Show the highlight around `target` (top-left global points). A new
    /// overlay window is created on the screen containing the target. Any
    /// previous overlay is removed first.
    pub fn show(&mut self, target: Rect, mtm: MainThreadMarker) {
        self.hide();
        let main_h = main_screen_height(mtm);
        if main_h <= 0.0 {
            return;
        }
        let center = target.center();
        let screen_frame = appkit_full_screen_for_top_left_point(center, main_h, mtm);
        let target_global = top_left_rect_to_appkit(target, main_h);

        // Convert the target to overlay-local (screen) coordinates, pad and
        // clamp so the highlight stays fully on screen.
        let pad = 4.0;
        let padded = NSRect::new(
            NSPoint::new(
                target_global.origin.x - screen_frame.origin.x - pad,
                target_global.origin.y - screen_frame.origin.y - pad,
            ),
            NSSize::new(
                target_global.size.width + 2.0 * pad,
                target_global.size.height + 2.0 * pad,
            ),
        );
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), screen_frame.size);
        let local = clamp_nsrect(padded, bounds);

        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                screen_frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        window.setIgnoresMouseEvents(true);
        window.setHidesOnDeactivate(false);
        window.setCanHide(false);
        window.setLevel(NSStatusWindowLevel + 1);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setMovableByWindowBackground(false);

        let size = screen_frame.size;
        let content = unsafe {
            NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(size.width, size.height)),
            )
        };
        content.setWantsLayer(true);
        if let Some(layer) = content.layer() {
            layer.setBackgroundColor(Some(&NSColor::clearColor().CGColor()));
        }

        let highlight = unsafe { NSView::initWithFrame(NSView::alloc(mtm), local) };
        highlight.setWantsLayer(true);
        if let Some(layer) = highlight.layer() {
            let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.48, 1.0, 0.20);
            let stroke = NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.48, 1.0, 0.95);
            layer.setBackgroundColor(Some(&fill.CGColor()));
            layer.setBorderColor(Some(&stroke.CGColor()));
            layer.setBorderWidth(3.0);
            layer.setCornerRadius(8.0);
        }
        content.addSubview(&highlight);
        window.setContentView(Some(&content));
        window.orderFrontRegardless();

        self.window = Some(window);
    }

    pub fn hide(&mut self) {
        if let Some(window) = self.window.take() {
            window.orderOut(None);
        }
    }
}

impl Default for HighlightOverlay {
    fn default() -> Self {
        Self::new()
    }
}

fn clamp_nsrect(rect: NSRect, bounds: NSRect) -> NSRect {
    let x1 = rect
        .origin
        .x
        .clamp(bounds.origin.x, bounds.origin.x + bounds.size.width);
    let y1 = rect
        .origin
        .y
        .clamp(bounds.origin.y, bounds.origin.y + bounds.size.height);
    let x2 = (rect.origin.x + rect.size.width)
        .clamp(bounds.origin.x, bounds.origin.x + bounds.size.width);
    let y2 = (rect.origin.y + rect.size.height)
        .clamp(bounds.origin.y, bounds.origin.y + bounds.size.height);
    NSRect::new(
        NSPoint::new(x1, y1),
        NSSize::new((x2 - x1).max(2.0), (y2 - y1).max(2.0)),
    )
}
