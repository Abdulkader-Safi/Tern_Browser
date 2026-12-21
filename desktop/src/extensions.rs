//! Chrome extensions. Chromium runs them. This gives them a list, a button and a place for their tabs.
//!
//! Chromium's controls are on its own `chrome://extensions` page, which it only opens in a
//! window of its own. So every Space with extensions has such a window, and it is never shown.

use crate::engine::{Event, Pixels, send, tell};
use cef::*;
use std::{cell::RefCell, os::raw::c_int, path::Path};

/// Our own extension in `assets/bridge`. The number comes from the key in its manifest.
pub const BRIDGE: &str = "ohpmpmepmgjmommeinepdhknihkjefie";

/// Part of Chromium itself.
const BUILT_IN: &str = "admccjkmockfdflocgggjfgdacdodkdf";

#[derive(Clone)]
pub struct Extension {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub on: bool,
    pub from: From,
    pub icon: Option<Pixels>,
    /// What it may do and the sites it may do it on, as in its manifest.
    pub permissions: Vec<String>,
    /// Name, key code and held keys of each shortcut. See `input::code`.
    pub shortcuts: Vec<(String, (i32, u32))>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum From {
    /// Someone added it here.
    Store,
    /// Someone added it in another Space. See `share`.
    Shared,
    Folder,
}

impl Extension {
    pub fn may(&self, what: &str) -> bool {
        self.permissions.iter().any(|p| p == what)
    }
}

/// An extension wants something that only Tern can do. The answer goes back with `answer`.
pub struct Ask {
    pub id: String,
    pub session: String,
    pub call: i64,
    pub what: Want,
}

pub enum Want {
    /// A picture of the tab on screen, as "png" or "jpeg" with this quality.
    Capture(String, i64),
    /// Its side panel, with this page.
    Panel(String),
    /// Chromium is about to ask the person something for it, or is done.
    Question(bool),
    /// Put these tabs, by target, in this group, or in a new one. The answer is its number.
    Group(Vec<String>, Option<u32>),
    Ungroup(Vec<String>),
    /// Change the name, colour or collapsed state of a group, as `chrome.tabGroups.update` has them.
    Update(u32, serde_json::Value),
}

/// A tab group as extensions see it. `targets` are what DevTools calls its tabs.
pub struct Group {
    pub id: u32,
    pub title: String,
    pub color: &'static str,
    pub collapsed: bool,
    pub targets: Vec<String>,
}

#[derive(Default)]
struct Helper {
    folder: usize,
    browser: Option<Browser>,
    window: Option<Window>,
    listener: Option<Registration>,
    /// What DevTools calls this Space.
    context: String,
    parts: Vec<Part>,
    /// See `tab_numbers`.
    numbers: Vec<i64>,
    /// Which number Chromium gave which target.
    targets: Vec<(i64, String)>,
    groups: Vec<Group>,
    /// Extensions with the `tabGroups` permission, the only ones that learn what groups are called.
    readers: Vec<String>,
    target: String,
    /// What was last given to `tabs_changed`.
    tabs: String,
}

thread_local!(static HELPERS: RefCell<Vec<Helper>> = const { RefCell::new(Vec::new()) });

/// Puts the bridge where Chromium can load it. Returns its folder.
pub fn write_bridge(profile: &Path) -> std::io::Result<std::path::PathBuf> {
    let folder = profile.join("bridge");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("background.js"), include_str!("../assets/bridge/background.js"))?;
    std::fs::write(folder.join("manifest.json"), include_str!("../assets/bridge/manifest.json"))?;
    Ok(folder)
}

/// Whether anything was ever installed there.
pub fn any_in(space_folder: &Path) -> bool {
    std::fs::read_dir(space_folder.join("Extensions")).is_ok_and(|mut all| all.any(|e| e.is_ok_and(|e| e.file_name().len() == 32)))
}

