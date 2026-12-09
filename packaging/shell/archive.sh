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
# when a hard link's target is not an earlier regular-file member, or when
# there is no shell/payload.json. packaging/shell/test.sh checks these.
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

# check_members reads the plain listing (first file) and the verbose one
# (second file, whose lines match the first's one to one: GNU tar and bsdtar
# both start a line with the mode, where `l` is a symlink and `h` a hard link,
# and end it with `<name> -> <target>` or `<name> link to <target>`), prints
# every member that could write, or point, outside shell/ once extracted, and
# exits 1 when it printed any, 2 when the listings do not match.
#
# Its rule is simple so that it holds on disk, not only on paper: no path the
# archive creates, or a link names, goes on through a symlink member. So no
# member is listed twice or under a symlink member; a symlink's target is
# relative and, read from the link's folder one step at a time, never leaves
# shell/ and may end at a symlink member (a link to a link) but never goes on
# through one; and a hard link names an earlier regular-file member. Each
# link's path on disk is then the one read here. One pass over the members,
# in awk: a payload holds about 30,000.
check_members='
function norm(path,   parts, count, i, out) {
  count = split(path, parts, "/")
  out = ""
  for (i = 1; i <= count; i++)
    if (parts[i] != "" && parts[i] != ".") out = out == "" ? parts[i] : out "/" parts[i]
  return out
}
function after(line, marker,   at) {
  at = index(line, marker)
  return at ? substr(line, at + length(marker)) : ""
}
# Whether target, read from the folder of member, stays inside shell/ at every
# step without going on through a symlink member.
function inside(member, target,   stack, depth, parts, count, i, j, path) {
  if (target == "" || target ~ /^\// || index(target, "\\") || target ~ /^[A-Za-z]:/) return 0
  depth = split(member, stack, "/") - 1
  count = split(target, parts, "/")
  for (i = 1; i <= count; i++) {
    if (parts[i] == "" || parts[i] == ".") continue
    if (parts[i] == "..") {
      if (depth <= 1) return 0
      depth--
      continue
    }
    stack[++depth] = parts[i]
    path = stack[1]
    for (j = 2; j <= depth; j++) path = path "/" stack[j]
    if (i < count && path in symlink) return 0
  }
  return stack[1] == "shell"
}
FNR == NR { name[++names] = $0; next }
{ line[++lines] = $0 }
END {
  if (names != lines) exit 2
  for (i = 1; i <= names; i++) {
    raw[i] = name[i]
    sub(/\/+$/, "", raw[i])
    member[i] = norm(raw[i])
    kind[i] = substr(line[i], 1, 1)
    if (member[i] in first) twice[i] = 1
    else first[member[i]] = i
    if (kind[i] == "l") symlink[member[i]] = 1
  }
  bad = 0
  for (i = 1; i <= names; i++) {
    if (i in twice) { print raw[i] " (listed twice)"; bad = 1; continue }
    count = split(member[i], parts, "/")
    path = parts[1]
    for (j = 2; j <= count; j++) {
      if (path in symlink) break
      path = path "/" parts[j]
    }
    if (j <= count) { print raw[i] " (under the link " path ")"; bad = 1; continue }
    # shell itself is a folder, never a link others would be written through.
    if (member[i] == "shell" && kind[i] != "d") { print "shell (type " kind[i] ")"; bad = 1; continue }
    if (kind[i] == "-" || kind[i] == "d") continue
    if (kind[i] == "l") {
      target = after(line[i], " " raw[i] " -> ")
      if (!inside(member[i], target)) { print raw[i] " -> " target; bad = 1 }
    } else if (kind[i] == "h") {
      target = after(line[i], " " raw[i] " link to ")
      to = norm(target)
      if (target == "" || !(to in first) || first[to] >= i || kind[first[to]] != "-") {
        print raw[i] " link to " target; bad = 1
      }
    } else { print raw[i] " (type " kind[i] ")"; bad = 1 }
  }
  exit bad
}'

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
    # Each member's kind and link target (check_members above).
    verbose="$(tar -tvzf "$archive")"
    status=0
    bad="$(awk "$check_members" <(printf '%s\n' "$members") <(printf '%s\n' "$verbose"))" || status=$?
    (( status != 2 )) || { echo "$name: its verbose listing does not match its members" >&2; exit 1; }
    (( status == 0 )) \
      || { echo "$name holds links leading outside shell/ or entries that are not files, folders or links:" >&2
        echo "$bad" >&2; exit 1; }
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
