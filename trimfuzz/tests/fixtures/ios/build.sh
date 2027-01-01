#!/bin/sh
# Builds Shop.swift for the simulator, once for each way to break: out/CRASH/Shop.app and so on.
set -eu
cd "$(dirname "$0")"
sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
for bug in CRASH EXCEPTION HANG NONE; do
    app=out/$bug/Shop.app
    mkdir -p "$app"
    xcrun swiftc -parse-as-library -Onone -g -D "$bug" -sdk "$sdk" -target "$(uname -m)-apple-ios17.0-simulator" Shop.swift -o "$app/Shop"
    cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.example.shop</string>
<key>CFBundleExecutable</key><string>Shop</string>
<key>CFBundleName</key><string>Shop</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSRequiresIPhoneOS</key><true/>
<key>MinimumOSVersion</key><string>17.0</string>
<key>UILaunchScreen</key><dict/>
<key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><false/></dict>
</dict></plist>
PLIST
    codesign --force --sign - "$app"
done
