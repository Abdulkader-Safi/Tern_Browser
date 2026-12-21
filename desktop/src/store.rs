//! Everything Tern remembers, in one JSON file inside the profile folder.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const HISTORY_LIMIT: usize = 5000;
const FIRST_SPACES: [(&str, u32); 3] = [("Personal", 0xff5a36), ("Work", 0x2563eb), ("Study", 0x12a150)];

/// Tabs that belong together, in one Space. Its tabs sit next to each other.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TabGroup {
    pub id: u32,
    pub name: String,
    /// One of Chrome's nine, in its order: grey, blue, red, yellow, green, pink, purple, cyan, orange.
    pub color: usize,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Page {
    pub url: String,
    pub title: String,
    /// The `TabGroup` of an open tab, 0 for none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub group: u32,
    /// Seconds since 1970.
    pub time: u64,
    /// How far down the page was read, from 0 to 1.
    #[serde(default)]
    pub progress: f32,
    /// Times opened. 0 in bookmarks, and in history from before this was counted.
    #[serde(default)]
    pub visits: u32,
}

impl Page {
    /// How much this page is used: every visit counts, and the total halves for each month away.
    pub fn rank(&self, now: u64) -> f64 {
        let months = now.saturating_sub(self.time) as f64 / (30.0 * 86400.0);
        self.visits.max(1) as f64 * 0.5f64.powf(months)
    }
}

/// Everything in history from one site.
pub struct SiteVisits<'a> {
    pub host: String,
    pub visits: u32,
    /// The page used most lately.
    pub top: &'a Page,
}

/// A site on the Start page and at the top of the sidebar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub name: String,
    pub url: String,
    /// Color of the letter shown until the icon arrives.
    pub tint: u32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSpace {
    pub name: String,
    pub tint: u32,
    /// Number of the folder with its cookies and logins.
    pub folder: usize,
    pub tabs: Vec<Page>,
    pub groups: Vec<TabGroup>,
    pub active: usize,
    /// Extensions with a button of their own in the toolbar.
    pub toolbar: Vec<String>,
    /// Extensions that were here before. A new one is switched on, and shared with the other Spaces.
    pub known: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SavedDownload {
    pub name: String,
    pub path: PathBuf,
    pub status: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub welcomed: bool,
    pub settings: BTreeMap<String, i32>,
    pub spaces: Vec<SavedSpace>,
    pub space: usize,
    /// Folders of deleted Spaces. Chromium holds on to them until Tern quits.
    pub trash: Vec<usize>,
    /// `None` until the first save, so new profiles get the standard sites.
    pub pinned: Option<Vec<Pin>>,
    /// Oldest first.
    pub history: Vec<Page>,
    pub bookmarks: Vec<Page>,
    pub archive: Vec<Page>,
    pub downloads: Vec<SavedDownload>,
    pub paused_hosts: BTreeSet<String>,
    /// Sites where Shield lets trackers, or ads, through.
    pub trackers_allowed: BTreeSet<String>,
    pub ads_allowed: BTreeSet<String>,
    /// Requests blocked per day, counted in days since 1970.
    pub blocked: BTreeMap<u64, u32>,
    pub sidebar_width: f32,
    pub sidebar_mode: u8,
    /// Delete cookies and site storage while Chromium is not running.
    pub wipe: bool,
    /// The saved file could not be read, and was moved out of the way.
    #[serde(skip)]
    pub set_aside: bool,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn profile_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("TERN_PROFILE") {
        return dir.into();
    }
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Application Support"))
    } else if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local/share")))
    };
    // Debug builds lock cookies with a key everyone knows (see `use-mock-keychain`), so they
    // stay away from the real ones, which they could not read anyway.
    base.unwrap_or_default().join(if cfg!(debug_assertions) { "Tern Dev" } else { "Tern" })
}

