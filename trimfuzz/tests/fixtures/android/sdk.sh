#!/bin/sh
# Downloads what the emulator needs in CI: sh sdk.sh <api level>. These are the packages that the action
# reactivecircus/android-emulator-runner installs. It tries each download only once, and the one of the system image, more
# than a gigabyte, sometimes breaks off. What is already here it does not download.
set -eu
image="system-images;android-$1;google_apis;x86_64"
sdkmanager="$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager"
pause=${PAUSE:-10}
yes | "$sdkmanager" --licenses > /dev/null || true
for try in 1 2 3 4 5; do
    # The folder counts as well: a download that breaks off can leave the rest installed.
    if "$sdkmanager" --install "build-tools;37.0.0" platform-tools "platforms;android-$1" emulator "$image" > /dev/null &&
        test -f "$ANDROID_HOME/$(echo "$image" | tr ';' '/')/system.img"; then
        exit 0
    fi
    echo "try $try of 5 to download the Android emulator failed"
    test "$try" = 5 || sleep $((pause * try))
done
exit 1
