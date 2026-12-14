#!/usr/bin/env python3
"""Regression test for the bench harness: a timeout must kill descendants that started their own
session (swift-test -> xctest does), not just the process group. Run: python3 bench/test_harness.py"""
import csv, io, json, os, re, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench


def alive(pid):
    if bench.WINDOWS:
        # Parse the PID column instead of searching the text: a substring match is true for 11234 when
        # asked about 1234, which would turn a survivor into a pass.
        out = subprocess.run(["tasklist", "/FO", "CSV", "/NH", "/FI", f"PID eq {pid}"], capture_output=True, text=True).stdout
        rows = list(csv.reader(io.StringIO(out)))
        return any(len(r) > 1 and r[1].strip() == str(pid) for r in rows)
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def source_selection_checks():
    # A Windows path arrives with "\": the directory exclusions must still apply, or the bench
    # mutates node_modules/target/.venv and then cannot restore what it changed.
    for p in ("\\node_modules\\date-fns\\index.js", "\\target\\debug\\x.rs", "\\.venv\\site.py", "\\tests\\test_a.py"):
        assert bench.is_test_path("ts", p), f"{p} should not be a mutation candidate"
    assert not bench.is_test_path("ts", "\\src\\index.js"), "product source must stay a candidate"
    # The venv pip has to be an absolute path: CreateProcess resolves a relative program against
    # bench.py's directory, not the clone's cwd, so it would not find the shim.
    assert os.path.isabs(bench.PIP.replace("{venv}", os.path.abspath("clone"))), bench.PIP
    print("ok: Windows-style paths are excluded from mutation candidates", flush=True)


def sql_checks():
    # Tests and fixtures are never mutated; sources are, including migrations and schema.
    for p in ("/test/a.sql", "/db/tests/b.sql", "/sql/users_test.sql", "/sql/test_users.sql", "/sql/a.test.sql"):
        assert bench.is_test_path("sql", p), f"{p} is a test, not a mutation candidate"
    for p in ("/sql/users.sql", "/migrations/001_init.sql"):
        assert not bench.is_test_path("sql", p), f"{p} is product source"
    # The bundled fixture is a git repo after materializing (mutants are restored with `git checkout`), has
    # mutable lines in its sources, and no `--` comment line is picked as a mutation.
    with tempfile.TemporaryDirectory() as d:
        dest = Path(d) / "sqlshop"
        bench.materialize_fixture("sqlshop", dest, dict(os.environ))
        tracked = subprocess.run(["git", "ls-files"], cwd=dest, capture_output=True, text=True).stdout.split()
        assert "sql/pricing.sql" in tracked and "test/pricing_test.sql" in tracked, tracked
        srcs = [p.relative_to(dest).as_posix() for p in bench.sources(dest, "sql")]
        assert srcs == ["sql/pricing.sql", "sql/reports.sql", "sql/schema.sql", "sql/stock.sql"], srcs
        _, cands = bench.candidates(dest / "sql" / "pricing.sql", "sql")
        assert cands, "pricing.sql must offer at least one mutation"
        (dest / "x.sql").write_text("-- a = b\nselect 1 = 1;\n")
        lines, cands = bench.candidates(dest / "x.sql", "sql")
        assert [i for i, *_ in cands] == [1], "a comment line is never mutated"
    # A host with no database makes the probe say why instead of letting the baseline fail obscurely.
    bad = dict(os.environ, PGHOST="/nonexistent-socket-dir", PGCONNECT_TIMEOUT="2")
    assert bench.database_reachable(bad) is not None
    print("ok: SQL sources, fixture and database probe", flush=True)


def output_decoding_check():
    # pnpm and vitest write UTF-8 on a cp1252 console; decoding a child's output with the locale
    # codec raised UnicodeDecodeError inside the reader thread and killed the whole run.
    rc, out, _ = bench.run([sys.executable, "-c", "import sys; sys.stdout.buffer.write(b'a\\x9db')"],
                           tempfile.gettempdir(), dict(os.environ), timeout=30)
    assert rc == 0 and "a" in out, (rc, out)
    print("ok: undecodable runner output does not crash the harness", flush=True)


