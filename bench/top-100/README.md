# The 100 most-starred GitHub repositories

The results behind <https://trimtest.dev/blog/top-100-repositories/>. The list and the commits were fixed on 2026-12-30, before any measuring.

| File | Holds |
|---|---|
| `repos.csv` | one row per repository and trimtest version: the pinned commit, what `detect` found, and the totals of the replay |
| `commits.csv` | one row per replayed commit: how many test files `trimtest select --base <parent> --json` chose, out of how many |
| `faults.csv` | one row per planted change: the line before and after, how many test files were selected, and the verdict |
| `corrected.csv` | one row per repository whose result changes with the fixes in 0.1.17, over the same commits |
| `report.py` | writes the four tables and the data of the post's figures from the raw output |

All 100 repositories were measured twice, on the same commits: with the released 0.1.14, and then with the released 0.1.16 (both from npm). The column `trimtest` says
which. The two runs are never added together. The planted changes were made with 0.1.14 only.

## Method

- **Replay.** The newest 50 commits of the main branch, first parents only, newest first. Each commit is checked out clean, with no map, no recorded coverage and
  no `trimtest.toml`, and compared with its parent.
- **Time limits.** 10 minutes per commit. With 0.1.14 the first 51 repositories had 60 minutes in total and the others 20. With 0.1.16 all had 20, so a large repository can have fewer commits in the second run. `out_of_time` marks those that used it up.
- **Planted changes.** One operator flipped at a time, picked at random with a fixed seed, plus up to 10 in files with a security-related name. The whole suite runs after
  each change. `caught` means that a test failed and trimtest had selected it, `missed` that only skipped tests failed, and `untested` that no test failed.

## Read this before quoting a number

- 0.1.16 skips tests that it should run in golang/go and langchain-ai/langchain (and, for one commit, in firecrawl). Use `corrected.csv` for these. 0.1.17 has the fixes. golang/go,
  langchain and firecrawl were measured with the released 0.1.17, the rest with a local build of the same code. We repeated only the repositories with packages that point to another folder, or that are a standard library themselves.
- A percentage is a share of the test files that trimtest found, not of time and not of all the tests a project has.
- The seconds were measured on four cores shared with other work.
- 996icu/996.ICU has 3 test files, and no commit touched the code they test.
- Only 8 repositories had their dependencies installed and their suite run. They were picked because their suites run in the test container. spec-kit, excalidraw and clash-verge-rev were tried or
  considered and left out: the suites were too slow there, or a dependency could not be downloaded.
- youtube-dl and yt-dlp ran without their download tests, which need the internet. 58 yt-dlp tests also fail there on untouched code and are not counted.
- caveman: only its installer and hook tests were run, and only code under those folders was broken. It could not be recorded, because one of its tests never ended.
- vue's recording was made in a second run, because the package manager was missing in the first.
