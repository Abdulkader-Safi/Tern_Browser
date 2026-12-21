//! Tabs, Spaces and everything the buttons do.

use crate::{
    AppWindow, Browser as Ui, Choice, Dialog, Download, ExtensionItem, HistoryRow, Frame, Hit, IconSource, Icons, KeyNames, Overlay, PageKind, PageMenu, Question, Reading, Settings, ShieldCounts,
    SidebarMode, Site, Space, Tab as UiTab, Group as UiGroup, Theme,
    engine::{self, DownloadState, Event, TabId, View, input},
    extensions::{self, Extension},
    search, settings,
    shield::{self, Kind},
    store::{self, Page, Pin, SavedDownload, SavedSpace, Store, TabGroup, now},
};
use cef::{Browser, ImplAuthCallback, ImplBrowser, ImplBrowserHost, ImplCookieManager, ImplDownloadItemCallback, ImplFrame, ImplRequestContext, MouseButtonType, RequestContext};
use slint::{Color, ComponentHandle, Global, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, winit_030::WinitWindowAccessor};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

/// The sites a new profile starts with: name, address, color and icon. The icons come with
/// Tern, so no site hears from someone who has not opened it.
const PINNED: [(&str, &str, u32, &[u8]); 7] = [
    ("Mail", "https://mail.google.com/", 0xe5484d, include_bytes!("../assets/icons/mail.google.com.png")),
    ("Calendar", "https://calendar.google.com/", 0x2563eb, include_bytes!("../assets/icons/calendar.google.com.png")),
    ("Drive", "https://drive.google.com/", 0x0e7c66, include_bytes!("../assets/icons/drive.google.com.png")),
    ("Music", "https://open.spotify.com/", 0x1db954, include_bytes!("../assets/icons/open.spotify.com.png")),
    ("News", "https://www.bbc.com/news", 0x111318, include_bytes!("../assets/icons/bbc.com.png")),
    ("Maps", "https://www.openstreetmap.org/", 0x635bff, include_bytes!("../assets/icons/openstreetmap.org.png")),
    ("Weather", "https://www.yr.no/en", 0xf59e0b, include_bytes!("../assets/icons/yr.no.png")),
];
const TILE_COLORS: [u32; 8] = [0xe5484d, 0x2563eb, 0x0e7c66, 0x7c3aed, 0xb45309, 0x0f766e, 0xbe185d, 0x4a4f5c];
const SPACE_COLORS: [u32; 8] = [0xff5a36, 0x2563eb, 0x12a150, 0x8b5cf6, 0xf59e0b, 0xdb2777, 0x0f766e, 0x7c8291];
/// Chrome's tab group colours, in the order extensions know them by.
const GROUP_COLORS: [u32; 9] = [0x7c8291, 0x2563eb, 0xe5484d, 0xe0a800, 0x12a150, 0xdb2777, 0x8b5cf6, 0x0891b2, 0xf97316];
pub const GROUP_COLOR_NAMES: [&str; 9] = ["grey", "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange"];
/// How long a message at the bottom stays.
const NOTICE_TIME: Duration = Duration::from_secs(5);
const STOPPED: &str = "Stopped before it finished";
const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

const READ_PROGRESS: i32 = 1;
const TARGET: i32 = 5;
const CAPTURE: i32 = 6;
const PRESS_POPUP: i32 = 7;
/// The biggest popup an extension can have. The same as in Chrome.
const POPUP_SIZE: (f32, f32) = (800.0, 600.0);
/// How far down a long page the reader is. Short pages always give 0.
const PROGRESS_SCRIPT: &str = "(()=>{const d=document.scrollingElement,m=d?d.scrollHeight-innerHeight:0;return m>600&&document.body.textContent.length>4000?d.scrollTop/m:0})()";

struct Tab {
    id: TabId,
    kind: PageKind,
    url: String,
    title: String,
    icon: Option<Image>,
    loading: bool,
    back: bool,
    forward: bool,
    error: String,
    /// The error page offers to open the site without encryption.
    insecure: bool,
    /// An address on its way where the https is Tern's choice: it was http, or typed without either.
    upgraded: String,
    /// Trackers, ads, fingerprint scripts, banners.
    blocked: [i32; 4],
    last_used: u64,
    /// Was asked if it plays something, and goes to sleep unless it says yes.
    asked: bool,
    zoom: f64,
    view: Arc<View>,
    browser: Option<Browser>,
    /// Asked Chromium for a browser that has not arrived yet.
    creating: bool,
    /// Load even while in the background.
    eager: bool,
    shown: bool,
    /// The page at `url` is the one on screen, not one that is still on its way.
    opened: bool,
    /// What DevTools calls it, for extensions. Empty while we wait for the answer.
    target: Option<String>,
    /// Its `TabGroup`, 0 for none.
    group: u32,
}

struct SpaceTabs {
    name: String,
    tint: u32,
    /// Number of its cookie folder. The position in the list can change, this cannot.
    folder: usize,
    context: Option<RequestContext>,
    ready: bool,
    tabs: Vec<Tab>,
    groups: Vec<TabGroup>,
    active: TabId,
    /// `None` until Chromium has sent the list.
    extensions: Option<Vec<Extension>>,
    /// See `SavedSpace`.
    toolbar: Vec<String>,
    known: Vec<String>,
}

/// Where a press on an extension's button is. The same browser goes through all of these.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// On a page of the extension, to learn what its button does.
    Extension,
    /// Showing the popup.
    Popup,
    /// The button has no popup, so its background part was told.
    Told,
}

struct Capture {
    tab: TabId,
    origin: String,
    folder: usize,
    session: String,
    call: i64,
    format: String,
}

/// Scheme, host and port.
fn origin(url: &str) -> String {
    url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/")
}

/// What the person wants from an extension.
#[derive(Clone)]
enum Goal {
    Button,
    /// One of its shortcuts.
    Shortcut(String),
    /// The page for its side panel. The extension asked for this one itself.
    Panel(String),
}

/// The button of an extension was pressed, or something like it.
struct Press {
    id: String,
    goal: Goal,
    step: Step,
    tab: Tab,
    /// See `extensions::numbers`.
    numbers: Vec<i64>,
    worker: String,
    no_popup: bool,
}

#[derive(Clone)]
enum Action {
    Switch(usize, TabId),
    Open(String),
    Restore(String),
    Command(String),
    SettingsPage(String),
}

/// What a line in a right-click menu does.
#[derive(Clone)]
enum MenuAction {
    Nothing,
    /// One of Chromium's own commands.
    Page(i32),
    /// Something `App::command` knows.
    Command(&'static str),
    Open(String),
    OpenBehind(String),
    OpenInSplit(String),
    OpenInSpace(usize, String),
    Copy(String),
    /// Download an address, with the cookies of the page in this tab.
    Save(TabId, String),
    Inspect(TabId, i32, i32),
    Reload(TabId),
    Duplicate(TabId),
    Mute(TabId),
    Close(Vec<TabId>),
    /// Into the group with this id, or a new one.
    Group(Vec<TabId>, Option<u32>),
    Ungroup(Vec<TabId>),
    ToggleGroup(u32),
    MoveToSpace(TabId, usize),
    Edit(Editing),
    MovePin(usize, usize),
    RemovePin(usize),
    RemoveBookmark(String),
    ForgetPage(String),
    ForgetSite(String),
    /// Clears history from this time on.
    ForgetSince(u64),
}

/// What the dialog is about.
#[derive(Clone)]
enum Editing {
    NewPin { name: String, url: String },
    Pin(usize),
    NewBookmark,
    Bookmark(String),
    NewSpace,
    /// The site comes along, so a password cannot go to one that asked later.
    SignIn(TabId, String),
    Space(usize),
    DeleteSpace(usize),
    /// A tab group, by its id.
    Group(u32),
}

type MenuLine = (String, MenuAction);

struct DownloadEntry {
    id: i32,
    /// The tab it came from, or 0 after a restart.
    tab: TabId,
    path: PathBuf,
    status: String,
    progress: f32,
    state: DownloadState,
}

struct Pending {
    request: u64,
    tab: TabId,
    site: String,
    wants: String,
}

struct SignIn {
    tab: TabId,
    site: String,
    encrypted: bool,
    proxy: bool,
    answer: cef::AuthCallback,
}

pub struct State {
    profile: PathBuf,
    store: Store,
    dirty: bool,
    defaults: BTreeMap<String, i32>,
    spaces: Vec<SpaceTabs>,
    space: usize,
    pins: Vec<Pin>,
    editing: Option<Editing>,
    split: Option<TabId>,
    /// The side panel of an extension. It shows where a split view would, and is no tab.
    panel: Option<Tab>,
    /// Closed tabs whose downloads are not done. Chromium reports those through the browser.
    downloading: Vec<(TabId, Browser)>,
    /// Browsers Chromium still has, including ones that are closing.
    live: usize,
    /// Tab drawn in each pane, and the pane sizes.
    panes: [TabId; 2],
    sizes: [(f32, f32); 2],
    page_focused: bool,
    focused: TabId,
    closed: Vec<Page>,
    /// Site icons seen since Tern started, by host.
    icons: HashMap<String, Image>,
    /// At most one. It stays after the popup closes only if there was none.
    press: Option<Press>,
    /// The extension that was pressed last, with the tab and site it was for. It may look at
    /// those until the tab goes to another site.
    granted: (String, TabId, String),
    /// When that was.
    pressed: std::time::Instant,
    /// A picture on its way to an extension. One at a time, so nobody gets one for somebody else.
    capture: Option<Capture>,
    find_text: String,
    /// A page from "Continue reading" that is on its way.
    resume: String,
    actions: Vec<Action>,
    downloads: Vec<DownloadEntry>,
    /// Oldest first, so the one on screen never changes under the pointer.
    questions: Vec<Pending>,
    /// Oldest first. Removing one without an answer says no.
    sign_ins: Vec<SignIn>,
    /// The last tab and site that got a password. If it asks again, the password was wrong.
    signed_in: (TabId, String),
    /// When the question on screen appeared.
    asked: std::time::Instant,
    /// The tab that fills the screen, or 0.
    fullscreen: TabId,
    menu: Vec<MenuAction>,
    /// Address of each line on the History page.
    history_rows: Vec<String>,
    click: (f32, f32, std::time::Instant, i32),
    /// Shortcuts a page has and may not use, oldest first: key code, held keys, command.
    sent: Vec<(i32, u32, &'static str)>,
    /// The left button went down in a page and is not up yet.
    dragging: bool,
    insecure_hosts: HashSet<String>,
    /// A dangerous button that was pressed once and waits for a second press.
    armed: (String, std::time::Instant),
    started: std::time::Instant,
}

#[derive(Clone)]
pub struct App {
    window: slint::Weak<AppWindow>,
    state: Rc<RefCell<State>>,
}

fn color(rgb: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | rgb)
}

fn tile(url: &str, title: &str) -> (SharedString, Color) {
    let host = shield::host_of(url);
    let letter = host.chars().next().or(title.chars().next()).unwrap_or('T').to_uppercase().to_string();
    let sum = host.bytes().fold(0usize, |sum, b| sum.wrapping_mul(31).wrapping_add(b as usize));
    (letter.into(), color(TILE_COLORS[sum % TILE_COLORS.len()]))
}

fn standard_pins() -> Vec<Pin> {
    PINNED.iter().map(|(name, url, tint, _)| Pin { name: (*name).into(), url: (*url).into(), tint: *tint }).collect()
}

/// Loads the icons saved in earlier sessions, and deletes those of sites not in `known`.
fn load_icons(profile: &Path, known: HashSet<String>) {
    let dir = profile.join("icons");
    std::thread::spawn(move || {
        let mut icons = Vec::new();
        for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let host = file.file_name().to_string_lossy().into_owned();
            if !known.contains(&host) {
                let _ = std::fs::remove_file(file.path());
            } else if let Some(pixels) = std::fs::read(file.path()).ok().and_then(|bytes| read_icon(&bytes)) {
                icons.push((host, pixels));
            }
        }
        engine::send(Event::SavedIcons(icons));
    });
}

pub fn read_icon(bytes: &[u8]) -> Option<engine::Pixels> {
    let rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    let mut pixels = engine::Pixels::clone_from_slice(&rgba, rgba.width(), rgba.height());
    for p in pixels.make_mut_slice() {
        let fade = |c: u8| (c as u16 * p.a as u16 / 255) as u8;
        (p.r, p.g, p.b) = (fade(p.r), fade(p.g), fade(p.b));
    }
    Some(pixels)
}

/// Keeps the icon a site gave when it was opened.
fn save_icon(profile: &Path, host: &str, icon: &Image) {
    let Some(pixels) = icon.to_rgba8() else { return };
    let dir = profile.join("icons");
    let _ = std::fs::create_dir_all(&dir);
    let _ = image::save_buffer_with_format(dir.join(host), pixels.as_bytes(), pixels.width(), pixels.height(), image::ColorType::Rgba8, image::ImageFormat::Png);
}

fn show_pinned(w: &AppWindow, s: &State) {
    let site = |pin: &Pin| Site {
        name: pin.name.as_str().into(),
        url: pin.url.as_str().into(),
        letter: pin.name.chars().next().unwrap_or('?').to_uppercase().to_string().into(),
        tint: color(pin.tint),
        picture: s.icon(&pin.url),
    };
    let ui = w.global::<Ui>();
    let sites: Vec<_> = s.pins.iter().map(site).collect();
    settings::show_pins(w, &sites);
    update(ui.get_pinned(), sites, |m| ui.set_pinned(m));
}

fn notice(w: &AppWindow, text: &str) {
    w.global::<Ui>().set_notice(text.into());
    let (window, text) = (w.as_weak(), SharedString::from(text));
    Timer::single_shot(NOTICE_TIME, move || {
        if let Some(w) = window.upgrade()
            && w.global::<Ui>().get_notice() == text
        {
            w.global::<Ui>().set_notice("".into());
        }
    });
}

/// The panel lists what can be used, the settings page everything.
fn show_extensions(w: &AppWindow, s: &State) {
    let ui = w.global::<Ui>();
    let all = s.source().extensions.as_deref().unwrap_or_default();
    let space = &s.spaces[s.space];
    let item = |e: &Extension| ExtensionItem {
        shown: space.toolbar.contains(&e.id),
        id: e.id.as_str().into(),
        name: e.name.as_str().into(),
        picture: e.icon.clone().map(Image::from_rgba8_premultiplied).unwrap_or_default(),
    };
    ui.set_extensions(model(all.iter().filter(|e| e.on).map(item).collect()));
    ui.set_extension_buttons(model(space.toolbar.iter().filter_map(|id| all.iter().find(|e| e.on && e.id == *id)).map(item).collect()));
    settings::show_extensions(w, all, &space.toolbar, &space.name, s.on("extensions-dev"));
}

fn show_spaces(w: &AppWindow, s: &State) {
    let ui = w.global::<Ui>();
    update(ui.get_spaces(), s.spaces.iter().map(|sp| Space { name: sp.name.as_str().into(), tint: color(sp.tint) }).collect(), |m| ui.set_spaces(m));
    settings::show_spaces(w, s.spaces.iter().map(|sp| (sp.name.clone(), color(sp.tint))).collect());
}

/// The address someone typed, if it is one a page can have.
fn web_address(text: &str) -> Option<String> {
    search::as_address(text).filter(|url| shield::is_web(url))
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// Changes only the rows that differ, so hovered and focused items stay alive.
fn update<T: Clone + PartialEq + 'static>(current: ModelRc<T>, items: Vec<T>, replace: impl FnOnce(ModelRc<T>)) {
    let Some(rows) = current.as_any().downcast_ref::<VecModel<T>>() else { return replace(model(items)) };
    while rows.row_count() > items.len() {
        rows.remove(rows.row_count() - 1);
    }
    for (i, item) in items.into_iter().enumerate() {
        match rows.row_data(i) {
            None => rows.push(item),
            Some(old) if old != item => rows.set_row_data(i, item),
            Some(_) => {}
        }
    }
}

