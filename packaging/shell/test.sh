#!/usr/bin/env bash
# Tests the packaging/shell scripts that guard the release's payload, without
# building one (seconds, offline; needs `node` on PATH):
#
#   packaging/shell/test.sh
#
# - archive.sh unpack, on tiny tarballs written here: a well-formed one
#   unpacks; a missing or malformed SHA-256, a digest mismatch, a member
#   outside shell/ or with `..`, a symlink or hard link leading outside
#   shell/ (chains of symlinks through other symlinks included), a member
#   listed twice or under a symlink, a hard link to an absent, later, folder
#   or link member, a member that is not a file, folder or link, a shell that
#   is not a folder, no payload.json and an existing shell/ in <out-dir> each
#   fail with exit 1 and their message, extracting nothing.
# - sandbox.sh: `sandboxed` passes exactly its allow-list (none of GITHUB_ENV,
#   GITHUB_PATH, GITHUB_OUTPUT, GITHUB_STEP_SUMMARY, ACTIONS_*, tokens or npm
#   and Node settings), and `same_fields` accepts the same fields in any order
#   and formatting and rejects any other difference.
# - check-targets.sh accepts release.yml and fails on copies whose shell and
#   build target lists differ.
#
# Scratch goes to a fresh `mktemp -d`, removed on exit.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
command -v node >/dev/null 2>&1 || { echo "packaging/shell/test.sh needs node on PATH" >&2; exit 2; }
node="$(command -v node)"
windows=0
command -v cygpath >/dev/null 2>&1 && windows=1
native() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
failures=0
pass() { echo "ok: $1"; }
fail() { echo "FAIL: $1" >&2; failures=$((failures + 1)); }

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

# mktar <archive> <entry>...: a .tar.gz (ustar) holding exactly <entry>s, in
# order: f:<name> (a small file), d:<name>/ (a folder), l:<name>=<target> (a
# symlink), h:<name>=<target> (a hard link), p:<name> (a FIFO).
mktar() {
  "$node" -e 'const fs = require("fs"), zlib = require("zlib");
const [out, ...entries] = process.argv.slice(1);
const blocks = [];
for (const entry of entries) {
  const type = entry[0], rest = entry.slice(2), linked = type === "l" || type === "h";
  const name = linked ? rest.slice(0, rest.indexOf("=")) : rest;
  const link = linked ? rest.slice(rest.indexOf("=") + 1) : "";
  const data = type === "f" ? Buffer.from("{}\n") : Buffer.alloc(0);
  const header = Buffer.alloc(512);
  const put = (text, at, size) => header.write(text, at, size, "latin1");
  const octal = (n, size) => n.toString(8).padStart(size - 1, "0");
  put(name, 0, 100);
  put(octal(type === "d" ? 0o755 : 0o644, 8), 100, 8);
  put(octal(0, 8), 108, 8);
  put(octal(0, 8), 116, 8);
  put(octal(data.length, 12), 124, 12);
  put(octal(1700000000, 12), 136, 12);
  header.fill(0x20, 148, 156);
  put({ f: "0", d: "5", l: "2", h: "1", p: "6" }[type], 156, 1);
  put(link, 157, 100);
  put("ustar\u000000", 257, 8);
  let sum = 0;
  for (const byte of header) sum += byte;
  put(sum.toString(8).padStart(6, "0") + "\u0000 ", 148, 8);
  blocks.push(header, data, Buffer.alloc((512 - (data.length % 512)) % 512));
}
blocks.push(Buffer.alloc(1024));
fs.writeFileSync(out, zlib.gzipSync(Buffer.concat(blocks)));' "$(native "$1")" "${@:2}"
}

# ---- archive.sh unpack ----

