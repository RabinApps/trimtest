#!/bin/sh
# The Go release is the tag itself, and the launcher (cmd/trimtest) downloads the release its constant names, so the
# two must be equal.
#   sh packaging/go/check-version.sh v1.2.3
set -eu
got=$(sed -nE 's/^const version = "([^"]+)"$/\1/p' "$(dirname "$0")/../../cmd/trimtest/main.go")
[ "v$got" = "$1" ] || { echo "tag '$1' needs cmd/trimtest/main.go to have version '${1#v}', not '$got'" >&2; exit 1; }
