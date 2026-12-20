# Tern

A private-by-default browser for desktop, iPhone and Android.

- `desktop/`: the desktop browser, in Rust with a Slint UI
- `mobile/ios/`: the iPhone and iPad app (WebKit)
- `mobile/android/`: the Android app (Chromium)
- `website/`: the marketing site
- `design/`: colors and radii shared by every app
- `docs/`: decisions and specs

Source code stays inside these folders, never in the repo root.

Design: https://www.figma.com/design/qsCxZRADMmvm5iFqVrjI0O
Concept: https://app.notion.com/p/43bc87b26b978138af02cc86b6104cd9

## Run the desktop app

    cd desktop
    cargo run

## License

Tern is free software under the GNU General Public License, version 3. See [LICENSE](LICENSE).
