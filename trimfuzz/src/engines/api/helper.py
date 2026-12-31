"""The part of trimfuzz that runs inside Schemathesis, with as little as possible of what is not its public interface.

As a hook module it tells trimfuzz which operation each request is for, and which answers break the spec. Run as a program
it judges a single answer, for `trimfuzz replay`. trimfuzz listens at TRIMFUZZ_URL.
"""
import copy
import functools
import json
import os
import re
import sys
import urllib.request

import schemathesis
from hypothesis import strategies

SPEC_CHECKS = ("status_code_conformance", "content_type_conformance", "response_headers_conformance", "response_schema_conformance")


def tell(what, value):
    request = urllib.request.Request(f"{os.environ['TRIMFUZZ_URL']}/.trimfuzz/{what}", json.dumps(value).encode(), method="POST")
    # Without the proxy that the environment may name.
    urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=60).close()


def named_schema(operation, response):
    """The shared schema that the spec names for this answer, such as `/components/schemas/Item`, or nothing."""
    raw = getattr(operation.definition, "raw", None)
    answers = raw.get("responses", {}) if isinstance(raw, dict) else {}
    status = str(response.status_code)
    answer = next((answers[s] for s in (status, f"{status[0]}XX", "default") if s in answers), None) or {}
    media = [answer, *(answer.get("content") or {}).values()]
    refs = {m["schema"]["$ref"] for m in media if isinstance(m, dict) and "$ref" in (m.get("schema") or {})}
    # With several kinds of content it is not known which one was compared.
    return next(iter(refs))[1:] if len(refs) == 1 and next(iter(refs)).startswith("#/") else ""


def describe(failure, operation, response):
    """What trimfuzz needs to tell one cause from another."""
    text = str(failure)
    at = re.search(r"^Schema at (/.+):$", text, re.MULTILINE)
    if at and not at[1].startswith(("/components/", "/definitions/")):
        at = ("", named_schema(operation, response) + at[1])
    keyword = [str(p) for p in getattr(failure, "schema_path", [])][-1:]
    return {"code": failure.code, "title": failure.title, "text": text, "schema": at and at[1], "keyword": "".join(keyword)}


def operation_of(operation):
    raw = getattr(operation.definition, "raw", None)
    raw = raw if isinstance(raw, dict) else {}
    security = raw.get("security", operation.schema.raw_schema.get("security")) or []
    return {"label": operation.label, "method": operation.method.upper(), "path": operation.path, "secured": bool(security) and {} not in security}


def same_path(path, recorded):
    """Whether a path of the spec is the recorded one. That can begin with the path of a server in the spec."""
    ours, theirs = path.strip("/").split("/"), recorded.strip("/").split("/")
    return len(ours) <= len(theirs) and all(a == b or "{" in a for a, b in zip(ours, theirs[len(theirs) - len(ours):]))


@functools.cache
def recorded(method, path, part):
    """The bodies or queries that the server accepted for an operation, when its traffic was recorded."""
    if not os.path.exists("recorded.json"):
        return []
    with open("recorded.json", encoding="utf-8") as file:
        seen = json.load(file)
    return [value for s in seen if s["method"] == method and same_path(path, s["path"]) for value in s[part]]


def also_recorded(context, strategy, part):
    """Often a recorded value, some of them with one field made up. Made-up values alone often do not get past
    the first check of a server, such as one for an address that must exist."""
    seen = recorded(context.operation.method.lower(), context.operation.path, part)
    if not seen:
        return strategy

    def with_one_field(old, new, at):
        if not (isinstance(old, dict) and isinstance(new, dict) and new):
            return old
        name = sorted(new, key=str)[at % len(new)]
        return {**old, name: new[name]}

    # A copy each time, because what gets the value may change it.
    old = strategies.sampled_from(seen).map(copy.deepcopy)
    return strategy | old | strategies.builds(with_one_field, old, strategy, strategies.integers(0, 20))


@schemathesis.hook
def before_generate_body(context, strategy):
    return also_recorded(context, strategy, "body")


@schemathesis.hook
def before_generate_query(context, strategy):
    return also_recorded(context, strategy, "query")


@schemathesis.hook
def after_load_schema(context, schema):
    if "TRIMFUZZ_JUDGE" not in os.environ:
        # The command line does the same, but only after this, when the operations already have an address.
        if schema.config.origin and not schema.config.base_url:
            schema.config.base_url = schema.config.origin.rstrip("/") + schema.base_path.rstrip("/")
        good, bad = [], []
        for result in schema.get_all_operations():
            if hasattr(result, "ok"):
                good.append(operation_of(result.ok()))
            else:
                bad.append(str(result.err()).split("\n")[0])
        tell("operations", {"operations": good, "invalid": bad})


@schemathesis.hook
def before_call(context, case, kwargs):
    case.headers["X-Trimfuzz-Operation"] = case.operation.label.encode().hex()
    # A redirect can name the server itself, and would then go around trimfuzz.
    kwargs["allow_redirects"] = False


@schemathesis.hook
def after_validate(context, case, response, results):
    failures = [describe(r.failure, case.operation, response) for r in results if r.failure is not None]
    if failures and "TRIMFUZZ_JUDGE" not in os.environ:
        tell("failed", {"case": case.id, "failures": failures})


def judge(question):
    """The failures of one answer that was already given."""
    import requests
    import schemathesis.checks

    kind = schemathesis.graphql if question["graphql"] else schemathesis.openapi
    place = question["spec"]
    schema = kind.from_url(place) if place.startswith("http://") else kind.from_path(place)
    operation = schema.find_operation_by_label(question["operation"])
    if operation is None:
        sys.exit(f"the spec no longer has {question['operation']}")
    sent, got = question["request"], question["answer"]
    body = bytes.fromhex(sent["body"])
    prepared = requests.Request(sent["method"], "http://127.0.0.1/", data=body).prepare()
    headers = {name.lower(): [value] for name, value in got["headers"]}
    response = schemathesis.Response(got["status"], headers, bytes.fromhex(got["body"]), prepared, 0.0, True)
    if question["graphql"]:
        case = operation.Case(body=json.loads(body)["query"])
    else:
        # The path is not judged, but it must be complete.
        case = operation.Case(path_parameters={p.name: "0" for p in operation.path_parameters})
    schemathesis.checks.load_all_checks()
    names = (*SPEC_CHECKS, "not_a_server_error") if question["graphql"] else SPEC_CHECKS
    found = []
    # One at a time: together they stop at the first kind that fails.
    for name in names:
        try:
            case.validate_response(response, checks=[schemathesis.checks.CHECKS.get_one(name)])
        except schemathesis.errors.FailureGroup as group:
            found += [describe(f, operation, response) for f in group.exceptions]
        except schemathesis.errors.Failure as failure:
            found.append(describe(failure, operation, response))
    return found


if __name__ == "__main__":
    print(json.dumps(judge(json.load(sys.stdin))))
