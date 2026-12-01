---
name: Bug report
about: trimtest selected too few tests, too many, or failed
labels: bug
---

**A missed test (selection ran fewer tests than needed) is the most serious kind: say so in the title.**

- trimtest version (`trimtest --version`) and install method:
- OS:
- Language and runner (pytest, Jest, cargo test, ...):
- Command run, with `--base` if used:
- Output of `trimtest select --json` (or `trimtest run --dry-run`), trimmed:
- Which test should have run, and which changed file should have reached it:
- Does `trimtest run --full` catch it?

Do not paste secrets or private source. For a security problem use the process in SECURITY.md instead.
