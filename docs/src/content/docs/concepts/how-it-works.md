---
title: How it works
description: How trimtest fingerprints files, builds a reverse dependency graph and selects the tests a change reaches.
head:
  - tag: title
    content: "How trimtest selects affected tests"
---

1. **`trimtest record`** snapshots every file by a *semantic fingerprint* (the token stream without comments and
   whitespace, where a grammar exists) and caches each file's imports in `.trimtest/map.json`.
2. **`trimtest select`** diffs the tree against that map, so uncommitted edits and stale branches work. It walks
   the *reverse* dependency graph from every changed file and prints the tests it reaches, with a reason chain.
   `--base <ref>` compares against git instead and needs no map.
3. **`trimtest run`** selects, then invokes each project's native runner with a filter.

Because the fingerprint ignores comments and formatting, reformatting a file or editing a comment selects nothing,
with one exception: a test that starts other processes or bundles code. Those programs can read comments (a bundler warns
about a misplaced `@__PURE__`), so such a test runs, with the reason `starts other processes or bundles code`.
With `--base`, git's list of changed files is used, and it includes files where only a comment changed.

## What counts as a reason

Every selected test carries one or more reasons, and `trimtest explain` prints all of them:

| Reason | Meaning |
|---|---|
| `test changed` | the test file itself changed |
| `new test` | the test file did not exist when the baseline was recorded |
| `a.py -> tests/test_a.py` | a changed file is imported (directly or transitively) by the test |
| `executes a.py (recorded)` | a recording shows the test ran code in the changed file |
| `executes a.py::f (function-level)` | the test ran the changed function `f` (explain also lists the changed unit and file) |
| `failed last run` | the test failed last time, so it always runs again first |
| a full-run reason | a [safety rule](/concepts/safety-rules/) selected the whole project, and the reason says which |

## Drawing why a test was selected

`trimtest explain <test> --graph dot|mermaid|html` draws the same reasons as a graph. Nodes are the changed files,
the files between them and the test, and the test; each edge is one reason the selection recorded. Use `dot` with
Graphviz (`dot -Tsvg`), `mermaid` in Markdown or a GitHub comment, or `html` for one self-contained page you can open
or attach. The graph is capped at 200 nodes, and says so when it cuts.

```bash
trimtest select
trimtest explain tests/test_checkout.py --graph html > why.html
```

Passing a changed file instead of a test draws the tests that file pulled in. A test that was not selected has no
graph; `trimtest explain` says why it was not.

## Evidence tiers

Each selected test also records the *tier* of its evidence: `static` (import graph), `recorded` (coverage
measurement), `rule` (configuration) or `full` (the whole suite was selected). See
[Static vs recorded tier](/concepts/tiers/).

## Non-code files

Fixtures and data files select the tests that name them, load their directory or match them with a glob. See
[fixtures and other non-code files](/concepts/safety-rules/#fixtures-and-other-non-code-files).

## Renamed and moved files

Fingerprints are keyed by path, so a plain `git mv` would look like a deletion plus an addition. Against a recorded
map, trimtest matches a removed path to an added one when their content fingerprints are identical and unique on both
sides (many identical files, such as empty `__init__.py`, are ambiguous and never matched). A match is trusted only when
resolution is provably unchanged: the file resolves its own imports to the same files, every file that imported it is
textually unchanged and still reaches it, it reads nothing at run time and loads nothing dynamically, it is not a scope
file (`conftest.py`), and a moved test keeps the same scope files. When all of that holds, the old path's edges and
recordings (`files`, `exec`) move to the new path and the old path no longer counts as a deletion, so it no longer forces
a full run. The new path still counts as changed: a renamed test runs once (its reasons include
`renamed from X (recording carried over)`), and tests that statically reach a moved source file are still selected;
only recorded tests whose executed functions are identical skip it. `trimtest record` carries the recordings over too, so a
rename does not force a re-measurement. Anything else (an importer edited to point at the new path, a broken import,
duplicates, a different adapter owning the new path) behaves as before: the old path is a deletion and more tests run.
A function moved between files is not matched: its callers' resolution cannot be proven, so it is treated as a deletion
and an addition.

With `--base`, git reports a rename as a deletion of the old path plus an addition of the new path (rename detection is
off for this diff), so nothing is skipped because of it. Importers of the new path are selected as for any added file.
Importers of the old path are found through the base version's declarations and the current source. Where no map exists
and the adapter owns the deleted file, that adapter runs in full, because the old edges cannot be traced. A git rename
therefore costs precision (a full run for that runner), never a test.

## Order within a selection

The selected tests are ordered before they run, so a failure shows up early. The order is a permutation of the
selection: the same tests are picked with or without history. The rank stays the first key: a test that failed on the
last run comes first, then new and changed tests, then tests that only import a change. Within a rank, new tests come
first, then tests that failed in the last seven days, then tests with a higher failure rate in `.trimtest/history.json`,
then the most recent failure, then the name. A missing, corrupt or other-version history leaves the rank-then-name order.
`select` shows the same order.

## When trimtest cannot tell

It never guesses. See [Safety rules](/concepts/safety-rules/) for the cases where the whole suite runs instead.
