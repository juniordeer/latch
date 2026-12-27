//! Native AppKit command / confirmation panel. The same panel is the command
//! editor, the preview HUD and the place where errors are shown.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{sel, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFont, NSPanel, NSScreen, NSStatusWindowLevel, NSTextField,
    NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};

use crate::util_ns;

pub const PANEL_WIDTH: f64 = 620.0;
pub const PANEL_HEIGHT: f64 = 140.0;

pub struct CommandPanel {
    pub window: Retained<NSPanel>,
    pub field: Retained<NSTextField>,
    pub status: Retained<NSTextField>,
}

impl CommandPanel {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
        );
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::FullSizeContentView
            | NSWindowStyleMask::NonactivatingPanel;
        let window = unsafe {
            NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(mtm),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&util_ns::ns("Latch"));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setLevel(NSStatusWindowLevel + 2);
        window.setHidesOnDeactivate(false);
        window.setMovableByWindowBackground(true);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let content = unsafe {
            NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
                ),
            )
        };

        let field = NSTextField::textFieldWithString(&util_ns::ns(""), mtm);
        field.setFrame(NSRect::new(
            NSPoint::new(18.0, 92.0),
            NSSize::new(584.0, 30.0),
        ));
        field.setPlaceholderString(Some(&util_ns::ns("Type a command…")));
        field.setFont(Some(&NSFont::systemFontOfSize(15.0)));
        field.setUsesSingleLineMode(true);
        unsafe {
            field.setTarget(Some(target));
            field.setAction(Some(sel!(commandSubmitted:)));
        }
        content.addSubview(&field);

        let status = NSTextField::wrappingLabelWithString(&util_ns::ns(""), mtm);
        status.setFrame(NSRect::new(
            NSPoint::new(18.0, 14.0),
            NSSize::new(584.0, 70.0),
        ));
        status.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        status.setTextColor(Some(&NSColor::secondaryLabelColor()));
        status.setSelectable(false);
        status.setMaximumNumberOfLines(3);
        content.addSubview(&status);

        window.setContentView(Some(&content));

        // Top-left of the main screen's visible frame, clear of the menu bar.
        if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            let x = vf.origin.x + 24.0;
            let y = vf.origin.y + vf.size.height - PANEL_HEIGHT - 18.0;
            window.setFrameOrigin(NSPoint::new(x, y));
        }

        Self {
            window,
            field,
            status,
        }
    }

    pub fn field_text(&self) -> String {
        self.field.stringValue().to_string()
    }

    /// Enter command-editing mode: editable field, key window, cursor ready.
    pub fn show_editor(&self, text: &str, placeholder: &str, status: &str) {
        self.field.setEditable(true);
        self.field.setSelectable(true);
        self.field
            .setPlaceholderString(Some(&util_ns::ns(placeholder)));
        self.field.setStringValue(&util_ns::ns(text));
        self.status.setStringValue(&util_ns::ns(status));
        self.window.makeKeyAndOrderFront(None);
        self.window.makeFirstResponder(Some(&self.field));
        unsafe { self.field.selectText(None) };
    }

    /// Update the text/status of an already-visible editor without changing
    /// key-window state.
    pub fn update_editor(&self, text: &str, status: &str) {
        self.field.setStringValue(&util_ns::ns(text));
        self.status.setStringValue(&util_ns::ns(status));
    }

    /// Non-activating HUD used for previews, listening, and errors. It is
    /// shown with `orderFrontRegardless` so the target app stays frontmost/key.
    pub fn show_hud(&self, headline: &str, status: &str) {
        self.field.setEditable(false);
        self.field.setSelectable(false);
        self.field.setStringValue(&util_ns::ns(headline));
        self.status.setStringValue(&util_ns::ns(status));
        self.window.orderFrontRegardless();
    }

    pub fn hide(&self) {
        self.window.orderOut(None);
    }
}
