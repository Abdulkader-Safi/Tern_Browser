//! Shield: decides which requests to block, and cleans addresses.
//!
//! Rules come from EasyList, EasyPrivacy and EasyList Cookie. They are downloaded
//! to the profile on first run and refreshed every four days.

use adblock::{Engine, request::Request};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
    sync::RwLock,
    time::{Duration, SystemTime},
};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tracker,
    Ad,
    Fingerprint,
    Banner,
}

/// What the person chose in settings. Read from Chromium's network thread.
#[derive(Default)]
pub struct Config {
    pub off: bool,
    pub strict: bool,
    pub trackers: bool,
    pub ads: bool,
    pub fingerprint: bool,
    pub banners: bool,
    pub strip_tracking: bool,
    pub https_only: bool,
    pub gpc: bool,
    pub paused_hosts: HashSet<String>,
    /// Sites where the person let trackers, or ads, through.
    pub trackers_allowed: HashSet<String>,
    pub ads_allowed: HashSet<String>,
    /// Sites opened without encryption on purpose. Forgotten when Tern quits.
    pub insecure_hosts: HashSet<String>,
}

struct Lists {
    trackers: Engine,
    ads: Engine,
    banners: Engine,
    /// Classes and ids that the two lists before hide on every site.
    everywhere: [Vec<String>; 2],
}

pub static CONFIG: RwLock<Option<Config>> = RwLock::new(None);
static LISTS: RwLock<Option<Lists>> = RwLock::new(None);

const SOURCES: [(&str, &str); 3] = [
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt"),
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    ("cookies.txt", "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt"),
];
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);

/// Used until the full lists have arrived, and when there is no connection.
const STARTER_TRACKERS: &str = "||google-analytics.com^$third-party\n||googletagmanager.com^$third-party\n||connect.facebook.net^$third-party\n||hotjar.com^$third-party\n||segment.io^$third-party\n||mixpanel.com^$third-party\n||scorecardresearch.com^$third-party\n";
const STARTER_ADS: &str = "||doubleclick.net^$third-party\n||googlesyndication.com^$third-party\n||adnxs.com^$third-party\n||amazon-adsystem.com^$third-party\n||taboola.com^$third-party\n||outbrain.com^$third-party\n||criteo.com^$third-party\n";
const STARTER_BANNERS: &str = "||cookielaw.org^$third-party\n||cookiebot.com^$third-party\n||onetrust.com^$third-party\n";

// ponytail: a short list of known fingerprinting services. Add canvas and audio
// protection in the renderer process if blocking by host is not enough.
const FINGERPRINTERS: [&str; 8] = ["fpjs.io", "fpjscdn.net", "fingerprint.com", "fptls.com", "threatmetrix.com", "online-metrix.net", "iovation.com", "perimeterx.net"];

const TRACKING_PARAMS: [&str; 18] = [
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "twclid", "ttclid", "yclid", "igshid", "igsh", "mc_cid", "mc_eid", "_hsenc", "_hsmi", "mkt_tok", "vero_id", "oly_enc_id",
];

pub fn load(profile: &Path) {
    install([STARTER_TRACKERS.into(), STARTER_ADS.into(), STARTER_BANNERS.into()]);
    let dir = profile.join("lists");
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(&dir);
        let cached = |dir: &Path| SOURCES.map(|(name, _)| std::fs::read_to_string(dir.join(name)).ok());
        let install_cached = |dir: &Path| {
            if let [Some(a), Some(b), Some(c)] = cached(dir) {
                install([a, b, c]);
            }
        };
        install_cached(&dir);
        let stale: Vec<_> = SOURCES.iter().filter(|(name, _)| is_stale(&dir.join(name))).collect();
        if !stale.is_empty() {
            stale.iter().for_each(|(name, url)| download(url, dir.join(name)));
            install_cached(&dir);
        }
    });
}

fn is_stale(path: &Path) -> bool {
    let modified = std::fs::metadata(path).and_then(|m| m.modified());
    modified.map_or(true, |t| SystemTime::now().duration_since(t).unwrap_or_default() > MAX_AGE)
}

// ponytail: curl ships with macOS, Windows 10 and most Linux systems, so no HTTP client here.
pub fn download(url: &str, to: PathBuf) {
    let part = to.with_extension("part");
    let done = Command::new("curl").args(["-fsSL", "--proto", "=https", "--max-time", "60", "-o"]).arg(&part).arg(url).status();
    if done.is_ok_and(|s| s.success()) {
        let _ = std::fs::rename(part, to);
    } else {
        eprintln!("could not download {url}");
    }
}

/// `url_cosmetic_resources` leaves these out, because it expects to be told the page's classes.
fn hidden_everywhere(list: &str) -> Vec<String> {
    let rules = list.lines().filter_map(|l| l.strip_prefix("##"));
    rules.filter(|r| r.starts_with(['.', '#'])).map(String::from).collect()
}

