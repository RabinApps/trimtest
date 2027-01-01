# trimfuzz

Finds crashes, hangs and runaway memory in your own programs. It sends them varied and broken input, saves what makes
them fail, and gives you a command to run each failure again.

One tool for every repository: a repository needs only a `trimfuzz.toml`. It can hold targets of these kinds:

| Table | Fuzzes | With |
|---|---|---|
| `[[target]]` | A command-line program: its input, files, arguments and environment | trimfuzz itself |
| [`[[cargo_fuzz]]`](#projects-with-cargo-fuzz-targets) | The fuzz targets that a Rust project already has | libFuzzer |
| [`[[api]]`](#apis) | A server with an OpenAPI or GraphQL description, or recorded traffic | Schemathesis |
| [`[[sql]]`](#databases) | The tables, functions, triggers and access rules of a Postgres or SQLite schema | trimfuzz itself |
| [`[[website]]`](#websites) | A site, by clicking and typing in Chromium | Bombadil |
| [`[[android]]`](#android-apps-experimental) | An Android app. Experimental, and only tried on an emulator | monkey |
| [`[[ios]]`](#ios-apps-experimental) | An iOS app, in the simulator of a Mac. Experimental | XCUITest |
| [`[[desktop]]`](#desktop-apps-experimental) | A desktop app on Linux, Windows or a Mac. Experimental | trimfuzz itself, through xa11y |

It is not published. Use it only on software that you own or may test.

## Install

```sh
cargo install --git https://github.com/RabinApps/trimtest --rev <commit> --locked trimfuzz
```

Add `--features desktop` to fuzz desktop apps. On Linux that needs one more library: `libxkbcommon-dev` on Debian and Ubuntu.

## Use

```sh
trimfuzz discover                           # looks for projects of every kind here, and prints config for them
trimfuzz discover ./target/release/mytool   # reads the --help of one program instead
trimfuzz fuzz --time 60                     # every target, 60 seconds each
trimfuzz replay mytool-args hang-95e8a120   # run one failure again
trimfuzz minimize mytool-args hang-95e8a120 # make its input smaller
trimfuzz report --format html > report.html  # every saved failure. Also text, json and sarif
```

`fuzz` exits with 0 when nothing failed, 1 when something did, and 2 when trimfuzz itself could not go on. `replay` does the
same, and without a failure's name it runs all those of the target. A target that cannot run does not stop the others. Everything is kept in `.trimfuzz/` beside the config.

## trimfuzz.toml

```toml
[limits]                 # these are the defaults
timeout = 10             # seconds until a run counts as a hang
memory_mb = 2048
runs_per_second = 500
max_input = 262144       # bytes

[[target]]
name = "convert"
command = ["target/release/mytool", "convert", "{input}"]
input = "file"
seeds = ["examples/*.csv"]
```

A path in it is relative to the config file. Each `[[target]]` can have:

| Key | Meaning |
|---|---|
| `name`, `command` | Required. `{input}` in the command stands for the input file or the arguments |
| `input` | Required. `stdin`, `file`, `args` (one argument for each line) or `env` |
| `file` | Where the input file goes, in the program's folder. For `file` |
| `variable` | The environment variable. For `env` |
| `seeds` | Example inputs, as globs. They matter more than anything else here |
| `dictionary` | Words that mean something to the program |
| `folder` | A folder to run in. The program gets a temporary copy |
| `setup` | Commands that prepare that copy, as lists of words |
| `fresh` | `true` gives every run a new copy. Slower |
| `env` | Environment variables to set |
| `ok_exit` | Exit codes that are fine. Any other is then a failure |
| `fail_output` | Regular expressions for output that means a failure |
| `limits` | Limits that differ from the general ones |

## What counts as a failure

- A crash: a signal, or an exception on Windows.
- An error the program did not handle: a panic in Rust or Go, or an uncaught exception in Python, JavaScript or Java.
- A report from a sanitizer, such as AddressSanitizer.
- A hang, or too much memory. These are run again alone first, because a busy computer can look the same.
- What `ok_exit` and `fail_output` say. An error message and an ordinary exit code are not failures by themselves.

## Projects with cargo-fuzz targets

trimfuzz runs the fuzz targets that a Rust project already has. libFuzzer, inside each target, sees which code an input
reaches, so this looks deeper than running a program. `trimfuzz discover` without a program finds the fuzz crates.

```toml
[[cargo_fuzz]]
name = "parsers"
folder = "fuzz"
seeds = ["fuzz/seeds/{target}/*"]
```

Each fuzz target becomes a target of its own: `trimfuzz fuzz parsers` runs them all, and `trimfuzz fuzz parsers-json` runs
the one called `json`. It needs a nightly Rust and cargo-fuzz (tested with 0.13.2):

```sh
rustup toolchain install nightly
cargo install cargo-fuzz --version 0.13.2 --locked
```

| Key | Meaning |
|---|---|
| `name` | Required. The start of each target's name |
| `folder` | The folder of the fuzz crate, `fuzz` when not given |
| `targets` | The fuzz targets to run. All in the crate's `[[bin]]` tables when not given |
| `toolchain` | `nightly` when not given. Name a date, such as `nightly-2026-06-01`, for the same compiler every time |
| `sanitizer` | `address`, or `none`, which is faster and sees fewer bugs |
| `features` | Cargo features of the fuzz crate |
| `seeds` | Example inputs, as globs. `{target}` stands for the name of the fuzz target |
| `dictionary` | A dictionary file in libFuzzer's format. It can hold `{target}` too |
| `limits` | `timeout` (in whole seconds), `memory_mb` and `max_input` that differ from the general ones |

- libFuzzer ends at its first failure. trimfuzz saves it, takes its input out of the way, and starts again until the time is up.
- The crate's own `corpus/<target>` and `artifacts/<target>` are used as examples, and never changed. What trimfuzz learns and
  builds is in `.trimfuzz/`, so the first build takes a while and some disk space.
- `--jobs` starts that many processes for each target, each with its own memory limit.

Its limits:

- `runs_per_second` does not apply, and inputs are not logged: libFuzzer tries many thousands each second. Every input that
  fails is saved.
- All stack overflows of a target count as one failure, as hangs and memory failures do.
- A bug that is easy to reach takes time from the search for others. A target that fails on the empty input cannot go on at all.
- The place of a memory error comes from `llvm-symbolizer` or `addr2line`. With neither installed, or without a sanitizer, all
  errors of one sort count as one failure. A panic always has its place.
- With `sanitizer = "none"`, a stack overflow ends the run with an error, because libFuzzer cannot save its input then.
- Targets run in an empty temporary folder, so one that reads files by a relative path will not find them.
- Tested on Linux only.

## APIs

An `[[api]]` starts your server, sends it requests made up from its description, and stops it. The requests come from
[Schemathesis](https://github.com/schemathesis/schemathesis) 4.36.5, which [`uv`](https://docs.astral.sh/uv/) downloads the
first time. `trimfuzz discover` without a program looks for OpenAPI and GraphQL files.

```toml
[[api]]
name = "notes"
url = "http://127.0.0.1:8080"
spec_url = "/openapi.json"
har = ["recorded/*.har"]
server = { command = ["npm", "start"], env = { DATABASE_URL = "postgres://127.0.0.1/notes_fuzz" }, ready_in = 60 }
user = { Authorization = "Bearer ${ANNE_TOKEN}" }
other_user = { Authorization = "Bearer ${BOB_TOKEN}" }
exclude = ["POST /logout"]
```

| Key | Meaning |
|---|---|
| `name`, `url` | Required. Only `http://`, and only this computer unless `allow_remote = true` |
| `spec` | An OpenAPI file |
| `spec_url` | Or the path where the server gives its OpenAPI spec |
| `graphql` | Or the path of a GraphQL endpoint that allows introspection |
| `har` | Traffic recorded by a browser or a test tool, as globs. Without a spec, trimfuzz makes a rough one from it. With a spec, it gives values that the server accepts |
| `server` | `command`, `folder`, `env`, and `ready_in`, the seconds until it must answer. Without it the server must be running, and a crash ends the run |
| `user` | Headers that sign a user in. Secrets come from environment variables, as in `${NAME}` |
| `other_user` | Headers of a second user, who shares nothing with the first |
| `exclude` | Operations to leave alone, as the spec writes them |
| `limits` | Limits that differ from the general ones. `timeout` is for one answer |

What counts as a failure, each saved with the requests that it needs:

- **server**: an answer of 500 or more, a connection closed without an answer, or a GraphQL error that Schemathesis takes
  for one of the server.
- **crash**, **hang** and **memory**: the server ended, did not answer in time, or used too much.
- **spec**: an answer that breaks the spec, by its status, type, headers or content.
- **access**: something that `user` had just made could be read or changed by `other_user`, or without signing in where the
  spec asks for it.

A new failure is run again on a newly started server, first alone and then with the requests before it. When it does not
happen again, trimfuzz says so. `replay` starts the server and sends the same requests, and only a **spec** failure or
GraphQL needs Schemathesis for that. This comes on top of `--time`.

Read the notes under the result. They name the operations that never accepted a request, of which little was tested. Values
such as a coupon or a web address that must exist are hard to guess, and a `har` with one good request for each operation
helps most.

### Limits of this

- **Use a test database.** The server really does what it is asked. A new start does not empty a database, so let `command`
  do that too, or old data can hide or cause failures.
- Sign-in is by fixed headers. The command that starts the server has to make the users, with tokens known before.
- The secrets never reach Schemathesis, the log or a saved failure, and are cut out of answers and of what the server
  writes. A new secret that the server makes itself is not known to trimfuzz, and can be in a saved answer.
- Access is checked only for a `POST /things` with operations at `/things/{id}`, whose answer has the id and whose thing can
  be looked at. The notes name what could not be checked. What a list shows to both users counts as shared. Ids that carry
  their own right to read, like a secret link, are reported, and a person must decide. Not checked for GraphQL.
- From a `har` alone, nothing is known about which answers are right, and nothing about signing in.
  Record it at the same address as `url`. Requests that hold a password or token are not repeated.
- One shared schema, field or line of code gives one failure. A second bug there shows once the first is fixed.
- Requests go one at a time, so `--jobs` changes nothing, and bugs that need two at once are not found. An operation that
  broke the server three times is left out for the rest of the run.
- A database in Docker, or reached through a Unix socket, is outside of the network cut-off. A server cannot reach one on
  another computer.
- `minimize` does not work here. The shortest requests of the run are saved.
- gRPC is not covered, because trimfuzz passes on only HTTP/1.1. Schemathesis itself can test it: `st run grpc://...`.

## Databases

Tests the SQL of an application: whether its tables take sensible rows, its functions and triggers handle them, and one
user can reach the rows of another. For Postgres and SQLite. It does not test the database product.

```toml
[[sql]]
name = "database"
kind = "postgres"
platform = "supabase"                      # only for Supabase projects
migrations = ["supabase/migrations/*.sql"]
seeds = ["supabase/seed.sql"]

[sql.access.owners]                        # whose a row is
notes = "user_id"
```

trimfuzz makes a new, empty database in a temporary folder, runs these files in it, and deletes it at the end. **There is no
setting for the address of a database**, and a file that says `\connect` or `ATTACH` is refused. Postgres has to be
installed (`apt install postgresql`, `brew install postgresql@16`), and nothing has to run. SQLite is built in.

| Key | Meaning |
|---|---|
| `name`, `kind`, `migrations` | Required. `kind` is `postgres` or `sqlite`. The files run sorted by the numbers in their names |
| `seeds` | Files with example rows, which run last. New rows start from them |
| `setup` | Files that run first, with stand-ins for what the project expects to be there |
| `platform` | `supabase` brings stand-ins for its roles, `auth`, `storage`, `auth.uid()` and usual rights, and fills in `access` |
| `may_fail` | Files among these that may fail, because this server is too old or lacks an extension. Any other error ends the run |
| `skip` | Tables and functions to leave alone, as `schema.name` |
| `binaries` | The folder with `initdb` and `postgres`, to choose another version |
| `access` | Who may see what, for Postgres. See below |
| `limits` | Limits that differ from the general ones. `timeout` is for one statement |

One run is a short script in a transaction that is undone: rows, changes to them, and calls of functions. The result says how
many tables took a row, and why the others did not. A saved failure is a script that `psql` and `sqlite3` can run too.

**Access.** `[sql.access]` has these keys. A Supabase project needs only `owners`:

| Key | Meaning |
|---|---|
| `users` | The table of users and its key, such as `public.users.id` |
| `role`, `anonymous` | The database roles of someone who is signed in, and of someone who is not |
| `sign_in` | SQL that says who is asking, such as `SELECT set_config('app.user', '{user}', true)` |
| `owners` | For each table, the column that holds the key of its owner |
| `public` | Tables of `owners` whose rows everyone may read |

Nobody else may then read, change or delete these rows, or add one in the owner's name. A table that is not in `owners`, but
has one foreign key to the users, is tried too. That it is open may be meant so, and is only a note. It is a failure when
others can change rows that they cannot even see.

**What counts as a failure:**

| Failure | SQLSTATE |
|---|---|
| The server crashed, or an internal error | Class XX |
| A statement ran for too long, took too much memory, or never stopped calling itself | 57014; 53200, 53400; 54001 |
| Something that does not exist or does not fit, or broken SQL, in a function | Class 42 without 42501 |
| Division by zero, a logarithm of zero, a negative length | 22012, 2201E, 2201F, 22011 |
| NULL where a function cannot take it, a wrong subscript, a value that cannot be cast in a function | 22004, 2202E, 22P02, 22007 |
| A subquery with too many rows, a function without RETURN, a wrong trigger, a broken ASSERT | 21000, 2F005, 27000, 39P01, 39004, 55000 about a record, P0004 |
| A trigger that writes NULL to another table that does not take it, for a row that its own table takes | 23502 |
| Policies that call each other without end | 42P17 |

Everything else is the database doing its job: broken conditions and keys, missing rights, numbers that are too large, and
**every error that a function raises itself with `RAISE`**, whatever its code. A wrong name that trimfuzz gave to a function
that takes names does not count either. The same rules hold for SQLite, whose errors have no such codes.

**Limits:**

- With `access`, a function is called as `role` where that role may, and as the owner of the database otherwise.
- Only a column in the table itself can say who owns a row. Views, and tables that belong to a user through another table, are
  not checked for access.
- A cast that fails can also mean that only trusted code calls the function, with values it has checked. Use `skip` then.
- Conditions are met by trying values that they mention, so a very unusual one can keep a table empty. The result says so.
- Functions run as the owner of a private server. One that uses `dblink` or reads files can still reach other databases and
  files of this computer. As root, trimfuzz runs the server as the user `nobody`.
- Procedures that end a transaction themselves cannot be tested. Extensions must be installed on this computer.
- Postgres does not work on Windows yet, and macOS does not limit its memory. trimfuzz was tested with PostgreSQL 16 and needs
  14 or newer.
- The log has the last statement of each run, not the whole script. Only failures can be replayed. Both can hold values from
  `seeds`, so do not use a copy of real data.

## Websites

trimfuzz starts the site, and lets [Bombadil](https://github.com/antithesishq/bombadil) click and type in it with Chromium.

```toml
[[website]]
name = "shop"
url = "http://localhost:3000/"
server = { command = ["npm", "run", "start"], folder = "apps/web" }
avoid = ["sign out", "delete"]
cookie_env = "SHOP_COOKIE"
```

`trimfuzz discover` without a program writes such a table for Next.js, Nuxt, Astro, Angular, Create React App and Vite. Test the
production build: a development server is slower and shows errors of its own.

| Key | Meaning |
|---|---|
| `name`, `url` | Required. Every session starts on this page |
| `server` | How to start the site: `command`, `folder`, `env`, and `ready_in` seconds. Without it the site must run already, which needs `--allow-network` on Linux |
| `avoid` | Elements that it must not click, as regular expressions for their text |
| `cookie_env` | The environment variable with a cookie to sign in with, as `name=value` |
| `header_env` | The one with a header, as `Name: value` |
| `storage_state_env` | The one with the path of a storage-state file from Playwright |
| `fail_text` | Regular expressions for text on a page that means a failure |
| `rules` | A Bombadil specification. What it exports must hold too |
| `allow_hosts` | Other hosts that the browser may reach. This also needs `--allow-network` on Linux |
| `allow_remote` | `true` allows a `url` that is not on this computer |
| `limits` | Limits that differ from the general ones. `runs_per_second` counts actions |

**It presses every button.** It deletes, sends and buys whatever the site lets it. Use a test database and test keys, never real
ones, and list in `avoid` what must stay. After "sign out" a session sees less, and so can all later ones.

These are failures, with the same bug counted once however it was reached:

- An uncaught error or an unhandled rejection in the page.
- A status of 500 or more from the site itself.
- A 404 or 410 for a page behind a link that was clicked, or for a script or a style of the site. Others can be meant.
- A page that hangs, crashes or uses too much memory, and a server that ends or stops answering.
- What `fail_text` and `rules` say.

The browser reaches no other host. An error that this causes, such as a missing analytics script, is counted but is no failure.
Each run says which pages it saw. When the first page does not load, or has nothing to click, it ends with exit code 2.

A replay does the saved actions again and looks for each element anew, up to five times. When it cannot find them, it says that it
cannot tell, and exits with 2.

What to know:

- **Only Chromium.** Nothing here says how the site works in Safari or Firefox.
- It needs Chrome or Chromium: the one in `CHROME`, in `PATH`, or from `npx playwright install chromium`.
- It works with Bombadil 0.9.0 (MIT licence). When that is not in `PATH`, trimfuzz downloads it from its GitHub release, checks it,
  and keeps it in `~/.cache/trimfuzz`. There is one for Linux and for Macs with Apple silicon. Only Linux has been tried.
- The network of the server is cut too on Linux. A page that needs an outside service then fails, and is reported.
- It works at random, and `--seed` and `--jobs` change nothing. On a page that moves, clicks can miss. No failure is no proof.
- It does not look for dead ends, missing translations, or pages that look wrong.
- Chromium runs without its own sandbox, and other users of the computer can see the cookie and the header in its list of programs
  while it runs. Neither is logged or saved.

## Android apps (experimental)

**This has only run on an emulator (Android 14), never on a physical device.** CI starts one, and finds and replays the
planted bugs of five small apps: a native one, and one each made with Flutter, React Native, Expo and Capacitor. The other
tests use a stand-in for the device. Expect rough edges with larger apps.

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

## iOS apps (experimental)

**This has only run on a simulator.** In CI it finds and replays planted bugs in small SwiftUI, Flutter, React Native,
Expo and Capacitor apps. It cannot use a physical device. Expect rough edges.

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

## Desktop apps (experimental)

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

## Safety

- Only programs in the config run, each in a temporary folder. This is not a jail: a program can still change any file
  that you can. Do not fuzz one that deletes files it is told to.
- **No network.** On Linux the programs reach nothing but themselves. Elsewhere trimfuzz cannot do that yet, and stops
  unless you pass `--allow-network`. So does an Ubuntu that forbids user namespaces. `network = "allow"` in the config
  allows it for everyone.
- Every run has a time, memory and rate limit, and none of them can be switched off. Ctrl-C ends the run and the programs.
- `log.jsonl` lists every input as a hash with the way it was made, and `trimfuzz replay <target> <hash>` makes it again.
  Values in `env` are not logged, but what a failing program prints is saved.

## Limits

- It does not see which code an input reaches. For a parser in Rust, `cargo-fuzz` looks deeper.
- All hangs of a target count as one failure, and so do all its memory failures. Fix one, then look for the next.
- Memory is measured 20 times a second on Linux and Windows, and 4 on macOS. A program can go over its limit in between.
  On Windows only the program itself counts, without what it started.

## Work on it

It is a workspace of its own, so run `cargo test` here. Tests of an engine whose tool is missing are skipped, and say so.
Set `TRIMFUZZ_REQUIRE_TOOLS=1` to make them fail instead. `examples/planted.rs` holds small programs with a known bug each,
and `tests/planted.rs` checks that every one is found. `dogfood/` fuzzes trimtest itself.
