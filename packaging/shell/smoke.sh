#!/usr/bin/env bash
# Checks a shell/ as it ships, after packaging (inside the macOS bundle, or
# extracted from the Linux tarball or the Windows zip):
#
#   packaging/shell/smoke.sh <shell-dir>
#
# Its Node, launcher, Engram and payload.json (the marker build.sh writes last)
# are where crates/pi-rpc/src/embedded.rs looks for them, they run at the
# versions packaging/shell pins (build.sh, package.json), payload.json names
# those same versions, and the launcher starts from a scratch HOME without
# writing into <shell-dir>. Offline.
set -euo pipefail

[[ $# -eq 1 ]] || { echo "usage: $0 <shell-dir>" >&2; exit 2; }
shell="$1"
here="$(cd "$(dirname "$0")" && pwd)"
pin() { sed -n "s/^$1=//p" "$here/build.sh"; }
node_version="$(pin node_version)" engram_version="$(pin engram_version)"
semver='^[0-9]+\.[0-9]+\.[0-9]+$'
[[ "$node_version" =~ $semver && "$engram_version" =~ $semver ]] \
  || { echo "no exact Node/Engram pins in $here/build.sh" >&2; exit 1; }

# A path for a Windows program (node.exe) when running under Git Bash.
native() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}

if [[ -f "$shell/node/node.exe" ]]; then
  node="$shell/node/node.exe" engram="$shell/engram/engram.exe" windows=1
else
  node="$shell/node/bin/node" engram="$shell/engram/engram" windows=0
fi
launcher="$shell/node_modules/gentle-pi/bin/gentle-shell.mjs"
for file in "$node" "$launcher" "$engram" "$shell/payload.json"; do
  [[ -f "$file" ]] || { echo "incomplete shell payload: no $file" >&2; exit 1; }
done
if [[ "$windows" == 0 ]]; then
  for file in "$node" "$engram"; do
    [[ -x "$file" ]] || { echo "not executable: $file" >&2; exit 1; }
  done
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home" "$work/tmp" "$work/xdg"
export HOME="$work/home" TMPDIR="$work/tmp" XDG_CONFIG_HOME="$work/xdg/config" \
  XDG_CACHE_HOME="$work/xdg/cache" XDG_STATE_HOME="$work/xdg/state" XDG_DATA_HOME="$work/xdg/data"
export NODE_COMPILE_CACHE="$(native "$work/tmp/node-compile-cache")"
unset NODE_OPTIONS NODE_PATH
if [[ "$windows" == 1 ]]; then
  mkdir -p "$work/home/AppData/Roaming" "$work/home/AppData/Local"
  export USERPROFILE="$(native "$work/home")" APPDATA="$(native "$work/home/AppData/Roaming")" \
    LOCALAPPDATA="$(native "$work/home/AppData/Local")" TEMP="$(native "$work/tmp")" TMP="$(native "$work/tmp")"
fi

# Every path under <dir> with its size and modification time, one per line.
listing() {
  "$node" -e 'const fs = require("fs"), path = require("path"), root = process.argv[1];
for (const file of fs.readdirSync(root, { recursive: true }).sort()) {
  const stat = fs.lstatSync(path.join(root, file));
  console.log(`${file}\t${stat.size}\t${stat.mtimeMs}`);
}' "$(native "$1")"
}

[[ "$("$node" --version)" == "v$node_version" ]] || { echo "the embedded Node is not v$node_version" >&2; exit 1; }
[[ "$("$engram" --version)" == "engram $engram_version" ]] \
  || { echo "the embedded Engram is not $engram_version" >&2; exit 1; }

carried="$("$node" -p "require(process.argv[1]).dependencies['gentle-pi']" "$(native "$here/package.json")")"
[[ "$carried" =~ $semver ]] || { echo "gentle-pi is not pinned to an exact version: $carried" >&2; exit 1; }
pi="$("$node" -p "require(process.argv[1]).dependencies['@earendil-works/pi-coding-agent']" "$(native "$here/package.json")")"
[[ "$pi" =~ $semver ]] || { echo "Pi is not pinned to an exact version: $pi" >&2; exit 1; }
marker="$("$node" -p 'const m = require(process.argv[1]); [m.node, m["gentle-pi"], m.pi, m.engram].join(" ")' \
  "$(native "$shell/payload.json")")" || marker=""
expected="$node_version $carried $pi $engram_version"
[[ "$marker" == "$expected" ]] \
  || { echo "payload.json names $marker, not the pinned $expected (node gentle-pi pi engram)" >&2; exit 1; }
listing "$shell" >"$work/before.txt"
status=0
version="$("$node" "$(native "$launcher")" --version)" || status=$?
[[ "$status" == 0 ]] || { echo "the embedded Gentle Shell exited $status: $version" >&2; exit 1; }
grep -qxF "gentle-shell $carried" <<<"$version" \
  || { echo "the embedded Gentle Shell is not gentle-shell $carried: $version" >&2; exit 1; }
listing "$shell" >"$work/after.txt"
diff "$work/before.txt" "$work/after.txt" >&2 \
  || { echo "launching wrote into $shell" >&2; exit 1; }

echo "ok: Node v$node_version, Engram $engram_version, $version"
