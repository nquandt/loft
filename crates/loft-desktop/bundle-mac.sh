#!/bin/sh
# Builds loft.app for this kind of Mac and puts it, zipped too, into target/mac.
#   crates/loft-desktop/bundle-mac.sh
# LOFT_SITE is built in if it is set (see src/client.rs).
# The app is signed only for this computer. Another Mac asks once: System Settings, Privacy &
# Security, Open Anyway. That ends with an Apple developer certificate.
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
  <key>CFBundleShortVersionString</key><string>0.1</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>loft connects directly to your other devices and friends on the same network.</string>
</dict></plist>
PLIST
codesign --force --sign - "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" "$out/loft-mac.zip"
du -sh "$app" "$out/loft-mac.zip"