def uv_environment_checks():
    # --uv-env only proves anything if the recordings can be attributed to the environment that was
    # named: a recording made through the stale `.venv` must be reported as the wrong interpreter.
    alt = "Coverage.py, version 7.6.0 with C extension; Python 3.12.7"
    stale = "Coverage.py, version 7.17.4 with C extension; Python 3.12.7"
    assert bench.wrong_environment([alt, alt], "7.6.0") == [], "recordings from the named environment must pass"
    assert bench.wrong_environment([alt, stale], "7.6.0") == [stale], "a .venv recording must be caught"
    assert bench.wrong_environment([], "7.6.0") == []
    with tempfile.TemporaryDirectory() as d:
        (Path(d) / ".trimtest").mkdir()
        (Path(d) / ".trimtest" / "map.json").write_text(json.dumps(dict(rec=dict(pytest={"tests/t.py": dict(tool=alt)}, mypy={}))))
        assert bench.recorded_tools(Path(d)) == [alt], "the stamps of every measured unit must be read"
        assert bench.recorded_tools(Path(d) / "missing") == [], "a repo without a map has no stamps"
    # The second environment lives inside the clone, so its site-packages are not product source: a
    # mutation there is not restorable and would fail the run rather than measure anything.
    assert bench.is_test_path("py", "\\envs\\uv-alt\\Lib\\site-packages\\coverage\\__init__.py")
    # The second environment sits beside the clone, not in it: inside the tree, pytest counts its
    # installed packages as project tests (jinja 24 -> 83) and the savings are measured against a
    # baseline that includes an environment. The value stays relative, so uv's own join is exercised.
    # resolve() first: on Windows an anchored path acquires the current drive, so the expectation
    # has to be built from the resolved clone rather than written out with a leading slash.
    clone = Path("/work/click").resolve()
    assert bench.alt_env_path(clone, "click") == clone.parent / "click-uv-alt"
    assert bench.alt_env_value(clone, "click") == "../click-uv-alt"
    assert clone not in bench.alt_env_path(clone, "click").parents, "the environment must not sit in the clone"
    assert not bench.is_test_path("py", "\\src\\click\\core.py")
    # On every recorded run, not only under --uv-env: recordings that no selection read mean the
    # static graph selected everything, so the run's zero misses say nothing about the recordings.
    assert bench.static_fallback([alt] * 42, 0), "recordings no selection used must be flagged"
    assert not bench.static_fallback([alt] * 42, 16)
    assert not bench.static_fallback([], 0), "a repo with no recorder must not be flagged"
    assert not bench.static_fallback([], 20)
    # `--stale-recordings` is how the red path is exercised on CI: the recordings stay in the map,
    # only the stamp naming their interpreter changes, so the guard must still see them as existing
    # (and refuse to count the selections that consequently came from the static graph).
    with tempfile.TemporaryDirectory() as d:
        (Path(d) / ".trimtest").mkdir()
        (Path(d) / ".trimtest" / "map.json").write_text(json.dumps(dict(rec=dict(pytest={"tests/a.py": dict(tool=alt, fp="f"), "tests/b.py": dict(tool=alt, fp="g"), "tests/c.py": dict(fp="h")}))))
        assert bench.stale_recordings(Path(d) / "missing") == 0, "a repo without a map has nothing to restamp"
        assert bench.stale_recordings(Path(d)) == 2, "every stamp that names an interpreter must be restamped"
        restamped = bench.recorded_tools(Path(d))
        assert len(restamped) == 2 and all(t != alt for t in restamped), restamped
        assert bench.static_fallback(restamped, 0), "restamped recordings must still count as existing"
        assert bench.stale_recordings(Path(d)) == 2, "restamping is idempotent, so a reused clone is fine"
    # A buried WARNING is not a failure: the run has to end non-zero and point at the repo.
    assert bench.static_fallback_repos([dict(repo="click", static_fallback=True), dict(repo="jinja")]) == ["click"]
    assert bench.static_fallback_repos([dict(repo="jinja")]) == []
    assert bench.static_fallback_repos([]) == []
    # `--tier static --coverage` selects the static graph on purpose, so it must not fail the run;
    # any other tier that reads no recording is the failure worth stopping on.
    assert bench.fallback_is_expected("static")
    assert not bench.fallback_is_expected("auto")
    try:
        bench.announce_static_fallback([("click", 42)])
    except SystemExit as e:
        assert e.code == 1, f"expected a failing exit status, got {e.code}"
    else:
        raise AssertionError("a run that never read a recording must exit non-zero")
    bench.announce_static_fallback([])  # nothing to report: no output, no exit
    print("ok: recordings are attributed to the environment that measured them", flush=True)