fn install([trackers, ads, banners]: [String; 3]) {
    let lists = Lists {
        everywhere: [hidden_everywhere(&ads), hidden_everywhere(&banners)],
        trackers: Engine::new_with_list_text(trackers),
        ads: Engine::new_with_list_text(ads),
        banners: Engine::new_with_list_text(banners),
    };
    *LISTS.write().unwrap() = Some(lists);
}

pub fn host_of(url: &str) -> String {
    Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.strip_prefix("www.").unwrap_or(h).to_string())).unwrap_or_default()
}

/// Pages may only open web addresses. `file:`, `chrome:` and the rest are for the person to type.
pub fn is_web(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

fn under(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
}

/// Returns why a request on `page` should be blocked, or `None` to let it through.
pub fn check(page: &str, url: &str, resource: &str, method: &str) -> Option<Kind> {
    let config = CONFIG.read().unwrap();
    let config = config.as_ref()?;
    let host = host_of(page);
    if config.off || config.paused_hosts.contains(&host) {
        return None;
    }
    let (trackers, ads) = (config.trackers && !config.trackers_allowed.contains(&host), config.ads && !config.ads_allowed.contains(&host));
    if config.fingerprint && FINGERPRINTERS.iter().any(|d| under(&host_of(url), d)) {
        return Some(Kind::Fingerprint);
    }
    let request = Request::new(url, page, resource, method).ok()?;
    let lists = LISTS.read().unwrap();
    let lists = lists.as_ref()?;
    let hit = |engine: &Engine| engine.check_network_request(&request).should_block();
    if trackers && hit(&lists.trackers) {
        return Some(Kind::Tracker);
    }
    if ads && hit(&lists.ads) {
        return Some(Kind::Ad);
    }
    if config.banners && hit(&lists.banners) {
        return Some(Kind::Banner);
    }
    (config.strict && resource == "script" && request.is_third_party).then_some(Kind::Tracker)
}

/// A script that hides ads and cookie banners that are part of the page itself.
pub fn hiding_script(page: &str) -> Option<String> {
    let config = CONFIG.read().unwrap();
    let config = config.as_ref()?;
    if config.off || config.paused_hosts.contains(&host_of(page)) {
        return None;
    }
    let lists = LISTS.read().unwrap();
    let lists = lists.as_ref()?;
    let [ads, banners] = &lists.everywhere;
    let mut hide: Vec<String> = Vec::new();
    let ads_here = config.ads && !config.ads_allowed.contains(&host_of(page));
    for (on, engine, everywhere) in [(ads_here, &lists.ads, ads), (config.banners, &lists.banners, banners)] {
        if on {
            let here = engine.url_cosmetic_resources(page);
            if !here.generichide {
                // ponytail: all 28,000 go to every page, about half a megabyte. Ask the page for
                // its classes and use `hidden_class_id_selectors` if that ever shows.
                hide.extend(everywhere.iter().filter(|rule| !here.exceptions.contains(*rule)).cloned());
            }
            hide.extend(here.hide_selectors);
        }
    }
    if hide.is_empty() {
        return None;
    }
    let hide = serde_json::to_string(&hide.join("\n")).ok()?;
    // One rule each, so a selector Chromium cannot parse does not void the rest.
    Some(format!("(()=>{{const s=new CSSStyleSheet();s.replaceSync({hide}.replaceAll('\\n','{{display:none!important}}\\n')+'{{display:none!important}}');document.adoptedStyleSheets.push(s)}})()"))
}

/// The address to load instead of `url`: encrypted, and without tracking codes.
pub fn clean(url: &str) -> Option<String> {
    let config = CONFIG.read().unwrap();
    let config = config.as_ref()?;
    let mut parsed = Url::parse(url).ok()?;
    let before = parsed.clone();
    if config.https_only && parsed.scheme() == "http" && parsed.port().is_none() && !is_local(&parsed) && !config.insecure_hosts.contains(&host_of(url)) {
        parsed.set_scheme("https").ok()?;
    }
    let tracked = |k: &str| k.starts_with("utm_") || TRACKING_PARAMS.contains(&k);
    if config.strip_tracking && parsed.query_pairs().any(|(k, _)| tracked(&k)) {
        // Work on the raw text so every other part of the query stays byte for byte the same.
        let kept: Vec<&str> = before.query().unwrap_or("").split('&').filter(|p| !tracked(p.split('=').next().unwrap_or(""))).collect();
        parsed.set_query((!kept.is_empty()).then(|| kept.join("&")).as_deref());
    }
    (parsed != before).then(|| parsed.to_string())
}

/// True if nobody on the network can read what is sent to `url`.
pub fn is_private(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.scheme() == "https" || is_local(&u))
}

pub fn is_local(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local") || !d.contains('.'),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        None => true,
    }
}

