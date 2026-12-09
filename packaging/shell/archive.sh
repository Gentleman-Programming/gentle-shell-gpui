#!/usr/bin/env bash
# Moves a built shell/ (packaging/shell/build.sh) from the release job that
# builds it to the job that packages it, as a tarball (an artifact's zip would
# drop symlinks and modes) checked by SHA-256:
#
#   packaging/shell/archive.sh pack <shell-dir> <archive>
#       writes <archive> (.tar.gz, one top-level shell/) and prints its SHA-256
#   packaging/shell/archive.sh unpack <archive> <sha256> <out-dir>
#       checks <archive> against <sha256> before reading anything in it, then
#       extracts it into <out-dir> (which must not hold a shell/ yet) and
#       prints the path of <out-dir>/shell
#
# unpack fails, extracting nothing, when <sha256> is not 64 lowercase hex
# digits (e.g. empty: the job that built it recorded none), when the archive's
# digest differs, or when it holds anything outside shell/.
set -euo pipefail

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

# An absolute POSIX path for <path>, whose folder exists: under Git Bash,
# GNU tar reads a `D:\…` path as a remote `host:file`.
absolute() {
  local path="$1"
  if command -v cygpath >/dev/null 2>&1; then path="$(cygpath -u "$path")"; fi
  printf '%s/%s\n' "$(cd "$(dirname "$path")" && pwd)" "$(basename "$path")"
}

case "${1:-}" in
  pack)
    [[ $# -eq 3 ]] || { echo "usage: $0 pack <shell-dir> <archive>" >&2; exit 2; }
    shell="$(absolute "$2")"
    [[ -d "$shell" && "$(basename "$shell")" == shell && -f "$shell/payload.json" ]] \
      || { echo "not a built shell/ (no payload.json): $2" >&2; exit 1; }
    archive="$(absolute "$3")"
    [[ ! -e "$archive" ]] || { echo "$archive already exists" >&2; exit 1; }
    tar -C "$(dirname "$shell")" -czf "$archive" shell
    sha256_of "$archive"
    ;;
  unpack)
    [[ $# -eq 4 ]] || { echo "usage: $0 unpack <archive> <sha256> <out-dir>" >&2; exit 2; }
    archive="$(absolute "$2")" expected="$3"
    [[ "$expected" =~ ^[0-9a-f]{64}$ ]] \
      || { echo "no SHA-256 recorded for $(basename "$archive") (got '$expected')" >&2; exit 1; }
    [[ -f "$archive" ]] || { echo "no $archive" >&2; exit 1; }
    actual="$(sha256_of "$archive")"
    [[ "$actual" == "$expected" ]] \
      || { echo "checksum mismatch for $(basename "$archive"): expected $expected, got $actual" >&2; exit 1; }
    # Every member under shell/, none climbing out of it with `..`.
    outside="$(tar -tzf "$archive" | grep -Ev '^shell(/|$)' || true)"
    outside+="$(tar -tzf "$archive" | grep -E '(^|/)\.\.(/|$)' || true)"
    [[ -z "$outside" ]] || { echo "$(basename "$archive") holds files outside shell/:" >&2; echo "$outside" >&2; exit 1; }
    mkdir -p "$4"
    out="$(cd "$4" && pwd)"
    [[ ! -e "$out/shell" ]] || { echo "$out/shell already exists" >&2; exit 1; }
    tar -C "$out" -xzf "$archive"
    [[ -f "$out/shell/payload.json" ]] || { echo "$(basename "$archive") holds no shell/payload.json" >&2; exit 1; }
    echo "$out/shell"
    ;;
  *)
    echo "usage: $0 pack <shell-dir> <archive> | $0 unpack <archive> <sha256> <out-dir>" >&2
    exit 2
    ;;
esac
