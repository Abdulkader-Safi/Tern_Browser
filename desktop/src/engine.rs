//! Chromium, through CEF. Pages are drawn off screen and handed over as pictures.
//!
//! CEF calls back in the middle of our own calls to it, so no handler here touches
//! the browser's state. Handlers only queue an `Event`, and the queue is delivered
//! once Chromium has finished its turn.

use crate::{extensions, shield::{self, Kind}};
use cef::{args::Args, *};
use slint::{Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    os::raw::c_int,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

/// Our own number for a tab. Stays the same when a sleeping tab wakes up.
pub type TabId = i32;

pub enum Event {
    ContextReady(usize),
    /// Another app asked to open this address, as the default browser.
    OpenLink(String),
    Created(TabId, Browser),
    /// With Chromium's number for the browser, because a tab can get a new one.
    Closed(TabId, i32),
    Paint(TabId, Pixels),
    Popup(TabId, Pixels),
    /// The same two, still on the graphics card. True is the popup.
    #[cfg(target_os = "macos")]
    Frame(TabId, bool, crate::frames::Frame),
    PopupRect(TabId, Option<[f32; 4]>),
    /// What another browser had.
    Imported(Box<crate::import::Found>),
    /// Cookies of that browser for the Space with this folder. None if the person said no.
    #[cfg(target_os = "macos")]
    SignIns(&'static str, usize, Option<Vec<crate::import::Cookie>>),
    Loading { tab: TabId, loading: bool, back: bool, forward: bool },
    Url(TabId, String),
    Title(TabId, String),
    /// The site it belongs to comes along, because it arrives late.
    Icon(TabId, String, Pixels),
    /// Chromium took this question back.
    AskGone(u64),
    /// Icons of pinned sites, by host.
    SavedIcons(Vec<(String, Pixels)>),
    /// Where the selected match is, from the top of the visible part of the page.
    /// `None` if the page has matches but none is selected yet.
    Found(TabId, Option<i32>),
    Failed { tab: TabId, reason: String, url: String },
    /// Tern changed the address from http to this one.
    Upgraded(TabId, String),
    Cursor(i32),
    /// The link under the mouse, empty when there is none.
    Link(TabId, String),
    /// The page had no use for a shortcut. With the numbers `input::code` gave for it.
    UnusedKey(TabId, i32, u32),
    Open { from: TabId, url: String, background: bool },
    /// A page opened a window that can talk to it, like "Sign in with". Its browser arrives in `Created`.
    OpenWindow { from: TabId, tab: TabId, view: Arc<View>, background: bool },
    Blocked(TabId, Kind),
    Download(Download),
    Evaluated { tab: TabId, id: i32, value: serde_json::Value },
    Ask { tab: TabId, origin: String, what: Vec<&'static str>, request: u64 },
    /// A server or proxy wants a user name and password. Dropping the callback says no.
    SignIn { tab: TabId, site: String, encrypted: bool, proxy: bool, answer: AuthCallback },
    /// The page plays sound or video. Comes after `ask_if_playing`.
    Playing(TabId),
    Menu(Menu),
    Fullscreen(TabId, bool),
    /// The background part of an extension started. With the DevTools session to reach it.
    Worker(TabId, String),
    /// The content of an extension's popup wants to be this big.
    Grown(TabId, f32, f32),
    /// Everything installed in a Space's folder.
    Extensions(usize, Vec<extensions::Extension>),
    /// Someone removed the extension with this id.
    ExtensionRemoved(String),
    /// An extension in a folder has a mistake in it.
    NotLoaded(String),
    /// An extension opened a tab in the Space with this folder.
    ExtensionTab(usize, String),
    /// A browser that is not a tab. `Closed` comes for it too, with tab 0.
    HelperOpened,
    /// DevTools told something to the hidden window for this folder.
    Helper(usize, serde_json::Value),
}

/// What was under the pointer on a right click. Empty text means there was none.
pub struct Menu {
    pub tab: TabId,
    pub x: f32,
    pub y: f32,
    pub link: String,
    pub image: String,
    pub selection: String,
    pub editable: bool,
    /// Chromium's own commands, like Copy.
    pub items: Vec<(i32, String)>,
}

pub struct Download {
    pub id: u32,
    /// The tab it came from.
    pub tab: TabId,
    pub path: PathBuf,
    pub received: i64,
    pub total: i64,
    pub speed: i64,
    pub state: DownloadState,
}

#[derive(Clone, Copy, PartialEq)]
pub enum DownloadState {
    Active,
    Paused,
    Done,
    Failed,
}

/// Where downloads go. `ask` shows a save dialog.
#[derive(Clone, Default)]
pub struct DownloadTarget {
    pub folder: PathBuf,
    pub ask: bool,
}

enum Answer {
    Media(MediaAccessCallback, u32),
    /// With Chromium's own number for the prompt.
    Prompt(PermissionPromptCallback, u64),
}

type Sink = Rc<dyn Fn(Event)>;

static QUEUE: Mutex<Vec<Event>> = Mutex::new(Vec::new());

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
    static PUMP: Timer = Timer::default();
    static PUMPING: Cell<bool> = const { Cell::new(false) };
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    static DOWNLOADS: RefCell<HashMap<u32, DownloadItemCallback>> = RefCell::default();
    static ANSWERS: RefCell<HashMap<u64, Answer>> = RefCell::default();
    static MENU: RefCell<Option<RunContextMenuCallback>> = const { RefCell::new(None) };
    static TARGET: RefCell<DownloadTarget> = RefCell::default();
    static OBSERVERS: RefCell<HashMap<TabId, Registration>> = RefCell::default();
}

pub fn send(event: Event) {
    QUEUE.lock().unwrap().push(event);
}

fn text(s: Option<&CefString>) -> String {
    s.map(|s| s.to_string()).unwrap_or_default()
}

// ---- Start, stop and the message pump ----

/// Starts Chromium. `sink` receives every event on the UI thread.
pub fn start(profile: &Path, args: &Args, sink: Sink) -> Result<(), &'static str> {
    SINK.set(Some(sink));
    BRIDGE_FOLDER.set(extensions::write_bridge(profile).ok());
    let settings = Settings {
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        root_cache_path: path_string(&profile.join("chromium")),
        cache_path: path_string(&profile.join("chromium/main")),
        log_file: path_string(&profile.join("chromium.log")),
        log_severity: LogSeverity::WARNING,
        keychain_service_name: "Tern Safe Storage".into(),
        keychain_account_name: "Tern".into(),
        ..Default::default()
    };
    if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut TernApp::new()), std::ptr::null_mut()) != 1 {
        return Err("Chromium did not start. Another copy of Tern may be using this profile.");
    }
    RUNNING.set(true);
    schedule(0);
    Ok(())
}

