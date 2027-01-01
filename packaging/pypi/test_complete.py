# The final check of a release (packaging/release/complete.py). python3 -m unittest discover -s packaging/pypi -v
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
WORKFLOW = (REPO / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
CHANNELS = ["crates", "homebrew", "npm", "pub", "publish", "pypi", "winget"]

# Stands in for `gh`: prints $OPEN for `issue list` and logs every other call.
GH = """#!{python}
import json, os, sys
if sys.argv[1:3] == ["issue", "list"]:
    print(os.environ["OPEN"])
else:
    open(os.environ["LOG"], "a").write(json.dumps(sys.argv[1:]) + "\\n")
sys.exit(int(os.environ["GH_EXIT"]))
"""


def jobs():
    """Each job of release.yml: its name and its text."""
    parts = re.split(r"^  ([\w-]+):\n", WORKFLOW.split("\njobs:\n", 1)[1], flags=re.M)
    return dict(zip(parts[1::2], parts[2::2]))


def needs(text):
    match = re.search(r"^    needs: \[?([^\]\n]*)\]?$", text, re.M)
    return re.split(r",\s*", match.group(1)) if match else []


class WorkflowTest(unittest.TestCase):
    def test_every_publishing_job_is_checked_at_the_end(self):
        publishing = {name for name, text in jobs().items() if "environment: release" in text} | {"publish"}
        self.assertEqual(sorted(publishing), CHANNELS)
        self.assertEqual(sorted(needs(jobs()["complete"])), CHANNELS)

    def test_the_final_check_runs_even_when_a_channel_was_cancelled_or_skipped(self):
        self.assertRegex(jobs()["complete"], r"(?m)^    if: always\(\) && startsWith\(github\.ref, 'refs/tags/v'\)$")

    def test_once_one_channel_is_published_no_other_waits_for_a_scarce_runner(self):
        """A macOS or Windows check has to sit in `build`, which every channel waits for, not between two channels."""
        for channel in CHANNELS:
            waiting, seen = needs(jobs()[channel]), set()
            while waiting:
                name = waiting.pop()
                if name in seen or name == "build":
                    continue
                seen.add(name)
                self.assertRegex(jobs()[name], r"(?m)^    runs-on: ubuntu-latest$", f"{channel} waits for {name}")
                waiting += needs(jobs()[name])

    def test_one_approval_covers_every_channel(self):
        """GitHub asks once for all jobs that wait at that moment, so they all have to reach the `release` environment together."""
        gated = {name: text for name, text in jobs().items() if "environment: release" in text}
        for name, text in gated.items():
            self.assertEqual(sorted(needs(text)), ["npm-pack", "pub-pack", "publish", "pypi-pack"], name)

    def test_a_channel_needs_its_own_package_and_not_the_others(self):
        for name, text in jobs().items():
            if "environment: release" in text:
                required = ["publish"] + [f"{name}-pack"] * (f"{name}-pack" in jobs())
                condition = re.search(r"^    if: (.*)$", text, re.M).group(1)
                self.assertTrue(condition.startswith("!cancelled() && ") or condition.startswith("${{ !cancelled() && "), name)
                self.assertEqual(re.findall(r"needs\.([\w-]+)\.result == 'success'", condition), required, name)


class CompleteTest(unittest.TestCase):
    def run_check(self, tag="v1.2.3", open_issues=(), gh_exit=0, **results):
        with tempfile.TemporaryDirectory() as tmp:
            gh, log = Path(tmp) / "gh", Path(tmp) / "log"
            gh.write_text(GH.format(python=sys.executable))
            gh.chmod(gh.stat().st_mode | stat.S_IXUSR)
            log.touch()
            env = {
                **os.environ,
                "PATH": f"{tmp}{os.pathsep}{os.environ['PATH']}",
                "LOG": str(log),
                "OPEN": json.dumps(list(open_issues)),
                "GH_EXIT": str(gh_exit),
                "NEEDS": json.dumps({c: {"result": results.get(c, "success"), "outputs": {}} for c in CHANNELS}),
                "GITHUB_SERVER_URL": "https://github.com",
                "GITHUB_REPOSITORY": "o/r",
                "GITHUB_RUN_ID": "7",
            }
            result = subprocess.run([sys.executable, str(REPO / "packaging" / "release" / "complete.py"), tag], env=env, capture_output=True, text=True)
            return result, [json.loads(line) for line in log.read_text().splitlines()]

    def test_a_complete_release_passes_quietly(self):
        result, calls = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [])

    def test_a_channel_that_did_not_publish_fails_the_release_and_opens_an_issue(self):
        for outcome in ("skipped", "cancelled", "failure"):
            result, calls = self.run_check(pypi=outcome)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn(f"Not published: pypi ({outcome}).", result.stdout)
            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][:4], ["issue", "create", "--title", "Release v1.2.3 is incomplete"])
            self.assertIn(f"- `pypi`: {outcome}", calls[0][-1])
            self.assertIn("https://github.com/o/r/actions/runs/7", calls[0][-1])

    def test_a_re_run_does_not_repeat_the_issue_and_closes_it_when_complete(self):
        issues = [{"number": 4, "title": "Release v1.2.2 is incomplete"}, {"number": 5, "title": "Release v1.2.3 is incomplete"}]
        result, calls = self.run_check(open_issues=issues, pypi="skipped")
        self.assertEqual((result.returncode, calls), (1, []))
        result, calls = self.run_check(open_issues=issues)
        self.assertEqual(result.returncode, 0)
        self.assertEqual([call[:3] for call in calls], [["issue", "close", "5"]])

    def test_the_verdict_stands_when_the_issue_cannot_be_written(self):
        result, _ = self.run_check(gh_exit=1, pypi="skipped")
        self.assertEqual(result.returncode, 1)
        self.assertIn("::warning::could not update the issue", result.stdout)
        self.assertEqual(self.run_check(gh_exit=1)[0].returncode, 0)

    def test_a_pre_release_only_needs_the_github_release(self):
        skipped = {c: "skipped" for c in CHANNELS if c != "publish"}
        self.assertEqual(self.run_check(tag="v1.2.3-rc.1", **skipped)[0].returncode, 0)
        self.assertEqual(self.run_check(tag="v1.2.3-rc.1", **{**skipped, "publish": "failure"})[0].returncode, 1)


if __name__ == "__main__":
    unittest.main()
