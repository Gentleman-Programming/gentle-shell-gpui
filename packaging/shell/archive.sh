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
# when a symlink's target is absolute or leads outside shell/ (resolved from
# the link's folder, never leaving shell/ on the way), when a hard link's
# target is not a member path under shell/, or when there is no
# shell/payload.json. packaging/shell/test.sh checks these.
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

# Whether <target>, read from folder <base> (empty: the archive's root), stays
# inside shell/ at every step: relative, no backslash or drive letter, and no
# `..` that leaves shell/ (even to come back).
inside_shell() {
  local base="$1" target="$2" path part
  local -a parts stack=()
  [[ -n "$target" && "$target" != /* && "$target" != *\\* && ! "$target" =~ ^[A-Za-z]: ]] || return 1
  if [[ -n "$base" ]]; then path="$base/$target"; else path="$target"; fi
  IFS=/ read -ra parts <<<"$path"
  for part in "${parts[@]}"; do
    case "$part" in
      '' | .) ;;
      ..)
        (( ${#stack[@]} > 1 )) || return 1
        unset 'stack[${#stack[@]}-1]'
        ;;
      *) stack+=("$part") ;;
    esac
  done
  [[ "${stack[0]:-}" == shell ]]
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
    # Each member's kind and link target, from the verbose listing (GNU tar
    # and bsdtar both start a line with the mode, where `l` is a symlink and
    # `h` a hard link, and end it with `<name> -> <target>` or `<name> link to
    # <target>`), whose lines match the plain listing's one to one.
    names=() lines=()
    while IFS= read -r line; do names+=("$line"); done <<<"$members"
    while IFS= read -r line; do lines+=("$line"); done < <(tar -tvzf "$archive")
    (( ${#names[@]} == ${#lines[@]} )) \
      || { echo "$name: its verbose listing does not match its members" >&2; exit 1; }
    bad=()
    for i in "${!names[@]}"; do
      member="${names[i]%/}" line="${lines[i]}"
      # shell itself is a folder, never a link others would be written through.
      if [[ "$member" == shell && "${line:0:1}" != d ]]; then bad+=("shell (type ${line:0:1})"); continue; fi
      case "${line:0:1}" in
        - | d) ;;
        l)
          target="${line#*" $member -> "}"
          [[ "$target" != "$line" ]] && inside_shell "${member%/*}" "$target" \
            || bad+=("$member -> $target")
          ;;
        h)
          target="${line#*" $member link to "}"
          [[ "$target" != "$line" ]] && inside_shell "" "$target" && [[ ! "$target" =~ (^|/)\.\.(/|$) ]] \
            || bad+=("$member link to $target")
          ;;
        *) bad+=("$member (type ${line:0:1})") ;;
      esac
    done
    (( ${#bad[@]} == 0 )) \
      || { echo "$name holds links leading outside shell/ or entries that are not files, folders or links:" >&2
        printf '%s\n' "${bad[@]}" >&2; exit 1; }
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
