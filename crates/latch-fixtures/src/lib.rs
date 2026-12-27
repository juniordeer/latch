//! Two small native AppKit fixture apps used by the reproducible 20-task
//! benchmark. They are ordinary GUI apps from macOS's point of view and talk
//! to the benchmark runner over a loopback-only HTTP control endpoint.
//!
//! Each fixture contains:
//! - Accessibility-visible native buttons, labelled text fields and a scroll view;
//! - a custom-drawn canvas whose controls are intentionally absent from the
//!   Accessibility tree (no AX children; the canvas is ignored by AX).
//!
//! The benchmark runner is the only client of the control endpoint.

#![cfg(target_os = "macos")]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType,
    NSBezierPath, NSBorderType, NSButton, NSColor, NSEvent, NSFont, NSMenu, NSMenuItem, NSScreen,
    NSScrollView, NSStringDrawing, NSTextField, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    NSTimer,
};
use serde::{Deserialize, Serialize};

pub const DESK_PORT: u16 = 47651;
pub const INBOX_PORT: u16 = 47652;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureKind {
    Desk,
    Inbox,
}

impl FixtureKind {
    pub fn key(self) -> &'static str {
        match self {
            FixtureKind::Desk => "desk",
            FixtureKind::Inbox => "inbox",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            FixtureKind::Desk => "DeskFixture",
            FixtureKind::Inbox => "InboxFixture",
        }
    }

    pub fn bundle_id(self) -> &'static str {
        match self {
            FixtureKind::Desk => "com.latch.fixture.desk",
            FixtureKind::Inbox => "com.latch.fixture.inbox",
        }
    }

    pub fn port(self) -> u16 {
        match self {
            FixtureKind::Desk => DESK_PORT,
            FixtureKind::Inbox => INBOX_PORT,
        }
    }

    pub fn buttons(self) -> &'static [(&'static str, &'static str)] {
        match self {
            FixtureKind::Desk => &[
                ("New Note", "new_note"),
                ("Duplicate", "duplicate_note"),
                ("Save Draft", "save_draft"),
            ],
            FixtureKind::Inbox => &[
                ("Compose", "compose"),
                ("Refresh", "refresh"),
                ("Mark Read", "mark_read"),
                ("Delete", "delete_message"),
            ],
        }
    }

    /// (AX label, control id, initial value)
    pub fn fields(self) -> &'static [(&'static str, &'static str, &'static str)] {
        match self {
            FixtureKind::Desk => &[
                ("Title", "title_field", "Untitled"),
                ("Notes", "notes_field", ""),
            ],
            FixtureKind::Inbox => &[("Search", "search_field", ""), ("Reply", "reply_field", "")],
        }
    }

    pub fn tiles(self) -> &'static [(&'static str, &'static str)] {
        match self {
            FixtureKind::Desk => &[
                ("Export PDF", "export_pdf"),
                ("Share Link", "share_link"),
                ("Archive", "archive"),
                ("Print Preview", "print_preview"),
            ],
            FixtureKind::Inbox => &[
                ("Snooze", "snooze"),
                ("Flag", "flag"),
                ("Mute Thread", "mute_thread"),
                ("Report Spam", "report_spam"),
            ],
        }
    }

    pub fn scroll_label(self) -> &'static str {
        match self {
            FixtureKind::Desk => "Activity log",
            FixtureKind::Inbox => "Messages",
        }
    }

    fn scroll_text(self) -> String {
        let mut out = String::new();
        let (head, tail) = match self {
            FixtureKind::Desk => ("Activity", "autosaved draft section"),
            FixtureKind::Inbox => ("Message", "thread update from the team"),
        };
        for i in 1..=70 {
            out.push_str(&format!(
                "{head} {i:02}  ·  {tail} {i:02}  ·  fixture entry for scroll tests\n"
            ));
        }
        out
    }

    fn palette(self) -> [Retained<NSColor>; 2] {
        match self {
            FixtureKind::Desk => [color(0.10, 0.42, 0.50), color(0.20, 0.30, 0.62)],
            FixtureKind::Inbox => [color(0.62, 0.33, 0.12), color(0.45, 0.22, 0.48)],
        }
    }
}