def xcode_checks():
    # Tests are never mutated (the bundles live under Tests/); the frameworks and the app are, and only their Swift.
    for p in ("/Tests/CoreTests/MoneyTests.swift", "/Tests/InventoryTests/SkuTests.m"):
        assert bench.is_test_path("swift", p), f"{p} is a test, not a mutation candidate"
    with tempfile.TemporaryDirectory() as d:
        dest = Path(d) / "xcodeshop"
        bench.materialize_fixture("xcodeshop", dest, dict(os.environ))
        tracked = subprocess.run(["git", "ls-files"], cwd=dest, capture_output=True, text=True).stdout.split()
        assert "Shop.xcodeproj/project.pbxproj" in tracked and "Tests/ShopTests/CheckoutTests.swift" in tracked, tracked
        srcs = [p.relative_to(dest).as_posix() for p in bench.sources(dest, "swift")]
        assert srcs == ["Core/Money.swift", "Core/Tax.swift", "Inventory/Stock.swift", "Shop/Checkout.swift", "Shop/main.swift"], srcs
        for f in ("Core/Money.swift", "Core/Tax.swift", "Inventory/Stock.swift", "Shop/Checkout.swift"):
            assert bench.candidates(dest / f, "swift")[1], f"{f} must offer at least one mutation"
    # A repo that needs a tool or a Mac is skipped with a reason instead of failing its baseline.
    cfg = bench.REPOS["xcodeshop"]
    assert bench.missing_tool(cfg, {"PATH": ""}, system="darwin") == "xcodebuild is not installed"
    assert bench.missing_tool(cfg, {"PATH": os.environ["PATH"]}, system="linux") == "needs macOS"
    assert bench.missing_tool(bench.REPOS["chi"], {"PATH": ""}) is None, "repos with no requirement always run"
    # The iOS twin is the same project on a simulator: same sources, a simulator requirement.
    ios = bench.REPOS["xcodeshopios"]
    assert ios["simulator"] == "iPhone" and ios["fixture"] == "xcodeshop-ios"
    # On a host without xcodebuild (e.g. Linux CI) the tool check short-circuits before the
    # simulator check, so either skip reason is acceptable there; on macOS with Xcode the
    # simulator precondition itself must be the reported reason.
    assert bench.missing_tool(dict(ios, simulator="NoSuchDevice"), dict(os.environ), system="darwin") in (None, "xcodebuild is not installed", "no NoSuchDevice simulator is installed")
    with tempfile.TemporaryDirectory() as d:
        dest = Path(d) / "ios"
        bench.materialize_fixture("xcodeshop-ios", dest, dict(os.environ))
        srcs = {p.relative_to(dest).as_posix() for p in bench.sources(dest, "swift")}
        assert {"Core/Money.swift", "Shop/Checkout.swift", "Shop/ShopApp.swift"} <= srcs and not any(s.startswith("Tests/") for s in srcs), srcs
    print("ok: Xcode fixture and tool precondition", flush=True)


def guard_checks():
    # A runner that stalls is cut off after the attempt budget, the device is reset, and the retry gets through.
    with tempfile.TemporaryDirectory() as d:
        mark = Path(d) / "first"
        script = f"import os,sys,time\nm=sys.argv[1]\nif not os.path.exists(m):\n    open(m,'w').close()\n    time.sleep(60)\nprint('ok')\n"
        (Path(d) / "s.py").write_text(script)
        cmd = [sys.executable, str(Path(d) / "s.py"), str(mark)]
        resets = []
        rc, out, spent = bench.guarded_run(cmd, d, dict(os.environ), timeout=120, attempt_timeout=2, reset=lambda env: resets.append(1))
        assert rc == 0 and out.strip() == "ok" and resets == [1] and spent < 30, (rc, out, resets, spent)
        # Hanging every time ends with rc 124 after exactly `attempts` tries, never the long timeout.
        hang = [sys.executable, "-c", "import time; time.sleep(60)"]
        resets.clear()
        rc, out, spent = bench.guarded_run(hang, d, dict(os.environ), timeout=120, attempt_timeout=1, attempts=2, reset=lambda env: resets.append(1))
        assert rc == 124 and resets == [1] and spent < 30, (rc, resets, spent)
        # An ordinary failure is returned at once, not retried; without a budget it is the plain `run()`.
        rc, _, _ = bench.guarded_run([sys.executable, "-c", "raise SystemExit(3)"], d, dict(os.environ), attempt_timeout=5, reset=lambda env: resets.append(2))
        assert rc == 3 and resets == [1]
        assert bench.guarded_run([sys.executable, "-c", "print(1)"], d, dict(os.environ))[0] == 0
    # A guarded repo's stalled run is inconclusive, never a catch (the loop in main() decides, so check the source).
    src = Path(bench.__file__).read_text()
    assert 'cfg.get("attempt_timeout") and 124 in (rc_full, rc_sub)' in src and '"INCONCLUSIVE"' in src
    assert bench.REPOS["xcodeshopios"]["attempt_timeout"] == 300 and "attempt_timeout" not in bench.REPOS["xcodeshop"]
    print("ok: a stalled runner is reset and retried, then given up on", flush=True)


