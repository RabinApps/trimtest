#!/bin/sh
# Makes an app with the framework's own template, puts the shop in it, and builds it the way `trimfuzz discover` says:
#   sh build.sh flutter|react-native|expo
# The app is in out/<framework>-shop. It needs Flutter or Node, and the Android SDK in ANDROID_HOME.
set -eu
cd "$(dirname "$0")"
framework=$1
app=$PWD/out/$framework-shop
rm -rf "$app"
mkdir -p out
export CI=1 EXPO_NO_TELEMETRY=1

# The emulator has no other kind of processor, and building for the rest takes most of the time.
gradle() {
    (cd "$app/android" && ./gradlew --no-daemon -q assembleRelease -PreactNativeArchitectures=x86_64)
}

case $framework in
flutter)
    flutter create --empty --platforms android --org com.acme --project-name shop "$app"
    cp main.dart "$app/lib/main.dart"
    (cd "$app" && flutter build apk --debug --dart-define=flutter.inspector.structuredErrors=false --target-platform android-x64)
    ;;
react-native)
    npx --yes @react-native-community/cli@21.1.2 init Shop --version 0.89.1 --package-name com.acme.shop \
        --directory "$app" --skip-git-init --install-pods false
    rm "$app/App.tsx"
    cp App.js "$app/App.js"
    gradle
    ;;
expo)
    npx --yes create-expo-app@5.0.0 "$app" --template expo-template-blank@58.0.41
    cp App.js "$app/App.js"
    node -e '
        const fs = require("fs"), file = process.argv[1], config = JSON.parse(fs.readFileSync(file));
        config.expo.android.package = "com.acme.shop";
        fs.writeFileSync(file, JSON.stringify(config));' "$app/app.json"
    (cd "$app" && npx expo prebuild -p android)
    gradle
    ;;
*)
    echo "there is no app for $framework" >&2
    exit 2
    ;;
esac
