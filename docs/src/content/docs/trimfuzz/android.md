---
title: "Android apps"
description: "Fuzz native, Flutter, React Native and Expo apps on an Android emulator with trimfuzz. Experimental."
head:
  - tag: title
    content: "Android apps | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

**This has only run on an emulator (Android 14), never on a physical device.** CI starts one, and finds and replays the
planted bugs of four small apps: a native one, and one each made with Flutter, React Native and Expo. The other tests use a
stand-in for the device. Support for Capacitor is new: it follows Capacitor's own code, and has not run on an emulator yet.
Expect rough edges with larger apps.

It installs nothing in your app. It lets [monkey](https://developer.android.com/studio/test/other-testing-tools/monkey), the
random tapper that is part of Android, loose on it, and reads what crashed. `trimfuzz discover` finds the apps in a
project that are native, Flutter, React Native, Expo or Capacitor.

```toml
[[android]]
name = "shop"
package = "com.example.shop"
apk = "app/build/outputs/apk/debug/app-debug.apk"
```

Start an emulator, build the app, and run `trimfuzz fuzz shop --time 600`. A minute is about three rounds.

| Key | Meaning |
|---|---|
| `name`, `package` | Required. `package` is the application id |
| `apk` | Installed before every run, over the version that is there. Without it, the app must be on the device already |
| `serial` | The device, as `adb devices` lists it. Needed when there are several emulators |
| `allow_physical` | `true` allows a real device. Random taps can call, buy, send and delete, so use one that holds nothing of value |
| `events` | Events in one round, 300 by default. Every round starts the app again |
| `throttle_ms` | The pause between events, 100 by default and at least 10 |
| `fresh` | `true` clears the app's data before every round, and with it a sign-in |

What counts as a failure: a Java or Kotlin exception, a JavaScript one in a React Native release build, a native crash, an
app that does not respond, and an error that nothing handled in Dart or in JavaScript in a web view. Failures are told apart
by the error and the first line of the app's own code.

- **It needs** `adb`, from the [Platform Tools](https://developer.android.com/tools/releases/platform-tools), and Android 11
  or newer. Older ones need `--allow-network`.
- **No network.** The device has a network of its own, which trimfuzz does not cut off with this computer's. So it switches
  on airplane mode, checks that the device is offline, and switches it off again. An app that needs its server can reach one
  on this computer through `adb reverse`, or run with `--allow-network`.
- **Not every failure repeats.** The same seed gives the same events, but the app may be somewhere else when they arrive. So
  trimfuzz tries each failure with up to three of the rounds that showed it, and keeps one that repeats. Without one it
  saves the failure and marks it. `replay` tries up to eight times. `minimize` does not work here.
- **It stays in the app** as far as monkey allows: other apps cannot open, the status bar is locked and no call keys are
  sent. This also blocks permission questions, so grant what the app needs first. The Back key can still lead to the home
  screen until the next start of the app.
- It types nothing except by tapping the on-screen keyboard, so sign in before you start. It cannot tell which screens it
  reached. The `[limits]` do not apply: the memory of an app is limited by Android.
- Build Flutter apps with `--debug --dart-define=flutter.inspector.structuredErrors=false`. Without the second part a debug
  build sends the errors that Flutter catches, such as those in a tap, to a debugger and not to the log, and trimfuzz finds
  only those in asynchronous code. Of these caught errors, Flutter says only for the first one after a start where it
  was, so a later one can be reported "at an unknown place".
- Build React Native apps for release, because a debug build shows an error on the screen instead of crashing.
- Build Capacitor apps for debugging, and leave `loggingBehavior` alone: a release build, or `none`, keeps the errors in the
  web view out of the log. The log names the file and the line, but no column, so leave the web app unminified, or errors in one
  long line look like one. An error that the app handles and logs with `console.error` does not count.
- In other web views, errors count when the app leaves the console to Android, which then logs them.
- Ctrl-C ends monkey and puts the settings back. If trimfuzz itself is killed, monkey goes on until its round is over, and
  airplane mode and the locked status bar stay: `adb shell cmd connectivity airplane-mode disable` and
  `adb shell cmd statusbar send-disable-flag none`.
