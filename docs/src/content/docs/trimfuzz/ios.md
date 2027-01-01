---
title: "iOS apps"
description: "Fuzz native, Flutter, React Native and Expo apps in the iOS simulator with trimfuzz. Experimental."
head:
  - tag: title
    content: "iOS apps | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

**This has only run on a simulator.** In CI it finds and replays planted bugs in small SwiftUI, Flutter, React Native and
Expo apps. Support for Capacitor is new: it follows Capacitor's own code, and has not run on a simulator yet. It cannot use a
physical device. Expect rough edges.

It needs a Mac with Xcode, and installs nothing in your app. It builds a UI test of its own, which Apple's
[XCUITest](https://developer.apple.com/documentation/xcuiautomation) lets tap, type and swipe in any app, and reads the
crash reports that macOS writes. `trimfuzz discover` finds the apps in a project that are native, Flutter, React Native, Expo
or Capacitor.

```toml
[[ios]]
name = "shop"
bundle_id = "com.example.shop"
app = "build/Build/Products/Debug-iphonesimulator/Shop.app"
```

Build the app for the simulator, start one with `xcrun simctl boot "iPhone 17"`, and run
`trimfuzz --allow-network fuzz shop --time 600`.

| Key | Meaning |
|---|---|
| `name`, `bundle_id` | Required |
| `app` | The `.app` folder, installed before every run. Without it, the app must be on the simulator already |
| `simulator` | Its name or id. Needed when several run |
| `actions` | Steps in one session, 100 by default. Every session starts the app again |
| `fresh` | `true` installs the app anew before every session, and with that forgets a sign-in |
| `avoid` | Elements that it must not tap, as regular expressions for their text |
| `hang` | Seconds without an answer before it looks whether the app is stuck, 10 by default |

What counts as a failure: an exception or a Swift runtime error that ends the app, a JavaScript error in a React Native
release build, a native crash, an app that ends without a report, a main thread that is stuck, and an error that nothing
handled in Dart or in the web view of a Capacitor app.

- **The network stays on.** trimfuzz cannot cut it off on a Mac, so it asks for `--allow-network`. Let the app talk to a test
  server, not to the real one.
- **A failure is a list of steps**, such as `tap button "Pay"`. `replay` does them again, finding each element by its type
  and text, and `minimize` leaves out those that are not needed. Every try starts the app again, which takes about 20
  seconds, or a minute when it crashes, because macOS is slow to write the report. So give `minimize` time. Not every failure repeats: one that did not is saved and marked.
- It finds elements through accessibility, so it cannot tap what has no label there, as in many games. XCUITest itself
  answers questions for permission.
- Build Flutter, React Native and Capacitor apps as for Android, with the same options.
- On a slow Mac one step can take three seconds, and up to 20 on a very busy one, so give it ten minutes or more. Trying a
  failure again can go on after `--time` is over, for up to 30 seconds a step. A `replay` that runs out of that time says so,
  and ends with 2.
- In a Capacitor app, a promise that is rejected and not handled is not seen on iOS: Capacitor prints only errors that were
  thrown. In web views of other apps, an error in JavaScript is not seen unless it ends the app.
- If trimfuzz itself is killed, the test may go on until its session is over.
