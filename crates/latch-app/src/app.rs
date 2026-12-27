//! Latch application controller: AppKit UI, hotkeys, accessibility preview,
//! confirmation gate, execution, optional local vision fallback and speech.

use std::cell::RefCell;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use latch_core::command::{normalize_spoken_command, parse as parse_command, Action};
use latch_core::config::{Config, VisionMode};
use latch_core::gate::WorkflowGate;
use latch_core::geometry::{Point, Rect};
use latch_core::preview::{check_window_unchanged, WindowRef};
use latch_core::resolve::{resolve_command, Resolution};
use latch_core::vision::{vision_instruction, VisionModel};
use latch_macos::hotkeys::{self, HotkeyEvent, HotkeyRegistration};
use latch_macos::overlay::HighlightOverlay;
use latch_macos::speech::{self, Recorder, SpeechEvent};
use latch_macos::workspace::{self, FrontApp};
use latch_macos::{ax, capture, input, permissions};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSMenu,
    NSMenuItem, NSModalResponse, NSOpenPanel, NSRunningApplication, NSStatusBar, NSStatusItem,
};
use objc2_application_services::AXUIElement;
use objc2_core_foundation::CFRetained;
use objc2_foundation::{
    MainThreadMarker, NSBundle, NSNotification, NSObject, NSObjectProtocol, NSTimer,
};

use crate::panel::CommandPanel;
use crate::util_ns::{any_object, modal_button, ns};
use crate::Args;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiPhase {
    Idle,
    Editing,
    Listening,
    Transcribing,
    PendingResolve,
    ResolvingVision,
    Previewing,
    Executing,
}

#[derive(Clone)]
struct TargetApp {
    pid: i32,
    bundle_id: String,
    name: String,
    application: Retained<NSRunningApplication>,
}

impl From<FrontApp> for TargetApp {
    fn from(app: FrontApp) -> Self {
        Self {
            pid: app.pid,
            bundle_id: app.bundle_id,
            name: app.name,
            application: app.application,
        }
    }
}

struct Submission {
    command: latch_core::command::Command,
    target: TargetApp,
    queued_at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetKind {
    Ax,
    Vision,
}

impl TargetKind {
    fn as_str(self) -> &'static str {
        match self {
            TargetKind::Ax => "ax",
            TargetKind::Vision => "vision",
        }
    }
}

#[derive(Clone)]
struct PendingAx {
    element: CFRetained<AXUIElement>,
    role: String,
    frame: Rect,
}

#[derive(Clone)]
struct PendingPreview {
    token: latch_core::PreviewToken,
    command: latch_core::command::Command,
    target: TargetApp,
    label: String,
    frame: Rect,
    window: WindowRef,
    kind: TargetKind,
    ax: Option<PendingAx>,
    vision_point: Option<Point>,
    overlay_rect: Rect,
}

struct VisionOutcome {
    label: String,
    point: Point,
    overlay_rect: Rect,
}

enum AppEvent {
    Hotkey(HotkeyEvent),
    Automation(String),
    Speech(SpeechEvent),
    VisionResult {
        job: u64,
        result: Result<VisionOutcome, String>,
    },
}

#[derive(Default)]
struct State {
    phase: Option<UiPhase>,
    target: Option<TargetApp>,
    last_external: Option<TargetApp>,
    automation_id: Option<String>,
    submission: Option<Submission>,
    resolve_not_before: Option<Instant>,
    pending: Option<PendingPreview>,
    generation: u64,
    recorder: Option<Recorder>,
    toast_until: Option<Instant>,
    vision_job: u64,
    command_started: Option<Instant>,
}

impl State {
    fn new() -> Self {
        Self {
            phase: Some(UiPhase::Idle),
            ..Default::default()
        }
    }

    fn phase(&self) -> UiPhase {
        self.phase.unwrap_or(UiPhase::Idle)
    }
}

struct Ui {
    panel: CommandPanel,
    overlay: RefCell<HighlightOverlay>,
    _status_item: Retained<NSStatusItem>,
}

pub struct AppIvars {
    args: Args,
    config_path: PathBuf,
    config: RefCell<Config>,
    state: RefCell<State>,
    gate: RefCell<WorkflowGate>,
    ui: std::cell::OnceCell<Ui>,
    hotkeys: RefCell<Option<HotkeyRegistration>>,
    tx: Sender<AppEvent>,
    rx: Mutex<Receiver<AppEvent>>,
    speech_slot: speech::TranscriberSlot,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppIvars]
    pub struct AppDelegate;

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            self.on_launch();
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &AnyObject) -> bool {
            false
        }
    }

    impl AppDelegate {
        #[unsafe(method(commandSubmitted:))]
        fn command_submitted(&self, _sender: Option<&AnyObject>) {
            self.on_submit_from_editor();
        }

        #[unsafe(method(showPanel:))]
        fn show_panel_action(&self, _sender: Option<&AnyObject>) {
            self.open_palette();
        }

        #[unsafe(method(chooseApps:))]
        fn choose_apps_action(&self, _sender: Option<&AnyObject>) {
            self.choose_apps();
        }

        #[unsafe(method(showPermissions:))]
        fn show_permissions_action(&self, _sender: Option<&AnyObject>) {
            self.show_permissions();
        }

        #[unsafe(method(quitApp:))]
        fn quit_app_action(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::new().expect("main thread");
            NSApplication::sharedApplication(mtm).terminate(None);
        }

        #[unsafe(method(tick:))]
        fn tick_action(&self, _timer: &NSTimer) {
            self.on_tick();
        }
    }
);

