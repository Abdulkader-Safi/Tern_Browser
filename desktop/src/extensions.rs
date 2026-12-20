//! Chrome extensions. Chromium runs them. This gives them a list, a button and a place for their tabs.
//!
//! Chromium's controls are on its own `chrome://extensions` page, which it only opens in a
//! window of its own. So every Space with extensions has such a window, and it is never shown.

use crate::engine::{Event, Pixels, send, tell};
use cef::*;
use std::{cell::RefCell, os::raw::c_int, path::Path};

/// Our own extension in `assets/bridge`. The number comes from the key in its manifest.
pub const BRIDGE: &str = "ohpmpmepmgjmommeinepdhknihkjefie";

#[derive(Clone)]
pub struct Extension {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub on: bool,
    pub icon: Option<Pixels>,
}

struct Helper {
    folder: usize,
    browser: Option<Browser>,
    window: Option<Window>,
}

thread_local!(static HELPERS: RefCell<Vec<Helper>> = const { RefCell::new(Vec::new()) });

/// Puts the bridge where Chromium can load it. Returns its folder.
pub fn write_bridge(profile: &Path) -> std::io::Result<std::path::PathBuf> {
    let folder = profile.join("bridge");
    std::fs::create_dir_all(&folder)?;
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
    HELPERS.with_borrow_mut(|all| all.push(Helper { folder, browser: None, window: None }));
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

/// Chromium asks before it removes one. Its question belongs to the hidden window, so that comes
/// up until there is an answer: see-through, and in the place of ours.
// ponytail: only see-through on macOS. The other systems need their own way before Tern ships there.
pub fn remove(folder: usize, id: &str, over: sys::cef_window_handle_t) {
    let found = HELPERS.with_borrow(|all| all.iter().find(|h| h.folder == folder).and_then(|h| Some((h.browser.clone()?, h.window.clone()?))));
    let Some((browser, window)) = found else { return };
    #[cfg(target_os = "macos")]
    if let Some(host) = browser.host() {
        crate::mac::make_invisible(host.window_handle());
        crate::mac::cover(host.window_handle(), over.cast());
    }
    window.show();
    let script = format!("chrome.management.uninstall({id:?}).catch(() => 0).then(() => console.log('{ANSWERED}'))");
    // Chromium wants this to come from a click, and it did.
    tell(&browser, None, 0, "Runtime.evaluate", serde_json::json!({"expression": script, "userGesture": true}));
}

/// Finds the numbers extensions know our tabs by. Runs in the bridge. The first one is the
/// tab on screen, or 0. `target` is what DevTools calls that tab.
pub fn tab_numbers(target: &str) -> String {
    format!(
        "chrome.debugger.getTargets().then(all => [(all.find(t => t.id == {target:?}) || {{}}).tabId || 0,          ...all.filter(t => t.tabId && t.id != {target:?} && /^https?:/.test(t.url)).map(t => t.tabId)])"
    )
}

/// Chromium finds our tabs by number, but leaves them out of every list, because they are
/// in no window it knows. This puts them back.
// ponytail: a list from the moment of the click, and only for what that click starts. Background
// work that asks for tabs on its own still gets none. Keep a session on every worker if that matters.
pub fn tabs_script(numbers: &[i64]) -> String {
    let active = numbers.first().copied().unwrap_or(0);
    let ids = serde_json::json!(numbers.iter().filter(|n| **n != 0).collect::<Vec<_>>());
    format!(
        r#"(() => {{
    const tabs = globalThis.chrome?.tabs;
    if (!tabs) return;
    const fits = (url, pattern) => {{
        let at = 0;
        return pattern == '<all_urls>' || pattern.split('*').every((part, i, all) => {{
            const found = url.indexOf(part, at);
            if (found < 0 || i == 0 && found > 0) return false;
            at = found + part.length;
            return i < all.length - 1 || url.endsWith(part);
        }});
    }};
    const find = async (want = {{}}) => (await Promise.all({ids}.map(id => tabs.get(id).catch(() => null))))
        .filter(Boolean)
        .map((tab, index) => ({{...tab, index, active: tab.id == {active}, highlighted: tab.id == {active}, selected: tab.id == {active}}}))
        .filter(tab => ['active', 'highlighted', 'status', 'audible', 'pinned'].every(k => want[k] === undefined || want[k] === tab[k]))
        .filter(tab => !want.url || [want.url].flat().some(p => fits(tab.url || '', p)));
    tabs.query = (want, done) => {{
        const found = find(want);
        if (done) found.then(done); else return found;
    }};
}})()"#
    )
}

/// What a popup prints to its console when its size changes. Only `DisplayEvents` sees it.
pub const SIZE: &str = "tern:size ";

/// A popup is as big as its content. Chromium measures that only for windows of its own.
pub fn size_script() -> String {
    format!(
        r#"addEventListener('DOMContentLoaded', () => {{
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

/// Prints the list to the console, where `HelperDisplay` picks it up.
fn list_script() -> String {
    format!(
        "(() => {{
    const send = async () => {{
        const all = await chrome.developerPrivate.getExtensionsInfo({{includeDisabled: true, includeTerminated: true}});
        console.log('{LIST}' + JSON.stringify(all.filter(e => e.id != '{BRIDGE}' && e.type == 'EXTENSION').map(e => ({{
            id: e.id, name: e.name, detail: e.description, on: e.state == 'ENABLED', icon: e.iconUrl,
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
            real.then(|| Extension { id, name: part("name"), detail: part("detail"), on: e["on"] == true, icon })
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
        fn load_handler(&self) -> Option<LoadHandler> { Some(HelperLoad::new()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(HelperDisplay::new(self.folder)) }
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
    struct HelperLoad;

    impl LoadHandler {
        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: c_int) {
            if let Some(frame) = frame.filter(|f| f.is_main() == 1) {
                frame.execute_java_script(Some(&list_script().as_str().into()), None, 0);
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
            if message == ANSWERED {
                let window = HELPERS.with_borrow(|all| all.iter().find(|h| h.folder == self.folder).and_then(|h| h.window.clone()));
                window.inspect(|w| w.hide());
                return 1;
            }
            let Some(list) = message.strip_prefix(LIST) else { return 0 };
            send(Event::Extensions(self.folder, read_list(list)));
            1
        }
    }
}

// ---- Tabs that extensions open ----

// Chromium opens these in a window of its own, and the address goes to Tern. The first window of
// a Space stays, out of sight. Chromium puts later tabs in it, and after an install it points at
// a button in it. It crashes if the window is gone by then.
thread_local!(static PARKED: RefCell<Vec<(usize, Browser)>> = const { RefCell::new(Vec::new()) });

/// Chromium brings its window to the front for every new tab, so this runs all the time.
pub fn hide_parked() {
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
    fn list_takes_only_real_ids() {
        let list = read_list(r#"[{"id":"abcdefghijklmnopabcdefghijklmnop","name":"A","on":true},{"id":"x');alert(1)","name":"B"}]"#);
        assert_eq!(list.iter().map(|e| (e.name.as_str(), e.on)).collect::<Vec<_>>(), [("A", true)]);
        assert!(include_str!("../assets/bridge/manifest.json").contains(r#""key":"#));
    }
}
