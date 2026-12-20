//! The menu bar at the top of a Mac's screen. Each item runs one of Tern's commands.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{NSObject, NSString};

/// A title, a command and its shortcut. A capital letter needs Shift, "~" Option and "^" Control.
/// A command that starts with "key:" types that key with Command held.
type Item = (&'static str, &'static str, &'static str);
const LINE: Item = ("", "", "");

/// The first one is named after the app. History, Bookmarks, Tabs and Spaces end with a list.
pub const MENUS: &[(&str, &[Item])] = &[
    ("Tern", &[
        ("About Tern", "open-settings:about-tern", ""), LINE,
        ("Settings...", "settings", ","), ("Privacy and Shield...", "open-settings:privacy-shield", ""), ("Extensions...", "open-settings:extensions", ""), LINE,
    ]),
    ("File", &[
        ("New tab", "new-tab", "t"), ("Open address...", "address", "l"), ("Search or run a command...", "command-bar", "k"), LINE,
        ("Close tab", "close-tab", "w"), ("Reopen closed tab", "reopen-tab", "T"), LINE,
        ("Import from another browser...", "open-settings:general", ""), ("Print...", "print", "p"),
    ]),
    ("Edit", &[
        ("Undo", "key:z", "z"), ("Redo", "key:Z", "Z"), LINE,
        ("Cut", "key:x", "x"), ("Copy", "key:c", "c"), ("Paste", "key:v", "v"), ("Select all", "key:a", "a"), LINE,
        ("Copy page address", "copy-address", "~c"), LINE,
        ("Find in page...", "find", "f"), ("Find next", "find-next", "g"), ("Find previous", "find-previous", "G"),
    ]),
    ("View", &[
        ("Reload", "reload", "r"), ("Reload without the cache", "hard-reload", "R"), LINE,
        ("Zoom in", "zoom-in", "+"), ("Zoom out", "zoom-out", "-"), ("Actual size", "zoom-reset", "0"), LINE,
        ("Change sidebar size", "minimize-sidebar", "b"), ("Hide or show sidebar", "sidebar", "S"), ("Split view", "split", "\\"), ("Vertical or horizontal tabs", "layout", ""), ("Light or dark", "theme", ""), LINE,
        ("Full screen", "full-screen", "^f"), LINE,
        ("View source", "view-source", "u"), ("Developer tools", "dev-tools", "~i"),
    ]),
    ("History", &[
        ("Show all history", "history", "y"), ("Back", "back", "["), ("Forward", "forward", "]"), ("Reopen closed tab", "reopen-tab", "T"), LINE,
        ("Clear browsing data...", "open-settings:privacy-shield", ""), LINE,
    ]),
    ("Bookmarks", &[
        ("Show all bookmarks", "bookmarks", "~b"), ("Bookmark this page", "bookmark", "d"), ("Add a bookmark...", "add-bookmark", ""), LINE,
        ("Pin this site", "pin", "~p"), ("Edit pinned sites...", "open-settings:general", ""), LINE,
    ]),
    ("Tabs", &[("Next tab", "next-tab", "}"), ("Previous tab", "previous-tab", "{"), LINE]),
    ("Spaces", &[("New Space...", "new-space", ""), ("Edit Spaces...", "open-settings:tabs-spaces", ""), LINE]),
    ("Tools", &[("Downloads", "toggle-downloads", "j"), ("Extensions", "extensions", ""), ("Pause or resume Shield on this site", "toggle-shield", "")]),
    ("Window", &[("Minimize", "minimize-window", "m")]),
];

/// On the items that are made again each time their menu opens.
const LISTED: isize = 1;

type Run = Box<dyn Fn(&str)>;
/// Gives the titles and commands at the end of a menu.
type List = Box<dyn Fn(&str) -> Vec<(String, String)>>;

pub struct Handlers {
    run: Run,
    list: List,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Handlers]
    struct Target;

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            if let Some(command) = item.representedObject().and_then(|o| o.downcast::<NSString>().ok()) {
                (self.ivars().run)(&command.to_string());
            }
        }

        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            while let Some(old) = menu.itemWithTag(LISTED) {
                menu.removeItem(&old);
            }
            for (title, command) in (self.ivars().list)(&menu.title().to_string()) {
                let item = self.item(&title, &command, "");
                item.setTag(LISTED);
                menu.addItem(&item);
            }
        }
    }
);

