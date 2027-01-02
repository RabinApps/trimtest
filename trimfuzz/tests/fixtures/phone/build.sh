#!/bin/sh
# Makes an app with the framework's own template, puts the shop in it, and builds it the way `trimfuzz discover` says:
#   sh build.sh flutter|react-native|expo|capacitor android|ios
#   sh build.sh flutter linux|windows|macos
#   sh build.sh react-native windows|macos
#   sh build.sh electron linux|windows|macos
# The app is in out/<framework>-shop. It needs Flutter or Node (24 for Capacitor), and the Android SDK in ANDROID_HOME, a Mac with Xcode, or
# Visual Studio on Windows, where it runs in the shell of Git.
set -eu
cd "$(dirname "$0")"
framework=$1
platform=$2
app=$PWD/out/$framework-shop
# Programs of Windows do not know the paths of Git's shell.
if [ "$platform" = windows ]; then app=$(pwd -W)/out/$framework-shop; fi
rm -rf "$app"
mkdir -p out
export CI=1 EXPO_NO_TELEMETRY=1

# The emulator has no other kind of processor, and building for the rest takes most of the time.
gradle() {
    (cd "$app/android" && ./gradlew --no-daemon -q assembleRelease -PreactNativeArchitectures=x86_64)
}

# For the simulator. The project is called like the one workspace that CocoaPods made.
xcode() {
    (cd "$app" && name=$(basename ios/*.xcworkspace .xcworkspace) &&
        xcodebuild -workspace "ios/$name.xcworkspace" -scheme "$name" -configuration Release -sdk iphonesimulator \
            -derivedDataPath ios/build ARCHS="$(uname -m)" -quiet build)
}

# React Native for the desktop comes in packages of its own, each for one version of React Native. The project is called after
# `name` in package.json, which has to be the name that index.js registers, so there is no --package-name.
desktop() {
    npx --yes @react-native-community/cli@20.0.0 init Shop --version "$1" --directory "$app" --skip-git-init --install-pods false
    rm "$app/App.tsx"
    cp App.js "$app/App.js"
}

# 0.81 is the last version of react-native-macos that can build without the new architecture, and with it no view has an
# action for assistive technology, so nothing could be pressed.
react_native_macos() {
    desktop 0.81.6
    (cd "$app" && npx --yes react-native-macos-init@2.1.3 --version 0.81.13 --overwrite &&
        cd macos && RCT_NEW_ARCH_ENABLED=0 pod install &&
        RCT_NEW_ARCH_ENABLED=0 xcodebuild -workspace Shop.xcworkspace -scheme Shop-macOS -configuration Release \
            -derivedDataPath build ARCHS="$(uname -m)" -quiet build)
}

# The app runs as a plain program, not as an installed package, and then the script of the app has to be beside it.
react_native_windows() {
    desktop 0.85.3
    (cd "$app" && npm install --no-audit --no-fund react-native-windows@0.85.4 &&
        npx react-native init-windows --overwrite --no-telemetry)
    node log-errors.js "$app/windows/Shop/Shop.cpp"
    # The template names an older SDK than the newest, which may be the only one there is.
    sdk=$(ls '/c/Program Files (x86)/Windows Kits/10/Include' | grep '^10\.' | sort -V | tail -1)
    (cd "$app" && npx react-native run-windows --release --arch x64 --no-launch --no-deploy --no-packager --no-telemetry --logging \
        --msbuildprops WindowsPackageType=None,WindowsAppSDKSelfContained=true,WindowsTargetPlatformVersion="$sdk")
    cp -R "$app/windows/Shop/Bundle" "$app/windows/x64/Release/"
}

case $framework in
electron)
    cp -R ../desktop/electron "$app"
    (cd "$app" && npm install --ignore-scripts --no-audit --no-fund && node node_modules/electron/install.js)
    ;;
flutter)
    flutter create --empty --platforms "$platform" --org com.acme --project-name shop "$app"
    cp main.dart "$app/lib/main.dart"
    case $platform in
    android) set -- apk --target-platform android-x64 ;;
    ios) set -- ios --simulator ;;
    *) set -- "$platform" ;;
    esac
    (cd "$app" && flutter build "$@" --debug --dart-define=flutter.inspector.structuredErrors=false)
    ;;
react-native)
    case $platform in
    macos | windows)
        "react_native_$platform"
        exit
        ;;
    esac
    npx --yes @react-native-community/cli@21.1.2 init Shop --version 0.89.1 --package-name com.acme.shop \
        --directory "$app" --skip-git-init --install-pods false
    rm "$app/App.tsx"
    cp App.js "$app/App.js"
    case $platform in
    android) gradle ;;
    ios) (cd "$app/ios" && pod install) && xcode ;;
    esac
    ;;
expo)
    npx --yes create-expo-app@5.0.0 "$app" --template expo-template-blank@58.0.41
    cp App.js "$app/App.js"
    node -e '
        const fs = require("fs"), file = process.argv[1], config = JSON.parse(fs.readFileSync(file));
        config.expo.android.package = config.expo.ios.bundleIdentifier = "com.acme.shop";
        fs.writeFileSync(file, JSON.stringify(config));' "$app/app.json"
    (cd "$app" && npx expo prebuild -p "$platform")
    case $platform in
    android) gradle ;;
    ios) xcode ;;
    esac
    ;;
capacitor)
    mkdir -p "$app/www"
    cp shop.html "$app/www/index.html"
    cp shop.js "$app/www/shop.js"
    echo '{ "name": "shop", "version": "1.0.0", "private": true }' > "$app/package.json"
    echo '{ "appId": "com.acme.shop", "appName": "Shop", "webDir": "www" }' > "$app/capacitor.config.json"
    cd "$app"
    npm install --save-exact "@capacitor/cli@9.2.1" "@capacitor/core@9.2.1" "@capacitor/$platform@9.2.1"
    npx cap add "$platform"
    case $platform in
    android) (cd android && ./gradlew --no-daemon -q assembleDebug) ;;
    ios)
        xcodebuild -project ios/App/App.xcodeproj -scheme App -configuration Debug -sdk iphonesimulator \
            -derivedDataPath ios/App/build ARCHS="$(uname -m)" -quiet build
        ;;
    esac
    ;;
*)
    echo "there is no app for $framework" >&2
    exit 2
    ;;
esac
