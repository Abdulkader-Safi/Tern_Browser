slint::include_modules!();

// The page processes would run without Chromium's sandbox.
#[cfg(windows)]
compile_error!("Tern does not support Windows yet: CEF's sandbox needs its bootstrap program there");

mod browser;
mod engine;
mod extensions;
mod import;
#[cfg(target_os = "macos")]
mod frames;
#[cfg(target_os = "macos")]
mod menus;
#[cfg(target_os = "macos")]
mod mac;
mod search;
mod settings;
mod shield;
mod snapshots;
mod store;

use slint::winit_030::winit::window::WindowAttributes;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = cef::args::Args::new();
    #[cfg(target_os = "macos")]
    let _library = {
        let exe = std::env::current_exe()?;
        if !exe.parent().is_some_and(|dir| dir.join("../Frameworks").is_dir()) {
            return Err("Chromium needs an app bundle on macOS. Run ./run-mac.sh instead of cargo run.".into());
        }
        let library = cef::library_loader::LibraryLoader::new(&exe, false);
        if !library.load() {
            return Err("cannot load Chromium".into());
        }
        library
    };
    cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    // On Windows and Linux the same program also runs as Chromium's child processes.
    #[cfg(not(target_os = "macos"))]
    {
        let code = cef::execute_process(Some(args.as_main_args()), None::<&mut cef::App>, std::ptr::null_mut());
        if code >= 0 {
            std::process::exit(code);
        }
    }
    #[cfg(target_os = "macos")]
    mac::create_application();

    slint::BackendSelector::new().with_winit_window_attributes_hook(window_style).select()?;
    let window = AppWindow::new()?;
    #[cfg(target_os = "macos")]
    window.window().set_rendering_notifier(|state, _| {
        if matches!(state, slint::RenderingState::RenderingSetup) {
            frames::remember_context();
        }
    })?;
    let profile = store::profile_dir();
    std::fs::create_dir_all(&profile)?;
    // Two copies would write over each other's tabs. The system lets go of this even after a crash.
    let lock = std::fs::File::create(profile.join("lock"))?;
    lock.try_lock().map_err(|_| "Another copy of Tern is using this profile.")?;
    shield::load(&profile);
    let app = browser::App::new(&window, profile.clone());

    let sink = app.clone();
    engine::start(&profile, &args, std::rc::Rc::new(move |event| sink.handle(event)))?;
    app.engine_started();
    if let Some(dir) = std::env::var_os("TERN_SNAPSHOTS") {
        snapshots::run(&window, dir.into());
    }
    #[cfg(target_os = "macos")]
    slint::Timer::single_shot(std::time::Duration::ZERO, mac::listen_for_links);
    let result = window.run();
    app.quit();
    Ok(result?)
}

/// Lets the sidebar run up to the top edge, behind the window buttons.
#[cfg(target_os = "macos")]
fn window_style(attributes: WindowAttributes) -> WindowAttributes {
    use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
    attributes.with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true)
}

#[cfg(not(target_os = "macos"))]
fn window_style(attributes: WindowAttributes) -> WindowAttributes {
    attributes
}
