#!/bin/sh
# Installs gentle-shell-server, the headless Gentle Shell server, on Linux
# (any distribution: the binary is static) or macOS, from the project's
# GitHub releases, checking its SHA-256 against the release's SHA256SUMS.
#
#   curl -fsSL https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.sh | sh
#   curl -fsSL …/install.sh | sh -s -- --service -- --tailnet
#
# Options:
#   --version X.Y.Z  install that release (default: the latest)
#   --prefix DIR     install into DIR (default: ~/.local/bin)
#   --system         install into /usr/local/bin (uses sudo when needed)
#   --service        then run `gentle-shell-server install`, which starts it
#                    with the machine (systemd) or the session (launchd);
#                    arguments after `--` go to it (e.g. --tailnet)
#   --dry-run        print what would run, change nothing
#
# Environment: GENTLE_SHELL_SERVER_REPO (owner/repo of the releases) and
# GENTLE_SHELL_SERVER_BASE_URL (where the release files are, for a mirror).
set -eu

repo="${GENTLE_SHELL_SERVER_REPO:-Gentleman-Programming/gentle-shell-gpui}"
version=""
prefix="${HOME:-}/.local/bin"
service=0
dry_run=0

say() { printf '%s\n' "$*"; }
fail() { printf 'gentle-shell-server install: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) [ $# -ge 2 ] || fail "--version needs a value"; version="${2#v}"; shift 2 ;;
    --version=*) version="${1#--version=}"; version="${version#v}"; shift ;;
    --prefix) [ $# -ge 2 ] || fail "--prefix needs a folder"; prefix="$2"; shift 2 ;;
    --prefix=*) prefix="${1#--prefix=}"; shift ;;
    --system) prefix=/usr/local/bin; shift ;;
    --service) service=1; shift ;;
    --dry-run) dry_run=1; shift ;;
    -h|--help)
      say "usage: install.sh [--version X.Y.Z] [--prefix DIR | --system] [--service] [--dry-run] [-- INSTALL-ARGS]"
      exit 0 ;;
    --) shift; break ;;
    *) fail "unknown option $1 (see --help)" ;;
  esac
done
# What is left goes to `gentle-shell-server install`.

run() {
  if [ "$dry_run" -eq 1 ]; then
    say "+ $*"
  else
    "$@"
  fi
}

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  *) fail "this script installs on Linux and macOS; on Windows use install.ps1" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  *) fail "no build for $(uname -m); builds exist for x86_64 and arm64" ;;
esac
if [ "$os" = macos ] && [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
  # A shell under Rosetta on Apple silicon: the native build is better.
  arch=aarch64
fi

if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL --retry 3 -o "$2" "$1"; }
  final_url() { curl -fsSLI -o /dev/null -w '%{url_effective}' "$1"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q -O "$2" "$1"; }
  final_url() { wget -q -S --spider "$1" 2>&1 | sed -n 's/^ *[Ll]ocation: *//p' | tail -n 1 | tr -d '\r'; }
else
  fail "needs curl or wget"
fi

if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  fail "needs sha256sum or shasum to check the download"
fi

if [ -z "$version" ]; then
  latest="$(final_url "https://github.com/$repo/releases/latest")" || fail "could not find the latest release of $repo"
  version="${latest##*/tag/v}"
  case "$version" in
    ""|*/*) fail "could not read the latest release from $latest; pass --version" ;;
  esac
fi

base="${GENTLE_SHELL_SERVER_BASE_URL:-https://github.com/$repo/releases/download/v$version}"
asset="gentle-shell-server-$version-$os-$arch.tar.gz"
say "gentle-shell-server $version for $os/$arch into $prefix"

tmp="$(mktemp -d 2>/dev/null || mktemp -d -t gentle-shell-server)"
trap 'rm -rf "$tmp"' EXIT INT TERM
fetch "$base/$asset" "$tmp/$asset" || fail "could not download $base/$asset"
fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" || fail "could not download $base/SHA256SUMS"
expected="$(awk -v name="$asset" '$2 == name || $2 == "*" name { print $1 }' "$tmp/SHA256SUMS")"
[ -n "$expected" ] || fail "$asset is not in the release's SHA256SUMS"
actual="$(sha256 "$tmp/$asset")"
[ "$expected" = "$actual" ] || fail "checksum mismatch for $asset (expected $expected, got $actual)"
tar -xzf "$tmp/$asset" -C "$tmp"
binary="$tmp/gentle-shell-server-$version/gentle-shell-server"
[ -x "$binary" ] || fail "the archive holds no gentle-shell-server"

# The folder, or the nearest one above it that exists, must be writable;
# otherwise sudo (root needs none).
existing="$prefix"
while [ ! -d "$existing" ] && [ "$existing" != / ] && [ "$existing" != . ]; do
  existing="$(dirname "$existing")"
done
sudo=""
if [ ! -w "$existing" ] && [ "$(id -u)" -ne 0 ]; then
  command -v sudo >/dev/null 2>&1 || fail "$prefix is not writable and there is no sudo"
  sudo=sudo
fi
run $sudo mkdir -p "$prefix"
# Through a temporary name: a server running the old binary keeps it.
run $sudo cp "$binary" "$prefix/.gentle-shell-server.new"
run $sudo chmod 755 "$prefix/.gentle-shell-server.new"
run $sudo mv -f "$prefix/.gentle-shell-server.new" "$prefix/gentle-shell-server"
installed="$prefix/gentle-shell-server"
[ "$dry_run" -eq 1 ] || say "installed $("$installed" version)"

case ":${PATH:-}:" in
  *":$prefix:"*) ;;
  *) say "note: $prefix is not on your PATH; Gentle Shell Desktop finds it in ~/.local/bin over SSH anyway" ;;
esac
if ! command -v gentle-shell >/dev/null 2>&1 && [ ! -x "${HOME:-}/.gentle-shell/bin/gentle-shell" ]; then
  say "note: Gentle Shell itself (gentle-shell) was not found here; the server starts it for each session."
  say "      Install it and sign in to a provider on this machine first (npm i -g gentle-pi, then gentle-shell)."
fi

if [ "$service" -eq 1 ]; then
  run "$installed" install "$@"
elif [ "$dry_run" -eq 0 ]; then
  say "Next: '$installed install' starts it with this machine; or connect from Gentle Shell Desktop"
  say "with ssh://$(id -un 2>/dev/null || echo user)@$(hostname 2>/dev/null || echo this-host), which starts it on demand."
fi
