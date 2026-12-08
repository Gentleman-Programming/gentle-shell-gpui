#!/usr/bin/env bash
# Builds the Gentle Shell the app ships (`shell/`, crates/pi-rpc/src/embedded.rs)
# for one release target into <out-dir>/shell:
#
#   shell/node/                  the official Node archive, SHA-256 checked, trimmed
#                                (node/bin/node; on Windows node\node.exe)
#   shell/node_modules/gentle-pi gentle-pi and its pinned Pi, from package.json and
#                                package-lock.json beside this script (`npm ci`),
#                                with the gentle-ai its postinstall publishes in
#                                node_modules/gentle-pi/.gentle-ai/
#   shell/engram/engram          Engram's official release, SHA-256 checked (on
#                                Windows engram\engram.exe), for gentle-ai and
#                                gentle-engram, so setup installs none
#   shell/payload.json           the versions inside ({"node","gentle-pi","pi",
#                                "engram"}), written last, once every check
#                                passed: the app ignores a shell/ without it
#
#   packaging/shell/build.sh <target-triple> <out-dir>
#   packaging/shell/build.sh --update-lock      # rewrite package-lock.json
#
# Only the payload's path goes to stdout; the tools' output goes to stderr.
#
# It must run on the target's own OS and architecture: gentle-pi's postinstall
# fetches the gentle-ai for the machine it runs on (on Windows it builds it with
# the Go >= 1.25.10 on PATH). npm and the postinstall run with HOME, npm's
# configuration and cache in a scratch folder, so nothing reads or writes the
# runner's real home, and only gentle-pi's own install script runs (as Gentle
# Shell's release installs it). Bump the pins: docs/development.md.
set -euo pipefail
umask 022

node_version=24.21.0
engram_version=3.7.2
here="$(cd "$(dirname "$0")" && pwd)"

# <target> -> "<node dist> <archive extension> <sha256>", from
# https://nodejs.org/dist/v$node_version/SHASUMS256.txt
node_pin() {
  case "$1" in
    x86_64-unknown-linux-gnu) echo "linux-x64 tar.gz 6e1db87ef58b8819e5d5402eff1536491b18edd8eb7bee5ef7897876e88dc5ff" ;;
    aarch64-unknown-linux-gnu) echo "linux-arm64 tar.gz 724282c3b43aec998aa9527380465b45d229e021b58035f5f4f63095eabfe5d5" ;;
    aarch64-apple-darwin) echo "darwin-arm64 tar.gz bed7eea5325e1108f32ce5228ddd6a5f0f08a499ee42aa7442aea583702f6057" ;;
    x86_64-apple-darwin) echo "darwin-x64 tar.gz 1462cb3b3046b815cf8ea436d3da450ec1a9f11dac7e5a46b0ada5305d7e8097" ;;
    x86_64-pc-windows-msvc) echo "win-x64 zip 158f7685b44de51f6c0df1d153526cbcd3e1bc739a8dfc607721cef75de9e541" ;;
    *) return 1 ;;
  esac
}

# <target> -> "<engram asset suffix> <sha256>", from
# https://github.com/Gentleman-Programming/engram/releases/download/v$engram_version/checksums.txt
# (the same pins as Gentle Shell's scripts/installer-downloads.mjs)
engram_pin() {
  case "$1" in
    x86_64-unknown-linux-gnu) echo "linux_amd64.tar.gz 8db9d5db1c1574b8b830aac4ffbe86c024014aed6b9a3f0406ac3361a152cdf0" ;;
    aarch64-unknown-linux-gnu) echo "linux_arm64.tar.gz cdbbcb68d3e842d3e52e27edccef55e6fe98ce3cdbc90cd79894323b029efb50" ;;
    aarch64-apple-darwin) echo "darwin_arm64.tar.gz f96e08db8f47ca49ebc034eba30e468db81eb56df98f9bf21a73366b510695e4" ;;
    x86_64-apple-darwin) echo "darwin_amd64.tar.gz d35623443a5d85e8f78338cda5d0bb73b2f7ec6217a57e4abb71904a3e0d6287" ;;
    x86_64-pc-windows-msvc) echo "windows_amd64.zip 515a716ce966202058d4b9f310626fde72583cfc64ccefbf0dcc81456260089c" ;;
    *) return 1 ;;
  esac
}

