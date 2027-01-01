#!/bin/sh
# Run from trimfuzz/ with an emulator on, after build.sh: finds, names and replays the bugs of the app.
#   sh tests/fixtures/phone/on-emulator.sh flutter|react-native|expo|capacitor
set -eu
app=tests/fixtures/phone/out/$1-shop
case $1 in
flutter) bugs='Dart StateError at _ShopState._pay (package:shop/main.dart
Dart Bad state at _ShopState._send (package:shop/main.dart' ;;
capacitor) bugs='JavaScript TypeError at shop.js:8
JavaScript RangeError at shop.js:13' ;;
*) bugs='JavaScript TypeError at pay@' ;;
esac

# Whatever `discover` prints has to work as it is.
trimfuzz=$PWD/target/debug/trimfuzz
(cd "$app" && "$trimfuzz" discover) > out.toml
mv out.toml "$app/trimfuzz.toml"
cat "$app/trimfuzz.toml"
trimfuzz() {
    "$trimfuzz" --config "$app/trimfuzz.toml" "$@"
}
failed=0
trimfuzz fuzz com-acme-shop --time 240 --json > found.json || failed=$?
cat found.json
test "$failed" = 1 || { adb logcat -d -v threadtime | grep -iE "flutter|ReactNative|Capacitor|AndroidRuntime|monkey" | tail -150; exit 1; }
echo "$bugs" | while read -r bug; do
    grep -F "$bug" found.json || { echo "not found: $bug"; adb logcat -d -v threadtime | grep -iE "flutter|ReactNative|Capacitor|AndroidRuntime" | tail -100; exit 1; }
done
# The shop in the web view logs an error that it has handled.
if grep -F 'JavaScript SyntaxError' found.json; then echo "not a bug"; exit 1; fi
failed=0
trimfuzz replay com-acme-shop || failed=$?
test "$failed" = 1