def wilson_checks():
    # Known values, checked against the closed forms: 0 of 12 has upper bound z^2/(n+z^2) = 0.2425; 5 of 10 is
    # (0.2366, 0.7634); 10 of 10 has lower bound n/(n+z^2) = 0.7225.
    lo, hi = bench.wilson_interval(0, 12)
    assert abs(lo) < 1e-9 and abs(hi - 0.2425) < 1e-3, (lo, hi)
    lo, hi = bench.wilson_interval(5, 10)
    assert abs(lo - 0.2366) < 1e-3 and abs(hi - 0.7634) < 1e-3, (lo, hi)
    lo, hi = bench.wilson_interval(10, 10)
    assert abs(lo - 0.7225) < 1e-3 and abs(hi - 1.0) < 1e-9, (lo, hi)
    assert bench.wilson_interval(0, 0) == (0.0, 1.0), "no trials: nothing is known"
    for k, n in ((1, 12), (3, 12), (7, 15), (24, 24)):
        lo, hi = bench.wilson_interval(k, n)
        assert 0 <= lo <= k / n <= hi <= 1, (k, n, lo, hi)
    # More trials at the same rate make the interval narrower.
    lo1, hi1 = bench.wilson_interval(1, 12)
    lo2, hi2 = bench.wilson_interval(10, 120)
    assert hi2 - lo2 < hi1 - lo1, ((lo1, hi1), (lo2, hi2))
    # Trials are the faults the full suite caught (operator and structural); misses are a subset of them.
    stats = dict(caught_full=10, misses=[{}], structural=dict(caught=4, misses=[{}, {}]))
    assert bench.miss_counts(stats) == (16, 3), bench.miss_counts(stats)
    assert bench.miss_counts(dict(caught_full=0)) == (0, 0)
    print("ok: Wilson interval matches its closed forms; miss counts exclude faults the full suite survives", flush=True)


def extstate_fixture_checks():
    # The competitor-equivalent fixture materializes as a git repo, its sources offer mutations, and its tests pass
    # with no network: they only read a file named by SHOP_RATES.
    assert bench.REPOS["extstate"].get("fixture") == "extstate", bench.REPOS["extstate"]
    with tempfile.TemporaryDirectory() as d:
        dest = Path(d) / "extstate"
        bench.materialize_fixture("extstate", dest, dict(os.environ))
        tracked = subprocess.run(["git", "ls-files"], cwd=dest, capture_output=True, text=True).stdout.split()
        assert "shop/tax.py" in tracked and "tests/test_b_settings.py" in tracked, tracked
        srcs = [p.relative_to(dest).as_posix() for p in bench.sources(dest, "py")]
        assert srcs == ["shop/__init__.py", "shop/config.py", "shop/rates.py", "shop/tax.py"], srcs
        _, cands = bench.candidates(dest / "shop" / "tax.py", "py")
        assert [i + 1 for i, *_ in cands] == [9, 12], cands
        proc = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", "tests", "-t", "."],
                              cwd=dest, capture_output=True, text=True, timeout=120)
        assert proc.returncode == 0, proc.stderr[-800:]
    print("ok: extstate fixture loads, offers mutations, and its clean tree passes offline", flush=True)