host_target() {
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) echo x86_64-unknown-linux-gnu ;;
    Linux-aarch64 | Linux-arm64) echo aarch64-unknown-linux-gnu ;;
    Darwin-arm64) echo aarch64-apple-darwin ;;
    Darwin-x86_64) echo x86_64-apple-darwin ;;
    MINGW*-x86_64 | MSYS*-x86_64 | CYGWIN*-x86_64) echo x86_64-pc-windows-msvc ;;
    *) echo unknown ;;
  esac
}

# A path for a Windows program (node.exe, npm) when running under Git Bash.
native() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

# Downloads, verifies and extracts the pinned Node for <target> into <dest>.
fetch_node() {
  local target="$1" dest="$2" dist ext sha name archive
  read -r dist ext sha <<<"$(node_pin "$target")"
  name="node-v$node_version-$dist"
  archive="$work/$name.$ext"
  curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$archive" \
    "https://nodejs.org/dist/v$node_version/$name.$ext"
  if [[ "$(sha256_of "$archive")" != "$sha" ]]; then
    echo "checksum mismatch for $name.$ext (expected $sha)" >&2
    exit 1
  fi
  mkdir "$work/node-extract"
  if [[ "$ext" == zip ]]; then
    if command -v unzip >/dev/null 2>&1; then
      unzip -q "$archive" -d "$work/node-extract"
    else
      powershell.exe -NoProfile -NonInteractive -Command \
        "Expand-Archive -LiteralPath '$(native "$archive")' -DestinationPath '$(native "$work/node-extract")'"
    fi
  else
    tar -xzf "$archive" -C "$work/node-extract"
  fi
  mv "$work/node-extract/$name" "$dest"
}

# Downloads and verifies the pinned Engram for <target> and puts only its
# executable at <dest> (engram, or engram.exe on Windows).
fetch_engram() {
  local target="$1" dest="$2" suffix sha name archive member
  local pin
  pin="$(engram_pin "$target")" || { echo "no pinned Engram for $target" >&2; exit 2; }
  read -r suffix sha <<<"$pin"
  name="engram_${engram_version}_$suffix"
  archive="$work/$name"
  curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$archive" \
    "https://github.com/Gentleman-Programming/engram/releases/download/v$engram_version/$name"
  if [[ "$(sha256_of "$archive")" != "$sha" ]]; then
    echo "checksum mismatch for $name (expected $sha)" >&2
    exit 1
  fi
  mkdir "$work/engram-extract"
  member="$(basename "$dest")"
  if [[ "$suffix" == *.zip ]]; then
    if command -v unzip >/dev/null 2>&1; then
      unzip -q "$archive" "$member" -d "$work/engram-extract"
    else
      powershell.exe -NoProfile -NonInteractive -Command \
        "Expand-Archive -LiteralPath '$(native "$archive")' -DestinationPath '$(native "$work/engram-extract")'"
    fi
  else
    tar -xzf "$archive" -C "$work/engram-extract" "$member"
  fi
  mkdir -p "$(dirname "$dest")"
  mv "$work/engram-extract/$member" "$dest"
  chmod 755 "$dest"
}

