#!/usr/bin/env bash
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
for f in "$DIR"/lib/{a,b}.sh; do . "$f"; done
case "$1" in -h|--help) cat <<EOF
$(usage) ${x:-`date`}
EOF
;; esac
f() ( cd "$1" && ls ) ; setup() { f "$DIR"; }
@test "x" {
  run bash -c "eval \"\$y\"" <<<"$z"
}
