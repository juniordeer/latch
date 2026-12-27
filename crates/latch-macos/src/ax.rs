//! Read-only Accessibility snapshotting plus the few AX write operations the
//! MVP needs (press, focus, set text value). All elements come from the
//! frontmost window of a single application.

use crate::workspace::{window_ref_for_ax_frame, WindowInfo};
use latch_core::{ElementInfo, Rect, WindowRef};
use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType, CGPoint, CGSize};
use std::ffi::c_void;
use std::ptr::{self, NonNull};

const MAX_DEPTH: usize = 14;
const MAX_NODES: usize = 3000;
const AX_TIMEOUT_SECONDS: f32 = 1.5;

#[derive(Debug, Clone)]
pub struct AxCandidate {
    pub element: CFRetained<AXUIElement>,
    pub info: ElementInfo,
}

#[derive(Debug, Clone)]
pub struct AxSnapshot {
    pub pid: i32,
    pub window: Option<WindowRef>,
    pub candidates: Vec<AxCandidate>,
}

impl AxSnapshot {
    pub fn infos(&self) -> Vec<ElementInfo> {
        self.candidates.iter().map(|c| c.info.clone()).collect()
    }

    pub fn candidate(&self, index: usize) -> Option<&AxCandidate> {
        self.candidates.get(index)
    }
}

fn attr_string(element: &AXUIElement, name: &str) -> Option<CFRetained<CFString>> {
    let attr = CFString::from_str(name);
    let mut value: *const CFType = ptr::null();
    let slot = NonNull::new(&mut value as *mut *const CFType)?;
    let err = unsafe { element.copy_attribute_value(&attr, slot) };
    if err != AXError::Success || value.is_null() {
        return None;
    }
    let value = unsafe { CFRetained::from_raw(NonNull::new(value as *mut CFType)?) };
    value.downcast::<CFString>().ok()
}

fn copy_attr(element: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let attr = CFString::from_str(name);
    let mut value: *const CFType = ptr::null();
    let slot = NonNull::new(&mut value as *mut *const CFType)?;
    let err = unsafe { element.copy_attribute_value(&attr, slot) };
    if err != AXError::Success || value.is_null() {
        return None;
    }
    Some(unsafe { CFRetained::from_raw(NonNull::new(value as *mut CFType)?) })
}

fn string_attr(element: &AXUIElement, name: &str) -> String {
    attr_string(element, name)
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn bool_attr(element: &AXUIElement, name: &str) -> Option<bool> {
    let value = copy_attr(element, name)?;
    value.downcast::<CFBoolean>().ok().map(|b| b.as_bool())
}

fn element_attr(element: &AXUIElement, name: &str) -> Option<CFRetained<AXUIElement>> {
    copy_attr(element, name)?.downcast::<AXUIElement>().ok()
}

fn elements_attr(element: &AXUIElement, name: &str) -> Vec<CFRetained<AXUIElement>> {
    let Some(value) = copy_attr(element, name) else {
        return Vec::new();
    };
    let Ok(array) = value.downcast::<CFArray>() else {
        return Vec::new();
    };
    let array: CFRetained<CFArray<CFType>> =
        unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(array) };
    array
        .iter()
        .filter_map(|item| item.downcast::<AXUIElement>().ok())
        .collect()
}

fn point_attr(element: &AXUIElement, name: &str) -> Option<CGPoint> {
    let value = copy_attr(element, name)?.downcast::<AXValue>().ok()?;
    let mut point = CGPoint::ZERO;
    let ok = unsafe {
        value.value(
            AXValueType::CGPoint,
            NonNull::new(&mut point as *mut CGPoint as *mut c_void)?,
        )
    };
    ok.then_some(point)
}

fn size_attr(element: &AXUIElement, name: &str) -> Option<CGSize> {
    let value = copy_attr(element, name)?.downcast::<AXValue>().ok()?;
    let mut size = CGSize::ZERO;
    let ok = unsafe {
        value.value(
            AXValueType::CGSize,
            NonNull::new(&mut size as *mut CGSize as *mut c_void)?,
        )
    };
    ok.then_some(size)
}