# Starts the embedded Gentle Shell as the app does: `--mode rpc`, with the
# variables crates/pi-rpc/src/embedded.rs (`EmbeddedInstall::env`) sets, its
# home in the scratch folder, and stdin closed, so it exits once its first
# start (setup included, which installs packages from npm) is done. Memory is
# off (`ENGRAM_STARTUP_POLICY=disabled`): it never reaches an Engram server
# running on this machine. One still running after <seconds> is stopped with
# everything it started (not a failure: its log's tail goes to stderr); so is
# whatever it left running when it exited. Fails when it exits on its own with
# a non-zero status. Its output goes to <log>.
#
# Unix: it runs in its own process group (job control); the leader is only
# signalled while it runs (never once `wait` reaped it), and its group after
# that only while the group still exists. Git Bash: its Windows pid is read
# while it runs and its tree stopped with `taskkill //T` on timeout; once the
# leader exited on its own nothing is signalled (its Windows pid may already
# name another process), so children it left keep running there.
rpc_start() {
  local seconds="$1" log="$2" home="$work/embedded-home" pid waited=0 global status=0 timed_out=0 winpid=""
  global="$home/npm-global"
  [[ "$windows" == 1 ]] || global="$home/npm-global/bin"
  mkdir -p "$work/project"
  # Its own process group (job control), so the whole tree can be stopped.
  set -m
  (
    export GENTLE_SHELL_HOME="$(native "$home/agent")" PI_CODING_AGENT_DIR="$(native "$home/agent")" \
      GENTLE_PI_AGENT_HOME="$(native "$home/agent")" GENTLE_PI_CONFIG_HOME="$(native "$home/gentle-ai")" \
      GENTLE_SHELL_CONFIG="$(native "$home/config.json")" GENTLE_AI_HOME="$(native "$home/gentle-ai-state")" \
      GENTLE_AI_PI_CONFIG_DIR="$(native "$home/gentle-ai")" GENTLE_AI_NO_SELF_UPDATE=1 \
      npm_config_prefix="$(native "$home/npm-global")" npm_config_cache="$(native "$home/npm-cache")" \
      GENTLE_TOWER_HOME="$(native "$home/tower/sessions")" \
      GENTLE_AI_ENGRAM_BIN="$(native "$engram")" ENGRAM_BIN="$(native "$engram")" \
      ENGRAM_STARTUP_POLICY=disabled PATH="$PATH:$global"
    # A session works in its project folder (the app's tab cwd), never in
    # shell/: gentle-pi writes per-project files (.atl/) there.
    cd "$work/project"
    exec "$node" "$(native "$shell/$pkg/bin/gentle-shell.mjs")" --mode rpc
  ) </dev/null >"$log" 2>&1 &
  pid=$!
  set +m
  while kill -0 "$pid" 2>/dev/null; do
    winpid="$(cat "/proc/$pid/winpid" 2>/dev/null || printf '%s' "$winpid")"
    if (( waited >= seconds )); then
      timed_out=1
      echo "note: --mode rpc still ran after ${seconds}s; stopping it and what it started. Its output ended with:" >&2
      tail -n 20 "$log" >&2
      stop_running "$pid" "$winpid"
      break
    fi
    sleep 1
    waited=$((waited + 1))
  done
  wait "$pid" 2>/dev/null || status=$?
  # What it started and left running; the leader itself is gone. Under Git
  # Bash its Windows pid may already name another process, so nothing is
  # signalled there: leftovers of a launcher that exited on its own are not
  # stopped on Windows (a timed-out one was stopped as a tree above).
  [[ -n "$winpid" ]] || stop_group "$pid"
  if [[ "$timed_out" == 0 && "$status" != 0 ]]; then
    echo "the embedded Gentle Shell exited $status in --mode rpc; its output ended with:" >&2
    tail -n 20 "$log" >&2
    exit 1
  fi
}

# Stops <pid>, still running (not yet reaped), with everything it started:
# its Windows tree <winpid> under Git Bash; else its process group when it
# leads one, or its descendants one by one.
stop_running() {
  local pid="$1" winpid="$2"
  if [[ -n "$winpid" ]]; then
    taskkill //T //F //PID "$winpid" >/dev/null 2>&1 || true
  elif [[ "$(ps -o pgid= -p "$pid" 2>/dev/null | tr -d ' ')" == "$pid" ]]; then
    stop_group "$pid"
  else
    kill_descendants "$pid"
    kill -KILL "$pid" 2>/dev/null || true
  fi
}

# Stops process group <pgid> if it still exists: TERM, then KILL after 10 s.
stop_group() {
  local pgid="$1" tries
  kill -0 -- "-$pgid" 2>/dev/null || return 0
  kill -TERM -- "-$pgid" 2>/dev/null || true
  for tries in 1 2 3 4 5 6 7 8 9 10; do
    kill -0 -- "-$pgid" 2>/dev/null || return 0
    sleep 1
  done
  kill -KILL -- "-$pgid" 2>/dev/null || true
  sleep 1
}

# Kills every descendant of <pid>, deepest first.
kill_descendants() {
  local child
  for child in $(pgrep -P "$1" 2>/dev/null); do
    kill_descendants "$child"
    kill -KILL "$child" 2>/dev/null || true
  done
}