fn megabytes(bytes: i64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

impl State {
    fn option(&self, key: &str) -> i32 {
        self.store.settings.get(key).or(self.defaults.get(key)).copied().unwrap_or(0)
    }

    fn on(&self, key: &str) -> bool {
        self.option(key) == 1
    }

    fn tabs(&self) -> &[Tab] {
        &self.spaces[self.space].tabs
    }

    fn all_tabs(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.spaces.iter_mut().flat_map(|s| &mut s.tabs).chain(self.press.iter_mut().map(|p| &mut p.tab)).chain(self.panel.iter_mut())
    }

    fn tab(&mut self, id: TabId) -> Option<&mut Tab> {
        self.all_tabs().find(|t| t.id == id)
    }

    fn icon(&self, url: &str) -> Image {
        self.icons.get(&shield::host_of(url)).cloned().unwrap_or_default()
    }

    fn add_bundled_icons(&mut self) {
        for (_, url, _, icon) in PINNED {
            self.icons.entry(shield::host_of(url)).or_insert_with(|| read_icon(icon).map(Image::from_rgba8_premultiplied).unwrap_or_default());
        }
    }

    /// Sites whose icon is worth keeping.
    fn known_hosts(&self) -> HashSet<String> {
        let pages = self.store.history.iter().chain(&self.store.bookmarks).chain(&self.store.archive);
        let urls = pages.map(|p| &p.url).chain(self.pins.iter().map(|p| &p.url)).chain(self.spaces.iter().flat_map(|s| &s.tabs).map(|t| &t.url));
        urls.map(|url| shield::host_of(url)).collect()
    }

    /// Deletes icons of sites that are gone from history. They would show where someone has been.
    fn forget_icons(&mut self) {
        let known = self.known_hosts();
        let dir = self.profile.join("icons");
        self.icons.retain(|host, _| known.contains(host) || {
            let _ = std::fs::remove_file(dir.join(host));
            false
        });
        self.add_bundled_icons();
    }

    fn forget_history(&mut self, gone: impl Fn(&Page) -> bool) {
        for pages in [&mut self.store.history, &mut self.store.archive, &mut self.closed] {
            pages.retain(|p| !gone(p));
        }
        self.forget_icons();
        self.dirty = true;
    }

    fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs().iter().position(|t| t.id == id)
    }

    fn active(&self) -> TabId {
        self.spaces[self.space].active
    }

    fn new_tab(&mut self, kind: PageKind, url: &str, title: &str) -> Tab {
        let zoom = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5][self.option("zoom").clamp(0, 5) as usize];
        blank_tab(kind, url, title, zoom)
    }

    /// Unique in all Spaces, because extensions of Spaces that share cookies see all their groups.
    fn new_group_id(&self) -> u32 {
        self.spaces.iter().flat_map(|s| &s.groups).map(|g| g.id).max().unwrap_or(0) + 1
    }

    /// Adds a tab to the current Space and returns its number.
    fn add(&mut self, tab: Tab, next_to_active: bool) -> TabId {
        let id = tab.id;
        let at = match self.index_of(self.active()) {
            Some(i) if next_to_active => i + 1,
            _ => self.tabs().len(),
        };
        // Opened from a tab in a group, it joins the group, as in Chrome.
        let group = if next_to_active { self.tabs().get(at.wrapping_sub(1)).map_or(0, |t| t.group) } else { 0 };
        self.spaces[self.space].tabs.insert(at, Tab { group, ..tab });
        self.dirty = true;
        id
    }

    fn select(&mut self, id: TabId) {
        let active = self.active();
        if let Some(old) = self.tab(active) {
            old.last_used = now();
        }
        if let Some(tab) = self.tab(id) {
            tab.last_used = now();
            let group = tab.group;
            self.spaces[self.space].active = id;
            self.dirty = true;
            // A chosen tab is never hidden in a collapsed group.
            self.spaces[self.space].groups.iter_mut().filter(|g| g.id == group).for_each(|g| g.collapsed = false);
        }
        if self.split == Some(id) {
            self.split = None;
        }
    }

    /// Closes the page but keeps the tab.
    fn put_to_sleep(&mut self, id: TabId) {
        self.sign_ins.retain(|q| q.tab != id);
        if let Some(tab) = self.tab(id)
            && let Some(browser) = tab.browser.take()
        {
            (tab.shown, tab.loading, tab.eager, tab.opened) = (false, false, false, false);
            engine::with_host(&browser, |host| host.close_browser(1));
            engine::forget(id);
            #[cfg(target_os = "macos")]
            crate::frames::forget(id);
            // Nothing would report these any more.
            for d in self.downloads.iter_mut().filter(|d| d.tab == id && matches!(d.state, DownloadState::Active | DownloadState::Paused)) {
                engine::with_download(d.id as u32, |c| c.cancel());
                (d.state, d.status) = (DownloadState::Failed, STOPPED.into());
            }
        }
    }

    fn is_downloading(&self, id: TabId) -> bool {
        self.downloads.iter().any(|d| d.tab == id && matches!(d.state, DownloadState::Active | DownloadState::Paused))
    }

    fn close(&mut self, id: TabId) {
        if self.is_downloading(id)
            && let Some(browser) = self.tab(id).and_then(|t| t.browser.take())
        {
            engine::park(id, &browser);
            self.downloading.push((id, browser));
        }
        self.put_to_sleep(id);
        self.questions.retain(|q| q.tab != id);
        if self.split == Some(id) {
            self.split = None;
        }
        let after_close = self.option("after-close");
        let space = &mut self.spaces[self.space];
        let Some(at) = space.tabs.iter().position(|t| t.id == id) else { return };
        let tab = space.tabs.remove(at);
        self.dirty = true;
        if tab.kind == PageKind::Web {
            self.closed.push(Page { url: tab.url, title: tab.title, time: now(), ..Default::default() });
        }
        if space.active == id {
            let next = match after_close {
                0 => space.tabs.iter().max_by_key(|t| t.last_used),
                _ => space.tabs.get(at).or(space.tabs.last()),
            };
            space.active = next.map_or(0, |t| t.id);
        }
        // The other half of a split view moved over to this side.
        if self.split == Some(space.active) {
            self.split = None;
        }
        if space.tabs.is_empty() {
            let tab = self.new_tab(PageKind::Start, "", "New tab");
            let id = self.add(tab, false);
            self.select(id);
        }
    }

    /// Loads `url` in a tab that may be showing the Start page, asleep, or a page.
    fn load(&mut self, id: TabId, url: &str) {
        let Some(tab) = self.tab(id) else { return };
        if tab.kind != PageKind::Web || tab.title.is_empty() {
            tab.title = shield::host_of(url);
        }
        tab.kind = PageKind::Web;
        // The page before stays on screen until the new one arrives, and it may never arrive.
        // `Event::Url` brings the new address, so an old page is never shown under it.
        if !tab.opened {
            tab.url = url.into();
        }
        tab.error.clear();
        tab.insecure = false;
        tab.loading = true;
        if let Some(frame) = tab.browser.as_ref().and_then(|b| b.main_frame()) {
            frame.load_url(Some(&url.into()));
        }
        self.dirty = true;
    }

    /// Every reload goes through here, because the error page goes away only with a new load.
    fn reload(&mut self, id: TabId, skip_cache: bool) {
        let Some(tab) = self.tab(id).filter(|t| t.kind == PageKind::Web) else { return };
        if !tab.error.is_empty() {
            let url = tab.url.clone();
            return self.load(id, &url);
        }
        if let Some(browser) = &tab.browser {
            if skip_cache { browser.reload_ignore_cache() } else { browser.reload() }
        }
    }

    fn apply_shield(&self) {
        let level = self.option("shield-level");
        *shield::CONFIG.write().unwrap() = Some(shield::Config {
            off: level == 2,
            strict: level == 1,
            trackers: self.on("block-trackers"),
            ads: self.on("block-ads"),
            fingerprint: self.on("block-fingerprint"),
            banners: self.on("block-banners"),
            strip_tracking: self.on("strip-tracking"),
            https_only: self.on("https-only"),
            gpc: self.on("gpc"),
            paused_hosts: self.store.paused_hosts.iter().cloned().collect(),
            trackers_allowed: self.store.trackers_allowed.iter().cloned().collect(),
            ads_allowed: self.store.ads_allowed.iter().cloned().collect(),
            insecure_hosts: self.insecure_hosts.clone(),
        });
    }

    fn apply_prefs(&self) {
        use engine::{Pref, set_pref};
        for context in self.spaces.iter().filter(|s| s.ready).filter_map(|s| s.context.as_ref()) {
            set_pref(context, "profile.cookie_controls_mode", Pref::Int(if self.option("third-party-cookies") == 0 { 1 } else { 0 }));
            set_pref(context, "webkit.webprefs.default_font_size", Pref::Int([13, 16, 20, 24][self.option("font-size").clamp(0, 3) as usize]));
            set_pref(context, "webkit.webprefs.minimum_font_size", Pref::Int([0, 12, 14, 16, 18][self.option("min-font").clamp(0, 4) as usize]));
            set_pref(context, "credentials_enable_service", Pref::Bool(false));
        }
        if let Some(global) = cef::preference_manager_get_global() {
            set_pref(&global, "dns_over_https.mode", Pref::Text(if self.option("secure-dns") == 0 { "automatic" } else { "off" }));
        }
    }

    fn apply_download_target(&self) {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default();
        let folder = home.join(["Downloads", "Desktop", "Documents"][self.option("download-folder").clamp(0, 2) as usize]);
        engine::set_download_target(engine::DownloadTarget { folder, ask: self.on("download-ask") });
    }

    /// Space whose cookies a page in `space` uses.
    fn context_for(&self, space: usize) -> usize {
        if self.on("space-cookies") { space } else { 0 }
    }

    /// Archives old tabs and puts unused ones to sleep. Runs once a minute.
    fn tidy(&mut self) {
        let archive_after = [HOUR, 12 * HOUR, DAY, 7 * DAY, u64::MAX][self.option("archive-after").clamp(0, 4) as usize];
        let sleep_after = [5 * MINUTE, 30 * MINUTE, HOUR, 4 * HOUR][self.option("sleep-after").clamp(0, 3) as usize];
        let memory_saver = self.on("memory-saver");
        let keep_media = self.on("keep-media");
        let split = self.split;
        let time = now();
        let busy: Vec<_> = self.all_tabs().map(|t| t.id).collect::<Vec<_>>().into_iter().filter(|id| self.is_downloading(*id)).collect();
        let (mut archived, mut asleep) = (Vec::new(), Vec::new());
        for space in &mut self.spaces {
            for tab in &mut space.tabs {
                let idle = time.saturating_sub(tab.last_used);
                let used = tab.id == space.active || Some(tab.id) == split || tab.shown || busy.contains(&tab.id);
                // A group keeps its tabs until they are closed.
                let archive = idle > archive_after && tab.group == 0;
                if used || !(archive || memory_saver && idle > sleep_after && tab.browser.is_some()) {
                    tab.asked = false;
                } else if let Some(browser) = tab.browser.as_ref().filter(|_| keep_media && !tab.asked) {
                    // If it is, `Event::Playing` makes it used again before the next round.
                    engine::ask_if_playing(browser);
                    tab.asked = true;
                } else {
                    if archive { &mut archived } else { &mut asleep }.push(tab.id);
                }
            }
        }
        archived.iter().chain(&asleep).for_each(|id| self.put_to_sleep(*id));
        for space in &mut self.spaces {
            for tab in space.tabs.extract_if(.., |t| archived.contains(&t.id)).filter(|t| t.kind == PageKind::Web) {
                self.store.archive.push(Page { url: tab.url, title: tab.title, time, ..Default::default() });
            }
        }
        self.dirty |= !archived.is_empty();
        self.store.archive.retain(|p| time.saturating_sub(p.time) < 30 * DAY);
    }

    fn save(&mut self) {
        self.store.space = self.space;
        self.store.pinned = Some(self.pins.clone());
        self.store.spaces = self
            .spaces
            .iter()
            .map(|space| {
                let tabs: Vec<_> = space.tabs.iter().filter(|t| t.kind == PageKind::Web && t.url != "about:blank").collect();
                SavedSpace {
                    name: space.name.clone(),
                    tint: space.tint,
                    folder: space.folder,
                    toolbar: space.toolbar.clone(),
                    known: space.known.clone(),
                    active: tabs.iter().position(|t| t.id == space.active).unwrap_or(0),
                    groups: space.groups.clone(),
                    tabs: tabs.iter().map(|t| Page { url: t.url.clone(), title: t.title.clone(), time: t.last_used, group: t.group, ..Default::default() }).collect(),
                }
            })
            .collect();
        self.store.downloads = self
            .downloads
            .iter()
            .filter(|d| matches!(d.state, DownloadState::Done | DownloadState::Failed))
            .map(|d| SavedDownload { name: d.name(), path: d.path.clone(), status: d.status.clone() })
            .collect();
        match self.store.save(&self.profile) {
            Ok(()) => self.dirty = false,
            Err(e) => eprintln!("could not save the profile: {e}"),
        }
    }

    fn clear_browsing_data(&mut self) {
        self.spaces.iter().for_each(SpaceTabs::clear_cookies);
        self.store.history.clear();
        self.store.archive.clear();
        self.closed.clear();
        self.downloads.retain(|d| matches!(d.state, DownloadState::Active | DownloadState::Paused));
        self.forget_icons();
        let _ = std::fs::remove_file(self.profile.join("state.damaged.json"));
        // Site storage has no "clear" call, so its folder goes when Tern quits.
        // Written now, so a crash does not bring it back.
        self.store.wipe = true;
        self.save();
    }

    /// Removes cookies and site storage if that was asked for. Only while Chromium is not running.
    fn wipe(store: &mut Store, profile: &Path) {
        if store.wipe || store.settings.get("clear-on-quit") == Some(&1) {
            let path = profile.join("chromium");
            store.wipe = path.exists() && std::fs::remove_dir_all(path).is_err();
        }
    }

    fn space_of(&self, id: TabId) -> Option<usize> {
        self.spaces.iter().position(|sp| sp.tabs.iter().any(|t| t.id == id))
    }

    /// The Space whose cookies and extensions are used in this one.
    fn source(&self) -> &SpaceTabs {
        &self.spaces[self.context_for(self.space)]
    }

    fn watch_extensions(&mut self, space: usize) {
        let space = &mut self.spaces[space];
        if let Some(context) = space.context.as_mut().filter(|_| space.ready) {
            extensions::watch(space.folder, context);
        }
    }

    /// Opens what an extension wants to happen when its button is pressed. `advance_press` goes on.
    fn press_extension(&mut self, id: &str, goal: Goal, window: cef::sys::cef_window_handle_t) {
        self.end_press();
        // Its button closes its open side panel, as in Chrome.
        if matches!(goal, Goal::Button) && self.panel.as_ref().is_some_and(|p| p.url.starts_with(&format!("chrome-extension://{id}/"))) {
            return self.close_panel();
        }
        if !matches!(goal, Goal::Panel(_)) {
            let page = self.web_tab(self.focused);
            self.granted = (id.into(), page, self.tab(page).map(|t| origin(&t.url)).unwrap_or_default());
            self.pressed = std::time::Instant::now();
        }
        let Some(mut context) = self.source().context.clone() else { return };
        let folder = self.source().folder;
        let url = format!("chrome-extension://{id}/manifest.json");
        let tab = Tab { zoom: 1.0, creating: true, view: View::new(POPUP_SIZE, 1.0), ..self.new_tab(PageKind::Web, &url, "") };
        engine::create_browser(tab.id, folder, &url, tab.view.clone(), &mut context, window);
        self.press = Some(Press { id: id.into(), goal, step: Step::Extension, tab, numbers: extensions::numbers(folder), worker: String::new(), no_popup: false });
    }

    fn end_press(&mut self) {
        if let Some(press) = &self.press {
            let id = press.tab.id;
            self.put_to_sleep(id);
            self.press = None;
        }
    }

    /// The tab on screen that extensions are told about. A side panel is not one.
    fn web_tab(&mut self, current: TabId) -> TabId {
        let panes = self.panes;
        [current, panes[0], panes[1]].into_iter().find(|id| self.tab(*id).is_some_and(|t| shield::is_web(&t.url))).unwrap_or(0)
    }

    fn close_panel(&mut self) {
        if let Some(id) = self.panel.as_ref().map(|p| p.id) {
            self.put_to_sleep(id);
            self.panel = None;
        }
    }

    /// Puts the page of a press beside the tabs, as the side panel `url`. It stays when
    /// another tab is chosen, and only its extension or the close button take it away.
    fn show_panel(&mut self, url: &str) {
        let Some(home) = self.press.as_ref().map(|p| format!("chrome-extension://{}/", p.id)) else { return };
        if !url.starts_with(&home) {
            return self.end_press();
        }
        let Some(Press { mut tab, id, .. }) = self.press.take() else { return };
        self.close_panel();
        tab.title = self.source().extensions.iter().flatten().find(|e| e.id == id).map(|e| e.name.clone()).unwrap_or_default();
        tab.url = url.into();
        if let Some(browser) = &tab.browser {
            // In Chrome a side panel is no tab, and some panels check that before they start.
            let source = "if (globalThis.chrome?.tabs) chrome.tabs.getCurrent = done => done ? done() : Promise.resolve();";
            engine::tell(browser, None, 0, "Page.addScriptToEvaluateOnNewDocument", serde_json::json!({"source": source}));
            if let Some(frame) = browser.main_frame() {
                frame.load_url(Some(&url.into()));
            }
        }
        self.panel = Some(tab);
    }

    /// An extension asked for something. Its own permissions decide.
    fn answer_extension(&mut self, folder: usize, ask: extensions::Ask, window: cef::sys::cef_window_handle_t) {
        let no = |why| extensions::answer(folder, &ask.session, ask.call, Err(why));
        let Some(extension) = self.source().extensions.iter().flatten().find(|e| e.id == ask.id).filter(|_| self.source().folder == folder) else { return no("This Space is not on screen") };
        let (everywhere, when_pressed, panels, groups) = (extension.may("<all_urls>"), extension.may("activeTab"), extension.may("sidePanel"), extension.may("tabGroups"));
        // ponytail: only tabs of the Space on screen, though with shared cookies extensions see all.
        let space = self.space;
        let ours = |s: &SpaceTabs, targets: &[String]| -> Vec<TabId> { s.tabs.iter().filter(|t| t.target.as_ref().is_some_and(|n| targets.contains(n))).map(|t| t.id).collect() };
        match ask.what {
            extensions::Want::Group(targets, group) => {
                let tabs = ours(&self.spaces[space], &targets);
                if tabs.is_empty() || tabs.len() < targets.len() {
                    return no("No such tab in this Space");
                }
                if group.is_some_and(|g| !self.spaces[space].groups.iter().any(|x| x.id == g)) {
                    return no("No group with that id");
                }
                let id = group.unwrap_or_else(|| self.new_group_id());
                self.spaces[space].group(&tabs, id);
                self.dirty = true;
                extensions::answer(folder, &ask.session, ask.call, Ok(&id.to_string()));
            }
            extensions::Want::Ungroup(targets) => {
                let tabs = ours(&self.spaces[space], &targets);
                self.spaces[space].tabs.iter_mut().filter(|t| tabs.contains(&t.id)).for_each(|t| t.group = 0);
                self.dirty = true;
                extensions::answer(folder, &ask.session, ask.call, Ok(""));
            }
            extensions::Want::Update(..) if !groups => no("The tabGroups permission is missing"),
            extensions::Want::Update(id, change) => {
                let Some(group) = self.spaces[space].groups.iter_mut().find(|g| g.id == id) else { return no("No group with that id") };
                if let Some(title) = change["title"].as_str() {
                    group.name = title.into();
                }
                if let Some(at) = GROUP_COLOR_NAMES.iter().position(|c| change["color"] == *c) {
                    group.color = at;
                }
                if let Some(collapsed) = change["collapsed"].as_bool() {
                    group.collapsed = collapsed;
                }
                self.dirty = true;
                extensions::answer(folder, &ask.session, ask.call, Ok(""));
            }
            extensions::Want::Question(open) => {
                extensions::question(folder, open.then_some(window));
                extensions::answer(folder, &ask.session, ask.call, Ok(""));
            }
            extensions::Want::Panel(_) if !panels => no("The sidePanel permission is missing"),
            // Chrome wants a click too. This one can have been anywhere in Tern.
            extensions::Want::Panel(_) if self.pressed.elapsed().min(self.click.2.elapsed()) > Duration::from_secs(5) => no("A side panel can only open after a click"),
            extensions::Want::Panel(_) if self.press.as_ref().is_some_and(|p| p.id != ask.id && p.step == Step::Popup) => no("Another extension is open"),
            extensions::Want::Panel(url) => {
                extensions::answer(folder, &ask.session, ask.call, Ok(""));
                self.press_extension(&ask.id, Goal::Panel(url), window);
            }
            extensions::Want::Capture(format, quality) => {
                let page = self.web_tab(self.focused);
                let now = (ask.id.clone(), page, self.tab(page).map(|t| origin(&t.url)).unwrap_or_default());
                if !everywhere && !(when_pressed && now == self.granted) {
                    return no("Either the '<all_urls>' or 'activeTab' permission is required.");
                }
                let Some(browser) = self.tab(page).and_then(|t| t.browser.clone()) else { return no("There is no page on screen") };
                if let Some(last) = self.capture.as_ref().map(|c| c.tab) && self.tab(last).is_some_and(|t| t.browser.is_some()) {
                    return no("One picture at a time");
                }
                engine::evaluate(page, &browser, 0, "0");
                let mut params = serde_json::json!({"format": format});
                if format == "jpeg" {
                    params["quality"] = quality.into();
                }
                engine::tell(&browser, None, CAPTURE, "Page.captureScreenshot", params);
                self.capture = Some(Capture { tab: page, origin: now.2, folder, session: ask.session, call: ask.call, format });
            }
        }
    }

    /// Takes the next step once everything it needs has arrived.
    fn advance_press(&mut self) {
        let (id, _, site) = &self.granted;
        let asks = self.source().extensions.iter().flatten().any(|e| e.id == *id && e.may("activeTab") && !e.may("<all_urls>"));
        let site = (asks && shield::is_web(site)).then(|| site.clone());
        let folder = self.source().folder;
        let Some(press) = &mut self.press else { return };
        let Some(browser) = press.tab.browser.clone().filter(|_| !press.tab.loading && press.tab.opened) else { return };
        let (tab, home) = (press.tab.id, format!("chrome-extension://{}/", press.id));
        match press.step {
            Step::Extension if press.tab.url.starts_with(&home) => {
                // This makes sure we hear about the worker.
                engine::evaluate(tab, &browser, 0, "0");
                let source = extensions::tabs_script(&extensions::tabs(folder, &press.id));
                engine::tell(&browser, None, 0, "Page.enable", serde_json::json!({}));
                engine::tell(&browser, None, 0, "Page.addScriptToEvaluateOnNewDocument", serde_json::json!({"source": source}));
                if let Goal::Panel(url) = press.goal.clone() {
                    return self.show_panel(&url);
                }
                // The background part sleeps most of the time.
                engine::tell(&browser, None, 0, "ServiceWorker.enable", serde_json::json!({}));
                engine::tell(&browser, None, 0, "ServiceWorker.startWorker", serde_json::json!({"scopeURL": home}));
                engine::tell(&browser, None, 0, "Target.setAutoAttach", serde_json::json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}));
                press.step = Step::Told;
                press.no_popup = matches!(press.goal, Goal::Shortcut(_));
                if !press.no_popup {
                    let params = serde_json::json!({"expression": extensions::button_script(press.numbers[0], site.as_deref()), "returnByValue": true, "awaitPromise": true, "userGesture": true});
                    engine::tell(&browser, None, PRESS_POPUP, "Runtime.evaluate", params);
                }
            }
            Step::Told if press.no_popup && !press.worker.is_empty() => {
                press.no_popup = false;
                let event = match &press.goal {
                    Goal::Shortcut(name) => format!("chrome.commands.onCommand.dispatch({}, ", serde_json::json!(name)),
                    _ => "chrome.action.onClicked.dispatch(".into(),
                };
                let script = format!("chrome.tabs.get({}).catch(() => undefined).then(tab => {event}tab && {{...tab, active: true}}))", press.numbers[0]);
                let params = serde_json::json!({"expression": script, "userGesture": true});
                engine::tell(&browser, Some(&press.worker), 0, "Runtime.evaluate", params);
            }
            _ => {}
        }
    }

    /// Tells the extensions of every Space about its tabs. `current` is the one on screen.
    fn tell_extensions(&mut self, current: TabId) {
        for source in 0..self.spaces.len() {
            if self.spaces[source].extensions.is_none() {
                continue;
            }
            let active = if self.context_for(self.space) == source { self.web_tab(current) } else { self.spaces[source].active };
            let (mut target, mut all, mut groups) = (String::new(), String::new(), Vec::new());
            for space in (0..self.spaces.len()).filter(|i| self.context_for(*i) == source).collect::<Vec<_>>() {
                for g in &self.spaces[space].groups {
                    let targets: Vec<String> = self.spaces[space].tabs.iter().filter(|t| t.group == g.id).filter_map(|t| t.target.clone().filter(|n| !n.is_empty())).collect();
                    let color = GROUP_COLOR_NAMES[g.color.min(GROUP_COLOR_NAMES.len() - 1)];
                    all += &format!("group {} {} {color} {} {targets:?}\n", g.id, g.name, g.collapsed);
                    groups.push(extensions::Group { id: g.id, title: g.name.clone(), color, collapsed: g.collapsed, targets });
                }
                for tab in self.spaces[space].tabs.iter_mut().filter(|t| shield::is_web(&t.url)) {
                    let Some(browser) = &tab.browser else { continue };
                    let name = tab.target.get_or_insert_with(|| {
                        // The first one makes sure the answer to the second arrives.
                        engine::evaluate(tab.id, browser, 0, "0");
                        engine::tell(browser, None, TARGET, "Target.getTargetInfo", serde_json::json!({}));
                        String::new()
                    });
                    if tab.id == active {
                        target = name.clone();
                    }
                    all += &format!("{name} {} {} {}\n", tab.url, tab.title, tab.loading);
                }
            }
            extensions::tabs_changed(self.spaces[source].folder, &target, format!("{target}\n{all}"), groups);
        }
    }

    /// Opens `url` next to the tab it came from, without switching to it.
    fn open_behind(&mut self, url: &str) {
        let tab = Tab { eager: true, ..self.new_tab(PageKind::Web, url, &shield::host_of(url)) };
        let next = self.option("new-tab-position") == 0;
        self.add(tab, next);
    }

    fn create_context(&mut self, space: usize) {
        self.spaces[space].context = engine::create_context(&self.profile, self.spaces[space].folder);
    }

    fn add_space(&mut self, name: String, tint: u32) {
        let folder = self.spaces.iter().map(|s| s.folder).chain(self.store.trash.iter().copied()).max().map_or(0, |n| n + 1);
        self.spaces.push(SpaceTabs { name, tint, folder, context: None, ready: false, tabs: Vec::new(), groups: Vec::new(), active: 0, extensions: None, toolbar: Vec::new(), known: Vec::new() });
        self.create_context(self.spaces.len() - 1);
        self.dirty = true;
    }

    /// Closes its tabs and forgets its logins. The last Space stays.
    fn delete_space(&mut self, at: usize) {
        if self.spaces.len() < 2 || at >= self.spaces.len() {
            return;
        }
        for id in self.spaces[at].tabs.iter().map(|t| t.id).collect::<Vec<_>>() {
            self.put_to_sleep(id);
            self.questions.retain(|q| q.tab != id);
        }
        let gone = self.spaces.remove(at);
        gone.clear_cookies();
        extensions::unwatch(Some(gone.folder));
        self.store.trash.push(gone.folder);
        if self.space > at || self.space == self.spaces.len() {
            self.space -= 1;
        }
        self.split = self.split.filter(|&id| self.index_of(id).is_some());
        // Written now, so the Space cannot come back after a crash without its logins.
        self.save();
    }

    /// Removes the folders of deleted Spaces. Only while Chromium is not running.
    fn empty_trash(store: &mut Store, profile: &Path) {
        store.trash.retain(|&folder| {
            let path = engine::space_folder(profile, folder);
            path.exists() && std::fs::remove_dir_all(path).is_err()
        });
    }

    fn pin(&mut self, pin: Pin) {
        self.pins.push(pin);
        self.dirty = true;
    }

    fn unpin(&mut self, at: usize) {
        if at < self.pins.len() {
            self.pins.remove(at);
            self.forget_icons();
            self.dirty = true;
        }
    }
}

