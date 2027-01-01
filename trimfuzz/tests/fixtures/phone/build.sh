#!/bin/sh
# Makes an app with the framework's own template, puts the shop in it, and builds it the way `trimfuzz discover` says:
#   sh build.sh flutter|react-native|expo|capacitor android|ios
#   sh build.sh flutter linux
# The app is in out/<framework>-shop. It needs Flutter or Node (24 for Capacitor), and the Android SDK in ANDROID_HOME or a Mac with Xcode.
set -eu
cd "$(dirname "$0")"
framework=$1
platform=$2
app=$PWD/out/$framework-shop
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

case $framework in
flutter)
    flutter create --empty --platforms "$platform" --org com.acme --project-name shop "$app"
    cp main.dart "$app/lib/main.dart"
    case $platform in
    android) set -- apk --target-platform android-x64 ;;
    ios) set -- ios --simulator ;;
    linux) set -- linux ;;
    esac
    (cd "$app" && flutter build "$@" --debug --dart-define=flutter.inspector.structuredErrors=false)
    ;;
react-native)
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
