#!/bin/sh
# Run from trimfuzz/ with an emulator on: finds the planted crash, replays it, and leaves the emulator as it was.
set -eu
trimfuzz() {
    target/debug/trimfuzz --config tests/fixtures/android/trimfuzz.toml "$@"
}
failed=0
trimfuzz fuzz --time 300 --json > found.json || failed=$?
cat found.json
test "$failed" = 1
grep "IllegalStateException at com.acme.planted.Main.pay" found.json
failed=0
trimfuzz replay planted || failed=$?
test "$failed" = 1
test "$(adb shell settings get global airplane_mode_on | tr -d '\r')" = 0