pub fn frame_of(element: &AXUIElement) -> Option<Rect> {
    let p = point_attr(element, "AXPosition")?;
    let s = size_attr(element, "AXSize")?;
    if s.width <= 0.0 || s.height <= 0.0 {
        return None;
    }
    Some(Rect::new(p.x, p.y, s.width, s.height))
}

fn action_names(element: &AXUIElement) -> Vec<String> {
    let mut names: *const CFArray = ptr::null();
    let Some(slot) = NonNull::new(&mut names as *mut *const CFArray) else {
        return Vec::new();
    };
    let err = unsafe { element.copy_action_names(slot) };
    if err != AXError::Success || names.is_null() {
        return Vec::new();
    }
    let Some(ptr) = NonNull::new(names as *mut CFArray) else {
        return Vec::new();
    };
    let array = unsafe { CFRetained::from_raw(ptr) };
    let array: CFRetained<CFArray<CFType>> =
        unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(array) };
    array
        .iter()
        .filter_map(|item| item.downcast::<CFString>().ok().map(|s| s.to_string()))
        .collect()
}

fn is_settable(element: &AXUIElement, name: &str) -> bool {
    let attr = CFString::from_str(name);
    let mut settable: u8 = 0;
    let Some(slot) = NonNull::new(&mut settable) else {
        return false;
    };
    let err = unsafe { element.is_attribute_settable(&attr, slot) };
    err == AXError::Success && settable != 0
}

pub fn app_element(pid: i32) -> CFRetained<AXUIElement> {
    let app = unsafe { AXUIElement::new_application(pid) };
    let _ = unsafe { app.set_messaging_timeout(AX_TIMEOUT_SECONDS) };
    app
}

fn focused_window_element(app: &AXUIElement) -> Option<CFRetained<AXUIElement>> {
    element_attr(app, "AXFocusedWindow")
        .or_else(|| element_attr(app, "AXMainWindow"))
        .or_else(|| elements_attr(app, "AXWindows").into_iter().next())
}

/// Frame of the app's focused window in top-left screen coordinates.
pub fn focused_window_frame(pid: i32) -> Option<Rect> {
    let app = app_element(pid);
    let win = focused_window_element(&app)?;
    frame_of(&win)
}

/// Current topmost focused window identity for `pid`, combining the AX
/// focused-window frame with CGWindowList's window number.
pub fn current_window_ref(pid: i32) -> Option<WindowRef> {
    if let Some(frame) = focused_window_frame(pid) {
        if let Some(w) = window_ref_for_ax_frame(pid, frame) {
            return Some(w);
        }
    }
    crate::workspace::front_window_for_pid(pid).map(|w| w.as_window_ref())
}

/// Pick the CG window that belongs to the app's focused AX window. Used before
/// a vision request; the window number makes `screencapture -l` capture only
/// that window.
pub fn focused_window_info(pid: i32) -> Option<WindowInfo> {
    let frame = focused_window_frame(pid)?;
    crate::workspace::window_for_ax_frame(pid, frame)
}

fn is_text_role(role: &str) -> bool {
    matches!(
        role,
        "AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox"
    )
}

fn is_click_role(role: &str) -> bool {
    matches!(
        role,
        "AXButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXMenuButton"
            | "AXLink"
            | "AXDisclosureTriangle"
            | "AXToolbarButton"
            | "AXColorWell"
            | "AXTab"
    )
}

fn candidate_from_element(
    element: &CFRetained<AXUIElement>,
    forced_focused: Option<bool>,
) -> Option<AxCandidate> {
    let role = string_attr(element, "AXRole");
    if role.is_empty() {
        return None;
    }
    let frame = frame_of(element)?;
    let enabled = bool_attr(element, "AXEnabled").unwrap_or(true);
    let focused_attr = bool_attr(element, "AXFocused").unwrap_or(false);
    let focused = forced_focused.unwrap_or(focused_attr);
    let editable = is_text_role(&role) && is_settable(element, "AXValue");
    let actions = if is_click_role(&role) {
        action_names(element)
    } else {
        Vec::new()
    };
    let info = ElementInfo {
        role: role.clone(),
        title: string_attr(element, "AXTitle"),
        description: string_attr(element, "AXDescription"),
        identifier: string_attr(element, "AXIdentifier"),
        enabled,
        focused,
        editable,
        frame,
        actions,
    };
    Some(AxCandidate {
        element: element.clone(),
        info,
    })
}

