#!/usr/bin/env python3
"""After a failed PyPI upload in release.yml: exit 0 only if it failed because trusted publishing was never set up.

That is: PyPI has no publisher matching this workflow, and no `trimtest` project exists yet. Anything else, including a
publisher that stopped matching an existing project, exits 1 so the job stays red.
"""
import json
import os
import sys
import urllib.error
import urllib.request

PYPI = os.environ.get("PYPI_URL", "https://pypi.org")


def fetch(url, data=None, headers={}):
    """The status and parsed JSON body, error statuses included."""
    request = urllib.request.Request(url, data=data, headers={"User-Agent": "trimtest-release", **headers})
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        try:
            return error.code, json.load(error)
        except ValueError:
            return error.code, {}


def unregistered():
    url = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_URL")
    bearer = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_TOKEN")
    if not url or not bearer:
        print("no OIDC token available: the job needs `id-token: write`")
        return False
    audience = fetch(f"{PYPI}/_/oidc/audience")[1]["audience"]
    token = fetch(f"{url}&audience={audience}", headers={"Authorization": f"bearer {bearer}"})[1]["value"]
    status, body = fetch(
        f"{PYPI}/_/oidc/mint-token",
        data=json.dumps({"token": token}).encode(),
        headers={"Content-Type": "application/json"},
    )
    codes = [error.get("code") for error in body.get("errors", [])]
    if codes != ["invalid-publisher"]:
        # The response holds an upload token when it succeeds, so only the error codes are printed.
        print(f"PyPI answered the token exchange with {status} {codes}: the upload failed for another reason")
        return False
    project = fetch(f"{PYPI}/pypi/trimtest/json")[0]
    if project != 404:
        print(f"no trusted publisher matches this workflow, but the project lookup answered {project}")
        return False
    return True


def main():
    try:
        skip = unregistered()
    except Exception as error:  # an unexpected answer must not pass for "not set up"
        print(f"could not check the trusted publisher: {type(error).__name__}")
        return 1
    if not skip:
        return 1
    print(
        "::warning::Nothing was uploaded to PyPI: no trusted publisher matches this workflow and the project does not "
        "exist yet. Add the pending publisher (packaging/README.md), then re-run this job."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
