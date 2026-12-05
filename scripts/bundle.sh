#!/bin/sh
# Builds target/perch.app from the release binary. Launch at login (SMAppService) needs a bundle.
set -eu

cd "$(dirname "$0")/.."
cargo build --release

app=target/perch.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/perch "$app/Contents/MacOS/perch"
# Apache-2.0 and the MIT notice of the code ported from macmon travel with the binary.
cp LICENSE NOTICE "$app/Contents/Resources/"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>io.github.dec0iiyy.perch</string>
    <key>CFBundleName</key><string>perch</string>
    <key>CFBundleExecutable</key><string>perch</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

codesign --force --sign - "$app"
echo "built $app"
