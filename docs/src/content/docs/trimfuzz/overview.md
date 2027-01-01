---
title: trimfuzz
description: trimfuzz finds crashes, hangs and runaway memory in programs, APIs, databases, websites, and mobile and desktop apps, from one config file.
head:
  - tag: title
    content: "trimfuzz: one fuzzing tool for programs, APIs, websites and apps"
---

trimfuzz is a separate tool in the trimtest repository. trimtest picks which of your tests to run. trimfuzz looks for
bugs that no test covers: it sends a program varied and broken input, or presses the buttons of an app at random. It
saves what made it fail, and gives you a command to run each failure again.

Every project needs only one file, `trimfuzz.toml`, whatever it is made with.

:::caution
trimfuzz is not published as a package yet, so you install it from source. Mobile and desktop apps are experimental. Use
it only on software that you own or may test, and never with real accounts or data: it presses every button it finds.
:::

## What it can fuzz

| Your project | Table in `trimfuzz.toml` | Where it has been tried |
|---|---|---|
| [A command-line program](/trimfuzz/config/) | `[[target]]` | Linux, macOS, Windows |
| [Rust fuzz targets](/trimfuzz/cargo-fuzz/) | `[[cargo_fuzz]]` | Linux |
| [A REST or GraphQL API](/trimfuzz/apis/) | `[[api]]` | Linux |
| [A Postgres, Supabase or SQLite schema](/trimfuzz/databases/) | `[[sql]]` | Linux. SQLite also on macOS and Windows |
| [A website](/trimfuzz/websites/) | `[[website]]` | Linux, in Chromium |
| [An Android app](/trimfuzz/android/) | `[[android]]` | Emulator with Android 14 |
| [An iOS app](/trimfuzz/ios/) | `[[ios]]` | Simulator, on a Mac |
| [A desktop app](/trimfuzz/desktop/) | `[[desktop]]` | Linux, Windows and macOS |

## Install

You need [Rust](https://rustup.rs). `<commit>` is a commit of the
[trimtest repository](https://github.com/RabinApps/trimtest/commits/develop/):

```bash
cargo install --git https://github.com/RabinApps/trimtest --rev <commit> --locked trimfuzz
```

Add `--features desktop` to fuzz desktop apps. On Linux that also needs `libxkbcommon-dev` (its name on Debian and Ubuntu).

## First run

1. Let trimfuzz look at your project. It prints config for what it finds, with a comment about what to build first:

   ```bash
   trimfuzz discover                           # looks for projects of every kind in this folder
   trimfuzz discover ./target/release/mytool   # reads the --help of one program instead
   ```

2. Save what it printed as `trimfuzz.toml`, and read it. Set what it must leave alone, such as `avoid = ["delete"]` for a
   website or an iOS or desktop app.

3. Run it. On macOS and Windows, add `--allow-network`, because trimfuzz cannot cut off the network there. Give a mobile or
   desktop app ten minutes or more:

   ```bash
   trimfuzz fuzz --time 60
   ```

4. Run a failure again, make its input smaller, and write a report. Use the names that `fuzz` printed. `minimize` does not
   work for APIs and Android apps:

   ```bash
   trimfuzz replay mytool-args hang-95e8a120
   trimfuzz minimize mytool-args hang-95e8a120
   trimfuzz report --format html > report.html   # also text, json and sarif
   ```

`fuzz` and `replay` exit with 0 when nothing failed, 1 when something did, and 2 when trimfuzz itself could not go on.
Everything is kept in `.trimfuzz/` beside the config, which git ignores. It can hold what your program printed.

## Steps for each framework

`trimfuzz discover` finds these projects, except where the table says otherwise, and prints the build command for
yours. The build matters: with the wrong one, the framework hides its errors from trimfuzz.

| Made with | Android | iOS simulator | Desktop |
|---|---|---|---|
| Native | Yes | Yes | Linux, Windows and macOS, without `discover` |
| [Flutter](#flutter) | Yes | Yes | Linux, Windows, macOS |
| [React Native](#react-native) | Yes | Yes | Windows, macOS |
| [Expo](#expo) | Yes | Yes | Does not apply |
| [Capacitor](#capacitor) | Yes | Yes | Does not apply |
| [Electron](#electron) | Does not apply | Does not apply | Linux, Windows, macOS |
| Tauri | Not tried | Not tried | Linux, without `discover` |

For Android, start an emulator first. For iOS, start a simulator on a Mac with Xcode, for example with
`xcrun simctl boot "iPhone 17"`.

### Flutter

Build a debug version with its errors going to the log:

```bash
flutter build apk --debug --dart-define=flutter.inspector.structuredErrors=false               # Android
flutter build ios --simulator --debug --dart-define=flutter.inspector.structuredErrors=false   # iOS
flutter build linux --debug --dart-define=flutter.inspector.structuredErrors=false             # Or windows, or macos
```

Without the last option a debug build hides the errors that Flutter catches itself, such as those in a tap.

### React Native

Build for release. A debug build shows an error on the screen instead of crashing, and needs a development server.

```bash
cd android && ./gradlew assembleRelease   # Android
```

For iOS, run `pod install` in `ios`, and then the `xcodebuild` command that `trimfuzz discover` prints. It builds for
release and for the simulator.

On Windows and macOS the app itself needs small changes before trimfuzz can press its buttons and see its errors. They are
under [desktop apps](/trimfuzz/desktop/).

### Expo

Write the native project first, and then build it as for React Native:

```bash
npx expo prebuild -p android && cd android && ./gradlew assembleRelease   # Android
npx expo prebuild -p ios                                                  # iOS, then run `trimfuzz discover`
```

The app needs an `android.package` and an `ios.bundleIdentifier` in `app.json`.

### Capacitor

Build the web app, copy it into the native project, and build that for debugging:

```bash
npx cap sync android && cd android && ./gradlew assembleDebug   # Android
npx cap sync ios                                                # iOS, then run the command that `trimfuzz discover` prints
```

A release build keeps the errors in the web view to itself, and so does `loggingBehavior: 'none'` in the config of Capacitor.
Leave the web app unminified, so that errors in different places have different lines.

### Electron

Start the app with three options, which `trimfuzz discover` adds. Without them trimfuzz sees neither its window, nor its errors, nor a
page that is stuck or that crashed:

```toml
[[desktop]]
name = "shop"
command = ["./node_modules/electron/dist/electron", ".", "--force-renderer-accessibility", "--enable-logging=stderr", "--remote-debugging-port=0"]
```

The program is `electron.exe` on Windows, and `Electron.app/Contents/MacOS/Electron` on a Mac. `trimfuzz discover` prints the right one.

If Electron says that its sandbox cannot start, as it does in many containers, add `--no-sandbox` too.

On Linux, give the app a screen of its own. That needs [a few packages](/trimfuzz/desktop/):

```bash
dbus-run-session -- xvfb-run -a trimfuzz fuzz shop --time 600
```

## What to know first

- **It really does things.** It deletes, sends and buys whatever the app lets it. Use a test account, a test database and
  test keys.
- **It is not a jail.** Programs run in temporary folders, but can still change any file that you can.
- **It works at random.** No failure is no proof that there is no bug.
- **Not every failure repeats**, above all on phones, where timing matters. trimfuzz marks the ones that did not.
- It does not work on a physical iPhone, and a physical Android device needs `allow_physical = true`. It has never been
  tried on one.
- On iOS, an error in JavaScript inside a web view is found only in Capacitor apps, and only when it was thrown: a promise that
  is rejected and not handled is not.

Each page lists the limits of its kind, and [safety and limits](/trimfuzz/limits/) has those of all.