/// True for a page that would load unencrypted and cannot be upgraded. The person has to agree first.
pub fn needs_warning(url: &str, method: &str) -> bool {
    let config = CONFIG.read().unwrap();
    let (Some(config), Ok(parsed)) = (config.as_ref(), Url::parse(url)) else { return false };
    let upgradable = parsed.port().is_none() && method == "GET";
    config.https_only && parsed.scheme() == "http" && !upgradable && !is_local(&parsed) && !config.insecure_hosts.contains(&host_of(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_count_as_web() {
        assert!(is_web("https://a.com/") && is_web("HTTP://a.com"));
        for url in ["file:///etc/passwd", "chrome://settings", "view-source:https://a.com", "javascript:1", "data:text/html,x", "tern://settings", "about:blank", ""] {
            assert!(!is_web(url), "{url}");
        }
    }

    // One test, because the lists and settings are shared by the whole process.
    #[test]
    fn blocks_and_cleans() {
        install([STARTER_TRACKERS.into(), STARTER_ADS.into(), format!("{STARTER_BANNERS}example.com###cookie-wall\n##.cookie-notice\n##.modal\nexample.com#@#.modal\n@@||quiet.com^$generichide\n")]);
        let set = |change: fn(&mut Config)| {
            let mut config = Config { trackers: true, ads: true, fingerprint: true, banners: true, strip_tracking: true, https_only: true, ..Default::default() };
            change(&mut config);
            *CONFIG.write().unwrap() = Some(config);
        };
        let page = "https://example.com/";
        set(|_| {});
        for url in ["http://a.com:8080/", "http://8.8.8.8:81/"] {
            assert!(needs_warning(url, "GET"), "{url}");
        }
        assert!(needs_warning("http://a.com/", "POST"));
        for url in ["http://a.com/", "https://a.com:8080/", "http://localhost:3000/", "http://192.168.1.1:8080/", "http://[::1]:80/", "http://127.0.0.1:1/"] {
            assert!(!needs_warning(url, "GET"), "{url}");
        }
        assert_eq!(clean("http://8.8.8.8/").as_deref(), Some("https://8.8.8.8/"));
        assert_eq!(clean("http://192.168.1.1/"), None);
        set(|c| _ = c.insecure_hosts.insert("a.com".into()));
        assert!(!needs_warning("http://a.com:8080/", "GET"));
        set(|_| {});
        assert_eq!(check(page, "https://www.google-analytics.com/g/collect", "xhr", "GET"), Some(Kind::Tracker));
        assert_eq!(check(page, "https://securepubads.g.doubleclick.net/tag.js", "script", "GET"), Some(Kind::Ad));
        assert_eq!(check(page, "https://cdn.cookielaw.org/otSDKStub.js", "script", "GET"), Some(Kind::Banner));
        assert_eq!(check(page, "https://m.fpjs.io/x", "xhr", "GET"), Some(Kind::Fingerprint));
        assert_eq!(check(page, "https://notfpjs.io/x", "xhr", "GET"), None);
        assert_eq!(check(page, "https://cdn.other.net/app.js", "script", "GET"), None);
        let script = hiding_script(page).unwrap();
        assert!(script.contains("#cookie-wall") && script.contains(".cookie-notice") && !script.contains(".modal"));
        assert!(hiding_script("https://other.com/").unwrap().contains(".modal"));
        assert_eq!(hiding_script("https://quiet.com/"), None);

        assert_eq!(clean("http://example.com/a?utm_source=x&id=7&fbclid=1").as_deref(), Some("https://example.com/a?id=7"));
        assert_eq!(clean("https://example.com/?utm_source=x").as_deref(), Some("https://example.com/"));
        assert_eq!(clean("https://example.com/?q=a%20b+c"), None);
        assert_eq!(clean("http://localhost:3000/"), None);
        assert_eq!(clean("http://192.168.1.1/"), None);

        set(|c| _ = c.ads_allowed.insert("example.com".into()));
        assert_eq!(check(page, "https://securepubads.g.doubleclick.net/tag.js", "script", "GET"), None);
        assert_eq!(check(page, "https://www.google-analytics.com/g/collect", "xhr", "GET"), Some(Kind::Tracker));
        set(|c| _ = c.trackers_allowed.insert("example.com".into()));
        assert_eq!(check(page, "https://www.google-analytics.com/g/collect", "xhr", "GET"), None);
        assert_eq!(check(page, "https://securepubads.g.doubleclick.net/tag.js", "script", "GET"), Some(Kind::Ad));
        set(|c| c.strict = true);
        assert_eq!(check(page, "https://cdn.other.net/app.js", "script", "GET"), Some(Kind::Tracker));
        assert_eq!(check(page, "https://static.example.com/app.js", "script", "GET"), None);
        set(|c| _ = c.paused_hosts.insert("example.com".into()));
        assert_eq!(check(page, "https://www.google-analytics.com/g/collect", "xhr", "GET"), None);
        set(|c| c.off = true);
        assert_eq!(check(page, "https://www.google-analytics.com/g/collect", "xhr", "GET"), None);
    }
}
