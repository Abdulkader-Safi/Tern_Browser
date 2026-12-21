#!/bin/sh
# Builds Tern, puts it in an app bundle with Chromium, and starts it.
# Usage: ./run-mac.sh [--release] [--build-only] [--install]
# Without --release it is a build for development, with a profile of its own.
# --install puts the release build in Applications instead of starting it.
set -e
cd "$(dirname "$0")"
profile=debug flag= run=yes install=
for arg; do
    case $arg in
        --release) profile=release flag=--release ;;
        --build-only) run= ;;
        --install) run= install=yes profile=release flag=--release ;;
        *) echo "unknown option: $arg" >&2; exit 1 ;;
    esac
done
if [ -n "$install" ] && pgrep -f '^/Applications/Tern.app/Contents/MacOS/Tern' >/dev/null; then
    echo "Quit Tern first, so it can be replaced" >&2
    exit 1
fi
cargo build $flag

app=target/$profile/Tern.app
contents=$app/Contents
framework="Chromium Embedded Framework.framework"
mkdir -p "$contents/MacOS" "$contents/Frameworks" "$contents/Resources"

# plist <folder> <program> <bundle id> <extra keys>
plist() {
    cat > "$1/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>$2</string>
<key>CFBundleExecutable</key><string>$2</string>
<key>CFBundleIdentifier</key><string>$3</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>NSHighResolutionCapable</key><true/>
$4
</dict></plist>
PLIST
}

# Newest first, because an updated engine leaves the old download behind.
source=$(ls -td target/$profile/build/cef-dll-sys*/out/cef_*/"$framework" target/$profile/build/cef-dll-sys/*/out/cef_*/"$framework" 2>/dev/null | head -1)
[ -n "$source" ] || { echo "Chromium was not downloaded, run cargo clean and try again" >&2; exit 1; }
if [ "$(cat "$app.engine" 2>/dev/null)" != "$source" ]; then
    rm -rf "$contents/Frameworks/$framework"
    cp -Rc "$source" "$contents/Frameworks/"
    echo "$source" > "$app.engine"
fi

cp assets/app-icon.icns "$contents/Resources/Tern.icns"
plist "$contents" Tern app.tern.browser "<key>CFBundleIconFile</key><string>Tern</string>
<key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
<key>CFBundleURLTypes</key><array><dict><key>CFBundleURLName</key><string>Web address</string><key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array></dict></array>
<key>CFBundleDocumentTypes</key><array><dict><key>CFBundleTypeName</key><string>Web page</string><key>CFBundleTypeRole</key><string>Viewer</string><key>LSItemContentTypes</key><array><string>public.html</string><string>public.xhtml</string></array></dict></array>
<key>NSCameraUsageDescription</key><string>A site you allowed wants to use the camera.</string>
<key>NSMicrophoneUsageDescription</key><string>A site you allowed wants to use the microphone.</string>
<key>NSLocationUsageDescription</key><string>A site you allowed wants to know where you are.</string>"
rm -f "$contents/MacOS/Tern"
cp "target/$profile/tern" "$contents/MacOS/Tern"

for kind in "" " (GPU)" " (Renderer)" " (Plugin)" " (Alerts)"; do
    name="Tern Helper$kind"
    helper="$contents/Frameworks/$name.app/Contents"
    mkdir -p "$helper/MacOS"
    plist "$helper" "$name" app.tern.browser.helper "<key>LSUIElement</key><true/>"
    rm -f "$helper/MacOS/$name"
    cp "target/$profile/tern_helper" "$helper/MacOS/$name"
done

# macOS refuses to start a bundle without a valid signature. The keychain trusts an app by its
# signature, so "-" (a new one each build) makes it ask for the password after every build.
# A signing certificate keeps the signature the same: a Developer ID or an Apple Development one,
# or the one in TERN_SIGN_IDENTITY. Sharing the app needs a Developer ID and notarization.
identity=${TERN_SIGN_IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null | grep -m1 -E '"(Developer ID Application|Apple Development):' | awk '{print $2}')}
identity=${identity:--}
sign() { codesign --force --sign "$identity" "$@" 2>&1 | grep -v 'replacing existing signature' || true; }
codesign --verify "$contents/Frameworks/$framework" 2>/dev/null || sign --deep "$contents/Frameworks/$framework"
for helper in "$contents/Frameworks/"*.app; do sign "$helper"; done
sign "$app"
codesign --verify --strict "$app"

if [ -n "$install" ]; then
    # Beside the old one first, so a copy that fails leaves that one alone.
    rm -rf /Applications/Tern.app.new
    cp -Rc "$app" /Applications/Tern.app.new
    rm -rf /Applications/Tern.app
    mv /Applications/Tern.app.new /Applications/Tern.app
    echo "Tern is in Applications"
fi

[ -z "$run" ] || exec "$contents/MacOS/Tern"