define_class!(
    // Pages get their keys first and Tern handles what they leave, so most shortcuts are only
    // shown here. The system's own, such as Hide and Quit, are in the first menu.
    #[unsafe(super(NSMenu))]
    #[thread_kind = MainThreadOnly]
    #[name = "TernMenuBar"]
    struct Bar;

    impl Bar {
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            self.itemAtIndex(0).and_then(|i| i.submenu()).is_some_and(|m| m.performKeyEquivalent(event))
        }
    }
);

fn plain(mtm: MainThreadMarker, title: &str, action: Option<Sel>, key: &str) -> Retained<NSMenuItem> {
    let letter = key.trim_start_matches(['~', '^']);
    // SAFETY: the actions are ones NSApplication or `Target` has.
    let item = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), action, &NSString::from_str(letter)) };
    let mut held = NSEventModifierFlags::Command;
    held.set(NSEventModifierFlags::Option, key.starts_with('~'));
    held.set(NSEventModifierFlags::Control, key.starts_with('^'));
    item.setKeyEquivalentModifierMask(held);
    item
}

impl Target {
    fn item(&self, title: &str, command: &str, key: &str) -> Retained<NSMenuItem> {
        if title.is_empty() {
            return NSMenuItem::separatorItem(self.mtm());
        }
        let item = plain(self.mtm(), title, Some(sel!(choose:)), key);
        // SAFETY: `install` keeps the target for as long as Tern runs, and `choose:` expects a string.
        unsafe {
            item.setTarget(Some(self));
            item.setRepresentedObject(Some(&NSString::from_str(command)));
        }
        item
    }
}

/// Whether this is the menu bar of `install`.
pub fn is_ours(menu: &NSMenu) -> bool {
    menu.downcast_ref::<Bar>().is_some()
}

/// Puts the menus on the screen.
pub fn install(run: impl Fn(&str) + 'static, list: impl Fn(&str) -> Vec<(String, String)> + 'static) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let target = Target::alloc(mtm).set_ivars(Handlers { run: Box::new(run), list: Box::new(list) });
    // SAFETY: plain initializers of the classes above.
    let (target, bar): (Retained<Target>, Retained<Bar>) = unsafe { (msg_send![super(target), init], msg_send![super(Bar::alloc(mtm).set_ivars(())), init]) };
    for (title, items) in MENUS {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        for (title, command, key) in *items {
            menu.addItem(&target.item(title, command, key));
        }
        match *title {
            "Tern" => {
                menu.addItem(&plain(mtm, "Hide Tern", Some(sel!(hide:)), "h"));
                menu.addItem(&plain(mtm, "Hide others", Some(sel!(hideOtherApplications:)), "~h"));
                menu.addItem(&plain(mtm, "Show all", Some(sel!(unhideAllApplications:)), ""));
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                menu.addItem(&plain(mtm, "Quit Tern", Some(sel!(terminate:)), "q"));
            }
            // SAFETY: the target answers `menuNeedsUpdate:`, the only thing asked of it here.
            "History" | "Bookmarks" | "Tabs" | "Spaces" => unsafe {
                let _: () = msg_send![&*menu, setDelegate: &*target];
            },
            _ => {}
        }
        let holder = plain(mtm, title, None, "");
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
    }
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&bar));
    // The menus do not keep it themselves.
    std::mem::forget::<Retained<AnyObject>>(target.into_super().into_super());
}
