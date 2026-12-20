//! Reads and writes the options shown on the settings pages.

use crate::{AppWindow, SettingPage, Settings};
use slint::{ComponentHandle, Model};
use std::collections::BTreeMap;

/// Options that do something today. Every other one is shown as "Not available yet".
const WORKING: &[&str] = &[
    "startup", "start-pinned", "start-continue", "start-devices", "start-report", "import",
    "theme", "accent", "tab-layout", "sidebar-side", "compact", "full-address", "zoom", "font-size",
    "archive-after", "keep-media", "new-tab-position", "after-close", "space-0", "space-1", "space-2", "space-cookies",
    "search-engine", "result-tabs", "result-history", "result-bookmarks", "result-actions", "result-calculator",
    "shield-level", "block-ads", "block-fingerprint", "block-banners", "strip-tracking", "third-party-cookies",
    "clear-on-quit", "clear-data", "https-only", "secure-dns", "gpc",
    "download-folder", "download-ask", "download-panel",
    "perm-location", "perm-camera", "perm-microphone", "perm-notifications", "perm-clipboard", "perm-downloads",
    "web-store", "memory-saver", "sleep-after", "min-font", "dev-tools", "reset-settings", "delete-data", "licenses",
];

fn for_each_row(window: &AppWindow, mut change: impl FnMut(&mut crate::SettingRow) -> bool) {
    for page in window.global::<Settings>().get_pages().iter() {
        for section in page.sections.iter() {
            for (i, mut row) in section.rows.iter().enumerate() {
                if change(&mut row) {
                    section.rows.set_row_data(i, row);
                }
            }
        }
    }
}

/// Marks planned options and returns the default of every option.
pub fn prepare(window: &AppWindow) -> BTreeMap<String, i32> {
    let mut defaults = BTreeMap::new();
    for_each_row(window, |row| {
        if row.key.is_empty() || row.key == "version" || row.key == "engine" {
            return false;
        }
        defaults.insert(row.key.to_string(), row.index);
        row.planned = !WORKING.contains(&row.key.as_str());
        row.planned
    });
    defaults
}

/// Shows `index` as the chosen value of `key`.
pub fn show(window: &AppWindow, key: &str, index: i32) {
    for_each_row(window, |row| row.key == key && std::mem::replace(&mut row.index, index) != index);
}

/// Search covers tab names, intros, and every option's title and description.
pub fn matches(page: &SettingPage, query: &str) -> bool {
    let query = query.to_lowercase();
    let has = |s: &str| s.to_lowercase().contains(&query);
    has(&page.name) || has(&page.intro) || page.sections.iter().any(|s| s.rows.iter().any(|r| has(&r.title) || has(&r.desc)))
}
