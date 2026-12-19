//! macOS: routes the system "About" menu item to the in-app About page.

use super::{egui, tr};
use objc2::{define_class, sel, ClassType, MainThreadMarker};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSObject, NSString};
use std::cell::{Cell, RefCell};

thread_local! {
    static CONTEXT: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
    static OPEN: Cell<bool> = const { Cell::new(false) };
    static TITLE: Cell<&'static str> = const { Cell::new("") };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "V9AboutMenu"]
    struct AboutMenu;

    impl AboutMenu {
        #[unsafe(method(showV9About:))]
        fn show_about(_sender: &objc2::runtime::AnyObject) {
            OPEN.set(true);
            CONTEXT.with_borrow(|ctx| {
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
        }
    }
);

pub fn requested(ctx: &egui::Context) -> bool {
    let title = tr("About Us");
    if TITLE.get() != title {
        if let Some(mtm) = MainThreadMarker::new() {
            if let Some(item) = NSApplication::sharedApplication(mtm).mainMenu()
                .and_then(|bar| bar.itemAtIndex(0))
                .and_then(|app| app.submenu())
                .and_then(|menu| menu.itemAtIndex(0))
                .filter(|item| matches!(item.action(), Some(s) if s == sel!(orderFrontStandardAboutPanel:) || s == sel!(showV9About:)))
            {
                CONTEXT.set(Some(ctx.clone()));
                item.setTitle(&NSString::from_str(title));
                // The class lives for the process lifetime and implements this action.
                unsafe {
                    item.setTarget(Some(AboutMenu::class().as_ref()));
                    item.setAction(Some(sel!(showV9About:)));
                }
                TITLE.set(title);
            }
        }
    }
    OPEN.replace(false)
}