/// Snapshot the focused window of `pid`. This reads the accessibility tree
/// only; it takes no screenshot.
pub fn snapshot_focused_window(pid: i32) -> AxSnapshot {
    let app = app_element(pid);
    let Some(win) = focused_window_element(&app) else {
        return AxSnapshot {
            pid,
            window: None,
            candidates: Vec::new(),
        };
    };
    let window_frame = frame_of(&win).unwrap_or_default();
    let window = window_ref_for_ax_frame(pid, window_frame);

    let mut candidates: Vec<AxCandidate> = Vec::new();
    let mut nodes_seen = 0usize;
    collect_children(&win, 0, &window_frame, &mut nodes_seen, &mut candidates);

    // The editable field editor reported by AXFocusedUIElement is not always a
    // child of the window tree. Add it as the single focused text candidate if
    // the tree did not already provide one at the same frame.
    if let Some(focused_el) = element_attr(&app, "AXFocusedUIElement") {
        if let Some(c) = candidate_from_element(&focused_el, Some(true)) {
            if is_text_role(&c.info.role) && c.info.editable {
                let duplicate = candidates.iter().any(|existing| {
                    existing.info.focused
                        && is_text_role(&existing.info.role)
                        && existing.info.frame.approx_eq(&c.info.frame, 2.0)
                });
                if !duplicate {
                    candidates.insert(0, c);
                }
            }
        }
    }

    AxSnapshot {
        pid,
        window,
        candidates,
    }
}

fn collect_children(
    element: &CFRetained<AXUIElement>,
    depth: usize,
    window_frame: &Rect,
    nodes_seen: &mut usize,
    out: &mut Vec<AxCandidate>,
) {
    if depth > MAX_DEPTH || *nodes_seen >= MAX_NODES {
        return;
    }
    *nodes_seen += 1;
    if let Some(c) = candidate_from_element(element, None) {
        // Keep controls that are at least partly inside the focused window.
        let visible = c.info.frame.intersection(window_frame).is_some();
        if visible {
            out.push(c);
        }
    }
    for child in elements_attr(element, "AXChildren") {
        if *nodes_seen >= MAX_NODES {
            break;
        }
        collect_children(&child, depth + 1, window_frame, nodes_seen, out);
    }
}

/// Re-read an element written during preview. It must still exist and have
/// the same role and (approximately) the same frame.
pub fn verify_element_unchanged(
    element: &AXUIElement,
    role: &str,
    frame: &Rect,
    tolerance: f64,
) -> bool {
    let now_role = string_attr(element, "AXRole");
    if now_role != role {
        return false;
    }
    match frame_of(element) {
        Some(now) => now.approx_eq(frame, tolerance),
        None => false,
    }
}

pub fn element_eq(a: &AXUIElement, b: &AXUIElement) -> bool {
    let a: &CFType = a.as_ref();
    let b: &CFType = b.as_ref();
    a == b
}

pub fn press(element: &AXUIElement) -> Result<(), String> {
    let action = CFString::from_static_str("AXPress");
    let err = unsafe { element.perform_action(&action) };
    if err == AXError::Success {
        Ok(())
    } else {
        Err(format!("AXPress failed (AXError {})", err.0))
    }
}

pub fn focus(element: &AXUIElement) -> Result<(), String> {
    let attr = CFString::from_static_str("AXFocused");
    let value = CFBoolean::new(true);
    let err = unsafe { element.set_attribute_value(&attr, value.as_ref()) };
    if err == AXError::Success {
        Ok(())
    } else {
        Err(format!("AXFocused=true failed (AXError {})", err.0))
    }
}

pub fn set_text_value(element: &AXUIElement, text: &str) -> Result<(), String> {
    let attr = CFString::from_static_str("AXValue");
    let value = CFString::from_str(text);
    let err = unsafe { element.set_attribute_value(&attr, value.as_ref()) };
    if err == AXError::Success {
        Ok(())
    } else {
        Err(format!("AXValue write failed (AXError {})", err.0))
    }
}

/// Re-export for callers that need to check whether an element still resolves.
pub fn element_role(element: &AXUIElement) -> String {
    string_attr(element, "AXRole")
}