impl SpaceTabs {
    /// Keeps the tabs of a group together, where its first tab is, and drops empty groups.
    fn fix_groups(&mut self) {
        self.tabs.iter_mut().filter(|t| t.group != 0 && !self.groups.iter().any(|g| g.id == t.group)).for_each(|t| t.group = 0);
        let mut order: Vec<usize> = Vec::with_capacity(self.tabs.len());
        for (i, tab) in self.tabs.iter().enumerate() {
            if tab.group == 0 {
                order.push(i);
            } else if !order.iter().any(|&j| self.tabs[j].group == tab.group) {
                order.extend((i..self.tabs.len()).filter(|&j| self.tabs[j].group == tab.group));
            }
        }
        if order.iter().enumerate().any(|(at, &i)| at != i) {
            let mut all: Vec<Option<Tab>> = std::mem::take(&mut self.tabs).into_iter().map(Some).collect();
            self.tabs = order.into_iter().filter_map(|i| all[i].take()).collect();
        }
        self.groups.retain(|g| self.tabs.iter().any(|t| t.group == g.id));
    }

    /// Moves tab `from` by `steps` of the rows on screen: its tabs, but not the folded ones, and a
    /// row for each group header (`headers`) or folded group. Where it lands decides its group: in
    /// one when there are tabs of it, or its header, right above and below.
    fn drop(&mut self, from: usize, steps: i32, headers: bool) {
        enum Row { Header(u32, usize), Tab(usize) }
        let folded = |group: u32| self.groups.iter().any(|g| g.id == group && g.collapsed);
        let mut rows = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let start = tab.group != 0 && (i == 0 || self.tabs[i - 1].group != tab.group);
            if start && (headers || folded(tab.group)) {
                rows.push(Row::Header(tab.group, i));
            }
            if tab.group == 0 || !folded(tab.group) {
                rows.push(Row::Tab(i));
            }
        }
        let Some(own) = rows.iter().position(|r| matches!(r, Row::Tab(i) if *i == from)) else { return };
        let to = (own as i32 + steps).clamp(0, rows.len() as i32 - 1) as usize;
        if to == own {
            return;
        }
        // The rows on either side of where it lands.
        let (above, below) = if to > own { (rows.get(to), rows.get(to + 1)) } else { (to.checked_sub(1).and_then(|at| rows.get(at)), rows.get(to)) };
        let at = match below { Some(Row::Tab(i) | Row::Header(_, i)) => *i, None => self.tabs.len() };
        let group_of = |row: Option<&Row>| match row { Some(Row::Tab(i)) => self.tabs[*i].group, _ => 0 };
        let own_group = self.tabs[from].group;
        let group = match above {
            Some(Row::Header(g, _)) if !folded(*g) => *g,
            Some(Row::Tab(i)) if self.tabs[*i].group != 0 && (self.tabs[*i].group == group_of(below) || self.tabs[*i].group == own_group) => self.tabs[*i].group,
            _ => 0,
        };
        let mut tab = self.tabs.remove(from);
        tab.group = group;
        self.tabs.insert(if at > from { at - 1 } else { at }, tab);
        self.fix_groups();
    }

    /// Puts these tabs in group `id`. A new one gets a colour no other group here has.
    fn group(&mut self, tabs: &[TabId], id: u32) {
        if !self.groups.iter().any(|g| g.id == id) {
            let color = (1..GROUP_COLORS.len()).chain([0]).find(|c| self.groups.iter().all(|g| g.color != *c)).unwrap_or(id as usize % GROUP_COLORS.len());
            self.groups.push(TabGroup { id, name: String::new(), color, collapsed: false });
        }
        // They go after the tabs already in it.
        for &tab in tabs {
            let Some(from) = self.tabs.iter().position(|t| t.id == tab) else { continue };
            let mut moved = self.tabs.remove(from);
            moved.group = id;
            let at = self.tabs.iter().rposition(|t| t.group == id).map_or(from, |last| last + 1);
            self.tabs.insert(at, moved);
        }
        self.fix_groups();
    }

    fn clear_cookies(&self) {
        if let Some(context) = &self.context {
            if let Some(cookies) = context.cookie_manager(None) {
                cookies.delete_cookies(None, None, None);
            }
            engine::clear_cache(context);
        }
    }
}

/// Frames a second of the screen the window is on.
fn screen_rate(w: &AppWindow) -> i32 {
    use slint::winit_030::WinitWindowAccessor;
    let rate = w.window().with_winit_window(|w| w.current_monitor()?.refresh_rate_millihertz()).flatten();
    rate.map_or(60, |r| (r as f32 / 1000.0).round() as i32).clamp(30, 240)
}

/// A title that fits in a menu.
#[cfg(target_os = "macos")]
fn short(title: &str) -> String {
    const MOST: usize = 60;
    if title.chars().count() <= MOST { title.into() } else { title.chars().take(MOST).chain("...".chars()).collect() }
}

/// What a key does in Tern. "Control" is the Command key on a Mac, and "meta" is Control.
fn shortcut(event: &slint::language::KeyEvent) -> Option<&'static str> {
    use slint::platform::Key;
    let m = &event.modifiers;
    let text = event.text.to_lowercase();
    let is = |key: Key| event.text == SharedString::from(key);
    if is(Key::F5) {
        return Some("reload");
    }
    if is(Key::F12) {
        return Some("dev-tools");
    }
    if (is(Key::Tab) || is(Key::Backtab)) && (m.control || m.meta) {
        return Some(if m.shift || is(Key::Backtab) { "previous-tab" } else { "next-tab" });
    }
    if !m.control || m.meta {
        return (m.control && text == "f" && !m.shift && !m.alt).then_some("full-screen");
    }
    Some(match (text.as_str(), m.shift, m.alt) {
        _ if m.alt && !m.shift && is(Key::LeftArrow) => "previous-tab",
        _ if m.alt && !m.shift && is(Key::RightArrow) => "next-tab",
        ("b", false, true) => "bookmarks",
        ("p", false, true) => "pin",
        ("i", false, true) => "dev-tools",
        ("c", false, true) => "copy-address",
        (_, _, true) => return None,
        // Some keyboards type these with Shift and others without.
        ("{", ..) | ("[", true, _) => "previous-tab",
        ("}", ..) | ("]", true, _) => "next-tab",
        ("\\" | "|", ..) => "split",
        ("+", ..) | ("=", false, _) => "zoom-in",
        ("r", true, _) => "hard-reload",
        ("g", true, _) => "find-previous",
        ("f", true, _) => "full-screen",
        ("t", true, _) => "reopen-tab",
        ("s", true, _) => "sidebar",
        ("m", true, _) => "minimize-sidebar",
        (_, true, _) => return None,
        ("b", ..) => "minimize-sidebar",
        ("p", ..) => "print",
        ("y", ..) => "history",
        ("u", ..) => "view-source",
        ("g", ..) => "find-next",
        ("m", ..) => "minimize-window",
        ("k", ..) => "command-bar",
        ("l", ..) => "address",
        ("t", ..) => "new-tab",
        ("w", ..) => "close-tab",
        ("r", ..) => "reload",
        ("f", ..) => "find",
        ("d", ..) => "bookmark",
        ("j", ..) => "toggle-downloads",
        ("[", ..) => "back",
        ("]", ..) => "forward",
        (",", ..) => "settings",
        ("-", ..) => "zoom-out",
        ("0", ..) => "zoom-reset",
        (n, ..) => ["space-1", "space-2", "space-3", "space-4", "space-5", "space-6", "space-7", "space-8", "space-9"].into_iter().find(|name| name.strip_prefix("space-") == Some(n))?,
    })
}

/// Shortcuts a page never gets to see.
fn is_reserved(name: &str) -> bool {
    matches!(name, "new-tab" | "close-tab" | "reopen-tab" | "next-tab" | "previous-tab" | "address" | "minimize-window" | "settings") || name.starts_with("space-")
}

/// Editing keys, for pages that do not handle them.
fn edit(event: &slint::language::KeyEvent) -> Option<&'static str> {
    let m = &event.modifiers;
    if !m.control || m.alt || m.meta {
        return None;
    }
    Some(match event.text.to_lowercase().as_str() {
        "c" if !m.shift => "copy",
        "x" => "cut",
        "v" => "paste",
        "a" => "select-all",
        "z" if m.shift => "redo",
        "z" => "undo",
        _ => return None,
    })
}

impl DownloadEntry {
    fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

impl App {
    pub fn new(window: &AppWindow, profile: PathBuf) -> Self {
        let mut store = Store::load(&profile);
        // Again, because a crash skips what `quit` does.
        State::wipe(&mut store, &profile);
        State::empty_trash(&mut store, &profile);
        let defaults = settings::prepare(window);
        let downloads = store
            .downloads
            .iter()
            .enumerate()
            .map(|(i, d)| DownloadEntry { id: -(i as i32) - 1, tab: 0, path: d.path.clone(), status: d.status.clone(), progress: 1.0, state: DownloadState::Done })
            .collect();
        let mut state = State {
            profile,
            dirty: false,
            defaults,
            spaces: Vec::new(),
            space: store.space.min(store.spaces.len() - 1),
            pins: store.pinned.clone().unwrap_or_else(standard_pins),
            editing: None,
            split: None,
            panel: None,
            live: 0,
            downloading: Vec::new(),
            panes: [0; 2],
            sizes: [(0.0, 0.0); 2],
            page_focused: false,
            focused: 0,
            closed: Vec::new(),
            icons: HashMap::new(),
            press: None,
            granted: Default::default(),
            pressed: std::time::Instant::now(),
            capture: None,
            find_text: String::new(),
            resume: String::new(),
            actions: Vec::new(),
            downloads,
            questions: Vec::new(),
            sign_ins: Vec::new(),
            signed_in: (0, String::new()),
            asked: std::time::Instant::now(),
            fullscreen: 0,
            menu: Vec::new(),
            history_rows: Vec::new(),
            click: (0.0, 0.0, std::time::Instant::now(), 0),
            sent: Vec::new(),
            dragging: false,
            insecure_hosts: HashSet::new(),
            armed: (String::new(), std::time::Instant::now()),
            started: std::time::Instant::now(),
            store,
        };
        state.restore_tabs();
        state.add_bundled_icons();
        state.apply_shield();
        state.apply_download_target();
        let app = Self { window: window.as_weak(), state: Rc::new(RefCell::new(state)) };
        app.show_everything();
        app.connect();
        app
    }

    fn with<R>(&self, f: impl FnOnce(&AppWindow, &mut State) -> R) -> R {
        let window = self.window.unwrap();
        f(&window, &mut self.state.borrow_mut())
    }

    /// Changes the state, then shows the result.
    fn change(&self, f: impl FnOnce(&AppWindow, &mut State)) {
        self.with(f);
        self.sync();
    }

    /// Call once Chromium is running.
    pub fn engine_started(&self) {
        self.with(|_, s| {
            (0..s.spaces.len()).for_each(|space| s.create_context(space));
            s.apply_prefs();
            load_icons(&s.profile, s.known_hosts());
        });
        #[cfg(target_os = "macos")]
        self.add_menus();
        if self.with(|_, s| s.store.set_aside) {
            self.notice("Your tabs and history could not be read. Tern kept the file as state.damaged.json.");
        }
        let (app, every_5s) = (self.clone(), Timer::default());
        every_5s.start(TimerMode::Repeated, Duration::from_secs(5), move || app.tick());
        std::mem::forget(every_5s);
    }

    fn tick(&self) {
        self.change(|w, s| {
            let current = s.panes[0];
            if let Some(tab) = s.tab(current)
                && let Some(browser) = tab.browser.as_ref().filter(|_| !tab.loading)
            {
                engine::evaluate(current, browser, READ_PROGRESS, PROGRESS_SCRIPT);
            }
            if s.started.elapsed() > Duration::from_secs(60) {
                s.started = std::time::Instant::now();
                s.tidy();
                show_start_page(w, s);
            }
            if s.dirty {
                s.save();
            }
        });
    }

    /// Saves, closes every page and stops Chromium.
    pub fn quit(&self) {
        let (live, profile) = self.with(|_, s| {
            s.save();
            let ids: Vec<_> = s.all_tabs().map(|t| t.id).collect();
            ids.into_iter().for_each(|id| s.put_to_sleep(id));
            for (_, browser) in s.downloading.drain(..) {
                engine::with_host(&browser, |host| host.close_browser(1));
            }
            extensions::unwatch(None);
            s.spaces.iter_mut().for_each(|space| space.context = None);
            (s.live, s.profile.clone())
        });
        engine::stop(live);
        self.with(|_, s| {
            State::wipe(&mut s.store, &profile);
            State::empty_trash(&mut s.store, &profile);
            let _ = s.store.save(&profile);
        });
    }

    // ---- Events from Chromium ----

    pub fn handle(&self, event: Event) {
        match event {
            Event::Paint(tab, pixels) => return self.show_frame(tab, |f| f.page = Image::from_rgba8_premultiplied(pixels)),
            Event::Popup(tab, pixels) => return self.show_frame(tab, |f| f.popup = Image::from_rgba8_premultiplied(pixels)),
            #[cfg(target_os = "macos")]
            Event::Frame(tab, popup, frame) => return self.show_frame(tab, |f| if popup { f.popup = frame.image() } else { f.page = frame.image() }),
            Event::PopupRect(tab, rect) => {
                return self.show_frame(tab, |f| match rect {
                    Some([x, y, width, height]) => (f.popup_x, f.popup_y, f.popup_width, f.popup_height) = (x, y, width, height),
                    None => f.popup = Image::default(),
                });
            }
            Event::Found(tab, place) if tab == self.current() => {
                // Chromium marks the first match only when asked again, and does not scroll to it.
                let Some(y) = place else {
                    let text = self.with(|_, s| s.find_text.clone());
                    return self.find(&text, true);
                };
                // The place is in points of the screen, and the page counts in its own.
                let y = y as f64 / self.with(|_, s| s.tab(tab).map_or(1.0, |t| t.zoom));
                let script = format!("if ({y} < 0 || {y} > innerHeight - 40) scrollBy({{top: {y} - innerHeight / 3, behavior: 'instant'}})");
                return self.with_page(|b| engine::evaluate(tab, b, 0, &script));
            }
            Event::UnusedKey(tab, code, flags) => {
                let sent = self.with(|_, s| {
                    let at = s.sent.iter().position(|k| (k.0, k.1) == (code, flags))?;
                    s.sent.drain(..=at).last()
                });
                let Some((.., what)) = sent.filter(|_| tab == self.current()) else { return };
                let edit: fn(&cef::Frame) = match what {
                    "copy" => |f| f.copy(),
                    "cut" => |f| f.cut(),
                    "paste" => |f| f.paste(),
                    "select-all" => |f| f.select_all(),
                    "undo" => |f| f.undo(),
                    "redo" => |f| f.redo(),
                    _ => return self.command(what),
                };
                return self.with_page(|b| _ = b.focused_frame().as_ref().map(edit));
            }
            Event::Fullscreen(tab, true) => {
                if let Some(host) = self.with(|_, s| if s.panes.contains(&tab) { s.tab(tab).map(|t| shield::host_of(&t.url)) } else { None }) {
                    self.notice(&format!("{host} is full screen. Press Esc to leave."));
                }
            }
            Event::Cursor(cursor) => return self.window.unwrap().global::<Ui>().set_cursor(cursor),
            Event::Link(tab, link) => {
                let (host, rest) = link_parts(&link);
                return self.show_frame(tab, |f| (f.link_host, f.link_rest) = (host.into(), rest.into()));
            }
            _ => {}
        }
        self.change(|w, s| handle(w, s, event));
    }

    fn show_frame(&self, tab: TabId, change: impl FnOnce(&mut Frame)) {
        let window = self.window.unwrap();
        let ui = window.global::<Ui>();
        if self.state.borrow().press.as_ref().is_some_and(|p| p.tab.id == tab) {
            let mut frame = ui.get_extension_frame();
            change(&mut frame);
            return ui.set_extension_frame(frame);
        }
        let Some(pane) = self.state.borrow().panes.iter().position(|&t| t == tab) else { return };
        let mut frame = if pane == 0 { ui.get_left() } else { ui.get_right() };
        change(&mut frame);
        if pane == 0 { ui.set_left(frame) } else { ui.set_right(frame) }
    }

    // ---- State to screen ----

    /// Everything that only changes through settings.
    fn show_everything(&self) {
        let keys: Vec<_> = self.with(|_, s| s.store.settings.keys().cloned().collect());
        for key in keys {
            let index = self.with(|_, s| s.option(&key));
            self.apply_setting(&key, index);
        }
        self.with(|w, s| {
            let ui = w.global::<Ui>();
            show_spaces(w, s);
            ui.set_space_colors(model(SPACE_COLORS.map(color).to_vec()));
            show_pinned(w, s);
            ui.set_welcome(!s.store.welcomed);
            if s.store.sidebar_width > 0.0 {
                ui.set_sidebar_width(s.store.sidebar_width.clamp(200.0, 420.0));
                ui.set_sidebar([SidebarMode::Full, SidebarMode::Mini, SidebarMode::Hidden][s.store.sidebar_mode.min(2) as usize]);
            }
            ui.set_window_buttons(cfg!(target_os = "macos"));
            if cfg!(target_os = "macos") {
                w.global::<KeyNames>().on_local(|keys| keys.replace("Ctrl", "Cmd").replace("Alt", "Option").into());
            }
            ui.set_dev_tools(s.on("dev-tools"));
            settings::show_browsers(w, &store::installed_browsers().into_iter().map(|(name, _)| name).collect::<Vec<_>>());
            let browsers = store::installed_browsers().into_iter().map(|(name, path)| {
                let count = std::fs::read_to_string(path).ok().and_then(|j| store::read_bookmarks(&j)).map_or(0, |b| b.len());
                let tint = match name { "Chrome" => 0x1a73e8, "Edge" => 0x0f7b5f, _ => 0xff7139 };
                Choice { title: name.into(), detail: format!("{count} bookmarks").into(), letter: name[..1].into(), tint: color(tint) }
            });
            w.set_browsers(model(browsers.collect()));
            show_start_page(w, s);
        });
        self.sync();
    }