/// Starts to send `Event::Extensions` for this folder, now and after every change.
pub fn watch(folder: usize, context: &mut RequestContext) {
    if HELPERS.with_borrow(|all| all.iter().any(|h| h.folder == folder)) {
        return;
    }
    HELPERS.with_borrow_mut(|all| all.push(Helper { folder, ..Default::default() }));
    let (mut client, mut delegate) = (HelperClient::new(folder), HelperView::new());
    let view = browser_view_create(Some(&mut client), Some(&"chrome://extensions/".into()), Some(&Default::default()), None, Some(context), Some(&mut delegate));
    let Some(view) = view else { return };
    let window = window_create_top_level(Some(&mut HelperWindow::new(view)));
    HELPERS.with_borrow_mut(|all| all.iter_mut().filter(|h| h.folder == folder).for_each(|h| h.window = window.clone()));
}

/// Closes the hidden windows of this folder, or all of them.
pub fn unwatch(folder: Option<usize>) {
    let gone: Vec<_> = HELPERS.with_borrow_mut(|all| all.extract_if(.., |h| folder.is_none_or(|f| f == h.folder)).collect());
    let parked: Vec<_> = PARKED.with_borrow(|all| all.iter().filter(|(f, _)| folder.is_none_or(|folder| folder == *f)).map(|(_, b)| b.clone()).collect());
    for host in parked.iter().filter_map(|b| b.host()) {
        host.close_browser(1);
    }
    for helper in gone {
        if let Some(host) = helper.browser.and_then(|b| b.host()) {
            host.close_browser(1);
        }
        if let Some(window) = helper.window {
            window.close();
        }
    }
}

fn run(folder: usize, script: &str) {
    let browser = HELPERS.with_borrow(|all| all.iter().find(|h| h.folder == folder).and_then(|h| h.browser.clone()));
    if let Some(browser) = browser {
        if let Some(frame) = browser.main_frame() {
            frame.execute_java_script(Some(&script.into()), None, 0);
        }
    }
}

pub fn set_on(folder: usize, id: &str, on: bool) {
    run(folder, &format!("chrome.management.setEnabled({id:?}, {on})"));
}

/// Chromium switches off what came from a folder while developer mode is off.
pub fn set_developer_mode(folder: usize, on: bool) {
    run(folder, &format!("chrome.developerPrivate.updateProfileConfiguration({{inDeveloperMode: {on}}})"));
}

/// Asks for a folder with an extension that is not from the store, and adds it.
pub fn load(folder: usize) {
    // Closing the chooser is an error too, but not one to talk about.
    run(folder, &format!("chrome.developerPrivate.loadUnpacked({{failQuietly: true, populateError: true}}).then(e => e?.error && console.log('{NOT_LOADED}' + e.error)).catch(() => 0)"));
}

/// Brings the hidden window up, see-through and in the place of ours, so a question of
/// Chromium that belongs to it can be seen.
fn show_question(folder: usize, over: sys::cef_window_handle_t) -> Option<Browser> {
    let (browser, window) = HELPERS.with_borrow(|all| all.iter().find(|h| h.folder == folder).and_then(|h| Some((h.browser.clone()?, h.window.clone()?))))?;
    #[cfg(target_os = "macos")]
    if let Some(host) = browser.host() {
        crate::mac::make_invisible(host.window_handle());
        crate::mac::cover(host.window_handle(), over.cast());
    }
    window.show();
    // Chromium may take the other hidden window for it.
    ASKING.set(true);
    #[cfg(target_os = "macos")]
    for host in PARKED.with_borrow(|all| all.iter().filter(|(f, _)| *f == folder).filter_map(|(_, b)| b.host()).collect::<Vec<_>>()) {
        crate::mac::cover(host.window_handle(), over.cast());
    }
    Some(browser)
}

pub fn question(folder: usize, over: Option<sys::cef_window_handle_t>) {
    match over {
        Some(over) => _ = show_question(folder, over),
        None => {
            ASKING.set(false);
            let window = HELPERS.with_borrow(|all| all.iter().find(|h| h.folder == folder).and_then(|h| h.window.clone()));
            window.inspect(|w| w.hide());
        }
    }
}

// ---- The same extensions in every Space ----

/// Chromium adds what is listed in this folder to each of its profiles when they start, and
/// removes it again once it is not listed any more.
fn shared_file(profile: &Path, id: &str) -> std::path::PathBuf {
    profile.join("chromium/External Extensions").join(format!("{id}.json"))
}

pub fn is_shared(profile: &Path, id: &str) -> bool {
    shared_file(profile, id).exists()
}

pub fn any_shared(profile: &Path) -> bool {
    std::fs::read_dir(profile.join("chromium/External Extensions")).is_ok_and(|mut all| all.next().is_some())
}

