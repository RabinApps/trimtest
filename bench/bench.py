#!/usr/bin/env python3
"""Mutation-based soundness benchmark for trimtest.

For each repo: clone, baseline (`trimtest record`), then repeatedly inject one small fault into a
source file and compare
  - the full test suite (`trimtest run --full`)
  - the selected subset (`trimtest run`)
A MISS is a fault the full suite catches but the selected subset does not. Savings are measured as
selected/total test units. Usage: bench.py <repo-key>... [--mutations N] [--tier static|auto]
[--coverage] [--seed S] [--workdir DIR]
"""
import argparse, json, math, os, random, re, shutil, subprocess, sys, tempfile, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TRIMTEST = os.environ.get("TRIMTEST", str(HERE.parent / "target" / "release" / ("trimtest.exe" if os.name == "nt" else "trimtest")))

# Windows differences: the interpreter name, the venv script directory, and the PATH separator.
WINDOWS = os.name == "nt"
PYTHON = "python" if WINDOWS else "python3.12"
VENV_BIN = "Scripts" if WINDOWS else "bin"
# CreateProcess does no PATHEXT lookup and does not run a batch file by its bare name, so the
# Windows shims have to be named in full (`npm` only exists as `npm.cmd`, `pip` as `pip.exe`).
# A relative executable is also resolved against bench.py's directory, not the child's cwd (cwd is
# applied to the child after CreateProcess has already found the program), so the venv pip has to
# be absolute: {venv} is filled in once the clone exists.
PIP = "{venv}/" + VENV_BIN + ("/pip.exe" if WINDOWS else "/pip")
NPM = "npm.cmd" if WINDOWS else "npm"
# The `--uv-env` variant keeps a second environment and names it with a relative path, exactly as uv
# resolves UV_PROJECT_ENVIRONMENT: joined against the project root. On Windows that join has to
# produce a native path from a value written with "/" or "".
#
# It lives *beside* the clone, not inside it: pytest collects from whatever sits in the tree, and
# `envs/uv-alt` inside the clone was counted as project tests (jinja went from 24 test units to 83),
# inflating the totals this variant exists to compare against. The value still escapes upwards as
# `../<key>-uv-alt` - still relative, still joined by the adapter, just outside the scanned tree.
UV_ENV_DIR = "../{key}-uv-alt"
# The recordings are stamped with the coverage of the interpreter that measured them, so the named
# environment gets a version the `.venv` setup (which installs the latest) is guaranteed not to have.
# That stamp is what proves the recorded tier went through it and not through a stale `.venv`.
UV_ENV_COVERAGE = "7.6.0"

