---
name: coderabbit-fixes
description: Triage the open CodeRabbit review comments on a trimtest pull request, fix the real ones with a regression test, push, and reply on every thread. Use when asked to address, fix, or answer CodeRabbit comments on a PR.
---

# Address CodeRabbit comments

Argument: a PR number (default: the PR of the current branch, `gh pr view --json number`).

## 1. Collect what is open
Findings against older commits are often already fixed, but an edit can make a comment outdated without fixing
its defect. Check every unresolved finding against the current code before excluding it.

```bash
PR=<number>; REPO=RabinApps/trimtest
HEAD=$(gh pr view $PR --json headRefOid -q .headRefOid)
# Inline review comments by CodeRabbit, with the commit each targets and whether I already replied
gh api repos/$REPO/pulls/$PR/comments --paginate \
  -q '.[] | {id, in_reply_to_id, user: .user.login, path, line, commit: .commit_id[0:7], body}'
```

Resolution state is not in the REST output. Get it with GraphQL, paginating `reviewThreads` and matching each
thread to its root comment by `comments.nodes[0].databaseId`:

```bash
gh api graphql --paginate -f query='query($endCursor:String){repository(owner:"RabinApps",name:"trimtest"){pullRequest(number:'$PR'){reviewThreads(first:100,after:$endCursor){pageInfo{hasNextPage endCursor}nodes{id isResolved comments(first:1){nodes{databaseId}}}}}}}'
```

A thread is **open** when its root comment is by `coderabbitai[bot]` and the finding is not yet addressed: it is
unresolved and no reply says it was fixed or is not changing. A user reply that only asks for clarification does not
close it. Skip threads that are already answered. Also read the review bodies (`gh pr view $PR --json reviews`) for
findings not attached to a line.

## 2. Judge each finding yourself, before touching code
Do not apply a suggestion because a bot said so. For each one, read the code it points at and decide:

- **Real**: reproduce it in your head or with a test. Trimtest's rule is soundness first: when it cannot trace
  something it must run more tests, never fewer, and a false MISS or a hidden real miss both count.
- **Not real / by design**: the reasoning is wrong, the case cannot happen, or the behavior is documented. Say why.
- **Real but out of scope**: note it, do not fix it in this PR, and say so in the reply.

If a finding needs a product decision, stop and ask the user instead of guessing.

## 3. Fix the real ones (AGENTS.md rules)
1. Write the regression test first and watch it fail. A unit test of an extracted pure function is fine when an
   end-to-end test would be contrived.
2. Make the smallest fix. Do not refactor around it.
3. If a flag or help text changed: `cargo build --release --locked -p trimtest` first (`gen:cli` does not build the
   binary and may pick a stale one), then
   `cd docs && TRIMTEST_BIN="$PWD/../target/release/trimtest" npm run gen:cli`. Note the fix in a new `changelog.d/` file. If docs changed:
   `cd docs && npm run build`, and commit what it rewrites.
4. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` must be
   clean.
5. Commit one fix per commit when they are independent, message `fix(<area>): <what>`, with the attribution line the
   session gives. Push to the PR branch. Never force-push, never merge.

## 4. Reply on every open thread
After the push, so the reply can name the commit. Reply in the thread, not as a new top-level comment:

```bash
gh api repos/$REPO/pulls/$PR/comments/<root_comment_id>/replies -f body="<reply>"
```

A finding in a review body has no inline comment id and cannot be replied to there. Report it to the user, and
answer it in one top-level PR comment (`gh pr comment $PR`) only if the user wants it posted.

Reply shapes, one short paragraph each, no fluff:
- Fixed: `Fixed in <sha>: <what changed>. Test: <test name>.`
- By design: `Not changing: <the reason in one or two sentences>.`
- Deferred: `Real, but out of scope for this PR: <why>. Tracked in <issue or follow-up>.`

Posting replies is outward-facing, so confirm with the user first unless they already said to post them.
Do not resolve threads yourself; CodeRabbit re-reviews and resolves, or the user does.

## 5. Report
Tell the user, per finding: real / by design / deferred, the commit, and the test. Then state the PR state
(`gh pr view $PR --json mergeStateStatus,reviewDecision,statusCheckRollup`): what is still pending (CI, a
CodeRabbit re-review). If CodeRabbit is rate limited, say so; do not keep retrying `@coderabbitai review`.
Merging is the user's call.
