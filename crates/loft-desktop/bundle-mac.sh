#!/bin/sh
# Builds loft.app for this kind of Mac and puts it, packed too, into target/mac.
#   crates/loft-desktop/bundle-mac.sh
# LOFT_SITE is built in if it is set (see src/client.rs).
# LOFT_RELEASE makes it a release with that version, which looks for newer ones.
# The app has no Apple developer certificate. A Mac asks about it only if a browser downloaded it.
# Its fixed requirement lets the next version read the key in the Keychain without a question. Any
# other app of this person could claim the same name, until loft has a certificate.
set -eu
cd "$(dirname "$0")/../.."
target=${CARGO_TARGET_DIR:-target}
out=target/mac
app=$out/loft.app
export MACOSX_DEPLOYMENT_TARGET=12.0
LOFT_VERSION="$(date -u +%F)-$(git rev-parse --short=6 HEAD)"
export LOFT_VERSION
cargo build --release -p loft-desktop --no-default-features
rm -rf "$out"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out/loft.iconset"
cp "$target/release/loft" "$app/Contents/MacOS/loft"
strip -x "$app/Contents/MacOS/loft"
for size in 16 32 128 256 512; do
  sips -z $size $size crates/loft-desktop/icon-mac.png --out "$out/loft.iconset/icon_${size}x$size.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double crates/loft-desktop/icon-mac.png --out "$out/loft.iconset/icon_${size}x$size@2x.png" >/dev/null
done
iconutil -c icns "$out/loft.iconset" -o "$app/Contents/Resources/loft.icns"
rm -r "$out/loft.iconset"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>loft</string>
  <key>CFBundleDisplayName</key><string>loft</string>
  <key>CFBundleIdentifier</key><string>dev.femur.loft</string>
  <key>CFBundleExecutable</key><string>loft</string>
  <key>CFBundleIconFile</key><string>loft</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${LOFT_RELEASE:-0.0.0}</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Your friends hear you when you call each other.</string>
  <key>NSLocalNetworkUsageDescription</key><string>loft connects directly to your other devices and friends on the same network.</string>
</dict></plist>
PLIST
codesign --force --sign - --requirements '=designated => identifier "dev.femur.loft"' "$app"
codesign --verify --strict "$app"
# Without the Mac's own extra files, which other unpackers take for a second thing in the archive.
COPYFILE_DISABLE=1 tar -czf "$out/loft-mac-$(uname -m | sed s/x86_64/x64/).tar.gz" --no-xattrs -C "$out" loft.app
du -sh "$app" "$out"/*.tar.gz
