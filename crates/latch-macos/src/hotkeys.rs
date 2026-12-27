//! Global hotkeys via Carbon `RegisterEventHotKey` (wrapped by
//! `global-hotkey`), so they work while another app is frontmost.
//!
//! Defaults:
//!   Option+Space          open the command panel
//!   Option+V (hold)       push-to-talk
//!   Option+Return         confirm the pending preview
//!   Control+Option+Cmd+.  global Stop (cancels any pending action)

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    OpenPalette,
    PushToTalk,
    Confirm,
    Stop,
}

impl HotkeyAction {
    pub fn description(self) -> &'static str {
        match self {
            HotkeyAction::OpenPalette => "⌥Space",
            HotkeyAction::PushToTalk => "hold ⌥V",
            HotkeyAction::Confirm => "⌥↩",
            HotkeyAction::Stop => "⌃⌥⌘.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub action: HotkeyAction,
    pub pressed: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct HotkeySet {
    pub open: HotKey,
    pub ptt: HotKey,
    pub confirm: HotKey,
    pub stop: HotKey,
}

impl HotkeySet {
    pub fn defaults() -> Self {
        Self {
            open: HotKey::new(Some(Modifiers::ALT), Code::Space),
            ptt: HotKey::new(Some(Modifiers::ALT), Code::KeyV),
            confirm: HotKey::new(Some(Modifiers::ALT), Code::Enter),
            stop: HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META),
                Code::Period,
            ),
        }
    }

    fn action_for_id(&self, id: u32) -> Option<HotkeyAction> {
        if id == self.open.id() {
            Some(HotkeyAction::OpenPalette)
        } else if id == self.ptt.id() {
            Some(HotkeyAction::PushToTalk)
        } else if id == self.confirm.id() {
            Some(HotkeyAction::Confirm)
        } else if id == self.stop.id() {
            Some(HotkeyAction::Stop)
        } else {
            None
        }
    }
}

pub struct HotkeyRegistration {
    pub set: HotkeySet,
    /// Kept alive for the lifetime of the app; unregisters on drop.
    _manager: GlobalHotKeyManager,
}

/// Register the default hotkeys. Fails with a readable message if another app
/// already owns one of them.
pub fn register_defaults() -> Result<HotkeyRegistration, String> {
    let set = HotkeySet::defaults();
    let manager = GlobalHotKeyManager::new().map_err(|e| format!("hotkey manager: {e}"))?;
    for (name, hk) in [
        ("Open panel (⌥Space)", set.open),
        ("Push-to-talk (⌥V)", set.ptt),
        ("Confirm (⌥↩)", set.confirm),
        ("Stop (⌃⌥⌘.)", set.stop),
    ] {
        manager
            .register(hk)
            .map_err(|e| format!("could not register {name}: {e}"))?;
    }
    Ok(HotkeyRegistration {
        set,
        _manager: manager,
    })
}

/// Spawn a thread that forwards hotkey events to `on_event`.
pub fn spawn_event_thread<F>(set: HotkeySet, on_event: F)
where
    F: Fn(HotkeyEvent) + Send + 'static,
{
    thread::Builder::new()
        .name("latch-hotkeys".into())
        .spawn(move || {
            let rx = GlobalHotKeyEvent::receiver();
            while let Ok(event) = rx.recv() {
                if let Some(action) = set.action_for_id(event.id()) {
                    let pressed = event.state() == HotKeyState::Pressed;
                    on_event(HotkeyEvent { action, pressed });
                }
            }
        })
        .ok();
}
