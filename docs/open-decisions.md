# Open decisions

- Scope of the first version.
- iPhone app and the license. Apple's App Store terms add limits that GPLv3 does not allow. Whoever holds the copyright can still publish there, but code from other contributors needs their permission first.

# Decided

- License: GPLv3. This also covers Slint, which is free to use in GPLv3 apps.
- Desktop web engine: Chromium, through CEF. Pages are drawn off screen and shown inside the Slint window, so menus and panels can sit on top of them. The cost is that CEF cannot install Chrome Web Store extensions in this mode.
