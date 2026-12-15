//! Window queries and requests that need the operating system's own window
//! object.
//!
//! Made draws its own title bar (`made-app::window_chrome`). Most window
//! requests travel through egui viewport commands; two things cannot, and both
//! are macOS only. egui-winit refreshes the maximized state at runtime only
//! off macOS (it can deadlock there), so the app cannot compute "toggle
//! maximized" from the viewport info and asks AppKit to [`zoom`] instead, as
//! winit's own `set_maximized` does. And the strip must clear the traffic
//! lights by their measured extent ([`traffic_lights_extent`]), not by a
//! constant.

use raw_window_handle::HasWindowHandle;

/// Make the content view stop answering YES to `mouseDownCanMoveWindow` (see
/// the macOS implementation). Call once after the window exists; does nothing
/// off macOS.
pub fn keep_content_drags_in_the_app(window: &impl HasWindowHandle) {
    #[cfg(target_os = "macos")]
    macos::keep_content_drags_in_the_app(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// Zoom the window (maximize, or restore when already zoomed).
///
/// Only meaningful on macOS, where it schedules `NSWindow::zoom` on the main
/// run loop instead of calling it: `zoom` runs its frame animation before it
/// returns, so a call from inside an egui pass held that pass, and every frame,
/// for the whole animation (about 0.35–0.55 s) while AppKit stretched the last
/// frame to the growing window. From the run loop the animation resizes the
/// window the way the zoom button does, and eframe draws each step. It does
/// nothing on other platforms, off the main thread, or for a handle that is not
/// an AppKit view with a window.
pub fn zoom(window: &impl HasWindowHandle) {
    #[cfg(target_os = "macos")]
    macos::zoom(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// The traffic lights' horizontal extent in native points: from the window's
/// left edge to the zoom light's right edge plus the close light's left margin
/// again, which is what eframe's `WindowChromeMetrics` reports and equals
/// `L + span + L` once the lights are positioned with left margin `L`.
///
/// `None` off macOS, off the main thread, or when the window has no lights.
pub fn traffic_lights_extent(window: &impl HasWindowHandle) -> Option<f32> {
    #[cfg(target_os = "macos")]
    return macos::traffic_lights_extent(window);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        None
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSView, NSWindow, NSWindowButton};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// The window behind an AppKit handle, on the main thread only.
    fn ns_window(window: &impl HasWindowHandle) -> Option<objc2::rc::Retained<NSWindow>> {
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return None;
        };
        MainThreadMarker::new()?;
        // SAFETY: the AppKit handle comes from the live eframe window and the
        // call runs on the main thread (checked above). The view is only read
        // for the duration of this call, and `window()` returns a retained
        // reference, so nothing escapes it.
        unsafe {
            let view: &NSView = handle.ns_view.cast::<NSView>().as_ref();
            view.window()
        }
    }

    /// winit's `WinitView` does not override `mouseDownCanMoveWindow`, so it
    /// inherits NSView's answer, YES for a non-opaque view. Under a transparent
    /// title bar AppKit may then move the window natively on a drag that starts
    /// on the content (a tab drag, for one). Answer NO instead, once, from the
    /// view's own class when it does not implement the method itself: the app
    /// starts every window move through `performWindowDragWithEvent`
    /// (`ViewportCommand::StartDrag`), which does not depend on it.
    pub(super) fn keep_content_drags_in_the_app(window: &impl HasWindowHandle) {
        use objc2::ffi::class_addMethod;
        use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
        use objc2::sel;

        extern "C" fn no(_this: *mut AnyObject, _sel: Sel) -> Bool {
            Bool::NO
        }

        let Some(content) = ns_window(window).and_then(|window| window.contentView()) else {
            return;
        };
        let class: &AnyClass = content.class();
        let selector = sel!(mouseDownCanMoveWindow);
        let implementation = |class: &AnyClass| {
            class
                .instance_method(selector)
                .map(|method| method.implementation() as usize)
        };
        if implementation(class) != class.superclass().and_then(implementation) {
            return; // the class answers for itself
        }
        // `BOOL` encodes as `B` on arm64 and `c` on x86_64.
        let types = std::ffi::CString::new(format!("{}@:", <Bool as objc2::Encode>::ENCODING))
            .expect("an encoding has no NUL");
        // SAFETY: `no` has the `BOOL (id, SEL)` signature of the method, which
        // the type encoding `types` describes, and the class is a live class of
        // the window's own content view. Adding a method to a class that has
        // none of its own cannot replace an implementation.
        unsafe {
            class_addMethod(
                class as *const AnyClass as *mut AnyClass as *mut _,
                selector,
                std::mem::transmute::<
                    extern "C" fn(*mut AnyObject, Sel) -> Bool,
                    unsafe extern "C-unwind" fn(),
                >(no),
                types.as_ptr(),
            );
        }
    }

    pub(super) fn zoom(window: &impl HasWindowHandle) {
        use objc2::runtime::AnyObject;
        use objc2::{msg_send, sel};

        if let Some(ns_window) = ns_window(window) {
            let sender: Option<&AnyObject> = None;
            // SAFETY: `performSelector:withObject:afterDelay:` is NSObject's
            // `(SEL, id, NSTimeInterval) -> void`, called on the main thread
            // (checked by `ns_window`). It retains the window until the
            // request runs, and `zoom:` takes the nil sender.
            unsafe {
                let _: () = msg_send![
                    &*ns_window,
                    performSelector: sel!(zoom:),
                    withObject: sender,
                    afterDelay: 0.0_f64
                ];
            }
        }
    }

    pub(super) fn traffic_lights_extent(window: &impl HasWindowHandle) -> Option<f32> {
        let ns_window = ns_window(window)?;
        let close = ns_window.standardWindowButton(NSWindowButton::CloseButton)?;
        let zoom = ns_window.standardWindowButton(NSWindowButton::ZoomButton)?;
        let (close, zoom) = (close.frame(), zoom.frame());
        Some((zoom.origin.x + zoom.size.width + close.origin.x) as f32)
    }
}
