#!/usr/bin/env python3
"""The last job of release.yml: fail when a release did not reach every channel, and say so in an issue.

    NEEDS='${{ toJSON(needs) }}' python3 packaging/release/complete.py <tag>

GitHub skips a job whose dependency was cancelled, for example because no runner was free, and a skipped publish is easy
to miss. The run is started by a bot, so nobody gets an e-mail about it either; the issue is what people are told by.
A re-run that completes the release closes the issue. Needs `gh` with GH_TOKEN and GH_REPO.
"""
import json
import os
import subprocess
import sys


def missing(needs, tag):
    """The jobs that did not succeed. Only the GitHub release itself is made for a pre-release tag."""
    expected = ["publish"] if "-" in tag else sorted(needs)
    return {name: needs[name]["result"] for name in expected if needs[name]["result"] != "success"}


def gh(*args):
    return subprocess.run(["gh", *args], check=True, stdout=subprocess.PIPE, text=True).stdout


def report(tag, lost, run):
    """Open the issue about this tag, or close it once nothing is missing."""
    title = f"Release {tag} is incomplete"
    issues = json.loads(gh("issue", "list", "--state", "open", "--limit", "200", "--json", "number,title"))
    known = [str(issue["number"]) for issue in issues if issue["title"] == title]
    if not lost:
        for number in known:
            gh("issue", "close", number, "--comment", f"Every channel is published now: {run}")
    elif not known:
        rows = "\n".join(f"- `{name}`: {result}" for name, result in lost.items())
        body = (
            f"These jobs of the {tag} release did not succeed, so their channels may lack this version:\n\n{rows}\n\n"
            f"Open {run} and choose \"Re-run failed jobs\". That also runs the jobs that were skipped, and this issue is "
            "closed once every channel is published."
        )
        gh("issue", "create", "--title", title, "--body", body)


def main(tag):
    lost = missing(json.loads(os.environ["NEEDS"]), tag)
    run = "{GITHUB_SERVER_URL}/{GITHUB_REPOSITORY}/actions/runs/{GITHUB_RUN_ID}".format_map(os.environ)
    if lost:
        names = ", ".join(f"{name} ({result})" for name, result in lost.items())
        print(f"::error title=Release {tag} is incomplete::Not published: {names}. Use \"Re-run failed jobs\" to finish it.")
    else:
        print(f"{tag} reached every channel")
    try:
        report(tag, lost, run)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        # The verdict on the release stands whether or not the issue could be written.
        print(f"::warning::could not update the issue about {tag}: {error}")
    return 1 if lost else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