def evidence_fixture_checks():
    # The Phase 5 fixtures are bundled projects with named edits. Each must materialize without build output, every edit must
    # still match a line of its file and change it (an edit that stops matching would silently turn into a clean result),
    # no edit may target a no-op, and a machine without the tool must skip the repo instead of failing.
    keys = ["phoenixshop", "uvworkspace", "pnpmworkspace", "dartmonorepo", "springshop", "railsengine", "phpunitshop", "dotnetshop"]
    for key in keys:
        cfg = bench.REPOS[key]
        assert cfg.get("fixture") and cfg.get("edits") and cfg.get("tool"), key
        assert bench.missing_tool(cfg, {"PATH": ""}) == f"{cfg['tool']} is not installed", key
        with tempfile.TemporaryDirectory() as d:
            dest = Path(d) / key
            bench.materialize_fixture(cfg["fixture"], dest, dict(os.environ))
            tracked = subprocess.run(["git", "ls-files"], cwd=dest, capture_output=True, text=True).stdout.split()
            junk = [t for t in tracked if re.search(r"(^|/)(deps|_build|node_modules|vendor|\.venv|\.dart_tool|bin|obj|build|\.gradle)/|lock\.(yaml|json)$|\.lock$", t)]
            assert not junk, (key, junk)
            seen = set()
            for edit in cfg["edits"]:
                f, lines, i, rx, rep = bench.named_edit(dest, edit)
                assert edit[0] in tracked, (key, edit[0])
                assert re.sub(rx, rep, lines[i], count=1) != lines[i], (key, edit)
                assert edit not in seen, (key, edit)
                seen.add(edit)
    # An edit that matches nothing stops the bench instead of being skipped.
    with tempfile.TemporaryDirectory() as d:
        (Path(d) / "f.txt").write_text("a = 1\n")
        assert bench.named_edit(Path(d), ("f.txt", "a = 1", "a = 2"))[2] == 0
        try:
            bench.named_edit(Path(d), ("f.txt", "b = 1", "b = 2"))
        except SystemExit as e:
            assert "does not match" in str(e)
        else:
            raise AssertionError("an edit with no matching line must fail loudly")
        # A replacement with a backslash is literal, not a regex group reference.
        f, lines, i, rx, rep = bench.named_edit(Path(d), ("f.txt", "1", "\\d"))
        assert re.sub(rx, rep, lines[i], count=1) == "a = \\d"
    # The dart fixture's full-run oracle runs every package's tests, not trimtest's own full run (see RESULTS.md).
    assert bench.REPOS["dartmonorepo"]["oracle"][0] == "sh"
    print("ok: evidence fixtures materialize clean, every named edit matches, missing tools skip", flush=True)


def main():
    source_selection_checks()
    sql_checks()
    xcode_checks()
    guard_checks()
    uv_environment_checks()
    output_decoding_check()
    wilson_checks()
    extstate_fixture_checks()
    evidence_fixture_checks()
    # Without the fix run() blocks forever on the orphaned child; fail instead of hanging.
    def hung():
        print("FAIL: run() hung after the timeout", flush=True)
        os._exit(1)

    watchdog = threading.Timer(30, hung)  # SIGALRM does not exist on Windows
    watchdog.daemon = True
    watchdog.start()
    # mkdtemp plus an error-tolerant cleanup: Windows cannot always delete the directory while the
    # killed descendant is still exiting, and that must not fail the harness.
    d = tempfile.mkdtemp()
    try:
        pidfile = Path(d) / "grandchild.pid"
        # The child starts a grandchild in a NEW session that spins forever, then waits on it.
        script = (
            "import os, subprocess, sys\n"
            "kw = dict(creationflags=subprocess.CREATE_NEW_PROCESS_GROUP) if os.name == 'nt' else dict(start_new_session=True)\n"
            f"p = subprocess.Popen([sys.executable, '-c', 'import time\\nwhile True: time.sleep(0.1)'], **kw)\n"
            f"open({str(pidfile)!r}, 'w').write(str(p.pid))\n"
            "p.wait()\n"
        )
        t = time.time()
        rc, out, _ = bench.run([sys.executable, "-c", script], d, dict(os.environ), timeout=3)
        elapsed = time.time() - t
        assert rc == 124, f"expected the timeout code, got {rc}"
        assert elapsed < 15, f"run() should return soon after the timeout, took {elapsed:.0f}s"
        pid = int(pidfile.read_text())
        # Give the kill a moment to land before deciding it did not.
        deadline = time.time() + 10
        while alive(pid) and time.time() < deadline:
            time.sleep(0.2)
        if alive(pid):
            bench.kill_tree(pid)
            raise SystemExit("FAIL: the grandchild in its own session survived the timeout")
    finally:
        shutil.rmtree(d, ignore_errors=True)
    print("ok: timeout kills grandchildren that started their own session")


if __name__ == "__main__":
    main()