pub fn share(profile: &Path, id: &str, on: bool) -> std::io::Result<()> {
    let file = shared_file(profile, id);
    if !on {
        return if file.exists() { std::fs::remove_file(file) } else { Ok(()) };
    }
    std::fs::create_dir_all(file.parent().unwrap_or(profile))?;
    std::fs::write(file, r#"{"external_update_url": "https://clients2.google.com/service/update2/crx"}"#)
}

/// Chromium asks before it removes one.
// ponytail: only see-through on macOS. The other systems need their own way before Tern ships there.
pub fn remove(folder: usize, id: &str, over: sys::cef_window_handle_t) {
    let Some(browser) = show_question(folder, over) else { return };
    let script = format!("chrome.management.uninstall({id:?}).then(() => {id:?}, () => '').then(gone => console.log('{ANSWERED}' + gone))");
    // Chromium wants this to come from a click, and it did.
    tell(&browser, None, 0, "Runtime.evaluate", serde_json::json!({"expression": script, "userGesture": true}));
}

/// Finds the numbers extensions know our tabs by. Runs in the bridge. The first one is the
/// tab on screen, or 0. `target` is what DevTools calls that tab.
fn tab_numbers(target: &str) -> String {
    format!(
        "chrome.debugger.getTargets().then(all => [(all.find(t => t.id == {target:?}) || {{}}).tabId || 0, \
         all.filter(t => t.tabId && /^https?:/.test(t.url)).map(t => [t.tabId, t.id])])"
    )
}

/// The numbers of the tabs in this folder, the one on screen first.
pub fn numbers(folder: usize) -> Vec<i64> {
    HELPERS.with_borrow(|all| all.iter().find(|h| h.folder == folder).map(|h| h.numbers.clone())).filter(|n| !n.is_empty()).unwrap_or(vec![0])
}

/// What extension `id` knows about the tabs of this folder, for `tabs_script`.
pub fn tabs(folder: usize, id: &str) -> serde_json::Value {
    HELPERS.with_borrow(|all| all.iter().find(|h| h.folder == folder).map(|h| h.state(id))).unwrap_or_else(|| serde_json::json!({"numbers": [0]}))
}

/// Chromium finds our tabs by number, but leaves them out of every list, because they are
/// in no window it knows. This puts them back, and tells the extension what changed.
pub fn tabs_script(state: &serde_json::Value) -> String {
    format!("{}({state})", include_str!("../assets/tabs.js").trim_end().trim_end_matches(';'))
}

/// Call with everything extensions may notice about the tabs of this folder. `target` is what
/// DevTools calls the one on screen.
pub fn tabs_changed(folder: usize, target: &str, all: String, groups: Vec<Group>) {
    HELPERS.with_borrow_mut(|helpers| {
        let Some(helper) = helpers.iter_mut().find(|h| h.folder == folder) else { return };
        if helper.tabs != all {
            (helper.tabs, helper.target, helper.groups) = (all, target.into(), groups);
            helper.ask_numbers();
        }
    });
}

// ---- What extensions run ----

// Numbers of the answers we wait for.
const CONTEXT: i32 = 1;
const NUMBERS: i32 = 2;

/// A worker or a page of an extension. `session` is empty until DevTools is connected to it.
struct Part {
    target: String,
    /// The extension it belongs to.
    id: String,
    session: String,
}

/// The extension a page or worker with this address belongs to.
fn owner(url: &str) -> Option<&str> {
    url.strip_prefix("chrome-extension://")?.split('/').next()
}

impl Helper {
    fn tell(&self, session: Option<&str>, id: i32, method: &str, params: serde_json::Value) {
        if let Some(browser) = &self.browser {
            tell(browser, session, id, method, params);
        }
    }

    fn ask_numbers(&self) {
        if let Some(bridge) = self.parts.iter().find(|p| !p.session.is_empty() && p.id == BRIDGE) {
            let params = serde_json::json!({"expression": tab_numbers(&self.target), "awaitPromise": true, "returnByValue": true});
            self.tell(Some(&bridge.session), NUMBERS, "Runtime.evaluate", params);
        }
    }

    fn tell_numbers(&self, part: &Part) {
        if !part.session.is_empty() && part.id != BRIDGE {
            self.tell(Some(&part.session), 0, "Runtime.evaluate", serde_json::json!({"expression": tabs_script(&self.state(&part.id))}));
        }
    }

    /// The numbers, the one on screen first, and the groups with the numbers of their tabs.
    /// As in Chrome, extension `id` sees only which tabs are together, unless it may read groups.
    fn state(&self, id: &str) -> serde_json::Value {
        let number = |target: &String| self.targets.iter().find(|(_, t)| t == target).map(|(n, _)| *n);
        let reads = self.readers.iter().any(|r| r == id);
        let groups: Vec<_> = self.groups.iter().map(|g| if reads { serde_json::json!({"id": g.id, "title": g.title, "color": g.color, "collapsed": g.collapsed}) } else { serde_json::json!({"id": g.id}) }).collect();
        let member: Vec<_> = self.groups.iter().flat_map(|g| g.targets.iter().filter_map(number).map(|n| serde_json::json!([n, g.id]))).collect();
        serde_json::json!({"numbers": self.numbers, "groups": groups, "member": member})
    }

    // ponytail: a worker never sleeps while DevTools is connected to it, which costs some memory.
    // It has to be like this, or it would wake up without its tabs.
    fn heard(&mut self, message: &serde_json::Value) -> Option<Ask> {
        let params = &message["params"];
        let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
        match message["method"].as_str() {
            Some("Target.targetCreated" | "Target.targetInfoChanged") => {
                let info = &params["targetInfo"];
                let (target, url) = (text(&info["targetId"]), text(&info["url"]));
                let id = owner(&url).unwrap_or_default().to_string();
                // A page that went somewhere else is not the extension any more.
                for gone in self.parts.extract_if(.., |p| p.target == target && p.id != id).collect::<Vec<_>>() {
                    self.tell(None, 0, "Target.detachFromTarget", serde_json::json!({"sessionId": gone.session}));
                }
                // It lists the parts of every Space.
                let ours = !self.context.is_empty() && info["browserContextId"] == self.context.as_str() && matches!(info["type"].as_str(), Some("service_worker" | "page"));
                let real = !id.is_empty() && id != BUILT_IN && (id != BRIDGE || info["type"] == "service_worker");
                if ours && real && !self.parts.iter().any(|p| p.target == target) {
                    self.tell(None, 0, "Target.attachToTarget", serde_json::json!({"targetId": target, "flatten": true}));
                    self.parts.push(Part { target, id, session: String::new() });
                }
            }
            Some("Target.attachedToTarget") => {
                let at = self.parts.iter().position(|p| params["targetInfo"]["targetId"] == p.target.as_str())?;
                self.parts[at].session = text(&params["sessionId"]);
                self.tell(Some(&self.parts[at].session), 0, "Runtime.enable", serde_json::json!({}));
                self.tell(Some(&self.parts[at].session), 0, "Runtime.addBinding", serde_json::json!({"name": "ternAsk"}));
                // A page may still be blank, and can be loaded again.
                if params["targetInfo"]["type"] == "page" {
                    self.tell(Some(&self.parts[at].session), 0, "Page.enable", serde_json::json!({}));
                    self.tell(Some(&self.parts[at].session), 0, "Page.addScriptToEvaluateOnNewDocument", serde_json::json!({"source": tabs_script(&self.state(&self.parts[at].id))}));
                }
                self.tell_numbers(&self.parts[at]);
                if self.parts[at].id == BRIDGE {
                    self.ask_numbers();
                }
            }
            // Before this a worker has nothing to put the tabs in.
            Some("Inspector.workerScriptLoaded") => self.parts.iter().filter(|p| message["sessionId"] == p.session.as_str()).for_each(|p| if p.id == BRIDGE { self.ask_numbers() } else { self.tell_numbers(p) }),
            Some("Runtime.bindingCalled") if params["name"] == "ternAsk" => {
                let part = self.parts.iter().find(|p| message["sessionId"] == p.session.as_str())?;
                // Who asks comes from Chromium, the rest from the extension.
                let id = part.id.clone();
                let wish: serde_json::Value = serde_json::from_str(params["payload"].as_str()?).ok()?;
                let question = wish["question"].as_bool().map(Want::Question);
                // Extensions name tabs by number, and Tern by target.
                let targets = |numbers: &serde_json::Value| -> Vec<String> {
                    numbers.as_array().into_iter().flatten().filter_map(|n| self.targets.iter().find(|(m, _)| n.as_i64() == Some(*m))).map(|(_, t)| t.clone()).collect()
                };
                let group = |n: &serde_json::Value| n.as_u64().map(|n| n as u32);
                let what = match (wish["capture"].as_str(), wish["panel"].as_str()) {
                    (Some(format), _) => Want::Capture(if format == "png" { "png" } else { "jpeg" }.into(), wish["quality"].as_i64().unwrap_or(92).clamp(0, 100)),
                    (_, Some(url)) if owner(url) == Some(&id) => Want::Panel(url.into()),
                    _ if wish["group"].is_object() => Want::Group(targets(&wish["group"]["tabIds"]), group(&wish["group"]["groupId"])),
                    _ if wish["ungroup"].is_array() => Want::Ungroup(targets(&wish["ungroup"])),
                    _ if wish["update"].is_number() => Want::Update(group(&wish["update"])?, wish["change"].clone()),
                    _ => question?,
                };
                return Some(Ask { id, session: part.session.clone(), call: wish["call"].as_i64()?, what });
            }
            Some("Target.detachedFromTarget") => self.parts.retain(|p| params["sessionId"] != p.session.as_str()),
            Some("Target.targetDestroyed") => self.parts.retain(|p| params["targetId"] != p.target.as_str()),
            Some(_) => {}
            None => match message["id"].as_i64().unwrap_or(0) as i32 % 10 {
                CONTEXT => {
                    self.context = text(&message["result"]["targetInfo"]["browserContextId"]);
                    self.tell(None, 0, "Target.setDiscoverTargets", serde_json::json!({"discover": true}));
                }
                NUMBERS if self.parts.iter().any(|p| p.id == BRIDGE && message["sessionId"] == p.session.as_str()) => {
                    let value = &message["result"]["result"]["value"];
                    let pairs = value[1].as_array()?.iter().filter_map(|p| Some((p[0].as_i64()?, p[1].as_str()?.to_string())));
                    self.targets = pairs.collect();
                    let shown = value[0].as_i64().unwrap_or(0);
                    self.numbers = std::iter::once(shown).chain(self.targets.iter().map(|(n, _)| *n).filter(|&n| n != shown)).collect();
                    self.parts.iter().for_each(|p| self.tell_numbers(p));
                }
                _ => {}
            },
        }
        None
    }
}

/// Takes what DevTools sent to the hidden window of this folder.
pub fn heard(folder: usize, message: &serde_json::Value) -> Option<Ask> {
    HELPERS.with_borrow_mut(|all| all.iter_mut().find(|h| h.folder == folder)?.heard(message))
}

pub fn answer(folder: usize, session: &str, call: i64, answer: Result<&str, &str>) {
    let script = format!("ternAnswer({call}, {}, {})", serde_json::json!(answer.err()), serde_json::json!(answer.ok()));
    HELPERS.with_borrow(|all| {
        if let Some(helper) = all.iter().find(|h| h.folder == folder) {
            helper.tell(Some(session), 0, "Runtime.evaluate", serde_json::json!({"expression": script}));
        }
    });
}

wrap_dev_tools_message_observer! {
    struct Listener {
        folder: usize,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_message(&self, _browser: Option<&mut Browser>, message: Option<&[u8]>) -> c_int {
            let message: serde_json::Value = message.and_then(|m| serde_json::from_slice(m).ok()).unwrap_or_default();
            // It also tells everything the extension prints.
            let wanted = message["method"].as_str().is_none_or(|m| m.starts_with("Target.") || m == "Runtime.bindingCalled" || m == "Inspector.workerScriptLoaded");
            if wanted {
                send(Event::Helper(self.folder, message));
            }
            1
        }
    }
}

/// In Chrome a press lets an extension with `activeTab` into the page on screen. Chromium has no
/// way to do that for our tabs, so this asks for the one site, with Chromium's own question. It
/// asks once per site, and only works if the extension lists sites among its optional permissions.
// ponytail: an extension without those still cannot change the page.
fn site_script(site: &str) -> String {
    let want = serde_json::json!({"origins": [format!("{site}/*")]});
    format!(
        "for (let i = 0; i < 40 && !globalThis.ternTabs; i++) await new Promise(next => setTimeout(next, 50));
    if (globalThis.ternTabs && !await chrome.permissions.contains({want}).catch(() => true)) {{
        const {{optional_host_permissions: hosts = [], optional_permissions: more = []}} = chrome.runtime.getManifest();
        if ([...hosts, ...more].some(p => p == '<all_urls>' || p.includes('://'))) await chrome.permissions.request({want}).catch(() => false);
    }}"
    )
}

/// Answers with the popup behind the button for tab `number`. If the button opens the side
/// panel, that comes after "panel:". Empty if the extension wants to hear about it itself.
/// `site` is the one to ask for first.
pub fn button_script(number: i64, site: Option<&str>) -> String {
    let ask = site.map(site_script).unwrap_or_default();
    format!(
        "(async (tabId = {number} || undefined) => {{
    {ask}
    const popup = await chrome.action?.getPopup({{tabId}});
    if (popup || !(await chrome.sidePanel?.getPanelBehavior())?.openPanelOnActionClick) return popup || '';
    const {{path}} = await chrome.sidePanel.getOptions({{tabId}});
    return path ? 'panel:' + new URL(path, location.origin).href : '';
}})()"
    )
}