/// Call after every browser has been told to close. Waits for them, then stops Chromium.
pub fn stop(open: usize) {
    let closed = Rc::new(Cell::new(0));
    let counter = closed.clone();
    SINK.set(Some(Rc::new(move |event| {
        if matches!(event, Event::Closed(..)) {
            counter.set(counter.get() + 1);
        }
    })));
    for _ in 0..300 {
        if closed.get() >= open {
            break;
        }
        pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    RUNNING.set(false);
    PUMP.with(Timer::stop);
    SINK.set(None);
    DOWNLOADS.take();
    ANSWERS.take();
    MENU.take();
    OBSERVERS.take();
    QUEUE.lock().unwrap().clear();
    shutdown();
}

/// Chromium asks for its next turn through here. 33 ms is the longest it ever waits.
fn schedule(delay_ms: i64) {
    let delay = Duration::from_millis(delay_ms.clamp(0, 33) as u64);
    PUMP.with(|timer| timer.start(TimerMode::SingleShot, delay, pump));
}

fn pump() {
    if !RUNNING.get() || PUMPING.get() {
        return;
    }
    PUMPING.set(true);
    // Chromium normally replaces this with a sooner time while it works.
    schedule(33);
    do_message_loop_work();
    extensions::hide_parked();
    #[cfg(target_os = "macos")]
    crate::mac::clear_title_bars();
    PUMPING.set(false);
    // A dialog of the system runs its own loop in there, and can use up the timer that was set.
    if !PUMP.with(Timer::running) {
        schedule(0);
    }
    let events = std::mem::take(&mut *QUEUE.lock().unwrap());
    if let Some(sink) = SINK.with_borrow(Clone::clone) {
        events.into_iter().for_each(|event| sink(event));
    }
}

fn path_string(path: &Path) -> CefString {
    path.to_string_lossy().as_ref().into()
}

thread_local!(static BRIDGE_FOLDER: RefCell<Option<PathBuf>> = const { RefCell::new(None) });

wrap_app! {
    struct TernApp;

    impl App {
        fn on_before_command_line_processing(&self, _process: Option<&CefString>, command_line: Option<&mut CommandLine>) {
            if let Some(line) = command_line {
                line.append_switch(Some(&"no-first-run".into()));
                line.append_switch(Some(&"no-startup-window".into()));
                // Chrome's own sign-in box cannot be drawn off screen. Without it, `SignIn` is sent.
                line.append_switch(Some(&"disable-chrome-login-prompt".into()));
                // For the tabs extensions ask about. See `extensions::tab_numbers`.
                if let Some(folder) = BRIDGE_FOLDER.with_borrow(Clone::clone) {
                    let name = CefString::from("load-extension");
                    let already = CefString::from(&line.switch_value(Some(&name))).to_string();
                    let all = format!("{already},{}", folder.display());
                    line.append_switch_with_value(Some(&name), Some(&all.trim_start_matches(',').into()));
                }
                // Tern upgrades to HTTPS itself and shows its own page when that fails.
                // Chromium's version ends in a warning page that cannot be used off screen.
                // The last switch wins, so keep what CEF already turned off.
                let name = CefString::from("disable-features");
                let already = CefString::from(&line.switch_value(Some(&name))).to_string();
                let off = format!("{already},HttpsUpgrades,HttpsFirstBalancedMode,HttpsFirstBalancedModeAutoEnable");
                line.append_switch_with_value(Some(&name), Some(&off.trim_start_matches(',').into()));
                // Every debug build has a new signature, and macOS would ask for the
                // keychain password each time. Release builds use the real keychain.
                #[cfg(debug_assertions)]
                line.append_switch(Some(&"use-mock-keychain".into()));
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(TernProcess::new())
        }
    }
}

wrap_browser_process_handler! {
    struct TernProcess;

    impl BrowserProcessHandler {
        // For windows Chromium opens on its own, which it does for extensions.
        fn default_client(&self) -> Option<Client> {
            Some(extensions::Strays::new())
        }

        // Runs on any thread.
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            let _ = slint::invoke_from_event_loop(move || schedule(delay_ms));
        }
    }
}

// ---- Spaces ----

pub fn space_folder(profile: &Path, space: usize) -> PathBuf {
    profile.join(format!("chromium/space-{space}"))
}

/// Cookies, logins and cache for one Space. Ready once `ContextReady` arrives.
pub fn create_context(profile: &Path, space: usize) -> Option<RequestContext> {
    let settings = RequestContextSettings {
        cache_path: path_string(&space_folder(profile, space)),
        // Many sites log people out with the browser unless these are kept too.
        persist_session_cookies: 1,
        ..Default::default()
    };
    request_context_create_context(Some(&settings), Some(&mut ContextHandler::new(space)))
}

/// Deletes the cookies of `site` and of every address under it.
pub fn delete_cookies_of(context: &RequestContext, site: &str) {
    if let Some(all) = context.cookie_manager(None) {
        all.visit_all_cookies(Some(&mut SiteCookies::new(site.into())));
    }
}

wrap_cookie_visitor! {
    struct SiteCookies {
        site: String,
    }

    impl CookieVisitor {
        fn visit(&self, cookie: Option<&Cookie>, _count: c_int, _total: c_int, delete: Option<&mut c_int>) -> c_int {
            let domain = cookie.map(|c| c.domain.to_string()).unwrap_or_default();
            let domain = domain.trim_start_matches('.');
            if let Some(delete) = delete && (domain == self.site || domain.ends_with(&format!(".{}", self.site))) {
                *delete = 1;
            }
            1
        }
    }
}

wrap_request_context_handler! {
    struct ContextHandler {
        space: usize,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _context: Option<&mut RequestContext>) {
            send(Event::ContextReady(self.space));
        }

        // Service workers have no tab, so `Requests` never sees what they load.
        fn resource_request_handler(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: c_int,
            _is_download: c_int,
            initiator: Option<&CefString>,
            _disable_default: Option<&mut c_int>,
        ) -> Option<ResourceRequestHandler> {
            browser.is_none().then(|| Resources::new(0, text(initiator)))
        }
    }
}

pub enum Pref<'a> {
    Int(i32),
    Bool(bool),
    Text(&'a str),
}

/// Changes one of Chromium's own preferences.
pub fn set_pref(manager: &impl ImplPreferenceManager, name: &str, pref: Pref) {
    let Some(mut value) = value_create() else { return };
    match pref {
        Pref::Int(v) => value.set_int(v),
        Pref::Bool(v) => value.set_bool(v as _),
        Pref::Text(v) => value.set_string(Some(&v.into())),
    };
    // `CefString::default()` is a null pointer, and CEF ignores the call without this buffer.
    let mut error = CefString::from("");
    if manager.set_preference(Some(&name.into()), Some(&mut value), Some(&mut error)) != 1 {
        eprintln!("Chromium refused {name}: {error}");
    }
}

// ---- Tabs ----

/// Size and scale of the area a page is drawn in. Shared with its render handler.
pub struct View {
    size: Mutex<(f32, f32)>,
    scale: Mutex<f32>,
}

impl View {
    pub fn new(size: (f32, f32), scale: f32) -> Arc<Self> {
        Arc::new(Self { size: Mutex::new(size), scale: Mutex::new(scale) })
    }

    /// Returns true if something changed.
    pub fn set(&self, size: (f32, f32), scale: f32) -> bool {
        let resized = std::mem::replace(&mut *self.size.lock().unwrap(), size) != size;
        std::mem::replace(&mut *self.scale.lock().unwrap(), scale) != scale || resized
    }

    fn get(&self) -> ((f32, f32), f32) {
        (*self.size.lock().unwrap(), *self.scale.lock().unwrap())
    }
}

/// Address of the page in each tab, for the network thread.
static PAGES: Mutex<Option<HashMap<TabId, String>>> = Mutex::new(None);