fn color(r: f64, g: f64, b: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn any_obj<T>(obj: &T) -> &AnyObject {
    unsafe { &*(obj as *const T as *const AnyObject) }
}

// ---------------------------------------------------------------------------
// Shared state + reset protocol
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixtureState {
    pub kind: String,
    pub active: bool,
    pub activated: Vec<String>,
    pub last_activated: Option<String>,
    pub fields: BTreeMap<String, String>,
    pub focused: Option<String>,
    pub scroll_y: f64,
    pub scroll_events: u32,
    pub reset_seq: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResetRequest {
    #[serde(default)]
    pub focus: Option<String>,
    #[serde(default)]
    pub scroll_y: Option<f64>,
    #[serde(default)]
    pub fields: Option<BTreeMap<String, String>>,
}

struct Inner {
    state: FixtureState,
    epoch: u64,
    applied_epoch: u64,
    pending_reset: Option<(u64, ResetRequest)>,
}

pub struct Shared {
    inner: Mutex<Inner>,
    kind: FixtureKind,
}

impl Shared {
    fn new(kind: FixtureKind) -> Self {
        let fields = kind
            .fields()
            .iter()
            .map(|(_, id, initial)| (id.to_string(), initial.to_string()))
            .collect();
        Self {
            inner: Mutex::new(Inner {
                state: FixtureState {
                    kind: kind.key().to_string(),
                    active: true,
                    activated: Vec::new(),
                    last_activated: None,
                    fields,
                    focused: None,
                    scroll_y: 0.0,
                    scroll_events: 0,
                    reset_seq: 0,
                },
                epoch: 0,
                applied_epoch: 0,
                pending_reset: None,
            }),
            kind,
        }
    }

    fn request_reset(&self, req: ResetRequest) -> u64 {
        let mut inner = self.inner.lock().expect("fixture state");
        inner.epoch += 1;
        let epoch = inner.epoch;
        inner.pending_reset = Some((epoch, req));
        epoch
    }

    fn wait_applied(&self, epoch: u64) -> bool {
        let start = Instant::now();
        loop {
            {
                let inner = self.inner.lock().expect("fixture state");
                if inner.applied_epoch >= epoch {
                    return true;
                }
            }
            if start.elapsed() > Duration::from_secs(3) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn state_json(&self) -> String {
        let inner = self.inner.lock().expect("fixture state");
        serde_json::to_string(&inner.state).expect("state serializes")
    }

    fn record_action(&self, id: &str) {
        let mut inner = self.inner.lock().expect("fixture state");
        inner.state.last_activated = Some(id.to_string());
        inner.state.activated.push(id.to_string());
        eprintln!("fixture[{}]: action {id}", self.kind.key());
    }
}

// ---------------------------------------------------------------------------
// Loopback HTTP control endpoint
// ---------------------------------------------------------------------------

fn start_control_server(port: u16, shared: Arc<Shared>) {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .unwrap_or_else(|e| panic!("fixture control server could not bind 127.0.0.1:{port}: {e}"));
    std::thread::Builder::new()
        .name("fixture-http".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let shared = shared.clone();
                let _ = std::thread::Builder::new()
                    .name("fixture-http-conn".into())
                    .spawn(move || handle_connection(stream, shared));
            }
        })
        .expect("spawn fixture http thread");
}

fn handle_connection(mut stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let request = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err(err) => {
            let _ = write_http(
                &mut stream,
                400,
                &format!("{{\"error\":\"{}\"}}", escape(&err)),
            );
            return;
        }
    };
    let (method, path, body) = request;
    let (status, response) = match (method.as_str(), path.as_str()) {
        ("GET", "/state") => (200, shared.state_json()),
        ("GET", "/health") => (200, "{\"ok\":true}".to_string()),
        ("POST", "/reset") => {
            let req: ResetRequest = if body.trim().is_empty() {
                ResetRequest::default()
            } else {
                match serde_json::from_str(&body) {
                    Ok(r) => r,
                    Err(err) => {
                        let msg = format!(
                            "{{\"error\":\"bad reset body: {}\"}}",
                            escape(&err.to_string())
                        );
                        let _ = write_http(&mut stream, 400, &msg);
                        return;
                    }
                }
            };
            let epoch = shared.request_reset(req);
            if shared.wait_applied(epoch) {
                (200, shared.state_json())
            } else {
                (
                    503,
                    "{\"error\":\"fixture did not apply reset in time\"}".to_string(),
                )
            }
        }
        _ => (404, "{\"error\":\"not found\"}".to_string()),
    };
    let _ = write_http(&mut stream, status, &response);
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn read_http_request(stream: &mut TcpStream) -> Result<(String, String, String), String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("connection closed before headers".into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() > 128 * 1024 {
            return Err("headers too large".into());
        }
    }
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = headers.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| "missing request line".to_string())?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_end = (body_start + content_length).min(buf.len());
    let body = String::from_utf8_lossy(&buf[body_start..body_end]).to_string();
    Ok((method, path, body))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn write_http(stream: &mut TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "OK",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

// ---------------------------------------------------------------------------
// Custom-drawn canvas: controls are intentionally NOT in the AX tree
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Tile {
    label: &'static str,
    control_id: &'static str,
    /// Flipped (top-left origin) coordinates within the canvas.
    rect: NSRect,
    fill: Retained<NSColor>,
}

struct CanvasIvars {
    tiles: Vec<Tile>,
    shared: Arc<Shared>,
    kind: FixtureKind,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasIvars]
    struct CanvasView;

    unsafe impl NSObjectProtocol for CanvasView {}

    impl CanvasView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.95, 0.97, 1.0);
            bg.setFill();
            NSBezierPath::fillRect(self.bounds());

            let title = ns(match self.ivars().kind {
                FixtureKind::Desk => "Custom canvas — these tiles are not in the accessibility tree",
                FixtureKind::Inbox => "Custom canvas — these tiles are not in the accessibility tree",
            });
            let header_font = NSFont::systemFontOfSize(11.0);
            let header_color = NSColor::secondaryLabelColor();
            let header_attrs = attributes(&header_font, &header_color);
            unsafe {
                title.drawAtPoint_withAttributes(NSPoint::new(4.0, 2.0), Some(&header_attrs));
            }

            for tile in &self.ivars().tiles {
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(tile.rect, 12.0, 12.0);
                tile.fill.setFill();
                path.fill();
                let stroke = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.55);
                stroke.setStroke();
                path.setLineWidth(1.5);
                path.stroke();

                let label = ns(tile.label);
                let font = NSFont::boldSystemFontOfSize(15.0);
                let text_color = NSColor::whiteColor();
                let attrs = attributes(&font, &text_color);
                let size = unsafe { label.sizeWithAttributes(Some(&attrs)) };
                let origin = NSPoint::new(
                    tile.rect.origin.x + (tile.rect.size.width - size.width) / 2.0,
                    tile.rect.origin.y + (tile.rect.size.height - size.height) / 2.0,
                );
                unsafe {
                    label.drawAtPoint_withAttributes(origin, Some(&attrs));
                }
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            for tile in &self.ivars().tiles {
                if point_in_rect(p, tile.rect) {
                    self.ivars().shared.record_action(tile.control_id);
                    return;
                }
            }
        }
    }
);

