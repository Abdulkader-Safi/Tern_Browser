# Open decisions

- Scope of the first version.
- iPhone app and the license. Apple's App Store terms add limits that GPLv3 does not allow. Whoever holds the copyright can still publish there, but code from other contributors needs their permission first.

# Decided

- License: GPLv3. This also covers Slint, which is free to use in GPLv3 apps.
- Desktop web engine: Chromium, through CEF. Pages are drawn off screen and shown inside the Slint window, so menus and panels can sit on top of them. The cost is that CEF cannot install Chrome Web Store extensions in this mode.
- Icons: the seven starting sites have their icons inside the app. Any other icon is saved the first time its site is opened, and deleted when the site leaves history. Tern never contacts a site just to get its icon.
- Cache: Chromium keeps files from sites on disk, per Space. Tern adds no cache of its own, and does not load pages ahead of time, because that would contact sites nobody opened.
- History: kept on this computer, newest 5,000 pages. The command bar ranks pages by visits, and a visit counts half as much for each month since the page was last opened.