/// What a popup prints to its console when its size changes. Only `DisplayEvents` sees it.
pub const SIZE: &str = "tern:size ";

/// A popup is as big as its content. Chromium measures that only for windows of its own.
/// It also says it has no popups, and some use that to find out if they are one.
pub fn popup_script() -> String {
    format!(
        r#"if (globalThis.chrome?.extension?.getViews) {{
    const views = chrome.extension.getViews;
    chrome.extension.getViews = want => want?.type == 'popup' ? [window] : views(want);
}}
addEventListener('DOMContentLoaded', () => {{
    const style = document.createElement('style');
    style.textContent = ':where(html) {{ width: max-content; max-width: 800px; }}';
    document.head.prepend(style);
    const tell = () => {{
        let all = [document.documentElement, document.body].map(e => e.getBoundingClientRect());
        if (document.compatMode == 'BackCompat') {{
            // Without a doctype the body is always as high as the window.
            const [inside, body] = [document.createRange(), getComputedStyle(document.body)];
            inside.selectNodeContents(document.body);
            const bottom = inside.getBoundingClientRect().bottom + parseFloat(body.paddingBottom) + parseFloat(body.marginBottom);
            all = all.map(e => ({{right: e.right, bottom}}));
        }}
        const most = key => Math.ceil(Math.max(...all.map(e => e[key])));
        console.log('{SIZE}' + most('right') + ' ' + most('bottom'));
    }};
    const watch = new ResizeObserver(tell);
    watch.observe(document.documentElement);
    watch.observe(document.body);
    new MutationObserver(tell).observe(document.body, {{childList: true, subtree: true, characterData: true, attributes: true}});
}})"#
    )
}

