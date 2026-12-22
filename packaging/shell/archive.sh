#!/usr/bin/env bash
# Moves a built shell/ (packaging/shell/build.sh) from the release job that
# builds it to the job that packages it, as a tarball (an artifact's zip would
# drop symlinks and modes) checked by SHA-256:
#
#   packaging/shell/archive.sh pack <shell-dir> <archive>
#       writes <archive> (.tar.gz, one top-level shell/) and prints its SHA-256
#   packaging/shell/archive.sh unpack <archive> <sha256> <out-dir>
#       checks <archive> against <sha256> before reading anything in it, then
#       its listing, then extracts it into <out-dir> (which must not hold a
#       shell/ yet) and prints the path of <out-dir>/shell
#
# unpack fails, extracting nothing, when <sha256> is not 64 lowercase hex
# digits (e.g. empty: the job that built it recorded none), when the archive's
# digest differs, when a member is outside shell/ (or climbs out with `..`),
# when a member is not a file, folder or link (or `shell` is not a folder),
# when a member is listed twice or under a symlink member, when a symlink's
# target is absolute, leads outside shell/ (resolved from the link's folder,
# never leaving shell/ on the way) or goes on through another symlink member,
# when a hard link's target is not an earlier regular-file member, when a
# name holds a control character or a backslash, when a header is one
# tar-members.mjs does not read or the headers list other members than tar
# does (byte for byte, but one UTF-8 name in two Unicode normalizations is
# one member: bsdtar on macOS lists names in NFD), or when there is no
# shell/payload.json. Names, types and link targets
# come from the tar headers (tar-members.mjs, run by the `node` on PATH),
# never from `tar -tv`'s text, and a symlink member is recognized under the
# spellings macOS or Windows would most often open as the same path (letter
# case, Unicode normalization, trailing dots and spaces; an approximation, see
# tar-members.mjs for what it leaves out and why). The checker runs without
# the caller's NODE_OPTIONS, and its verdicts have exit codes Node never uses
# (64-66), so anything else is reported as a failure to check.
# packaging/shell/test.sh checks these.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"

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

# A path for a Windows program (node.exe) when running under Git Bash.
native() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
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
    archive="$(absolute "$2")" expected="$3" name="$(basename "$2")"
    [[ "$expected" =~ ^[0-9a-f]{64}$ ]] \
      || { echo "no SHA-256 recorded for $name (got '$expected')" >&2; exit 1; }
    [[ -f "$archive" ]] || { echo "no $archive" >&2; exit 1; }
    actual="$(sha256_of "$archive")"
    [[ "$actual" == "$expected" ]] \
      || { echo "checksum mismatch for $name: expected $expected, got $actual" >&2; exit 1; }
    # Every member under shell/, none climbing out of it with `..`.
    members="$(tar -tzf "$archive")"
    outside="$(grep -Ev '^shell(/|$)' <<<"$members" || true)"
    outside+="$(grep -E '(^|/)\.\.(/|$)' <<<"$members" || true)"
    [[ -z "$outside" ]] || { echo "$name holds files outside shell/:" >&2; echo "$outside" >&2; exit 1; }
    # Each member's kind and link target, from the tar headers themselves
    # (tar-members.mjs, which also checks they list the members tar listed).
    command -v node >/dev/null 2>&1 || { echo "archive.sh unpack needs node on PATH" >&2; exit 2; }
    status=0
    bad="$(printf '%s\n' "$members" | env -u NODE_OPTIONS node "$(native "$here/tar-members.mjs")" "$(native "$archive")")" \
      || status=$?
    case "$status" in
      0) ;;
      64) echo "$name holds links leading outside shell/ or entries that are not files, folders or links:" >&2
        echo "$bad" >&2; exit 1 ;;
      65) echo "$name: its headers do not list the members tar lists:" >&2; echo "$bad" >&2; exit 1 ;;
      66) echo "$name holds a tar header archive.sh does not read:" >&2; echo "$bad" >&2; exit 1 ;;
      *) echo "$name: could not check its members (tar-members.mjs exited $status)" >&2
        [[ -z "$bad" ]] || echo "$bad" >&2
        exit 1 ;;
    esac
    grep -qx 'shell/payload.json' <<<"$members" || { echo "$name holds no shell/payload.json" >&2; exit 1; }
    mkdir -p "$4"
    out="$(cd "$4" && pwd)"
    [[ ! -e "$out/shell" ]] || { echo "$out/shell already exists" >&2; exit 1; }
    tar -C "$out" -xzf "$archive"
    [[ -f "$out/shell/payload.json" ]] || { echo "$name holds no shell/payload.json" >&2; exit 1; }
    echo "$out/shell"
    ;;
  *)
    echo "usage: $0 pack <shell-dir> <archive> | $0 unpack <archive> <sha256> <out-dir>" >&2
    exit 2
    ;;
esac