    /// Brings the screen and Chromium in line with the state.
    fn sync(&self) {
        let window = self.window.unwrap();
        let mut state = self.state.borrow_mut();
        let s = &mut *state;
        let ui = window.global::<Ui>();
        let scale = window.window().scale_factor();
        if s.split.is_some_and(|id| s.index_of(id).is_none()) {
            s.split = None;
        }

        let panes = [s.active(), s.split.or(s.panel.as_ref().map(|p| p.id)).unwrap_or(0)];
        for (pane, id) in panes.into_iter().enumerate() {
            if s.panes[pane] != id {
                if pane == 0 {
                    ui.set_left(Frame::default());
                    // What was just opened or chosen is what the toolbar and keys are about.
                    ui.set_focused_pane(0);
                } else {
                    ui.set_right(Frame::default());
                }
                show_start_page(&window, s);
                if s.tab(id).is_some_and(|t| t.kind == PageKind::History) {
                    show_history(&window, s);
                }
            }
        }
        s.panes = panes;

        let parent = native_view(&window);
        let sizes = s.sizes;
        let contexts: Vec<_> = s.spaces.iter().map(|space| space.context.clone().filter(|_| space.ready)).collect();
        let folders: Vec<_> = s.spaces.iter().map(|space| space.folder).collect();
        let rate = screen_rate(&window);
        let new_rate = engine::set_frame_rate(rate);
        let sources: Vec<_> = (0..s.spaces.len()).map(|space| s.context_for(space)).collect();
        let here = sources[s.space];
        let tabs = s.spaces.iter_mut().zip(sources).flat_map(|(space, source)| space.tabs.iter_mut().map(move |t| (source, t)));
        {
            for (source, tab) in tabs.chain(s.panel.iter_mut().map(|t| (here, t))).filter(|(_, t)| t.kind == PageKind::Web) {
                let pane = panes.iter().position(|&id| id == tab.id);
                let size = sizes[pane.unwrap_or(0)];
                let shown = pane.is_some();
                if size.0 < 1.0 {
                    continue;
                }
                if let Some(browser) = &tab.browser {
                    let resized = shown && tab.view.set(size, scale);
                    let changed = std::mem::replace(&mut tab.shown, shown) != shown;
                    #[cfg(target_os = "macos")]
                    if changed && !shown {
                        crate::frames::forget(tab.id);
                    }
                    engine::with_host(browser, |host| {
                        if changed {
                            host.was_hidden(!shown as _);
                        }
                        if new_rate {
                            host.set_windowless_frame_rate(rate);
                        }
                        if resized {
                            host.notify_screen_info_changed();
                            host.was_resized();
                        }
                        if changed && shown {
                            host.invalidate(cef::PaintElementType::VIEW);
                        }
                    });
                } else if (shown || tab.eager) && !tab.creating && tab.error.is_empty() && let Some(context) = &contexts[source] {
                    tab.view.set(size, scale);
                    (tab.creating, tab.loading) = (true, true);
                    engine::create_browser(tab.id, folders[source], &tab.url, tab.view.clone(), &mut context.clone(), parent);
                }
            }
        }

        let popup = s.press.as_ref().filter(|p| p.step == Step::Popup).map(|p| p.tab.id);
        let focused = if let Some(id) = popup { id } else if !s.page_focused { 0 } else if ui.get_focused_pane() == 1 && panes[1] != 0 { panes[1] } else { panes[0] };
        if focused != s.focused {
            for (id, on) in [(s.focused, 0), (focused, 1)] {
                if let Some(browser) = s.tab(id).and_then(|t| t.browser.clone()) {
                    engine::with_host(&browser, |host| host.set_focus(on));
                }
            }
            // Keep asking until the browser exists.
            s.focused = if s.tab(focused).is_some_and(|t| t.browser.is_some()) { focused } else { 0 };
        }

        let full = s.on("full-address");
        let space = s.space;
        s.spaces[space].fix_groups();
        let groups = &s.spaces[space].groups;
        let tabs = s.tabs().iter().enumerate().map(|(i, t)| {
            let at = groups.iter().position(|g| g.id == t.group);
            let start = at.is_some() && (i == 0 || s.tabs()[i - 1].group != t.group);
            UiTab { group: at.map_or(0, |g| g as i32 + 1), group_start: start, hidden: at.is_some_and(|g| groups[g].collapsed), ..ui_tab(s, t, full) }
        }).collect();
        let shown_groups = groups.iter().map(|g| UiGroup {
            name: g.name.as_str().into(),
            tint: color(GROUP_COLORS[g.color.min(GROUP_COLORS.len() - 1)]),
            collapsed: g.collapsed,
            count: s.tabs().iter().filter(|t| t.group == g.id).count() as i32,
        }).collect();
        update(ui.get_groups(), shown_groups, |m| ui.set_groups(m));
        update(ui.get_tabs(), tabs, |m| ui.set_tabs(m));
        ui.set_active(s.index_of(panes[0]).unwrap_or(0) as i32);
        ui.set_split(s.split.and_then(|id| s.index_of(id)).map_or(-1, |i| i as i32));
        if panes[1] == 0 {
            ui.set_focused_pane(0);
        }
        let panel = s.panel.as_ref().map(|t| ui_tab(s, t, full));
        ui.set_has_panel(panel.is_some());
        ui.set_panel(panel.unwrap_or_default());
        if ui.get_space() != s.space as i32 {
            show_extensions(&window, s);
        }
        ui.set_space(s.space as i32);
        let today = now() - now() % DAY;
        ui.set_archived(s.store.archive.iter().filter(|p| p.time >= today).count() as i32);

        let current = panes[if ui.get_focused_pane() == 1 && s.split.is_some() { 1 } else { 0 }];
        s.tell_extensions(current);
        let [trackers, ads, fingerprint, banners] = s.tab(current).map_or([0; 4], |t| t.blocked);
        ui.set_counts(ShieldCounts { trackers, ads, fingerprint, banners });
        let host = s.tab(current).map(|t| shield::host_of(&t.url)).unwrap_or_default();
        window.set_block_trackers(s.on("block-trackers") && !s.store.trackers_allowed.contains(&host));
        window.set_block_ads(s.on("block-ads") && !s.store.ads_allowed.contains(&host));

        let downloads = s.downloads.iter().rev().map(|d| Download {
            id: d.id,
            name: d.name().into(),
            status: d.status.as_str().into(),
            progress: d.progress,
            active: matches!(d.state, DownloadState::Active | DownloadState::Paused),
            paused: d.state == DownloadState::Paused,
        });
        update(ui.get_downloads(), downloads.collect(), |m| ui.set_downloads(m));

        let question = s.questions.iter().find(|q| q.tab == current).map_or(Question::default(), |q| Question {
            open: true,
            id: q.request as i32,
            site: q.site.as_str().into(),
            wants: q.wants.as_str().into(),
        });
        if ui.get_question() != question {
            s.asked = std::time::Instant::now();
            ui.set_question(question);
        }
        if s.fullscreen != 0 && !panes.contains(&s.fullscreen) {
            let left = std::mem::take(&mut s.fullscreen);
            leave_fullscreen(s, left);
            ui.set_fullscreen(false);
            window.window().set_fullscreen(false);
        }

        let wanted = s.sign_ins.iter().find(|q| q.tab == current).map(|q| (q.tab, q.site.clone()));
        let dialog_open = ui.get_dialog().open;
        let shown = match &s.editing {
            Some(Editing::SignIn(tab, site)) if dialog_open => Some((*tab, site.clone())),
            _ => None,
        };
        drop(state);
        if shown != wanted && (shown.is_some() || !dialog_open) {
            match wanted {
                Some((tab, site)) => self.edit(Editing::SignIn(tab, site)),
                None => ui.set_dialog(Dialog::default()),
            }
        }
    }

    fn apply_setting(&self, key: &str, index: i32) {
        self.with(|w, s| {
            settings::show(w, key, index);
            let (ui, theme, on) = (w.global::<Ui>(), w.global::<Theme>(), index == 1);
            match key {
                "theme" => {
                    theme.set_mode(index);
                    #[cfg(target_os = "macos")]
                    crate::mac::set_appearance(index);
                }
                "accent" => theme.set_accent(index),
                "tab-layout" => ui.set_horizontal_tabs(on),
                "sidebar-side" => ui.set_sidebar_right(on),
                "compact" => ui.set_compact(on),
                "start-pinned" => ui.set_show_pinned(on),
                "start-continue" => ui.set_show_reading(on),
                "start-report" => ui.set_show_report(on),
                "dev-tools" => ui.set_dev_tools(on),
                "third-party-cookies" | "font-size" | "min-font" | "secure-dns" => s.apply_prefs(),
                "extensions-dev" => {
                    if on {
                        (0..s.spaces.len()).for_each(|space| s.watch_extensions(space));
                    }
                    s.spaces.iter().for_each(|space| extensions::set_developer_mode(space.folder, on));
                    show_extensions(w, s);
                }
                "download-folder" | "download-ask" => s.apply_download_target(),
                _ => s.apply_shield(),
            }
            if key.starts_with("perm-") {
                show_permissions(w, s);
            }
        });
    }

    fn set_setting(&self, key: &str, index: i32) {
        self.with(|_, s| {
            s.store.settings.insert(key.into(), index);
            s.dirty = true;
        });
        self.apply_setting(key, index);
        self.sync();
    }

    // ---- Buttons and keys to state ----

    #[cfg(target_os = "macos")]
    fn add_menus(&self) {
        let (app, lists) = (self.clone(), self.clone());
        let run = move |command: &str| {
            let (app, command) = (app.clone(), command.to_string());
            // After the menu has closed.
            Timer::single_shot(Duration::ZERO, move || match command.split_once(':') {
                Some(("key", key)) => app.type_with_command(key),
                Some(("open-settings", page)) => app.open_settings(page),
                Some(("open", url)) => app.navigate(url, false),
                Some(("tab", at)) => app.select_index(at.parse().unwrap_or(0)),
                _ => app.command(&command),
            });
        };
        crate::menus::install(run, move |menu| lists.with(|_, s| {
            const MOST: usize = 25;
            let page = |p: &Page| (short(if p.title.is_empty() { &p.url } else { &p.title }), format!("open:{}", p.url));
            match menu {
                "History" => s.store.history.iter().rev().take(MOST).map(page).collect(),
                "Bookmarks" => s.store.bookmarks.iter().take(MOST).map(page).collect(),
                "Tabs" => s.tabs().iter().enumerate().map(|(i, t)| (short(&t.title), format!("tab:{i}"))).collect(),
                "Spaces" => s.spaces.iter().enumerate().map(|(i, space)| (short(&space.name), format!("space-{}", i + 1))).collect(),
                _ => Vec::new(),
            }
        }));
    }

