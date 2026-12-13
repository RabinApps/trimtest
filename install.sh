#!/bin/sh
# Install a prebuilt trimtest binary from GitHub Releases.
#   curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | sh
# Environment:
#   TRIMTEST_VERSION      a release tag such as v0.1.0 (default: the latest release)
#   TRIMTEST_INSTALL_DIR  where to put the binary (default: $HOME/.local/bin)
#   GITHUB_PATH           when set (GitHub Actions), the install directory is added to it
#   TRIMTEST_BASE_URL     override the download location (used by the tests)
set -eu

repo="RabinApps/trimtest"

say() { printf '%s\n' "trimtest-install: $*"; }
die() { say "error: $*" >&2; exit 1; }

os=$(uname -s)
arch=$(uname -m)
# Linux gets the static musl build: it needs no particular glibc, and runs on Alpine. `fallback` is the glibc build,
# for releases before 0.1.7, which have no other.
fallback=
case "$os/$arch" in
  Darwin/arm64) target=aarch64-apple-darwin ;;
  Darwin/x86_64) target=x86_64-apple-darwin ;;
  Linux/x86_64 | Linux/amd64) target=x86_64-unknown-linux-musl fallback=x86_64-unknown-linux-gnu ;;
  Linux/aarch64 | Linux/arm64) target=aarch64-unknown-linux-musl fallback=aarch64-unknown-linux-gnu ;;
  MINGW*/* | MSYS*/* | CYGWIN*/*) die "this is the Unix installer; on Windows run in PowerShell:  irm https://raw.githubusercontent.com/$repo/main/install.ps1 | iex" ;;
  *) die "no prebuilt binary for $os/$arch (try: cargo install --git https://github.com/$repo trimtest)" ;;
esac

if [ -n "${TRIMTEST_BASE_URL:-}" ]; then
  base=$TRIMTEST_BASE_URL
elif [ -n "${TRIMTEST_VERSION:-}" ]; then
  base="https://github.com/$repo/releases/download/$TRIMTEST_VERSION"
else
  base="https://github.com/$repo/releases/latest/download"
fi

name="trimtest-$target"
dir=${TRIMTEST_INSTALL_DIR:-$HOME/.local/bin}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

command -v curl >/dev/null 2>&1 || die "curl is required"
say "downloading $name from $base"
if ! curl -fsSL "$base/$name.tar.gz" -o "$tmp/$name.tar.gz"; then
  [ -n "$fallback" ] || die "could not download $base/$name.tar.gz"
  name="trimtest-$fallback"
  say "downloading $name instead"
  curl -fsSL "$base/$name.tar.gz" -o "$tmp/$name.tar.gz" || die "could not download $base/$name.tar.gz"
fi
curl -fsSL "$base/$name.tar.gz.sha256" -o "$tmp/$name.tar.gz.sha256" || die "could not download the checksum"

want=$(cut -d ' ' -f 1 "$tmp/$name.tar.gz.sha256")
if command -v sha256sum >/dev/null 2>&1; then
  got=$(sha256sum "$tmp/$name.tar.gz" | cut -d ' ' -f 1)
elif command -v shasum >/dev/null 2>&1; then
  got=$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d ' ' -f 1)
else
  die "sha256sum or shasum is required to verify the download"
fi
[ -n "$want" ] && [ "$want" = "$got" ] || die "checksum mismatch (expected $want, got $got); not installing"

tar xzf "$tmp/$name.tar.gz" -C "$tmp"
mkdir -p "$dir"
cp "$tmp/$name/trimtest" "$dir/trimtest.new"
chmod 755 "$dir/trimtest.new"
# Run it before it replaces anything: under `set -e` a failure inside `say "$(...)"` would not stop the script.
if ! version=$("$dir/trimtest.new" --version); then
  rm -f "$dir/trimtest.new"
  die "the downloaded binary does not run on this system; not installing"
fi
mv "$dir/trimtest.new" "$dir/trimtest"
say "installed $version to $dir/trimtest"

case ":$PATH:" in
  *":$dir:"*) ;;
  *)
    if [ -n "${GITHUB_PATH:-}" ]; then
      printf '%s\n' "$dir" >>"$GITHUB_PATH"
      say "added $dir to GITHUB_PATH for the following steps"
    else
      say "note: $dir is not on your PATH; add it, e.g.  export PATH=\"$dir:\$PATH\""
    fi
    ;;
esac
