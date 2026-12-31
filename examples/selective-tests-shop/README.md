# A small shop, before and after

The example behind the blog post [How to design code so a pull request runs only the tests it needs](https://trimtest.dev/blog/design-for-selective-tests/):
the same TypeScript shop in four versions, each with one more cleanup.

| Folder | What changed | Test files selected for the five edits |
|---|---|---|
| `1-as-written` | everything goes through `src/index.ts`, one `utils.ts`, a shared setup file | 12, 12, 12, 12, 12 |
| `2-small-setup` | only the three tests that use the database reset it | 12, 12, 12, 12, 12 |
| `3-direct-imports` | files import the module they need, not the index | 3, 1, 2, 7, 7 |
| `4-small-files` | `utils.ts` is split by topic | 3, 1, 2, 2, 3 |

With recorded coverage, `1-as-written` selects 3, 1, 2, 2, 3 too. The edits are listed at the top of `measure.py`.

`python3 measure.py` repeats every measurement in temporary folders, in about a minute. It needs Node, git and access to the npm
registry, and uses the trimtest version pinned in `package.json`. It prints one line per version, and the details as JSON.