REPOS = {
    # Static adapters (no recorded tier): RSpec needs `gem install rspec` (set GEM_HOME), PHPUnit needs a
    # phpunit.phar on PATH as `phpunit` (or TRIMTEST_PHPUNIT_PHAR). Python-Markdown is plain `unittest`
    # (no pytest marker anywhere in the tree), so the Python adapter must pick unittest discovery.
    "dryinf": dict(url="https://github.com/dry-rb/dry-inflector", lang="rb", ref=None, setup=[]),
    # A full `composer install` pulls phpstan/phpcs/phpbench from source (slow, and dist downloads need
    # a GitHub token), so install the runtime deps plus the one dev dependency the tests use (required as a runtime dep so no dev tree is resolved), rebuild
    # the autoloader with autoload-dev, and give vendor/bin/phpunit (where the adapter looks) a shim
    # onto the phar that bootstraps the composer autoloader.
    "fastroute": dict(url="https://github.com/nikic/FastRoute", lang="php", ref=None,
                      setup=[["composer", "install", "--no-dev", "--no-interaction", "--ignore-platform-reqs", "--no-progress"],
                             ["composer", "require", "--update-no-dev", "--no-interaction", "--ignore-platform-reqs", "--no-progress", "nyholm/psr7"],
                             ["composer", "dump-autoload", "--dev", "--no-interaction"],
                             ["sh", "-c", "mkdir -p vendor/bin && printf '#!/bin/sh\\nexec phpunit --bootstrap vendor/autoload.php \"$@\"\\n' > vendor/bin/phpunit && chmod +x vendor/bin/phpunit"]]),
    "markdown": dict(url="https://github.com/Python-Markdown/markdown", lang="py", ref=None,
                     setup=[[PYTHON, "-m", "venv", "--clear", ".venv"], [PIP, "install", "-q", "-e", ".", "coverage", "pyyaml"]],
                     py_deps=["coverage", "pyyaml"]),
    "chi": dict(url="https://github.com/go-chi/chi", lang="go", ref=None, setup=[]),
    "semver": dict(url="https://github.com/dtolnay/semver", lang="rs", ref=None, setup=[]),
    "click": dict(url="https://github.com/pallets/click", lang="py", ref=None, uv=True,
                  setup=[[PYTHON, "-m", "venv", "--clear", ".venv"], [PIP, "install", "-q", "-e", ".", "pytest", "coverage"],
                         ["uv", "pip", "install", "-q", "pytest", "coverage"]],
                  py_deps=["pytest", "coverage"]),
    "codec": dict(url="https://github.com/apache/commons-codec", lang="java", ref=None, setup=[], env="maven"),
    "jinja": dict(url="https://github.com/pallets/jinja", lang="py", ref=None, uv=True,
                  setup=[[PYTHON, "-m", "venv", "--clear", ".venv"], [PIP, "install", "-q", "-e", ".", "pytest", "coverage", "trio"],
                         ["uv", "pip", "install", "-q", "pytest", "coverage", "trio"]],
                  py_deps=["pytest", "coverage", "trio"]),
    "pathe": dict(url="https://github.com/unjs/pathe", lang="ts", ref=None, setup=[[NPM, "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
    "logrus": dict(url="https://github.com/sirupsen/logrus", lang="go", ref=None, setup=[]),
    "aho": dict(url="https://github.com/BurntSushi/aho-corasick", lang="rs", ref=None, setup=[]),
    "collection": dict(url="https://github.com/dart-lang/core", lang="dart", ref=None, subdir="pkgs/collection", setup=[["dart", "pub", "get"]]),
    "dargs": dict(url="https://github.com/dart-lang/core", lang="dart", ref=None, subdir="pkgs/args", setup=[["dart", "pub", "get"]]),
    "dpath": dict(url="https://github.com/dart-lang/core", lang="dart", ref=None, subdir="pkgs/path", setup=[["dart", "pub", "get"]]),
    "kcd": dict(url="https://github.com/kentcdodds/kcd-scripts", lang="ts", ref=None, setup=[[NPM, "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
    "argparser": dict(url="https://github.com/apple/swift-algorithms", lang="swift", ref=None, setup=[]),
    "ufo": dict(url="https://github.com/unjs/ufo", lang="ts", ref=None, setup=[[NPM, "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
    # Vite dev server (root `test/browser`) + 19 Playwright specs + 12 Vitest files. Needs a Chromium that
    # Playwright finds (PLAYWRIGHT_BROWSERS_PATH); CI=1 makes it headless and starts its own web server.
    "jgallery": dict(url="https://github.com/miromannino/Justified-Gallery", lang="ts", ref=None, extra_env={"CI": "1"}, setup=[[NPM, "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
    "compass": dict(url="https://github.com/flutter/samples", lang="dart", ref=None, subdir="compass_app/app", setup=[["flutter", "pub", "get"]]),
    # The runners added later. The tools these need come from the environment: BENCH_DENO_BIN, BENCH_DOTNET_DIR
    # (also exported as DOTNET_ROOT) and BENCH_EX_BIN are prepended to PATH when set; `bun` is taken from PATH.
    "negotiator": dict(url="https://github.com/jshttp/negotiator", lang="ts", ref=None, setup=[[NPM, "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
    # Bare `node --test` (what trimtest's full run is) also runs `test/demo/index.js`, a Vite page that is no test, and
    # nanoid's own script is `bnt`. The setup deletes that demo so the clean tree is green; `terser` (for
    # test/prebuild.js) comes from the devDependencies.
    "nanoid": dict(url="https://github.com/ai/nanoid", lang="ts", ref=None,
                   setup=[[NPM, "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"],
                          ["python3", "-c", "import shutil;shutil.rmtree('test/demo')"]]),
    "elysiacors": dict(url="https://github.com/elysiajs/elysia-cors", lang="ts", ref=None, setup=[["bun", "install"]]),
    # `deno test` of a current Deno fails type-checking on this older code, and three test files fail on the
    # new runtime for reasons unrelated to the code under test (cookie `set` ordering, form-data parsing, the SSE
    # inspect output). The setup passes `--no-check` in the project's own `test` task (the adapter reads the
    # permission/config flags from it) and removes those three files so the clean tree is green.
    "oakcommons": dict(url="https://github.com/oakserver/commons", lang="ts", ref=None, path_env=["BENCH_DENO_BIN"],
                       setup=[["python3", "-c", "import pathlib,os;[os.remove(f) for f in ('cookie_map.test.ts','form_data.test.ts','server_sent_event.test.ts')];"
                               "p=pathlib.Path('deno.json');p.write_text(p.read_text().replace('deno test --allow-read\"','deno test --allow-read --no-check\"'))"]]),
    # Last xUnit release that targets net8.0 (the newer ones need the .NET 10 SDK).
    "guardclauses": dict(url="https://github.com/ardalis/GuardClauses", lang="cs", ref="v4.6.0", path_env=["BENCH_DOTNET_DIR"],
                         extra_env={"DOTNET_CLI_TELEMETRY_OPTOUT": "1", "DOTNET_NOLOGO": "1", "DOTNET_SKIP_FIRST_TIME_EXPERIENCE": "1"},
                         toml='ignore = ["**/bin/**", "**/obj/**"]\n', setup=[]),
    "nimbleoptions": dict(url="https://github.com/dashbitco/nimble_options", lang="ex", ref=None, path_env=["BENCH_EX_BIN"],
                          extra_env={"LANG": "C.UTF-8", "ELIXIR_ERL_OPTIONS": "+fnu"},
                          setup=[["mix", "local.hex", "--force"], ["mix", "local.rebar", "--force"], ["mix", "deps.get"]]),
    # SQL needs no external repository: a small bundled project (bench/fixtures/sqlshop) of plain psql test scripts
    # that `\ir` the sources they need and assert in DO blocks. `pg=True` means a reachable database is required:
    # the usual PG* variables (PGHOST, PGUSER, ...) name it, the tests only open transactions and roll them back,
    # and the repo is skipped with a message when `psql` cannot connect. A pgTAP project works the same way once
    # `pg_prove` and the extension are installed: add an entry with `url=` and `pg=True`.
    "sqlshop": dict(fixture="sqlshop", lang="sql", ref=None, setup=[], pg=True),
    # An Xcode project, bundled like sqlshop: two frameworks, a host app and three test bundles (one with an
    # Objective-C XCTest class), macOS only so no simulator is needed. `tool` is the program that must be on PATH,
    # `macos` that the machine must be a Mac; the repo is skipped with a message otherwise. Shop.xcodeproj is
    # generated from project.yml with `xcodegen generate` and committed, so the bench itself needs no xcodegen.
    "xcodeshop": dict(fixture="xcodeshop", lang="swift", ref=None, setup=[], tool="xcodebuild", macos=True),
    # The same project built for iOS and run on an iOS Simulator (an installed iPhone simulator is required;
    # trimtest picks a booted one, else the newest runtime). The host app is SwiftUI, which supplies the scene
    # lifecycle current iOS SDKs demand of a launched app.
    "xcodeshopios": dict(fixture="xcodeshop-ios", lang="swift", ref=None, setup=[], tool="xcodebuild", macos=True, simulator="iPhone",
                     # A full run takes about 70 s; a stalled simulator never finishes. Give up after 5 minutes, reset, retry once.
                     attempt_timeout=300),
    # Competitor-equivalent scenario, bundled and offline: product code reads a rate table through a module-level cache
    # and a process-wide setting, and one test leaves that setting changed. It shows why a test can depend on state that
    # no import reveals, which is the case `unskippable` exists for. It is a scenario, not a recorded result.
    "extstate": dict(fixture="extstate", lang="py", ref=None, setup=[]),
    # The evidence fixtures (Phase 5 of the architecture review). Each is a small bundled project that exists to
    # exercise one edge the review found untested; `edits` are named mutations, one per edge, applied in order, because
    # the operator mutators cannot reach a router, a template or a manifest. Tools that are missing skip the repo.
    # Phoenix: router `scope` alias prefixes, controller -> view module -> embedded .heex template, and `defimpl` of
    # foreign protocols (String.Chars from Elixir, Phoenix.HTML.Safe from a dependency) that no caller names.
    "phoenixshop": dict(fixture="phoenixshop", lang="ex", ref=None, tool="mix", extra_env={"LANG": "C.UTF-8", "ELIXIR_ERL_OPTIONS": "+fnu"},
                        path_env=["BENCH_EX_BIN"], setup=[["mix", "local.hex", "--force"], ["mix", "local.rebar", "--force"], ["mix", "deps.get"]],
                        edits=[("lib/shop_web/router.ex", '"/items/:id"', '"/itemz/:id"'),
                               ("lib/shop_web/controllers/item_controller.ex", "render(conn, :show, item: item)", 'text(conn, "x")'),
                               ("lib/shop_web/controllers/item_html/show.html.heex", "{label(@item)}", "{@item.name}"),
                               ("lib/shop_web/controllers/item_html.ex", "String.upcase(item.name)", "String.downcase(item.name)"),
                               ("lib/shop/money_string.ex", '"#{whole}.#{pad}', '"#{whole},#{pad}'),
                               ("lib/shop/money_string.ex", "Plug.HTML.html_escape_to_iodata(to_string(money))", '["~", to_string(money)]'),
                               ("lib/shop/catalog.ex", '{"Gadget", 1999}', '{"Gadget", 2999}'),
                               ("lib/shop/money.ex", "cents: a + b", "cents: a - b")]),
    # A uv workspace: three members (core <- app <- cli) installed editable by `uv sync --all-packages`, each with its own
    # tests, and imports that cross member boundaries (`acme_app` imports `acme_core`; `acme_cli` reaches it through app).
    "uvworkspace": dict(fixture="uvworkspace", lang="py", ref=None, tool="uv", uv=True, py_deps=["pytest", "coverage"],
                        setup=[["uv", "sync", "--all-packages"]],
                        edits=[("packages/core/src/acme_core/pricing.py", "subtotal + round", "subtotal - round"),
                               ("packages/core/src/acme_core/pricing.py", "len(prices) == 0", "len(prices) != 0"),
                               ("packages/core/src/acme_core/labels.py", "item(s)", "item(z)"),
                               ("packages/app/src/acme_app/checkout.py", '}: {amount}', '}; {amount}'),
                               ("packages/cli/src/acme_cli/main.py", "0.2)", "0.3)")]),
    # A pnpm workspace: core <- app <- web, linked by `workspace:*` (pnpm symlinks each into the dependent's node_modules),
    # `node --test` as the runner. Imports cross members by package name, including an `exports` subpath.
    "pnpmworkspace": dict(fixture="pnpmworkspace", lang="ts", ref=None, tool="pnpm", setup=[["pnpm", "install", "--silent"]],
                          edits=[("packages/core/lib/index.js", "subtotal + Math", "subtotal - Math"),
                                 ("packages/core/lib/format.js", '"0" : ""', '"1" : ""'),
                                 ("packages/core/lib/labels.js", "item(s)", "item(z)"),
                                 ("packages/app/src/checkout.js", '": "', '"; "'),
                                 ("packages/web/src/page.js", "0.2)", "0.3)")]),
    # A Dart monorepo in the melos layout, in plain Dart so no Flutter SDK is needed: a pub workspace (`workspace:` in the root
    # pubspec, `resolution: workspace` in the members) with core <- data <- app linked by path dependencies (app reaches core
    # only transitively), plus `packages/legacy`, a nested pubspec that is NOT listed in `workspace:` or melos.yaml and
    # path-depends on core. A Flutter variant of this needs `flutter` on PATH and is not bundled.
    "dartmonorepo": dict(fixture="dartmonorepo", lang="dart", ref=None, tool="dart",
                         setup=[["dart", "pub", "get"], ["sh", "-c", "cd packages/legacy && dart pub get"]],
                         oracle=["sh", "-c", "for d in packages/*; do (cd $d && dart test) || exit 1; done"],
                         edits=[("packages/core/lib/src/money.dart", "subtotal + (", "subtotal - ("),
                                ("packages/core/lib/src/money.dart", "prices.isEmpty", "prices.isNotEmpty"),
                                ("packages/data/lib/src/cart.dart", "0.1)", "0.2)"),
                                ("packages/core/lib/src/labels.dart", "item(s)", "item(z)"),
                                ("packages/app/lib/acme_app.dart", "}: ${c.due}", "}; ${c.due}"),
                                ("packages/legacy/lib/legacy.dart", "prices, 0.2)", "prices, 0.3)")]),
    # Spring Boot on Gradle (no wrapper: `gradle` from PATH, or TRIMTEST_GRADLE_BIN). The tests extend an abstract base that
    # carries `@SpringBootTest`, and the beans reach each other only through constructor injection and a `@Configuration`
    # class, with no import between them. JDK 17 required.
    "springshop": dict(fixture="springshop", lang="java", ref=None, tool="gradle", env="maven", setup=[],
                       edits=[("src/main/java/com/acme/shop/PricingService.java", "subtotal + Math", "subtotal - Math"),
                              ("src/main/java/com/acme/shop/config/ShopConfig.java", "return () -> 0.1;", "return () -> 0.2;"),
                              ("src/main/java/com/acme/shop/OrderService.java", '"due "', '"owe "'),
                              ("src/main/java/com/acme/shop/TaxPolicy.java", "double rate();", "float rate();")]),
    # A Rails engine with a `spec/dummy` host app (Rails 6.1 on the system Ruby; no database). The engine's model is loaded by
    # Zeitwerk with no `require`, its routes are mounted by the dummy app, and the dummy app's initializer sets a value the
    # engine reads: `spec/dummy` lives under `spec/`, so none of it is mutated by the operator mutators and only the named
    # edits reach it. Setup compiles nokogiri against the system libxml2 (the prebuilt arm64 gems do not support Ruby 2.6).
    "railsengine": dict(fixture="railsengine", lang="rb", ref=None, tool="bundle",
                        setup=[["bundle", "config", "--local", "force_ruby_platform", "true"],
                               ["bundle", "config", "--local", "build.nokogiri", "--use-system-libraries"],
                               ["bundle", "install", "--path", "vendor/bundle"]],
                        edits=[("app/models/acme_engine/pricing.rb", "cents + (", "cents - ("),
                               ("app/controllers/acme_engine/items_controller.rb", "params[:cents].to_i", "params[:cents].to_i + 1"),
                               ("config/routes.rb", '"items/:cents"', '"itemz/:cents"'),
                               ("spec/dummy/config/initializers/acme_engine.rb", "0.2", "0.3"),
                               ("spec/dummy/app/models/dummy_cart.rb", '"cart #{', '"kart #{'),
                               ("spec/dummy/config/routes.rb", 'mount AcmeEngine::Engine => "/shop"', 'mount AcmeEngine::Engine => "/shopz"')]),
    # Real PHPUnit (composer, `--coverage` = the recorded tier, which needs no coverage driver: it logs the files each PHP
    # process loaded). Covers a class loaded only for an interface constant, a function file from composer `autoload.files`,
    # a config file `require`d by path, and a test class that extends the project's own base class.
    "phpunitshop": dict(fixture="phpunitshop", lang="php", ref=None, tool="composer",
                        setup=[["composer", "install", "--ignore-platform-reqs", "--no-interaction", "--no-progress", "-q"]],
                        edits=[("src/Pricing.php", "$subtotal + (int)", "$subtotal - (int)"),
                               ("src/Rates.php", "TAX = 0.1", "TAX = 0.2"),
                               ("src/helpers.php", "'due '", "'owe '"),
                               ("config/shop.php", "'USD'", "'EUR'"),
                               ("src/Receipt.php", "' ' . $config", "'  ' . $config")]),
    # Real xUnit on the .NET SDK with coverlet.collector (`--coverage` = the recorded tier, which reads the Cobertura report).
    # Covers what a line report cannot show: a constant-only class, a record, an attribute class read by reflection, and
    # an `internal` class reached through `InternalsVisibleTo`. Targets net11.0; edit the csproj files for an older SDK.
    "dotnetshop": dict(fixture="dotnetshop", lang="cs", ref=None, tool="dotnet", path_env=["BENCH_DOTNET_DIR"],
                       extra_env={"DOTNET_CLI_TELEMETRY_OPTOUT": "1", "DOTNET_NOLOGO": "1", "DOTNET_SKIP_FIRST_TIME_EXPERIENCE": "1"},
                       toml='ignore = ["**/bin/**", "**/obj/**"]\n', setup=[],
                       edits=[("src/Shop.Core/Pricing.cs", "subtotal + (long)", "subtotal - (long)"),
                              ("src/Shop.Core/Rates.cs", "Tax = 0.1", "Tax = 0.2"),
                              ("src/Shop.Core/Money.cs", 'Currency = "USD"', 'Currency = "EUR"'),
                              ("src/Shop.Core/Labels.cs", '[Label("due")]', '[Label("owe")]'),
                              ("src/Shop.Core/Secret.cs", "=> 7;", "=> 8;")]),
    "jacksonkt": dict(url="https://github.com/FasterXML/jackson-module-kotlin", lang="kotlin", ref="jackson-module-kotlin-2.17.2", setup=[], env="maven"),
}

# (regex, replacement) applied to the first match on a line.
MUTATORS = {
    "rb": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
    "php": [(r" == ", " != "), (r" === ", " !== "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0;", "return 1;")],
    "go": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
    "rs": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || ")],
    "py": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\bTrue\b", "False"), (r"\band\b", "or"), (r"return 0\b", "return 1")],
    "java": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0;", "return 1;")],
    "dart": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0;", "return 1;")],
    "swift": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
    "kotlin": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
    "cs": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0;", "return 1;")],
    "ex": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r" and ", " or ")],
    "sql": [(r" = ", " <> "), (r" <> ", " = "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r" \* ", " / "), (r"\btrue\b", "false"), (r"(?i) and ", " or ")],
    "ts": [(r" === ", " !== "), (r" !== ", " === "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
}
EXT = {"cs": (".cs",), "ex": (".ex", ), "sql": (".sql",), "rb": (".rb",), "php": (".php",), "kotlin": (".kt",), "swift": (".swift",), "java": (".java",), "dart": (".dart",), "go": (".go",), "rs": (".rs",), "py": (".py",), "ts": (".ts", ".tsx", ".js", ".mjs")}
COMMENT = ("//", "--", "#", "*", "/*", "import ", "from ", "use ", "package ", "assert", "debug_assert")


def is_test_path(lang, p):
    # sources() builds paths with "/", but a Windows path arrives with "\" separators and every
    # check below is separator-sensitive: without this, node_modules, target and .venv count as
    # product source, get mutated, and the "restore" fails because git never tracked them.
    s = str(p).replace("\\", "/")
    if lang == "cs" and re.search(r"/(bin|obj)/|/[^/]*Tests?/", s):
        return True
    if lang == "ex" and re.search(r"/(deps|_build)/", s):
        return True
    return (any(x in s for x in ("/test/", "/tests/", "/__tests__/", "/testdata/", "/examples/", "/docs/", "/node_modules/", "/.venv/", "/envs/", "/target/", "/benchmarks/", "/src/test/", "/.dart_tool/", "/integration_test/", "/Tests/", "/.build/", "/spec/", "/vendor/", "/bin/"))
            or re.search(r"(\.test\.|\.spec\.)|(_test\.go|/test_[^/]*\.py|_test\.py|conftest\.py|_spec\.rb|Test\.php|_test\.dart|_test\.(ts|js)|/\.eslintrc\.[cm]?js|/build\.ts|\.config\.[cm]?[tj]s|Test\.java|Tests\.java|Test\.kt|Tests\.kt|_tests?\.sql|/test_[^/]*\.sql)$", s) is not None)


def materialize_fixture(name, dest, env):
    """Copy a bundled fixture project to `dest` and make it a git repo: the bench puts a mutated file back
    with `git checkout`, so a fixture needs a commit to restore from."""
    shutil.copytree(HERE / "fixtures" / name, dest)
    for cmd in (["git", "init", "-q"], ["git", "add", "-A"],
                ["git", "-c", "user.name=bench", "-c", "user.email=bench@localhost", "commit", "-q", "-m", "fixture"]):
        run(cmd, dest, env, check=True)


def missing_tool(cfg, env, system=None):
    """Why a repo cannot run on this machine (`None` when it can): the program its `tool` names is not on PATH, or
    it needs a Mac (`macos`) and this is not one."""
    system = system or sys.platform
    if cfg.get("macos") and system != "darwin":
        return "needs macOS"
    tool = cfg.get("tool")
    if tool and shutil.which(tool, path=env.get("PATH")) is None:
        return f"{tool} is not installed"
    sim = cfg.get("simulator")
    if sim and not simulator_installed(sim, env):
        return f"no {sim} simulator is installed"
    return None


def simulator_installed(prefix, env):
    """Is an available simulator device whose name starts with `prefix` installed? (`xcrun simctl`)"""
    rc, out, _ = run(["xcrun", "simctl", "list", "devices", "available", "-j"], tempfile.gettempdir(), env, timeout=120)
    try:
        devices = json.loads(out)["devices"]
    except (ValueError, KeyError):
        return False
    return rc == 0 and any(d["name"].startswith(prefix) for ds in devices.values() for d in ds)


def database_reachable(env):
    """Can `psql` reach the database the PG* variables describe? (`None` when it can, else why not.)"""
    rc, out, _ = run(["psql", "-X", "-qtAc", "select 1"], tempfile.gettempdir(), env, timeout=60)
    return None if rc == 0 else out.strip()[-300:] or "psql is not installed"


def sources(repo, lang):
    out = []
    for p in repo.rglob("*"):
        rel = "/" + str(p.relative_to(repo))
        if p.is_file() and p.suffix in EXT[lang] and "/.git/" not in rel and not is_test_path(lang, rel):
            out.append(p)
    return sorted(out)


def candidates(path, lang):
    lines = path.read_text(errors="ignore").splitlines()
    cands = []
    in_doc = False
    for i, line in enumerate(lines):
        t = line.strip()
        if lang in ("py", "ex"):
            n = line.count('"""') + line.count("'''")
            if in_doc or n:
                if n % 2 == 1:
                    in_doc = not in_doc
                continue
        if not t or t.startswith(COMMENT):
            continue
        for rx, rep in MUTATORS[lang]:
            m = re.search(rx, line)
            # skip matches inside string literals (odd number of quotes before the match)
            if m and (os.environ.get("BENCH_LEGACY_FILTER") or (line[: m.start()].count('"') % 2 == 0 and line[: m.start()].count("'") % 2 == 0)):
                cands.append((i, rx, rep))
    return lines, cands


def named_edit(repo, edit):
    """Resolve a fixture's named edit `(file, old, new)` to the `(path, lines, index, regex, replacement)` the mutation
    loop applies: the first line of `file` that contains `old` has `old` replaced by `new`. A fixture whose edit no longer
    matches fails loudly, because a silently skipped edit would read as a clean result."""
    rel, old, new = edit
    f = repo / rel
    lines = f.read_text().splitlines()
    for i, line in enumerate(lines):
        if old in line:
            return f, lines, i, re.escape(old), new.replace("\\", "\\\\")
    raise SystemExit(f"named edit does not match: {rel} has no line containing {old!r}")


def kill_tree(pid):
    """SIGKILL a process and every descendant. Some runners (swift-test -> xctest) start children in
    their own session, so killing the process group alone leaves them spinning."""
    if WINDOWS:
        # /T walks the tree and /F forces it, so a child that left the process group still dies.
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], capture_output=True)
        return
    kids = subprocess.run(["pgrep", "-P", str(pid)], capture_output=True, text=True).stdout.split()
    for k in kids:
        kill_tree(int(k))
    try:
        os.kill(pid, 9)
    except (ProcessLookupError, PermissionError):
        pass


def fails(rc):
    """Did a subset run see a test fail? Exit 3 is "selection uncertain" (a changed file no test is known to reach)
    with no failing test, so it is not a catch: counting it as one would hide a miss. 2 is a tool error, kept as before."""
    return rc not in (0, 3)


def run(cmd, cwd, env, timeout=900, check=False):
    t = time.time()
    # Own process group: a mutant can send a test into an infinite loop, and killing only the direct
    # child would leave the grandchild holding the pipe open forever.
    own_group = dict(creationflags=subprocess.CREATE_NEW_PROCESS_GROUP) if WINDOWS else dict(start_new_session=True)
    # Decode as UTF-8 regardless of the console code page: pnpm and vitest write UTF-8 on a cp1252
    # Windows console, and the locale codec raised UnicodeDecodeError in the reader thread, which
    # killed the run before it printed anything.
    p = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace", **own_group)
    try:
        out, _ = p.communicate(timeout=timeout)
        rc = p.returncode
    except subprocess.TimeoutExpired:
        kill_tree(p.pid)
        if not WINDOWS:
            try:
                os.killpg(p.pid, 9)
            except (ProcessLookupError, PermissionError):
                pass
        p.communicate()
        rc, out = 124, "timeout"
    if check and rc != 0:
        raise SystemExit(f"command failed ({rc}): {' '.join(cmd)}\n{out[-2000:]}")
    return rc, out, time.time() - t


def reset_simulators(env):
    """Shut every booted simulator down, so the next attempt boots a clean one. `xcodebuild test` on a simulator
    sometimes stalls for good after many launches (it starts `simctl diagnose` and then waits on it); the run's
    process tree is already killed by `run()`, which leaves the device in an unknown state. This does not erase any
    data, but it does stop simulators you may have open."""
    run(["xcrun", "simctl", "shutdown", "all"], tempfile.gettempdir(), env, timeout=120)


def guarded_run(cmd, cwd, env, timeout=900, attempt_timeout=None, attempts=2, reset=None, check=False):
    """`run()` for a runner that can hang for reasons unrelated to the code under test. Each attempt gets at most
    `attempt_timeout` seconds (and never more than `timeout` in all); after a timeout `reset` runs and the command
    is tried again, up to `attempts` times. A command that fails for any other reason is returned as it is, and one
    that times out every time is returned with rc 124, like a mutant that loops forever."""
    if not attempt_timeout:
        return run(cmd, cwd, env, timeout=timeout, check=check)
    spent, rc, out = 0.0, 124, "timeout"
    for n in range(attempts):
        budget = min(attempt_timeout, timeout - spent)
        if budget <= 0:
            break
        rc, out, secs = run(cmd, cwd, env, timeout=budget, check=False)
        spent += secs
        if rc != 124:
            break
        print(f"   attempt {n + 1}/{attempts} of `{' '.join(cmd[-3:])}` timed out after {secs:.0f}s" + ("; resetting and retrying" if n + 1 < attempts else ""))
        if reset and n + 1 < attempts:
            reset(env)
    if check and rc != 0:
        raise SystemExit(f"command failed ({rc}): {' '.join(cmd)}\n{out[-2000:]}")
    return rc, out, spent


def alt_env_path(repo, key):
    """Where the second environment lives: beside the clone, outside the scanned tree."""
    return repo.resolve().parent / f"{key}-uv-alt"


def alt_env_value(repo, key):
    """The `UV_PROJECT_ENVIRONMENT` value: relative to the project root, escaping the clone."""
    return os.path.relpath(alt_env_path(repo, key), repo.resolve()).replace(os.sep, "/")


def coverage_version(python, cwd, env, timeout=300):
    """The coverage version a given interpreter sees, or None when it cannot import coverage."""
    rc, out, _ = run([python, "-c", "import coverage; print(coverage.__version__)"], cwd, env, timeout=timeout)
    return out.strip() if rc == 0 else None


def recorded_tools(repo):
    """The tool string stamped on each recorded test unit (empty when nothing was measured)."""
    try:
        m = json.loads((repo / ".trimtest" / "map.json").read_text())
    except (OSError, ValueError):
        return []
    return [r["tool"] for recs in (m.get("rec") or {}).values() for r in recs.values() if isinstance(r, dict) and r.get("tool")]


def wrong_environment(tools, version):
    """Recordings that were not measured by a coverage of `version`."""
    return [t for t in tools if f"version {version}" not in t]


def stale_recordings(repo):
    """Restamp every recording as another interpreter's, keeping the recordings themselves.

    This is the real failure the guard exists for - a recording the selector refuses because the
    coverage that made it changed - reproduced on demand, so the guard's red path is exercised by a
    real `select` instead of waiting for the environment to drift. Returns how many were restamped.
    """
    path = repo / ".trimtest" / "map.json"
    try:
        m = json.loads(path.read_text())
    except (OSError, ValueError):
        return 0
    n = 0
    for recs in (m.get("rec") or {}).values():
        for r in recs.values():
            if isinstance(r, dict) and r.get("tool"):
                r["tool"] = "Coverage.py, version 0.0.0 (deliberately stale)"
                n += 1
    if n:
        path.write_text(json.dumps(m))
    return n


def static_fallback(stamps, recorded_selections):
    """Recordings exist but no selection read one: the run used the static graph throughout.

    That is the failure worth flagging on every recorded run, not just `--uv-env`: a recording the
    selector does not trust (wrong interpreter, wrong commit, stale fingerprint) still reports zero
    misses, because the static graph selects every test.
    """
    return bool(stamps) and not recorded_selections


def fallback_is_expected(tier):
    """`--tier static --coverage` asks for the static graph, so reading no recording is the request.

    It must not fail the run: that combination would always fail by design. The results entry still
    says no recording was read (`static_fallback`), which is what the workflow's guard step turns
    red - a deliberate control run stays visible without stopping the rest of the bench.
    """
    return tier == "static"


def static_fallback_repos(results):
    """The repos in a results list whose recorded run never read a recording."""
    return [r["repo"] for r in results if r.get("static_fallback")]


def announce_static_fallback(failures):
    """Say it where a long log cannot bury it, and make the exit status carry the same verdict.

    `failures` holds (repo, recordings) pairs. The stats entry keeps `static_fallback: true` so the
    uploaded results file shows which repo it was after the log has scrolled away.
    """
    if not failures:
        return
    print("\n" + "!" * 79)
    for key, stamps in failures:
        print(f"FAIL {key}: {stamps} recording(s) exist but 0 selection(s) read one - the run fell back to"
              " the static graph, which selects every test, so its zero misses say nothing about the recording")
    print("!" * 79)
    raise SystemExit(1)


CONFIG_FILES = {  # file -> text appended to break the project (full suite must fail)
    "go.mod": "\nthis is not valid go.mod syntax\n",
    "Cargo.toml": "\n[this-table\n",
    "package.json": "\n}garbage",
    "pyproject.toml": "\n[this-table\n",
    "pubspec.yaml": "\n  : : bad\n\t- yaml\n",
    "pom.xml": "\n<unclosed",
    "Package.swift": "\nthis is not swift ((\n",
    "Shop.xcodeproj/project.pbxproj": "\n{ objects = (\n",
}
BUILD_DIRS = ("build", "dist", "venv", "target")


def structural_faults(kinds, files, repo, lang, rng):
    """Yield (kind, description, apply(), restore()) for non-operator faults."""
    tracked = set(subprocess.run(["git", "ls-files"], cwd=repo, capture_output=True, text=True).stdout.splitlines())
    # git wants "/" on every platform, including Windows.
    rel = lambda p: p.relative_to(repo).as_posix()
    tracked_src = [f for f in files if rel(f) in tracked]
    if "delete" in kinds and tracked_src:
        f = rng.choice(tracked_src)
        yield "delete", f"delete {rel(f)}", (lambda f=f: f.unlink()), (lambda f=f: subprocess.run(["git", "checkout", "-q", "--", rel(f)], cwd=repo))
    if "rename" in kinds and tracked_src:
        f = rng.choice(tracked_src)
        g = f.with_name("renamed_" + f.name)
        yield "rename", f"rename {rel(f)} -> {rel(g)}", (lambda f=f, g=g: f.rename(g)), (lambda f=f, g=g: (g.unlink(missing_ok=True), subprocess.run(["git", "checkout", "-q", "--", rel(f)], cwd=repo)))
    if "config" in kinds:
        cands = [repo / n for n in CONFIG_FILES if (repo / n).exists() and n in tracked]
        if cands:
            c = rng.choice(cands)
            yield "config", f"break {rel(c)}", (lambda c=c: c.write_text(c.read_text() + CONFIG_FILES[rel(c)])), (lambda c=c: subprocess.run(["git", "checkout", "-q", "--", rel(c)], cwd=repo))
    if "builddir" in kinds:
        inside = [f for f in files if rel(f) in tracked and any(part in BUILD_DIRS for part in f.relative_to(repo).parts[:-1]) and "node_modules" not in rel(f)]
        if inside:
            f = rng.choice(inside)
            lines, cands = candidates(f, lang)
            if cands:
                i, rx, rep = rng.choice(cands)
                def apply(f=f, lines=lines, i=i, rx=rx, rep=rep):
                    ls = list(lines)
                    ls[i] = re.sub(rx, rep, ls[i], count=1)
                    f.write_text("\n".join(ls) + "\n")
                yield "builddir", f"mutate {rel(f)}:{i+1} (source under a build-like directory)", apply, (lambda f=f: subprocess.run(["git", "checkout", "-q", "--", rel(f)], cwd=repo))
            else:
                print(f"   builddir: no mutable line in {rel(f)}")
        else:
            print("   builddir: n/a (no tracked source under build/dist/venv/target)")


Z95 = 1.959963984540054  # two-sided 95%: the 97.5th percentile of the standard normal


def wilson_interval(k, n, z=Z95):
    """Wilson score interval for k misses in n trials, as (low, high) fractions in [0, 1].

    The normal approximation gives a zero-width interval at 0 misses, which is the usual result here (0 of 12),
    so the Wilson interval is used instead. With p = k/n and z^2 = z*z:
        centre = (p + z^2 / 2n) / (1 + z^2 / n)
        half   = z * sqrt(p (1 - p) / n + z^2 / 4n^2) / (1 + z^2 / n)
    Zero trials give the whole range, since nothing is known.
    """
    if n <= 0:
        return 0.0, 1.0
    p = k / n
    z2 = z * z
    denom = 1 + z2 / n
    centre = (p + z2 / (2 * n)) / denom
    half = z * math.sqrt(p * (1 - p) / n + z2 / (4 * n * n)) / denom
    return max(0.0, centre - half), min(1.0, centre + half)


def miss_counts(stats):
    """(trials, misses) for one repo. Every fault the full suite catches is a trial; a miss is a caught
    fault the selected subset did not catch. Faults the full suite survives are not trials."""
    st = stats.get("structural", {})
    misses = len(stats.get("misses", [])) + len(st.get("misses", []))
    trials = stats.get("caught_full", 0) + st.get("caught", 0) + len(st.get("misses", []))
    return trials, misses


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("repos", nargs="+")
    ap.add_argument("--mutations", type=int, default=12,
                    help="operator faults per repo (default 12); the miss rate is reported with a Wilson 95%% interval")
    ap.add_argument("--tier", default="auto", choices=["auto", "static"])
    ap.add_argument("--coverage", action="store_true")
    ap.add_argument("--stale-recordings", action="store_true",
                    help="fault injection: restamp the baseline as another interpreter's, to exercise the fallback guard")
    ap.add_argument("--uv-env", action="store_true",
                    help="point UV_PROJECT_ENVIRONMENT at a second environment beside the clone's .venv and require the recording to come from it")
    ap.add_argument("--faults", default="operator", help="comma list of: operator, delete, rename, config, builddir, or `all`")
    ap.add_argument("--test-timeout", type=int, default=0,
                    help="seconds per test unit for `trimtest run`; a mutant that loops forever is killed instead of stalling the bench")
    ap.add_argument("--baseline-timeout", type=int, default=3600,
                    help="seconds allowed for the baseline `record` (a big Maven suite takes longer; a killed record resumes from its progress file)")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--workdir", default=str(HERE / "work"))
    ap.add_argument("--out", default=str(HERE / "results.json"))
    a = ap.parse_args()
    work = Path(a.workdir)
    work.mkdir(parents=True, exist_ok=True)
    results = []
    pooled_trials, pooled_misses, pooled_fracs = 0, 0, []
    failures = []  # (repo, recordings) whose selections never read a recording
    for key in a.repos:
        cfg = REPOS[key]
        clone = work / key
        repo = clone / cfg["subdir"] if cfg.get("subdir") else clone
        env = dict(os.environ)
        uv_env = bool(a.uv_env and cfg.get("uv"))
        if cfg.get("uv"):
            # The runner is `uv run pytest` (these ship a uv.lock). `uv run` re-syncs the project
            # environment and drops packages it does not know about, so without this the coverage
            # the setup just installed disappears and the recorded tier has nothing to measure.
            env["UV_NO_SYNC"] = "1"
        env.update(cfg.get("extra_env", {}))
        for var in cfg.get("path_env", []):
            if os.environ.get(var):
                env["PATH"] = os.pathsep.join([os.environ[var], env["PATH"]])
                if var == "BENCH_DOTNET_DIR":
                    env["DOTNET_ROOT"] = os.environ[var]
        if cfg.get("env") == "maven":
            if not WINDOWS and os.path.exists("/usr/libexec/java_home"):  # macOS only; Windows and Linux already have JAVA_HOME
                env["JAVA_HOME"] = subprocess.run(["/usr/libexec/java_home", "-v", "17"], capture_output=True, text=True).stdout.strip()
            if os.environ.get("MVN_BIN"):
                env["PATH"] = os.pathsep.join([os.environ["MVN_BIN"], env["PATH"]])
        why = missing_tool(cfg, env)
        if why is not None:
            print(f"   {why}, skipping {key}")
            results.append(dict(repo=key, skipped=why))
            continue
        if cfg.get("pg"):
            why = database_reachable(env)
            if why is not None:
                print(f"   no reachable database, skipping {key} (set PGHOST/PGUSER/PGDATABASE...): {why}")
                results.append(dict(repo=key, skipped="no database"))
                continue
        if not clone.exists() and cfg.get("fixture"):
            materialize_fixture(cfg["fixture"], clone, env)
        elif not clone.exists():
            run(["git", "clone", "-q", "--depth", "1"] + (["--branch", cfg["ref"]] if cfg.get("ref") else []) + [cfg["url"], str(clone)], work, env, check=True)
        # An older `--uv-env` layout kept the second environment inside the clone. Its installed
        # packages are still in the tree the project's runner scans (pytest collects them as project
        # tests), and a plain run on a reused clone is affected just as much, so drop it every time.
        shutil.rmtree(repo / "envs" / "uv-alt", ignore_errors=True)
        if cfg.get("toml") and not (repo / "trimtest.toml").exists():
            (repo / "trimtest.toml").write_text(cfg["toml"])
        # A bench that was killed mid-mutation leaves the fault in the reused clone, and the next baseline would
        # then run against it: put every mutable source back before anything is recorded.
        for name in subprocess.run(["git", "diff", "--name-only", "--relative"], cwd=repo, capture_output=True, text=True).stdout.splitlines():
            if (repo / name) in set(sources(repo, cfg["lang"])):
                subprocess.run(["git", "checkout", "-q", "--", name], cwd=repo)
        marker = work / f".{key}.setup-done"
        if not marker.exists():
            failed_setup = None
            for step in cfg["setup"]:
                step = [s.replace("{venv}", str(repo / ".venv")) for s in step]
                rc, out, _ = run(step, repo, env, timeout=1800)
                if rc != 0:
                    failed_setup = out[-600:]
                    break
            if failed_setup is not None:
                print(f"   setup failed, skipping {key}:\n{failed_setup}")
                results.append(dict(repo=key, skipped="setup failed"))
                continue
            marker.write_text("ok")
        if cfg.get("uv"):
            # Say so in the log: an empty recording here is an environment problem, not a selection
            # result, and the bench should make that obvious instead of reporting 100% selected.
            for probe in (["python3", "-c", "import coverage"], ["uv", "run", "python", "-c", "import coverage"]):
                rc, out, _ = run(probe, repo, env, timeout=120)
                print(f"   {' '.join(probe[:2])} sees coverage: {'yes' if rc == 0 else 'NO ' + out.strip()[:160]}")
        venv = repo / ".venv"
        if venv.is_dir():
            env["PATH"] = os.pathsep.join([str(venv / VENV_BIN), env["PATH"]])
            env["VIRTUAL_ENV"] = str(venv)
        alt_ver = None
        if uv_env:
            # A second, independent environment. `.venv` stays on PATH and in VIRTUAL_ENV, so the
            # stale environment is still there to be picked by mistake: only the variable naming
            # this one may decide which interpreter measures.
            alt = alt_env_path(repo, key)
            value = alt_env_value(repo, key)
            alt_py = alt / VENV_BIN / ("python.exe" if WINDOWS else "python")
            if not alt_py.exists():
                rc, out, _ = run([PYTHON, "-m", "venv", "--clear", str(alt)], repo, env, timeout=1800)
                if rc == 0:
                    deps = [d for d in cfg["py_deps"] if d != "coverage"]
                    rc, out, _ = run([str(alt_py), "-m", "pip", "install", "-q", "-e", ".", f"coverage=={UV_ENV_COVERAGE}", *deps], repo, env, timeout=1800)
                if rc != 0:
                    raise SystemExit(f"--uv-env: could not build {value} for {key}:\n{out[-800:]}")
            env["UV_PROJECT_ENVIRONMENT"] = value
            alt_ver = coverage_version(str(alt_py), repo, env)
            venv_ver = coverage_version(str(venv / VENV_BIN / ("python.exe" if WINDOWS else "python")), repo, env)
            print(f"   uv-env: {value} coverage {alt_ver or 'MISSING'}, .venv coverage {venv_ver or 'MISSING'}")
            if not alt_ver or alt_ver == venv_ver:
                # Without two distinct versions the stamps below cannot tell the environments apart,
                # and a stale `.venv` measuring the tests would look exactly like success.
                raise SystemExit(f"--uv-env: {value} must see coverage {UV_ENV_COVERAGE} and .venv another version (got {alt_ver} and {venv_ver})")
        xrun = lambda cmd, cwd, env, timeout=900: guarded_run(cmd, cwd, env, timeout=timeout, attempt_timeout=cfg.get("attempt_timeout"), reset=reset_simulators if cfg.get("simulator") else None)
        tt = lambda *args: [TRIMTEST, "--root", str(repo), *args,
                            *(["--timeout", str(a.test_timeout)] if a.test_timeout and args[0] == "run" else [])]
        # What "the full suite" means. Normally trimtest's own `run --full`; a fixture can name an `oracle` command instead,
        # for a layout where trimtest's full run is itself under suspicion (a finding), so the faults are still compared
        # with the suite a developer would really run.
        full_cmd = lambda: list(cfg["oracle"]) if cfg.get("oracle") else tt("run", "--full")
        # A reused clone may hold a map recorded by an older binary: its cached extraction would hide a rule
        # change, so every bench records from scratch.
        shutil.rmtree(repo / ".trimtest", ignore_errors=True)
        rc, out, secs = run(tt("detect"), repo, env)
        print(f"== {key}: {out.strip()}")
        base_cmd = tt("record", "--coverage", "--lenient") if a.coverage else tt("record", "--run")
        # The baseline measures every test unit one after another, so its budget per attempt is a multiple of one run's.
        rc, out, secs = guarded_run(base_cmd, repo, env, timeout=a.baseline_timeout, attempt_timeout=(cfg["attempt_timeout"] * 6 if cfg.get("attempt_timeout") else None),
                                    reset=reset_simulators if cfg.get("simulator") else None)
        if rc != 0:
            print(f"   baseline not green, skipping {key}:\n{out[-1500:]}")
            results.append(dict(repo=key, skipped="baseline failed"))
            continue
        print(f"   baseline recorded in {secs:.0f}s")
        # Every recorded run prints what the recording was measured by, so an empty or foreign
        # recording is visible in the log instead of looking like a good static-tier result.
        stamps = recorded_tools(repo) if a.coverage else []
        if stamps:
            print(f"   recorded: {len(stamps)} unit(s) stamped '{stamps[0]}'")
        if uv_env:
            bad = wrong_environment(stamps, alt_ver)
            if not stamps or bad:
                raise SystemExit(f"--uv-env: the baseline was not measured through {value}: "
                                 f"{len(stamps)} recording(s), {len(bad)} from another interpreter{': ' + bad[0] if bad else ''}")
            print(f"   uv-env: {len(stamps)} recording(s) stamped by {value} (coverage {alt_ver})")
        if a.stale_recordings:
            # Every recording stays where it is; only the stamp naming its interpreter changes, so the
            # selector must refuse all of them and the run must end in the fallback failure.
            restamped = stale_recordings(repo)
            print(f"   stale: {restamped} recording(s) restamped by another interpreter, so selection must fall back")
            if not restamped:
                raise SystemExit(f"--stale-recordings: {key} has no recording to restamp; run with --coverage")
        # The unmodified tree must pass the full suite, otherwise every comparison below is
        # meaningless (--lenient recording tolerates failures, so check explicitly).
        rc, out, _ = xrun(full_cmd(), repo, env, timeout=3600)
        (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
        if rc != 0:
            print(f"   full suite is not green on the unmodified tree, skipping {key}:\n{out[-1200:]}")
            results.append(dict(repo=key, skipped="full suite failed on clean tree"))
            continue
        rc, sel, _ = run(tt("select", "--full", "--json"), repo, env)
        total = sum(x["total_tests"] for x in json.loads(sel)["adapters"])
        rng = random.Random(a.seed)
        files = sources(repo, cfg["lang"])
        stats = dict(repo=key, total_tests=total, mutations=0, caught_full=0, misses=[], survived=0, selected_frac=[], full_runs=0, t_full=0.0, t_sel=0.0)
        if uv_env:
            stats["uv_env"] = value
        if a.coverage:
            stats["recorded_tier_tests"] = 0
        attempts = 0
        edits = cfg.get("edits")
        want, limit = (len(edits), len(edits)) if edits else (a.mutations, a.mutations * 8)
        while stats["mutations"] < want and attempts < limit:
            attempts += 1
            if edits:
                # Named edits: the operator mutators cannot reach a router, a template or a manifest, and a random
                # draw would not hit the one edge a fixture exists for. Each edit is one mutation, in order.
                f, lines, i, rx, rep = named_edit(repo, edits[attempts - 1])
            else:
                f = rng.choice(files)
                lines, cands = candidates(f, cfg["lang"])
                if not cands:
                    continue
                i, rx, rep = rng.choice(cands)
            original = lines[i]
            lines[i] = re.sub(rx, rep, original, count=1)
            trailing = "\n" if f.read_text(errors="ignore").endswith("\n") else ""
            f.write_text("\n".join(lines) + trailing)
            rel = f.relative_to(repo).as_posix()
            try:
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                rc, sel, ts = run(tt("select", "--json", "--tier", a.tier), repo, env)
                if rc != 0:
                    print("   select failed:", sel[-300:])
                    continue
                s = json.loads(sel)
                n_sel = sum(len(x["selected"]) for x in s["adapters"])
                full_trigger = any(x["full"] for x in s["adapters"])
                if a.coverage:
                    stats["recorded_tier_tests"] += sum(1 for x in s["adapters"] for t in x["selected"] if t.get("tier") == "recorded")
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                rc_full, out_full, tf = xrun(full_cmd(), repo, env, timeout=1800)
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                if n_sel:
                    rc_sub, out_sub, _ = xrun(tt("run", "--tier", a.tier), repo, env, timeout=1800)
                else:
                    rc_sub, out_sub = 0, ""
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
            finally:
                subprocess.run(["git", "checkout", "-q", "--", rel], cwd=repo)
            stats["mutations"] += 1
            stats["t_full"] += tf
            stats["t_sel"] += ts
            stats["full_runs"] += int(full_trigger)
            stats["selected_frac"].append(n_sel / max(total, 1))
            verdict = "survived"
            if cfg.get("attempt_timeout") and 124 in (rc_full, rc_sub):
                # The guard gave up on a stalled runner. A run that never finished says nothing about the fault, so it
                # is neither a catch nor a miss: counting it as "caught" would hide a miss behind a stalled simulator.
                verdict = "INCONCLUSIVE"
                stats["inconclusive"] = stats.get("inconclusive", 0) + 1
            elif rc_full != 0:
                stats["caught_full"] += 1
                verdict = "caught" if fails(rc_sub) else "MISS"
                if not fails(rc_sub) and n_sel:
                    # Re-run the fault and the subset once more: a result that flips is an unstable
                    # run (caches, flaky test), not a selection miss.
                    f.write_text("\n".join(lines) + trailing)
                    (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                    rc_retry, _, _ = xrun(tt("run", "--tier", a.tier), repo, env, timeout=1800)
                    (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                    subprocess.run(["git", "checkout", "-q", "--", rel], cwd=repo)
                    if fails(rc_retry):
                        verdict = "UNSTABLE"
                        stats.setdefault("unstable", []).append(dict(file=rel, line=i + 1, after=lines[i].strip()))
                        stats["caught_full"] -= 0
                if not fails(rc_sub) and verdict == "MISS":
                    stats["misses"].append(dict(file=rel, line=i + 1, before=original.strip(), after=lines[i].strip(), selected=n_sel, selected_tests=[t["test"] for x in s["adapters"] for t in x["selected"]], full_tail=out_full[-1500:], sub_tail=out_sub[-1500:]))
            else:
                stats["survived"] += 1
            print(f"   [{stats['mutations']:>2}] {rel}:{i+1} `{original.strip()[:50]}` -> {verdict} (selected {n_sel}/{total}{', FULL' if full_trigger else ''})")
        kinds = set(a.faults.split(",")) if a.faults != "all" else {"operator", "delete", "rename", "config", "builddir"}
        if kinds - {"operator"}:
            for kind, desc, apply, restore in structural_faults(kinds, files, repo, cfg["lang"], rng):
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                try:
                    apply()
                    rc, sel, _ = run(tt("select", "--json", "--tier", a.tier), repo, env)
                    if rc != 0:
                        # An unreadable config makes trimtest itself fail loudly: never a silent miss.
                        n_sel, full_trigger, selected_tests = -1, True, []
                    else:
                        s = json.loads(sel)
                        n_sel = sum(len(x["selected"]) for x in s["adapters"])
                        full_trigger = any(x["full"] for x in s["adapters"])
                        selected_tests = [t["test"] for x in s["adapters"] for t in x["selected"]]
                    rc_full, out_full, _ = xrun(full_cmd(), repo, env, timeout=1800)
                    (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                    if rc != 0:
                        rc_sub = 2
                    elif n_sel:
                        rc_sub, out_sub, _ = xrun(tt("run", "--tier", a.tier), repo, env, timeout=1800)
                    else:
                        rc_sub, out_sub = 0, ""
                    (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                finally:
                    restore()
                st = stats.setdefault("structural", dict(total=0, caught=0, survived=0, misses=[]))
                st["total"] += 1
                if rc_full != 0 and not fails(rc_sub):
                    verdict = "MISS"
                    st["misses"].append(dict(kind=kind, fault=desc, selected=n_sel, selected_tests=selected_tests, full_tail=out_full[-800:]))
                elif rc_full != 0:
                    verdict = "caught"
                    st["caught"] += 1
                else:
                    verdict = "survived"
                    st["survived"] += 1
                print(f"   [{kind}] {desc} -> {verdict} (selected {n_sel}/{total}{', FULL' if full_trigger else ''})")
        if a.coverage:
            # Selections that read a recording, rather than the static fallback: a recording nobody
            # trusts would still give zero misses while every test is selected.
            n = stats["recorded_tier_tests"]
            print(f"   recorded tier: {n} selection(s)")
            if static_fallback(stamps, n):
                stats["static_fallback"] = True
                if fallback_is_expected(a.tier):
                    print("   recorded tier: static tier requested, so the recordings were deliberately not used")
                else:
                    failures.append((key, len(stamps)))
        fr = stats["selected_frac"]
        stats["mean_selected_pct"] = round(100 * sum(fr) / max(len(fr), 1), 1)
        del stats["selected_frac"]
        trials, n_missed = miss_counts(stats)
        lo, hi = wilson_interval(n_missed, trials)
        stats["trials"] = trials
        stats["misses_count"] = n_missed
        stats["miss_rate_pct"] = round(100 * n_missed / trials, 1) if trials else None
        stats["wilson95_pct"] = [round(100 * lo, 1), round(100 * hi, 1)]
        pooled_trials += trials
        pooled_misses += n_missed
        pooled_fracs.extend(fr)
        rate = f"{100 * n_missed / trials:.1f}%" if trials else "n/a"
        print(f"   miss rate: {n_missed}/{trials} caught faults = {rate} (Wilson 95% CI {100 * lo:.1f}%-{100 * hi:.1f}%); "
              f"mean selected {stats['mean_selected_pct']}%")
        results.append(stats)
    if pooled_trials:
        # Repos are pooled as if their faults were independent draws: a summary, not a per-repo claim.
        lo, hi = wilson_interval(pooled_misses, pooled_trials)
        mean = round(100 * sum(pooled_fracs) / max(len(pooled_fracs), 1), 1)
        print(f"== pooled over {len(results)} repo(s): {pooled_misses}/{pooled_trials} caught faults missed = "
              f"{100 * pooled_misses / pooled_trials:.1f}% (Wilson 95% CI {100 * lo:.1f}%-{100 * hi:.1f}%); mean selected {mean}% (operator faults)")
    out = Path(a.out)
    out.write_text(json.dumps(results, indent=2))
    print(json.dumps(results, indent=2))
    announce_static_fallback(failures)


if __name__ == "__main__":
    main()