fn set_page(tab: TabId, url: &str) {
    PAGES.lock().unwrap().get_or_insert_default().insert(tab, url.into());
}

fn page_of(tab: TabId) -> String {
    PAGES.lock().unwrap().as_ref().and_then(|p| p.get(&tab).cloned()).unwrap_or_default()
}

/// A number no other tab has.
pub fn next_tab() -> TabId {
    thread_local!(static NEXT: Cell<TabId> = const { Cell::new(0) });
    NEXT.set(NEXT.get() + 1);
    NEXT.get()
}

fn new_client(tab: TabId, space: usize, view: Arc<View>) -> Client {
    TernClient::new(
        RenderEvents::new(tab, view.clone()),
        LoadEvents::new(tab),
        DisplayEvents::new(tab),
        FindEvents::new(tab),
        LifeEvents::new(tab, space, view),
        Requests::new(tab, Resources::new(tab, String::new())),
        DownloadEvents::new(tab, space),
        Permissions::new(tab),
        Menus::new(tab),
        Keys::new(tab),
        Dialogs::new(tab),
    )
}

// Frames a second, the same as the screen.
thread_local!(static FRAME_RATE: Cell<c_int> = const { Cell::new(60) });

/// Returns true if the window moved to a screen with another rate.
pub fn set_frame_rate(rate: c_int) -> bool {
    FRAME_RATE.replace(rate) != rate
}

fn page_settings() -> BrowserSettings {
    BrowserSettings { windowless_frame_rate: FRAME_RATE.get(), background_color: 0xFFFF_FFFF, ..Default::default() }
}

/// Opens a page. The browser arrives later, in `Event::Created`. `space` is the folder `context` belongs to.
pub fn create_browser(tab: TabId, space: usize, url: &str, view: Arc<View>, context: &mut RequestContext, parent: sys::cef_window_handle_t) {
    let window = WindowInfo { shared_texture_enabled: cfg!(target_os = "macos") as _, ..WindowInfo::default().set_as_windowless(parent) };
    browser_host_create_browser(Some(&window), Some(&mut new_client(tab, space, view)), Some(&url.into()), Some(&page_settings()), None, Some(context));
}

/// Puts a cookie of another browser in a Space. Returns false if Chromium will not have it.
#[cfg(target_os = "macos")]
pub fn add_cookie(context: &RequestContext, c: &crate::import::Cookie) -> bool {
    use sys::cef_cookie_same_site_t::*;
    let same_site = match c.same_site {
        0 => CEF_COOKIE_SAME_SITE_NO_RESTRICTION,
        1 => CEF_COOKIE_SAME_SITE_LAX_MODE,
        2 => CEF_COOKIE_SAME_SITE_STRICT_MODE,
        _ => CEF_COOKIE_SAME_SITE_UNSPECIFIED,
    };
    let url = format!("{}://{}{}", if c.secure { "https" } else { "http" }, c.host.trim_start_matches('.'), c.path);
    let cookie = Cookie {
        name: c.name.as_str().into(),
        value: c.value.as_str().into(),
        // Without a dot in front it is for that one host, and has no domain.
        domain: if c.host.starts_with('.') { c.host.as_str().into() } else { Default::default() },
        path: c.path.as_str().into(),
        secure: c.secure as _,
        httponly: c.http_only as _,
        has_expires: (c.expires > 0) as _,
        expires: Basetime { val: c.expires },
        same_site: same_site.into(),
        ..Default::default()
    };
    context.cookie_manager(None).is_some_and(|all| all.set_cookie(Some(&url.as_str().into()), Some(&cookie), None) == 1)
}

pub fn with_host(browser: &Browser, f: impl FnOnce(BrowserHost)) {
    if let Some(host) = browser.host() {
        f(host);
    }
}

/// Chromium ignores a message whose number is not higher than the one before.
fn next_message() -> i32 {
    thread_local!(static SENT: Cell<i32> = const { Cell::new(0) });
    SENT.set(SENT.get() + 10);
    SENT.get()
}

/// Sends one DevTools message, to the page or to a worker it can reach. The answer comes
/// back as `Event::Evaluated` like the one of `evaluate`, which must have run in this tab before.
pub fn tell(browser: &Browser, session: Option<&str>, id: i32, method: &str, params: serde_json::Value) {
    let mut message = serde_json::json!({"id": next_message() + id, "method": method, "params": params});
    if let Some(session) = session {
        message["sessionId"] = session.into();
    }
    with_host(browser, |host| _ = host.send_dev_tools_message(Some(message.to_string().as_bytes())));
}

/// Runs `script` in the page. The result comes back as `Event::Evaluated` with the same `id`, 0 to 9.
pub fn evaluate(tab: TabId, browser: &Browser, id: i32, script: &str) {
    let Some(host) = browser.host() else { return };
    OBSERVERS.with_borrow_mut(|all| {
        all.entry(tab).or_insert_with(|| host.add_dev_tools_message_observer(Some(&mut Observer::new(tab))).expect("cannot observe the page"));
    });
    if let Some(mut params) = dictionary_value_create() {
        params.set_string(Some(&"expression".into()), Some(&script.into()));
        params.set_bool(Some(&"returnByValue".into()), 1);
        params.set_bool(Some(&"awaitPromise".into()), 1);
        host.execute_dev_tools_method(next_message() + id, Some(&"Runtime.evaluate".into()), Some(&mut params));
    }
}

/// What a page prints to its console when it is playing. Only `DisplayEvents` sees it.
const PLAYING: &str = "tern:playing";

/// Asks every frame, because most players are embedded from another site.
pub fn ask_if_playing(browser: &Browser) {
    let script = format!("if([...document.querySelectorAll('video,audio')].some(m=>!m.paused&&!m.ended))console.log('{PLAYING}')");
    let mut frames = CefStringList::new();
    browser.frame_identifiers(Some(&mut frames));
    for frame in frames.into_iter().filter_map(|id| browser.frame_by_identifier(Some(&id.as_str().into()))) {
        frame.execute_java_script(Some(&script.as_str().into()), None, 0);
    }
}

thread_local!(static PARKED: RefCell<Vec<TabId>> = const { RefCell::new(Vec::new()) });

/// Replaces the page of a closed tab with nothing, and keeps it that way. Its downloads go on.
pub fn park(tab: TabId, browser: &Browser) {
    forget(tab);
    PARKED.with_borrow_mut(|all| all.push(tab));
    with_host(browser, |host| {
        host.set_audio_muted(1);
        host.was_hidden(1);
    });
    if let Some(frame) = browser.main_frame() {
        frame.load_url(Some(&"about:blank".into()));
    }
}

fn is_parked(tab: TabId) -> bool {
    PARKED.with_borrow(|all| all.contains(&tab))
}

wrap_jsdialog_handler! {
    struct Dialogs {
        tab: TabId,
    }

    impl JsdialogHandler {
        // A closed tab may not ask "Leave this page?".
        fn on_before_unload_dialog(&self, _browser: Option<&mut Browser>, _text: Option<&CefString>, _reload: c_int, callback: Option<&mut JsdialogCallback>) -> c_int {
            let Some(callback) = callback.filter(|_| is_parked(self.tab)) else { return 0 };
            callback.cont(1, None);
            1
        }
    }
}