impl CanvasView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        tiles: Vec<Tile>,
        shared: Arc<Shared>,
        kind: FixtureKind,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(CanvasIvars {
            tiles,
            shared,
            kind,
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

fn point_in_rect(p: NSPoint, r: NSRect) -> bool {
    p.x >= r.origin.x
        && p.x <= r.origin.x + r.size.width
        && p.y >= r.origin.y
        && p.y <= r.origin.y + r.size.height
}

fn attributes(font: &NSFont, color: &NSColor) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: [&NSString; 2] = unsafe {
        [
            objc2_app_kit::NSFontAttributeName,
            objc2_app_kit::NSForegroundColorAttributeName,
        ]
    };
    let values: [&AnyObject; 2] = [any_obj(font), any_obj(color)];
    NSDictionary::from_slices(&keys, &values)
}

// ---------------------------------------------------------------------------
// Fixture window + controller
// ---------------------------------------------------------------------------

struct FixtureUi {
    window: Retained<NSWindow>,
    fields: Vec<(&'static str, Retained<NSTextField>)>,
    scroll_view: Retained<NSScrollView>,
}

pub struct FixtureIvars {
    shared: Arc<Shared>,
    kind: FixtureKind,
    ui: RefCell<Option<FixtureUi>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = FixtureIvars]
    pub struct FixtureController;

    unsafe impl NSObjectProtocol for FixtureController {}

    impl FixtureController {
        #[unsafe(method(buttonClicked:))]
        fn button_clicked(&self, sender: &NSButton) {
            let index = sender.tag() as usize;
            let buttons = self.ivars().kind.buttons();
            if let Some((_, id)) = buttons.get(index) {
                self.ivars().shared.record_action(id);
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            self.apply_pending_reset();
            self.sync_from_controls();
        }
    }
);

impl FixtureController {
    fn new(mtm: MainThreadMarker, kind: FixtureKind, shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(FixtureIvars {
            shared,
            kind,
            ui: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn apply_pending_reset(&self) {
        let pending = {
            let mut inner = self.ivars().shared.inner.lock().expect("fixture state");
            inner.pending_reset.take()
        };
        let Some((epoch, req)) = pending else {
            return;
        };
        let ui = self.ivars().ui.borrow();
        let Some(ui) = ui.as_ref() else {
            return;
        };
        let window = &ui.window;
        window.makeFirstResponder(None);

        let defaults: BTreeMap<&str, &str> = self
            .ivars()
            .kind
            .fields()
            .iter()
            .map(|(_, id, value)| (*id, *value))
            .collect();
        for (id, field) in &ui.fields {
            let value = req
                .fields
                .as_ref()
                .and_then(|m| m.get(*id))
                .cloned()
                .or_else(|| defaults.get(id).map(|s| s.to_string()))
                .unwrap_or_default();
            field.setStringValue(&ns(&value));
        }

        let y = req.scroll_y.unwrap_or(0.0).clamp(0.0, 1600.0);
        let clip = ui.scroll_view.contentView();
        clip.scrollToPoint(NSPoint::new(0.0, y));
        ui.scroll_view.reflectScrolledClipView(&clip);

        {
            let mut inner = self.ivars().shared.inner.lock().expect("fixture state");
            inner.state.activated.clear();
            inner.state.last_activated = None;
            inner.state.scroll_y = y;
            inner.state.scroll_events = 0;
            inner.state.reset_seq = epoch;
            inner.state.active = true;
        }

        let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("main thread"));
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        window.makeKeyAndOrderFront(None);

        if let Some(focus_id) = &req.focus {
            if let Some((_, field)) = ui.fields.iter().find(|(id, _)| id == focus_id) {
                window.makeFirstResponder(Some(field));
            }
        }
        self.sync_from_controls();
        let mut inner = self.ivars().shared.inner.lock().expect("fixture state");
        inner.applied_epoch = epoch;
    }

    fn sync_from_controls(&self) {
        let ui = self.ivars().ui.borrow();
        let Some(ui) = ui.as_ref() else {
            return;
        };
        let mut inner = self.ivars().shared.inner.lock().expect("fixture state");
        for (id, field) in &ui.fields {
            inner
                .state
                .fields
                .insert((*id).to_string(), field.stringValue().to_string());
        }
        let mut focused = None;
        for (id, field) in &ui.fields {
            if field.currentEditor().is_some() {
                focused = Some((*id).to_string());
                break;
            }
        }
        inner.state.focused = focused;
        let scroll_y = ui.scroll_view.contentView().bounds().origin.y;
        if (scroll_y - inner.state.scroll_y).abs() > 0.01 {
            inner.state.scroll_events = inner.state.scroll_events.saturating_add(1);
        }
        inner.state.scroll_y = scroll_y;
        inner.state.active = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier() == std::process::id() as i32)
            .unwrap_or(true);
    }
}

fn build_ui(
    kind: FixtureKind,
    shared: Arc<Shared>,
    controller: &FixtureController,
    mtm: MainThreadMarker,
) -> FixtureUi {
    let vf = NSScreen::mainScreen(mtm)
        .map(|s| s.visibleFrame())
        .unwrap_or(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(1440.0, 900.0),
        ));
    let width = 980.0_f64.min(vf.size.width - 80.0).max(760.0);
    let height = 640.0_f64.min(vf.size.height - 170.0).max(560.0);
    let x = vf.origin.x + (vf.size.width - width) / 2.0;
    let y = vf.origin.y + vf.size.height - 160.0 - height;

    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height)),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&ns(kind.title()));
    window.setFrameOrigin(NSPoint::new(x, y));
    let content = window.contentView().expect("content view");
    let target = any_obj(controller);

    // Top row: standard Accessibility-visible push buttons.
    let buttons = kind.buttons();
    for (index, (title, _)) in buttons.iter().enumerate() {
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &ns(title),
                Some(target),
                Some(sel!(buttonClicked:)),
                mtm,
            )
        };
        button.setTag(index as isize);
        button.setFrame(NSRect::new(
            NSPoint::new(24.0 + index as f64 * 132.0, height - 52.0),
            NSSize::new(122.0, 30.0),
        ));
        content.addSubview(&button);
    }

    let header = NSTextField::labelWithString(
        &ns(&format!(
            "{}  ·  native fixture for the Latch benchmark",
            kind.title()
        )),
        mtm,
    );
    header.setFrame(NSRect::new(
        NSPoint::new(width - 414.0, height - 46.0),
        NSSize::new(396.0, 20.0),
    ));
    header.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    header.setTextColor(Some(&NSColor::secondaryLabelColor()));
    content.addSubview(&header);

    // Labelled text fields. Labels are set explicitly for deterministic AX matching.
    let field_defs = kind.fields();
    let mut fields: Vec<(&'static str, Retained<NSTextField>)> = Vec::new();
    for (row, (label, id, initial)) in field_defs.iter().enumerate() {
        let fy = height - 92.0 - row as f64 * 36.0;
        let label_field = NSTextField::labelWithString(&ns(label), mtm);
        label_field.setFrame(NSRect::new(
            NSPoint::new(24.0, fy + 2.0),
            NSSize::new(72.0, 20.0),
        ));
        label_field.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        content.addSubview(&label_field);

        let field = NSTextField::textFieldWithString(&ns(initial), mtm);
        field.setFrame(NSRect::new(
            NSPoint::new(100.0, fy),
            NSSize::new(320.0, 24.0),
        ));
        field.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        field.setAccessibilityLabel(Some(&ns(label)));
        field.setAccessibilityIdentifier(Some(&ns(id)));
        content.addSubview(&field);
        fields.push((id, field));
    }

    let sections_y = height - 146.0;
    let section_left = NSTextField::labelWithString(
        &ns(&format!("{}  (native scroll view)", kind.scroll_label())),
        mtm,
    );
    section_left.setFrame(NSRect::new(
        NSPoint::new(24.0, sections_y),
        NSSize::new(480.0, 18.0),
    ));
    section_left.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    section_left.setTextColor(Some(&NSColor::secondaryLabelColor()));
    content.addSubview(&section_left);

    let right_w = width - 524.0 - 24.0;
    let section_right =
        NSTextField::labelWithString(&ns("Quick actions  (custom canvas — not in AX)"), mtm);
    section_right.setFrame(NSRect::new(
        NSPoint::new(524.0, sections_y),
        NSSize::new(right_w, 18.0),
    ));
    section_right.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    section_right.setTextColor(Some(&NSColor::secondaryLabelColor()));
    content.addSubview(&section_right);

    let block_y = 20.0;
    let block_h = height - 176.0;

    // Native scroll view with a tall, non-editable NSTextView document.
    let scroll_frame = NSRect::new(NSPoint::new(24.0, block_y), NSSize::new(480.0, block_h));
    let scroll_view = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), scroll_frame);
    scroll_view.setHasVerticalScroller(true);
    scroll_view.setAutohidesScrollers(true);
    scroll_view.setBorderType(NSBorderType::BezelBorder);
    scroll_view.setAccessibilityLabel(Some(&ns(kind.scroll_label())));
    let doc_h = 2400.0_f64.max(block_h + 1200.0);
    let text_view = NSTextView::initWithFrame(
        NSTextView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(460.0, doc_h)),
    );
    text_view.setEditable(false);
    text_view.setSelectable(true);
    text_view.setRichText(false);
    text_view.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    text_view.setString(&ns(&kind.scroll_text()));
    scroll_view.setDocumentView(Some(&text_view));
    content.addSubview(&scroll_view);

    // Custom-drawn canvas: no AX elements, 2x2 tiles.
    let canvas_w = right_w;
    let canvas_h = block_h;
    let palette = kind.palette();
    let tile_w = 190.0_f64.min((canvas_w - 52.0) / 2.0);
    let tile_h = 118.0_f64;
    let gap_x = 16.0_f64;
    let gap_y = 16.0_f64;
    let top = 30.0_f64;
    let mut tiles = Vec::new();
    for (index, (label, id)) in kind.tiles().iter().enumerate() {
        let col = index % 2;
        let row = index / 2;
        let tx = 10.0 + col as f64 * (tile_w + gap_x);
        let ty = top + row as f64 * (tile_h + gap_y);
        tiles.push(Tile {
            label,
            control_id: id,
            rect: NSRect::new(NSPoint::new(tx, ty), NSSize::new(tile_w, tile_h)),
            fill: palette[(row + col) % 2].clone(),
        });
    }
    let canvas = CanvasView::new(
        mtm,
        NSRect::new(
            NSPoint::new(524.0, block_y),
            NSSize::new(canvas_w, canvas_h),
        ),
        tiles,
        shared,
        kind,
    );
    // The canvas and its drawn tiles are deliberately ignored by Accessibility.
    canvas.setAccessibilityElement(false);
    canvas.setAccessibilityHidden(true);
    content.addSubview(&canvas);

    window.makeKeyAndOrderFront(None);

    FixtureUi {
        window,
        fields,
        scroll_view,
    }
}