const LIST: &str = "tern:extensions";
const ANSWERED: &str = "tern:answered";
const NOT_LOADED: &str = "tern:not-loaded ";

/// Prints the list to the console, where `HelperDisplay` picks it up.
fn list_script() -> String {
    format!(
        "(() => {{
    const send = async () => {{
        const all = await chrome.developerPrivate.getExtensionsInfo({{includeDisabled: true, includeTerminated: true}});
        const may = new Map((await chrome.management.getAll()).map(e => [e.id, [...e.permissions, ...e.hostPermissions]]));
        console.log('{LIST}' + JSON.stringify(all.filter(e => e.id != '{BRIDGE}' && e.type == 'EXTENSION').map(e => ({{
            id: e.id, name: e.name, detail: e.description, on: e.state == 'ENABLED', from: e.location, icon: e.iconUrl, may: may.get(e.id) || [],
            keys: e.commands.filter(c => c.isActive && c.keybinding).map(c => [c.name, c.keybinding]),
        }}))));
    }};
    chrome.developerPrivate.onItemStateChanged.addListener(send);
    send();
}})()"
    )
}

fn read_list(json: &str) -> Vec<Extension> {
    let all: Vec<serde_json::Value> = serde_json::from_str(json).unwrap_or_default();
    all.iter()
        .filter_map(|e| {
            let part = |key: &str| e[key].as_str().unwrap_or_default().to_string();
            let icon = part("icon").split_once("base64,").and_then(|(_, data)| {
                let data = base64_decode(Some(&data.into()))?;
                let mut bytes = vec![0; data.size()];
                data.data(Some(&mut bytes), 0);
                crate::browser::read_icon(&bytes)
            });
            // Ids go into scripts and addresses, so only take what is one.
            let id = part("id");
            let real = id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b));
            let permissions = e["may"].as_array().into_iter().flatten().filter_map(|p| Some(p.as_str()?.to_string())).collect();
            let shortcuts = e["keys"].as_array().into_iter().flatten().filter_map(|k| Some((k[0].as_str()?.to_string(), crate::engine::input::named(k[1].as_str()?)?))).collect();
            real.then(|| Extension { id, name: part("name"), detail: part("detail"), on: e["on"] == true, from: match e["from"].as_str() {
                Some("UNPACKED") => From::Folder,
                Some("THIRD_PARTY") => From::Shared,
                _ => From::Store,
            }, icon, permissions, shortcuts })
        })
        .collect()
}

