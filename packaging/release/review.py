#!/usr/bin/env python3
"""Reviews a release pull request into develop; the `release-review` job of ci.yml runs it after every other job.

    BASE_SHA=... HEAD_SHA=... NEEDS='${{ toJSON(needs) }}' python3 packaging/release/review.py

A pull request that leaves the version alone is not a release and passes. For a release it fails unless the version is the
same everywhere, the changelog holds every entry, and no check on the commit failed. It approves, merges and publishes
nothing: the `release` environment of release.yml still asks a person before any package is published.
Needs the base commit in the history, and `gh` with GH_TOKEN and GH_REPO.
"""
import json
import os
import re
import subprocess
import sys
import time
import tomllib
from pathlib import Path

JOB = "release-review"
FINE = {"success", "skipped", "neutral"}
VERSION = re.compile(r"(\d+)\.(\d+)\.(\d+)(-[0-9A-Za-z.-]+)?")
PINNED_IN = ["README.md", "examples", "docs/src/components", "docs/src/content/docs"]


def run(*args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, text=True, encoding="utf-8").stdout


def read(path):
    return Path(path).read_text(encoding="utf-8")


def workspace_version(cargo_toml):
    return tomllib.loads(cargo_toml)["workspace"]["package"]["version"]


def order(version):
    """Sorts a pre-release before the release it leads to."""
    match = VERSION.fullmatch(version)
    return (*map(int, match.group(1, 2, 3)), match.group(4) is None) if match else None


def version_problems(old, new):
    problems = []
    if order(new) is None:
        return [f"Cargo.toml: '{new}' is not a version like 1.2.3"]
    if order(new) < order(old):
        problems.append(f"Cargo.toml: {new} is lower than {old}, the version on the base branch")
    if run("git", "ls-remote", "--tags", "origin", f"refs/tags/v{new}").strip():
        problems.append(f"the tag v{new} already exists")

    manifests = {path: tomllib.loads(read(path)) for path in sorted(Path("crates").glob("*/Cargo.toml"))}
    names = {manifest["package"]["name"] for manifest in manifests.values()}
    for path, manifest in manifests.items():
        for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, spec in manifest.get(kind, {}).items():
                if name in names and isinstance(spec, dict) and spec.get("version", new) != new:
                    problems.append(f"{path}: {name} is {spec['version']}, not {new}")
    for path in ("Cargo.lock", "fuzz/Cargo.lock", "trimfuzz/Cargo.lock"):
        for package in tomllib.loads(read(path))["package"]:
            if package["name"] in names and "source" not in package and package["version"] != new:
                problems.append(f"{path}: {package['name']} is {package['version']}, not {new}")

    go = re.search(r'^const version = "([^"]+)"$', read("cmd/trimtest/main.go"), re.M)
    if not go or go.group(1) != new:
        problems.append(f"cmd/trimtest/main.go: version is {go.group(1) if go else 'missing'}, not {new}")
    if f"(version {new})" not in read("docs/src/content/docs/reference/cli.md"):
        problems.append(f"docs/src/content/docs/reference/cli.md is not generated from {new}: run `npm run gen:cli` in docs/")
    return problems + pin_problems(old)


def pin_problems(old):
    """Install commands that still name the previous release. Prose may name it, so only the forms of a pin count."""
    pin = re.compile(rf'(?:VERSION(?:=| = ")v|trimtest/v|@v?|==|trimtest:|--version ){re.escape(old)}(?![\w.-]*\d)')
    problems = []
    for root in map(Path, PINNED_IN):
        for path in sorted(root.rglob("*")) if root.is_dir() else [root]:
            if path.suffix not in (".md", ".mdx", ".yml") or path.name == "changelog.md":
                continue
            for number, line in enumerate(read(path).splitlines(), 1):
                if pin.search(line):
                    problems.append(f"{path}:{number} still installs {old}")
    return problems


def newest_section(changelog):
    """The heading and the text of the first version in a changelog."""
    match = re.search(r"^## (.+?)\n(.*?)(?=^## |\Z)", changelog, re.M | re.S)
    return (match.group(1), match.group(2)) if match else ("", "")


def changelog_problems(base, new):
    problems = []
    heading, text = newest_section(read("CHANGELOG.md"))
    if not re.fullmatch(rf"{re.escape(new)} - \d{{4}}-\d\d-\d\d", heading):
        problems.append(f"CHANGELOG.md starts with '{heading}', not with {new} and a date")
    if not re.search(r"^- ", text, re.M):
        problems.append(f"CHANGELOG.md has no entry for {new}")
    if newest_section(read("docs/src/content/docs/trust/changelog.md")) != (heading, text):
        problems.append("docs/src/content/docs/trust/changelog.md does not match CHANGELOG.md")
    left = sorted(path.name for path in Path("changelog.d").glob("*.md") if path.name != "README.md")
    if left:
        problems.append(f"changelog.d still holds {', '.join(left)}: run node docs/scripts/release-changelog.mjs {new}")
    for path in run("git", "ls-tree", "--name-only", base, "changelog.d/").split():
        if path.endswith(".md") and path != "changelog.d/README.md" and Path(path).name not in left:
            if run("git", "show", f"{base}:{path}").strip() not in text:
                problems.append(f"CHANGELOG.md lacks the entry of {path}")
    return problems


def check_runs(head):
    pages = run("gh", "api", "--paginate", f"repos/{os.environ['GH_REPO']}/commits/{head}/check-runs?per_page=100", "--jq", ".check_runs[] | [.name, .status, .conclusion] | @json")
    return [row for row in map(json.loads, pages.splitlines()) if row[0] != JOB]


def check_problems(needs, head, tries, pause):
    """The jobs of this workflow have ended. Other workflows may still be running, so they get some time to finish."""
    problems = [f"the job {name} ended as {job['result']}" for name, job in sorted(needs.items()) if job["result"] != "success"]
    for attempt in range(tries):
        runs = check_runs(head)
        waiting = sorted({name for name, status, _ in runs if status != "completed"})
        if not waiting:
            break
        if attempt + 1 < tries:
            time.sleep(pause)
    problems += [f"the check {name} ended as {result}" for name, status, result in sorted(runs, key=str) if status == "completed" and result not in FINE]
    return problems + [f"the check {name} has not finished; run this job again when it has" for name in waiting]


def main():
    base = os.environ["BASE_SHA"]
    old, new = workspace_version(run("git", "show", f"{base}:Cargo.toml")), workspace_version(read("Cargo.toml"))
    if new == old:
        print(f"not a release: the version stays {old}")
        return 0
    print(f"reviewing the release of {new} (after {old})")
    problems = version_problems(old, new) + changelog_problems(base, new)
    problems += check_problems(
        json.loads(os.environ["NEEDS"]), os.environ["HEAD_SHA"], int(os.environ.get("TRIES", "40")), float(os.environ.get("PAUSE", "30"))
    )
    for problem in problems:
        print(f"::error title=Release {new}::{problem}")
    if not problems:
        print(f"{new} is ready to merge into develop")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