/// Call when a tab's browser goes away.
pub fn forget(tab: TabId) {
    OBSERVERS.with_borrow_mut(|all| all.remove(&tab));
    if let Some(pages) = PAGES.lock().unwrap().as_mut() {
        pages.remove(&tab);
    }
}

wrap_dev_tools_message_observer! {
    struct Observer {
        tab: TabId,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(&self, _browser: Option<&mut Browser>, message_id: c_int, success: c_int, result: Option<&[u8]>) {
            let value = result.filter(|_| success == 1).and_then(|r| serde_json::from_slice::<serde_json::Value>(r).ok());
            let value = value.and_then(|v| v.pointer("/result/value").or(v.pointer("/targetInfo/targetId")).or(v.get("data")).cloned()).unwrap_or_default();
            send(Event::Evaluated { tab: self.tab, id: message_id % 10, value });
        }

        fn on_dev_tools_event(&self, _browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) {
            if text(method) != "Target.attachedToTarget" {
                return;
            }
            let params: serde_json::Value = params.and_then(|p| serde_json::from_slice(p).ok()).unwrap_or_default();
            if params["targetInfo"]["type"] == "service_worker" && let Some(session) = params["sessionId"].as_str() {
                send(Event::Worker(self.tab, session.into()));
            }
        }
    }
}

wrap_client! {
    struct TernClient {
        render: RenderHandler,
        load: LoadHandler,
        display: DisplayHandler,
        find: FindHandler,
        life: LifeSpanHandler,
        request: RequestHandler,
        download: DownloadHandler,
        permission: PermissionHandler,
        menu: ContextMenuHandler,
        keys: KeyboardHandler,
        dialogs: JsdialogHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn find_handler(&self) -> Option<FindHandler> { Some(self.find.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life.clone()) }
        fn request_handler(&self) -> Option<RequestHandler> { Some(self.request.clone()) }
        fn download_handler(&self) -> Option<DownloadHandler> { Some(self.download.clone()) }
        fn permission_handler(&self) -> Option<PermissionHandler> { Some(self.permission.clone()) }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> { Some(self.menu.clone()) }
        fn keyboard_handler(&self) -> Option<KeyboardHandler> { Some(self.keys.clone()) }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> { Some(self.dialogs.clone()) }
    }
}

/// Chromium paints blue first, Slint wants red first.
fn to_pixels(bgra: &[u8], width: u32, height: u32) -> Pixels {
    let mut pixels = Pixels::new(width, height);
    for (to, from) in pixels.make_mut_bytes().chunks_exact_mut(4).zip(bgra.chunks_exact(4)) {
        to.copy_from_slice(&[from[2], from[1], from[0], from[3]]);
    }
    pixels
}

wrap_render_handler! {
    struct RenderEvents {
        tab: TabId,
        view: Arc<View>,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let (width, height) = self.view.get().0;
                *rect = Rect { x: 0, y: 0, width: (width.ceil() as i32).max(1), height: (height.ceil() as i32).max(1) };
            }
        }

        fn screen_info(&self, browser: Option<&mut Browser>, info: Option<&mut ScreenInfo>) -> c_int {
            let Some(info) = info else { return 0 };
            info.device_scale_factor = self.view.get().1;
            info.depth = 24;
            info.depth_per_component = 8;
            self.view_rect(browser, Some(&mut info.rect));
            info.available_rect = info.rect.clone();
            1
        }

        fn on_paint(&self, _browser: Option<&mut Browser>, kind: PaintElementType, _dirty: Option<&[Rect]>, buffer: *const u8, width: c_int, height: c_int) {
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            // SAFETY: CEF promises width * height * 4 bytes for the length of this call.
            let bytes = unsafe { std::slice::from_raw_parts(buffer, width as usize * height as usize * 4) };
            let pixels = to_pixels(bytes, width as u32, height as u32);
            send(if kind == PaintElementType::VIEW { Event::Paint(self.tab, pixels) } else { Event::Popup(self.tab, pixels) });
        }

        #[cfg(target_os = "macos")]
        fn on_accelerated_paint(&self, _browser: Option<&mut Browser>, kind: PaintElementType, _dirty: Option<&[Rect]>, info: Option<&AcceleratedPaintInfo>) {
            let Some(info) = info else { return };
            let (popup, size) = (kind != PaintElementType::VIEW, &info.extra.coded_size);
            if let Some(frame) = crate::frames::copy(self.tab, popup, info.shared_texture_io_surface, size.width, size.height) {
                send(Event::Frame(self.tab, popup, frame));
            }
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: c_int) {
            if show == 0 {
                send(Event::PopupRect(self.tab, None));
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let Some(r) = rect {
                send(Event::PopupRect(self.tab, Some([r.x as f32, r.y as f32, r.width as f32, r.height as f32])));
            }
        }
    }
}

wrap_load_handler! {
    struct LoadEvents {
        tab: TabId,
    }

    impl LoadHandler {
        fn on_loading_state_change(&self, _browser: Option<&mut Browser>, loading: c_int, back: c_int, forward: c_int) {
            send(Event::Loading { tab: self.tab, loading: loading == 1, back: back == 1, forward: forward == 1 });
        }

        fn on_load_start(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            let Some(frame) = frame.filter(|f| f.is_main() == 1) else { return };
            let url = CefString::from(&frame.url()).to_string();
            if url.starts_with("http") && let Some(script) = shield::hiding_script(&url) {
                frame.execute_java_script(Some(&script.as_str().into()), None, 0);
            }
        }

        fn on_load_error(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, code: Errorcode, reason: Option<&CefString>, url: Option<&CefString>) {
            // "Aborted" means the person stopped it, or it turned into a download.
            if frame.is_some_and(|f| f.is_main() == 1) && code != Errorcode::ABORTED {
                send(Event::Failed { tab: self.tab, reason: text(reason), url: text(url) });
            }
        }
    }
}

wrap_find_handler! {
    struct FindEvents {
        tab: TabId,
    }

    impl FindHandler {
        fn on_find_result(&self, _browser: Option<&mut Browser>, _id: c_int, count: c_int, rect: Option<&Rect>, active: c_int, last: c_int) {
            if last == 1 && count > 0 {
                send(Event::Found(self.tab, rect.filter(|_| active > 0).map(|r| r.y)));
            }
        }
    }
}