archive="$here/archive.sh"
# A link to a link, links into folders and up to shell/ itself are fine: no
# link's path or target goes on through another link.
good=(d:shell/ f:shell/payload.json d:shell/node/ d:shell/node/bin/ f:shell/node/lib.js
  l:shell/node/bin/npm=../lib.js l:shell/node/bin/npx=npm l:shell/here=. l:shell/up=node/bin/../..
  h:shell/node/copy.js=shell/node/lib.js)
mkdir "$scratch/archives"
mktar "$scratch/archives/good.tar.gz" "${good[@]}"
good_sha="$(sha256_of "$scratch/archives/good.tar.gz")"

# unpack_case <case> <archive> <sha256>: runs unpack into a fresh
# $scratch/<case>/out, leaving its exit code, stdout and stderr in status,
# stdout and $scratch/<case>/stderr.
unpack_case() {
  mkdir -p "$scratch/$1"
  status=0
  stdout="$("$archive" unpack "$2" "$3" "$scratch/$1/out" 2>"$scratch/$1/stderr")" || status=$?
}

# expect_refused <case> <archive> <sha256> <message line> [<detail>]: exit 1,
# <message line> as a line of stderr (and <detail> in it), and nothing in
# <out-dir>.
expect_refused() {
  local name="$1" line="$4" detail="${5:-}"
  unpack_case "$1" "$2" "$3"
  if [[ "$status" != 1 ]]; then
    fail "unpack $name: exit $status, expected 1"
  elif ! grep -qxF -- "$line" "$scratch/$name/stderr"; then
    fail "unpack $name: stderr lacks '$line':"; cat "$scratch/$name/stderr" >&2
  elif [[ -n "$detail" ]] && ! grep -qF -- "$detail" "$scratch/$name/stderr"; then
    fail "unpack $name: stderr lacks '$detail':"; cat "$scratch/$name/stderr" >&2
  elif [[ -n "$stdout" ]]; then
    fail "unpack $name: printed '$stdout'"
  elif [[ -e "$scratch/$name/out" && -n "$(ls -A "$scratch/$name/out")" ]]; then
    fail "unpack $name: extracted $(ls -A "$scratch/$name/out")"
  else
    pass "unpack $name"
  fi
}

# refused_archive <case> <message tail> <detail> <entry>...: a tarball of
# <entry>s (with shell/payload.json) refused with "<case>.tar.gz <message tail>".
refused_archive() {
  local name="$1" tail="$2" detail="$3" file
  shift 3
  file="$scratch/archives/$name.tar.gz"
  mktar "$file" d:shell/ f:shell/payload.json "$@"
  expect_refused "$name" "$file" "$(sha256_of "$file")" "$name.tar.gz $tail" "$detail"
}

unpack_case good "$scratch/archives/good.tar.gz" "$good_sha"
if [[ "$status" != 0 ]]; then
  fail "unpack good: exit $status"; cat "$scratch/good/stderr" >&2
elif [[ "$stdout" != "$(cd "$scratch/good/out" && pwd)/shell" || ! -f "$scratch/good/out/shell/payload.json" ]]; then
  fail "unpack good: printed '$stdout'"
elif [[ "$windows" == 0 && "$(readlink "$scratch/good/out/shell/node/bin/npm")" != ../lib.js ]]; then
  fail "unpack good: shell/node/bin/npm is not the symlink ../lib.js"
else
  pass "unpack good"
fi

# pack, then unpack with the digest it printed: this OS's own tar writes the
# archive (a symlink and, but on Windows, where `>` is not allowed in a name,
# a name with ` -> ` in it included).
mkdir -p "$scratch/src/shell/node/bin"
echo '{}' >"$scratch/src/shell/payload.json"
echo lib >"$scratch/src/shell/node/lib.js"
[[ "$windows" == 1 ]] || echo odd >"$scratch/src/shell/node/a -> b.txt"
ln -s ../lib.js "$scratch/src/shell/node/bin/npm"
status=0
packed_sha="$("$archive" pack "$scratch/src/shell" "$scratch/archives/packed.tar.gz" 2>"$scratch/pack.err")" || status=$?
unpack_case round-trip "$scratch/archives/packed.tar.gz" "$packed_sha"
if [[ "$status" == 0 && "$stdout" == "$(cd "$scratch/round-trip/out" && pwd)/shell" ]] \
  && diff -r "$scratch/src/shell" "$scratch/round-trip/out/shell" >&2; then
  pass "pack and unpack round trip"
