#!/usr/bin/env bash
# Tests the packaging/shell scripts that guard the release's payload, without
# building one (seconds, offline; needs `node` on PATH):
#
#   packaging/shell/test.sh
#
# - archive.sh unpack, on tiny tarballs written here: a well-formed one and
#   one laid out like a real payload (npm's .bin links, Node's bin/npm, a
#   symlinked package folder) unpack; a missing or malformed SHA-256, a
#   digest mismatch, a member outside shell/ or with `..`, a symlink or hard
#   link leading outside shell/ (chains of symlinks through other symlinks
#   included, also when the chain names a link in another letter case,
#   Unicode normalization or with a trailing dot, and when the owner field
#   spells a fake link target), a member listed twice or under a symlink, a
#   hard link to an absent, later, folder or link member, a member that is
#   not a file, folder or link, a shell that is not a folder, a header
#   tar-members.mjs does not read, headers that differ from tar's listing (a
#   name in NFC listed in NFD and the reverse are the same member, a
#   different accent is not), a
#   checker that crashes or exits with one of Node's own codes (10, 12), no
#   payload.json and an existing shell/ in <out-dir> each fail with exit 1
#   and their message, extracting nothing; a NODE_OPTIONS in the caller's
#   environment never reaches the checker; a pack and unpack round trip with
#   this OS's tar gives back the same tree (names compared NFC-normalized on
#   macOS, where bsdtar extracts them in NFD).
# - tar-members.mjs itself, on tarballs no tar may read the same way: a bad
#   header checksum, data after the end-of-archive blocks (a whole block or
#   a final partial one), GNU.sparse pax
#   keys, a malformed pax record, a pax path and a GNU long name on one
#   member, a pax size on a link and a truncated gzip stream each exit 66
#   with the reason, and archive.sh unpack refuses them extracting nothing;
#   two spellings of one path (NFC and NFD, two letter cases) are listed
#   twice under macOS's and Windows's rule (process.platform, set for the
#   check) and not under Linux's, a hard link still names its target by its
#   exact spelling there, and archive.sh applies this OS's rule.
# - sandbox.sh: `sandboxed` passes exactly its allow-list (none of GITHUB_ENV,
#   GITHUB_PATH, GITHUB_OUTPUT, GITHUB_STEP_SUMMARY, ACTIONS_*, tokens or npm
#   and Node settings), and `same_fields` accepts the same fields in any order
#   and formatting and rejects any other difference. The only other variables
#   tolerated are the ones the OS adds to every process (os_injected).
# - check-targets.sh accepts release.yml and fails on copies whose shell,
#   build and smoke target lists differ.
#
# Scratch goes to a fresh `mktemp -d`, removed on exit.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
command -v node >/dev/null 2>&1 || { echo "packaging/shell/test.sh needs node on PATH" >&2; exit 2; }
node="$(command -v node)"
windows=0
command -v cygpath >/dev/null 2>&1 && windows=1
platform_name=linux
[[ "$(uname -s)" != Darwin ]] || platform_name=darwin
[[ "$windows" == 0 ]] || platform_name=windows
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
# symlink), h:<name>=<target> (a hard link), p:<name> (a FIFO), x:<key>=<value>
# (a pax header for the next entry), X:<text> (a pax header whose data is
# <text> and a newline, as is), L:<name> (a GNU long name for the next
# entry). Names are UTF-8. MKTAR_UNAME sets every header's owner name;
# MKTAR_MAGIC=v7 writes v7 headers (no magic); MKTAR_BADSUM=<name> stores a
# wrong checksum in <name>'s header; MKTAR_TRAILER=1 writes a block of data
# after the end-of-archive blocks; MKTAR_TAIL=<n> writes <n> nonzero bytes
# there instead (less than a block); MKTAR_TRUNCATE=<n> drops the gzip
# stream's last <n> bytes. The
# entries go on stdin, never as arguments: Git Bash rewrites an argument such
# as `l:shell/a=/etc/passwd` into a Windows path for a Windows program.
mktar() {
  local out="$1"
  shift
  printf '%s\n' "$@" | MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' "$node" -e 'const fs = require("fs"), zlib = require("zlib");
const out = process.argv[1];
const entries = fs.readFileSync(0, "utf8").split("\n").filter((line) => line !== "");
const blocks = [];
const v7 = process.env.MKTAR_MAGIC === "v7";
for (const entry of entries) {
  const type = entry[0], rest = entry.slice(2), linked = type === "l" || type === "h" || type === "x";
  const name = linked ? rest.slice(0, rest.indexOf("=")) : rest;
  const link = linked ? rest.slice(rest.indexOf("=") + 1) : "";
  let data = type === "f" ? Buffer.from("{}\n") : Buffer.alloc(0);
  if (type === "X") data = Buffer.from(`${rest}\n`);
  if (type === "L") data = Buffer.from(`${rest}\u0000`);
  if (type === "x") {
    const body = ` ${name}=${link}\n`;
    let length = Buffer.byteLength(body) + 1;
    while (Buffer.byteLength(length + body) !== length) length++;
    data = Buffer.from(length + body);
  }
  const header = Buffer.alloc(512);
  const put = (text, at, size, encoding = "latin1") => header.write(text, at, size, encoding);
  const octal = (n, size) => n.toString(8).padStart(size - 1, "0");
  put(type === "x" || type === "X" ? "PaxHeader" : type === "L" ? "././@LongLink" : name, 0, 100, "utf8");
  put(octal(type === "d" ? 0o755 : 0o644, 8), 100, 8);
  put(octal(0, 8), 108, 8);
  put(octal(0, 8), 116, 8);
  put(octal(data.length, 12), 124, 12);
  put(octal(1700000000, 12), 136, 12);
  header.fill(0x20, 148, 156);
  put({ f: "0", d: "5", l: "2", h: "1", p: "6", x: "x", X: "x", L: "L" }[type], 156, 1);
  if (type !== "x") put(link, 157, 100, "utf8");
  if (!v7) put("ustar\u000000", 257, 8);
  if (process.env.MKTAR_UNAME) put(process.env.MKTAR_UNAME, 265, 32, "utf8");
  let sum = 0;
  for (const byte of header) sum += byte;
  if (process.env.MKTAR_BADSUM === name) sum += 1;
  put(sum.toString(8).padStart(6, "0") + "\u0000 ", 148, 8);
  blocks.push(header, data, Buffer.alloc((512 - (data.length % 512)) % 512));
}
blocks.push(Buffer.alloc(1024));
if (process.env.MKTAR_TRAILER) blocks.push(Buffer.alloc(512, "x"));
if (process.env.MKTAR_TAIL) blocks.push(Buffer.alloc(Number(process.env.MKTAR_TAIL), "x"));
const gz = zlib.gzipSync(Buffer.concat(blocks));
fs.writeFileSync(out, gz.subarray(0, gz.length - Number(process.env.MKTAR_TRUNCATE || 0)));' "$(native "$out")"
}

