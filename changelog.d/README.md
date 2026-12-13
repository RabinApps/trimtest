# Changelog fragments

Do not edit `CHANGELOG.md` in a feature or fix pull request. Add one file here instead, named after the change
(`swift-over-selection.md`), holding one or more entries that start with `- `. Separate files cannot conflict,
so merging one pull request does not force the others to merge `develop` and run CI again.

At release, in the pull request from `develop` into `main`:

```sh
node docs/scripts/release-changelog.mjs 0.1.8
```

It moves the entries into a version section of `CHANGELOG.md`, deletes these files and regenerates the docs page.
Commit the result.
