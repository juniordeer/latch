//! Synthetic mouse and scroll events. Used for the two operations that the
//! Accessibility API does not perform directly: scrolling a located AXScrollArea
//! and clicking a coordinate returned by the optional vision fallback.

use latch_core::Point;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGEvent, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGEventType, CGMouseButton,
    CGScrollEventUnit,
};
use std::thread;
use std::time::Duration;

fn source() -> Option<objc2_core_foundation::CFRetained<CGEventSource>> {
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
}

fn post_mouse_move(source: Option<&CGEventSource>, point: Point) {
    let pos = CGPoint::new(point.x, point.y);
    if let Some(event) =
        CGEvent::new_mouse_event(source, CGEventType::MouseMoved, pos, CGMouseButton::Left)
    {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    thread::sleep(Duration::from_millis(15));
}

/// Post a left click at top-left global screen coordinates.
pub fn click_at(point: Point) -> Result<(), String> {
    let src = source();
    let pos = CGPoint::new(point.x, point.y);
    post_mouse_move(src.as_deref(), point);
    let down = CGEvent::new_mouse_event(
        src.as_deref(),
        CGEventType::LeftMouseDown,
        pos,
        CGMouseButton::Left,
    )
    .ok_or_else(|| "could not create mouse-down event".to_string())?;
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&down));
    thread::sleep(Duration::from_millis(35));
    let up = CGEvent::new_mouse_event(
        src.as_deref(),
        CGEventType::LeftMouseUp,
        pos,
        CGMouseButton::Left,
    )
    .ok_or_else(|| "could not create mouse-up event".to_string())?;
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&up));
    Ok(())
}

/// Post a line-based scroll wheel event at `point`. `delta` follows the
/// CoreGraphics convention used by `ScrollDirection::wheel_delta`:
/// positive scrolls up, negative scrolls down.
pub fn scroll_at(point: Point, delta: i32) -> Result<(), String> {
    let src = source();
    post_mouse_move(src.as_deref(), point);
    let event =
        CGEvent::new_scroll_wheel_event2(src.as_deref(), CGScrollEventUnit::Line, 1, delta, 0, 0)
            .ok_or_else(|| "could not create scroll event".to_string())?;
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    Ok(())
}
