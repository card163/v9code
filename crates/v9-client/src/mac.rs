//! macOS: the window's close / minimise / zoom buttons sit at the top left of a 28pt title bar.
//! The app draws its own 44pt top strip there, so the buttons are moved to its middle line.

use objc2_app_kit::{NSView, NSWindowButton};
use objc2_foundation::NSPoint;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Centres the window buttons on a top strip `strip` points tall. Cheap to call every frame: it
/// only touches the window when something is off (the system resets them on resize).
pub fn place_window_buttons(frame: &eframe::Frame, strip: f64) {
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    // SAFETY: the handle comes from the live window of this frame, used on the main (UI) thread.
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else { return };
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
