<p align="center">
  <img src="desktop/assets/app-icon.svg" alt="The Tern logo: an orange bird with its wings spread" width="160">
</p>

<h1 align="center">Tern</h1>

Yet another browser. We know.

You already have four installed and use one of them to download the others. Tern is for people who want that one to stop reporting back. It blocks trackers and ads from the first page you open, keeps your history on your own computer, and has no account to sign up for.

It's named after the Arctic tern, a bird that flies about 70,000 km a year. Your tabs will travel less than that.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/window-dark.webp">
  <img src="docs/screenshots/window-light.webp" alt="Tern with the Wikipedia article on the Arctic tern open and tabs in a sidebar">
</picture>

## What it does

### Shield blocks things before they load

Shield uses the EasyList, EasyPrivacy and EasyList Cookie lists, and refreshes them every four days. It also removes tracking codes like `utm_source` and `fbclid` from links and moves you to HTTPS. If a site breaks, pause Shield for that site in one click and carry on with your life.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/shield-dark.webp">
  <img src="docs/screenshots/shield-light.webp" alt="The Shield panel on a dictionary page, with 9 trackers and 10 ads blocked">
</picture>

### One bar for everything

Press Cmd K (Ctrl K on Windows and Linux) and type. It searches the web, open tabs, history, bookmarks, settings and commands. It does sums too, so you can stop opening a new tab to work out 1249 / 12.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/command-dark.webp">
  <img src="docs/screenshots/command-light.webp" alt="The command bar with results for tern">
</picture>

### Tabs down the side

Page titles are wide and screens are wider, so tabs go in a sidebar. Drag it to any width, shrink it to icons, or hide it. If you think tabs belong on top, there's a setting, and we won't bring it up again.

### Spaces

Other browsers call these profiles. You start with Personal, Work and Study, and you can rename them, recolor them, delete them or add your own. Each Space has its own tabs, cookies and logins, so you can be signed in to two accounts on the same site.

### The usual things, where you'd expect them

Right-click anything: links, images, tabs, pinned sites, bookmarks, Spaces. Cmd-click or middle-click opens a link behind the page you're on. Drag tabs to reorder them. Pin the sites you like and throw out the ones we picked. Shortcuts are the ones your fingers already know, and Settings lists them all.

### History you can use

History is sorted by day, and a second list shows the sites you open most. The command bar learns from it too, so the pages you use come up first. You can search it, remove one page or a whole site, or clear the last hour. We won't ask about the last hour.

### Split view

Two pages side by side in one window. Good for comparing things, or for working next to the video you said you weren't watching.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/split-dark.webp">
  <img src="docs/screenshots/split-light.webp" alt="Wikipedia and the Rust website side by side">
</picture>

### A start page that remembers

Long articles you left halfway are listed with how far you got. It can't make you finish them.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/start-dark.webp">
  <img src="docs/screenshots/start-light.webp" alt="The start page with pinned sites and two half-read articles">
</picture>

### Light and dark

Tern follows your system, or you pick one and it stays that way.

| Light | Dark |
| --- | --- |
| ![Tern in the light theme](docs/screenshots/window-light.webp) | ![Tern in the dark theme](docs/screenshots/window-dark.webp) |

### Settings

Edit or remove your pinned sites, import from another browser, and choose which extensions each Space shows.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/settings-dark.webp">
  <img src="docs/screenshots/settings-light.webp" alt="The General page of settings, with a list of pinned sites">
</picture>

There is also find in page, downloads, page zoom, import from Chrome, Edge, Brave, Vivaldi and Dia, and 16 pages of settings for people who open settings first.

## How private is it?

History, bookmarks, tabs and settings stay in a profile folder on your computer. Tern has no server, no analytics, no accounts and no sync, so it has nowhere to send them.

Tern itself goes online for one thing: it downloads the block lists. The icons of the sites pinned when you first start it come with the app, and every other icon arrives when you open the site. Everything else is the pages you open and the search engine you pick. The engine is Chromium, and we haven't yet checked every request Chromium makes on its own.

## Is it ready?

No. It opens real websites and we test it on them, but it's an early build and has only been run on a Mac with Apple silicon.

What's missing or rough today:

- Chrome Web Store extensions work, with their popups, shortcuts and side panels. Pin the ones you use to the toolbar; every Space has its own choice. An extension that works on the page you press it on (`activeTab`) asks once per site. A few of those can't ask, and they can't change the page yet.
- The assistant, reader view and private windows aren't built. Their settings say "Not available yet".
- Some cookie banners still show up, and some video ads get through.
- Typing that needs an input method, such as Japanese or Chinese, doesn't work in web pages.
- It only runs on a Mac. Windows is switched off until Chromium's sandbox works there, and the Linux code has never been built. The iPhone and Android apps haven't been started.

Keep your other browser for now. It'll be pleased to have you back.

## How it's built

The window, menus and panels are written in Rust with [Slint](https://slint.dev). Pages are rendered by Chromium through [CEF](https://github.com/chromiumembedded/cef), because sites are tested on it and we'd like your bank to work. Blocking runs on [adblock-rust](https://github.com/brave/adblock-rust), the library Brave uses.

On iPhone the plan is WebKit, and on Android it's Chromium.

## Try it on a Mac

You need Rust 1.95 or newer, Xcode's command line tools and CMake. The first build downloads Chromium, so it takes a while.

    cd desktop
    ./run-mac.sh

That is a build for working on Tern. It has its own profile, "Tern Dev", and its cookies are locked with a key that isn't secret, so don't sign in to anything that matters there.

To use Tern, run `./run-mac.sh --install`. It puts the release build in your Applications folder, with the key to your cookies in the Mac's Keychain. After an update, macOS may ask whether Tern can use "Tern Safe Storage". That's the key.

Run the tests with `cargo test` in the same folder.

## Design

The screens were designed in [Figma](https://www.figma.com/design/qsCxZRADMmvm5iFqVrjI0O) and the idea is written up in the [concept note](https://app.notion.com/p/43bc87b26b978138af02cc86b6104cd9). Choices made so far, and the ones still open, are in [docs/open-decisions.md](docs/open-decisions.md).

## License

Tern is free software under the GNU General Public License, version 3. You can use it, change it and share it. If you share your own version, share its source under the same license. See [LICENSE](LICENSE).

The icons of the pinned sites belong to their owners.

The pages in the screenshots are from Wikipedia (CC BY-SA 4.0) and rust-lang.org.