wrap_display_handler! {
    struct DisplayEvents {
        tab: TabId,
    }

    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if frame.is_some_and(|f| f.is_main() == 1) {
                set_page(self.tab, &text(url));
                send(Event::Url(self.tab, text(url)));
            }
        }

        fn on_console_message(&self, _browser: Option<&mut Browser>, _level: LogSeverity, message: Option<&CefString>, _source: Option<&CefString>, _line: c_int) -> c_int {
            let message = text(message);
            if message == PLAYING {
                send(Event::Playing(self.tab));
            } else if let Some((width, height)) = message.strip_prefix(extensions::SIZE).and_then(|size| size.split_once(' ')) {
                send(Event::Grown(self.tab, width.parse().unwrap_or(0.0), height.parse().unwrap_or(0.0)));
            } else {
                return 0;
            }
            1
        }

        fn on_status_message(&self, _browser: Option<&mut Browser>, value: Option<&CefString>) {
            send(Event::Link(self.tab, text(value)));
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            send(Event::Title(self.tab, text(title)));
        }

        fn on_favicon_urlchange(&self, browser: Option<&mut Browser>, urls: Option<&mut CefStringList>) {
            // The list is only borrowed, and a clone of it is empty.
            let first = urls.and_then(|urls| std::mem::take(urls).into_iter().next());
            let Some(browser) = browser else { return };
            if let (Some(url), Some(host), Some(frame)) = (first, browser.host(), browser.main_frame()) {
                let site = shield::host_of(&CefString::from(&frame.url()).to_string());
                host.download_image(Some(&url.as_str().into()), 1, 64, 0, Some(&mut IconArrived::new(self.tab, site)));
            }
        }

        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, fullscreen: c_int) {
            send(Event::Fullscreen(self.tab, fullscreen == 1));
        }

        fn on_cursor_change(&self, _browser: Option<&mut Browser>, _cursor: *mut u8, kind: CursorType, _custom: Option<&CursorInfo>) -> c_int {
            // Numbers match `cursors` in pages.slint.
            send(Event::Cursor(match kind {
                CursorType::HAND => 1,
                CursorType::IBEAM => 2,
                CursorType::EASTWESTRESIZE | CursorType::COLUMNRESIZE | CursorType::EASTRESIZE | CursorType::WESTRESIZE => 3,
                CursorType::NORTHSOUTHRESIZE | CursorType::ROWRESIZE | CursorType::NORTHRESIZE | CursorType::SOUTHRESIZE => 4,
                CursorType::GRAB => 5,
                CursorType::GRABBING => 6,
                CursorType::NOTALLOWED | CursorType::NODROP => 7,
                CursorType::CROSS => 8,
                CursorType::MOVE => 9,
                CursorType::WAIT | CursorType::PROGRESS => 10,
                CursorType::NONE => 11,
                _ => 0,
            }));
            1
        }
    }
}

wrap_completion_callback! {
    struct CacheCleared;

    impl CompletionCallback {}
}

// Chromium calls the callback without checking it, so passing None crashes the app.
pub fn clear_cache(context: &RequestContext) {
    context.clear_http_cache(Some(&mut CacheCleared::new()));
}

wrap_download_image_callback! {
    struct IconArrived {
        tab: TabId,
        site: String,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(&self, _url: Option<&CefString>, _status: c_int, image: Option<&mut Image>) {
            let (mut width, mut height) = (0, 0);
            let bitmap = image.and_then(|i| i.as_bitmap(2.0, ColorType::RGBA_8888, AlphaType::PREMULTIPLIED, Some(&mut width), Some(&mut height)));
            let Some(bitmap) = bitmap else { return };
            let mut bytes = vec![0; bitmap.size()];
            bitmap.data(Some(&mut bytes), 0);
            if width > 0 && height > 0 && bytes.len() == (width * height * 4) as usize {
                send(Event::Icon(self.tab, self.site.clone(), Pixels::clone_from_slice(&bytes, width as u32, height as u32)));
            }
        }
    }
}

wrap_life_span_handler! {
    struct LifeEvents {
        tab: TabId,
        space: usize,
        view: Arc<View>,
    }

    impl LifeSpanHandler {
        // The new page becomes a tab. It keeps its link to this one, which "Sign in with" needs.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: c_int,
            url: Option<&CefString>,
            _name: Option<&CefString>,
            disposition: WindowOpenDisposition,
            user_gesture: c_int,
            _features: Option<&PopupFeatures>,
            window: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            settings: Option<&mut BrowserSettings>,
            _extra: Option<&mut Option<DictionaryValue>>,
            _no_javascript: Option<&mut c_int>,
        ) -> c_int {
            let url = text(url);
            // Pages may not open tabs on their own, only in answer to a click.
            // An empty page or a `blob:` belongs to the page that opens it.
            let allowed = shield::is_web(&url) || url.is_empty() || url == "about:blank" || url.starts_with("blob:http");
            let (true, true, Some(window), Some(client), Some(settings)) = (user_gesture == 1, allowed, window, client, settings) else { return 1 };
            let (tab, view) = (next_tab(), {
                let (size, scale) = self.view.get();
                View::new(size, scale)
            });
            let parent = window.parent_view;
            *window = WindowInfo { shared_texture_enabled: cfg!(target_os = "macos") as _, ..WindowInfo::default().set_as_windowless(parent.cast()) };
            *client = Some(new_client(tab, self.space, view.clone()));
            *settings = page_settings();
            send(Event::OpenWindow { from: self.tab, tab, view, background: disposition == WindowOpenDisposition::NEW_BACKGROUND_TAB });
            0
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                send(Event::Created(self.tab, browser.clone()));
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            send(Event::Closed(self.tab, browser.map_or(0, |b| b.identifier())));
        }
    }
}

wrap_request_handler! {
    struct Requests {
        tab: TabId,
        resources: ResourceRequestHandler,
    }

    impl RequestHandler {
        fn on_before_browse(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, _user_gesture: c_int, _is_redirect: c_int) -> c_int {
            (is_parked(self.tab) && request.is_some_and(|r| CefString::from(&r.url()).to_string() != "about:blank")) as _
        }

        // Middle click, or a click with Command, Ctrl or Shift held.
        fn on_open_urlfrom_tab(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, url: Option<&CefString>, disposition: WindowOpenDisposition, user_gesture: c_int) -> c_int {
            let url = text(url);
            if user_gesture == 1 && shield::is_web(&url) {
                send(Event::Open { from: self.tab, url, background: disposition == WindowOpenDisposition::NEW_BACKGROUND_TAB });
            }
            1
        }

        // Runs on the network thread.
        fn auth_credentials(
            &self,
            _browser: Option<&mut Browser>,
            origin: Option<&CefString>,
            proxy: c_int,
            host: Option<&CefString>,
            port: c_int,
            _realm: Option<&CefString>,
            _scheme: Option<&CefString>,
            callback: Option<&mut AuthCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            let site = if matches!(port, 80 | 443) { text(host) } else { format!("{}:{port}", text(host)) };
            send(Event::SignIn { tab: self.tab, site, encrypted: shield::is_private(&text(origin)), proxy: proxy == 1, answer: callback.clone() });
            1
        }

        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: c_int,
            _is_download: c_int,
            _initiator: Option<&CefString>,
            _disable_default: Option<&mut c_int>,
        ) -> Option<ResourceRequestHandler> {
            Some(self.resources.clone())
        }
    }
}

fn resource_name(kind: ResourceType) -> &'static str {
    match kind {
        ResourceType::SUB_FRAME => "sub_frame",
        ResourceType::STYLESHEET => "stylesheet",
        ResourceType::SCRIPT | ResourceType::WORKER | ResourceType::SHARED_WORKER | ResourceType::SERVICE_WORKER => "script",
        ResourceType::IMAGE | ResourceType::FAVICON => "image",
        ResourceType::FONT_RESOURCE => "font",
        ResourceType::MEDIA => "media",
        ResourceType::XHR => "xhr",
        ResourceType::PING | ResourceType::CSP_REPORT => "ping",
        ResourceType::OBJECT | ResourceType::PLUGIN_RESOURCE => "object",
        _ => "other",
    }
}