else
  fail "pack and unpack round trip: pack exit $status, unpack printed '$stdout'"
  cat "$scratch/pack.err" "$scratch/round-trip/stderr" >&2
fi

expect_refused empty-sha "$scratch/archives/good.tar.gz" "" "no SHA-256 recorded for good.tar.gz (got '')"
upper="$(tr a-f A-F <<<"$good_sha")"
expect_refused uppercase-sha "$scratch/archives/good.tar.gz" "$upper" \
  "no SHA-256 recorded for good.tar.gz (got '$upper')"
expect_refused short-sha "$scratch/archives/good.tar.gz" "${good_sha:1}" \
  "no SHA-256 recorded for good.tar.gz (got '${good_sha:1}')"
other_sha="$(printf '%064d' 0)"
expect_refused digest-mismatch "$scratch/archives/good.tar.gz" "$other_sha" \
  "checksum mismatch for good.tar.gz: expected $other_sha, got $good_sha"
links="holds links leading outside shell/ or entries that are not files, folders or links:"
refused_archive outside "holds files outside shell/:" other/file f:other/file
refused_archive dotdot "holds files outside shell/:" shell/../evil f:shell/../evil
refused_archive symlink-absolute "$links" "shell/a -> /etc/passwd" l:shell/a=/etc/passwd
refused_archive symlink-up "$links" "shell/a -> ../outside" l:shell/a=../outside
refused_archive symlink-parent "$links" "shell/a -> .." l:shell/a=..
refused_archive symlink-round-trip "$links" "shell/n/a -> ../../shell/x" d:shell/n/ l:shell/n/a=../../shell/x
# GNU tar lists a backslash as `\\`, and a hard link target with its leading
# `shell/../` (or `/`) removed: the detail is only the member.
refused_archive symlink-backslash "$links" "shell/a -> " 'l:shell/a=..\x'
refused_archive hardlink-absolute "$links" "shell/b link to" h:shell/b=/etc/passwd
refused_archive hardlink-outside "$links" "shell/b link to other/file" h:shell/b=other/file
refused_archive hardlink-dotdot "$links" "shell/b link to" h:shell/b=shell/../x
# Lexically inside shell/, but up is shell/ on disk, so esc is two levels
# above it (R3-001).
refused_archive symlink-chain "$links" "shell/n/esc -> up/../.." \
  d:shell/n/ l:shell/n/up=.. l:shell/n/esc=up/../..
# u1 is shell/a/b and u2 shell/a on disk, so u3 is three levels above shell/.
refused_archive symlink-chain-deep "$links" "shell/a/b/c/u3 -> u2/../../../.." \
  d:shell/a/ d:shell/a/b/ d:shell/a/b/c/ l:shell/a/b/c/u1=.. l:shell/a/b/c/u2=u1/.. l:shell/a/b/c/u3=u2/../../../..
refused_archive symlink-through-link "$links" "shell/b -> l/../payload.json" \
  d:shell/n/ l:shell/l=n l:shell/b=l/../payload.json
refused_archive member-under-link "$links" "shell/l/x (under the link shell/l)" \
  d:shell/n/ l:shell/l=n f:shell/l/x
refused_archive duplicate "$links" "shell/x (listed twice)" f:shell/x l:shell/x=payload.json
refused_archive hardlink-absent "$links" "shell/b link to shell/missing" h:shell/b=shell/missing
refused_archive hardlink-folder "$links" "shell/b link to shell/d" d:shell/d/ h:shell/b=shell/d
refused_archive hardlink-symlink "$links" "shell/b link to shell/l" l:shell/l=payload.json h:shell/b=shell/l
refused_archive hardlink-later "$links" "shell/b link to shell/c" h:shell/b=shell/c f:shell/c
refused_archive hardlink-through-link "$links" "shell/b link to shell/n/esc/x" \
  d:shell/n/ l:shell/n/up=.. l:shell/n/esc=up/../.. h:shell/b=shell/n/esc/x