    /// For the Edit menu: the key goes to whatever has the focus, a page or one of Tern's fields.
    #[cfg(target_os = "macos")]
    fn type_with_command(&self, key: &str) {
        use slint::platform::{Key, WindowEvent};
        let window = self.window.unwrap();
        let shift = key.chars().any(char::is_uppercase).then_some(Key::Shift);
        let held: Vec<SharedString> = [Some(Key::Control), shift].into_iter().flatten().map(Into::into).chain([key.into()]).collect();
        held.iter().for_each(|text| window.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() }));
        held.iter().rev().for_each(|text| window.window().dispatch_event(WindowEvent::KeyReleased { text: text.clone() }));
    }

    fn connect(&self) {
        let window = self.window.unwrap();
        let ui = window.global::<Ui>();
        // Gives each callback its own handle to the app.
        macro_rules! on {
            ($register:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                ui.$register(move |$($arg),*| $body);
            }};
        }
        on!(on_new_tab, |app| app.open_start());
        on!(on_select_tab, |app, i| app.select_index(i));
        on!(on_close_tab, |app, i| app.change(|_, s| {
            if let Some(id) = s.tabs().get(i as usize).map(|t| t.id) {
                s.close(id);
            }
        }));
        on!(on_select_space, |app, i| app.go_to_space(i as usize));
        on!(on_open_url, |app, url| app.navigate(&url, false));
        on!(on_open_behind, |app, url| app.change(|_, s| s.open_behind(&url)));
        on!(on_resume, |app, url| app.with(|_, s| s.resume = url.into()));
        on!(on_toggle_group, |app, index| app.change(|_, s| {
            let space = s.space;
            if let Some(group) = s.spaces[space].groups.get_mut(index as usize) {
                group.collapsed = !group.collapsed;
                s.dirty = true;
            }
        }));
        on!(on_move_tab, |app, from, steps, headers| app.change(|_, s| {
            let space = s.space;
            s.spaces[space].drop(from as usize, steps, headers);
            s.dirty = true;
        }));
        on!(on_history_changed, |app| app.with(show_history));
        on!(on_open_history, |app, i, behind| {
            let url = app.with(|_, s| s.history_rows.get(i as usize).cloned());
            if let Some(url) = url {
                app.run_menu(if behind { MenuAction::OpenBehind(url) } else { MenuAction::Open(url) });
            }
        });
        on!(on_menu, |app, what, index, x, y| app.show_menu(&what, index as usize, x, y));
        on!(on_finish_dialog, |app, name, url, color| app.finish_dialog(name.trim(), &url, color as usize));
        on!(on_remove_dialog, |app| app.remove_dialog());
        on!(on_cancel_dialog, |app| app.change(|_, s| {
            if let Some(Editing::SignIn(tab, site)) = s.editing.take() {
                s.sign_ins.retain(|q| (q.tab, &q.site) != (tab, &site));
            }
        }));
        on!(on_open_settings, |app, slug| app.open_settings(&slug));
        on!(on_back, |app| app.with_page(|b| b.go_back()));
        on!(on_forward, |app| app.with_page(|b| b.go_forward()));
        on!(on_reload, |app| app.reload());
        on!(on_toggle_bookmark, |app| app.command("bookmark"));
        on!(on_toggle_split, |app| app.command("split"));
        on!(on_toggle_shield, |app| app.command("toggle-shield"));
        on!(on_open_archive, |app| {
            app.open_list(1);
        });
        on!(on_sidebar_changed, |app| app.with(|w, s| {
            let ui = w.global::<Ui>();
            s.store.sidebar_width = ui.get_sidebar_width();
            s.store.sidebar_mode = match ui.get_sidebar() { SidebarMode::Full => 0, SidebarMode::Mini => 1, SidebarMode::Hidden => 2 };
            s.dirty = true;
        }));
        on!(on_command, |app, name| app.command(&name));
        on!(on_drag_window, |app| {
            app.window.unwrap().window().with_winit_window(|w| w.drag_window());
        });
        on!(on_open_command, |app, text| app.open_command(&text));
        on!(on_query_changed, |app| app.show_hits());
        on!(on_accept, |app, i, new_tab| app.accept(i, new_tab));
        on!(on_download_action, |app, id| app.download_action(id));
        on!(on_toggle_extension_button, |app, id| app.toggle_extension_button(&id));
        on!(on_press_extension, |app, id| app.press_extension(&id, Goal::Button));
        on!(on_extension_closed, |app| app.change(|_, s| if s.press.as_ref().is_some_and(|p| p.step == Step::Popup) { s.end_press() }));
        on!(on_find, |app, text, forward| app.find(&text, forward));
        on!(on_close_find, |app| {
            app.with_page(|b| engine::with_host(b, |h| h.stop_finding(1)));
            app.window.unwrap().global::<Ui>().set_find_open(false);
        });
        on!(on_finish_welcome, |app, engine, shield, import| app.finish_welcome(engine, shield, import));
        on!(on_choose_page_menu, |app, i| {
            let action = app.with(|w, s| {
                w.global::<Ui>().set_page_menu(PageMenu::default());
                std::mem::take(&mut s.menu).get(i as usize).cloned().unwrap_or(MenuAction::Nothing)
            });
            // Chromium waits for an answer, also when the choice was one of ours.
            engine::choose_menu_item(if let MenuAction::Page(id) = action { Some(id) } else { None });
            app.run_menu(action);
        });
        on!(on_answer, |app, id, allow| app.change(|_, s| {
            // A click meant for the page, or for the question before, must not say yes.
            if allow && s.asked.elapsed() < Duration::from_millis(500) {
                return;
            }
            if let Some(i) = s.questions.iter().position(|q| q.request as i32 == id) {
                engine::answer(s.questions.remove(i).request, allow);
            }
        }));

        on!(on_resized, |app, pane, width, height| app.change(|_, s| {
            // A popup says itself how big it is.
            let Some(size) = s.sizes.get_mut(pane as usize) else { return };
            *size = (width, height);
            // The question moved, so the next click may not be meant for it.
            s.asked = std::time::Instant::now();
        }));
        on!(on_focus_page, |app, focused| app.change(|_, s| s.page_focused = focused));
        on!(on_pointer, |app, pane, event, x, y| app.pointer(pane, event, x, y));
        on!(on_pointer_left, |app, pane| if !app.with(|_, s| s.dragging) { app.with_pane(pane, |host| host.send_mouse_move_event(Some(&input::mouse(-1.0, -1.0, &Default::default(), false)), 1)) });
        let rest = std::cell::Cell::new((0.0f32, 0.0f32));
        on!(on_scroll, |app, pane, event, x, y| app.with_pane(pane, |host| {
            #[cfg(target_os = "macos")]
            let smooth = crate::mac::scrolls_smoothly();
            #[cfg(not(target_os = "macos"))]
            let smooth = false;
            // Chromium takes whole points only. What is left over goes with the next one.
            let (dx, dy) = (rest.get().0 + event.delta_x, rest.get().1 + event.delta_y);
            rest.set((dx.fract(), dy.fract()));
            host.send_mouse_wheel_event(Some(&input::wheel(x, y, &event.modifiers, smooth)), dx as i32, dy as i32);
        }));
        on!(on_key, |app, event, pressed| app.key(event, pressed));
        on!(on_shortcut, |app, event| shortcut(&event).inspect(|name| app.command(name)).is_some() || app.extension_shortcut(&event));

        let options = window.global::<Settings>();
        options.on_matches(|page, query| settings::matches(&page, &query));
        let app = self.clone();
        options.on_changed(move |key, index| match key.split_once('-') {
            Some(("ext", id)) => extensions::set_on(app.with(|_, s| s.source().folder), id, index == 1),
            Some(("bar", id)) => app.toggle_extension_button(id),
            _ => app.set_setting(&key, index),
        });
        let app = self.clone();
        options.on_action(move |key| app.setting_button(&key));
    }

    fn focus_page(&self) {
        self.window.unwrap().invoke_focus_content();
    }

    fn with_pane(&self, pane: i32, f: impl FnOnce(cef::BrowserHost)) {
        let browser = self.with(|_, s| {
            let id = s.panes.get(pane as usize).copied().or(s.press.as_ref().map(|p| p.tab.id))?;
            s.tab(id).and_then(|t| t.browser.clone())
        });
        if let Some(browser) = browser {
            engine::with_host(&browser, f);
        }
    }

    /// The tab the toolbar is about.
    fn current(&self) -> TabId {
        self.with(|w, s| if s.split.is_some() && w.global::<Ui>().get_focused_pane() == 1 { s.panes[1] } else { s.panes[0] })
    }

    fn with_page(&self, f: impl FnOnce(&Browser)) {
        let id = self.current();
        let browser = self.with(|_, s| s.tab(id).and_then(|t| t.browser.clone()));
        browser.as_ref().map(f);
    }

    fn pointer(&self, pane: i32, event: slint::language::PointerEvent, x: f32, y: f32) {
        use slint::language::{PointerEventButton as Button, PointerEventKind as Kind};
        // Holding Control turns a click into a right click on a Mac.
        let right = cfg!(target_os = "macos") && event.button == Button::Left && event.modifiers.meta && event.kind != Kind::Move;
        let (button, flag) = match event.button {
            Button::Left if right => (MouseButtonType::RIGHT, false),
            Button::Left => (MouseButtonType::LEFT, true),
            Button::Right => (MouseButtonType::RIGHT, false),
            Button::Middle => (MouseButtonType::MIDDLE, false),
            Button::Back if event.kind == Kind::Down => return self.with_page(|b| b.go_back()),
            Button::Forward if event.kind == Kind::Down => return self.with_page(|b| b.go_forward()),
            Button::Back | Button::Forward => return,
            _ => (MouseButtonType::LEFT, false),
        };
        match event.kind {
            Kind::Down | Kind::Up => {
                let up = event.kind == Kind::Up;
                let clicks = self.with(|_, s| {
                    if flag {
                        s.dragging = !up;
                    }
                    if !up {
                        // Clicks close together in time and place count as double and triple clicks.
                        let (px, py, at, count) = s.click;
                        let time = std::time::Instant::now();
                        let again = time - at < Duration::from_millis(400) && (px - x).abs() < 4.0 && (py - y).abs() < 4.0;
                        s.click = (x, y, time, if again { count % 3 + 1 } else { 1 });
                    }
                    s.click.3.max(1)
                });
                if !up {
                    self.sync();
                }
                self.with_pane(pane, |host| host.send_mouse_click_event(Some(&input::mouse(x, y, &event.modifiers, flag && !up)), button, up as _, clicks));
            }
            Kind::Move => {
                // Slint does not say which button is held during a move.
                let dragging = self.with(|_, s| s.dragging);
                self.with_pane(pane, |host| host.send_mouse_move_event(Some(&input::mouse(x, y, &event.modifiers, dragging)), 0));
            }
            // The system took the pointer away, so the button never comes up.
            _ => {
                if self.with(|_, s| std::mem::take(&mut s.dragging)) {
                    self.with_pane(pane, |host| host.send_mouse_click_event(Some(&input::mouse(x, y, &event.modifiers, false)), MouseButtonType::LEFT, 1, 1));
                }
            }
        }
    }

    /// Puts an extension in the toolbar of this Space, or takes it out.
    fn toggle_extension_button(&self, id: &str) {
        self.with(|w, s| {
            let toolbar = &mut s.spaces[s.space].toolbar;
            match toolbar.iter().position(|shown| shown == id) {
                Some(at) => _ = toolbar.remove(at),
                None => toolbar.push(id.into()),
            }
            s.dirty = true;
            show_extensions(w, s);
        });
    }

    fn press_extension(&self, id: &str, goal: Goal) {
        let window = self.window.unwrap();
        window.global::<Ui>().set_overlay(Overlay::None);
        self.change(|w, s| s.press_extension(id, goal, native_view(w)));
    }

    /// Tern's own shortcuts come first, then these, then the page's.
    fn extension_shortcut(&self, event: &slint::language::KeyEvent) -> bool {
        let code = input::code(event);
        let found = self.with(|_, s| {
            let all = s.source().extensions.iter().flatten().filter(|e| e.on);
            all.flat_map(|e| e.shortcuts.iter().map(|k| (e.id.clone(), k))).find(|(_, k)| k.1 == code).map(|(id, k)| (id, k.0.clone()))
        });
        let Some((id, name)) = found else { return false };
        if !event.repeat {
            self.press_extension(&id, if name == "_execute_action" { Goal::Button } else { Goal::Shortcut(name) });
        }
        true
    }

    /// Returns false for shortcuts, so the window can act on them.
    fn key(&self, event: slint::language::KeyEvent, pressed: bool) -> bool {
        let escape = event.text == SharedString::from(slint::platform::Key::Escape);
        let window = self.window.unwrap();
        let ui = window.global::<Ui>();
        // A panel that opened by itself, like Downloads, leaves the keyboard with the page.
        if escape && pressed && ui.get_overlay() != Overlay::None {
            ui.set_overlay(Overlay::None);
            return true;
        }
        if escape && pressed && ui.get_page_menu().open {
            ui.invoke_choose_page_menu(-1);
            return true;
        }
        let popup = self.with(|_, s| s.press.as_ref().filter(|p| p.step == Step::Popup).map(|p| p.tab.id));
        let id = popup.unwrap_or_else(|| self.current());
        let page = self.with(|_, s| s.tab(id).and_then(|t| Some((t.browser.clone()?, t.opened))));
        let Some((browser, opened)) = page else { return false };
        let name = shortcut(&event);
        // Sites have shortcuts of their own, so they go first. `Event::UnusedKey` brings back
        // what they do not use. A page cannot take the ones that lead away from it, and one
        // that is not there yet cannot answer.
        if name.is_some_and(|n| !opened || is_reserved(n)) {
            return false;
        }
        if pressed && name.is_none() && popup.is_none() && self.extension_shortcut(&event) {
            return true;
        }
        if pressed && let Some(what) = name.or_else(|| edit(&event)) {
            let (code, flags) = input::code(&event);
            self.with(|_, s| {
                s.sent.push((code, flags, what));
                // Those a page did use are never answered.
                if s.sent.len() > 20 {
                    s.sent.remove(0);
                }
            });
        }
        engine::with_host(&browser, |host| {
            if pressed && escape && host.is_fullscreen() == 1 {
                host.exit_fullscreen(1);
            }
            input::key(&host, &event, pressed);
        });
        true
    }

    fn open_start(&self) {
        self.change(|_, s| {
            let tab = s.new_tab(PageKind::Start, "", "New tab");
            let next = s.option("new-tab-position") == 0;
            let id = s.add(tab, next);
            s.select(id);
        });
        self.window.unwrap().global::<Ui>().set_overlay(Overlay::None);
        self.focus_page();
    }

    fn select_index(&self, index: i32) {
        self.change(|w, s| {
            if let Some(id) = s.tabs().get(index as usize).map(|t| t.id) {
                s.select(id);
                w.global::<Ui>().set_focused_pane(0);
            }
        });
        self.focus_page();
    }

    fn go_to_space(&self, space: usize) {
        if space >= self.with(|_, s| s.spaces.len()) {
            return;
        }
        self.change(|_, s| {
            s.space = space;
            s.split = None;
            if s.tabs().is_empty() {
                let tab = s.new_tab(PageKind::Start, "", "New tab");
                let id = s.add(tab, false);
                s.select(id);
            }
            s.dirty = true;
        });
        self.focus_page();
    }

    fn navigate(&self, url: &str, new_tab: bool) {
        if let Some(slug) = url.strip_prefix("tern://settings") {
            return self.open_settings(slug.trim_matches('/'));
        }
        if url.trim_end_matches('/') == "tern://history" {
            return self.command("history");
        }
        let current = self.current();
        self.change(|_, s| {
            let own = s.tab(current).is_some_and(|t| matches!(t.kind, PageKind::Settings | PageKind::History));
            if new_tab || own {
                let tab = s.new_tab(PageKind::Web, url, &shield::host_of(url));
                let next = s.option("new-tab-position") == 0;
                let id = s.add(tab, next);
                s.select(id);
            } else {
                if let Some(tab) = s.tab(current) {
                    tab.upgraded.clear();
                }
                s.load(current, url);
            }
        });
        self.window.unwrap().global::<Ui>().set_overlay(Overlay::None);
        self.focus_page();
    }

    fn open_settings(&self, slug: &str) {
        self.with(|w, s| {
            if slug == "extensions" {
                s.watch_extensions(s.context_for(s.space));
            }
            let options = w.global::<Settings>();
            if let Some(i) = options.get_pages().iter().position(|p| p.slug == slug) {
                options.set_page(i as i32);
            }
        });
        self.open_own_page(PageKind::Settings, "tern://settings", "Settings");
    }

    /// Opens one of Tern's own pages, or the tab that already shows it.
    fn open_own_page(&self, kind: PageKind, url: &str, title: &str) {
        self.change(|w, s| {
            let open = s.tabs().iter().find(|t| t.kind == kind).map(|t| t.id);
            let id = open.unwrap_or_else(|| {
                let tab = s.new_tab(kind, url, title);
                s.add(tab, true)
            });
            s.select(id);
            w.global::<Ui>().set_focused_pane(0);
            w.global::<Ui>().set_overlay(Overlay::None);
        });
        self.focus_page();
    }

    fn reload(&self) {
        let id = self.current();
        self.change(|_, s| match s.tab(id).and_then(|t| t.browser.as_ref().filter(|_| t.loading)) {
            Some(browser) => browser.stop_load(),
            None => s.reload(id, false),
        });
    }

    fn step_tab(&self, by: i32) {
        let next = self.with(|_, s| {
            let (count, at) = (s.tabs().len() as i32, s.index_of(s.active()).unwrap_or(0) as i32);
            (at + by).rem_euclid(count.max(1))
        });
        self.select_index(next);
    }

    fn find(&self, text: &str, forward: bool) {
        // Chromium treats the same text again as "next match".
        let again = self.with(|_, s| std::mem::replace(&mut s.find_text, text.into()) == text);
        self.with_page(|b| {
            engine::with_host(b, |host| {
                if text.is_empty() { host.stop_finding(1) } else { host.find(Some(&text.into()), forward as _, 0, again as _) }
            })
        });
    }

    fn notice(&self, text: &str) {
        notice(&self.window.unwrap(), text);
    }

    fn command(&self, name: &str) {
        let id = self.current();
        let window = self.window.unwrap();
        let ui = window.global::<Ui>();
        match name {
            "new-tab" => self.open_start(),
            "close-tab" => {
                self.change(|_, s| s.close(id));
                self.focus_page();
            }
            "reopen-tab" => {
                if let Some(page) = self.with(|_, s| s.closed.pop()) {
                    self.navigate(&page.url, true);
                }
            }
            "split" => self.change(|w, s| {
                let ui = w.global::<Ui>();
                if s.split.take().is_some() {
                    return;
                }
                // The most recently used other tab goes on the right.
                let active = s.active();
                let other = s.tabs().iter().filter(|t| t.id != active).max_by_key(|t| t.last_used).map(|t| t.id);
                s.split = Some(other.unwrap_or_else(|| {
                    let tab = s.new_tab(PageKind::Start, "", "New tab");
                    s.add(tab, true)
                }));
                ui.set_focused_pane(1);
            }),
            "bookmark" => {
                let known = self.with(|_, s| {
                    let Some(tab) = s.tab(id).filter(|t| t.kind == PageKind::Web) else { return None };
                    let page = Page { url: tab.url.clone(), title: tab.title.clone(), time: now(), ..Default::default() };
                    if s.store.bookmarks.iter().any(|b| b.url == page.url) {
                        return Some(page.url);
                    }
                    s.store.bookmarks.push(page);
                    s.dirty = true;
                    None
                });
                match known {
                    Some(url) => self.edit(Editing::Bookmark(url)),
                    None => self.sync(),
                }
            }
            "add-bookmark" => self.edit(Editing::NewBookmark),
            "add-pin" => self.edit(Editing::NewPin { name: String::new(), url: String::new() }),
            "new-space" => self.edit(Editing::NewSpace),
            "pin" => {
                let Some((name, url)) = self.with(|_, s| s.tab(id).filter(|t| t.kind == PageKind::Web).map(|t| (t.title.clone(), t.url.clone()))) else { return };
                match self.with(|_, s| s.pins.iter().position(|p| p.url == url)) {
                    Some(at) => self.run_menu(MenuAction::RemovePin(at)),
                    None => self.edit(Editing::NewPin { name, url }),
                }
            }
            "back" => self.with_page(|b| b.go_back()),
            "forward" => self.with_page(|b| b.go_forward()),
            "reload" => self.reload(),
            "settings" => self.open_settings(""),
            "extensions" => {
                self.with(|_, s| s.watch_extensions(s.context_for(s.space)));
                ui.invoke_toggle_overlay(Overlay::Extensions);
            }
            "command-bar" => self.open_command(""),
            "address" => self.open_command(&ui.get_current().url),
            "next-tab" => self.step_tab(1),
            "previous-tab" => self.step_tab(-1),
            "hard-reload" => self.change(|_, s| s.reload(id, true)),
            "print" => self.with_page(|b| engine::with_host(b, |h| h.print())),
            "history" => self.open_own_page(PageKind::History, "tern://history", "History"),
            "bookmarks" => self.open_list(3),
            "view-source" => {
                if let Some(url) = self.with(|_, s| s.tab(id).map(|t| t.url.clone())).filter(|u| shield::is_web(u)) {
                    self.navigate(&format!("view-source:{url}"), true);
                }
            }
            "find-next" | "find-previous" => {
                let text = self.with(|_, s| s.find_text.clone());
                if text.is_empty() { ui.set_find_open(true) } else { self.find(&text, name == "find-next") }
            }
            "minimize-window" => window.window().set_minimized(true),
            "full-screen" => window.window().set_fullscreen(!window.window().is_fullscreen()),
            "toggle-shield" => {
                let off = self.with(|_, s| s.option("shield-level") == 2);
                if off {
                    self.set_setting("shield-level", 0);
                }
                self.change(|_, s| {
                    let Some(host) = s.tab(id).map(|t| shield::host_of(&t.url)).filter(|h| !h.is_empty()) else { return };
                    if !s.store.paused_hosts.remove(&host) && !off {
                        s.store.paused_hosts.insert(host);
                    }
                    s.dirty = true;
                    s.apply_shield();
                    s.reload(id, false);
                });
            }
            // Per site. A switch that is off in settings turns it on everywhere first.
            "site-trackers" | "site-ads" => {
                let key = if name == "site-ads" { "block-ads" } else { "block-trackers" };
                let off = self.with(|_, s| !s.on(key));
                if off {
                    self.set_setting(key, 1);
                }
                self.change(|_, s| {
                    let Some(host) = s.tab(id).map(|t| shield::host_of(&t.url)).filter(|h| !h.is_empty()) else { return };
                    let allowed = if key == "block-ads" { &mut s.store.ads_allowed } else { &mut s.store.trackers_allowed };
                    if !allowed.remove(&host) && !off {
                        allowed.insert(host);
                    }
                    s.dirty = true;
                    s.apply_shield();
                    s.reload(id, false);
                });
            }
            "clear-site-cookies" | "clear-site-cache" => {
                let done = self.with(|_, s| {
                    let url = s.tab(id).map(|t| t.url.clone()).filter(|u| shield::is_web(u))?;
                    let host = shield::host_of(&url);
                    if name == "clear-site-cookies" {
                        engine::delete_cookies_of(s.source().context.as_ref()?, &host);
                    } else {
                        // ponytail: Chromium empties its file cache only for every site at once.
                        // This takes the site's own caches, and the reload skips the file cache.
                        let browser = s.tab(id)?.browser.clone()?;
                        for scheme in ["https", "http"] {
                            for at in [host.clone(), format!("www.{host}")] {
                                let params = serde_json::json!({"origin": format!("{scheme}://{at}"), "storageTypes": "cache_storage,service_workers,shader_cache"});
                                engine::tell(&browser, None, 0, "Storage.clearDataForOrigin", params);
                            }
                        }
                    }
                    s.reload(id, true);
                    Some(host)
                });
                self.sync();
                if let Some(host) = done {
                    let what = if name == "clear-site-cookies" { "Cookies" } else { "Cache" };
                    self.notice(&format!("{what} cleared for {host}"));
                }
            }
            "allow-insecure" => self.change(|_, s| {
                let Some(url) = s.tab(id).map(|t| t.url.clone()) else { return };
                s.insecure_hosts.insert(shield::host_of(&url));
                s.apply_shield();
                s.load(id, &url.replacen("https://", "http://", 1));
            }),
            "zoom-in" | "zoom-out" | "zoom-reset" => self.change(|_, s| {
                let Some(tab) = s.tab(id) else { return };
                tab.zoom = match name {
                    "zoom-in" => (tab.zoom * 1.1).min(5.0),
                    "zoom-out" => (tab.zoom / 1.1).max(0.25),
                    _ => 1.0,
                };
                apply_zoom(tab);
            }),
            "copy-address" => {
                let url = self.with(|_, s| s.tab(id).map(|t| t.url.clone())).unwrap_or_default();
                if !url.is_empty() {
                    copy_text(&url);
                    self.notice("Address copied");
                }
            }
            "dev-tools" => self.with_page(|b| engine::with_host(b, |h| h.show_dev_tools(None, None, None, None))),
            "find" => ui.set_find_open(true),
            "downloads" => ui.set_overlay(Overlay::Downloads),
            "toggle-downloads" => ui.invoke_toggle_overlay(Overlay::Downloads),
            "sidebar" => ui.invoke_hide_sidebar(),
            "minimize-sidebar" => ui.invoke_cycle_sidebar(),
            "layout" => {
                let horizontal = self.with(|_, s| s.on("tab-layout"));
                self.set_setting("tab-layout", !horizontal as i32);
            }
            "theme" => {
                let dark = window.global::<Theme>().get_dark();
                self.set_setting("theme", if dark { 1 } else { 2 });
            }
            _ => {
                if let Some(space) = name.strip_prefix("move-to-").and_then(|n| n.parse::<usize>().ok()) {
                    self.move_to_space(id, space);
                }
                if let Some(space) = name.strip_prefix("space-").and_then(|n| n.parse::<usize>().ok()) {
                    self.go_to_space(space - 1);
                }
            }
        }
    }

    fn run_menu(&self, action: MenuAction) {
        let with_tab = |id: TabId, f: &dyn Fn(&Browser)| {
            if let Some(browser) = self.with(|_, s| s.tab(id).and_then(|t| t.browser.clone())) {
                f(&browser);
            }
        };
        match action {
            MenuAction::Nothing | MenuAction::Page(_) => {}
            MenuAction::Command(name) => self.command(name),
            MenuAction::Open(url) => self.navigate(&url, true),
            MenuAction::OpenBehind(url) => self.change(|_, s| s.open_behind(&url)),
            MenuAction::OpenInSplit(url) => self.change(|w, s| {
                let tab = s.new_tab(PageKind::Web, &url, &shield::host_of(&url));
                s.split = Some(s.add(tab, true));
                w.global::<Ui>().set_focused_pane(1);
            }),
            MenuAction::OpenInSpace(space, url) => {
                self.go_to_space(space);
                self.navigate(&url, true);
            }
            MenuAction::Copy(text) => {
                copy_text(&text);
                self.notice("Address copied");
            }
            MenuAction::Save(id, url) => with_tab(id, &|b| engine::with_host(b, |h| h.start_download(Some(&url.as_str().into())))),
            MenuAction::Inspect(id, x, y) => with_tab(id, &|b| engine::with_host(b, |h| h.show_dev_tools(None, None, None, Some(&cef::Point { x, y })))),
            MenuAction::Reload(id) => self.change(|_, s| s.reload(id, false)),
            MenuAction::Mute(id) => with_tab(id, &|b| engine::with_host(b, |h| h.set_audio_muted(1 - h.is_audio_muted()))),
            MenuAction::Duplicate(id) => self.change(|_, s| {
                let Some((at, url, title)) = s.index_of(id).map(|i| (i, s.tabs()[i].url.clone(), s.tabs()[i].title.clone())) else { return };
                let tab = s.new_tab(PageKind::Web, &url, &title);
                let new = tab.id;
                s.spaces[s.space].tabs.insert(at + 1, tab);
                s.select(new);
            }),
            MenuAction::Close(ids) => {
                self.change(|_, s| ids.into_iter().for_each(|id| s.close(id)));
                self.focus_page();
            }
            MenuAction::Group(ids, group) => {
                let (id, new) = self.with(|_, s| {
                    let (space, id) = (s.space, group.unwrap_or_else(|| s.new_group_id()));
                    s.spaces[space].group(&ids, id);
                    s.dirty = true;
                    (id, group.is_none())
                });
                self.sync();
                // A new group asks for its name, as in Chrome.
                if new {
                    self.edit(Editing::Group(id));
                }
            }
            MenuAction::Ungroup(ids) => self.change(|_, s| {
                let space = s.space;
                s.spaces[space].tabs.iter_mut().filter(|t| ids.contains(&t.id)).for_each(|t| t.group = 0);
                s.dirty = true;
            }),
            MenuAction::ToggleGroup(id) => self.change(|_, s| {
                let space = s.space;
                s.spaces[space].groups.iter_mut().filter(|g| g.id == id).for_each(|g| g.collapsed = !g.collapsed);
                s.dirty = true;
            }),
            MenuAction::MoveToSpace(id, space) => self.move_to_space(id, space),
            MenuAction::Edit(what) => self.edit(what),
            MenuAction::MovePin(from, to) => self.with(|w, s| {
                let pin = s.pins.remove(from);
                s.pins.insert(to, pin);
                s.dirty = true;
                show_pinned(w, s);
            }),
            MenuAction::RemovePin(at) => {
                self.with(|w, s| {
                    s.unpin(at);
                    show_pinned(w, s);
                });
                self.notice("Unpinned");
            }
            MenuAction::RemoveBookmark(url) => {
                self.change(|_, s| {
                    s.store.bookmarks.retain(|b| b.url != url);
                    s.dirty = true;
                });
                self.refresh_list();
                self.notice("Bookmark removed");
            }
            MenuAction::ForgetPage(url) => self.forget(|p| p.url == url),
            MenuAction::ForgetSite(host) => self.forget(|p| shield::host_of(&p.url) == host),
            MenuAction::ForgetSince(time) => self.forget(|p| p.time >= time),
        }
    }

    fn forget(&self, gone: impl Fn(&Page) -> bool) {
        self.change(|w, s| {
            s.forget_history(gone);
            show_pinned(w, s);
            show_history(w, s);
        });
        self.refresh_list();
    }

    /// Updates the command bar after something in it was removed.
    fn refresh_list(&self) {
        if self.window.unwrap().global::<Ui>().get_overlay() == Overlay::Command {
            self.show_hits();
        }
    }

    /// Right click on something that belongs to Tern. Pages go through `Event::Menu`.
    fn show_menu(&self, what: &str, index: usize, x: f32, y: f32) {
        use MenuAction as Do;
        let current = self.current();
        self.with(|w, s| {
            let mut lines: Vec<MenuLine> = Vec::new();
            let mut add = |text: &str, action| lines.push((text.into(), action));
            match what {
                "tab" => {
                    let Some(tab) = s.tabs().get(index) else { return };
                    let (id, url) = (tab.id, tab.url.clone());
                    let ids: Vec<_> = s.tabs().iter().map(|t| t.id).collect();
                    add("New tab", Do::Command("new-tab"));
                    if tab.kind == PageKind::Web {
                        add("", Do::Nothing);
                        add("Reload", Do::Reload(id));
                        add("Duplicate", Do::Duplicate(id));
                        let muted = tab.browser.as_ref().and_then(|b| b.host()).is_some_and(|h| h.is_audio_muted() == 1);
                        if tab.browser.is_some() {
                            add(if muted { "Unmute tab" } else { "Mute tab" }, Do::Mute(id));
                        }
                        match s.pins.iter().position(|p| p.url == url) {
                            Some(at) => add("Unpin this site", Do::RemovePin(at)),
                            None => add("Pin this site", Do::Edit(Editing::NewPin { name: tab.title.clone(), url: url.clone() })),
                        }
                        add("Copy address", Do::Copy(url));
                        add("", Do::Nothing);
                        let groups = &s.spaces[s.space].groups;
                        if tab.group == 0 {
                            add("Add to new group", Do::Group(vec![id], None));
                        }
                        for g in groups.iter().filter(|g| g.id != tab.group) {
                            add(&format!("{} {}", if tab.group == 0 { "Add to" } else { "Move to" }, group_name(g)), Do::Group(vec![id], Some(g.id)));
                        }
                        if tab.group != 0 {
                            add("Remove from group", Do::Ungroup(vec![id]));
                        }
                        add("", Do::Nothing);
                        for (i, space) in s.spaces.iter().enumerate().filter(|(i, _)| *i != s.space) {
                            add(&format!("Move to {}", space.name), Do::MoveToSpace(id, i));
                        }
                    }
                    add("", Do::Nothing);
                    add("Close", Do::Close(vec![id]));
                    if ids.len() > 1 {
                        add("Close other tabs", Do::Close(ids.iter().copied().filter(|&i| i != id).collect()));
                    }
                    if index + 1 < ids.len() {
                        add(if s.on("tab-layout") { "Close tabs to the right" } else { "Close tabs below" }, Do::Close(ids[index + 1..].to_vec()));
                    }
                    if !s.closed.is_empty() {
                        add("Reopen closed tab", Do::Command("reopen-tab"));
                    }
                }
                "group" => {
                    let Some(group) = s.spaces[s.space].groups.get(index) else { return };
                    let members: Vec<_> = s.tabs().iter().filter(|t| t.group == group.id).collect();
                    let ids: Vec<_> = members.iter().map(|t| t.id).collect();
                    let links = members.iter().filter(|t| t.kind == PageKind::Web).map(|t| t.url.as_str()).collect::<Vec<_>>().join("\n");
                    add("Edit group", Do::Edit(Editing::Group(group.id)));
                    add(if group.collapsed { "Expand" } else { "Collapse" }, Do::ToggleGroup(group.id));
                    if !links.is_empty() {
                        add("Copy links", Do::Copy(links));
                    }
                    add("", Do::Nothing);
                    add("Ungroup", Do::Ungroup(ids.clone()));
                    add("Close group", Do::Close(ids));
                }
                "tabs" => {
                    add("New tab", Do::Command("new-tab"));
                    if !s.closed.is_empty() {
                        add("Reopen closed tab", Do::Command("reopen-tab"));
                    }
                }
                "pin" => {
                    let Some(pin) = s.pins.get(index) else { return };
                    add("Open in new tab", Do::Open(pin.url.clone()));
                    add("Open in the background", Do::OpenBehind(pin.url.clone()));
                    add("Copy address", Do::Copy(pin.url.clone()));
                    add("", Do::Nothing);
                    add("Edit", Do::Edit(Editing::Pin(index)));
                    if index > 3 {
                        add("Show in the sidebar", Do::MovePin(index, 3));
                    }
                    if index > 0 {
                        add("Move left", Do::MovePin(index, index - 1));
                    }
                    if index + 1 < s.pins.len() {
                        add("Move right", Do::MovePin(index, index + 1));
                    }
                    add("Unpin", Do::RemovePin(index));
                    add("", Do::Nothing);
                    add("Pin another site", Do::Command("add-pin"));
                }
                "space" => {
                    let Some(space) = s.spaces.get(index) else { return };
                    add(&format!("Edit {}", space.name), Do::Edit(Editing::Space(index)));
                    if s.spaces.len() > 1 {
                        add(&format!("Delete {}", space.name), Do::Edit(Editing::DeleteSpace(index)));
                    }
                    add("", Do::Nothing);
                    add("New Space", Do::Command("new-space"));
                }
                "history" => {
                    let Some(url) = s.history_rows.get(index) else { return };
                    let host = shield::host_of(url);
                    add("Open in new tab", Do::Open(url.clone()));
                    add("Open in the background", Do::OpenBehind(url.clone()));
                    add("Copy address", Do::Copy(url.clone()));
                    if !s.pins.iter().any(|p| p.url == *url) {
                        add("Pin this site", Do::Edit(Editing::NewPin { name: host.clone(), url: url.clone() }));
                    }
                    add("", Do::Nothing);
                    if w.global::<Ui>().get_history_view() == 0 {
                        add("Remove from history", Do::ForgetPage(url.clone()));
                    }
                    add(&format!("Remove everything from {host}"), Do::ForgetSite(host));
                }
                "clear-history" => {
                    add("Clear the last hour", Do::ForgetSince(now() - HOUR));
                    add("Clear today", Do::ForgetSince(midnight()));
                    add("Clear all history", Do::ForgetSince(0));
                }
                "star" => {
                    let url = s.tab(current).map(|t| t.url.clone()).unwrap_or_default();
                    add(if s.store.bookmarks.iter().any(|b| b.url == url) { "Edit bookmark" } else { "Bookmark this page" }, Do::Command("bookmark"));
                    add("Show all bookmarks", Do::Command("bookmarks"));
                }
                _ => {
                    let Some(Action::Open(url) | Action::Restore(url)) = s.actions.get(index) else { return };
                    add("Open in new tab", Do::Open(url.clone()));
                    add("Open in the background", Do::OpenBehind(url.clone()));
                    add("Copy address", Do::Copy(url.clone()));
                    if s.store.bookmarks.iter().any(|b| b.url == *url) {
                        add("", Do::Nothing);
                        add("Edit bookmark", Do::Edit(Editing::Bookmark(url.clone())));
                        add("Remove bookmark", Do::RemoveBookmark(url.clone()));
                    }
                    if s.store.history.iter().any(|p| p.url == *url) {
                        add("", Do::Nothing);
                        add("Remove from history", Do::ForgetPage(url.clone()));
                    }
                }
            }
            open_menu(w, s, x, y, lines);
        });
    }

    /// Shows the dialog for `what`.
    fn edit(&self, what: Editing) {
        self.with(|w, s| {
            let color_of = |tint: u32| SPACE_COLORS.iter().position(|&c| c == tint).unwrap_or(0) as i32;
            let page = |title: &str, name: &str, url: &str, ok: &str, remove: &str| Dialog {
                title: title.into(), has_name: true, name: name.into(), has_url: true, url: url.into(), ok: ok.into(), remove: remove.into(), ..Default::default()
            };
            let dialog = match &what {
                Editing::NewPin { name, url } => page("Pin a site", name, url, "Pin", ""),
                Editing::Pin(at) => {
                    let Some(pin) = s.pins.get(*at) else { return };
                    page("Edit pinned site", &pin.name, &pin.url, "Save", "Unpin")
                }
                Editing::NewBookmark => page("Add a bookmark", "", "", "Add", ""),
                Editing::Bookmark(url) => {
                    let Some(mark) = s.store.bookmarks.iter().find(|b| b.url == *url) else { return };
                    page("Edit bookmark", &mark.title, &mark.url, "Save", "Remove")
                }
                Editing::NewSpace => {
                    let unused = SPACE_COLORS.iter().position(|c| s.spaces.iter().all(|sp| sp.tint != *c)).unwrap_or(0);
                    let text = "It gets its own tabs, and its own cookies and logins.";
                    Dialog { title: "New Space".into(), text: text.into(), has_name: true, has_color: true, color: unused as i32, ok: "Create".into(), ..Default::default() }
                }
                Editing::Group(id) => {
                    let Some(group) = s.spaces[s.space].groups.iter().find(|g| g.id == *id) else { return };
                    let title = if group.name.is_empty() { "Name this group" } else { "Edit group" };
                    Dialog { title: title.into(), has_name: true, name: group.name.as_str().into(), has_color: true, color: group.color as i32, ok: "Save".into(), remove: "Ungroup".into(), ..Default::default() }
                }
                Editing::Space(at) => {
                    let Some(space) = s.spaces.get(*at) else { return };
                    let remove = if s.spaces.len() > 1 { "Delete" } else { "" };
                    Dialog { title: "Edit Space".into(), has_name: true, name: space.name.as_str().into(), has_color: true, color: color_of(space.tint), ok: "Save".into(), remove: remove.into(), ..Default::default() }
                }
                Editing::SignIn(tab, site) => {
                    let Some(q) = s.sign_ins.iter().find(|q| (q.tab, &q.site) == (*tab, site)) else { return };
                    let mut text = format!("{} {site} asks for a user name and password.", if q.proxy { "The proxy" } else { "The site" });
                    // A page can load something from another site and make it look like its own question.
                    let here = s.tabs().iter().find(|t| t.id == *tab && t.opened).map(|t| shield::host_of(&t.url)).unwrap_or_default();
                    if !q.proxy && !here.is_empty() && here != shield::host_of(&format!("http://{site}")) {
                        text += &format!(" You are still on {here}, which is another site.");
                    }
                    if !q.encrypted {
                        text += " The connection is not encrypted, so others on the network can read what you send.";
                    }
                    let error = if s.signed_in == (*tab, site.clone()) { "That user name or password was not accepted." } else { "" };
                    Dialog { title: "Sign in".into(), text: text.into(), has_name: true, sign_in: true, ok: "Sign in".into(), error: error.into(), ..Default::default() }
                }
                Editing::DeleteSpace(at) => {
                    let Some(space) = s.spaces.get(*at) else { return };
                    let tabs = match space.tabs.iter().filter(|t| t.kind == PageKind::Web).count() { 0 => String::new(), 1 => "closes its tab and ".into(), n => format!("closes its {n} tabs and ") };
                    let text = format!("This {tabs}signs you out of every site in it. It cannot be undone. Bookmarks and history stay.");
                    Dialog { title: format!("Delete {}?", space.name).into(), text: text.into(), ok: "Delete".into(), danger: true, ..Default::default() }
                }
            };
            let colors: &[u32] = if matches!(what, Editing::Group(_)) { &GROUP_COLORS } else { &SPACE_COLORS };
            s.editing = Some(what);
            let ui = w.global::<Ui>();
            ui.set_space_colors(model(colors.iter().copied().map(color).collect()));
            // Off first, so the fields start with the new text.
            ui.set_dialog(Dialog::default());
            ui.set_overlay(Overlay::None);
            ui.set_dialog(Dialog { open: true, ..dialog });
        });
    }

    fn finish_dialog(&self, name: &str, url: &str, color: usize) {
        let Some(what) = self.with(|_, s| s.editing.clone()) else { return };
        if let Editing::SignIn(tab, site) = what {
            // Closed first, or it would still look open when the next question arrives.
            self.window.unwrap().global::<Ui>().set_dialog(Dialog::default());
            return self.change(|_, s| {
                s.editing = None;
                for q in s.sign_ins.extract_if(.., |q| (q.tab, &q.site) == (tab, &site)) {
                    q.answer.cont(Some(&name.into()), Some(&url.into()));
                }
                s.signed_in = (tab, site);
            });
        }
        let complain = |text: &str| {
            let window = self.window.unwrap();
            let ui = window.global::<Ui>();
            ui.set_dialog(Dialog { error: text.into(), ..ui.get_dialog() });
        };
        let needs_url = matches!(what, Editing::NewPin { .. } | Editing::Pin(_) | Editing::NewBookmark | Editing::Bookmark(_));
        let url = match web_address(url) {
            Some(url) => url,
            None if needs_url => return complain("That is not a web address. It should look like example.com."),
            None => String::new(),
        };
        if name.is_empty() && matches!(what, Editing::NewSpace | Editing::Space(_)) {
            return complain("Give the Space a name.");
        }
        let name = if name.is_empty() { shield::host_of(&url) } else { name.to_string() };
        let tint = SPACE_COLORS[color.min(SPACE_COLORS.len() - 1)];
        let mut go_to = None;
        self.change(|w, s| {
            match what {
                Editing::NewPin { .. } => {
                    let host = shield::host_of(&url);
                    let sum = host.bytes().map(usize::from).sum::<usize>();
                    s.pin(Pin { name, url, tint: TILE_COLORS[sum % TILE_COLORS.len()] });
                }
                Editing::Pin(at) if at < s.pins.len() => {
                    let tint = s.pins[at].tint;
                    if s.pins[at].url == url {
                        s.pins[at].name = name;
                    } else {
                        s.unpin(at);
                        s.pin(Pin { name, url, tint });
                        let pin = s.pins.pop().unwrap();
                        s.pins.insert(at, pin);
                    }
                }
                Editing::NewBookmark => {
                    s.store.bookmarks.retain(|b| b.url != url);
                    s.store.bookmarks.push(Page { url, title: name, time: now(), ..Default::default() });
                }
                Editing::Bookmark(old) => {
                    s.store.bookmarks.retain(|b| b.url == old || b.url != url);
                    if let Some(mark) = s.store.bookmarks.iter_mut().find(|b| b.url == old) {
                        (mark.url, mark.title) = (url, name);
                    }
                }
                Editing::NewSpace => {
                    s.add_space(name, tint);
                    go_to = Some(s.spaces.len() - 1);
                }
                Editing::Space(at) if at < s.spaces.len() => (s.spaces[at].name, s.spaces[at].tint) = (name, tint),
                Editing::Group(id) => {
                    let space = s.space;
                    if let Some(group) = s.spaces[space].groups.iter_mut().find(|g| g.id == id) {
                        (group.name, group.color) = (name, color.min(GROUP_COLORS.len() - 1));
                    }
                }
                Editing::DeleteSpace(at) => {
                    s.delete_space(at);
                    // Makes sure the Space that is left has a tab.
                    go_to = Some(s.space);
                }
                Editing::Pin(_) | Editing::Space(_) | Editing::SignIn(..) => {}
            }
            s.dirty = true;
            s.editing = None;
            w.global::<Ui>().set_dialog(Dialog::default());
            show_pinned(w, s);
            show_spaces(w, s);
        });
        if let Some(space) = go_to {
            self.go_to_space(space);
        }
    }

    fn remove_dialog(&self) {
        let action = match self.with(|_, s| s.editing.take()) {
            // This one asks first.
            Some(Editing::Space(at)) => return self.edit(Editing::DeleteSpace(at)),
            Some(Editing::Pin(at)) => MenuAction::RemovePin(at),
            Some(Editing::Bookmark(url)) => MenuAction::RemoveBookmark(url),
            Some(Editing::Group(id)) => MenuAction::Ungroup(self.with(|_, s| s.tabs().iter().filter(|t| t.group == id).map(|t| t.id).collect())),
            _ => MenuAction::Nothing,
        };
        self.window.unwrap().global::<Ui>().set_dialog(Dialog::default());
        self.run_menu(action);
    }

    /// The page opens again in the other Space, because it has its own cookies there.
    fn move_to_space(&self, id: TabId, space: usize) {
        let page = self.with(|_, s| s.tab(id).filter(|t| t.kind == PageKind::Web).map(|t| t.url.clone()));
        if let Some(url) = page {
            self.change(|_, s| s.close(id));
            self.with(|_, s| drop(s.closed.pop()));
            self.go_to_space(space);
            self.navigate(&url, true);
        }
    }

    fn download_action(&self, id: i32) {
        self.change(|_, s| {
            let Some(item) = s.downloads.iter_mut().find(|d| d.id == id) else { return };
            match item.state {
                DownloadState::Active => engine::with_download(id as u32, |c| c.pause()),
                DownloadState::Paused => engine::with_download(id as u32, |c| c.resume()),
                _ => {
                    if !item.path.exists() {
                        item.status = "Moved or deleted".into();
                    }
                    show_in_folder(&item.path);
                }
            }
        });
    }

    fn finish_welcome(&self, engine: i32, shield: i32, import: i32) {
        self.set_setting("search-engine", engine);
        self.set_setting("shield-level", shield);
        if import >= 0 {
            self.import(import as usize);
        }
        self.with(|w, s| {
            s.store.welcomed = true;
            s.save();
            w.global::<Ui>().set_welcome(false);
        });
        self.focus_page();
    }

    /// Reads another browser's things. They arrive in `Event::Imported`.
    fn import(&self, browser: usize) {
        let Some((name, bookmarks)) = store::installed_browsers().into_iter().nth(browser) else { return self.notice("Nothing to import was found") };
        self.notice(&format!("Importing from {name}..."));
        // A long history takes a moment.
        std::thread::spawn(move || {
            let profile = bookmarks.parent().unwrap_or(&bookmarks);
            engine::send(Event::Imported(Box::new(crate::import::read(name, profile, store::HISTORY_LIMIT))));
        });
    }

    /// Copies the cookies of another browser to the Space on screen, so its sites know you.
    #[cfg(target_os = "macos")]
    fn import_sign_ins(&self, browser: usize) {
        let Some((name, bookmarks)) = store::installed_browsers().into_iter().nth(browser) else { return };
        let folder = self.with(|_, s| s.source().folder);
        // Waits for the question macOS asks.
        std::thread::spawn(move || {
            let profile = bookmarks.parent().unwrap_or(&bookmarks);
            engine::send(Event::SignIns(name, folder, crate::import::cookies(name, profile)));
        });
    }

    fn setting_button(&self, key: &str) {
        let dangerous = matches!(key, "clear-data" | "reset-settings" | "delete-data");
        if dangerous {
            let (before, at) = self.with(|_, s| std::mem::replace(&mut s.armed, (key.into(), std::time::Instant::now())));
            // Only while the notice that asks for it is on screen.
            if before != key || at.elapsed() > NOTICE_TIME {
                return self.notice("Press the button again to confirm");
            }
        }
        self.with(|_, s| s.armed.0.clear());
        match key {
            _ if key.starts_with("import-") => self.import(key[7..].parse().unwrap_or(0)),
            #[cfg(target_os = "macos")]
            _ if key.starts_with("sign-ins-") => self.import_sign_ins(key[9..].parse().unwrap_or(0)),
            "load-extension" => extensions::load(self.with(|_, s| s.source().folder)),
            #[cfg(target_os = "macos")]
            "make-default" => {
                crate::mac::make_default_browser();
                if !crate::mac::is_default_browser() {
                    self.notice("Choose Tern in the box macOS shows");
                }
            }
            "web-store" => self.navigate("https://chromewebstore.google.com/", true),
            _ if key.starts_with("ext-") => {
                let over = native_view(&self.window.unwrap());
                let id = &key[4..];
                // Where it was added. The copies in other Spaces go once it is not shared any more.
                let first = |s: &State| s.spaces.iter().find(|space| space.extensions.iter().flatten().any(|e| e.id == id && e.from != extensions::From::Shared)).map(|space| space.folder);
                extensions::remove(self.with(|_, s| if s.source().extensions.iter().flatten().any(|e| e.id == id && e.from == extensions::From::Folder) { None } else { first(s) }.unwrap_or(s.source().folder)), id, over);
            }
            "licenses" => self.navigate("chrome://credits/", true),
            "new-space" | "add-pin" => self.command(key),
            _ if key.starts_with("pin-") => self.edit(Editing::Pin(key[4..].parse().unwrap_or(0))),
            _ if key.starts_with("remove-pin-") => self.run_menu(MenuAction::RemovePin(key[11..].parse().unwrap_or(usize::MAX))),
            _ if key.starts_with("space-") => self.edit(Editing::Space(key[6..].parse().unwrap_or(0))),
            "clear-data" => {
                self.change(|_, s| s.clear_browsing_data());
                self.notice("Browsing data cleared. Site storage goes when you quit.");
            }
            "delete-data" => {
                self.change(|w, s| {
                    s.clear_browsing_data();
                    (0..s.pins.len()).rev().for_each(|at| s.unpin(at));
                    s.pins = standard_pins();
                    show_pinned(w, s);
                    s.store.bookmarks.clear();
                    s.store.blocked.clear();
                    s.split = None;
                    for space in (0..s.spaces.len()).rev() {
                        s.space = space;
                        let ids: Vec<_> = s.tabs().iter().map(|t| t.id).collect();
                        ids.into_iter().for_each(|id| s.close(id));
                    }
                    s.closed.clear();
                    s.store.paused_hosts.clear();
                    s.store.trackers_allowed.clear();
                    s.store.ads_allowed.clear();
                    s.insecure_hosts.clear();
                    s.apply_shield();
                    // Again, now that no bookmark, pin or tab needs them.
                    s.forget_icons();
                });
                self.notice("Everything on this device was deleted");
            }
            "reset-settings" => {
                let defaults = self.with(|_, s| {
                    s.store.settings.clear();
                    s.dirty = true;
                    s.defaults.clone()
                });
                defaults.iter().for_each(|(key, index)| self.apply_setting(key, *index));
                self.sync();
                self.notice("Settings are back to their defaults");
            }
            _ => {}
        }
    }

    // ---- Command bar ----

    /// Opens the command bar on one of its filters.
    fn open_list(&self, filter: i32) {
        self.open_command("");
        self.window.unwrap().global::<Ui>().set_filter(filter);
        self.show_hits();
    }

    fn open_command(&self, text: &str) {
        let window = self.window.unwrap();
        let ui = window.global::<Ui>();
        ui.set_query(if text == "tern://settings" { "" } else { text }.into());
        ui.set_filter(0);
        ui.set_overlay(Overlay::Command);
        ui.set_query_request(ui.get_query_request() + 1);
        self.show_hits();
    }

    fn show_hits(&self) {
        self.with(|w, s| {
            let ui = w.global::<Ui>();
            let (hits, actions) = find_hits(w, s, &ui.get_query(), ui.get_filter());
            s.actions = actions;
            ui.set_hits(model(hits));
            ui.set_selected(0);
        });
    }

    fn accept(&self, index: i32, new_tab: bool) {
        let Some(action) = self.with(|_, s| s.actions.get(index as usize).cloned()) else { return };
        self.window.unwrap().global::<Ui>().set_overlay(Overlay::None);
        match action {
            Action::Open(url) => {
                let typed = self.window.unwrap().global::<Ui>().get_query();
                self.navigate(&url, new_tab);
                if !typed.contains("://") && search::as_address(&typed).as_ref() == Some(&url) {
                    let id = self.current();
                    self.with(|_, s| if let Some(tab) = s.tab(id) { tab.upgraded = url });
                }
            }
            Action::Restore(url) => {
                self.with(|_, s| s.store.archive.retain(|p| p.url != url));
                self.navigate(&url, true);
            }
            Action::Command(name) => self.command(&name),
            Action::SettingsPage(slug) => self.open_settings(&slug),
            Action::Switch(space, id) => {
                self.change(|_, s| {
                    s.space = space;
                    s.select(id);
                });
                self.focus_page();
            }
        }
    }
}