wrap_resource_request_handler! {
    struct Resources {
        tab: TabId,
        // The site a service worker belongs to. Empty for a tab.
        worker: String,
    }

    impl ResourceRequestHandler {
        // Also on the network thread. The files of a new page are judged by its address, and the
        // first ones can come before `on_address_change`. A download leaves the page where it was.
        fn on_resource_response(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, response: Option<&mut Response>) -> c_int {
            if let (Some(request), Some(response)) = (request, response) && request.resource_type() == ResourceType::MAIN_FRAME {
                let text = |s: CefStringUserfree| CefString::from(&s).to_string().to_lowercase();
                let attached = text(response.header_by_name(Some(&"Content-Disposition".into()))).starts_with("attachment");
                if !attached && text(response.mime_type()).contains("html") {
                    set_page(self.tab, &CefString::from(&request.url()).to_string());
                }
            }
            0
        }

        // Runs on the network thread, once for every file a page loads.
        fn on_before_resource_load(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, _callback: Option<&mut Callback>) -> ReturnValue {
            let Some(request) = request else { return ReturnValue::CONTINUE };
            let url = CefString::from(&request.url()).to_string();
            if !url.starts_with("http") && !url.starts_with("ws") {
                return ReturnValue::CONTINUE;
            }
            let method = CefString::from(&request.method()).to_string();
            if request.resource_type() == ResourceType::MAIN_FRAME {
                if shield::needs_warning(&url, &method) {
                    send(Event::Failed { tab: self.tab, reason: "NOT_ENCRYPTED".into(), url });
                    return ReturnValue::CANCEL;
                }
                if method == "GET" && let Some(better) = shield::clean(&url) {
                    request.set_url(Some(&better.as_str().into()));
                    if url.starts_with("http:") && better.starts_with("https:") {
                        send(Event::Upgraded(self.tab, better));
                    }
                }
            } else {
                let page = if self.worker.is_empty() { page_of(self.tab) } else { self.worker.clone() };
                // An extension was chosen by the user, and its requests are not those of a site.
                if !page.starts_with("chrome-extension:") && let Some(kind) = shield::check(&page, &url, resource_name(request.resource_type()), &method) {
                    send(Event::Blocked(self.tab, kind));
                    return ReturnValue::CANCEL;
                }
            }
            if shield::CONFIG.read().unwrap().as_ref().is_some_and(|c| c.gpc) {
                request.set_header_by_name(Some(&"Sec-GPC".into()), Some(&"1".into()), 1);
            }
            ReturnValue::CONTINUE
        }
    }
}

// ---- Downloads ----

pub fn set_download_target(target: DownloadTarget) {
    TARGET.set(target);
}

pub fn with_download(id: u32, f: impl FnOnce(&DownloadItemCallback)) {
    DOWNLOADS.with_borrow(|all| all.get(&id).map(f));
}

/// `report.pdf`, then `report (1).pdf`, and so on. Never replaces a file.
fn free_path(folder: &Path, name: &str) -> PathBuf {
    // Keep only the last part, so a site cannot choose another folder.
    let name = Path::new(name).file_name().map(PathBuf::from).unwrap_or_else(|| "download".into());
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let ending = name.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let numbered = (1..).map(|n| folder.join(format!("{stem} ({n}){ending}")));
    std::iter::once(folder.join(&name)).chain(numbered).find(|p| !p.exists()).expect("numbers do not run out")
}

wrap_download_handler! {
    struct DownloadEvents {
        tab: TabId,
        space: usize,
    }

    impl DownloadHandler {
        fn can_download(&self, _browser: Option<&mut Browser>, _url: Option<&CefString>, _method: Option<&CefString>) -> c_int {
            1
        }

        fn on_before_download(&self, _browser: Option<&mut Browser>, _item: Option<&mut DownloadItem>, name: Option<&CefString>, callback: Option<&mut BeforeDownloadCallback>) -> c_int {
            let target = TARGET.with_borrow(Clone::clone);
            if let Some(callback) = callback {
                let path = free_path(&target.folder, &text(name));
                callback.cont(Some(&path_string(&path)), target.ask as c_int);
            }
            1
        }

        fn on_download_updated(&self, _browser: Option<&mut Browser>, item: Option<&mut DownloadItem>, callback: Option<&mut DownloadItemCallback>) {
            let Some(item) = item else { return };
            // The store's file is gone once the extension is installed.
            // Any other file of this kind is listed like every download.
            let from = |url: CefStringUserfree, host: &str| CefString::from(&url).to_string().starts_with(&format!("https://{host}/"));
            if CefString::from(&item.mime_type()).to_string() == "application/x-chrome-extension"
                && page_of(self.tab).starts_with("https://chromewebstore.google.com/")
                && from(item.original_url(), "clients2.google.com")
                && (from(item.url(), "clients2.google.com") || from(item.url(), "clients2.googleusercontent.com"))
            {
                return;
            }
            let path = PathBuf::from(CefString::from(&item.full_path()).to_string());
            if path.as_os_str().is_empty() {
                return;
            }
            // Chromium counts from 1 again in every Space.
            // ponytail: a million downloads per Space, then the numbers meet.
            let id = self.space as u32 * 1_000_000 + item.id();
            let state = if item.is_complete() == 1 {
                DownloadState::Done
            } else if item.is_canceled() == 1 || item.is_interrupted() == 1 {
                DownloadState::Failed
            } else if item.is_paused() == 1 {
                DownloadState::Paused
            } else {
                DownloadState::Active
            };
            DOWNLOADS.with_borrow_mut(|all| match (state, callback) {
                (DownloadState::Active | DownloadState::Paused, Some(callback)) => drop(all.insert(id, callback.clone())),
                _ => drop(all.remove(&id)),
            });
            send(Event::Download(Download { id, tab: self.tab, path, received: item.received_bytes(), total: item.total_bytes(), speed: item.current_speed(), state }));
        }
    }
}

// ---- Permissions ----

pub fn answer(request: u64, allow: bool) {
    match ANSWERS.with_borrow_mut(|all| all.remove(&request)) {
        Some(Answer::Media(callback, wanted)) if allow => callback.cont(wanted),
        Some(Answer::Media(callback, _)) => callback.cancel(),
        Some(Answer::Prompt(callback, _)) => callback.cont(if allow { PermissionRequestResult::ACCEPT } else { PermissionRequestResult::DENY }),
        None => {}
    }
}

/// Names used here match the `perm-` settings. Empty, which means no, if any part has no name.
fn permission_names(mask: u32) -> Vec<&'static str> {
    const NAMES: [(u32, &str); 6] = [(4, "camera"), (256, "location"), (4096, "microphone"), (32768, "notifications"), (16, "clipboard"), (16384, "downloads")];
    if NAMES.iter().fold(mask, |left, (bit, _)| left & !bit) != 0 {
        return Vec::new();
    }
    NAMES
        .into_iter()
        .filter_map(|(bit, name)| (mask & bit != 0).then_some(name))
        .collect()
}

