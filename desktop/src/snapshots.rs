//! Drives the real window through every screen and saves a PNG of each one.
//!
//!     TERN_SNAPSHOTS=/tmp/shots TERN_PROFILE=/tmp/profile ./run-mac.sh
//!
//! `TERN_STEPS` can name a file with other steps, one per line. See `run_step`.

use crate::{AppWindow, Browser as Ui, Overlay, Settings, SidebarMode};
use slint::{
    ComponentHandle, LogicalPosition, Model, SharedString,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{path::PathBuf, time::Duration};

const DEFAULT_STEPS: &str = include_str!("../snapshots.txt");

pub fn run(window: &AppWindow, dir: PathBuf) {
    std::fs::create_dir_all(&dir).expect("cannot create the snapshot folder");
    let text = std::env::var_os("TERN_STEPS").map_or(DEFAULT_STEPS.into(), |path| std::fs::read_to_string(path).expect("cannot read TERN_STEPS"));
    let mut steps: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
    steps.reverse();
    next(window.as_weak(), steps, dir);
}

fn next(weak: slint::Weak<AppWindow>, mut steps: Vec<String>, dir: PathBuf) {
    let Some(window) = weak.upgrade() else { return };
    let Some(step) = steps.pop() else {
        let _ = slint::quit_event_loop();
        return;
    };
    let wait = run_step(&window, &step, &dir);
    // macOS does not draw a window that is behind others, and Slint only builds what it draws.
    let _ = window.window().take_snapshot();
    slint::Timer::single_shot(Duration::from_millis(wait), move || next(weak, steps, dir));
}

/// Runs one line and returns how long to wait before the next, in milliseconds.
fn run_step(window: &AppWindow, step: &str, dir: &std::path::Path) -> u64 {
    let (name, rest) = step.split_once(' ').unwrap_or((step, ""));
    let ui = window.global::<Ui>();
    let numbers: Vec<f32> = rest.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    let send = |event| window.window().dispatch_event(event);
    let press = |text: SharedString| {
        send(WindowEvent::KeyPressed { text: text.clone() });
        send(WindowEvent::KeyReleased { text });
    };
    let at = || LogicalPosition::new(numbers[0], numbers[1]);
    match name {
        "wait" => return numbers[0] as u64,
        "shot" => {
            let shot = window.window().take_snapshot().expect("cannot read the window");
            let path = dir.join(format!("{rest}.png"));
            image::save_buffer(path, shot.as_bytes(), shot.width(), shot.height(), image::ColorType::Rgba8).expect("cannot save the picture");
        }
        "settings-shots" => {
            ui.invoke_open_settings("".into());
            let options = window.global::<Settings>();
            for (i, page) in options.get_pages().iter().enumerate() {
                options.set_page(i as i32);
                run_step(window, &format!("shot settings-{}", page.slug), dir);
            }
        }
        "print" => {
            let tab = ui.get_current();
            let titles: Vec<_> = ui.get_tabs().iter().map(|t| t.title.to_string()).collect();
            println!("{rest}: title={:?} url={:?} blocked={} loading={} error={:?} insecure={} tabs={titles:?} split={} panel={:?}", tab.title, tab.url, tab.blocked, tab.loading, tab.error, tab.insecure, ui.get_split(), ui.get_has_panel().then(|| ui.get_panel().title));
            println!("{rest}: extensions={:?} popup={}x{} {:?}", ui.get_extensions().iter().map(|e| (e.name, e.picture.size().width)).collect::<Vec<_>>(), ui.get_extension_width(), ui.get_extension_height(), ui.get_overlay());
            println!("{rest}: sidebar={:?} {} downloads={:?}", ui.get_sidebar(), ui.get_sidebar_width(), ui.get_downloads().iter().map(|d| (d.name, d.status)).collect::<Vec<_>>());
        }
        // Presses the button of an extension, by its name.
        "press" => {
            let found = ui.get_extensions().iter().find(|e| e.name == rest);
            ui.invoke_press_extension(found.unwrap_or_else(|| panic!("no such extension: {rest}")).id);
        }
        "size" => window.window().set_size(slint::LogicalSize::new(numbers[0], numbers[1])),
        "open" => ui.invoke_open_url(rest.into()),
        "command" => ui.invoke_command(rest.into()),
        "set" => {
            let (key, value) = rest.split_once(' ').expect("set needs a key and a number");
            window.global::<Settings>().invoke_changed(key.into(), value.parse().expect("not a number"));
        }
        "action" => window.global::<Settings>().invoke_action(rest.into()),
        // Like a crash: nothing is saved or cleaned up.
        "crash" => std::process::exit(1),
        "space" => ui.invoke_select_space(numbers[0] as i32),
        "tab" => ui.invoke_select_tab(numbers[0] as i32),
        "welcome" => ui.set_welcome(rest == "on"),
        "sidebar" => ui.set_sidebar(match rest { "mini" => SidebarMode::Mini, "hidden" => SidebarMode::Hidden, _ => SidebarMode::Full }),
        "panel" => ui.set_overlay(match rest { "shield" => Overlay::Shield, "downloads" => Overlay::Downloads, "menu" => Overlay::Menu, "spaces" => Overlay::Spaces, _ => Overlay::None }),
        "move" => send(WindowEvent::PointerMoved { position: at() }),
        "down" => send(WindowEvent::PointerPressed { position: at(), button: PointerEventButton::Left }),
        "up" => send(WindowEvent::PointerReleased { position: at(), button: PointerEventButton::Left }),
        "click" | "right-click" | "middle-click" => {
            let button = match name { "click" => PointerEventButton::Left, "middle-click" => PointerEventButton::Middle, _ => PointerEventButton::Right };
            send(WindowEvent::PointerMoved { position: at() });
            send(WindowEvent::PointerPressed { position: at(), button });
            send(WindowEvent::PointerReleased { position: at(), button });
        }
        "scroll" => send(WindowEvent::PointerScrolled { position: at(), delta_x: 0.0, delta_y: numbers[2] }),
        "type" => rest.chars().for_each(|c| press(SharedString::from(c))),
        // `hold Control` and later `release Control`, for clicks with a key held.
        "hold" => send(WindowEvent::KeyPressed { text: Key::Control.into() }),
        "release" => send(WindowEvent::KeyReleased { text: Key::Control.into() }),
        // Chooses a line of the open right-click menu by its text.
        "choose" => {
            let at = ui.get_page_menu().items.iter().position(|item| item == rest);
            ui.invoke_choose_page_menu(at.unwrap_or_else(|| panic!("not in the menu: {rest}")) as i32);
        }
        // For example `keys Control Shift s`.
        "keys" => {
            let held: Vec<SharedString> = rest
                .split_whitespace()
                .map(|key| match key {
                    "Control" => Key::Control.into(),
                    "Shift" => Key::Shift.into(),
                    "Alt" => Key::Alt.into(),
                    "Enter" => Key::Return.into(),
                    "Escape" => Key::Escape.into(),
                    "Backspace" => Key::Backspace.into(),
                    "Left" => Key::LeftArrow.into(),
                    "Down" => Key::DownArrow.into(),
                    "Tab" => Key::Tab.into(),
                    "Meta" => Key::Meta.into(),
                    "Right" => Key::RightArrow.into(),
                    other => other.into(),
                })
                .collect();
            held.iter().for_each(|text| send(WindowEvent::KeyPressed { text: text.clone() }));
            held.iter().rev().for_each(|text| send(WindowEvent::KeyReleased { text: text.clone() }));
        }
        _ => panic!("unknown step: {step}"),
    }
    250
}