impl Store {
    pub fn load(profile: &Path) -> Self {
        let path = profile.join("state.json");
        let read = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            file => file.and_then(|text| Ok(serde_json::from_slice(&text)?)),
        };
        let mut store = read.unwrap_or_else(|e| {
            // Keep the file so nothing is lost when we write a new one.
            eprintln!("state.json cannot be read ({e}), starting fresh");
            let _ = std::fs::rename(&path, profile.join("state.damaged.json"));
            Self { set_aside: true, ..Self::default() }
        });
        // New profiles have no Spaces, and files from before they could be edited have no names.
        if store.spaces.iter().all(|s| s.name.is_empty()) {
            store.spaces.resize_with(FIRST_SPACES.len(), Default::default);
            for (i, (space, (name, tint))) in store.spaces.iter_mut().zip(FIRST_SPACES).enumerate() {
                (space.name, space.tint, space.folder) = (name.into(), tint, i);
            }
        }
        store
    }

    pub fn save(&self, profile: &Path) -> std::io::Result<()> {
        let temp = profile.join("state.json.new");
        std::fs::write(&temp, serde_json::to_vec(self)?)?;
        std::fs::rename(temp, profile.join("state.json"))
    }

    pub fn visit(&mut self, url: &str, title: &str) {
        // Reloading is not another visit.
        let again = self.history.last().is_some_and(|p| p.url == url);
        let (progress, visits) = match self.history.iter().rposition(|p| p.url == url) {
            Some(i) => {
                let old = self.history.remove(i);
                (old.progress, old.visits.max(1) + !again as u32)
            }
            None => (0.0, 1),
        };
        self.history.push(Page { url: url.into(), title: title.into(), time: now(), progress, visits, group: 0 });
        if self.history.len() > HISTORY_LIMIT {
            self.history.remove(0);
        }
    }

    /// Sites from history, the most visited first.
    pub fn most_visited(&self) -> Vec<SiteVisits<'_>> {
        let now = now();
        let mut sites: HashMap<String, SiteVisits> = HashMap::new();
        for page in &self.history {
            let host = crate::shield::host_of(&page.url);
            let site = sites.entry(host.clone()).or_insert(SiteVisits { host, visits: 0, top: page });
            site.visits += page.visits.max(1);
            if page.rank(now) > site.top.rank(now) {
                site.top = page;
            }
        }
        let mut sites: Vec<_> = sites.into_values().collect();
        sites.sort_by(|a, b| b.visits.cmp(&a.visits).then_with(|| a.host.cmp(&b.host)));
        sites
    }

    pub fn count_blocked(&mut self) {
        let today = now() / 86400;
        *self.blocked.entry(today).or_default() += 1;
        self.blocked.retain(|day, _| day + 7 > today);
    }
}

/// Browsers on this computer that Tern can import from, with the `Bookmarks` file of each.
pub fn installed_browsers() -> Vec<(&'static str, PathBuf)> {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) else { return vec![] };
    let (base, all): (_, [(&str, &str); 5]) = if cfg!(target_os = "macos") {
        ("Library/Application Support", [("Chrome", "Google/Chrome"), ("Edge", "Microsoft Edge"), ("Brave", "BraveSoftware/Brave-Browser"), ("Vivaldi", "Vivaldi"), ("Dia", "Dia/User Data")])
    } else if cfg!(windows) {
        ("AppData/Local", [("Chrome", "Google/Chrome/User Data"), ("Edge", "Microsoft/Edge/User Data"), ("Brave", "BraveSoftware/Brave-Browser/User Data"), ("Vivaldi", "Vivaldi/User Data"), ("Dia", "Dia/User Data")])
    } else {
        (".config", [("Chrome", "google-chrome"), ("Edge", "microsoft-edge"), ("Brave", "BraveSoftware/Brave-Browser"), ("Vivaldi", "vivaldi"), ("Dia", "dia")])
    };
    // "Default", "Profile 3" and so on. The one used last has the newest file.
    let newest = |dir: PathBuf| {
        let profiles = std::fs::read_dir(dir).ok()?.flatten();
        let used = profiles.filter(|p| p.file_name() != "Guest Profile").map(|p| p.path().join("Bookmarks"));
        used.filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path))).max().map(|(_, path)| path)
    };
    all.iter().filter_map(|(name, dir)| Some((*name, newest(home.join(base).join(dir))?))).collect()
}

