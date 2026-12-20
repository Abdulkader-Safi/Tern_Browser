//! Brings things over from another Chromium browser. Only reads what that browser has, and
//! works on a copy where the browser may be writing.

use crate::store::{Page, read_bookmarks};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Seconds between 1601, where Chromium counts from, and 1970.
const FROM_1601: i64 = 11_644_473_600;

pub struct Found {
    pub browser: &'static str,
    pub bookmarks: Vec<Page>,
    /// The oldest first.
    pub history: Vec<Page>,
    /// Address and title.
    pub tabs: Vec<(String, String)>,
    /// Numbers of extensions from the store that are turned on.
    pub extensions: Vec<String>,
}

/// `profile` is the folder with the browser's `Bookmarks` file.
pub fn read(browser: &'static str, profile: &Path, most_history: usize) -> Found {
    let text = |name: &str| std::fs::read_to_string(profile.join(name)).unwrap_or_default();
    let mut history: Vec<_> = rows(
        &profile.join("History"),
        &format!("select url, title, visit_count as visits, last_visit_time / 1000000 - {FROM_1601} as time from urls where hidden = 0 and url like 'http%' order by last_visit_time desc limit {most_history}"),
    )
    .iter()
    .map(|row| Page {
        url: string(row, "url"),
        title: string(row, "title"),
        time: row["time"].as_i64().unwrap_or(0).max(0) as u64,
        visits: row["visits"].as_i64().unwrap_or(1).clamp(1, u32::MAX as i64) as u32,
        ..Default::default()
    })
    .collect();
    history.reverse();
    Found {
        browser,
        bookmarks: read_bookmarks(&text("Bookmarks")).unwrap_or_default(),
        history,
        tabs: last_session(&profile.join("Sessions")).map(|bytes| open_tabs(&bytes)).unwrap_or_default(),
        extensions: ["Preferences", "Secure Preferences"].iter().flat_map(|name| extensions(&text(name))).collect::<HashSet<_>>().into_iter().collect(),
    }
}

fn string(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().into()
}

/// Asks a question of a copy of a database.
// ponytail: the sqlite3 that comes with macOS. Other systems may not have it, and get no
// history or sign-ins until Tern has a reader of its own.
fn rows(database: &Path, question: &str) -> Vec<Value> {
    // Only for this person to read, and gone at the end of this function.
    let dir = std::env::temp_dir().join(format!("tern-import-{}-{:?}", std::process::id(), std::thread::current().id()));
    let mut folder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    if folder.create(&dir).is_err() {
        return vec![];
    }
    // The newest rows may still be in a file beside it.
    for end in ["", "-wal", "-journal"] {
        let mut from = database.as_os_str().to_owned();
        from.push(end);
        let _ = std::fs::copy(PathBuf::from(from), dir.join(format!("copy{end}")));
    }
    let out = Command::new("sqlite3").arg("-json").arg(dir.join("copy")).arg(question).output();
    let _ = std::fs::remove_dir_all(&dir);
    out.ok().and_then(|out| serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).ok()).unwrap_or_default()
}

/// Extensions someone installed from the store and left on.
fn extensions(preferences: &str) -> Vec<String> {
    let root: Value = serde_json::from_str(preferences).unwrap_or_default();
    let from_store = |e: &Value| {
        let off = e["disable_reasons"].as_array().is_some_and(|r| !r.is_empty()) || e["disable_reasons"].as_i64().is_some_and(|r| r != 0);
        e["location"] == 1 && e["from_webstore"] == true && !off && e["manifest"].get("theme").is_none() && e["manifest"].get("app").is_none()
    };
    // The number becomes a file name.
    let is_number = |id: &str| id.len() == 32 && id.bytes().all(|b| matches!(b, b'a'..=b'p'));
    root["extensions"]["settings"].as_object().into_iter().flatten().filter(|(id, e)| is_number(id) && from_store(e)).map(|(id, _)| id.clone()).collect()
}

