#!/bin/sh
# Run from trimfuzz/ on a Mac with a simulator on, after build.sh: finds, names and replays the bugs of the app.
#   sh tests/fixtures/phone/on-simulator.sh flutter|react-native|expo|capacitor
set -eu
app=tests/fixtures/phone/out/$1-shop
case $1 in
flutter) bugs='Dart StateError at _ShopState._pay (package:shop/main.dart
Dart Bad state at _ShopState._send (package:shop/main.dart' ;;
# Capacitor says nothing about the other bug, a promise that was rejected.
capacitor) bugs='JavaScript TypeError at shop.js:8:' ;;
*) bugs='JavaScript TypeError at pay@' ;;
esac

# Whatever `discover` prints has to work as it is.
trimfuzz=$PWD/target/debug/trimfuzz
(cd "$app" && "$trimfuzz" discover) > out.toml
mv out.toml "$app/trimfuzz.toml"
cat "$app/trimfuzz.toml"
trimfuzz() {
    "$trimfuzz" --config "$app/trimfuzz.toml" --allow-network "$@"
}
failed=0
trimfuzz fuzz com-acme-shop-ios --time 400 --json > found.json || failed=$?
cat found.json
test "$failed" = 1
echo "$bugs" | while read -r bug; do
    grep -F "$bug" found.json || { echo "not found: $bug"; exit 1; }
done
# The shop in the web view logs an error that it has handled.
if grep -F 'JavaScript SyntaxError' found.json; then echo "not a bug"; exit 1; fi
# It read all that the app wrote.
if grep -F 'may have gone unseen' found.json; then exit 1; fi
failed=0
trimfuzz replay com-acme-shop-ios || failed=$?
test "$failed" = 1
