//! Chromium needs an `NSApplication` that can say whether it is handling an event.

use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
use objc2::{DefinedClass, class, define_class, extern_methods, msg_send, rc::Retained, runtime::{AnyObject, Bool}, sel};
use objc2_foundation::NSString;
use objc2_app_kit::{NSApplication, NSEvent, NSMenu, NSWindow};
use std::cell::Cell;

#[derive(Default)]
pub struct Ivars {
    handling: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSApplication))]
    #[ivars = Ivars]
    struct TernApplication;

    impl TernApplication {
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            let before = self.ivars().handling.replace(true);
            let _: () = unsafe { msg_send![super(self), sendEvent: event] };
            self.ivars().handling.set(before);
        }

        // Slint puts its own menu bar back each time the window gets the focus.
        #[unsafe(method(setMainMenu:))]
        fn set_main_menu(&self, menu: Option<&NSMenu>) {
            if menu.is_some_and(crate::menus::is_ours) {
                let _: () = unsafe { msg_send![super(self), setMainMenu: menu] };
            }
        }

        // Links from other apps, and web pages opened from Finder.
        #[unsafe(method(openLink:withReply:))]
        fn open_link(&self, event: &AnyObject, _reply: &AnyObject) {
            let links: Vec<String> = unsafe {
                let Some(direct): Option<Retained<AnyObject>> = msg_send![event, paramDescriptorForKeyword: DIRECT] else { return };
                let id: u32 = msg_send![event, eventID];
                if id == GET_URL {
                    let text: Option<Retained<NSString>> = msg_send![&*direct, stringValue];
                    text.map(|t| t.to_string()).into_iter().collect()
                } else {
                    let count: isize = msg_send![&*direct, numberOfItems];
                    (1..=count).filter_map(|i| {
                        let item: Option<Retained<AnyObject>> = msg_send![&*direct, descriptorAtIndex: i];
                        let url: Option<Retained<AnyObject>> = msg_send![&*item?, fileURLValue];
                        let text: Option<Retained<NSString>> = msg_send![&*url?, absoluteString];
                        text.map(|t| t.to_string())
                    }).collect()
                }
            };
            for link in links {
                crate::engine::send(crate::engine::Event::OpenLink(link));
            }
            let _: () = unsafe { msg_send![self, activateIgnoringOtherApps: true] };
        }

        // The default ends the process on the spot, before Chromium can save cookies.
        #[unsafe(method(terminate:))]
        fn terminate(&self, _sender: Option<&AnyObject>) {
            let _ = slint::quit_event_loop();
        }
    }

    unsafe impl CrAppProtocol for TernApplication {
        #[unsafe(method(isHandlingSendEvent))]
        unsafe fn is_handling_send_event(&self) -> Bool {
            Bool::new(self.ivars().handling.get())
        }
    }

    unsafe impl CrAppControlProtocol for TernApplication {
        #[unsafe(method(setHandlingSendEvent:))]
        unsafe fn set_handling_send_event(&self, handling: Bool) {
            self.ivars().handling.set(handling.as_bool());
        }
    }

    unsafe impl CefAppProtocol for TernApplication {}
);

impl TernApplication {
    extern_methods! {
        #[unsafe(method(sharedApplication))]
        fn shared() -> Retained<Self>;
    }
}

const DIRECT: u32 = u32::from_be_bytes(*b"----");
const GET_URL: u32 = u32::from_be_bytes(*b"GURL");

/// Must run before anything else asks for the shared application.
pub fn create_application() {
    let _ = TernApplication::shared();
    listen_for_links();
}

/// Before the app starts, so the link that starts Tern arrives too, and again once it runs,
/// because starting puts the system's own handler for files back.
pub fn listen_for_links() {
    let app = TernApplication::shared();
    unsafe {
        let events: Retained<AnyObject> = msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
        for (kind, id) in [(*b"GURL", *b"GURL"), (*b"aevt", *b"odoc")] {
            let _: () = msg_send![&*events, setEventHandler: &*app, andSelector: sel!(openLink:withReply:), forEventClass: u32::from_be_bytes(kind), andEventID: u32::from_be_bytes(id)];
        }
    }
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSSetDefaultHandlerForURLScheme(scheme: &NSString, bundle: &NSString) -> i32;
    fn LSCopyDefaultHandlerForURLScheme(scheme: &NSString) -> *mut NSString;
}

fn bundle() -> Option<Retained<NSString>> {
    unsafe {
        let main: Retained<AnyObject> = msg_send![class!(NSBundle), mainBundle];
        msg_send![&*main, bundleIdentifier]
    }
}

/// Asks macOS to send web links to Tern. macOS asks the person first.
pub fn make_default_browser() {
    let Some(me) = bundle() else { return };
    for scheme in ["http", "https"] {
        unsafe { LSSetDefaultHandlerForURLScheme(&NSString::from_str(scheme), &me) };
    }
}

pub fn is_default_browser() -> bool {
    let Some(me) = bundle() else { return false };
    // SAFETY: a Copy function hands over a string we now own, or null.
    let now = unsafe { Retained::from_raw(LSCopyDefaultHandlerForURLScheme(&NSString::from_str("http"))) };
    now.is_some_and(|now| now.to_string().eq_ignore_ascii_case(&me.to_string()))
}