/// The newest file: their names end in the time they were started.
fn last_session(dir: &Path) -> Option<Vec<u8>> {
    let files = std::fs::read_dir(dir).ok()?.flatten().map(|f| f.path());
    let newest = files.filter(|f| f.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Session_"))).max()?;
    std::fs::read(newest).ok()
}

/// Plays back the log of a session, to see which tabs are open at its end.
fn open_tabs(log: &[u8]) -> Vec<(String, String)> {
    #[derive(Default)]
    struct Tab {
        window: i32,
        pages: BTreeMap<i32, (String, String)>,
        at: i32,
    }
    fn number(b: &[u8], at: usize) -> Option<i32> {
        Some(i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }
    let page = |b: &[u8]| {
        let length = usize::try_from(number(b, 12)?).ok()?;
        let url = String::from_utf8_lossy(b.get(16..16usize.checked_add(length)?)?).into_owned();
        let title = 16 + length.next_multiple_of(4);
        let length = usize::try_from(number(b, title)?).ok()?.checked_mul(2)?;
        let letters: Vec<_> = b.get(title + 4..(title + 4).checked_add(length)?)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Some((url, String::from_utf16_lossy(&letters)))
    };
    let mut tabs: BTreeMap<i32, Tab> = BTreeMap::new();
    let mut rest = if log.starts_with(b"SNSS") { log.get(8..).unwrap_or_default() } else { &[] };
    while let Some((size, after)) = rest.split_first_chunk() {
        let size = u16::from_le_bytes(*size) as usize;
        let Some((&kind, b)) = after.get(..size).and_then(<[u8]>::split_first) else { break };
        rest = &after[size..];
        match (kind, number(b, 0), number(b, 4)) {
            (0, Some(window), Some(tab)) => tabs.entry(tab).or_default().window = window,
            // This one starts with its own length.
            (6, _, Some(tab)) => {
                if let (Some(index), Some(page)) = (number(b, 8), page(b)) {
                    tabs.entry(tab).or_default().pages.insert(index, page);
                }
            }
            (7, Some(tab), Some(index)) => tabs.entry(tab).or_default().at = index,
            (16, Some(tab), _) => drop(tabs.remove(&tab)),
            (17, Some(window), _) => tabs.retain(|_, tab| tab.window != window),
            _ => {}
        }
    }
    let shown = |mut tab: Tab| tab.pages.remove(&tab.at).or_else(|| tab.pages.pop_last().map(|(_, page)| page));
    tabs.into_values().filter_map(shown).filter(|(url, _)| url.starts_with("http")).collect()
}

/// A cookie, with the numbers Chromium keeps for it.
pub struct Cookie {
    pub host: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Microseconds since 1601, or 0 for one that goes with the browser.
    pub expires: i64,
    pub same_site: i64,
}

/// Reads the cookies. macOS asks the person first, and this waits for the answer.
#[cfg(target_os = "macos")]
pub fn cookies(browser: &str, profile: &Path) -> Option<Vec<Cookie>> {
    let key = secret::key(&secret::password(browser)?);
    let question = "select host_key as host, name, value, hex(encrypted_value) as sealed, path, is_secure, is_httponly, expires_utc * has_expires as expires, samesite, \
        (select value from meta where key = 'version') as version from cookies \
        where top_frame_site_key = '' and (has_expires = 0 or expires_utc / 1000000 - 11644473600 > unixepoch())";
    let read = |row: &Value| {
        let host = string(row, "host");
        let sealed = string(row, "sealed");
        let version = row["version"].as_str().and_then(|v| v.parse().ok()).or(row["version"].as_i64()).unwrap_or(0);
        let value = if sealed.is_empty() { string(row, "value") } else { secret::open(&key, &sealed, version >= 24)? };
        Some(Cookie {
            host,
            name: string(row, "name"),
            value,
            path: string(row, "path"),
            secure: row["is_secure"] == 1,
            http_only: row["is_httponly"] == 1,
            expires: row["expires"].as_i64().unwrap_or(0),
            same_site: row["samesite"].as_i64().unwrap_or(-1),
        })
    };
    Some(rows(&profile.join("Cookies"), question).iter().filter_map(read).collect())
}

/// How Chromium browsers seal cookies on a Mac: AES with a key made from a password that is in
/// the Keychain.
#[cfg(target_os = "macos")]
mod secret {
    use std::ffi::{c_char, c_void};

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainFindGenericPassword(keychain: *const c_void, service_length: u32, service: *const c_char, account_length: u32, account: *const c_char, length: *mut u32, data: *mut *mut c_void, item: *mut *mut c_void) -> i32;
        fn SecKeychainItemFreeContent(attributes: *mut c_void, data: *mut c_void) -> i32;
    }
    unsafe extern "C" {
        fn CCKeyDerivationPBKDF(algorithm: u32, password: *const c_char, password_length: usize, salt: *const u8, salt_length: usize, prf: u32, rounds: u32, key: *mut u8, key_length: usize) -> i32;
        fn CCCrypt(operation: u32, algorithm: u32, options: u32, key: *const u8, key_length: usize, iv: *const u8, data: *const u8, length: usize, out: *mut u8, out_size: usize, moved: *mut usize) -> i32;
    }

    /// Makes macOS ask the person. None if they refuse.
    pub fn password(browser: &str) -> Option<Vec<u8>> {
        let service = format!("{} Safe Storage", if browser == "Edge" { "Microsoft Edge" } else { browser });
        let (mut length, mut data) = (0, std::ptr::null_mut());
        // SAFETY: the pointers are good for the length of the call. The password is copied before it is freed.
        unsafe {
            let answer = SecKeychainFindGenericPassword(std::ptr::null(), service.len() as u32, service.as_ptr().cast(), 0, std::ptr::null(), &mut length, &mut data, std::ptr::null_mut());
            if answer != 0 || data.is_null() {
                return None;
            }
            let password = std::slice::from_raw_parts(data.cast::<u8>(), length as usize).to_vec();
            SecKeychainItemFreeContent(std::ptr::null_mut(), data);
            Some(password)
        }
    }

    pub fn key(password: &[u8]) -> [u8; 16] {
        const SALT: &[u8] = b"saltysalt";
        let mut key = [0; 16];
        // SAFETY: all lengths are those of the buffers. 2 is PBKDF2 and 1 is SHA-1.
        unsafe { CCKeyDerivationPBKDF(2, password.as_ptr().cast(), password.len(), SALT.as_ptr(), SALT.len(), 1, 1003, key.as_mut_ptr(), key.len()) };
        key
    }

    /// `hashed` is whether a hash of the site comes before the value.
    pub fn open(key: &[u8; 16], sealed: &str, hashed: bool) -> Option<String> {
        let bytes: Vec<u8> = sealed.as_bytes().chunks_exact(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect::<Option<_>>()?;
        let data = bytes.strip_prefix(b"v10")?;
        let (mut out, mut moved) = (vec![0; data.len() + 16], 0);
        // SAFETY: all lengths are those of the buffers. Decrypt, AES, with padding.
        let answer = unsafe { CCCrypt(1, 0, 1, key.as_ptr(), key.len(), [b' '; 16].as_ptr(), data.as_ptr(), data.len(), out.as_mut_ptr(), out.len(), &mut moved) };
        out.truncate(moved);
        let value = out.get(if hashed { 32 } else { 0 }..)?.to_vec();
        (answer == 0).then(|| String::from_utf8(value).ok())?
    }
}

/// Adds the pages of `new` that are not in `old`, in order of time, and keeps the newest.
pub fn merge_history(old: &mut Vec<Page>, new: Vec<Page>, most: usize) -> usize {
    let known: HashSet<_> = old.iter().map(|p| p.url.clone()).collect();
    let before = old.len();
    old.extend(new.into_iter().filter(|p| !known.contains(&p.url)));
    let added = old.len() - before;
    old.sort_by_key(|p| p.time);
    old.drain(..old.len().saturating_sub(most));
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_back_a_session() {
        let mut log = b"SNSS\x03\0\0\0".to_vec();
        let mut add = |kind: u8, body: &[u8]| {
            log.extend((body.len() as u16 + 1).to_le_bytes());
            log.push(kind);
            log.extend(body);
        };
        let numbers = |all: &[i32]| all.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
        let page = |tab: i32, index: i32, url: &str, title: &str| {
            let mut b = numbers(&[0, tab, index, url.len() as i32]);
            b.extend(url.bytes());
            b.resize(b.len().next_multiple_of(4), 0);
            b.extend((title.encode_utf16().count() as i32).to_le_bytes());
            b.extend(title.encode_utf16().flat_map(u16::to_le_bytes));
            b
        };
        for (window, tab) in [(1, 10), (1, 11), (2, 12), (1, 13)] {
            add(0, &numbers(&[window, tab]));
            add(6, &page(tab, 0, &format!("https://{tab}.com/"), "One"));
        }
        add(6, &page(10, 1, "https://ten.com/ab", "Café"));
        add(7, &numbers(&[10, 1]));
        add(6, &page(13, 1, "chrome://settings/", "Settings"));
        add(7, &numbers(&[13, 1]));
        add(16, &numbers(&[11, 0, 0, 0]));
        add(17, &numbers(&[2, 0, 0, 0]));
        assert_eq!(open_tabs(&log), [("https://ten.com/ab".to_string(), "Café".to_string())]);
        // Cut off in the middle, and with lengths that make no sense.
        (0..log.len()).for_each(|end| drop(open_tabs(&log[..end])));
        (8..log.len()).for_each(|at| { let mut bad = log.clone(); bad[at] = 0xff; open_tabs(&bad); });
    }

    #[test]
    fn takes_only_extensions_that_are_on_and_from_the_store() {
        let (good, off, own) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
        let json = format!(
            r#"{{"extensions":{{"settings":{{
            "{good}":{{"location":1,"from_webstore":true,"manifest":{{}}}},
            "{off}":{{"location":1,"from_webstore":true,"disable_reasons":[1],"manifest":{{}}}},
            "{own}":{{"location":4,"from_webstore":false,"manifest":{{}}}},
            "../../etc":{{"location":1,"from_webstore":true,"manifest":{{}}}}}}}}}}"#
        );
        assert_eq!(extensions(&json), [good]);
    }

    #[test]
    fn merges_history_by_time() {
        let page = |url: &str, time| Page { url: url.into(), time, ..Default::default() };
        let mut old = vec![page("a", 5), page("b", 9)];
        assert_eq!(merge_history(&mut old, vec![page("c", 1), page("a", 2), page("d", 7)], 3), 2);
        assert_eq!(old.iter().map(|p| p.url.as_str()).collect::<Vec<_>>(), ["a", "d", "b"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn opens_a_sealed_cookie() {
        // Made with openssl, for the password "peanuts" and the value "hello".
        assert_eq!(secret::open(&secret::key(b"peanuts"), SEALED, false).as_deref(), Some("hello"));
        assert_eq!(secret::open(&secret::key(b"other"), SEALED, false), None);
    }
    #[cfg(target_os = "macos")]
    const SEALED: &str = "7631308690A7CB3C7871D1A16024469CE35B43";
}