wrap_permission_handler! {
    struct Permissions {
        tab: TabId,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, origin: Option<&CefString>, wanted: u32, callback: Option<&mut MediaAccessCallback>) -> c_int {
            let Some(callback) = callback else { return 0 };
            // Bits: 1 and 4 are the microphone and the sound of the computer, 2 and 8 the camera and the screen.
            let what: Vec<_> = [(1, "microphone"), (2, "camera"), (4 | 8, "screen")].into_iter().filter_map(|(bit, name)| (wanted & bit != 0).then_some(name)).collect();
            let request = next_request();
            ANSWERS.with_borrow_mut(|all| all.insert(request, Answer::Media(callback.clone(), wanted)));
            send(Event::Ask { tab: self.tab, origin: text(origin), what, request });
            1
        }

        fn on_show_permission_prompt(&self, _browser: Option<&mut Browser>, id: u64, origin: Option<&CefString>, wanted: u32, callback: Option<&mut PermissionPromptCallback>) -> c_int {
            let Some(callback) = callback else { return 0 };
            let request = next_request();
            ANSWERS.with_borrow_mut(|all| all.insert(request, Answer::Prompt(callback.clone(), id)));
            send(Event::Ask { tab: self.tab, origin: text(origin), what: permission_names(wanted), request });
            1
        }

        // Chromium swaps prompts when a page asks for several things. An answer to
        // the one it took back would count for the one that replaced it.
        fn on_dismiss_permission_prompt(&self, _browser: Option<&mut Browser>, id: u64, _result: PermissionRequestResult) {
            let gone = |answer: &Answer| matches!(answer, Answer::Prompt(_, prompt) if *prompt == id);
            ANSWERS.with_borrow_mut(|all| {
                all.extract_if(|_, answer| gone(answer)).for_each(|(request, _)| send(Event::AskGone(request)));
            });
        }
    }
}

fn next_request() -> u64 {
    thread_local!(static NEXT: Cell<u64> = const { Cell::new(1) });
    NEXT.replace(NEXT.get() + 1)
}

// ---- Right-click menu ----

/// Runs the chosen command, or closes the menu if `None`.
pub fn choose_menu_item(command: Option<i32>) {
    if let Some(callback) = MENU.take() {
        match command {
            Some(id) => callback.cont(id, EventFlags::default()),
            None => callback.cancel(),
        }
    }
}

wrap_context_menu_handler! {
    struct Menus {
        tab: TabId,
    }

    impl ContextMenuHandler {
        fn run_context_menu(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, params: Option<&mut ContextMenuParams>, model: Option<&mut MenuModel>, callback: Option<&mut RunContextMenuCallback>) -> c_int {
            let (Some(params), Some(model), Some(callback)) = (params, model, callback) else { return 0 };
            let items: Vec<_> = (0..model.count())
                .filter(|&i| model.is_enabled_at(i) == 1)
                .map(|i| (model.command_id_at(i), CefString::from(&model.label_at(i)).to_string().replace('&', "")))
                .filter(|(_, label)| !label.is_empty())
                .collect();
            MENU.set(Some(callback.clone()));
            let text = |s: CefStringUserfree| CefString::from(&s).to_string();
            send(Event::Menu(Menu {
                tab: self.tab,
                x: params.xcoord() as f32,
                y: params.ycoord() as f32,
                link: text(params.link_url()),
                image: if params.media_type() == ContextMenuMediaType::IMAGE { text(params.source_url()) } else { String::new() },
                selection: text(params.selection_text()),
                editable: params.is_editable() == 1,
                items,
            }));
            1
        }
    }
}

// ---- Input ----

wrap_keyboard_handler! {
    struct Keys {
        tab: TabId,
    }

    impl KeyboardHandler {
        // Runs after the page had its turn, and only if it did not handle the key.
        fn on_key_event(&self, _browser: Option<&mut Browser>, event: Option<&KeyEvent>, _os_event: *mut u8) -> c_int {
            let Some(event) = event else { return 0 };
            let held = event.modifiers & input::HELD;
            // F5 and F12 need nothing held.
            let used = event.type_ == KeyEventType::RAWKEYDOWN && (held & input::SHORTCUT != 0 || matches!(event.windows_key_code, 0x74 | 0x7B));
            if used {
                send(Event::UnusedKey(self.tab, event.windows_key_code, held));
            }
            used as _
        }
    }
}

pub mod input {
    use super::*;
    use slint::language::{KeyEvent as SlintKey, KeyboardModifiers};
    use slint::platform::Key;

    const SHIFT: u32 = 1 << 1;
    const CONTROL: u32 = 1 << 2;
    const ALT: u32 = 1 << 3;
    const LEFT_BUTTON: u32 = 1 << 4;
    const COMMAND: u32 = 1 << 7;
    const REPEAT: u32 = 1 << 13;
    pub const HELD: u32 = SHIFT | CONTROL | ALT | COMMAND;
    /// Command on a Mac, Ctrl elsewhere.
    pub const SHORTCUT: u32 = if cfg!(target_os = "macos") { COMMAND } else { CONTROL };

    /// Slint's "control" is the Command key on a Mac, and "meta" is Control.
    pub fn flags(m: &KeyboardModifiers) -> u32 {
        let (control, meta) = if cfg!(target_os = "macos") { (COMMAND, CONTROL) } else { (CONTROL, COMMAND) };
        [(m.shift, SHIFT), (m.alt, ALT), (m.control, control), (m.meta, meta)].iter().filter(|(on, _)| *on).map(|(_, f)| f).sum()
    }

    pub fn mouse(x: f32, y: f32, m: &KeyboardModifiers, dragging: bool) -> MouseEvent {
        MouseEvent { x: x as i32, y: y as i32, modifiers: flags(m) | if dragging { LEFT_BUTTON } else { 0 } }
    }

    /// `smooth` is a trackpad. Its steps are small and many, and Chromium must not add its own.
    pub fn wheel(x: f32, y: f32, m: &KeyboardModifiers, smooth: bool) -> MouseEvent {
        const PRECISE: u32 = 1 << 14;
        let event = mouse(x, y, m, false);
        MouseEvent { modifiers: event.modifiers | if smooth { PRECISE } else { 0 }, ..event }
    }

    /// Windows key code, macOS key code and character for keys that do not type text.
    fn special(c: char) -> Option<(i32, i32, u16)> {
        let table: [(Key, (i32, i32, u16)); 27] = [
            (Key::Backspace, (0x08, 51, 0x7F)),
            (Key::Tab, (0x09, 48, 0x09)),
            (Key::Backtab, (0x09, 48, 0x19)),
            (Key::Return, (0x0D, 36, 0x0D)),
            (Key::Escape, (0x1B, 53, 0x1B)),
            (Key::Delete, (0x2E, 117, 0xF728)),
            (Key::UpArrow, (0x26, 126, 0xF700)),
            (Key::DownArrow, (0x28, 125, 0xF701)),
            (Key::LeftArrow, (0x25, 123, 0xF702)),
            (Key::RightArrow, (0x27, 124, 0xF703)),
            (Key::Home, (0x24, 115, 0xF729)),
            (Key::End, (0x23, 119, 0xF72B)),
            (Key::PageUp, (0x21, 116, 0xF72C)),
            (Key::PageDown, (0x22, 121, 0xF72D)),
            (Key::Insert, (0x2D, 114, 0xF727)),
            (Key::F1, (0x70, 122, 0xF704)),
            (Key::F2, (0x71, 120, 0xF705)),
            (Key::F3, (0x72, 99, 0xF706)),
            (Key::F4, (0x73, 118, 0xF707)),
            (Key::F5, (0x74, 96, 0xF708)),
            (Key::F6, (0x75, 97, 0xF709)),
            (Key::F7, (0x76, 98, 0xF70A)),
            (Key::F8, (0x77, 100, 0xF70B)),
            (Key::F9, (0x78, 101, 0xF70C)),
            (Key::F10, (0x79, 109, 0xF70D)),
            (Key::F11, (0x7A, 103, 0xF70E)),
            (Key::F12, (0x7B, 111, 0xF70F)),
        ];
        table.into_iter().find(|(key, _)| char::from(*key) == c).map(|(_, codes)| codes)
    }

