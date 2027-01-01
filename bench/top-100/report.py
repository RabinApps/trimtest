#!/usr/bin/env python3
"""Turn the raw results of the top-100 run into the tables next to this file and the data of the blog post's figures.

  repos.csv     one row per repository and trimtest version
  commits.csv   one row per replayed commit
  faults.csv    one row per planted change
  corrected.csv one row per repository whose result changes with the fixes made after the second run
  docs/src/data/top-100.json

  python3 bench/top-100/report.py --raw DIR --new DIR --fixed DIR

`--raw` holds the first run, with 0.1.14: `top100.json`, `detect/`, `replay/` and `faults/`. `--new` holds the second run of the same commits,
with 0.1.16: `replay/` and `speed.jsonl`, the times of `trimtest detect` with both versions. `--fixed` holds the same
commits again, with the fixes for the tests that 0.1.16 misses.
"""
import argparse, csv, json, re, statistics
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIRST, RELEASED = "0.1.14", "0.1.16"


def slug(repo):
    return repo.replace("/", "__")


def percent(part, whole):
    return round(100 * part / whole, 1)


def detection(text):
    if text.startswith("rc=124"):
        return "timed out"
    if text.startswith("rc=101"):
        return "crashed"
    tests = re.findall(r" files, (\d+) ", text)
    return "tests found" if any(map(int, tests)) else "no tests found"


def detect_seconds(path):
    """repo -> version -> median seconds of `trimtest detect`. Run 0 only filled the disk cache."""
    times = {}
    for run in map(json.loads, path.read_text().splitlines()):
        if run["n"] and run["rc"] == 0:
            times.setdefault(run["repo"], {}).setdefault(run["v"], []).append(run["seconds"])
    return {repo: {v: round(statistics.median(t), 2) for v, t in by.items()} for repo, by in times.items()}


def cause(commit):
    """Why a commit selected every test: the first reason trimtest gave, or the imports when it gave none."""
    reasons = [p["full_run_reason"] for p in commit["projects"] if p["total"] and p["full_run_reason"]]
    if not reasons:
        return "imports"
    path = reasons[0].split(" ")[0].strip("`")
    if "full-run trigger" not in reasons[0]:
        return "other"
    if ".github/" in path:
        return "CI workflow"
    name = path.rsplit("/", 1)[-1]
    manifests = ("package.json", "package-lock.json", "pyproject.toml", "Cargo.lock", "Cargo.toml", "go.mod", "go.sum", "uv.lock", "setup.py", "build.gradle", "pubspec.yaml", "pubspec.lock")
    return "dependency file" if name in manifests or name.startswith(("pnpm-", "requirements")) else "other"


def failure(error):
    return "timed out after 10 minutes" if "exit 124" in error else "no tests at this commit" if "no supported" in error else "trimtest crashed" if "exit 101" in error else "failed"


def repo_row(repo, version, detected, replay):
    commits = replay.get("commits", [])
    done = [c for c in commits if "error" not in c and c["total"]]
    errors = Counter(failure(c["error"]) for c in commits if "error" in c)
    selected, total = sum(c["selected"] for c in done), sum(c["total"] for c in done)
    return {
        "repo": repo, "trimtest": version, "commit": replay["head"], "detection": detected, "commits": len(done),
        "whole_suite": sum(c["selected"] == c["total"] for c in done), "nothing": sum(c["selected"] == 0 for c in done),
        "selected": selected, "total": total, "skipped_percent": percent(total - selected, total) if total else "",
        "median_seconds": round(statistics.median(c["select_seconds"] for c in done), 1) if done else "",
        "out_of_time": "yes" if replay.get("stopped") else "", "errors": "; ".join(f"{n} x {e}" for e, n in errors.items()),
    }


def commit_rows(repo, version, replay):
    for c in replay.get("commits", []):
        row = {"repo": repo, "trimtest": version, "commit": c["commit"], "parent": c["parent"], "date": c["date"], "seconds": c["select_seconds"]}
        if "error" in c:
            yield {**row, "error": failure(c["error"])}
        else:
            whole = c["total"] and c["selected"] == c["total"]
            yield {**row, "changed_files": c["changed_files"], "selected": c["selected"], "total": c["total"], "whole_suite_because": cause(c) if whole else "", "error": ""}


def fault_rows(repo, day_one, recorded):
    """Random and security-related picks can overlap; a changed line counts once."""
    key = lambda f: (f["file"], f["line"])
    with_recording = {key(f): f for f in recorded}
    seen = {}
    for f in day_one:
        seen.setdefault(key(f), f)
    for k, f in seen.items():
        r = with_recording.get(k, {})
        yield {"repo": repo, "file": f["file"], "line": f["line"], "before": f["before"], "after": f["after"], "verdict": f["verdict"],
               "suite_crashed": "yes" if "suite_crash" in f else "", "selected": f["selected"], "failing_test_files": len(f.get("failing_files", [])),
               "recorded_verdict": r.get("verdict", ""), "recorded_selected": r.get("selected", "")}