/// Run one fixture app until terminated. Called by the two tiny binaries.
pub fn run_fixture(kind: FixtureKind) {
    let mtm = MainThreadMarker::new().expect("fixture must start on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    install_minimal_main_menu(mtm);

    let shared = Arc::new(Shared::new(kind));
    start_control_server(kind.port(), shared.clone());

    let controller = FixtureController::new(mtm, kind, shared.clone());
    let ui = build_ui(kind, shared, &controller, mtm);
    *controller.ivars().ui.borrow_mut() = Some(ui);

    let target = any_obj(&*controller);
    unsafe {
        let _timer = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            0.015,
            target,
            sel!(tick:),
            None,
            true,
        );
    }
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    eprintln!(
        "fixture[{}]: listening on http://127.0.0.1:{}/state",
        kind.key(),
        kind.port()
    );
    app.run();
}

// Keep NSMenu/NSMenuItem referenced: AppKit requires a main menu for regular
// apps to activate reliably in some launch contexts.
pub fn install_minimal_main_menu(mtm: MainThreadMarker) {
    let main_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(""));
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &ns("Fixture"),
            None,
            &ns(""),
        )
    };
    main_menu.addItem(&item);
    let app = NSApplication::sharedApplication(mtm);
    app.setMainMenu(Some(&main_menu));
}