wrap_browser_view_delegate! {
    struct HelperView {}

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle { RuntimeStyle::CHROME }
    }
}

wrap_window_delegate! {
    struct HelperWindow {
        view: BrowserView,
    }

    impl ViewDelegate {}

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            if let Some(window) = window {
                window.add_child_view(Some(&mut View::from(&self.view)));
            }
        }

        fn initial_show_state(&self, _window: Option<&mut Window>) -> ShowState { ShowState::HIDDEN }
        fn window_runtime_style(&self) -> RuntimeStyle { RuntimeStyle::CHROME }
    }
}

wrap_client! {
    struct HelperClient {
        folder: usize,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(HelperLife::new(self.folder)) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(HelperLoad::new(self.folder)) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(HelperDisplay::new(self.folder)) }
        fn dialog_handler(&self) -> Option<DialogHandler> { Some(HelperDialogs::new()) }
    }
}

wrap_dialog_handler! {
    struct HelperDialogs;

    impl DialogHandler {
        // Chromium would hang its own from the hidden window.
        #[cfg(target_os = "macos")]
        fn on_file_dialog(&self, _browser: Option<&mut Browser>, _mode: FileDialogMode, _title: Option<&CefString>, _path: Option<&CefString>, _filters: Option<&mut CefStringList>, _extensions: Option<&mut CefStringList>, _descriptions: Option<&mut CefStringList>, callback: Option<&mut FileDialogCallback>) -> c_int {
            let Some(callback) = callback else { return 0 };
            match crate::mac::choose_folder() {
                Some(path) => {
                    let mut paths = CefStringList::new();
                    paths.append(&path);
                    callback.cont(Some(&mut paths));
                }
                None => callback.cancel(),
            }
            1
        }
    }
}

