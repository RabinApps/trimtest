# The review of a release pull request (packaging/release/review.py). python3 -m unittest discover -s packaging/pypi -v
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CI = (REPO / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
ENTRY = "- A fix that\n  takes two lines.\n"

# Stands in for `gh`: prints the next list of check runs in $RUNS, and the last one from then on.
GH = """#!{python}
import json, os
left = json.load(open(os.environ["RUNS"]))
for row in left[0]: print(json.dumps(row))
if left[1:]: json.dump(left[1:], open(os.environ["RUNS"], "w"))
"""


def files(version, fragments, changelog):
    section = f"# Changelog\n\n{changelog}## 1.2.2 - 2026-01-01\n\n- Old.\n"
    lock = f'[[package]]\nname = "trimtest-core"\nversion = "{version}"\n\n[[package]]\nname = "other"\nversion = "1.2.3"\nsource = "registry"\n'
    return {
        "Cargo.toml": f'[workspace.package]\nversion = "{version}"\n',
        "crates/core/Cargo.toml": '[package]\nname = "trimtest-core"\n',
        "crates/cli/Cargo.toml": f'[package]\nname = "trimtest"\n[dependencies]\ntrimtest-core = {{ path = "../core", version = "{version}" }}\nserde = "1"\n',
        "Cargo.lock": lock,
        "fuzz/Cargo.lock": lock,
        "trimfuzz/Cargo.lock": lock,
        "cmd/trimtest/main.go": f'package main\n\nconst version = "{version}"\n',
        "README.md": f"curl trimtest/v{version}/install.sh | TRIMTEST_VERSION=v{version} sh\n",
        "docs/src/content/docs/start/install.md": f"`@trimtest/cli@{version}`, `trimtest=={version}`\n",
        "docs/src/content/docs/reference/cli.md": f"Generated (version {version}).\n",
        "docs/src/content/docs/trust/changelog.md": f"---\ntitle: Changelog\n---\n{section}",
        "CHANGELOG.md": section,
        "changelog.d/README.md": "How to.\n",
        **fragments,
    }


def before():
    return files("1.2.3", {"changelog.d/fix.md": ENTRY}, "")


def after(version="1.2.4"):
    return files(version, {}, f"## {version} - 2026-02-02\n\n{ENTRY}\n")


class WorkflowTest(unittest.TestCase):
    def test_the_review_waits_for_every_other_job_and_only_covers_develop(self):
        parts = re.split(r"^  ([\w-]+):\n", CI.split("\njobs:\n", 1)[1], flags=re.M)
        jobs = dict(zip(parts[1::2], parts[2::2]))
        review = jobs.pop("release-review")
        needs = re.search(r"^    needs: \[(.*)\]$", review, re.M).group(1).split(", ")
        self.assertEqual(sorted(needs), sorted(jobs))
        self.assertIn("if: ${{ always() && github.event_name == 'pull_request' && github.base_ref == 'develop' }}", review)
        self.assertNotIn("write", review)


class ReviewTest(unittest.TestCase):
    def review(self, new, runs=(), needs=None, tag=None, tries=1):
        """Commits `before()`, then `new`, and reviews the second commit. `runs` is one list of check runs per question."""
        with tempfile.TemporaryDirectory() as tmp:
            repo, gh, answers = Path(tmp) / "repo", Path(tmp) / "bin" / "gh", Path(tmp) / "runs"
            repo.mkdir()
            gh.parent.mkdir()
            gh.write_text(GH.format(python=sys.executable))
            gh.chmod(gh.stat().st_mode | stat.S_IXUSR)
            answers.write_text(json.dumps(list(runs) or [[]]))

            def git(*args):
                identity = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]
                return subprocess.run(["git", *identity, *args], cwd=repo, check=True, capture_output=True, text=True).stdout.strip()

            git("init", "-q")
            git("remote", "add", "origin", str(repo))
            shas = []
            for tree in (before(), new):
                for old in git("ls-files").splitlines():
                    (repo / old).unlink()
                for name, text in tree.items():
                    (repo / name).parent.mkdir(parents=True, exist_ok=True)
                    (repo / name).write_text(text)
                git("add", "-A")
                git("commit", "-q", "--allow-empty", "-m", "c")
                shas.append(git("rev-parse", "HEAD"))
            if tag:
                git("tag", tag)
            env = {
                **os.environ,
                "PATH": f"{gh.parent}{os.pathsep}{os.environ['PATH']}",
                "RUNS": str(answers),
                "BASE_SHA": shas[0],
                "HEAD_SHA": shas[1],
                "GH_REPO": "o/r",
                "NEEDS": json.dumps(needs or {"test": {"result": "success"}}),
                "TRIES": str(tries),
                "PAUSE": "0",
            }
            return subprocess.run([sys.executable, str(REPO / "packaging" / "release" / "review.py")], cwd=repo, env=env, capture_output=True, text=True)

    def assert_refused(self, result, *problems):
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        found = [line.split("::", 2)[2] for line in result.stdout.splitlines() if line.startswith("::error")]
        self.assertEqual(len(found), len(problems), found)
        for problem in problems:
            self.assertTrue(any(problem in line for line in found), f"{problem!r} not in {found}")

    def test_a_complete_release_passes(self):
        result = self.review(after(), runs=[[["test", "completed", "success"], ["docs", "completed", "skipped"]]])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("1.2.4 is ready to merge into develop", result.stdout)

    def test_a_pull_request_that_is_not_a_release_passes_whatever_else_failed(self):
        result = self.review(before(), needs={"test": {"result": "failure"}})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("not a release", result.stdout)

    def test_a_version_left_behind_is_named(self):
        for path in ("crates/cli/Cargo.toml", "Cargo.lock", "fuzz/Cargo.lock", "trimfuzz/Cargo.lock", "cmd/trimtest/main.go"):
            with self.subTest(path):
                self.assert_refused(self.review({**after(), path: before()[path]}), f"{path}: ")
        path = "docs/src/content/docs/reference/cli.md"
        self.assert_refused(self.review({**after(), path: before()[path]}), "npm run gen:cli")

    def test_an_install_command_for_the_old_version_is_named_but_prose_is_not(self):
        for path in ("README.md", "docs/src/content/docs/start/install.md"):
            with self.subTest(path):
                self.assert_refused(self.review({**after(), path: before()[path]}), f"{path}:1 still installs 1.2.3")
        prose = {**after(), "README.md": "1.2.3 also needed glibc. `@trimtest/cli@1.2.30`\n"}
        self.assertEqual(self.review(prose).returncode, 0)

    def test_a_version_that_cannot_be_released_is_refused(self):
        self.assert_refused(self.review(after(), tag="v1.2.4"), "the tag v1.2.4 already exists")
        self.assert_refused(self.review(after("1.2.1")), "1.2.1 is lower than 1.2.3")
        result = self.review(after("next"))
        self.assertIn("'next' is not a version", result.stdout)
        self.assertEqual(result.returncode, 1)

    def test_a_changelog_that_is_not_folded_is_refused(self):
        self.assert_refused(self.review({**after(), "changelog.d/late.md": "- Late.\n"}), "still holds late.md")
        lost = files("1.2.4", {}, "## 1.2.4 - 2026-02-02\n\n- Something else.\n\n")
        self.assert_refused(self.review(lost), "lacks the entry of changelog.d/fix.md")
        page = "docs/src/content/docs/trust/changelog.md"
        self.assert_refused(self.review({**after(), page: before()[page]}), "does not match CHANGELOG.md")
        undated = files("1.2.4", {}, f"## 1.2.4\n\n{ENTRY}\n")
        self.assert_refused(self.review(undated), "not with 1.2.4 and a date")

    def test_a_job_that_did_not_succeed_is_refused(self):
        for outcome in ("failure", "cancelled", "skipped"):
            needs = {"test": {"result": "success"}, "test-macos": {"result": outcome}}
            self.assert_refused(self.review(after(), needs=needs), f"the job test-macos ended as {outcome}")

    def test_a_failed_check_of_another_workflow_is_refused(self):
        runs = [["trimfuzz", "completed", "failure"], ["release-review", "in_progress", None]]
        self.assert_refused(self.review(after(), runs=[runs]), "the check trimfuzz ended as failure")

    def test_it_waits_for_other_workflows_but_not_forever(self):
        running, done = [["docs", "in_progress", None]], [["docs", "completed", "success"]]
        self.assertEqual(self.review(after(), runs=[running, done], tries=3).returncode, 0)
        self.assert_refused(self.review(after(), runs=[running], tries=2), "the check docs has not finished")


if __name__ == "__main__":
    unittest.main()