refused_archive fifo "$links" "shell/fifo (type p)" p:shell/fifo
mktar "$scratch/archives/shell-link.tar.gz" l:shell=. f:shell/payload.json
expect_refused shell-link "$scratch/archives/shell-link.tar.gz" "$(sha256_of "$scratch/archives/shell-link.tar.gz")" \
  "shell-link.tar.gz $links" "shell (type l)"
mktar "$scratch/archives/no-payload.tar.gz" d:shell/ f:shell/other
expect_refused no-payload "$scratch/archives/no-payload.tar.gz" \
  "$(sha256_of "$scratch/archives/no-payload.tar.gz")" "no-payload.tar.gz holds no shell/payload.json"

# An existing shell/ stays as it was.
mkdir -p "$scratch/existing/out/shell"
echo keep >"$scratch/existing/out/shell/keep"
status=0
stdout="$("$archive" unpack "$scratch/archives/good.tar.gz" "$good_sha" "$scratch/existing/out" 2>"$scratch/existing/stderr")" \
  || status=$?
if [[ "$status" == 1 && -z "$stdout" ]] \
  && grep -qxF "$(cd "$scratch/existing/out" && pwd)/shell already exists" "$scratch/existing/stderr" \
  && [[ "$(ls -A "$scratch/existing/out/shell")" == keep && "$(cat "$scratch/existing/out/shell/keep")" == keep ]]; then
  pass "unpack existing-shell"
else
  fail "unpack existing-shell: exit $status, stdout '$stdout'"; cat "$scratch/existing/stderr" >&2
fi

# ---- sandbox.sh ----

# shellcheck source=packaging/shell/sandbox.sh
. "$here/sandbox.sh"
sandbox_init "$scratch/sandbox" "$(dirname "$node")"
allowed=(PATH HOME TMPDIR XDG_CONFIG_HOME XDG_CACHE_HOME XDG_STATE_HOME XDG_DATA_HOME NODE_COMPILE_CACHE
  npm_config_userconfig npm_config_globalconfig npm_config_cache npm_config_update_notifier
  npm_config_fund npm_config_audit HTTPS_PROXY EXTRA)
# Git Bash's runtime adds SYSTEMDRIVE for every Windows program it starts.
[[ "$windows" == 0 ]] || allowed+=(USERPROFILE APPDATA LOCALAPPDATA TEMP TMP SystemRoot windir ComSpec PATHEXT SYSTEMDRIVE)
expected="$(printf '%s\n' "${allowed[@]}" | LC_ALL=C sort)"
seen="$(
  export GITHUB_ENV=x GITHUB_PATH=x GITHUB_OUTPUT=x GITHUB_STEP_SUMMARY=x GITHUB_TOKEN=x
  export ACTIONS_RUNTIME_TOKEN=x ACTIONS_ID_TOKEN_REQUEST_URL=x ACTIONS_CACHE_URL=x
  export NODE_OPTIONS=--inspect NODE_PATH=x npm_config_registry=http://x.invalid NPM_TOKEN=x
  export HTTPS_PROXY=http://proxy.invalid:1
  unset https_proxy HTTP_PROXY http_proxy NO_PROXY no_proxy
  sandbox_init "$scratch/sandbox" "$(dirname "$node")"
  sandboxed EXTRA=1 "$node" -e 'console.log(Object.keys(process.env).join("\n"))' | tr -d '\r' | LC_ALL=C sort
)"
if [[ "$windows" == 1 ]]; then
  # Windows names are case-insensitive, and SYSTEMDRIVE may be absent.
  seen="$(tr '[:lower:]' '[:upper:]' <<<"$seen" | grep -vx SYSTEMDRIVE | LC_ALL=C sort)"
  expected="$(tr '[:lower:]' '[:upper:]' <<<"$expected" | grep -vx SYSTEMDRIVE | LC_ALL=C sort)"
