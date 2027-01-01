#!/bin/sh
# Runs the iOS engine on the simulator that is booted: it must find, replay and shorten the crash of the shop, and find the
# exception and the hang. The app without a bug must have no failure. For CI, and for any Mac with Xcode. Arguments name
# the parts to run: crash, exception, hang and none.
set -eu
cd "$(dirname "$0")"
trimfuzz=${TRIMFUZZ:-../../../target/debug/trimfuzz}
[ -d out ] || sh build.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

config() {
    mkdir -p "$work/$1"
    cat > "$work/$1/trimfuzz.toml" <<TOML
[[ios]]
name = "shop"
bundle_id = "com.example.shop"
app = "$PWD/out/$1/Shop.app"
actions = 40
avoid = ["^Delete"]
TOML
}

# Runs trimfuzz, and fails unless it ends with this code.
expect() {
    code=$1 bug=$2
    shift 2
    got=0
    "$trimfuzz" --config "$work/$bug/trimfuzz.toml" --allow-network "$@" > "$work/out" 2>&1 || got=$?
    cat "$work/out"
    [ "$got" = "$code" ] || { echo "trimfuzz $* on $bug ended with $got instead of $code"; exit 1; }
}

says() {
    grep -q -e "$1" "$work/out" || { echo "it does not say: $1"; exit 1; }
}

crash() {
    config CRASH
    expect 1 CRASH fuzz --seed 1 --time 150
    says 'Fatal error: Index out of range at pay'
    expect 1 CRASH replay shop
    saved=$(ls "$work/CRASH/.trimfuzz/shop/failures" | head -1)
    input=$work/CRASH/.trimfuzz/shop/failures/$saved/input
    before=$(wc -l < "$input")
    expect 0 CRASH minimize shop "$saved" --time 400
    cat "$input"
    [ "$(wc -l < "$input")" -lt "$before" ] || [ "$before" -le 3 ] || { echo "it is not shorter"; exit 1; }
    # The same steps in the app without the bug.
    config NONE
    mkdir -p "$work/NONE/.trimfuzz/shop"
    cp -R "$work/CRASH/.trimfuzz/shop/failures" "$work/NONE/.trimfuzz/shop/"
    expect 0 NONE replay shop
    says 'no failure'
}

exception() {
    config EXCEPTION
    expect 1 EXCEPTION fuzz --seed 1 --time 150
    says 'NSRangeException at pay'
    # The app does the same every time.
    if grep -q 'did not repeat' "$work/out"; then exit 1; fi
}

hang() {
    config HANG
    expect 1 HANG fuzz --seed 1 --time 150
    says 'not responding at pay'
}

none() {
    config NONE
    expect 0 NONE fuzz --seed 1 --time 100
}

for what in ${*:-crash exception hang none}; do "$what"; done
echo "the iOS engine works on this simulator"
