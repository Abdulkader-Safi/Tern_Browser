//! Reads and writes the options shown on the settings pages.

use crate::{AppWindow, SettingPage, Settings};
use crate::{RowKind, SettingRow, extensions::Extension};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, VecModel};
use std::collections::BTreeMap;

/// Options that do something today. Every other one is shown as "Not available yet".
const WORKING: &[&str] = &[
    "startup", "start-pinned", "start-continue", "start-report",
    "theme", "accent", "tab-layout", "sidebar-side", "compact", "full-address", "zoom", "font-size",
    "archive-after", "keep-media", "new-tab-position", "after-close", "space-cookies",
    "search-engine", "result-tabs", "result-history", "result-bookmarks", "result-actions", "result-calculator",
    "shield-level", "block-trackers", "block-ads", "block-fingerprint", "block-banners", "strip-tracking", "third-party-cookies",
    "clear-on-quit", "clear-data", "https-only", "secure-dns", "gpc",
    "download-folder", "download-ask", "download-panel",
    "perm-location", "perm-camera", "perm-microphone", "perm-notifications", "perm-clipboard", "perm-downloads",
    "web-store", "extensions-dev", "memory-saver", "sleep-after", "min-font", "dev-tools", "reset-settings", "delete-data", "licenses",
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

/// Lists the Spaces above the options that were already in their section.
pub fn show_spaces(window: &AppWindow, spaces: Vec<(String, Color)>) {
    for page in window.global::<Settings>().get_pages().iter().filter(|p| p.slug == "tabs-spaces") {
        for (i, mut section) in page.sections.iter().enumerate().filter(|(_, s)| s.title == "SPACES") {
            let row = |key: String, title: &str, value: &str, kind| SettingRow { kind, key: key.into(), title: title.into(), value: value.into(), ..Default::default() };
            let mut rows: Vec<_> = spaces
                .iter()
                .enumerate()
                .map(|(i, (name, tint))| SettingRow { swatch: *tint, ..row(format!("space-{i}"), name, "Edit", RowKind::Ghost) })
                .collect();
            rows.push(SettingRow { desc: "A Space has its own tabs, and its own cookies and logins.".into(), ..row("new-space".into(), "Add a Space", "Add", RowKind::Secondary) });
            rows.extend(section.rows.iter().filter(|r| r.key == "space-cookies"));
            section.rows = ModelRc::new(VecModel::from(rows));
            page.sections.set_row_data(i, section);
        }
    }
}

/// Lists the browsers there are to import from.
pub fn show_browsers(window: &AppWindow, names: &[&str]) {
    for page in window.global::<Settings>().get_pages().iter().filter(|p| p.slug == "general") {
        for (i, mut section) in page.sections.iter().enumerate().filter(|(_, s)| s.title == "IMPORT") {
            let row = |key: String, title: String, desc: &str| SettingRow { kind: RowKind::Secondary, key: key.into(), title: title.into(), desc: desc.into(), value: "Import".into(), ..Default::default() };
            let mut rows = Vec::new();
            for (i, name) in names.iter().enumerate() {
                rows.push(row(format!("import-{i}"), format!("Import from {name}"), "Bookmarks, history, open tabs, and the extensions that are turned on. Saved passwords cannot be imported yet."));
                if cfg!(target_os = "macos") {
                    rows.push(row(format!("sign-ins-{i}"), format!("Copy sign-ins from {name}"), "Its cookies, to the Space you are in. macOS asks you first. Some sites will still want you to sign in."));
                }
            }
            if rows.is_empty() {
                rows.push(SettingRow { kind: RowKind::Info, title: "No browser to import from was found".into(), ..Default::default() });
            }
            section.rows = ModelRc::new(VecModel::from(rows));
            page.sections.set_row_data(i, section);
        }
    }
}

/// Lists the pinned sites, each with a button to edit and one to remove it.
pub fn show_pins(window: &AppWindow, sites: &[crate::Site]) {
    for page in window.global::<Settings>().get_pages().iter().filter(|p| p.slug == "general") {
        for (i, mut section) in page.sections.iter().enumerate().filter(|(_, s)| s.title == "PINNED SITES") {
            let mut rows: Vec<_> = sites
                .iter()
                .enumerate()
                .map(|(i, site)| SettingRow {
                    kind: RowKind::Ghost,
                    key: format!("pin-{i}").into(),
                    title: site.name.clone(),
                    desc: site.url.clone(),
                    value: "Edit".into(),
                    picture: site.picture.clone(),
                    swatch: if site.picture.size().width > 0 { Color::default() } else { site.tint },
                    removable: true,
                    ..Default::default()
                })
                .collect();
            let desc = "Pinned sites are on the Start page and at the top of the sidebar.";
            rows.push(SettingRow { kind: RowKind::Secondary, key: "add-pin".into(), title: "Pin a site".into(), desc: desc.into(), value: "Add".into(), ..Default::default() });
            section.rows = ModelRc::new(VecModel::from(rows));
            page.sections.set_row_data(i, section);
        }
    }
}

/// Lists what is installed in the Space on screen.
pub fn show_extensions(window: &AppWindow, all: &[Extension], toolbar: &[String], space: &str, developer: bool) {
    let picture = |e: &Extension| e.icon.clone().map(Image::from_rgba8_premultiplied).unwrap_or_default();
    for page in window.global::<Settings>().get_pages().iter().filter(|p| p.slug == "extensions") {
        for (i, mut section) in page.sections.iter().enumerate().filter(|(_, s)| s.title == "INSTALLED") {
            let mut rows: Vec<_> = all
                .iter()
                .map(|e| SettingRow {
                    kind: RowKind::Toggle,
                    key: format!("ext-{}", e.id).into(),
                    title: e.name.as_str().into(),
                    desc: e.detail.as_str().into(),
                    value: "Remove".into(),
                    index: e.on as i32,
                    picture: picture(e),
                    ..Default::default()
                })
                .collect();
            if rows.is_empty() {
                rows.push(SettingRow { kind: RowKind::Info, title: "No extensions installed".into(), ..Default::default() });
            }
            if developer {
                let desc = "For extensions you are working on. Only add ones you trust.";
                rows.push(SettingRow { kind: RowKind::Secondary, key: "load-extension".into(), title: "Load from a folder".into(), desc: desc.into(), value: "Choose".into(), ..Default::default() });
            }
            section.rows = ModelRc::new(VecModel::from(rows));
            page.sections.set_row_data(i, section);
        }
        for (i, mut section) in page.sections.iter().enumerate().filter(|(_, s)| s.title == "IN THE TOOLBAR") {
            let about = SettingRow { kind: RowKind::Info, title: format!("Buttons for {space}. Every Space has its own choice.").into(), ..Default::default() };
            let button = |e: &Extension| SettingRow {
                kind: RowKind::Toggle,
                key: format!("bar-{}", e.id).into(),
                title: e.name.as_str().into(),
                index: toolbar.contains(&e.id) as i32,
                picture: picture(e),
                ..Default::default()
            };
            section.rows = ModelRc::new(VecModel::from_iter([about].into_iter().chain(all.iter().filter(|e| e.on).map(button))));
            page.sections.set_row_data(i, section);
        }
    }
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