fi
if [[ "$seen" == "$expected" ]]; then
  pass "sandboxed passes only its allow-list"
else
  fail "sandboxed passed a different environment:"; diff <(echo "$expected") <(echo "$seen") >&2 || true
fi

# same_fields <case> <expected exit> <json> <name=value>...
fields_case() {
  local name="$1" want="$2" json="$3" status=0
  shift 3
  printf '%s' "$json" >"$scratch/fields.json"
  same_fields "$scratch/fields.json" "$@" 2>"$scratch/fields.err" || status=$?
  if [[ "$status" == "$want" ]]; then pass "same_fields $name"; else fail "same_fields $name: exit $status, expected $want"; cat "$scratch/fields.err" >&2; fi
}
fields_case reordered 0 $'{\n  "b": "2",\n  "a": "x=y"\n}\n' a=x=y b=2
fields_case other-value 1 '{"a":"1","b":"3"}' a=1 b=2
fields_case extra-field 1 '{"a":"1","b":"2","c":"3"}' a=1 b=2
fields_case missing-field 1 '{"a":"1"}' a=1 b=2
fields_case number 1 '{"a":1,"b":"2"}' a=1 b=2
fields_case array 1 '["a=1","b=2"]' a=1 b=2
fields_case malformed 1 '{"a":"1",' a=1

# ---- check-targets.sh ----

workflow="$root/.github/workflows/release.yml"
if "$here/check-targets.sh" "$workflow" >/dev/null 2>"$scratch/targets.err"; then
  pass "check-targets release.yml"
else
  fail "check-targets release.yml"; cat "$scratch/targets.err" >&2
fi
# targets_case <case> <awk program>: a copy of release.yml edited by <awk
# program> must fail with the lists in its message.
targets_case() {
  local copy="$scratch/release-$1.yml" status=0
  awk "$2" "$workflow" >"$copy"
  if cmp -s "$copy" "$workflow"; then fail "check-targets $1: the edit changed nothing"; return; fi
  "$here/check-targets.sh" "$copy" >/dev/null 2>"$scratch/targets.err" || status=$?
  if [[ "$status" == 1 ]] && grep -qF "the shell legs, their outputs and the build legs must name the same targets" "$scratch/targets.err"; then
    pass "check-targets $1"
  else
    fail "check-targets $1: exit $status"; cat "$scratch/targets.err" >&2
  fi
}
in_job='/^  [A-Za-z0-9_-]+:[ ]*$/ { job = $1 }'
targets_case build-leg-without-shell "$in_job"' job == "build:" && /target: x86_64-unknown-linux-gnu$/ { sub(/x86_64-unknown-linux-gnu/, "aarch64-unknown-linux-gnu") } 1'
targets_case shell-leg-missing "$in_job"' job == "shell:" && /target: x86_64-pc-windows-msvc$/ { next } 1'
targets_case output-missing "$in_job"' job == "shell:" && /^      x86_64-pc-windows-msvc: / { next } 1'
targets_case output-reads-another "$in_job"' job == "shell:" && /^      x86_64-apple-darwin: / { sub(/outputs\[\047x86_64-apple-darwin/, "outputs[\047aarch64-apple-darwin") } 1'
targets_case build-leg-twice "$in_job"' { print } job == "build:" && /target: x86_64-unknown-linux-gnu$/ { print "          - os: ubuntu-24.04"; print "            target: x86_64-unknown-linux-gnu" }'

if (( failures > 0 )); then
  echo "$failures packaging/shell test(s) failed" >&2
  exit 1
fi
echo "all packaging/shell tests passed"
