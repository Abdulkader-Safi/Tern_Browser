use cef::{App, args::Args};

fn main() {
    let args = Args::new();

    #[cfg(target_os = "macos")]
    let _sandbox = {
        let mut sandbox = cef::sandbox::Sandbox::new();
        sandbox.initialize(args.as_main_args());
        sandbox
    };
    #[cfg(target_os = "macos")]
    let _library = {
        let exe = std::env::current_exe().expect("cannot find the helper's own path");
        let library = cef::library_loader::LibraryLoader::new(&exe, true);
        assert!(library.load(), "cannot load Chromium");
        library
    };

    cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let code = cef::execute_process(Some(args.as_main_args()), None::<&mut App>, std::ptr::null_mut());
    std::process::exit(code.max(0));
}
