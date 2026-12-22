#!/usr/bin/env bash
# Checks a shell/ as it ships, after packaging (inside the macOS bundle, or
# extracted from the Linux tarball or the Windows zip):
#
#   packaging/shell/smoke.sh <shell-dir>
#
# Its Node, launcher, Engram and payload.json (the marker build.sh writes last)
# are where crates/pi-rpc/src/embedded.rs looks for them, they run at the
# versions packaging/shell pins (build.sh, package.json), payload.json names
# those same versions, the gentle-ai gentle-pi published is the pinned one, and
# the launcher answers `--version` from a scratch HOME without writing into
# <shell-dir>, and its npm takes its global prefix and cache from the folder
# the app sets (GENTLE_SHELL_NPM_DIR; build.sh's builtin npmrc), or the home
# folder when it is unset. Every program from <shell-dir> runs under `env -i` with only
# sandbox.sh's allow-list, so none of the caller's other variables (on CI:
# GITHUB_ENV, GITHUB_PATH, ACTIONS_*) reach it. Offline.
set -euo pipefail

[[ $# -eq 1 ]] || { echo "usage: $0 <shell-dir>" >&2; exit 2; }
shell="$1"
here="$(cd "$(dirname "$0")" && pwd)"
pin() { sed -n "s/^$1=//p" "$here/build.sh"; }
node_version="$(pin node_version)" engram_version="$(pin engram_version)"
gentle_ai_version="$(pin gentle_ai_version)"
semver='^[0-9]+\.[0-9]+\.[0-9]+$'
[[ "$node_version" =~ $semver && "$engram_version" =~ $semver && "$gentle_ai_version" =~ $semver ]] \
  || { echo "no exact Node/Engram/gentle-ai pins in $here/build.sh" >&2; exit 1; }
# shellcheck source=packaging/shell/sandbox.sh
. "$here/sandbox.sh"

# A path for a Windows program (node.exe) when running under Git Bash.
native() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}

if [[ -f "$shell/node/node.exe" ]]; then
  node_dir="$shell/node" node="$shell/node/node.exe" engram="$shell/engram/engram.exe" windows=1
  npm_cli="$shell/node/node_modules/npm/bin/npm-cli.js"
  gentle_ai="$shell/node_modules/gentle-pi/.gentle-ai/v$gentle_ai_version/gentle-ai.exe"
else
  node_dir="$shell/node/bin" node="$shell/node/bin/node" engram="$shell/engram/engram" windows=0
  npm_cli="$shell/node/lib/node_modules/npm/bin/npm-cli.js"
  gentle_ai="$shell/node_modules/gentle-pi/.gentle-ai/v$gentle_ai_version/gentle-ai"
fi
launcher="$shell/node_modules/gentle-pi/bin/gentle-shell.mjs"
for file in "$node" "$launcher" "$engram" "$gentle_ai" "$npm_cli" "$shell/payload.json"; do
  [[ -f "$file" ]] || { echo "incomplete shell payload: no $file" >&2; exit 1; }
done
if [[ "$windows" == 0 ]]; then
  for file in "$node" "$engram" "$gentle_ai"; do
    [[ -x "$file" ]] || { echo "not executable: $file" >&2; exit 1; }
  done
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
sandbox_init "$work" "$node_dir"

# Every path under <dir> with its size and modification time, one per line.
listing() {
  sandboxed "$node" -e 'const fs = require("fs"), path = require("path"), root = process.argv[1];
for (const file of fs.readdirSync(root, { recursive: true }).sort()) {
  const stat = fs.lstatSync(path.join(root, file));
  console.log(`${file}\t${stat.size}\t${stat.mtimeMs}`);
}' "$(native "$1")"
}

[[ "$(sandboxed "$node" --version)" == "v$node_version" ]] || { echo "the embedded Node is not v$node_version" >&2; exit 1; }
[[ "$(sandboxed "$engram" --version)" == "engram $engram_version" ]] \
  || { echo "the embedded Engram is not $engram_version" >&2; exit 1; }
[[ "$(sandboxed "$gentle_ai" version | tr -d '\r')" == "gentle-ai $gentle_ai_version" ]] \
  || { echo "the embedded gentle-ai is not $gentle_ai_version" >&2; exit 1; }

carried="$(sandboxed "$node" -p "require(process.argv[1]).dependencies['gentle-pi']" "$(native "$here/package.json")")"
[[ "$carried" =~ $semver ]] || { echo "gentle-pi is not pinned to an exact version: $carried" >&2; exit 1; }
pi="$(sandboxed "$node" -p "require(process.argv[1]).dependencies['@earendil-works/pi-coding-agent']" "$(native "$here/package.json")")"
[[ "$pi" =~ $semver ]] || { echo "Pi is not pinned to an exact version: $pi" >&2; exit 1; }
marker="$(sandboxed "$node" -p 'const m = require(process.argv[1]); [m.node, m["gentle-pi"], m.pi, m.engram].join(" ")' \
  "$(native "$shell/payload.json")")" || marker=""
expected="$node_version $carried $pi $engram_version"
[[ "$marker" == "$expected" ]] \
  || { echo "payload.json names $marker, not the pinned $expected (node gentle-pi pi engram)" >&2; exit 1; }
listing "$shell" >"$work/before.txt"
status=0
version="$(sandboxed "$node" "$(native "$launcher")" --version)" || status=$?
[[ "$status" == 0 ]] || { echo "the embedded Gentle Shell exited $status: $version" >&2; exit 1; }
grep -qxF "gentle-shell $carried" <<<"$version" \
  || { echo "the embedded Gentle Shell is not gentle-shell $carried: $version" >&2; exit 1; }
# Without the sandbox's npm cache, as the app runs it.
npm_env=()
for entry in "${sandbox[@]}"; do [[ "$entry" == npm_config_cache=* ]] || npm_env+=("$entry"); done
npm_prefix="$(native "$work/npm-global")" npm_cache="$(native "$work/npm-cache")"
# Both npm checks run from an empty project folder, so no .npmrc in the
# caller's working folder (npm reads a project's config) changes their answer.
mkdir "$work/project"
npm_says="$(cd "$work/project" && env -i "${npm_env[@]}" GENTLE_SHELL_NPM_DIR="$(native "$work")/" \
  "$node" "$(native "$npm_cli")" config get prefix cache | tr -d '\r')" || npm_says=""
[[ "$npm_says" == "prefix=$npm_prefix"$'\n'"cache=$npm_cache" ]] \
  || { echo "the embedded npm does not take its prefix and cache from GENTLE_SHELL_NPM_DIR: $npm_says" >&2; exit 1; }
# Run without the app (the variables unset, e.g. by hand), from a project
# folder: its prefix and cache fall back to the user's home folder, never to
# the project (a literal `${...}` folder there) nor inside <shell-dir>.
npm_unset="$(cd "$work/project" && env -i "${npm_env[@]}" \
  "$node" "$(native "$npm_cli")" config get prefix cache | tr -d '\r')" || npm_unset=""
npm_home="$(native "$work/home")"
[[ "$npm_unset" == "prefix=$(native "$work/home/npm-global")"$'\n'"cache=$(native "$work/home/npm-cache")" ]] \
  || { echo "without GENTLE_SHELL_NPM_DIR the embedded npm's prefix and cache are not in $npm_home: $npm_unset" >&2; exit 1; }
[[ -z "$(ls -A "$work/project")" ]] || { echo "the embedded npm wrote into its working folder" >&2; exit 1; }
listing "$shell" >"$work/after.txt"
diff "$work/before.txt" "$work/after.txt" >&2 \
  || { echo "launching wrote into $shell" >&2; exit 1; }

echo "ok: Node v$node_version, Engram $engram_version, gentle-ai $gentle_ai_version, $version"