# ---- archive.sh unpack ----

archive="$here/archive.sh"
# A link to a link and links into folders are fine: no link's path or target
# goes on through another link. Every leg can extract it: Git Bash's tar
# copies a symlink's target instead of linking it, so it cannot make a link
# to a folder holding the link (`.`, shell/ itself: "Too many levels of
# symbolic links"); those are in good-ancestor-links, on macOS and Linux.
good=(d:shell/ f:shell/payload.json d:shell/node/ d:shell/node/bin/ f:shell/node/lib.js
  l:shell/node/bin/npm=../lib.js l:shell/node/bin/npx=npm h:shell/node/copy.js=shell/node/lib.js)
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

# expect_refused <case> <archive> <sha256> <message line> [<detail line>]:
# exit 1, <message line> and <detail line> as lines of stderr, and nothing in
# <out-dir>.
expect_refused() {
  local name="$1" line="$4" detail="${5:-}"
  unpack_case "$1" "$2" "$3"
  if [[ "$status" != 1 ]]; then
    fail "unpack $name: exit $status, expected 1"
  elif ! grep -qxF -- "$line" "$scratch/$name/stderr"; then
    fail "unpack $name: stderr lacks '$line':"; cat "$scratch/$name/stderr" >&2
  elif [[ -n "$detail" ]] && ! grep -qxF -- "$detail" "$scratch/$name/stderr"; then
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

# expect_unpacked <case> <entry>...: a tarball of <entry>s unpacks.
expect_unpacked() {
  local name="$1" file="$scratch/archives/$1.tar.gz"
  shift
  mktar "$file" "$@"
  unpack_case "$name" "$file" "$(sha256_of "$file")"
  if [[ "$status" == 0 && "$stdout" == "$(cd "$scratch/$name/out" && pwd)/shell" ]]; then
    pass "unpack $name"
  else
    fail "unpack $name: exit $status, printed '$stdout'"; cat "$scratch/$name/stderr" >&2
  fi
}
# Links to shell/ itself and to the link's own folder (see good).
if [[ "$windows" == 0 ]]; then
  expect_unpacked good-ancestor-links d:shell/ f:shell/payload.json d:shell/node/ d:shell/node/bin/ \
    l:shell/here=. l:shell/up=node/bin/../..
fi
# A payload's links as npm and Node's archive make them (build.sh's shell/
# holds 16, all like these: node_modules/.bin/* and node/bin/*), and a
# package folder that is itself a symlink (npm's `install-links=false` or a
# workspace). The rule refuses only a link that goes on through such a
# folder (payload-layout-through-link below); a built payload has none.
npm_layout=(d:shell/ f:shell/payload.json d:shell/node/ d:shell/node/bin/ d:shell/node/lib/
  d:shell/node/lib/node_modules/ d:shell/node/lib/node_modules/npm/ d:shell/node/lib/node_modules/npm/bin/
  f:shell/node/lib/node_modules/npm/bin/npm-cli.js f:shell/node/lib/node_modules/npm/bin/npx-cli.js
  l:shell/node/bin/npm=../lib/node_modules/npm/bin/npm-cli.js l:shell/node/bin/npx=../lib/node_modules/npm/bin/npx-cli.js
  d:shell/node_modules/ d:shell/node_modules/pkg/ d:shell/node_modules/pkg/bin/ f:shell/node_modules/pkg/bin/x
  d:shell/node_modules/@scope/ d:shell/node_modules/@scope/cli/ f:shell/node_modules/@scope/cli/bin.mjs
  d:shell/node_modules/.bin/ l:shell/node_modules/.bin/x=../pkg/bin/x l:shell/node_modules/.bin/cli=../@scope/cli/bin.mjs
  l:shell/node_modules/linked=pkg)
expect_unpacked payload-layout "${npm_layout[@]}"
if [[ "$windows" == 0 && "$status" == 0 ]] \
  && [[ "$(readlink "$scratch/payload-layout/out/shell/node/bin/npm")" != ../lib/node_modules/npm/bin/npm-cli.js ]]; then
  fail "unpack payload-layout: shell/node/bin/npm is not its symlink"
fi

# pack, then unpack with the digest it printed: this OS's own tar writes the
# archive (a symlink and, but on Windows, where `>` is not allowed in a name,
# a name with ` -> ` in it included).
mkdir -p "$scratch/src/shell/node/bin"
echo '{}' >"$scratch/src/shell/payload.json"
echo lib >"$scratch/src/shell/node/lib.js"
[[ "$windows" == 1 ]] || echo odd >"$scratch/src/shell/node/a -> b.txt"
# Over 100 bytes (a GNU long name or a pax path) and not ASCII: the headers
# tar-members.mjs reads must name what this tar lists.
long="$scratch/src/shell/node_modules/@a-scope-with-a-long-name/a-package-with-a-long-name/lib/a-deep-folder"
mkdir -p "$long"
echo long >"$long/a-file-with-a-long-name-too.js"
echo accents >"$scratch/src/shell/node/caf$(printf '\303\251').txt"
ln -s ../lib.js "$scratch/src/shell/node/bin/npm"
status=0
packed_sha="$("$archive" pack "$scratch/src/shell" "$scratch/archives/packed.tar.gz" 2>"$scratch/pack.err")" || status=$?
pack_status=$status
unpack_case round-trip "$scratch/archives/packed.tar.gz" "$packed_sha"
# tree_of <dir>: each path under <dir>, its type and its content or link
# target, sorted. On macOS the names are compared NFC-normalized: bsdtar
# extracts a name in NFD there whatever spelling the source folder holds,
# and APFS opens either as the same file. Elsewhere they are compared as
# bytes.
tree_of() {
  TREE_NFC="$([[ "$(uname -s)" != Darwin ]] || echo 1)" "$node" -e 'const fs = require("fs"), path = require("path");
const lines = [];
const walk = (dir, rel) => {
  for (const name of fs.readdirSync(dir)) {
    const full = path.join(dir, name), at = rel ? `${rel}/${name}` : name, stat = fs.lstatSync(full);
    const shown = process.env.TREE_NFC ? at.normalize("NFC") : at;
    if (stat.isSymbolicLink()) lines.push(`${shown} -> ${fs.readlinkSync(full)}`);
    else if (stat.isDirectory()) { lines.push(`${shown}/`); walk(full, at); }
    else lines.push(`${shown}: ${JSON.stringify(fs.readFileSync(full, "latin1"))}`);
  }
};
walk(process.argv[1], "");
process.stdout.write(lines.sort().join("\n") + "\n");' "$(native "$1")"
}
# Each tree into a file, its exit checked and payload.json required, so a
# walker that fails on both sides can't pass as two equal empty trees.
tree_ok=0
tree_of "$scratch/src/shell" >"$scratch/tree-src" && tree_of "$scratch/round-trip/out/shell" >"$scratch/tree-out" \
  && grep -qx 'payload.json: .*' "$scratch/tree-src" && tree_ok=1
if [[ "$pack_status" == 0 && "$status" == 0 && "$tree_ok" == 1 && "$stdout" == "$(cd "$scratch/round-trip/out" && pwd)/shell" ]] \
  && diff "$scratch/tree-src" "$scratch/tree-out" >&2; then
  pass "pack and unpack round trip"
else
  fail "pack and unpack round trip: pack exit $pack_status, unpack exit $status, printed '$stdout'"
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
# Targets as the headers hold them (tar-members.mjs), never as `tar -tv`
# prints them.
refused_archive symlink-backslash "$links" 'shell/a -> ..\x' 'l:shell/a=..\x'
refused_archive hardlink-absolute "$links" "shell/b link to /etc/passwd" h:shell/b=/etc/passwd
refused_archive hardlink-outside "$links" "shell/b link to other/file" h:shell/b=other/file
refused_archive hardlink-dotdot "$links" "shell/b link to shell/../x" h:shell/b=shell/../x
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
# The rule on a payload-like layout: .bin/y goes on through the symlinked
# package folder linked.
refused_archive payload-layout-through-link "$links" "shell/node_modules/.bin/y -> ../linked/bin/x" \
  "${npm_layout[@]:2}" l:shell/node_modules/.bin/y=../linked/bin/x
# macOS and Windows find the link up under UP, ú under ú and up under
# up., so these chains escape there as symlink-chain does (R3-001 of T7d).
refused_archive symlink-chain-case "$links" "shell/n/esc -> UP/../.." \
  d:shell/n/ l:shell/n/up=.. l:shell/n/esc=UP/../..
nfc="$(printf '\303\272')" nfd="u$(printf '\314\201')"
refused_archive symlink-chain-unicode "$links" "shell/n/esc -> $nfd/../.." \
  d:shell/n/ "l:shell/n/$nfc=.." "l:shell/n/esc=$nfd/../.."
refused_archive symlink-chain-trailing-dot "$links" "shell/n/esc -> up./../.." \
  d:shell/n/ l:shell/n/up=.. l:shell/n/esc=up./../..
refused_archive member-under-link-case "$links" "shell/l/x (under the link shell/l)" \
  d:shell/n/ l:shell/L=n f:shell/l/x
refused_archive hardlink-symlink-case "$links" "shell/b link to shell/f" \
  f:shell/f l:shell/F=payload.json h:shell/b=shell/f
refused_archive member-backslash "$links" 'shell/a\\..\\x (a control character or backslash in its name)' 'f:shell/a\..\x'
# The owner field spells the link's marker with a deeper target: `tar -tv`
# prints it first, so reading targets from that text finds b/c/d/e/... and
# never sees ../.. (R1-001 of T7d). The target comes from the header itself.
MKTAR_UNAME=" shell/n/a -> b/c/d/e/" refused_archive uname-spoof "$links" "shell/n/a -> ../.." \
  d:shell/n/ l:shell/n/a=../..
# pax headers win over the ustar fields, as tar reads them.
refused_archive pax-linkpath "$links" "shell/a -> ../escape" x:linkpath=../escape l:shell/a=payload.json
refused_archive pax-path "$links" "shell/n/esc -> up/../.." \
  d:shell/n/ l:shell/n/up=.. x:path=shell/n/esc l:shell/n/ok=up/../..
MKTAR_MAGIC=v7 refused_archive v7-header "holds a tar header archive.sh does not read:" \
  "a header that is neither ustar nor GNU (v7)" f:shell/x

# A tar that lists one member more than the headers hold, and a checker that
# crashes: each refused with its own message, never read as a verdict on the
# members (R3-003 of T7d).
mkdir -p "$scratch/fake-tar" "$scratch/fake-node"
real_tar="$(command -v tar)"
printf '#!/usr/bin/env bash\n"%s" "$@" || exit $?\n[[ "$1" != -tzf ]] || echo shell/extra\n' "$real_tar" >"$scratch/fake-tar/tar"
printf '#!/usr/bin/env bash\necho boom >&2\nexit 1\n' >"$scratch/fake-node/node"
chmod +x "$scratch/fake-tar/tar" "$scratch/fake-node/node"
PATH="$scratch/fake-tar:$PATH" expect_refused listing-mismatch "$scratch/archives/good.tar.gz" "$good_sha" \
  "good.tar.gz: its headers do not list the members tar lists:" \
  'member 9: the headers say "(nothing)", tar listed "shell/extra"'
# bsdtar on macOS lists a non-ASCII name in another Unicode normalization
# than its header holds (libarchive turns names it reads from an archive
# into NFD there): one name in NFC and NFD is the same member, in either
# direction; another name is still a mismatch (T7f).
# listing_shim <dir> <member>...: a fake tar in <dir> whose `-tzf` prints
# exactly <member>s, one per line, as bytes (the real tar's text would
# depend on the locale: GNU tar escapes non-ASCII under LC_ALL=C), and which
# runs the real tar for anything else.
listing_shim() {
  local dir="$1"
  shift
  mkdir -p "$dir"
  printf '%s\n' "$@" >"$dir/listing"
  printf '#!/usr/bin/env bash\n[[ "$1" == -tzf ]] || exec "%s" "$@"\ncat "%s"\n' "$real_tar" "$dir/listing" >"$dir/tar"
  chmod +x "$dir/tar"
}
cafe_nfc="shell/caf$(printf '\303\251').txt" cafe_nfd="shell/cafe$(printf '\314\201').txt"
cafe_grave="shell/caf$(printf '\303\250').txt"
listing_shim "$scratch/tar-nfd" shell/ shell/payload.json "$cafe_nfd"
listing_shim "$scratch/tar-nfc" shell/ shell/payload.json "$cafe_nfc"
listing_shim "$scratch/tar-grave" shell/ shell/payload.json "$cafe_grave"
PATH="$scratch/tar-nfd:$PATH" expect_unpacked listing-nfd-of-nfc-header d:shell/ f:shell/payload.json "f:$cafe_nfc"
PATH="$scratch/tar-nfc:$PATH" expect_unpacked listing-nfc-of-nfd-header d:shell/ f:shell/payload.json "f:$cafe_nfd"
file="$scratch/archives/listing-other-name.tar.gz"
mktar "$file" d:shell/ f:shell/payload.json "f:$cafe_nfc"
PATH="$scratch/tar-grave:$PATH" expect_refused listing-other-name "$file" "$(sha256_of "$file")" \
  "listing-other-name.tar.gz: its headers do not list the members tar lists:" \
  'member 3: the headers say "shell/caf\u00e9.txt", tar listed "shell/caf\u00e8.txt"'
PATH="$scratch/fake-node:$PATH" expect_refused checker-crash "$scratch/archives/good.tar.gz" "$good_sha" \
  "good.tar.gz: could not check its members (tar-members.mjs exited 1)"
# Node itself exits 10 (an internal JavaScript failure) and 12 (a bad debug
# option, e.g. from NODE_OPTIONS): never a verdict on the members (R3-001 of
# T7d's review).
for code in 10 12; do
  mkdir -p "$scratch/fake-node-$code"
  printf '#!/usr/bin/env bash\nexit %s\n' "$code" >"$scratch/fake-node-$code/node"
  chmod +x "$scratch/fake-node-$code/node"
  PATH="$scratch/fake-node-$code:$PATH" expect_refused "node-exit-$code" "$scratch/archives/good.tar.gz" "$good_sha" \
    "good.tar.gz: could not check its members (tar-members.mjs exited $code)"
done
# A NODE_OPTIONS of the caller's never reaches the checker: with it, Node
# would refuse to start (exit 9) or exit 12.
status=0
mkdir -p "$scratch/node-options"
stdout="$(NODE_OPTIONS=--no-such-option-for-test "$archive" unpack "$scratch/archives/good.tar.gz" "$good_sha" \
  "$scratch/node-options/out" 2>"$scratch/node-options/stderr")" || status=$?
if [[ "$status" == 0 && "$stdout" == "$(cd "$scratch/node-options/out" && pwd)/shell" ]]; then
  pass "unpack with NODE_OPTIONS set"
else
  fail "unpack with NODE_OPTIONS set: exit $status, printed '$stdout'"; cat "$scratch/node-options/stderr" >&2
fi
# unread_case <case> <reason> <entry>...: tar-members.mjs refuses a tarball
# of <entry>s (after shell/ and shell/payload.json) with exit 66 and <reason>
# as its stdout, and archive.sh unpack refuses it, extracting nothing. The
# system's tar may refuse some of them first, each tar its own way (GNU tar,
# bsdtar), so for unpack only the refusal is checked, not its message.
unread_case() {
  local name="$1" reason="$2" file="$scratch/archives/$1.tar.gz" code=0 said
  shift 2
  mktar "$file" d:shell/ f:shell/payload.json "$@"
  said="$("$node" "$(native "$here/tar-members.mjs")" "$(native "$file")" </dev/null 2>"$scratch/$name.checker.err")" \
    || code=$?
  if [[ "$code" != 66 || "$said" != "$reason" ]]; then
    fail "tar-members $name: exit $code, said '$said', expected 66 and '$reason'"; cat "$scratch/$name.checker.err" >&2
    return
  fi
  unpack_case "$name" "$file" "$(sha256_of "$file")"
  if [[ "$status" == 0 || -n "$stdout" ]]; then
    fail "unpack $name: exit $status, printed '$stdout'"
  elif [[ -e "$scratch/$name/out" && -n "$(ls -A "$scratch/$name/out")" ]]; then
    fail "unpack $name: extracted $(ls -A "$scratch/$name/out")"
  else
    pass "tar-members and unpack $name"
  fi
}
# R3-003 of T7d's review.
MKTAR_BADSUM=shell/x unread_case bad-checksum "a header with a bad checksum after 2 members" f:shell/x
MKTAR_TRAILER=1 unread_case data-after-end "data after the end-of-archive block" f:shell/x
# Less than a block after the end: still checked, byte by byte.
MKTAR_TAIL=1 unread_case data-after-end-partial "data after the end-of-archive block" f:shell/x
MKTAR_TAIL=511 unread_case data-after-end-511 "data after the end-of-archive block" f:shell/x
unread_case gnu-sparse "a sparse member" x:GNU.sparse.major=1 f:shell/x
unread_case pax-malformed "a malformed pax record" "X:99 path=shell/x" f:shell/x
unread_case pax-and-long-name "a member named by both a pax header and a GNU long name" \
  x:path=shell/a L:shell/b f:shell/c
unread_case pax-size-on-link "shell/a carries data but is not a regular file" x:size=5 l:shell/a=payload.json
MKTAR_TRUNCATE=12 unread_case truncated-gzip "unexpected end of file" f:shell/x

# Two spellings of one path where the archive is extracted: macOS (APFS)
# and Windows (NTFS) open NFC and NFD, or two letter cases, as one file, so
# there a second spelling is listed twice; Linux compares bytes. Each
# platform's rule is checked here on every OS, through process.platform; a
# hard link still names its target by its exact spelling.
# dup_case <case> <platform> <exit> <stdout> <entry>...: tar-members.mjs on
# a tarball of shell/, shell/payload.json and <entry>s, listed as tar would.
dup_case() {
  local name="$1" platform="$2" want="$3" reason="$4" file="$scratch/archives/$1-$2.tar.gz" code=0 said
  shift 4
  mktar "$file" d:shell/ f:shell/payload.json "$@"
  said="$(printf '%s\n' shell/ shell/payload.json "${@#?:}" | sed 's/=.*//' \
    | "$node" --import "data:text/javascript,Object.defineProperty(process,'platform',{value:'$platform'})" \
      "$(native "$here/tar-members.mjs")" "$(native "$file")" 2>"$scratch/$name.checker.err")" || code=$?
  if [[ "$code" == "$want" && "$said" == "$reason" ]]; then
    pass "tar-members $name on $platform"
  else
    fail "tar-members $name on $platform: exit $code, said '$said', expected $want and '$reason'"
    cat "$scratch/$name.checker.err" >&2
  fi
}
for platform in darwin win32; do
  dup_case duplicate-nfc-nfd "$platform" 64 "$cafe_nfd (listed twice)" "f:$cafe_nfc" "f:$cafe_nfd"
  dup_case duplicate-case "$platform" 64 "shell/a (listed twice)" f:shell/A f:shell/a
  dup_case hardlink-exact-name "$platform" 0 "" f:shell/x h:shell/y=shell/x
done
dup_case duplicate-nfc-nfd linux 0 "" "f:$cafe_nfc" "f:$cafe_nfd"
dup_case duplicate-case linux 0 "" f:shell/A f:shell/a
# And on this OS's own tar, through archive.sh.
if [[ "$platform_name" == linux ]]; then
  expect_unpacked duplicate-case-here d:shell/ f:shell/payload.json f:shell/A f:shell/a
else
  refused_archive duplicate-case-here "$links" "shell/a (listed twice)" f:shell/A f:shell/a
fi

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
[[ "$windows" == 0 ]] || allowed+=(USERPROFILE APPDATA LOCALAPPDATA TEMP TMP SystemRoot windir ComSpec PATHEXT)
platform=linux
[[ "$(uname -s)" != Darwin ]] || platform=darwin
[[ "$windows" == 0 ]] || platform=windows

# os_injected <platform>: the variables the OS itself adds to every process
# it starts, whatever environment it was given, so `env -i` cannot keep them
# out: macOS's CoreFoundation sets __CF_USER_TEXT_ENCODING, and Git Bash's
# runtime re-exports MSYSTEM and SYSTEMDRIVE to every Windows program. Named
# one by one: any other variable is still a failure.
os_injected() {
  case "$1" in
    darwin) echo __CF_USER_TEXT_ENCODING ;;
    windows) printf '%s\n' MSYSTEM SYSTEMDRIVE ;;
  esac
}