/// Reads bookmarks from a Chromium browser's `Bookmarks` file.
pub fn read_bookmarks(json: &str) -> Option<Vec<Page>> {
    fn walk(node: &serde_json::Value, out: &mut Vec<Page>) {
        let text = |key| node.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let url = text("url");
        if url.starts_with("http") {
            out.push(Page { url, title: text("name"), time: now(), ..Default::default() });
        }
        node.get("children").and_then(|c| c.as_array()).into_iter().flatten().for_each(|c| walk(c, out));
    }
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut out = Vec::new();
    root.get("roots")?.as_object()?.values().for_each(|r| walk(r, &mut out));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_visits_and_survives_a_damaged_file() {
        let dir = std::env::temp_dir().join(format!("tern-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::default();
        for url in ["https://a/", "https://b/", "https://a/"] {
            store.visit(url, "title");
        }
        assert_eq!(store.history.iter().map(|p| p.url.as_str()).collect::<Vec<_>>(), ["https://b/", "https://a/"]);
        store.save(&dir).unwrap();
        assert_eq!(Store::load(&dir).history.len(), 2);
        std::fs::write(dir.join("state.json"), "{oops").unwrap();
        assert!(Store::load(&dir).history.is_empty());
        assert!(dir.join("state.damaged.json").exists());
        // A file that is there but cannot be read, here because it is a folder.
        std::fs::remove_file(dir.join("state.damaged.json")).unwrap();
        assert!(!Store::load(&dir).set_aside);
        std::fs::create_dir(dir.join("state.json")).unwrap();
        assert!(Store::load(&dir).set_aside);
        assert!(dir.join("state.damaged.json").exists() && !dir.join("state.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ranks_sites_by_use() {
        let mut store = Store::default();
        for url in ["https://a.com/1", "https://b.com/", "https://a.com/2", "https://a.com/1", "https://a.com/1"] {
            store.visit(url, "");
        }
        // The last one is a reload.
        assert_eq!(store.history.last().unwrap().visits, 2);
        // Used a lot, but two years ago.
        store.history.push(Page { url: "https://old.com/".into(), time: now() - 730 * 86400, visits: 500, ..Default::default() });
        let sites: Vec<_> = store.most_visited().iter().map(|s| (s.host.clone(), s.visits, s.top.url.clone())).collect();
        assert_eq!(sites, [("old.com".into(), 500, "https://old.com/".into()), ("a.com".into(), 3, "https://a.com/1".into()), ("b.com".into(), 1, "https://b.com/".into())]);
        assert!(store.history[0].rank(now()) > store.history.last().unwrap().rank(now()));
    }

    #[test]
    fn old_profiles_get_named_spaces_and_edited_ones_stay() {
        let dir = std::env::temp_dir().join(format!("tern-spaces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let load = |json: &str| {
            std::fs::write(dir.join("state.json"), json).unwrap();
            Store::load(&dir).spaces.iter().map(|s| (s.name.clone(), s.folder, s.tabs.len())).collect::<Vec<_>>()
        };
        let old = load(r#"{"spaces":[{"tabs":[],"active":0},{"tabs":[{"url":"https://a/","title":"A","time":1}],"active":0},{"tabs":[],"active":0}]}"#);
        assert_eq!(old, [("Personal".into(), 0, 0), ("Work".into(), 1, 1), ("Study".into(), 2, 0)]);
        assert_eq!(load(r#"{"spaces":[{"name":"Clients","folder":4}]}"#), [("Clients".into(), 4, 0)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_chromium_bookmarks() {
        let json = r#"{"roots":{"bookmark_bar":{"children":[{"name":"A","type":"url","url":"https://a/"},{"name":"F","children":[{"name":"B","url":"https://b/"},{"name":"J","url":"javascript:1"}]}]}}}"#;
        let found = read_bookmarks(json).unwrap();
        assert_eq!(found.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), ["A", "B"]);
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}