wrap_life_span_handler! {
    struct HelperLife {
        folder: usize,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            send(Event::HelperOpened);
            if let Some(browser) = browser {
                HELPERS.with_borrow_mut(|all| all.iter_mut().filter(|h| h.folder == self.folder).for_each(|h| h.browser = Some(browser.clone())));
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            send(Event::Closed(0, browser.map_or(0, |b| b.identifier())));
        }
    }
}

wrap_load_handler! {
    struct HelperLoad {
        folder: usize,
    }

    impl LoadHandler {
        fn on_load_end(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: c_int) {
            if let Some(frame) = frame.filter(|f| f.is_main() == 1) {
                frame.execute_java_script(Some(&list_script().as_str().into()), None, 0);
                let Some((browser, host)) = browser.and_then(|b| Some((b.clone(), b.host()?))) else { return };
                let listener = host.add_dev_tools_message_observer(Some(&mut Listener::new(self.folder)));
                HELPERS.with_borrow_mut(|all| all.iter_mut().filter(|h| h.folder == self.folder).for_each(|h| h.listener = listener.clone()));
                tell(&browser, None, CONTEXT, "Target.getTargetInfo", serde_json::json!({}));
            }
        }
    }
}

wrap_display_handler! {
    struct HelperDisplay {
        folder: usize,
    }

    impl DisplayHandler {
        fn on_console_message(&self, _browser: Option<&mut Browser>, _level: LogSeverity, message: Option<&CefString>, _source: Option<&CefString>, _line: c_int) -> c_int {
            let message = message.map(|m| m.to_string()).unwrap_or_default();
            if let Some(gone) = message.strip_prefix(ANSWERED) {
                question(self.folder, None);
                if !gone.is_empty() {
                    send(Event::ExtensionRemoved(gone.into()));
                }
                return 1;
            }
            if let Some(why) = message.strip_prefix(NOT_LOADED) {
                send(Event::NotLoaded(why.into()));
                return 1;
            }
            let Some(list) = message.strip_prefix(LIST) else { return 0 };
            let list = read_list(list);
            let readers: Vec<String> = list.iter().filter(|e| e.may("tabGroups")).map(|e| e.id.clone()).collect();
            HELPERS.with_borrow_mut(|all| {
                for helper in all.iter_mut().filter(|h| h.folder == self.folder && h.readers != readers) {
                    helper.readers = readers.clone();
                    helper.parts.iter().for_each(|p| helper.tell_numbers(p));
                }
            });
            send(Event::Extensions(self.folder, list));
            1
        }
    }
}

