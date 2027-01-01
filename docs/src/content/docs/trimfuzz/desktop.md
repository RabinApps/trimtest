---
title: "Desktop apps"
description: "Fuzz desktop apps on Linux and Windows, including Electron, with trimfuzz. Experimental."
head:
  - tag: title
    content: "Desktop apps | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

trimfuzz uses the app the way a screen reader does: it asks for the buttons, fields, menus and sliders in
its window, and presses or fills in one of them. It never moves the mouse or presses a key, so it cannot reach another
window. Tried on small GTK 3, Electron, Flutter and Tauri apps with planted bugs, GNOME Calculator (GTK 4) and Mousepad (GTK 3), and on
Windows and a Mac on a small app with planted bugs.

```toml
[[desktop]]
name = "shop"
command = ["build/shop"]
```

```sh
dbus-run-session -- xvfb-run -a trimfuzz fuzz shop --time 600
```

On Linux that gives the app a screen of its own. On Debian and Ubuntu it needs the packages `dbus`, `xvfb`, `xauth` and
`at-spi2-core`. Without `dbus-run-session` and `xvfb-run` the windows open on your own screen, as they
always do on Windows and a Mac. There, run `trimfuzz --allow-network fuzz shop --time 600`: trimfuzz cannot cut off the network.

On a Wayland desktop trimfuzz tells the app to use X11 whenever `DISPLAY` is set, so that it does not open there. For an app that
only knows Wayland, set `WAYLAND_DISPLAY`, `XDG_SESSION_TYPE`, and `GDK_BACKEND` or `QT_QPA_PLATFORM` in `env`.

| Key | Meaning |
|---|---|
| `name`, `command` | Required. The command must run for as long as the window is open |
| `folder` | A folder to copy as the app's folder, new for every session. Without it, the app runs in the folder of the config |
| `setup`, `env` | As for a command-line program. `setup` needs `folder` |
| `actions` | Steps in one session, 100 by default. Every session starts the app again |
| `avoid` | Elements to leave alone, as regular expressions for their name |
| `hang` | Seconds without an answer before the app counts as stuck, 10 by default |
| `ok_exit`, `fail_output` | As for a command-line program |

What counts as a failure: a crash, a Rust panic, an error in Python, Java, .NET, Dart, or JavaScript in an Electron or Tauri app, that nothing handled (also when the app
goes on after it), an app that is stuck, and too much memory (`memory_mb`).

- On a Mac, allow your terminal under System Settings, Privacy & Security, Accessibility. macOS 26 also wants Screen Recording.
  Name the program inside the app, as in `Shop.app/Contents/MacOS/Shop`. trimfuzz leaves the menu bar alone, because the
  menu that shuts down the Mac is there.
- **The app gets an empty home folder** for every session, so it does not see or change your settings. On a Mac, an app with the App
  Sandbox, which the templates of Flutter and react-native-macos switch on, keeps using its own folder in `~/Library/Containers`. On Windows
  that holds only for apps that look for their folders in the environment: many ask Windows itself, and use your real settings. Let an Electron app use the argument `--user-data-dir`. Anywhere, it can still change
  other files that you can. On Linux it can also talk to the services on the session bus, and `dbus-run-session` gives it a bus of its own.
- **A failure is a list of steps**, such as `press button "Pay"`. `replay` does them again, and `minimize` leaves out those that
  are not needed.
- It does one to six steps in a second, fewer when a window holds much, so give it time.
- It finds only what the app tells assistive technology. It cannot draw, drag, or press a shortcut.
- **Electron** apps need the arguments `--force-renderer-accessibility`, `--enable-logging=stderr` and `--remote-debugging-port=0`, which
  `trimfuzz discover` prints. An error in the main process is found when it ends the app, or when it is a promise that nothing handled. Electron shows others in a window of its own, which trimfuzz does not read.
  The last argument lets trimfuzz ask each page whether it still works. **Without it, a page that is stuck or that crashed is not
  noticed** as long as the main process goes on. Every page of the app counts, also a hidden one that works for longer than `hang`.
  With it, trimfuzz answers `alert` and `confirm` with OK, and while the app runs, other programs on your computer can control it too.
- An Electron page that waits for a dialog of the main process, or for an answer that never comes, is not called stuck. Neither is one that is stuck outside of JavaScript, such as in `execSync`. The session ends there.
- **Flutter** apps need the debug build that `trimfuzz discover` names. Any other build keeps errors out of the output. On Windows,
  Flutter lets assistive technology press things but not type, so fields stay empty.
- **React Native** apps need a release build. trimfuzz can only press what has `onAccessibilityTap`, the same function as
  `onPress`: without it, neither react-native-windows nor react-native-macos offers a view to assistive technology as something to press.
  - On a Mac, build with `RCT_NEW_ARCH_ENABLED=0`, for `pod install` too. With the new architecture, which is the only one in
    react-native-macos 0.83, no view can be pressed this way, and trimfuzz cannot use the app.
  - On Windows, a release build tells nobody about a JavaScript error, and the app stands still after it. Add a logger to the
    C++ file of the app, where it sets the other `settings`. trimfuzz then finds its lines with the `fail_output` that
    `trimfuzz discover` prints:

    ```cpp
    settings.NativeLogger([] (auto level, winrt::hstring const &message) {
      if (level < winrt::Microsoft::ReactNative::LogLevel::Error) return;
      auto text = winrt::to_string(message) + "\n";
      DWORD written;
      WriteFile(GetStdHandle(STD_ERROR_HANDLE), text.data(), static_cast<DWORD>(text.size()), &written, nullptr);
    });
    ```

    Build it to run without being installed: `npx react-native run-windows --release --no-launch --no-deploy --no-packager
    --msbuildprops WindowsPackageType=None,WindowsAppSDKSelfContained=true`. Then copy the folder `windows/<name>/Bundle` beside the program.

    An error that the app catches and gives to `console.error(error)` looks the same there, so trimfuzz reports it too. With a text
    before it, as in `console.error('Could not pay', error)`, it does not.
- Electron and Flutter are tried on Linux, Windows and a Mac, and React Native on Windows and a Mac, each with a small app with planted bugs.
- **Tauri** apps need nothing more on Linux. Panics are found, and so are errors in the page that nothing handled: trimfuzz asks the inspector of
  WebKitGTK for them, as it does for any app that shows a page with WebKitGTK. Tried with version 2.52. For a promise it does not say
  where the error was. While the app runs, other programs on your computer can use that inspector too. To switch it off, set
  `WEBKIT_INSPECTOR_HTTP_SERVER = ""` in `env`. **A page that is stuck is not noticed**: the session ends there.
- GTK 3 tells nothing while it waits for a dialog in `gtk_dialog_run` that a button opened, and neither does WinForms with a message box. The session ends there, and the
  result says how many did. trimfuzz then uses that button less often.
- On Windows, an app that is stuck for a while and then goes on can be taken for one that waits for a click.
- Windows ends an app that crashed while it handled a click or a key with `0xc0000005` at one time and `0xc000041d` at another.
  trimfuzz calls both `0xc0000005`, a bad memory access. A crash of another kind in a click or a key, such as a division by zero, can
  still have two names, and `minimize` or `replay` may then say that it is gone.
- An app that is stuck while it waits for an answer from the network is taken for one that waits for a click.
- Python code that logs an error it has handled, with its traceback, looks the same as one that nothing handled.