# Every path under <dir> with its size and modification time, one per line.
listing() {
  "$node" -e 'const fs = require("fs"), path = require("path"), root = process.argv[1];
for (const file of fs.readdirSync(root, { recursive: true }).sort()) {
  const stat = fs.lstatSync(path.join(root, file));
  console.log(`${file}\t${stat.size}\t${stat.mtimeMs}`);
}' "$(native "$1")"
}

# npm and every script it runs: the pinned Node first on PATH, HOME, npm's
# config and cache, XDG folders and (Windows) USERPROFILE in the scratch
# folder; inherited npm settings, NODE_OPTIONS and NODE_PATH dropped.
isolate() {
  local node_dir="$1" home="$work/home"
  mkdir -p "$home" "$work/npm-cache" "$work/xdg"
  : >"$work/npmrc"
  : >"$work/npmrc-global"
  while IFS='=' read -r name _; do
    case "$name" in
      npm_config_* | NPM_CONFIG_* | NODE_OPTIONS | NODE_PATH | GENTLE_PI_SKIP_GENTLE_AI_INSTALL) unset "$name" ;;
    esac
  done < <(env)
  export PATH="$node_dir:$PATH"
  export HOME="$home"
  export XDG_CONFIG_HOME="$work/xdg/config" XDG_CACHE_HOME="$work/xdg/cache" \
    XDG_STATE_HOME="$work/xdg/state" XDG_DATA_HOME="$work/xdg/data"
  # Node's compile cache and every temporary file stay in the scratch dir too.
  mkdir -p "$work/tmp"
  export TMPDIR="$work/tmp" NODE_COMPILE_CACHE="$(native "$work/tmp/node-compile-cache")"
  export npm_config_userconfig="$(native "$work/npmrc")" \
    npm_config_globalconfig="$(native "$work/npmrc-global")" \
    npm_config_cache="$(native "$work/npm-cache")" \
    npm_config_update_notifier=false npm_config_fund=false npm_config_audit=false
  if [[ "$windows" == 1 ]]; then
    mkdir -p "$home/AppData/Roaming" "$home/AppData/Local"
    export USERPROFILE="$(native "$home")" APPDATA="$(native "$home/AppData/Roaming")" \
      LOCALAPPDATA="$(native "$home/AppData/Local")" TEMP="$(native "$work/tmp")" TMP="$(native "$work/tmp")"
  fi
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [[ $# -eq 1 && "$1" == --update-lock ]]; then
  target="$(host_target)"
  node_pin "$target" >/dev/null || { echo "unsupported host for --update-lock: $target" >&2; exit 2; }
  windows=0
  [[ "$target" == *windows* ]] && windows=1
  fetch_node "$target" "$work/node"
  if [[ "$windows" == 1 ]]; then node_dir="$work/node"; node="$node_dir/node.exe"; npm_cli="$node_dir/node_modules/npm/bin/npm-cli.js"
  else node_dir="$work/node/bin"; node="$node_dir/node"; npm_cli="$work/node/lib/node_modules/npm/bin/npm-cli.js"; fi
  isolate "$node_dir"
  (cd "$here" && "$node" "$(native "$npm_cli")" install --package-lock-only --ignore-scripts) >&2
  echo "$here/package-lock.json"
  exit 0
fi

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <target-triple> <out-dir> | $0 --update-lock" >&2
  exit 2
fi
target="$1"
node_pin "$target" >/dev/null || { echo "unsupported target: $target" >&2; exit 2; }
if [[ "$(host_target)" != "$target" ]]; then
  echo "build $target on its own OS and architecture (this host is $(host_target))" >&2
  exit 2
fi
mkdir -p "$2"
out="$(cd "$2" && pwd)"
shell="$out/shell"
[[ ! -e "$shell" ]] || { echo "$shell already exists" >&2; exit 1; }
windows=0
[[ "$target" == *windows* ]] && windows=1

mkdir "$shell"
fetch_node "$target" "$shell/node"
if [[ "$windows" == 1 ]]; then
  node_dir="$shell/node"
  node="$node_dir/node.exe"
  npm_dir="$node_dir/node_modules/npm"
  rm -f "$node_dir/CHANGELOG.md" "$node_dir/README.md" "$node_dir/install_tools.bat"
else
  node_dir="$shell/node/bin"
  node="$node_dir/node"
  npm_dir="$shell/node/lib/node_modules/npm"
  # Headers and man pages only serve native builds and `man`. npm stays: Pi
  # installs packages (gentle-engram among them) with the npm on its PATH.
  rm -rf "$shell/node/include" "$shell/node/share" "$shell/node/CHANGELOG.md" "$shell/node/README.md"
fi
rm -rf "$npm_dir/docs" "$npm_dir/man"
[[ "$("$node" --version)" == "v$node_version" ]] || { echo "unexpected Node version" >&2; exit 1; }

cp "$here/package.json" "$here/package-lock.json" "$shell/"
isolate "$node_dir"
(cd "$shell" && "$node" "$(native "$npm_dir/bin/npm-cli.js")" ci --omit=dev --ignore-scripts) >&2
# gentle-pi's postinstall, the only install script Gentle Shell's release allows.
(cd "$shell" && "$node" node_modules/gentle-pi/scripts/install-gentle-ai.mjs) >&2
if [[ "$windows" == 1 ]]; then engram="$shell/engram/engram.exe"; else engram="$shell/engram/engram"; fi
fetch_engram "$target" "$engram"
[[ "$("$engram" --version)" == "engram $engram_version" ]] || { echo "unexpected Engram version" >&2; exit 1; }

# What a launch needs, at the versions package.json pins, already in place:
# nothing may have to be written inside the payload at runtime.
pinned() { "$node" -p "require('./package.json').dependencies['$1']"; }
installed() { "$node" -p "require('./node_modules/$1/package.json').version"; }
cd "$shell"
for package in gentle-pi @earendil-works/pi-coding-agent; do
  [[ "$(installed "$package")" == "$(pinned "$package")" ]] || { echo "$package is not the pinned version" >&2; exit 1; }
done
pkg=node_modules/gentle-pi
for required in "$pkg/bin/gentle-shell.mjs" "$pkg/web/tower/dist/index.html" \
  node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js; do
  [[ -f "$required" ]] || { echo "missing $required" >&2; exit 1; }
done
ls "$pkg"/.gentle-ai/v*/integrity.json >/dev/null 2>&1 || { echo "gentle-pi's postinstall published no gentle-ai" >&2; exit 1; }
# It starts: the launcher answers with the pinned version, from a scratch HOME,
# then runs once in `--mode rpc` as the app starts it, and writes nothing
# inside the payload while doing so.
listing "$shell" >"$work/before.txt"
version="$("$node" "$(native "$shell/$pkg/bin/gentle-shell.mjs")" --version)" || version=""
grep -qx "gentle-shell $(pinned gentle-pi)" <<<"$version" \
  || { echo "the embedded Gentle Shell does not start: $version" >&2; exit 1; }
rpc_start 120 "$work/rpc.log"
listing "$shell" >"$work/after.txt"
if ! diff "$work/before.txt" "$work/after.txt" >&2; then
  echo "starting the embedded Gentle Shell changed files inside $shell; its --mode rpc output ended with:" >&2
  tail -n 20 "$work/rpc.log" >&2
  exit 1
fi
# Readable by every account (the postinstall makes its folders 0700), e.g. a
# tarball unpacked into /opt.
[[ "$windows" == 1 ]] || chmod -R u+rwX,go+rX,go-w "$shell"
if [[ -n "$(ls -A "$work/home")" ]]; then
  echo "note: the install wrote into its scratch HOME (discarded):" >&2
  (cd "$work/home" && find . -mindepth 1 -maxdepth 3 >&2)
fi
# Last, once everything above passed: the marker that makes it a payload.
"$node" -e 'const [node, gentlePi, pi, engram] = process.argv.slice(1);
process.stdout.write(JSON.stringify({ node, "gentle-pi": gentlePi, pi, engram }, null, 2) + "\n");' \
  "$node_version" "$(installed gentle-pi)" "$(installed @earendil-works/pi-coding-agent)" "$engram_version" \
  >"$work/payload.json"
mv "$work/payload.json" "$shell/payload.json"
echo "$shell"