// ---- Tabs that extensions open ----

// Chromium opens these in a window of its own, and the address goes to Tern. The first window of
// a Space stays, out of sight. Chromium puts later tabs in it, and after an install it points at
// a button in it. It crashes if the window is gone by then.
thread_local!(static PARKED: RefCell<Vec<(usize, Browser)>> = const { RefCell::new(Vec::new()) });

// A question of Chromium is open.
thread_local!(static ASKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Chromium brings its window to the front for every new tab, so this runs all the time.
pub fn hide_parked() {
    if ASKING.get() {
        return;
    }
    #[cfg(target_os = "macos")]
    PARKED.with_borrow(|all| all.iter().filter_map(|(_, b)| b.host()).for_each(|host| crate::mac::order_out(host.window_handle())));
}

wrap_client! {
    pub struct Strays;

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(StrayLife::new()) }
        fn request_handler(&self) -> Option<RequestHandler> { Some(StrayRequests::new()) }
    }
}

wrap_life_span_handler! {
    struct StrayLife;

    impl LifeSpanHandler {
        fn on_after_created(&self, _browser: Option<&mut Browser>) {
            send(Event::HelperOpened);
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let id = browser.map_or(0, |b| b.identifier());
            PARKED.with_borrow_mut(|all| all.retain(|(_, parked)| parked.identifier() != id));
            send(Event::Closed(0, id));
        }
    }
}

wrap_request_handler! {
    struct StrayRequests;

    impl RequestHandler {
        fn on_before_browse(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, _user_gesture: c_int, _is_redirect: c_int) -> c_int {
            let Some(browser) = browser else { return 1 };
            let Some(host) = browser.host() else { return 1 };
            // It is about to appear.
            #[cfg(target_os = "macos")]
            crate::mac::make_invisible(host.window_handle());
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            let path = host.request_context().map(|c| CefString::from(&c.cache_path()).to_string()).unwrap_or_default();
            if let Some(folder) = path.rsplit_once("space-").and_then(|(_, n)| n.parse().ok()) {
                send(Event::ExtensionTab(folder, url));
                let id = browser.identifier();
                let keep = PARKED.with_borrow_mut(|all| {
                    if !all.iter().any(|(f, _)| *f == folder) {
                        all.push((folder, browser.clone()));
                    }
                    all.iter().any(|(_, parked)| parked.identifier() == id)
                });
                if keep {
                    return 1;
                }
            }
            host.close_browser(1);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_is_exact() {
        assert_eq!(owner("chrome-extension://abc/x.html?chrome-extension://def/"), Some("abc"));
        assert_eq!(owner("https://a.com/chrome-extension://abc/"), None);
    }

    #[test]
    fn list_takes_only_real_ids() {
        let list = read_list(r#"[{"id":"abcdefghijklmnopabcdefghijklmnop","name":"A","on":true},{"id":"x');alert(1)","name":"B"}]"#);
        assert_eq!(list.iter().map(|e| (e.name.as_str(), e.on)).collect::<Vec<_>>(), [("A", true)]);
        assert!(include_str!("../assets/bridge/manifest.json").contains(r#""key":"#));
    }
}
