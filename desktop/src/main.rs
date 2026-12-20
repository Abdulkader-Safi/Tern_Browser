slint::include_modules!();

mod snapshots;

fn main() -> Result<(), slint::PlatformError> {
    let window = AppWindow::new()?;
    let settings = window.global::<Settings>();
    let weak = window.as_weak();
    settings.on_changed(move |key, index| set_setting(&weak.unwrap(), &key, index));
    settings.on_matches(|page, query| page_matches(&page, &query));
    if let Some(dir) = std::env::var_os("TERN_SNAPSHOTS") {
        snapshots::run(&window, dir.into());
    }
    window.run()
}

/// Settings search looks at tab names, intros, and every option's title and description.
fn page_matches(page: &SettingPage, query: &str) -> bool {
    use slint::Model;
    let query = query.to_lowercase();
    let has = |s: &str| s.to_lowercase().contains(&query);
    has(&page.name)
        || has(&page.intro)
        || page.sections.iter().any(|s| s.rows.iter().any(|r| has(&r.title) || has(&r.desc)))
}

/// Stores `index` on every settings row that uses `key`.
fn set_setting(window: &AppWindow, key: &str, index: i32) {
    use slint::Model;
    for page in window.global::<Settings>().get_pages().iter() {
        for section in page.sections.iter() {
            for (i, mut row) in section.rows.iter().enumerate() {
                if row.key == key {
                    row.index = index;
                    section.rows.set_row_data(i, row);
                }
            }
        }
    }
    let theme = window.global::<Theme>();
    match key {
        "theme" => theme.set_mode(index),
        "accent" => theme.set_accent(index),
        _ => {}
    }
}
