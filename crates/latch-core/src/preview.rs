//! Preview identity checks. These are pure so the "active window changed after
//! preview" rule can be tested without macOS.

use crate::geometry::Rect;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Tolerance in points when comparing a window frame before and after preview.
pub const WINDOW_FRAME_TOLERANCE: f64 = 2.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowRef {
    pub window_id: u64,
    pub frame: Rect,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowChange {
    NoPreview,
    DifferentApp { expected_pid: i32, actual_pid: i32 },
    WindowUnavailable,
    DifferentWindow { expected_id: u64, actual_id: u64 },
    WindowMoved { expected: String, actual: String },
}

impl fmt::Display for WindowChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WindowChange::NoPreview => write!(f, "no preview"),
            WindowChange::DifferentApp {
                expected_pid,
                actual_pid,
            } => write!(
                f,
                "frontmost app changed (expected pid {expected_pid}, got {actual_pid})"
            ),
            WindowChange::WindowUnavailable => write!(f, "target window is no longer available"),
            WindowChange::DifferentWindow {
                expected_id,
                actual_id,
            } => write!(
                f,
                "active window changed (expected window {expected_id}, got {actual_id})"
            ),
            WindowChange::WindowMoved { expected, actual } => {
                write!(f, "target window moved or resized ({expected} -> {actual})")
            }
        }
    }
}

/// Returns `None` if the same app and same window (with the same frame) are
/// still active, otherwise the reason the pending preview must be cancelled.
pub fn check_window_unchanged(
    expected_pid: i32,
    expected_window: &WindowRef,
    current_frontmost_pid: i32,
    current_window: Option<&WindowRef>,
) -> Option<WindowChange> {
    if current_frontmost_pid != expected_pid {
        return Some(WindowChange::DifferentApp {
            expected_pid,
            actual_pid: current_frontmost_pid,
        });
    }
    let Some(current) = current_window else {
        return Some(WindowChange::WindowUnavailable);
    };
    if current.window_id != expected_window.window_id {
        return Some(WindowChange::DifferentWindow {
            expected_id: expected_window.window_id,
            actual_id: current.window_id,
        });
    }
    if !current
        .frame
        .approx_eq(&expected_window.frame, WINDOW_FRAME_TOLERANCE)
    {
        return Some(WindowChange::WindowMoved {
            expected: format_rect(&expected_window.frame),
            actual: format_rect(&current.frame),
        });
    }
    None
}

pub fn format_rect(r: &Rect) -> String {
    format!("{:.0},{:.0} {:.0}x{:.0}", r.x, r.y, r.width, r.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win() -> WindowRef {
        WindowRef {
            window_id: 42,
            frame: Rect::new(100.0, 100.0, 900.0, 600.0),
            title: "DeskFixture".into(),
        }
    }

    #[test]
    fn same_app_same_window_is_unchanged() {
        let w = win();
        assert_eq!(check_window_unchanged(7, &w, 7, Some(&w)), None);
        let tiny_move = WindowRef {
            frame: Rect::new(101.0, 100.5, 900.0, 600.0),
            ..w.clone()
        };
        assert_eq!(check_window_unchanged(7, &w, 7, Some(&tiny_move)), None);
    }

    #[test]
    fn different_app_cancels() {
        let w = win();
        assert!(matches!(
            check_window_unchanged(7, &w, 8, Some(&w)),
            Some(WindowChange::DifferentApp { .. })
        ));
    }

    #[test]
    fn different_window_in_same_app_cancels() {
        let w = win();
        let other = WindowRef {
            window_id: 43,
            ..w.clone()
        };
        assert!(matches!(
            check_window_unchanged(7, &w, 7, Some(&other)),
            Some(WindowChange::DifferentWindow { .. })
        ));
    }

    #[test]
    fn moved_or_missing_window_cancels() {
        let w = win();
        let moved = WindowRef {
            frame: Rect::new(140.0, 100.0, 900.0, 600.0),
            ..w.clone()
        };
        assert!(matches!(
            check_window_unchanged(7, &w, 7, Some(&moved)),
            Some(WindowChange::WindowMoved { .. })
        ));
        assert_eq!(
            check_window_unchanged(7, &w, 7, None),
            Some(WindowChange::WindowUnavailable)
        );
    }
}