impl State {
    fn restore_tabs(&mut self) {
        let reopen = self.option("startup") == 0;
        for saved in std::mem::take(&mut self.store.spaces) {
            let groups = if reopen { saved.groups } else { Vec::new() };
            let mut space = SpaceTabs { name: saved.name, tint: saved.tint, folder: saved.folder, context: None, ready: false, tabs: Vec::new(), groups, active: 0, extensions: None, toolbar: saved.toolbar, known: saved.known };
            for (i, page) in saved.tabs.into_iter().enumerate().filter(|_| reopen) {
                let tab = Tab { last_used: page.time, group: page.group, ..self.new_tab(PageKind::Web, &page.url, &page.title) };
                if i == saved.active {
                    space.active = tab.id;
                }
                space.tabs.push(tab);
            }
            self.spaces.push(space);
        }
        if self.tabs().is_empty() {
            let tab = self.new_tab(PageKind::Start, "", "New tab");
            let id = self.add(tab, false);
            self.select(id);
        }
    }
}

/// Closes the popup of an extension, because something else has the attention now.
fn leave_popup(ui: &Ui) {
    if ui.get_overlay() == Overlay::Extension {
        ui.set_overlay(Overlay::None);
    }
}

fn handle(w: &AppWindow, s: &mut State, event: Event) {
    let ui = w.global::<Ui>();
    match event {
        Event::Imported(found) => {
            let known: HashSet<_> = s.store.bookmarks.iter().map(|b| b.url.clone()).collect();
            let before = s.store.bookmarks.len();
            s.store.bookmarks.extend(found.bookmarks.into_iter().filter(|p| !known.contains(&p.url)));
            let bookmarks = s.store.bookmarks.len() - before;
            let pages = crate::import::merge_history(&mut s.store.history, found.history, store::HISTORY_LIMIT);
            let open: HashSet<_> = s.tabs().iter().map(|t| t.url.clone()).collect();
            let mut tabs = 0;
            // They load when they are chosen.
            for (url, title) in found.tabs.into_iter().filter(|(url, _)| !open.contains(url)) {
                let tab = s.new_tab(PageKind::Web, &url, &title);
                s.add(tab, false);
                tabs += 1;
            }
            let extensions = found.extensions.iter().filter(|id| !extensions::is_shared(&s.profile, id) && extensions::share(&s.profile, id, true).is_ok()).count();
            s.dirty = true;
            let later = if extensions > 0 { " The extensions arrive when Tern starts again." } else { "" };
            notice(w, &format!("From {}: {bookmarks} bookmarks, {pages} pages of history, {tabs} tabs and {extensions} extensions.{later}", found.browser));
        }
        #[cfg(target_os = "macos")]
        Event::SignIns(browser, folder, cookies) => {
            let context = s.spaces.iter().find(|space| space.folder == folder).and_then(|space| space.context.as_ref());
            let (Some(cookies), Some(context)) = (cookies, context) else { return notice(w, &format!("The sign-ins from {browser} were not copied")) };
            let sites: HashSet<_> = cookies.iter().filter(|c| engine::add_cookie(context, c)).map(|c| c.host.trim_start_matches('.')).collect();
            notice(w, &format!("Cookies of {} sites came over from {browser}. Reload a page to use them.", sites.len()));
        }
        Event::ContextReady(folder) => {
            if let Some(at) = s.spaces.iter().position(|space| space.folder == folder) {
                s.spaces[at].ready = true;
                // The other two are not in there, or not yet.
                if extensions::any_in(&engine::space_folder(&s.profile, folder)) || extensions::any_shared(&s.profile) || s.on("extensions-dev") {
                    s.watch_extensions(at);
                }
            }
            s.apply_prefs();
        }
        Event::Created(id, browser) => {
            s.live += 1;
            match s.tab(id).filter(|t| t.creating) {
                Some(tab) => {
                    tab.creating = false;
                    tab.shown = true;
                    tab.browser = Some(browser);
                    tab.target = None;
                    // The browser before this one does not answer any more.
                    s.capture.take_if(|c| c.tab == id);
                }
                // The tab was closed while its page was starting.
                None => engine::with_host(&browser, |host| host.close_browser(1)),
            }
        }
        Event::Closed(id, browser) => {
            s.live = s.live.saturating_sub(1);
            // A popup can close itself.
            if s.press.as_ref().is_some_and(|p| p.tab.id == id && p.tab.browser.is_some()) {
                s.end_press();
                return leave_popup(&ui);
            }
            // The page closed itself, like a "Sign in with" window when it is done.
            if s.tab(id).and_then(|t| t.browser.as_ref()).is_some_and(|b| b.identifier() == browser)
                && let Some(space) = s.space_of(id)
            {
                if let Some(tab) = s.tab(id) {
                    tab.browser = None;
                }
                engine::forget(id);
                let here = std::mem::replace(&mut s.space, space);
                s.close(id);
                s.space = here;
            }
        }
        Event::Loading { tab: id, loading, back, forward } => {
            let Some(tab) = s.tab(id) else { return };
            if loading {
                tab.blocked = [0; 4];
            }
            (tab.loading, tab.back, tab.forward) = (loading, back, forward);
            if s.press.as_ref().is_some_and(|p| p.tab.id == id) {
                return s.advance_press();
            }
            let Some(tab) = s.tab(id) else { return };
            if !loading {
                apply_zoom(tab);
                let (url, title, ok) = (tab.url.clone(), tab.title.clone(), tab.opened);
                if ok && s.resume == url {
                    s.resume.clear();
                    let progress = s.store.history.iter().find(|p| p.url == url).map_or(0.0, |p| p.progress);
                    if let Some(browser) = s.tab(id).and_then(|t| t.browser.clone()) {
                        let script = format!("{{const d=document.scrollingElement;d.scrollTo({{top:{progress}*(d.scrollHeight-innerHeight),behavior:'instant'}})}}");
                        engine::evaluate(id, &browser, 0, &script);
                    }
                }
                if ok && url.starts_with("http") && !title.starts_with("view-source:") {
                    s.store.visit(&url, &title);
                    s.dirty = true;
                }
            }
        }
        Event::Url(id, url) => {
            let Some(tab) = s.tab(id) else { return };
            // Chromium shows its own error page after a failure. Keep ours.
            if url.starts_with("chrome-error:") || !tab.error.is_empty() && (url == tab.url || url == "about:blank") {
                return;
            }
            let moved = shield::host_of(&url) != shield::host_of(&tab.url);
            let left = origin(&url) != origin(&tab.url);
            if moved {
                tab.icon = None;
            }
            tab.error.clear();
            tab.upgraded.clear();
            // Only the store can install extensions, so this is where the first one comes from.
            let store = shield::host_of(&url) == "chromewebstore.google.com";
            tab.url = url;
            tab.opened = true;
            s.dirty = true;
            s.signed_in = (0, String::new());
            if left && s.granted.1 == id {
                s.granted = Default::default();
            }
            if store && let Some(space) = s.space_of(id) {
                s.watch_extensions(s.context_for(space));
            }
            if moved {
                // The site that asked is gone.
                s.sign_ins.retain(|q| q.tab != id);
                for q in s.questions.extract_if(.., |q| q.tab == id) {
                    engine::answer(q.request, false);
                }
            }
        }
        Event::Title(id, title) => {
            let Some(tab) = s.tab(id).filter(|t| t.error.is_empty()) else { return };
            tab.title = title.clone();
            // Going back finishes loading before the title arrives.
            let url = tab.url.clone();
            if title.starts_with("view-source:") {
                return;
            }
            if let Some(page) = s.store.history.iter_mut().rev().find(|p| p.url == url) {
                page.title = title;
            }
            s.dirty = true;
        }
        Event::Icon(id, host, pixels) => {
            let Some(tab) = s.tab(id) else { return };
            // The tab may have moved on to another site while this was downloading.
            if shield::host_of(&tab.url) != host {
                return;
            }
            let icon = Image::from_rgba8_premultiplied(pixels);
            tab.icon = Some(icon.clone());
            let same = |old: &Image| old.to_rgba8().map(|p| p.as_bytes().to_vec()) == icon.to_rgba8().map(|p| p.as_bytes().to_vec());
            if !host.is_empty() && !s.icons.get(&host).is_some_and(same) {
                save_icon(&s.profile, &host, &icon);
            }
            s.icons.insert(host, icon);
            show_pinned(w, s);
        }
        Event::SavedIcons(icons) => {
            for (host, pixels) in icons {
                s.icons.insert(host, Image::from_rgba8_premultiplied(pixels));
            }
            show_pinned(w, s);
        }
        Event::Failed { tab: id, reason, url } => {
            let https_only = s.on("https-only");
            let Some(tab) = s.tab(id) else { return };
            let host = shield::host_of(&url);
            // The encrypted address sends people back to the plain one, so upgrading never ends.
            let downgraded = reason == "NOT_ENCRYPTED" || (https_only && reason == "ERR_TOO_MANY_REDIRECTS");
            // Only when nobody asked for https. A bad certificate means someone may be listening,
            // and going on without encryption would hand them the page.
            tab.insecure = downgraded || (https_only && tab.upgraded == url && url.starts_with("https:") && !reason.contains("CERT") && (reason.contains("SSL") || reason.contains("CONNECTION")));
            tab.error = match reason.as_str() {
                _ if downgraded => format!("{host} is not offering an encrypted page here. Anyone on your network could read or change this page."),
                "ERR_NAME_NOT_RESOLVED" => format!("There is no site called {host}. Check the address for typos."),
                "ERR_INTERNET_DISCONNECTED" => "This computer is not connected to the internet.".into(),
                "ERR_CONNECTION_TIMED_OUT" | "ERR_TIMED_OUT" => format!("{host} took too long to answer."),
                "ERR_CONNECTION_REFUSED" => format!("{host} refused the connection."),
                r if r.contains("CERT") => format!("{host} could not prove it is the real site. Someone may be trying to read your data. ({r})"),
                r => format!("{host} could not be opened. ({r})"),
            };
            tab.url = url;
            tab.opened = false;
            tab.title = host;
            tab.loading = false;
            // Tern stopped this one itself, so the page before is still alive. Without this it
            // would show up under the new address while "Try again" loads.
            if reason == "NOT_ENCRYPTED" && let Some(frame) = tab.browser.as_ref().and_then(|b| b.main_frame()) {
                frame.load_url(Some(&"about:blank".into()));
            }
        }
        Event::Upgraded(id, url) => {
            if let Some(tab) = s.tab(id) {
                tab.upgraded = url;
            }
        }
        Event::OpenLink(url) => {
            leave_popup(&ui);
            let tab = s.new_tab(PageKind::Web, &url, &shield::host_of(&url));
            let id = s.add(tab, false);
            s.select(id);
        }
        Event::Open { from, url, background } => {
            let next = s.option("new-tab-position") == 0;
            // Open it in the Space the link was in.
            leave_popup(&ui);
            if let Some(space) = s.space_of(from).or(s.press.as_ref().filter(|p| p.tab.id == from).map(|_| s.space)) {
                let here = std::mem::replace(&mut s.space, space);
                let tab = Tab { eager: true, ..s.new_tab(PageKind::Web, &url, &shield::host_of(&url)) };
                let id = s.add(tab, next);
                if !background {
                    s.select(id);
                }
                s.space = here;
            }
        }
        Event::OpenWindow { from, tab: id, view, background } => {
            leave_popup(&ui);
            let Some(space) = s.space_of(from).or(s.press.as_ref().filter(|p| p.tab.id == from).map(|_| s.space)) else { return };
            let here = std::mem::replace(&mut s.space, space);
            // The page that opened this can write in it until it loads, so do not show the
            // address it is going to before it is there.
            let tab = Tab { id, view, creating: true, loading: true, opened: true, ..s.new_tab(PageKind::Web, "about:blank", "New tab") };
            let next = s.option("new-tab-position") == 0;
            s.add(tab, next);
            if !background {
                s.select(id);
            }
            s.space = here;
        }
        Event::Blocked(id, kind) => {
            s.store.count_blocked();
            s.dirty = true;
            if let Some(tab) = s.tab(id) {
                tab.blocked[match kind { Kind::Tracker => 0, Kind::Ad => 1, Kind::Fingerprint => 2, Kind::Banner => 3 }] += 1;
            }
        }
        Event::Download(d) => {
            let id = d.id as i32;
            let status = match d.state {
                DownloadState::Active if d.total > 0 => format!("{} of {}, {}/s", megabytes(d.received), megabytes(d.total), megabytes(d.speed)),
                DownloadState::Active => megabytes(d.received),
                DownloadState::Paused => format!("Paused at {}", megabytes(d.received)),
                DownloadState::Done => megabytes(d.received),
                DownloadState::Failed => STOPPED.into(),
            };
            let progress = if d.total > 0 { d.received as f32 / d.total as f32 } else { 0.0 };
            let entry = DownloadEntry { id, tab: d.tab, path: d.path, status, progress, state: d.state };
            match s.downloads.iter_mut().find(|e| e.id == id) {
                Some(old) => *old = entry,
                None => {
                    s.downloads.push(entry);
                    if s.on("download-panel") {
                        ui.set_overlay(Overlay::Downloads);
                    }
                }
            }
            s.dirty = true;
            if !s.is_downloading(d.tab) {
                for (_, browser) in s.downloading.extract_if(.., |(tab, _)| *tab == d.tab) {
                    engine::with_host(&browser, |host| host.close_browser(1));
                }
            }
        }
        Event::Evaluated { tab: id, id: READ_PROGRESS, value } => {
            let Some(url) = s.tab(id).map(|t| t.url.clone()) else { return };
            let progress = value.as_f64().unwrap_or(0.0) as f32;
            if let Some(page) = s.store.history.iter_mut().rev().find(|p| p.url == url)
                && (page.progress - progress).abs() > 0.01
            {
                page.progress = progress;
                s.dirty = true;
            }
        }
        Event::Playing(id) => {
            if let Some(tab) = s.tab(id) {
                (tab.last_used, tab.asked) = (now(), false);
            }
        }
        Event::Evaluated { tab, id: TARGET, value } => {
            if let Some(tab) = s.tab(tab) {
                tab.target = value.as_str().map(Into::into);
            }
        }
        Event::Evaluated { tab, id: PRESS_POPUP, value } => {
            let Some(press) = s.press.as_mut().filter(|p| p.tab.id == tab) else { return };
            let popup = value.as_str().unwrap_or_default().to_string();
            if popup.is_empty() {
                press.no_popup = true;
                return s.advance_press();
            }
            if let Some(url) = popup.strip_prefix("panel:") {
                return s.show_panel(url);
            }
            press.step = Step::Popup;
            if let Some(browser) = &press.tab.browser {
                engine::tell(browser, None, 0, "Page.addScriptToEvaluateOnNewDocument", serde_json::json!({"source": extensions::popup_script()}));
                if let Some(frame) = browser.main_frame() {
                    frame.load_url(Some(&popup.as_str().into()));
                }
            }
            ui.set_extension_frame(Frame::default());
            ui.set_overlay(Overlay::Extension);
        }
        Event::Evaluated { tab, id: CAPTURE, value } => {
            let Some(c) = s.capture.take_if(|c| c.tab == tab) else { return };
            // The tab may be somewhere else by now.
            let same = s.tab(tab).is_some_and(|t| origin(&t.url) == c.origin);
            let picture = value.as_str().filter(|_| same).map(|data| format!("data:image/{};base64,{data}", c.format));
            extensions::answer(c.folder, &c.session, c.call, picture.as_deref().ok_or("Could not take the picture"));
        }
        Event::Evaluated { .. } => {}
        Event::Worker(tab, session) => {
            let folder = s.source().folder;
            let Some(press) = s.press.as_mut().filter(|p| p.tab.id == tab && p.worker.is_empty()) else { return };
            if let Some(browser) = &press.tab.browser {
                let params = serde_json::json!({"expression": extensions::tabs_script(&extensions::tabs(folder, &press.id))});
                engine::tell(browser, Some(&session), 0, "Runtime.evaluate", params);
            }
            press.worker = session;
            s.advance_press();
        }
        Event::Grown(tab, width, height) => {
            let Some(press) = s.press.as_ref().filter(|p| p.tab.id == tab && p.step == Step::Popup) else { return };
            let (width, height) = (width.clamp(25.0, POPUP_SIZE.0), height.clamp(25.0, POPUP_SIZE.1));
            let scale = w.window().scale_factor();
            if press.tab.view.set((width, height), scale) && let Some(browser) = &press.tab.browser {
                engine::with_host(browser, |host| host.was_resized());
            }
            ui.set_extension_width(width);
            ui.set_extension_height(height);
        }
        Event::HelperOpened => s.live += 1,
        Event::Helper(folder, message) => {
            if let Some(ask) = extensions::heard(folder, &message) {
                s.answer_extension(folder, ask, native_view(w));
            }
        }
        Event::Extensions(folder, mut list) => {
            use extensions::From;
            let others = s.spaces.len() > 1;
            let Some(space) = s.spaces.iter_mut().find(|space| space.folder == folder) else { return };
            // Removed in another Space. Chromium takes it away when Tern starts again.
            list.retain(|e| e.from != From::Shared || extensions::is_shared(&s.profile, &e.id));
            if space.extensions.is_none() {
                extensions::set_developer_mode(folder, s.store.settings.get("extensions-dev") == Some(&1));
            }
            for e in &list {
                if space.known.contains(&e.id) {
                    continue;
                }
                space.known.push(e.id.clone());
                s.dirty = true;
                // Chromium waits for a yes, and it got one in the other Space.
                if e.from == From::Shared && !e.on {
                    extensions::set_on(folder, &e.id, true);
                }
                let shared = e.from == From::Store && extensions::share(&s.profile, &e.id, true).is_ok() && others;
                if space.extensions.is_some() && e.from != From::Shared {
                    let more = if shared { " Your other Spaces get it when Tern starts again." } else { "" };
                    notice(w, &format!("{} was added. It is under the Extensions button.{more}", e.name));
                }
            }
            space.extensions = Some(list);
            show_extensions(w, s);
        }
        Event::ExtensionRemoved(id) => {
            _ = extensions::share(&s.profile, &id, false);
            for space in &mut s.spaces {
                space.known.retain(|known| *known != id);
                space.toolbar.retain(|shown| *shown != id);
                if let Some(all) = &mut space.extensions {
                    if all.iter().any(|e| e.id == id && e.from == extensions::From::Shared) {
                        extensions::set_on(space.folder, &id, false);
                    }
                    all.retain(|e| e.id != id);
                }
            }
            s.dirty = true;
            show_extensions(w, s);
        }
        Event::NotLoaded(why) => notice(w, &format!("The extension could not be added. {why}")),
        Event::ExtensionTab(folder, url) => {
            if url.starts_with("chrome://extensions") {
                // Where extensions send people to change a permission.
                return notice(w, "This extension needs a permission that Tern cannot give yet.");
            }
            let Some(space) = s.spaces.iter().position(|space| space.folder == folder) else { return };
            if !shield::is_web(&url) && !url.starts_with("chrome-extension://") {
                return;
            }
            leave_popup(&ui);
            let space = if s.context_for(s.space) == space { s.space } else { space };
            let here = std::mem::replace(&mut s.space, space);
            let tab = Tab { eager: true, ..s.new_tab(PageKind::Web, &url, &shield::host_of(&url)) };
            let next = s.option("new-tab-position") == 0;
            let id = s.add(tab, next);
            s.select(id);
            s.space = here;
        }
        Event::Ask { tab, origin, what, request } => {
            // Settings can answer for every site: 0 asks, 1 allows, 2 blocks.
            let choice = |name: &&str| match (*name, s.option(&format!("perm-{name}"))) {
                // Notifications have "Ask quietly" first.
                ("notifications", i) => (i - 1).max(0),
                (_, i) => i,
            };
            let choices: Vec<_> = what.iter().map(choice).collect();
            if what.is_empty() || s.tab(tab).is_none() || choices.contains(&2) {
                engine::answer(request, false);
            } else if choices.iter().all(|c| *c == 1) {
                engine::answer(request, true);
            } else {
                s.questions.push(Pending { request, tab, site: shield::host_of(&origin), wants: what.join(" and ") });
                // A full screen page could draw its own version of the question.
                if s.fullscreen == tab {
                    leave_fullscreen(s, tab);
                }
            }
        }
        Event::SignIn { tab, site, encrypted, proxy, answer } => {
            if s.tab(tab).is_some() {
                s.sign_ins.push(SignIn { tab, site, encrypted, proxy, answer });
                if s.fullscreen == tab {
                    leave_fullscreen(s, tab);
                }
            }
        }
        Event::AskGone(request) => s.questions.retain(|q| q.request != request),
        Event::Menu(menu) => {
            let Some(pane) = s.panes.iter().position(|&t| t == menu.tab) else { return engine::choose_menu_item(None) };
            let (left, top) = page_origin(w, pane, s.sizes);
            let (x, y) = (left + menu.x, top + menu.y);
            let lines = page_menu(s, menu);
            open_menu(w, s, x, y, lines);
        }
        Event::Fullscreen(tab, on) => {
            if if on { s.panes.contains(&tab) } else { s.fullscreen == tab } {
                s.fullscreen = if on { tab } else { 0 };
                ui.set_fullscreen(on);
                w.window().set_fullscreen(on);
                if on && s.questions.iter().any(|q| q.tab == tab) {
                    leave_fullscreen(s, tab);
                }
            }
        }
        #[cfg(target_os = "macos")]
        Event::Frame(..) => {}
        Event::UnusedKey(..) | Event::Paint(..) | Event::Popup(..) | Event::PopupRect(..) | Event::Cursor(_) | Event::Link(..) | Event::Found(..) => {}
    }
}

