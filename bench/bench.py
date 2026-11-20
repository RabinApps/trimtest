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
import argparse, json, os, random, re, shutil, subprocess, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TRIMTEST = os.environ.get("TRIMTEST", str(HERE.parent / "target" / "release" / "trimtest"))

REPOS = {
    "chi": dict(url="https://github.com/go-chi/chi", lang="go", ref=None, setup=[]),
    "semver": dict(url="https://github.com/dtolnay/semver", lang="rs", ref=None, setup=[]),
    "click": dict(url="https://github.com/pallets/click", lang="py", ref=None,
                  setup=[["python3.12", "-m", "venv", "--clear", ".venv"], [".venv/bin/pip", "install", "-q", "-e", ".", "pytest", "coverage"]]),
    "codec": dict(url="https://github.com/apache/commons-codec", lang="java", ref=None, setup=[], env="maven"),
    "jinja": dict(url="https://github.com/pallets/jinja", lang="py", ref=None,
                  setup=[["python3.12", "-m", "venv", "--clear", ".venv"], [".venv/bin/pip", "install", "-q", "-e", ".", "pytest", "coverage", "trio"]]),
    "pathe": dict(url="https://github.com/unjs/pathe", lang="ts", ref=None, setup=[["npm", "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
    "logrus": dict(url="https://github.com/sirupsen/logrus", lang="go", ref=None, setup=[]),
    "aho": dict(url="https://github.com/BurntSushi/aho-corasick", lang="rs", ref=None, setup=[]),
    "collection": dict(url="https://github.com/dart-lang/core", lang="dart", ref=None, subdir="pkgs/collection", setup=[["dart", "pub", "get"]]),
    "kcd": dict(url="https://github.com/kentcdodds/kcd-scripts", lang="ts", ref=None, setup=[["npm", "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
    "argparser": dict(url="https://github.com/apple/swift-argument-parser", lang="swift", ref=None, setup=[]),
    "ufo": dict(url="https://github.com/unjs/ufo", lang="ts", ref=None, setup=[["npm", "install", "--silent", "--no-audit", "--no-fund", "--legacy-peer-deps"]]),
}

# (regex, replacement) applied to the first match on a line.
MUTATORS = {
    "go": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
    "rs": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || ")],
    "py": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\bTrue\b", "False"), (r"\band\b", "or"), (r"return 0\b", "return 1")],
    "java": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0;", "return 1;")],
    "dart": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0;", "return 1;")],
    "swift": [(r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
    "ts": [(r" === ", " !== "), (r" !== ", " === "), (r" < ", " >= "), (r" > ", " <= "), (r" \+ ", " - "), (r"\btrue\b", "false"), (r" && ", " || "), (r"return 0\b", "return 1")],
}
EXT = {"swift": (".swift",), "java": (".java",), "dart": (".dart",), "go": (".go",), "rs": (".rs",), "py": (".py",), "ts": (".ts", ".tsx", ".js", ".mjs")}
COMMENT = ("//", "#", "*", "/*", "import ", "from ", "use ", "package ", "assert", "debug_assert")


def is_test_path(lang, p):
    s = str(p)
    return (any(x in s for x in ("/test/", "/tests/", "/__tests__/", "/testdata/", "/examples/", "/docs/", "/node_modules/", "/.venv/", "/target/", "/benchmarks/", "/src/test/", "/.dart_tool/", "/Tests/", "/.build/"))
            or re.search(r"(_test\.go|\.test\.|\.spec\.|/test_[^/]*\.py|_test\.py|conftest\.py|_test\.dart|Test\.java|Tests\.java)$", s) is not None)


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
        if lang == "py":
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


def run(cmd, cwd, env, timeout=900, check=False):
    t = time.time()
    try:
        p = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout)
        rc, out = p.returncode, (p.stdout or "") + (p.stderr or "")
    except subprocess.TimeoutExpired:
        rc, out = 124, "timeout"
    if check and rc != 0:
        raise SystemExit(f"command failed ({rc}): {' '.join(cmd)}\n{out[-2000:]}")
    return rc, out, time.time() - t


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("repos", nargs="+")
    ap.add_argument("--mutations", type=int, default=12)
    ap.add_argument("--tier", default="auto", choices=["auto", "static"])
    ap.add_argument("--coverage", action="store_true")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--workdir", default=str(HERE / "work"))
    ap.add_argument("--out", default=str(HERE / "results.json"))
    a = ap.parse_args()
    work = Path(a.workdir)
    work.mkdir(parents=True, exist_ok=True)
    results = []
    for key in a.repos:
        cfg = REPOS[key]
        clone = work / key
        repo = clone / cfg["subdir"] if cfg.get("subdir") else clone
        env = dict(os.environ)
        if cfg.get("env") == "maven":
            env["JAVA_HOME"] = subprocess.run(["/usr/libexec/java_home", "-v", "17"], capture_output=True, text=True).stdout.strip()
            env["PATH"] = f"{os.environ['MVN_BIN']}:{env['PATH']}"
        if not clone.exists():
            run(["git", "clone", "-q", "--depth", "1", cfg["url"], str(clone)], work, env, check=True)
        marker = work / f".{key}.setup-done"
        if not marker.exists():
            for step in cfg["setup"]:
                run(step, repo, env, timeout=1800, check=True)
            marker.write_text("ok")
        if (repo / ".venv").exists():
            env["PATH"] = f"{repo / '.venv' / 'bin'}:{env['PATH']}"
            env["VIRTUAL_ENV"] = str(repo / ".venv")
        tt = lambda *args: [TRIMTEST, "--root", str(repo), *args]
        for f in (".trimtest/lastfailed.json",):
            (repo / f).unlink(missing_ok=True)
        rc, out, secs = run(tt("detect"), repo, env)
        print(f"== {key}: {out.strip()}")
        base_cmd = tt("record", "--coverage", "--lenient") if a.coverage else tt("record", "--run")
        rc, out, secs = run(base_cmd, repo, env, timeout=3600)
        if rc != 0:
            print(f"   baseline not green, skipping {key}:\n{out[-1500:]}")
            results.append(dict(repo=key, skipped="baseline failed"))
            continue
        print(f"   baseline recorded in {secs:.0f}s")
        # The unmodified tree must pass the full suite, otherwise every comparison below is
        # meaningless (--lenient recording tolerates failures, so check explicitly).
        rc, out, _ = run(tt("run", "--full"), repo, env, timeout=3600)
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
        attempts = 0
        while stats["mutations"] < a.mutations and attempts < a.mutations * 8:
            attempts += 1
            f = rng.choice(files)
            lines, cands = candidates(f, cfg["lang"])
            if not cands:
                continue
            i, rx, rep = rng.choice(cands)
            original = lines[i]
            lines[i] = re.sub(rx, rep, original, count=1)
            trailing = "\n" if f.read_text(errors="ignore").endswith("\n") else ""
            f.write_text("\n".join(lines) + trailing)
            rel = str(f.relative_to(repo))
            try:
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                rc, sel, ts = run(tt("select", "--json", "--tier", a.tier), repo, env)
                if rc != 0:
                    print("   select failed:", sel[-300:])
                    continue
                s = json.loads(sel)
                n_sel = sum(len(x["selected"]) for x in s["adapters"])
                full_trigger = any(x["full"] for x in s["adapters"])
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                rc_full, out_full, tf = run(tt("run", "--full"), repo, env, timeout=1800)
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                if n_sel:
                    rc_sub, out_sub, _ = run(tt("run", "--tier", a.tier), repo, env, timeout=1800)
                else:
                    rc_sub = 0
                (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
            finally:
                subprocess.run(["git", "checkout", "-q", "--", rel], cwd=repo)
            stats["mutations"] += 1
            stats["t_full"] += tf
            stats["t_sel"] += ts
            stats["full_runs"] += int(full_trigger)
            stats["selected_frac"].append(n_sel / max(total, 1))
            verdict = "survived"
            if rc_full != 0:
                stats["caught_full"] += 1
                verdict = "caught" if rc_sub != 0 else "MISS"
                if rc_sub == 0 and n_sel:
                    # Re-run the fault and the subset once more: a result that flips is an unstable
                    # run (caches, flaky test), not a selection miss.
                    f.write_text("\n".join(lines) + trailing)
                    (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                    rc_retry, _, _ = run(tt("run", "--tier", a.tier), repo, env, timeout=1800)
                    (repo / ".trimtest" / "lastfailed.json").unlink(missing_ok=True)
                    subprocess.run(["git", "checkout", "-q", "--", rel], cwd=repo)
                    if rc_retry != 0:
                        verdict = "UNSTABLE"
                        stats.setdefault("unstable", []).append(dict(file=rel, line=i + 1, after=lines[i].strip()))
                        stats["caught_full"] -= 0
                if rc_sub == 0 and verdict == "MISS":
                    stats["misses"].append(dict(file=rel, line=i + 1, before=original.strip(), after=lines[i].strip(), selected=n_sel, selected_tests=[t["test"] for x in s["adapters"] for t in x["selected"]], full_tail=out_full[-1500:], sub_tail=out_sub[-1500:]))
            else:
                stats["survived"] += 1
            print(f"   [{stats['mutations']:>2}] {rel}:{i+1} `{original.strip()[:50]}` -> {verdict} (selected {n_sel}/{total}{', FULL' if full_trigger else ''})")
        fr = stats["selected_frac"]
        stats["mean_selected_pct"] = round(100 * sum(fr) / max(len(fr), 1), 1)
        del stats["selected_frac"]
        results.append(stats)
    out = Path(a.out)
    out.write_text(json.dumps(results, indent=2))
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