    /// Windows and macOS key codes for a key that types `c` on a US keyboard.
    fn printable(c: char) -> (i32, i32) {
        const MAC_LETTERS: [i32; 26] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6];
        const MAC_DIGITS: [i32; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
        const SYMBOLS: [(&str, i32, i32); 12] = [
            (" ", 0x20, 49), ("-_", 0xBD, 27), ("=+", 0xBB, 24), ("[{", 0xDB, 33), ("]}", 0xDD, 30), ("\\|", 0xDC, 42),
            (";:", 0xBA, 41), ("'\"", 0xDE, 39), (",<", 0xBC, 43), (".>", 0xBE, 47), ("/?", 0xBF, 44), ("`~", 0xC0, 50),
        ];
        let upper = c.to_ascii_uppercase();
        if upper.is_ascii_uppercase() {
            return (upper as i32, MAC_LETTERS[(upper as u8 - b'A') as usize]);
        }
        let digit = c.to_digit(10).or_else(|| ")!@#$%^&*(".find(c).map(|i| i as u32));
        if let Some(digit) = digit {
            return (0x30 + digit as i32, MAC_DIGITS[digit as usize]);
        }
        // Other alphabets have no key code of their own. The character carries the meaning.
        SYMBOLS.iter().find(|(keys, ..)| keys.contains(c)).map_or((0, 0), |&(_, windows, mac)| (windows, mac))
    }

    /// Windows key code and held keys, which is how Chromium names a key it gives back.
    pub fn code(event: &SlintKey) -> (i32, u32) {
        #[allow(unused_mut)]
        let mut first = event.text.chars().next().unwrap_or_default();
        // Option types other characters on a Mac, like a pi for P.
        #[cfg(target_os = "macos")]
        if event.modifiers.alt && special(first).is_none() && let Some(plain) = crate::mac::key_without_option() {
            first = plain;
        }
        (special(first).map_or_else(|| printable(first).0, |codes| codes.0), flags(&event.modifiers))
    }

    /// The same for a shortcut the way Chromium writes it: "⇧⌘Y" on a Mac, "Ctrl+Shift+Y" elsewhere.
    pub fn named(text: &str) -> Option<(i32, u32)> {
        const HELD_KEYS: [(&str, u32); 8] = [("⌃", CONTROL), ("⌥", ALT), ("⇧", SHIFT), ("⌘", COMMAND), ("Ctrl+", CONTROL), ("Alt+", ALT), ("Shift+", SHIFT), ("Search+", COMMAND)];
        const NAMES: [(&str, i32); 20] = [
            ("←", 0x25), ("↑", 0x26), ("→", 0x27), ("↓", 0x28), ("↖", 0x24), ("↘", 0x23), ("⇞", 0x21), ("⇟", 0x22), ("⌦", 0x2E), ("␣", 0x20),
            ("Left", 0x25), ("Up", 0x26), ("Right", 0x27), ("Down", 0x28), ("Home", 0x24), ("End", 0x23), ("Page Up", 0x21), ("Page Down", 0x22), ("Space", 0x20), ("Delete", 0x2E),
        ];
        let (mut rest, mut held) = (text, 0);
        while let Some((name, flag)) = HELD_KEYS.iter().find(|(name, _)| rest.starts_with(name)) {
            (rest, held) = (&rest[name.len()..], held | flag);
        }
        let named = NAMES.iter().find(|(name, _)| name.eq_ignore_ascii_case(rest)).map(|(_, code)| *code);
        let mut letters = rest.chars();
        let code = named.or_else(|| letters.next().filter(|_| letters.next().is_none()).map(|c| printable(c).0))?;
        (code != 0).then_some((code, held))
    }

    pub fn key(host: &BrowserHost, event: &SlintKey, pressed: bool) {
        let Some(first) = event.text.chars().next() else { return };
        let modifiers = flags(&event.modifiers) | if event.repeat { REPEAT } else { 0 };
        let special = special(first);
        // Modifier keys on their own arrive as control characters. The page sees them as flags.
        if special.is_none() && first.is_control() {
            return;
        }
        let (windows, mac, character) = special.unwrap_or_else(|| {
            let (windows, mac) = printable(first);
            (windows, mac, first as u32 as u16)
        });
        let make = |type_, character| KeyEvent {
            type_,
            modifiers,
            windows_key_code: windows,
            native_key_code: mac,
            character,
            unmodified_character: character,
            ..Default::default()
        };
        if !pressed {
            return host.send_key_event(Some(&make(KeyEventType::KEYUP, character)));
        }
        host.send_key_event(Some(&make(KeyEventType::RAWKEYDOWN, character)));
        let types_text = special.is_none() || matches!(first, '\n' | '\t') || first == char::from(Key::Return);
        if types_text && !event.modifiers.control && !event.modifiers.meta {
            let units: Vec<u16> = if special.is_some() { vec![character] } else { event.text.encode_utf16().collect() };
            for unit in units {
                // For a typed character the "key code" is the character itself.
                let event = KeyEvent { windows_key_code: unit as i32, ..make(KeyEventType::CHAR, unit) };
                host.send_key_event(Some(&event));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_shortcuts_of_extensions() {
            assert_eq!(named("⇧⌘Y"), Some((0x59, SHIFT | COMMAND)));
            assert_eq!(named("⌥⇧,"), Some((0xBC, ALT | SHIFT)));
            assert_eq!(named("Ctrl+Shift+Left"), Some((0x25, CONTROL | SHIFT)));
            assert_eq!(named("Media Next Track"), None);
            assert_eq!(named(""), None);
        }

        #[test]
        fn knows_key_codes() {
            assert_eq!(printable('a'), (0x41, 0));
            assert_eq!(printable('Z'), (0x5A, 6));
            assert_eq!(printable('!'), (0x31, 18));
            assert_eq!(printable('?'), (0xBF, 44));
            assert_eq!(printable('م'), (0, 0));
            assert_eq!(special(Key::LeftArrow.into()).unwrap().0, 0x25);
        }

        #[test]
        fn downloads_stay_in_their_folder() {
            let dir = std::env::temp_dir();
            assert_eq!(free_path(&dir, "../../evil-tern-test.sh"), dir.join("evil-tern-test.sh"));
            let taken = dir.join(format!("tern-{}.txt", std::process::id()));
            std::fs::write(&taken, "").unwrap();
            let next = free_path(&dir, taken.file_name().unwrap().to_str().unwrap());
            assert_eq!(next, dir.join(format!("tern-{} (1).txt", std::process::id())));
            std::fs::remove_file(taken).unwrap();
        }
    }
}
