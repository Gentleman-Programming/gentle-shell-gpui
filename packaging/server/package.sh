#!/usr/bin/env bash
# Builds dist/gentle-shell-server-<version>-<os>-<arch>.tar.gz containing
# gentle-shell-server-<version>/{gentle-shell-server,README.md}: the headless
# server for Linux (static musl: any distribution, Alpine included) and macOS.
#
#   packaging/server/package.sh x86_64-unknown-linux-musl 0.1.0
#   packaging/server/package.sh aarch64-apple-darwin 0.1.0
#
# Set GENTLE_SERVER_BIN=<path> to package an already-built binary instead of
# running `cargo build --profile dist --target <target-triple>`.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <target-triple> <version>" >&2
  exit 2
fi
target="$1"
version="$2"
case "$target" in
  x86_64-unknown-linux-musl) platform=linux-x86_64 ;;
  aarch64-unknown-linux-musl) platform=linux-aarch64 ;;
  x86_64-apple-darwin) platform=macos-x86_64 ;;
  aarch64-apple-darwin) platform=macos-aarch64 ;;
  *) echo "unsupported server target: $target" >&2; exit 2 ;;
esac

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

if [[ -n "${GENTLE_SERVER_BIN:-}" ]]; then
  binary="$GENTLE_SERVER_BIN"
else
  # The same oldest macOS the app supports.
  MACOSX_DEPLOYMENT_TARGET=11.0 \
    cargo build --profile dist --locked -p gentle-shell-server --target "$target"
  binary="target/$target/dist/gentle-shell-server"
fi
[[ -x "$binary" ]] || { echo "missing binary: $binary" >&2; exit 1; }

name="gentle-shell-server-$version"
stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage"
install -m 755 "$binary" "$stage/gentle-shell-server"
install -m 644 packaging/server/README.md "$stage/README.md"
if [[ "$target" == *-apple-darwin ]]; then
  # Apple silicon runs only signed code; an ad-hoc signature is enough for
  # a binary that curl downloads (no quarantine attribute).
  codesign --force --sign - "$stage/gentle-shell-server"
fi

tarball="dist/gentle-shell-server-$version-$platform.tar.gz"
rm -f "$tarball"
# No AppleDouble `._*` entries from macOS's tar.
COPYFILE_DISABLE=1 tar -C dist -czf "$tarball" "$name"
rm -rf "$stage"
echo "$tarball"