fn open_menu(w: &AppWindow, s: &mut State, x: f32, y: f32, mut lines: Vec<MenuLine>) {
    // Groups can be empty, so drop lines that separate nothing.
    lines.dedup_by(|a, b| a.0.is_empty() && b.0.is_empty());
    while lines.last().is_some_and(|l| l.0.is_empty()) {
        lines.pop();
    }
    if lines.first().is_some_and(|l| l.0.is_empty()) {
        lines.remove(0);
    }
    let (labels, actions) = lines.into_iter().map(|(text, action)| (SharedString::from(text), action)).unzip();
    s.menu = actions;
    w.global::<Ui>().set_page_menu(PageMenu { open: true, x, y, items: model(labels) });
}

/// Right click inside a page.
fn page_menu(s: &mut State, menu: engine::Menu) -> Vec<MenuLine> {
    use MenuAction as Do;
    /// Chromium's number for "View source", which would open another program.
    const VIEW_SOURCE: i32 = 132;
    let mut lines: Vec<MenuLine> = Vec::new();
    let mut add = |text: &str, action| lines.push((text.into(), action));
    let on_page = menu.link.is_empty() && menu.image.is_empty() && menu.selection.is_empty() && !menu.editable;
    if shield::is_web(&menu.link) {
        add("Open link in new tab", Do::OpenBehind(menu.link.clone()));
        add("Open link in split view", Do::OpenInSplit(menu.link.clone()));
        for (i, space) in s.spaces.iter().enumerate().filter(|(i, _)| *i != s.space) {
            add(&format!("Open link in {}", space.name), Do::OpenInSpace(i, menu.link.clone()));
        }
        add("", Do::Nothing);
        add("Download linked file", Do::Save(menu.tab, menu.link.clone()));
    }
    if !menu.link.is_empty() {
        add("Copy link address", Do::Copy(menu.link));
        add("", Do::Nothing);
    }
    if shield::is_web(&menu.image) {
        add("Open image in new tab", Do::Open(menu.image.clone()));
        add("Download image", Do::Save(menu.tab, menu.image.clone()));
        add("Copy image address", Do::Copy(menu.image));
        add("", Do::Nothing);
    }
    let selection = menu.selection.split_whitespace().collect::<Vec<_>>().join(" ");
    if !selection.is_empty() && !menu.editable {
        let engine = s.option("search-engine") as usize;
        let name = search::ENGINES.get(engine).map_or("the web", |e| e.0);
        let short: String = selection.chars().take(18).collect();
        let dots = if short.len() < selection.len() { "..." } else { "" };
        add(&format!("Search {name} for \"{short}{dots}\""), Do::Open(search::search_url(&selection, engine)));
    }
    for (id, label) in menu.items.into_iter().filter(|(id, _)| *id != VIEW_SOURCE) {
        add(&label, Do::Page(id));
    }
    if on_page {
        add("Reload", Do::Reload(menu.tab));
        add("", Do::Nothing);
        add("Bookmark this page", Do::Command("bookmark"));
        add("Pin or unpin this site", Do::Command("pin"));
        add("Copy page address", Do::Command("copy-address"));
        add("", Do::Nothing);
        add("View page source", Do::Command("view-source"));
    }
    if s.on("dev-tools") {
        add("", Do::Nothing);
        add("Inspect", Do::Inspect(menu.tab, menu.x as i32, menu.y as i32));
    }
    lines
}

fn leave_fullscreen(s: &mut State, tab: TabId) {
    if let Some(browser) = s.tab(tab).and_then(|t| t.browser.as_ref()) {
        engine::with_host(browser, |host| host.exit_fullscreen(1));
    }
}

/// Top left corner of a pane inside the window.
fn page_origin(w: &AppWindow, pane: usize, sizes: [(f32, f32); 2]) -> (f32, f32) {
    let size = w.window().size().to_logical(w.window().scale_factor());
    let ui = w.global::<Ui>();
    let edge = if ui.get_fullscreen() { 0.0 } else { 9.0 };
    let right_side = if ui.get_sidebar_right() && !ui.get_horizontal_tabs() && !ui.get_fullscreen() {
        match ui.get_sidebar() { SidebarMode::Full => ui.get_sidebar_width() - 8.0, SidebarMode::Mini => 68.0, SidebarMode::Hidden => 0.0 }
    } else {
        0.0
    };
    let right_pane = if pane == 0 && (ui.get_split() >= 0 || ui.get_has_panel()) { sizes[1].0 + 10.0 } else { 0.0 };
    (size.width - edge - right_side - right_pane - sizes[pane].0, size.height - edge - sizes[pane].1)
}

fn apply_zoom(tab: &Tab) {
    if let Some(browser) = &tab.browser {
        // Chromium counts zoom in steps of 1.2 times.
        engine::with_host(browser, |host| host.set_zoom_level(tab.zoom.log(1.2)));
    }
}

