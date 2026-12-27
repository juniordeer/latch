use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::NSString;

pub fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// Every Objective-C object pointer is layout-compatible with `AnyObject`.
/// Used only to pass `self` as a target/action object to AppKit controls.
pub fn any_object<T>(obj: &T) -> &AnyObject {
    unsafe { &*(obj as *const T as *const AnyObject) }
}

pub fn modal_button(index: usize) -> isize {
    objc2_app_kit::NSAlertFirstButtonReturn + index as isize
}