def corrected_rows(folder, released):
    """The repositories in which the fixes select more, compared over the same commits."""
    for r in released:
        path = folder / f"{slug(r['repo'])}.json"
        if not path.exists():
            continue
        done = [c for c in json.loads(path.read_text()) if "error" not in c and c["total"]]
        selected, total = sum(c["selected"] for c in done), sum(c["total"] for c in done)
        assert (len(done), total) == (r["commits"], r["total"]), r["repo"]
        if selected != r["selected"]:
            yield {"repo": r["repo"], "commits": len(done), "total": total, "selected_0.1.16": r["selected"], "skipped_percent_0.1.16": r["skipped_percent"],
                   "selected_fixed": selected, "skipped_percent_fixed": percent(total - selected, total)}


def write_csv(name, rows):
    with open(HERE / name, "w", newline="") as out:
        w = csv.DictWriter(out, list(rows[0]), lineterminator="\n")
        w.writeheader()
        w.writerows(rows)


def main():
    args = argparse.ArgumentParser()
    args.add_argument("--raw", type=Path, required=True)
    args.add_argument("--new", type=Path, required=True)
    args.add_argument("--fixed", type=Path, required=True)
    args = args.parse_args()
    load = lambda p: json.loads(p.read_text())
    pinned = load(args.raw / "top100.json")["repos"]
    repos, commits, faults, summary = [], [], [], []
    for repo in pinned:
        found = detection((args.raw / f"detect/{slug(repo)}.txt").read_text())
        replay = load(args.raw / f"replay/{slug(repo)}.json")
        repos.append(repo_row(repo, FIRST, found, replay))
        commits += commit_rows(repo, FIRST, replay)
        replay = load(args.new / f"replay/{slug(repo)}.json")
        assert "setup_error" not in replay, (repo, replay["setup_error"])
        repos.append(repo_row(repo, RELEASED, detection(f"rc={replay['detect_rc']}\n{replay['detect']}"), replay))
        commits += commit_rows(repo, RELEASED, replay)
        path = args.raw / f"faults/{slug(repo)}.faults.json"
        if path.exists():
            recorded = path.with_name(path.name.replace(".faults.", ".recorded-faults."))
            rows = list(fault_rows(repo, load(path)["faults"], load(recorded)["faults"] if recorded.exists() else []))
            faults += rows
            tests = next(c["total"] for c in load(args.raw / f"replay/{slug(repo)}.json")["commits"] if "total" in c)
            caught = [f for f in rows if f["verdict"] == "caught"]
            could_miss = [f for f in caught if not f["suite_crashed"] and f["selected"] < tests]
            measured = [f for f in rows if f["recorded_verdict"]]
            summary.append({
                "repo": repo, "tests": tests, "changes": len(rows), "caught": len(caught), "missed": sum(f["verdict"] == "missed" for f in rows),
                "could_miss": len(could_miss), "under_half": sum(f["selected"] < tests / 2 for f in could_miss), "unnoticed": sum(f["verdict"] == "untested" for f in rows),
                "no_verdict": sum(f["verdict"] in ("timeout", "build_error") for f in rows), "median_selected": statistics.median(f["selected"] for f in caught),
                "recorded": len(measured), "recorded_missed": sum(f["recorded_verdict"] == "missed" for f in measured),
            })
    released = [r for r in repos if r["trimtest"] == RELEASED]
    corrected = list(corrected_rows(args.fixed, released))
    for name, rows in (("repos.csv", repos), ("commits.csv", commits), ("faults.csv", faults), ("corrected.csv", corrected)):
        write_csv(name, rows)

    fixed = {r["repo"]: r["skipped_percent_fixed"] for r in corrected}
    speed = detect_seconds(args.new / "speed.jsonl")
    results = [r for r in released if r["skipped_percent"] != ""]
    full = [r for r in results if not r["out_of_time"]]
    data = {
        "detection": dict(Counter(r["detection"] for r in released)),
        "results": len(results), "median": round(statistics.median(r["skipped_percent"] for r in results), 1),
        "median_corrected": round(statistics.median(fixed.get(r["repo"], r["skipped_percent"]) for r in results), 1), "corrected": corrected,
        "median_all_commits": round(statistics.median(r["skipped_percent"] for r in full), 1), "out_of_time": len(results) - len(full),
        "median_first": round(statistics.median(r["skipped_percent"] for r in repos if r["trimtest"] == FIRST and r["skipped_percent"] != ""), 1),
        "commits": sum(r["commits"] for r in results), "whole_suite": sum(r["whole_suite"] for r in results), "nothing": sum(r["nothing"] for r in results),
        "causes": dict(Counter(c["whole_suite_because"] for c in commits if c["trimtest"] == RELEASED and c.get("whole_suite_because")).most_common()),
        "faults": summary, "fault_totals": {k: sum(f[k] for f in summary) for k in summary[0] if k not in ("repo", "tests", "median_selected")},
        "speed": [{"repo": repo, **times} for repo, times in speed.items()],
        "repos": [{k: r[k] for k in ("repo", "trimtest", "detection", "commits", "whole_suite", "skipped_percent", "median_seconds", "out_of_time")} for r in repos],
    }
    out = HERE.parent.parent / "docs/src/data/top-100.json"
    out.parent.mkdir(exist_ok=True)
    out.write_text(json.dumps(data, indent=1) + "\n")
    print(json.dumps({k: v for k, v in data.items() if k not in ("repos", "speed")}, indent=1))


main()
