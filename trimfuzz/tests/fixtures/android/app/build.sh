#!/bin/sh
# Builds out/planted.apk with the tools of the Android SDK in ANDROID_HOME, without Gradle.
set -eu
cd "$(dirname "$0")"
tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
android=$(ls "$ANDROID_HOME"/platforms/*/android.jar | sort -V | tail -1)
rm -rf out && mkdir -p out/classes
javac --release 11 -cp "$android" -d out/classes Main.java
"$tools/d8" --lib "$android" --min-api 24 --output out out/classes/com/acme/planted/*.class
"$tools/aapt2" link -I "$android" --manifest AndroidManifest.xml -o out/bare.apk
(cd out && zip -q bare.apk classes.dex)
"$tools/zipalign" -f 4 out/bare.apk out/planted.apk
keytool -genkeypair -keystore out/key -storepass planted -alias key -keyalg RSA -dname CN=planted -validity 30
"$tools/apksigner" sign --ks out/key --ks-pass pass:planted out/planted.apk