# same_env <platform> <expected names> <seen names>: whether the names agree,
# once <platform>'s os_injected names are dropped from both (and, on Windows,
# whose names are case-insensitive, in upper case); prints the difference.
same_env() {
  local platform="$1" expected="$2" seen="$3" injected
  injected="$(os_injected "$platform")"
  if [[ "$platform" == windows ]]; then
    expected="$(tr '[:lower:]' '[:upper:]' <<<"$expected")" seen="$(tr '[:lower:]' '[:upper:]' <<<"$seen")"
  fi
  if [[ -n "$injected" ]]; then
    expected="$(grep -vxF -e "$injected" <<<"$expected" || true)"
    seen="$(grep -vxF -e "$injected" <<<"$seen" || true)"
  fi
  expected="$(LC_ALL=C sort <<<"$expected")" seen="$(LC_ALL=C sort <<<"$seen")"
  [[ "$seen" == "$expected" ]] && return
  diff <(echo "$expected") <(echo "$seen") || true
  return 1
}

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
if same_env "$platform" "$expected" "$seen" >"$scratch/env.diff"; then
  pass "sandboxed passes only its allow-list"
else
  fail "sandboxed passed a different environment:"; cat "$scratch/env.diff" >&2
fi
# same_env itself, on every platform's list: each OS's own variables are
# tolerated there and nowhere else, and nothing else is.
env_case() {
  local name="$1" want="$2" status=0
  same_env "$3" "$expected" "$(printf '%s\n' "$expected" "${@:4}")" >/dev/null || status=$?
  if [[ "$status" == "$want" ]]; then pass "same_env $name"; else fail "same_env $name: exit $status, expected $want"; fi
}
env_case darwin-cf-encoding 0 darwin __CF_USER_TEXT_ENCODING
env_case windows-msystem 0 windows MSYSTEM SYSTEMDRIVE
env_case linux-cf-encoding 1 linux __CF_USER_TEXT_ENCODING
env_case darwin-msystem 1 darwin MSYSTEM
env_case windows-other 1 windows MSYSTEM GITHUB_TOKEN
env_case darwin-other 1 darwin __CF_USER_TEXT_ENCODING NODE_OPTIONS
env_case windows-lower-case 0 windows msystem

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
  if [[ "$status" == 1 ]] && grep -qF "the shell legs, their outputs, the build legs and the smoke legs must name the same targets" "$scratch/targets.err"; then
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
targets_case smoke-leg-missing "$in_job"' job == "smoke:" && /target: x86_64-pc-windows-msvc$/ { next } 1'
targets_case smoke-leg-other "$in_job"' job == "smoke:" && /target: x86_64-unknown-linux-gnu$/ { sub(/x86_64-unknown-linux-gnu/, "aarch64-unknown-linux-gnu") } 1'
targets_case build-leg-twice "$in_job"' { print } job == "build:" && /target: x86_64-unknown-linux-gnu$/ { print "          - os: ubuntu-24.04"; print "            target: x86_64-unknown-linux-gnu" }'

if (( failures > 0 )); then
  echo "$failures packaging/shell test(s) failed" >&2
  exit 1
fi
echo "all packaging/shell tests passed"