fn ui_tab(s: &State, t: &Tab, full_address: bool) -> UiTab {
    let host = shield::host_of(&t.url);
    let (letter, tint) = if t.kind == PageKind::Web { tile(&t.url, &t.title) } else { ("T".into(), color(0x111318)) };
    let (shown_host, path) = if full_address {
        let at = t.url.find(&host).map_or(0, |i| i + host.len());
        (t.url[..at].to_string(), t.url[at..].to_string())
    } else {
        let rest = t.url.split_once("://").map_or("", |(_, rest)| rest);
        let path = rest.find(['/', '?', '#']).map_or("", |i| &rest[i..]);
        (host.clone(), if path == "/" { String::new() } else { path.to_string() })
    };
    UiTab {
        id: t.id,
        kind: t.kind,
        title: if t.title.is_empty() { host.as_str() } else { &t.title }.into(),
        url: t.url.as_str().into(),
        host: shown_host.into(),
        path: path.into(),
        letter,
        tint,
        icon: t.icon.clone().unwrap_or_else(|| s.icon(&t.url)),
        loading: t.loading,
        can_back: t.back,
        can_forward: t.forward,
        bookmarked: s.store.bookmarks.iter().any(|b| b.url == t.url),
        shield_paused: s.option("shield-level") == 2 || s.store.paused_hosts.contains(&host),
        blocked: t.blocked.iter().sum(),
        error: t.error.as_str().into(),
        insecure: t.insecure,
        ..Default::default()
    }
}

fn show_permissions(w: &AppWindow, s: &State) {
    let name = |key: &str| {
        let i = s.option(key);
        let names: &[&str] = if key == "perm-notifications" { &["Ask quietly", "Ask", "Allow", "Block"] } else { &["Ask", "Allow", "Block"] };
        SharedString::from(names[i.clamp(0, names.len() as i32 - 1) as usize])
    };
    w.set_permissions(model(vec![name("perm-location"), name("perm-notifications"), name("perm-camera")]));
}

fn midnight() -> u64 {
    let now = chrono::Local::now();
    now.date_naive().and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(chrono::Local).earliest()).map_or(0, |t| t.timestamp() as u64)
}

/// Fills the History page with what matches its search field.
fn show_history(w: &AppWindow, s: &mut State) {
    let ui = w.global::<Ui>();
    let query = ui.get_history_query();
    let row = |url: &str, title: &str| {
        let (letter, tint) = tile(url, title);
        HistoryRow { title: if title.is_empty() { url } else { title }.into(), letter, tint, picture: s.icon(url), ..Default::default() }
    };
    let (rows, urls): (Vec<_>, Vec<_>) = if ui.get_history_view() == 1 {
        let sites = s.store.most_visited().into_iter().filter(|site| search::score(&query, &site.top.title, &site.host).is_some());
        sites
            .map(|site| {
                let note = if site.visits == 1 { "1 visit".into() } else { format!("{} visits", site.visits) };
                (HistoryRow { detail: site.top.title.as_str().into(), note: note.into(), ..row(&site.top.url, &site.host) }, site.top.url.clone())
            })
            .unzip()
    } else {
        let today = chrono::Local::now().date_naive();
        let mut last = String::new();
        let pages = s.store.history.iter().rev().filter(|p| search::score(&query, &p.title, &p.url).is_some());
        pages
            .map(|p| {
                let time = chrono::DateTime::from_timestamp(p.time as i64, 0).unwrap_or_default().with_timezone(&chrono::Local);
                let day = match (today - time.date_naive()).num_days() {
                    0 => "Today".to_string(),
                    1 => "Yesterday".to_string(),
                    _ => time.format(if time.date_naive().format("%Y").to_string() == today.format("%Y").to_string() { "%A, %-d %B" } else { "%-d %B %Y" }).to_string(),
                };
                let section = if day == last { String::new() } else { day.clone() };
                last = day;
                let host = shield::host_of(&p.url);
                (HistoryRow { section: section.into(), detail: host.into(), note: time.format("%H:%M").to_string().into(), ..row(&p.url, &p.title) }, p.url.clone())
            })
            .unzip()
    };
    s.history_rows = urls;
    ui.set_history(model(rows));
}

fn show_start_page(w: &AppWindow, s: &State) {
    use chrono::Timelike;
    let time = chrono::Local::now();
    let ui = w.global::<Ui>();
    ui.set_date(time.format("%A, %-d %B").to_string().into());
    ui.set_greeting(match time.hour() { 5..=11 => "Good morning", 12..=17 => "Good afternoon", _ => "Good evening" }.into());
    let reading = s.store.history.iter().rev().filter(|p| (0.05..0.95).contains(&p.progress)).take(3);
    ui.set_reading(model(
        reading.map(|p| Reading { title: p.title.as_str().into(), host: shield::host_of(&p.url).into(), url: p.url.as_str().into(), progress: p.progress }).collect(),
    ));
    ui.set_blocked_week(s.store.blocked.values().sum::<u32>() as i32);
    ui.set_saved_week("Counted on this computer only.".into());
    show_permissions(w, s);
}

/// Everything the command bar offers for `query`, and what each line does.
fn find_hits(w: &AppWindow, s: &State, query: &str, filter: i32) -> (Vec<Hit>, Vec<Action>) {
    const ALL: i32 = 0;
    const TABS: i32 = 1;
    const HISTORY: i32 = 2;
    const BOOKMARKS: i32 = 3;
    const ACTIONS: i32 = 4;
    const SETTINGS: i32 = 5;
    let query = query.trim();
    let icons = Icons::get(w);
    let wants = |group: i32, key: &str| if filter == ALL { key.is_empty() || s.on(key) } else { filter == group };
    let limit = if filter == ALL { 4 } else { 100 };
    let mut hits: Vec<(&str, Hit, Action)> = Vec::new();

    let line = |icon: IconSource, title: &str, detail: &str| {
        let (before, found, after) = search::split_match(title, query);
        Hit { icon, before: before.into(), found: found.into(), after: after.into(), detail: detail.into(), ..Default::default() }
    };
    let page_line = |title: &str, url: &str| {
        let (letter, tint) = tile(url, title);
        let title = if title.is_empty() { url } else { title };
        Hit { letter, tint, picture: s.icon(url), ..line(icons.get_globe(), title, url) }
    };

    // Open tabs in every Space, most recent first.
    let mut tabs = Vec::new();
    if wants(TABS, "result-tabs") {
        for (space, name) in s.spaces.iter().map(|sp| &sp.name).enumerate() {
            for t in s.spaces[space].tabs.iter().filter(|t| t.kind == PageKind::Web && !(space == s.space && t.id == s.active())) {
                if let Some(score) = search::score(query, &t.title, &t.url) {
                    let hit = Hit { note: "Switch to tab".into(), ..page_line(&t.title, &t.url) };
                    let hit = if space == s.space { hit } else { Hit { detail: format!("{name} Space, {}", t.url).into(), ..hit } };
                    tabs.push(((score, t.last_used), hit, Action::Switch(space, t.id)));
                }
            }
        }
    }
    tabs.sort_by_key(|(rank, ..)| std::cmp::Reverse(*rank));

    let now = now();
    let used: HashMap<_, _> = s.store.history.iter().map(|p| (&p.url, (p.rank(now) * 1000.0) as u64)).collect();
    let mut pages = Vec::new();
    let mut seen = HashSet::new();
    let sources = [(BOOKMARKS, "result-bookmarks", &s.store.bookmarks, "Bookmark"), (HISTORY, "result-history", &s.store.history, "")];
    for (group, key, list, note) in sources {
        if wants(group, key) {
            for p in list.iter().rev() {
                if let Some(score) = search::score(query, &p.title, &p.url)
                    && seen.insert(&p.url)
                {
                    // The lists show the newest first. Everywhere else, pages used more come first.
                    let order = if filter != ALL && query.is_empty() { p.time } else { used.get(&p.url).copied().unwrap_or(0) };
                    pages.push(((score, order), Hit { note: note.into(), ..page_line(&p.title, &p.url) }, Action::Open(p.url.clone())));
                }
            }
        }
    }
    pages.sort_by_key(|(rank, ..)| std::cmp::Reverse(*rank));

    if filter == ALL && !query.is_empty() {
        let engine = s.option("search-engine") as usize;
        let name = search::ENGINES.get(engine).map_or("", |e| e.0);
        let web = Hit { note: name.into(), ..Hit { before: query.into(), icon: icons.get_search(), ..Default::default() } };
        let web = ("SEARCH THE WEB", web, Action::Open(search::search_url(query, engine)));
        if let Some(answer) = search::calculate(query).filter(|_| s.on("result-calculator")) {
            hits.push(("ANSWER", Hit { before: format!("{query} = {answer}").into(), icon: icons.get_sparkle(), ..Default::default() }, web.2.clone()));
        }
        if let Some(url) = search::as_address(query) {
            hits.push(("TOP HIT", Hit { before: url.as_str().into(), detail: "Open this address".into(), icon: icons.get_globe(), ..Default::default() }, Action::Open(url)));
        } else if let Some(best) = [&mut tabs, &mut pages].into_iter().find(|list| list.first().is_some_and(|((score, _), ..)| *score >= 100)) {
            let (_, hit, action) = best.remove(0);
            hits.push(("TOP HIT", hit, action));
        }
        hits.push(web);
    }
    if filter == BOOKMARKS && query.is_empty() {
        hits.push(("", line(icons.get_plus(), "Add a bookmark", ""), Action::Command("add-bookmark".into())));
    }
    hits.extend(tabs.into_iter().take(limit).map(|(_, hit, action)| ("OPEN TABS", hit, action)));
    if filter == TABS {
        let archived = s.store.archive.iter().rev().filter(|p| search::score(query, &p.title, &p.url).is_some()).take(30);
        hits.extend(archived.map(|p| ("ARCHIVED", page_line(&p.title, &p.url), Action::Restore(p.url.clone()))));
    }
    hits.extend(pages.into_iter().take(limit).map(|(_, hit, action)| ("HISTORY AND BOOKMARKS", hit, action)));

    if wants(ACTIONS, "result-actions") {
        let on_page = s.tabs().iter().any(|t| t.id == s.active() && t.kind == PageKind::Web);
        let mut list: Vec<(IconSource, String, &str, String)> = vec![
            (icons.get_split(), if s.split.is_some() { "Close split view" } else { "Split view" }.into(), "Ctrl Shift \\", "split".into()),
            (icons.get_plus(), "New tab".into(), "Ctrl T", "new-tab".into()),
            (icons.get_sidebar(), "Show or hide the sidebar".into(), "Ctrl Shift S", "sidebar".into()),
            (icons.get_sidebar(), "Minimize or expand the sidebar".into(), "Ctrl B", "minimize-sidebar".into()),
            (icons.get_layers(), "Switch between vertical and horizontal tabs".into(), "", "layout".into()),
            (icons.get_moon(), "Switch between light and dark".into(), "", "theme".into()),
            (icons.get_download(), "Show downloads".into(), "Ctrl J", "downloads".into()),
            (icons.get_bookmark(), "Add a bookmark".into(), "", "add-bookmark".into()),
            (icons.get_layers(), "New Space".into(), "", "new-space".into()),
            (icons.get_reload(), "Reopen closed tab".into(), "Ctrl Shift T", "reopen-tab".into()),
        ];
        if on_page {
            list.push((icons.get_star(), "Bookmark this page".into(), "Ctrl D", "bookmark".into()));
            list.push((icons.get_pin(), "Pin or unpin this site".into(), "Ctrl Alt P", "pin".into()));
            list.push((icons.get_copy(), "Copy page address".into(), "Ctrl Alt C", "copy-address".into()));
            list.push((icons.get_search(), "Find in page".into(), "Ctrl F", "find".into()));
            list.push((icons.get_shield(), "Pause or resume Shield on this site".into(), "", "toggle-shield".into()));
            for (i, name) in s.spaces.iter().map(|sp| &sp.name).enumerate().filter(|(i, _)| *i != s.space) {
                list.push((icons.get_layers(), format!("Move this tab to the {name} Space"), "", format!("move-to-{i}")));
            }
        }
        let matching = list.into_iter().filter(|(_, title, ..)| search::score(query, title, "").is_some()).take(if filter == ALL { 3 } else { 30 });
        hits.extend(matching.map(|(icon, title, keys, name)| ("ACTIONS", Hit { keys: keys.into(), ..line(icon, &title, "") }, Action::Command(name))));
    }
    if filter == SETTINGS || (filter == ALL && s.on("result-actions") && query.len() >= 3) {
        let pages = w.global::<Settings>().get_pages();
        let matching = pages.iter().filter(|p| query.is_empty() || settings::matches(p, query)).take(if filter == ALL { 2 } else { 30 });
        hits.extend(matching.map(|p| ("SETTINGS", line(p.icon.clone(), &p.name, &p.intro), Action::SettingsPage(p.slug.to_string()))));
    }

    let mut last = "";
    hits.into_iter()
        .map(|(section, hit, action)| {
            let heading = if std::mem::replace(&mut last, section) == section { "" } else { section };
            (Hit { section: heading.into(), ..hit }, action)
        })
        .unzip()
}

fn copy_text(text: &str) {
    use std::io::Write;
    // ponytail: Slint only copies from its own text fields, so use the system's command.
    let program: &[&str] = if cfg!(target_os = "macos") { &["pbcopy"] } else if cfg!(windows) { &["clip"] } else { &["xclip", "-selection", "clipboard"] };
    if let Ok(mut child) = Command::new(program[0]).args(&program[1..]).stdin(std::process::Stdio::piped()).spawn() {
        let _ = child.stdin.take().map(|mut pipe| pipe.write_all(text.as_bytes()));
        let _ = child.wait();
    }
}

/// Opens the folder alone when the file is not there any more, because Finder would do nothing.
fn show_in_folder(path: &std::path::Path) {
    let folder = path.parent().unwrap_or(path);
    let _ = match path.exists() {
        true if cfg!(target_os = "macos") => Command::new("open").arg("-R").arg(path).spawn(),
        true if cfg!(windows) => Command::new("explorer").arg(format!("/select,{}", path.display())).spawn(),
        _ => Command::new(if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(folder).spawn(),
    };
}

/// The native view behind our window. Chromium uses it as the parent for its dialogs.
fn native_view(window: &AppWindow) -> cef::sys::cef_window_handle_t {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window().with_winit_window(|w| w.window_handle().ok().map(|h| h.as_raw())).flatten();
    match handle {
        #[cfg(target_os = "macos")]
        Some(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr().cast(),
        #[cfg(windows)]
        Some(RawWindowHandle::Win32(h)) => cef::sys::HWND(h.hwnd.get() as _),
        #[cfg(target_os = "linux")]
        Some(RawWindowHandle::Xlib(h)) => h.window as _,
        _ => unsafe { std::mem::zeroed() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_keep_their_tabs_together() {
        let tab = |group| Tab { group, ..blank_tab(PageKind::Web, "", "", 1.0) };
        let group = |id| TabGroup { id, name: String::new(), color: 0, collapsed: false };
        let mut space = SpaceTabs {
            name: String::new(), tint: 0, folder: 0, context: None, ready: false, active: 0, extensions: None, toolbar: Vec::new(), known: Vec::new(),
            tabs: vec![tab(1), tab(0), tab(1), tab(9), tab(2)],
            groups: vec![group(1), group(2), group(3)],
        };
        let ids: Vec<_> = space.tabs.iter().map(|t| t.id).collect();
        space.fix_groups();
        // Group 1 closes up where it starts, the tab of a missing group leaves it, and empty group 3 goes.
        assert_eq!(space.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), [ids[0], ids[2], ids[1], ids[3], ids[4]]);
        assert_eq!(space.tabs.iter().map(|t| t.group).collect::<Vec<_>>(), [1, 1, 0, 0, 2]);
        assert_eq!(space.groups.iter().map(|g| g.id).collect::<Vec<_>>(), [1, 2]);
        // A new group goes where its first tab was, and gets a colour no other group has.
        let new = 7;
        space.group(&[ids[3], ids[1]], new);
        assert_eq!(space.tabs.iter().map(|t| t.group).collect::<Vec<_>>(), [1, 1, new, new, 2]);
        assert!(space.groups.iter().filter(|g| g.id != new).all(|g| g.color != space.groups.last().unwrap().color));
    }

    #[test]
    fn dropped_tabs_join_the_group_they_land_in() {
        let tab = |group| Tab { group, ..blank_tab(PageKind::Web, "", "", 1.0) };
        let group = |id, collapsed| TabGroup { id, name: String::new(), color: 0, collapsed };
        let space = |groups: Vec<TabGroup>| SpaceTabs {
            name: String::new(), tint: 0, folder: 0, context: None, ready: false, active: 0, extensions: None, toolbar: Vec::new(), known: Vec::new(),
            tabs: vec![tab(0), tab(1), tab(1), tab(0)],
            groups,
        };
        let after = |mut s: SpaceTabs, from, steps, headers| {
            let ids: Vec<_> = s.tabs.iter().map(|t| t.id).collect();
            s.drop(from, steps, headers);
            s.tabs.iter().map(|t| (ids.iter().position(|&i| i == t.id).unwrap(), t.group)).collect::<Vec<_>>()
        };
        let open = || space(vec![group(1, false)]);
        // Sidebar rows: tab 0, header, tab 1, tab 2, tab 3.
        // Just below the header joins, between two of its tabs joins, past its end leaves.
        assert_eq!(after(open(), 0, 1, true), [(0, 1), (1, 1), (2, 1), (3, 0)]);
        assert_eq!(after(open(), 3, -1, true), [(0, 0), (1, 1), (3, 1), (2, 1)]);
        assert_eq!(after(open(), 2, 1, true), [(0, 0), (1, 1), (3, 0), (2, 0)]);
        assert_eq!(after(open(), 1, -1, true), [(0, 0), (1, 0), (2, 1), (3, 0)]);
        // A folded group is one row, and a tab moves past all of it.
        assert_eq!(after(space(vec![group(1, true)]), 3, -1, true), [(0, 0), (3, 0), (1, 1), (2, 1)]);
        // The strip has no header rows.
        assert_eq!(after(open(), 0, 1, false), [(1, 1), (0, 1), (2, 1), (3, 0)]);
    }

    #[test]
    fn links_show_where_they_really_go() {
        let parts = link_parts;
        assert_eq!(parts("https://bank.com@evil.com/login?x=1"), ("evil.com".into(), "/login?x=1".into()));
        assert_eq!(parts("https://аpple.com/"), ("xn--pple-43d.com".into(), String::new()));
        assert_eq!(parts("http://a.com:8080/x"), ("http://a.com:8080".into(), "/x".into()));
        assert_eq!(parts("mailto:a@b.com"), (String::new(), "mailto:a@b.com".into()));
    }

    #[test]
    fn origin_has_scheme_and_port() {
        assert_eq!(origin("https://a.com:8/x/y"), "https://a.com:8");
        assert_ne!(origin("http://a.com/"), origin("https://a.com/"));
    }

    #[test]
    fn shortcuts_do_one_thing() {
        let name = |text: &str, held: &str| {
            let mut event = slint::language::KeyEvent::default();
            event.text = text.into();
            let m = &mut event.modifiers;
            (m.control, m.shift, m.alt, m.meta) = (held.contains('c'), held.contains('s'), held.contains('a'), held.contains('m'));
            shortcut(&event).or_else(|| edit(&event))
        };
        for (text, held, expected) in [
            ("t", "c", "new-tab"), ("T", "cs", "reopen-tab"), ("}", "cs", "next-tab"), ("[", "c", "back"), ("[", "cs", "previous-tab"), ("\\", "c", "split"),
            ("1", "c", "space-1"), ("9", "c", "space-9"), ("0", "c", "zoom-reset"), ("f", "cm", "full-screen"), ("f", "c", "find"), ("c", "c", "copy"), ("c", "ca", "copy-address"), ("Z", "cs", "redo"),
        ] {
            assert_eq!(name(text, held), Some(expected), "{held} {text}");
        }
        // Plain typing, and combinations that belong to the page.
        for (text, held) in [("t", ""), ("T", "s"), ("a", "m"), ("k", "ca"), ("x", "ca"), ("/", "c"), ("", "c"), ("e", "c")] {
            assert_eq!(name(text, held), None, "{held} {text}");
        }
        // The menus show the keys that really work.
        #[cfg(target_os = "macos")]
        for (title, command, key) in crate::menus::MENUS.iter().flat_map(|(_, items)| *items).filter(|(.., key)| !key.is_empty()) {
            let letter = key.trim_start_matches(['~', '^']);
            let mut held = String::from("c");
            held.extend(letter.chars().any(|c| c.is_uppercase() || "{}".contains(c)).then_some('s'));
            held.extend(key.starts_with('~').then_some('a'));
            held.extend(key.starts_with('^').then_some('m'));
            let does = name(letter, &held);
            assert!(does == Some(command) || (command.starts_with("key:") && does.is_some()), "{title}: {does:?}");
        }
    }
}

fn blank_tab(kind: PageKind, url: &str, title: &str, zoom: f64) -> Tab {
    Tab {
        id: engine::next_tab(),
        kind,
        url: url.into(),
        title: title.into(),
        icon: None,
        loading: false,
        back: false,
        forward: false,
        error: String::new(),
        insecure: false,
        upgraded: String::new(),
        blocked: [0; 4],
        last_used: now(),
        asked: false,
        zoom,
        view: View::new((1.0, 1.0), 1.0),
        browser: None,
        creating: false,
        eager: false,
        shown: false,
        opened: false,
        target: None,
        group: 0,
    }
}

/// A link as the badge shows it: the site it really goes to, as Chromium reads it, and the rest.
/// So `https://bank.com@evil.com` shows evil.com, and look-alike letters show as `xn--`.
fn link_parts(link: &str) -> (String, String) {
    match url::Url::parse(link) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => {
            // Without encryption it says so.
            let scheme = if url.scheme() == "http" { "http://" } else { "" };
            let rest = &url[url::Position::BeforePath..];
            (format!("{scheme}{}", &url[url::Position::BeforeHost..url::Position::AfterPort]), if rest == "/" { "" } else { rest }.to_string())
        }
        _ => (String::new(), link.to_string()),
    }
}

/// What a group is called in menus. Without a name, by its colour.
fn group_name(group: &TabGroup) -> String {
    if group.name.is_empty() {
        let color = GROUP_COLOR_NAMES[group.color.min(GROUP_COLOR_NAMES.len() - 1)];
        format!("{}{} group", color[..1].to_uppercase(), &color[1..])
    } else {
        group.name.clone()
    }
}