impl AppDelegate {
    pub fn new(
        mtm: MainThreadMarker,
        args: Args,
        config: Config,
        config_path: PathBuf,
    ) -> Retained<Self> {
        let (tx, rx) = mpsc::channel();
        let ivars = AppIvars {
            args,
            config_path,
            config: RefCell::new(config),
            state: RefCell::new(State::new()),
            gate: RefCell::new(WorkflowGate::new()),
            ui: std::cell::OnceCell::new(),
            hotkeys: RefCell::new(None),
            tx,
            rx: Mutex::new(rx),
            speech_slot: Arc::new(Mutex::new(None)),
        };
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }

    fn self_pid(&self) -> i32 {
        std::process::id() as i32
    }

    fn ui(&self) -> &Ui {
        self.ivars().ui.get().expect("UI must be initialized")
    }

    fn activate_self(&self) {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    fn emit(&self, value: serde_json::Value) {
        if self.ivars().args.automation {
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "{value}");
            let _ = out.flush();
        }
    }

    fn emit_cancelled(&self, id: &str, reason: &str, elapsed_ms: Option<f64>) {
        self.emit(serde_json::json!({
            "event": "cancelled",
            "id": id,
            "reason": reason,
            "elapsed_ms": elapsed_ms,
        }));
    }

    fn elapsed_ms(&self, since: Option<Instant>) -> Option<f64> {
        since.map(|t| (t.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0)
    }

    // ------------------------------------------------------------------
    // Launch
    // ------------------------------------------------------------------

    fn on_launch(&self) {
        let mtm = MainThreadMarker::new().expect("main thread");
        let target = any_object(&*self);
        let panel = CommandPanel::new(mtm, target);
        let status_item = self.build_status_item(mtm, target);
        let ui = Ui {
            panel,
            overlay: RefCell::new(HighlightOverlay::new()),
            _status_item: status_item,
        };
        let _ = self.ivars().ui.set(ui);

        match hotkeys::register_defaults() {
            Ok(reg) => {
                let set = reg.set;
                *self.ivars().hotkeys.borrow_mut() = Some(reg);
                let tx = self.ivars().tx.clone();
                hotkeys::spawn_event_thread(set, move |ev| {
                    let _ = tx.send(AppEvent::Hotkey(ev));
                });
            }
            Err(err) => {
                eprintln!("latch: {err}");
                if !self.ivars().args.automation {
                    self.run_alert(
                        "Global hotkeys unavailable",
                        &format!("{err}\n\nYou can still use the Latch menu bar item."),
                        &["OK"],
                    );
                }
            }
        }

        unsafe {
            let _timer = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.03,
                target,
                sel!(tick:),
                None,
                true,
            );
        }

        if self.ivars().args.automation {
            let tx = self.ivars().tx.clone();
            let _ = std::thread::Builder::new()
                .name("latch-stdin".into())
                .spawn(move || {
                    let stdin = io::stdin();
                    for line in stdin.lock().lines() {
                        match line {
                            Ok(line) if !line.trim().is_empty() => {
                                if tx.send(AppEvent::Automation(line)).is_err() {
                                    return;
                                }
                            }
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                    let _ = tx.send(AppEvent::Automation("{\"op\":\"quit\"}".into()));
                });
        }

        if speech::speech_available() {
            let model = self.ivars().config.borrow().speech.model_dir.clone();
            if let Some(model) = model {
                let (language, transcript_mode) = {
                    let cfg = self.ivars().config.borrow();
                    (
                        cfg.speech.language.clone(),
                        cfg.speech.transcript_mode.clone(),
                    )
                };
                speech::spawn_transcriber_load(
                    PathBuf::from(model),
                    language,
                    transcript_mode,
                    self.ivars().speech_slot.clone(),
                );
            }
        }

        let config = self.ivars().config.borrow().clone();
        self.emit(serde_json::json!({
            "event": "ready",
            "version": env!("CARGO_PKG_VERSION"),
            "vision_mode": match config.vision.mode { VisionMode::Off => "ax", VisionMode::Fallback => "ax+vision" },
            "vision_feature": cfg!(feature = "vision"),
            "speech_feature": cfg!(feature = "speech"),
            "allowlist": config.allowlist,
        }));

        if !self.ivars().args.automation {
            self.first_run_setup();
        }
    }

    fn build_status_item(
        &self,
        mtm: MainThreadMarker,
        target: &AnyObject,
    ) -> Retained<NSStatusItem> {
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(-1.0);
        if let Some(button) = item.button(mtm) {
            button.setTitle(&ns("Latch"));
        }
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns("Latch"));
        let add = |title: &str, action: objc2::runtime::Sel, key: &str| {
            let menu_item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &ns(title),
                    Some(action),
                    &ns(key),
                )
            };
            unsafe { menu_item.setTarget(Some(target)) };
            menu.addItem(&menu_item);
        };
        add("Open Latch  (⌥Space)", sel!(showPanel:), "");
        add("Choose Allowed Apps…", sel!(chooseApps:), "");
        add("Permissions & Setup…", sel!(showPermissions:), "");
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Quit Latch", sel!(quitApp:), "");
        item.setMenu(Some(&menu));
        item
    }

    fn run_alert(&self, title: &str, body: &str, buttons: &[&str]) -> NSModalResponse {
        self.activate_self();
        let mtm = MainThreadMarker::new().expect("main thread");
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&ns(title));
        alert.setInformativeText(&ns(body));
        for button in buttons {
            alert.addButtonWithTitle(&ns(button));
        }
        alert.runModal()
    }

    fn first_run_setup(&self) {
        if !permissions::accessibility_trusted() {
            permissions::prompt_accessibility();
            let response = self.run_alert(
                "Accessibility access is required",
                "Latch uses macOS Accessibility to read controls in the two apps you select and to highlight the control it intends to use. Nothing is clicked or typed without your confirmation.\n\nOpen System Settings → Privacy & Security → Accessibility, enable Latch, then quit and reopen Latch.",
                &["Open Accessibility Settings", "Later"],
            );
            if response == modal_button(0) {
                permissions::open_accessibility_settings();
            }
        }
        if self.ivars().config.borrow().allowlist.len() != 2 {
            let _ = self.choose_apps();
        }
    }

    fn choose_apps(&self) {
        self.activate_self();
        let mtm = MainThreadMarker::new().expect("main thread");
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(true);
        panel.setTreatsFilePackagesAsDirectories(false);
        panel.setMessage(Some(&ns(
            "Select exactly two applications. Latch will only locate and act on controls inside these two apps.",
        )));
        panel.setPrompt(Some(&ns("Use These Apps")));
        if panel.runModal() != objc2_app_kit::NSModalResponseOK {
            return;
        }
        let urls = panel.URLs();
        let mut picked: Vec<(String, String, String)> = Vec::new();
        for url in urls.iter() {
            let path = url.path().map(|p| p.to_string()).unwrap_or_default();
            if !path.ends_with(".app") {
                continue;
            }
            let Some(bundle) = NSBundle::bundleWithURL(&url) else {
                continue;
            };
            let Some(bundle_id) = bundle.bundleIdentifier().map(|s| s.to_string()) else {
                continue;
            };
            let bundle_id: String = bundle_id;
            let name = std::path::Path::new(&path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(bundle_id.as_str())
                .to_string();
            if bundle_id == "com.latch.app" {
                continue;
            }
            if !picked.iter().any(|(id, _, _)| id == &bundle_id) {
                picked.push((bundle_id, name, path));
            }
        }
        if picked.len() != 2 {
            self.run_alert(
                "Select exactly two apps",
                &format!(
                    "You selected {} usable application bundle(s). Latch's MVP allowlist holds exactly two apps; choose again.",
                    picked.len()
                ),
                &["OK"],
            );
            return;
        }
        let allowlist: Vec<latch_core::AllowedApp> = picked
            .iter()
            .map(|(id, name, _)| latch_core::AllowedApp::new(id.clone(), name.clone()))
            .collect();
        let mut cfg = self.ivars().config.borrow().clone();
        cfg.allowlist = allowlist;
        if let Err(err) = cfg.validate() {
            self.run_alert("Could not use those apps", &err.to_string(), &["OK"]);
            return;
        }
        if let Err(err) = cfg.save(&self.ivars().config_path) {
            self.run_alert(
                "Could not save configuration",
                &format!("{err}\n\nPath: {}", self.ivars().config_path.display()),
                &["OK"],
            );
            return;
        }
        *self.ivars().config.borrow_mut() = cfg;
        eprintln!(
            "latch: allowlist saved ({} apps) to {}",
            picked.len(),
            self.ivars().config_path.display()
        );
    }

    fn show_permissions(&self) {
        let body = format!(
            "Accessibility (required to locate and act on controls): {}\n\
             Synthetic event posting (scroll + vision click): {}\n\
             Screen Recording (vision fallback only, on-demand single-window capture): {}\n\
             Microphone (push-to-talk only): {}\n\n\
             Typed commands need no model and no Screen Recording or Microphone access. After changing a permission, quit and reopen Latch.",
            granted(permissions::accessibility_trusted()),
            granted(permissions::post_event_access()),
            granted(permissions::screen_capture_access()),
            "macOS controls this permission; Latch asks only while recording push-to-talk",
        );
        let response = self.run_alert(
            "Permissions & privacy",
            &body,
            &[
                "Accessibility Settings",
                "Screen Recording Settings",
                "Microphone Settings",
                "Close",
            ],
        );
        if response == modal_button(0) {
            permissions::open_accessibility_settings();
        } else if response == modal_button(1) {
            permissions::open_screen_recording_settings();
        } else if response == modal_button(2) {
            permissions::open_microphone_settings();
        }
    }

    // ------------------------------------------------------------------
    // Command entry
    // ------------------------------------------------------------------

    fn current_frontmost_target(&self) -> Option<TargetApp> {
        let front = workspace::frontmost_application()?;
        if front.pid == self.self_pid() {
            self.ivars().state.borrow().last_external.clone()
        } else {
            Some(front.into())
        }
    }

    fn editor_status(&self, target: &TargetApp) -> String {
        let allowed = self.ivars().config.borrow().is_allowed(&target.bundle_id);
        if allowed {
            format!(
                "Target: {}  ·  typed commands need no model\nclick <control>  ·  type \"text\"  ·  scroll down 3  ·  focus <field>",
                target.name
            )
        } else {
            format!(
                "⚠ {} is not in your allowlist. Choose two apps from the Latch menu.\nNo action can run in this app. ⌃⌥⌘. cancels.",
                target.name
            )
        }
    }

    fn show_editor_for(&self, target: &TargetApp, text: &str, placeholder: &str) {
        let ui = self.ui();
        let status = self.editor_status(target);
        ui.panel.show_editor(text, placeholder, &status);
        self.activate_self();
        ui.panel.window.makeKeyAndOrderFront(None);
        ui.panel.window.makeFirstResponder(Some(&ui.panel.field));
    }

    fn open_palette(&self) {
        {
            let st = self.ivars().state.borrow();
            if st.phase() != UiPhase::Idle {
                return;
            }
        }
        let Some(target) = self.current_frontmost_target() else {
            return;
        };
        {
            let mut st = self.ivars().state.borrow_mut();
            st.phase = Some(UiPhase::Editing);
            st.target = Some(target.clone());
            st.automation_id = None;
            st.toast_until = None;
        }
        self.show_editor_for(
            &target,
            "",
            "click Save Draft, type \"hello\", scroll down 3, focus Title",
        );
    }

    fn on_submit_from_editor(&self) {
        let phase = self.ivars().state.borrow().phase();
        if phase != UiPhase::Editing {
            return;
        }
        let text = self.ui().panel.field_text();
        self.submit_text(&text);
    }

    fn submit_text(&self, text: &str) {
        let phase = self.ivars().state.borrow().phase();
        if phase != UiPhase::Editing && phase != UiPhase::Transcribing {
            return;
        }
        let target = self.ivars().state.borrow().target.clone();
        let automation_id = self.ivars().state.borrow().automation_id.clone();
        let Some(target) = target else {
            return;
        };

        let command = match parse_command(text) {
            Ok(c) => c,
            Err(err) => {
                if let Some(id) = automation_id {
                    let st = self.ivars().state.borrow();
                    let elapsed = self.elapsed_ms(st.command_started);
                    drop(st);
                    self.emit_cancelled(&id, &format!("parse_error: {err}"), elapsed);
                    self.reset_to_idle();
                } else {
                    let ui = self.ui();
                    ui.panel.update_editor(
                        text,
                        &format!(
                            "Can't parse: {err}\nTry: click Save  ·  type \"hello\"  ·  scroll down 3  ·  focus Title"
                        ),
                    );
                    self.activate_self();
                    ui.panel.window.makeKeyAndOrderFront(None);
                    ui.panel.window.makeFirstResponder(Some(&ui.panel.field));
                    self.ivars().state.borrow_mut().phase = Some(UiPhase::Editing);
                }
                return;
            }
        };

        if !self.ivars().config.borrow().is_allowed(&target.bundle_id) {
            if let Some(id) = automation_id {
                let elapsed = self.elapsed_ms(self.ivars().state.borrow().command_started);
                self.emit_cancelled(&id, "app_not_allowed", elapsed);
                self.reset_to_idle();
            } else {
                let ui = self.ui();
                ui.panel.update_editor(
                    text,
                    &format!(
                        "Can't act in {}: it is not in your allowlist. Choose two apps from the Latch menu.",
                        target.name
                    ),
                );
                self.activate_self();
                ui.panel.window.makeKeyAndOrderFront(None);
                ui.panel.window.makeFirstResponder(Some(&ui.panel.field));
                self.ivars().state.borrow_mut().phase = Some(UiPhase::Editing);
            }
            return;
        }

        let submission = Submission {
            command,
            target: target.clone(),
            queued_at: Instant::now(),
        };
        {
            let mut st = self.ivars().state.borrow_mut();
            st.phase = Some(UiPhase::PendingResolve);
            st.submission = Some(submission);
            st.resolve_not_before = Some(Instant::now() + Duration::from_millis(45));
            st.pending = None;
            st.generation = st.generation.wrapping_add(1);
            if st.command_started.is_none() {
                st.command_started = Some(Instant::now());
            }
            st.toast_until = None;
        }
        self.ivars().gate.borrow_mut().cancel(None);
        self.ui().overlay.borrow_mut().hide();
        self.ui().panel.hide();
        workspace::activate_application(&target.application);
    }

    // ------------------------------------------------------------------
    // Resolution, preview, confirmation
    // ------------------------------------------------------------------

    fn on_tick(&self) {
        let events: Vec<AppEvent> = {
            let rx = self.ivars().rx.lock().expect("event receiver");
            rx.try_iter().collect()
        };
        for event in events {
            match event {
                AppEvent::Hotkey(ev) => self.on_hotkey(ev),
                AppEvent::Automation(line) => self.on_automation_line(&line),
                AppEvent::Speech(ev) => self.on_speech_event(ev),
                AppEvent::VisionResult { job, result } => self.on_vision_result(job, result),
            }
        }

        if let Some(front) = workspace::frontmost_application() {
            if front.pid != self.self_pid() {
                let mut st = self.ivars().state.borrow_mut();
                st.last_external = Some(front.into());
            }
        }

        self.maybe_resolve();
        self.watch_preview_window();
        self.expire_toast();
    }

    fn maybe_resolve(&self) {
        let ready = {
            let st = self.ivars().state.borrow();
            if st.phase() != UiPhase::PendingResolve {
                false
            } else if let (Some(due), Some(sub)) = (st.resolve_not_before, st.submission.as_ref()) {
                let now = Instant::now();
                if now < due {
                    false
                } else {
                    let active = workspace::frontmost_application()
                        .map(|a| a.pid == sub.target.pid)
                        .unwrap_or(false);
                    active || now.duration_since(due) >= Duration::from_millis(450)
                }
            } else {
                false
            }
        };
        if !ready {
            return;
        }
        let submission = self.ivars().state.borrow_mut().submission.take();
        if let Some(submission) = submission {
            self.resolve_submission(submission);
        }
    }

    fn resolve_submission(&self, submission: Submission) {
        let now = Instant::now();
        let elapsed = self.elapsed_ms(Some(submission.queued_at));
        eprintln!(
            "latch: resolving '{}' in {} after {:.1} ms",
            submission.command.raw,
            submission.target.name,
            now.duration_since(submission.queued_at).as_secs_f64() * 1000.0
        );
        let _ = elapsed;

        let front_ok = workspace::frontmost_application()
            .map(|a| a.pid == submission.target.pid)
            .unwrap_or(false);
        if !front_ok {
            self.abort(
                format!(
                    "target_not_frontmost: {} did not become the active app",
                    submission.target.name
                ),
                true,
            );
            return;
        }

        let snapshot = ax::snapshot_focused_window(submission.target.pid);
        let infos = snapshot.infos();
        let resolution = resolve_command(&submission.command.action, &infos);
        match resolution {
            Resolution::Found { index, label, .. } => {
                let Some(candidate) = snapshot.candidate(index) else {
                    self.abort("internal_error: candidate index out of range".into(), true);
                    return;
                };
                let window = snapshot
                    .window
                    .clone()
                    .or_else(|| ax::current_window_ref(submission.target.pid));
                let Some(window) = window else {
                    self.abort(
                        "no_active_window: could not identify the target window".into(),
                        true,
                    );
                    return;
                };
                let token = match self.ivars().gate.borrow_mut().begin_preview() {
                    Ok(token) => token,
                    Err(_) => return,
                };
                let preview = PendingPreview {
                    token,
                    command: submission.command,
                    target: submission.target,
                    label,
                    frame: candidate.info.frame,
                    window,
                    kind: TargetKind::Ax,
                    ax: Some(PendingAx {
                        element: candidate.element.clone(),
                        role: candidate.info.role.clone(),
                        frame: candidate.info.frame,
                    }),
                    vision_point: None,
                    overlay_rect: candidate.info.frame,
                };
                self.show_preview(preview);
            }
            Resolution::Ambiguous { query, candidates } => {
                let count = candidates.len();
                let first: Vec<String> = candidates.into_iter().take(3).collect();
                self.abort(
                    format!(
                        "ambiguous_target: '{query}' matched {count} controls in {} ({})",
                        submission.target.name,
                        first.join(", ")
                    ),
                    true,
                );
            }
            Resolution::NotFound { detail, .. } => {
                self.attempt_vision_fallback(submission, detail);
            }
        }
    }

    fn attempt_vision_fallback(&self, submission: Submission, ax_detail: String) {
        let target_label = match &submission.command.action {
            Action::Click { target } | Action::Focus { target } => target.clone(),
            _ => {
                self.abort(format!("not_found: {ax_detail}"), true);
                return;
            }
        };
        let cfg = self.ivars().config.borrow().clone();
        if !cfg!(feature = "vision") || cfg.vision.mode != VisionMode::Fallback {
            self.abort(format!("not_found: {ax_detail}"), true);
            return;
        }
        if !permissions::screen_capture_access() {
            self.abort(
                "screen_recording_permission_missing: grant Screen Recording to Latch to use the vision fallback".into(),
                true,
            );
            return;
        }
        let Some(window_info) = ax::focused_window_info(submission.target.pid) else {
            self.abort(
                "not_found: no capturable focused window for vision fallback".into(),
                true,
            );
            return;
        };
        let verb = match &submission.command.action {
            Action::Click { .. } => "click",
            Action::Focus { .. } => "focus",
            _ => "click",
        };
        let instruction = vision_instruction(verb, &target_label);
        let job = {
            let mut st = self.ivars().state.borrow_mut();
            st.vision_job = st.vision_job.wrapping_add(1);
            st.phase = Some(UiPhase::ResolvingVision);
            st.submission = Some(submission);
            st.vision_job
        };
        let headline = self
            .ivars()
            .state
            .borrow()
            .submission
            .as_ref()
            .map(|s| s.command.raw.clone())
            .unwrap_or_else(|| "Looking…".into());
        let hud = format!(
            "No accessible “{target_label}” was found. Checking a one-window screenshot locally with {}…",
            cfg.vision.model.display_name()
        );
        self.ui().panel.show_hud(&headline, &hud);

        let tx = self.ivars().tx.clone();
        let server_url = cfg.vision.server_url.clone();
        let model = cfg.vision.model;
        let timeout = Duration::from_millis(cfg.vision.timeout_ms);
        let label_for_worker = target_label.clone();
        let spawn = std::thread::Builder::new()
            .name("latch-vision".into())
            .spawn(move || {
                let result = (|| -> Result<VisionOutcome, String> {
                    // On-demand capture of the single selected window only.
                    let shot = capture::capture_window(&window_info)?;
                    if shot.width_px == 0 || shot.height_px == 0 {
                        return Err("empty screenshot".into());
                    }
                    let px = latch_core::vision::ground_window_with_local_server(
                        &server_url,
                        model,
                        &instruction,
                        &shot.png,
                        shot.width_px,
                        shot.height_px,
                        timeout,
                    )
                    .map_err(|e| e.to_string())?;
                    let bounds = &window_info.bounds;
                    let sx = bounds.x + (px.x / shot.width_px as f64) * bounds.width;
                    let sy = bounds.y + (px.y / shot.height_px as f64) * bounds.height;
                    let point = Point::new(sx, sy);
                    let overlay_rect = Rect::new(sx - 24.0, sy - 24.0, 48.0, 48.0).clamp_to(bounds);
                    Ok(VisionOutcome {
                        label: label_for_worker,
                        point,
                        overlay_rect,
                    })
                })();
                let _ = tx.send(AppEvent::VisionResult { job, result });
            });
        if let Err(err) = spawn {
            self.abort(
                format!("vision_failed: could not start worker: {err}"),
                true,
            );
        }
    }

    fn on_vision_result(&self, job: u64, result: Result<VisionOutcome, String>) {
        let matches = {
            let st = self.ivars().state.borrow();
            st.phase() == UiPhase::ResolvingVision && st.vision_job == job
        };
        if !matches {
            return;
        }
        let Some(submission) = self.ivars().state.borrow_mut().submission.take() else {
            return;
        };
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(err) => {
                self.abort(format!("vision_failed: {err}"), true);
                return;
            }
        };
        let Some(window) = ax::current_window_ref(submission.target.pid) else {
            self.abort(
                "no_active_window: target window disappeared before preview".into(),
                true,
            );
            return;
        };
        let token = match self.ivars().gate.borrow_mut().begin_preview() {
            Ok(token) => token,
            Err(_) => return,
        };
        let preview = PendingPreview {
            token,
            command: submission.command,
            target: submission.target,
            label: outcome.label,
            frame: outcome.overlay_rect,
            window,
            kind: TargetKind::Vision,
            ax: None,
            vision_point: Some(outcome.point),
            overlay_rect: outcome.overlay_rect,
        };
        self.show_preview(preview);
    }

    fn show_preview(&self, preview: PendingPreview) {
        let mtm = MainThreadMarker::new().expect("main thread");
        let (id, elapsed) = {
            let st = self.ivars().state.borrow();
            (
                st.automation_id.clone(),
                self.elapsed_ms(st.command_started),
            )
        };
        {
            let mut st = self.ivars().state.borrow_mut();
            st.phase = Some(UiPhase::Previewing);
            st.submission = None;
            st.resolve_not_before = None;
            st.pending = Some(preview.clone());
            st.toast_until = None;
        }
        self.ui()
            .overlay
            .borrow_mut()
            .show(preview.overlay_rect, mtm);
        self.ui().panel.show_hud(
            &preview.command.raw,
            &format!(
                "Preview: {} in {}  ({})\n⌥↩ Confirm   ·   ⌃⌥⌘. Stop",
                preview.label,
                preview.target.name,
                match preview.kind {
                    TargetKind::Ax => "Accessibility",
                    TargetKind::Vision => "local vision",
                }
            ),
        );
        if let Some(id) = id {
            self.emit(serde_json::json!({
                "event": "preview",
                "id": id,
                "label": preview.label,
                "target_kind": preview.kind.as_str(),
                "pid": preview.target.pid,
                "window_id": preview.window.window_id,
                "frame": {
                    "x": preview.frame.x, "y": preview.frame.y,
                    "width": preview.frame.width, "height": preview.frame.height
                },
                "elapsed_ms": elapsed,
            }));
        }
    }

    fn watch_preview_window(&self) {
        let watch = {
            let st = self.ivars().state.borrow();
            if st.phase() == UiPhase::Previewing {
                st.pending
                    .as_ref()
                    .map(|p| (p.target.pid, p.target.name.clone(), p.window.window_id))
            } else {
                None
            }
        };
        let Some((pid, name, window_id)) = watch else {
            return;
        };
        if let Some(front) = workspace::frontmost_application() {
            if front.pid != pid {
                self.abort(
                    format!(
                        "active_window_changed: {} came to the front while a preview was pending",
                        front.name
                    ),
                    true,
                );
                return;
            }
        }
        match workspace::front_window_for_pid(pid) {
            Some(w) if w.window_id == window_id => {}
            Some(w) => {
                self.abort(
                    format!(
                        "active_window_changed: {name} switched to window {} while a preview was pending",
                        w.window_id
                    ),
                    true,
                );
            }
            None => {
                self.abort(
                    format!("active_window_changed: {name} has no visible window"),
                    true,
                );
            }
        }
    }

    fn on_confirm(&self) {
        let pending = {
            let st = self.ivars().state.borrow();
            if st.phase() != UiPhase::Previewing {
                return;
            }
            st.pending.clone()
        };
        let Some(pending) = pending else {
            return;
        };

        // Re-validate everything at confirmation time. Ambiguity or drift
        // cancels; Latch never guesses.
        let Some(front) = workspace::frontmost_application() else {
            self.abort(
                "active_window_changed: no frontmost application".into(),
                true,
            );
            return;
        };
        if front.pid != pending.target.pid {
            self.abort(
                format!(
                    "active_window_changed: {} is frontmost (expected {})",
                    front.name, pending.target.name
                ),
                true,
            );
            return;
        }
        let current_window = ax::current_window_ref(pending.target.pid);
        if let Some(change) = check_window_unchanged(
            pending.target.pid,
            &pending.window,
            front.pid,
            current_window.as_ref(),
        ) {
            self.abort(format!("active_window_changed: {change}"), true);
            return;
        }
        if !self
            .ivars()
            .config
            .borrow()
            .is_allowed(&pending.target.bundle_id)
        {
            self.abort(
                "app_not_allowed: allowlist changed while preview was open".into(),
                true,
            );
            return;
        }
        if let Some(axp) = &pending.ax {
            if !ax::verify_element_unchanged(&axp.element, &axp.role, &axp.frame, 2.5) {
                self.abort(
                    "target_changed: the highlighted control moved or disappeared after preview"
                        .into(),
                    true,
                );
                return;
            }
        }
        if self
            .ivars()
            .gate
            .borrow_mut()
            .confirm(pending.token)
            .is_err()
        {
            return;
        }
        self.ivars().state.borrow_mut().phase = Some(UiPhase::Executing);

        let result = self.execute_pending(&pending);

        self.ui().overlay.borrow_mut().hide();
        self.ui().panel.hide();
        self.ivars().gate.borrow_mut().finish();

        let (id, elapsed) = {
            let mut st = self.ivars().state.borrow_mut();
            st.phase = Some(UiPhase::Idle);
            st.pending = None;
            st.target = None;
            st.submission = None;
            st.resolve_not_before = None;
            st.toast_until = None;
            (
                st.automation_id.take(),
                self.elapsed_ms(st.command_started.take()),
            )
        };
        match result {
            Ok(()) => {
                eprintln!("latch: executed '{}'", pending.command.raw);
                if let Some(id) = id {
                    self.emit(serde_json::json!({
                        "event": "done", "id": id, "ok": true, "elapsed_ms": elapsed,
                    }));
                }
            }
            Err(err) => {
                eprintln!(
                    "latch: execution failed for '{}': {err}",
                    pending.command.raw
                );
                if let Some(id) = id {
                    self.emit(serde_json::json!({
                        "event": "done", "id": id, "ok": false, "error": err, "elapsed_ms": elapsed,
                    }));
                } else {
                    self.show_toast("Action failed", &err);
                }
            }
        }
    }

    fn execute_pending(&self, pending: &PendingPreview) -> Result<(), String> {
        let axp = pending.ax.as_ref();
        match &pending.command.action {
            Action::Click { .. } => match pending.kind {
                TargetKind::Ax => {
                    let axp = axp.ok_or_else(|| "missing AX target".to_string())?;
                    match ax::press(&axp.element) {
                        Ok(()) => Ok(()),
                        Err(press_err) => {
                            // AXPress is preferred. Only if the control does
                            // not implement it do we post a click at its center.
                            input::click_at(axp.frame.center()).map_err(|click_err| {
                                format!("{press_err}; coordinate fallback failed: {click_err}")
                            })
                        }
                    }
                }
                TargetKind::Vision => {
                    let point = pending
                        .vision_point
                        .ok_or_else(|| "missing vision point".to_string())?;
                    input::click_at(point)
                }
            },
            Action::Focus { .. } => match pending.kind {
                TargetKind::Ax => {
                    let axp = axp.ok_or_else(|| "missing AX target".to_string())?;
                    match ax::focus(&axp.element) {
                        Ok(()) => Ok(()),
                        Err(focus_err) => {
                            input::click_at(axp.frame.center()).map_err(|click_err| {
                                format!("{focus_err}; coordinate fallback failed: {click_err}")
                            })
                        }
                    }
                }
                TargetKind::Vision => {
                    let point = pending
                        .vision_point
                        .ok_or_else(|| "missing vision point".to_string())?;
                    input::click_at(point)
                }
            },
            Action::Type { text } => {
                let axp = axp.ok_or_else(|| "no accessible focused text field".to_string())?;
                ax::set_text_value(&axp.element, text)
            }
            Action::Scroll { direction, lines } => {
                let axp = axp.ok_or_else(|| "no accessible scroll area".to_string())?;
                input::scroll_at(axp.frame.center(), direction.wheel_delta(*lines))
            }
        }
    }

    // ------------------------------------------------------------------
    // Cancellation & reset
    // ------------------------------------------------------------------

    fn reset_to_idle(&self) {
        let mut st = self.ivars().state.borrow_mut();
        st.phase = Some(UiPhase::Idle);
        st.target = None;
        st.submission = None;
        st.pending = None;
        st.resolve_not_before = None;
        st.recorder = None;
        st.automation_id = None;
        st.command_started = None;
        st.toast_until = None;
    }

    fn abort(&self, reason: String, show_toast: bool) {
        let (id, elapsed) = {
            let mut st = self.ivars().state.borrow_mut();
            st.generation = st.generation.wrapping_add(1);
            st.phase = Some(UiPhase::Idle);
            st.target = None;
            st.submission = None;
            st.pending = None;
            st.resolve_not_before = None;
            st.recorder = None;
            let id = st.automation_id.take();
            let elapsed = self.elapsed_ms(st.command_started.take());
            let toast = show_toast && !self.ivars().args.automation;
            st.toast_until = if toast {
                Some(Instant::now() + Duration::from_secs(4))
            } else {
                None
            };
            (id, elapsed)
        };
        self.ivars().gate.borrow_mut().cancel(None);
        self.ui().overlay.borrow_mut().hide();
        self.ui().panel.hide();
        if let Some(id) = id {
            eprintln!("latch: cancelled {id}: {reason}");
            self.emit_cancelled(&id, &reason, elapsed);
        } else if show_toast && !self.ivars().args.automation {
            eprintln!("latch: {reason}");
            self.ui().panel.show_hud("Not executed", &reason);
        }
    }

    fn show_toast(&self, title: &str, body: &str) {
        if self.ivars().args.automation {
            return;
        }
        self.ui().panel.show_hud(title, body);
        self.ivars().state.borrow_mut().toast_until = Some(Instant::now() + Duration::from_secs(3));
    }

    fn expire_toast(&self) {
        let expire = {
            let st = self.ivars().state.borrow();
            st.phase() == UiPhase::Idle
                && st.toast_until.map(|t| Instant::now() >= t).unwrap_or(false)
        };
        if expire {
            self.ui().panel.hide();
            self.ivars().state.borrow_mut().toast_until = None;
        }
    }

    // ------------------------------------------------------------------
    // Hotkeys & speech
    // ------------------------------------------------------------------

    fn on_hotkey(&self, ev: HotkeyEvent) {
        match ev.action {
            hotkeys::HotkeyAction::OpenPalette if ev.pressed => self.open_palette(),
            hotkeys::HotkeyAction::Confirm if ev.pressed => self.on_confirm(),
            hotkeys::HotkeyAction::Stop if ev.pressed => self.abort("stop".into(), false),
            hotkeys::HotkeyAction::PushToTalk => {
                if ev.pressed {
                    self.ptt_pressed();
                } else {
                    self.ptt_released();
                }
            }
            _ => {}
        }
    }

    fn ptt_pressed(&self) {
        if self.ivars().state.borrow().phase() != UiPhase::Idle {
            return;
        }
        let Some(target) = self.current_frontmost_target() else {
            return;
        };
        if !self.ivars().config.borrow().is_allowed(&target.bundle_id) {
            self.show_toast(
                "Push-to-talk",
                &format!(
                    "{} is not in your allowlist. Choose two apps from the Latch menu.",
                    target.name
                ),
            );
            return;
        }
        let speech_cfg = self.ivars().config.borrow().speech.clone();
        if !speech::speech_available() {
            self.show_toast(
                "Push-to-talk unavailable",
                "This build has no speech support. Rebuild on macOS with --with-speech; typed commands still work.",
            );
            return;
        }
        let Some(model_dir) = speech_cfg.model_dir.clone() else {
            self.show_toast(
                "Push-to-talk unavailable",
                "Set speech.model_dir in config.json to the local Cohere Transcribe 2.0 Nano directory. Typed commands need no model.",
            );
            return;
        };
        if !PathBuf::from(&model_dir).is_dir() {
            self.show_toast(
                "Cohere Transcribe model missing",
                &format!(
                    "No model directory at {model_dir}. Run scripts/fetch-models.sh speech or update config.json."
                ),
            );
            return;
        }
        match Recorder::start() {
            Ok(recorder) => {
                let mut st = self.ivars().state.borrow_mut();
                st.phase = Some(UiPhase::Listening);
                st.target = Some(target.clone());
                st.automation_id = None;
                st.recorder = Some(recorder);
                st.toast_until = None;
                st.command_started = Some(Instant::now());
                drop(st);
                self.ui().panel.show_hud(
                    "Listening…",
                    &format!(
                        "Release ⌥V to transcribe. Target: {}.\nAudio is processed locally by Cohere Transcribe 2.0 Nano and is never written to disk.",
                        target.name
                    ),
                );
            }
            Err(err) => self.show_toast(
                "Microphone unavailable",
                &format!(
                    "{err}\nGrant Microphone access to Latch in System Settings, then try again."
                ),
            ),
        }
    }

    fn ptt_released(&self) {
        if self.ivars().state.borrow().phase() != UiPhase::Listening {
            return;
        }
        let recorder = self.ivars().state.borrow_mut().recorder.take();
        let Some(recorder) = recorder else {
            return;
        };
        let samples = match recorder.finish() {
            Ok(samples) => samples,
            Err(err) => {
                self.abort(format!("speech_failed: {err}"), true);
                return;
            }
        };
        let speech_cfg = self.ivars().config.borrow().speech.clone();
        let Some(model_dir) = speech_cfg.model_dir.clone() else {
            self.abort(
                "speech_failed: no Cohere Transcribe model directory configured".into(),
                true,
            );
            return;
        };
        self.ivars().state.borrow_mut().phase = Some(UiPhase::Transcribing);
        self.ui().panel.show_hud(
            "Transcribing…",
            "Cohere Transcribe 2.0 Nano is running locally on this Mac. ⌃⌥⌘. cancels.",
        );

        let speech_tx = self.speech_forwarder();
        speech::spawn_transcription_job(
            self.ivars().speech_slot.clone(),
            PathBuf::from(model_dir),
            speech_cfg.language,
            speech_cfg.transcript_mode,
            samples,
            speech_tx,
        );
    }

    /// The speech module reports on its own channel; bridge it into the UI
    /// event queue so AppKit is only ever touched on the main thread.
    fn speech_forwarder(&self) -> Sender<SpeechEvent> {
        let (speech_tx, speech_rx) = mpsc::channel::<SpeechEvent>();
        let tx = self.ivars().tx.clone();
        let _ = std::thread::Builder::new()
            .name("latch-speech-bridge".into())
            .spawn(move || {
                while let Ok(ev) = speech_rx.recv() {
                    if tx.send(AppEvent::Speech(ev)).is_err() {
                        break;
                    }
                }
            });
        speech_tx
    }

    fn on_speech_event(&self, event: SpeechEvent) {
        if self.ivars().state.borrow().phase() != UiPhase::Transcribing {
            return;
        }
        match event {
            SpeechEvent::Transcribed { text } => {
                // Cohere Transcribe always punctuates and capitalizes. Strip
                // trailing sentence punctuation (including inside a closing
                // quote) before the strict command parser sees the text.
                let spoken = normalize_spoken_command(&text);
                eprintln!("latch: heard '{text}' -> command '{spoken}'");
                self.submit_text(&spoken);
            }
            SpeechEvent::Failed { message } => {
                self.abort(format!("speech_failed: {message}"), true);
            }
        }
    }

    // ------------------------------------------------------------------
    // Automation protocol (stdin JSONL -> stdout JSONL)
    // ------------------------------------------------------------------

    fn on_automation_line(&self, line: &str) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            eprintln!("latch: ignoring malformed automation input");
            return;
        };
        let op = value.get("op").and_then(|v| v.as_str()).unwrap_or("");
        match op {
            "command" => {
                let id = value
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let text = value
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.automation_command(id, text);
            }
            "confirm" => {
                let id = value.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let current = self.ivars().state.borrow().automation_id.clone();
                if current.as_deref() == Some(id) {
                    self.on_confirm();
                }
            }
            "stop" => self.abort("stop".into(), false),
            "quit" => {
                let mtm = MainThreadMarker::new().expect("main thread");
                NSApplication::sharedApplication(mtm).terminate(None);
            }
            _ => {}
        }
    }

    fn automation_command(&self, id: String, text: String) {
        if self.ivars().state.borrow().phase() != UiPhase::Idle {
            self.emit_cancelled(&id, "busy", Some(0.0));
            return;
        }
        let Some(target) = self.current_frontmost_target() else {
            self.emit_cancelled(&id, "no_frontmost_app", Some(0.0));
            return;
        };
        {
            let mut st = self.ivars().state.borrow_mut();
            st.phase = Some(UiPhase::Editing);
            st.target = Some(target.clone());
            st.automation_id = Some(id.clone());
            st.command_started = Some(Instant::now());
            st.toast_until = None;
        }
        // Mirror the real workflow: show and activate the panel, then submit.
        self.show_editor_for(
            &target,
            "",
            "click Save Draft, type \"hello\", scroll down 3, focus Title",
        );
        self.submit_text(&text);
    }
}

fn granted(value: bool) -> &'static str {
    if value {
        "granted"
    } else {
        "not granted"
    }
}
