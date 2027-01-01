#!/bin/sh
# Run from trimfuzz/ with an emulator on, after build.sh: finds, names and replays the bugs of the app.
#   sh tests/fixtures/phone/on-emulator.sh flutter|react-native|expo
set -eu
app=tests/fixtures/phone/out/$1-shop
case $1 in
flutter) bugs='Dart StateError at _ShopState._pay (package:shop/main.dart
Dart Bad state at _ShopState._send (package:shop/main.dart' ;;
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
# Temporary: what the app logs for plain taps on its middle button.
probe() {
    adb logcat -c
    adb shell am force-stop com.acme.shop
    adb shell am start -W -n com.acme.shop/.MainActivity
    sleep 8
    adb shell wm size
    adb shell dumpsys window | grep mCurrentFocus
    for y in 850 850 850 850 1500 1500 1500; do adb shell input tap 200 $y; sleep 1; done
    adb logcat -d -v threadtime | grep -vE "chatty" | tail -120
}
failed=0
trimfuzz fuzz com-acme-shop --time 240 --json > found.json || failed=$?
cat found.json
test "$failed" = 1 || { adb logcat -d -v threadtime | grep -iE "flutter|ReactNative|AndroidRuntime|monkey" | tail -150; exit 1; }
echo "$bugs" | while read -r bug; do
    grep -F "$bug" found.json || { echo "not found: $bug"; adb logcat -d -v threadtime | grep -iE "flutter|ReactNative|AndroidRuntime" | tail -100; probe; exit 1; }
done
failed=0
trimfuzz replay com-acme-shop || failed=$?
test "$failed" = 1
