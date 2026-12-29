//! macOS: the window's close / minimise / zoom buttons sit at the top left of a 28pt title bar.
//! The app draws its own 44pt top strip there, so the buttons are moved to its middle line.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, MainThreadOnly};
use objc2_app_kit::{NSView, NSWindow, NSWindowButton, NSWindowStyleMask};
use objc2_foundation::{MainThreadMarker, NSObject, NSPoint, NSRect, NSSize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Centres the window buttons on a top strip `strip` points tall. Cheap to call every frame: it
/// only touches the window when something is off (the system resets them on resize).
pub fn place_window_buttons(frame: &eframe::Frame, strip: f64) {
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    // SAFETY: the handle comes from the live window of this frame, used on the main (UI) thread.
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else { return };
    // in native full screen the system hides and manages the title bar itself: leave it alone
    if window.styleMask().contains(objc2_app_kit::NSWindowStyleMask::FullScreen) {
        return;
    }
    hook_zoom_button(&window);
    let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton) else { return };
    // SAFETY: plain view-hierarchy lookups on live views, on the main thread.
    let Some(bar) = (unsafe { close.superview() }) else { return };
    let Some(container) = (unsafe { bar.superview() }) else { return };
    // the title bar container is taller, glued to the top of the window
    let top = window.frame().size.height;
    let mut f = container.frame();
    if (f.size.height - strip).abs() > 0.5 || (f.origin.y - (top - strip)).abs() > 0.5 {
        f.size.height = strip;
        f.origin.y = top - strip;
        container.setFrame(f);
    }
    for kind in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(b) = window.standardWindowButton(kind) {
            let bf = b.frame();
            let y = (bar.frame().size.height - bf.size.height) / 2.0;
            if (bf.origin.y - y).abs() > 0.5 {
                b.setFrameOrigin(NSPoint::new(bf.origin.x, y));
            }
        }
    }
}

/// Set by a double click on the top strip; the next frame zooms the window.
pub static ZOOM_REQUEST: AtomicBool = AtomicBool::new(false);
static RESTORE: Mutex<Option<(f64, f64, f64, f64)>> = Mutex::new(None);
static HOOKED: AtomicBool = AtomicBool::new(false);

define_class!(
    /// Target of the green window button: zooms without the system animation.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "V9ZoomTarget"]
    struct ZoomTarget;

    impl ZoomTarget {
        #[unsafe(method(zoomWindow:))]
        fn zoom_window(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let window: Option<Retained<NSWindow>> = unsafe { msg_send![sender, window] };
            if let Some(window) = window {
                // the green button also leaves native full screen, as it always did
                if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
                    window.toggleFullScreen(None);
                } else {
                    toggle(&window);
                }
            }
        }
    }
);

/// Sends the green button to ZoomTarget instead of the system's full screen / animated zoom.
fn hook_zoom_button(window: &NSWindow) {
    if HOOKED.load(Ordering::Relaxed) {
        return;
    }
    let (Some(mtm), Some(button)) = (MainThreadMarker::new(), window.standardWindowButton(NSWindowButton::ZoomButton)) else { return };
    let target: Retained<ZoomTarget> = unsafe { msg_send![mtm.alloc::<ZoomTarget>(), init] };
    unsafe {
        button.setTarget(Some(&target));
        button.setAction(Some(sel!(zoomWindow:)));
    }
    // the button does not retain its target: keep it for the life of the app
    std::mem::forget(target);
    HOOKED.store(true, Ordering::Relaxed);
}

/// Zooms the window to the screen's usable area and back, without the system's frame animation:
/// while it runs the old picture is stretched over the new size until the app has redrawn.
pub fn toggle_zoom(frame: &eframe::Frame) {
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    // SAFETY: the handle comes from the live window of this frame, used on the main (UI) thread.
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else { return };
    toggle(&window);
}

fn toggle(window: &NSWindow) {
    let Some(screen) = window.screen() else { return };
    let full = screen.visibleFrame();
    let now = window.frame();
    let near = |a: f64, b: f64| (a - b).abs() < 2.0;
    let zoomed = near(now.origin.x, full.origin.x) && near(now.origin.y, full.origin.y) && near(now.size.width, full.size.width) && near(now.size.height, full.size.height);
    let mut saved = RESTORE.lock().unwrap();
    let target = if zoomed {
        match saved.take() {
            Some((x, y, w, h)) => NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)),
            None => return,
        }
    } else {
        *saved = Some((now.origin.x, now.origin.y, now.size.width, now.size.height));
        full
    };
    window.setFrame_display_animate(target, true, false);
}

/// Keeps macOS from putting this app to "App Nap" while the display is off or the window is covered: a napping
/// app answers its timers seconds late, and a phone trying to connect would wait for ever. The system may still
/// sleep when idle. Held for as long as the process lives.
pub fn stay_responsive() {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::Relaxed) {
        let reason = NSString::from_str("Answering the phone and the agents while the display is off");
        // the activity lasts as long as its token lives: it is kept for the life of the process
        std::mem::forget(NSProcessInfo::processInfo().beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, &reason));
    }
}


pub fn layout_browser(frame: &eframe::Frame, rect: Option<eframe::egui::Rect>, zoom: f32) {
    use std::ffi::{c_char, c_void};
    unsafe extern "C" {
        fn v9_web_layout(parent: *mut c_void, x: f64, y: f64, w: f64, h: f64, report: extern "C" fn(*const c_char));
    }
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    let r = rect.unwrap_or(eframe::egui::Rect::ZERO);
    let [x, y, width, height] = [r.left(), r.top(), r.width(), r.height()].map(|v| f64::from(v * zoom));
    // Called on the UI thread while the frame owns the host NSView.
    unsafe { v9_web_layout(h.ns_view.as_ptr(), x, y, width, height, crate::devices::native::url_changed) };
}