/// Hides the window this view is in for good.
pub fn make_invisible(view: *mut std::ffi::c_void) {
    // SAFETY: Chromium gives the view of a window that is still open, or null.
    unsafe {
        let Some(view) = view.cast::<AnyObject>().as_ref() else { return };
        let window: Option<Retained<AnyObject>> = msg_send![view, window];
        if let Some(window) = window {
            let _: () = msg_send![&*window, setAlphaValue: 0.0f64];
            let _: () = msg_send![&*window, setIgnoresMouseEvents: true];
        }
    }
}

/// Shows the window of the first view in the place of the second one's.
pub fn cover(view: *mut std::ffi::c_void, over: *mut std::ffi::c_void) {
    // SAFETY: both are views of windows that are still open, or null.
    unsafe {
        let window = |view: *mut std::ffi::c_void| -> Option<Retained<NSWindow>> { msg_send![view.cast::<AnyObject>().as_ref()?, window] };
        if let (Some(window), Some(over)) = (window(view), window(over)) {
            window.setFrame_display(over.frame(), false);
            window.orderFront(None);
        }
    }
}

/// Takes the window of this view off the screen, if it is on it.
pub fn order_out(view: *mut std::ffi::c_void) {
    // SAFETY: Chromium gives the view of a window that is still open, or null.
    unsafe {
        let Some(view) = view.cast::<AnyObject>().as_ref() else { return };
        let window: Option<Retained<NSWindow>> = msg_send![view, window];
        if let Some(window) = window.filter(|w| w.isVisible()) {
            window.orderOut(None);
        }
    }
}

/// Chromium draws the title of a dialog under the title bar, which hides it unless it is
/// see-through. Only dialogs of Chromium have a bar like that.
pub fn clear_title_bars() {
    let Some(mtm) = objc2::MainThreadMarker::new() else { return };
    for window in NSApplication::sharedApplication(mtm).windows() {
        if !window.titlebarAppearsTransparent() && window.class().name() == c"NativeWidgetMacNSWindow" && window.styleMask().contains(objc2_app_kit::NSWindowStyleMask::FullSizeContentView) {
            window.setTitlebarAppearsTransparent(true);
            window.setTitleVisibility(objc2_app_kit::NSWindowTitleVisibility::Hidden);
        }
    }
}

/// Makes Chromium's scrollbars, the menus and the system's dialogs light (1), dark (2) or like
/// the rest of the system. Sites are told too.
pub fn set_appearance(mode: i32) {
    use objc2_app_kit::{NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua};
    let Some(mtm) = objc2::MainThreadMarker::new() else { return };
    // SAFETY: constants of AppKit.
    let name = match mode {
        1 => Some(unsafe { NSAppearanceNameAqua }),
        2 => Some(unsafe { NSAppearanceNameDarkAqua }),
        _ => None,
    };
    NSApplication::sharedApplication(mtm).setAppearance(name.and_then(NSAppearance::appearanceNamed).as_deref());
}

/// Whether the scrolling going on now comes from a trackpad, or a mouse like one.
pub fn scrolls_smoothly() -> bool {
    let Some(mtm) = objc2::MainThreadMarker::new() else { return false };
    let event = NSApplication::sharedApplication(mtm).currentEvent();
    event.is_some_and(|e| e.r#type() == objc2_app_kit::NSEventType::ScrollWheel && e.hasPreciseScrollingDeltas())
}

/// What the key going down now types when Option is not held.
pub fn key_without_option() -> Option<char> {
    let app = NSApplication::sharedApplication(objc2::MainThreadMarker::new()?);
    let event = app.currentEvent().filter(|e| e.r#type() == objc2_app_kit::NSEventType::KeyDown)?;
    // SAFETY: the event is a key going down, the only kind this may be asked of.
    let text: Option<Retained<AnyObject>> = unsafe { msg_send![&*event, charactersIgnoringModifiers] };
    // SAFETY: it is an NSString, and its bytes are copied before it goes away.
    let bytes: *const std::ffi::c_char = unsafe { msg_send![&*text?, UTF8String] };
    (!bytes.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(bytes) }.to_string_lossy().chars().next()).flatten()
}

/// Lets someone pick a folder.
pub fn choose_folder() -> Option<String> {
    // SAFETY: plain calls on a panel that lives until the end of this function. The path is copied.
    unsafe {
        let panel: Retained<AnyObject> = msg_send![objc2::class!(NSOpenPanel), openPanel];
        let _: () = msg_send![&*panel, setCanChooseFiles: false];
        let _: () = msg_send![&*panel, setCanChooseDirectories: true];
        let chosen: isize = msg_send![&*panel, runModal];
        let url: Option<Retained<AnyObject>> = msg_send![&*panel, URL];
        let path: *const std::ffi::c_char = msg_send![&*url.filter(|_| chosen == 1)?, fileSystemRepresentation];
        (!path.is_null()).then(|| std::ffi::CStr::from_ptr(path).to_string_lossy().into_owned())
    }
}
