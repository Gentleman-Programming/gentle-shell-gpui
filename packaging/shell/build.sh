#!/usr/bin/env bash
# Builds the Gentle Shell the app ships (`shell/`, crates/pi-rpc/src/embedded.rs)
# for one release target into <out-dir>/shell:
#
#   shell/node/                  the official Node archive, SHA-256 checked, trimmed
#                                (node/bin/node; on Windows node\node.exe)
#   shell/node_modules/gentle-pi gentle-pi and its pinned Pi, from package.json and
#                                package-lock.json beside this script (`npm ci`),
#                                with the gentle-ai its postinstall publishes in
#                                node_modules/gentle-pi/.gentle-ai/, checked
#                                against the gentle-ai pins below
#   shell/engram/engram          Engram's official release, SHA-256 checked (on
#                                Windows engram\engram.exe), for gentle-ai and
#                                gentle-engram, so setup installs none
#   shell/node/.../npm/npmrc     npm's builtin config: its global prefix and cache
#                                in GENTLE_SHELL_NPM_DIR, which the app sets to
#                                the embedded Shell's home (EmbeddedInstall::env);
#                                in the user's home folder when it is unset
#   shell/payload.json           the versions inside ({"node","gentle-pi","pi",
#                                "engram"}), written last, once every check
#                                passed: the app ignores a shell/ without it
#
#   packaging/shell/build.sh [--rpc-check] <target-triple> <out-dir>
#   packaging/shell/build.sh --update-lock      # rewrite package-lock.json
#
# Only the payload's path goes to stdout; the tools' output goes to stderr.
#
# It must run on the target's own OS and architecture: gentle-pi's postinstall
# fetches the gentle-ai for the machine it runs on (on Windows it builds it with
# the Go on PATH, which must be go_version). Node, npm, the postinstall, the
# launcher, Engram, gentle-ai and Go run under `env -i` with an allow-list
# (sandbox.sh): HOME, npm's configuration and cache in a scratch folder, so
# nothing reads or writes the runner's real home, and none of the caller's
# other variables (on CI: GITHUB_ENV, GITHUB_PATH, ACTIONS_*) reach them. Only
# gentle-pi's own install script runs (as Gentle Shell's release installs it).
# The launcher only answers `--version`; `--rpc-check` (local use only, never
# in release.yml) also starts it once in `--mode rpc`, whose first-run setup
# installs packages from npm without a lockfile. Bump the pins:
# docs/development.md.
set -euo pipefail
umask 022

node_version=24.21.0
engram_version=3.7.2
# gentle-ai, which gentle-pi's postinstall (scripts/gentle-ai-installer.mjs,
# INSTALLER_VERSION) publishes: what it put in the payload is checked against
# these pins, not only against gentle-pi's own.
gentle_ai_version=5.1.0
# Windows has no signed gentle-ai release asset: the postinstall builds it with
# `go install <module>/cmd/gentle-ai@v<version>` (Go's checksum database, its
# own GOTOOLCHAIN=local). The source is pinned by the module's go.sum hash
# (https://sum.golang.org/lookup/<module>@v<version>, which covers its go.sum
# and so every dependency) and the SHA-256 of the module zip
# (https://proxy.golang.org/<module>/@v/v<version>.zip); the Go building it by
# go_version (release.yml's setup-go installs the same).
gentle_ai_module=github.com/gentleman-programming/gentle-ai/v5
gentle_ai_module_sum="h1:SrWjhJn+hvtGM+N7O3k5JM3x+MPxOVDsH4B5QODlYjQ="
gentle_ai_module_zip_sha256=e67d23807b620de5b954131366cb6610182752d6964fe1ca986ad0bb5ba3005f
go_version=1.25.14
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=packaging/shell/sandbox.sh
. "$here/sandbox.sh"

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

# <target> -> "<gentle-ai release asset> <archive sha256> <executable sha256>":
# the archive's from
# https://github.com/Gentleman-Programming/gentle-ai/releases/download/v$gentle_ai_version/checksums.txt,
# the executable's computed from the `gentle-ai` extracted from it. Windows:
# "source" (built from the pinned module above).
gentle_ai_pin() {
  case "$1" in
    x86_64-unknown-linux-gnu) echo "gentle-ai_${gentle_ai_version}_linux_amd64.tar.gz a34b845ac4df7f3a120b53d7f3f8a783af3108036232c93ef80708cdd4be73f5 66fa5e3c586619abf0a41c04727c4675ab99068f355d4f5d5eec75e1c34a0b17" ;;
    aarch64-unknown-linux-gnu) echo "gentle-ai_${gentle_ai_version}_linux_arm64.tar.gz 596fc5bb0846c75fd94eb8e9a10cab5a297dfb3f46ee1c643ed455e09143e122 8ffa92180c14d62818de1ae3cdbf0a219b2a7bae52d2c144468f7187ced50e2f" ;;
    aarch64-apple-darwin) echo "gentle-ai_${gentle_ai_version}_darwin_arm64.tar.gz f9435841b47dd265904377c64832d5a26646b93a0f703e438a43aa14a8f2b6a1 878e66eb4d0c625025e78681fe6c3a043a59064bf5d2e988dbb1372fb7fd08be" ;;
    x86_64-apple-darwin) echo "gentle-ai_${gentle_ai_version}_darwin_amd64.tar.gz 7c673126a79b98475c96358da5a77664dc6d690bfc5766420d45ffe1c5ad5486 aa2eed8b872df54c64db3a32e8ea0412c9d5a6268ea5609c2a9c9f1a023e1b88" ;;
    x86_64-pc-windows-msvc) echo "source" ;;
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

# Go's settings for every go command this script runs itself (Windows): the
# local toolchain only, the module read-only, Go's public proxy and checksum
# database, caches in the scratch folder (writable, so they can be removed).
go_env() {
  mkdir -p "$work/go"
  go_settings=(
    GOENV=off GOFLAGS="-mod=readonly -modcacherw" GOTOOLCHAIN=local GOWORK=off
    GOPROXY=https://proxy.golang.org GOSUMDB=sum.golang.org
    GONOSUMDB= GOPRIVATE= GONOPROXY= GOINSECURE= CGO_ENABLED=0
    GOPATH="$(native "$work/go/path")" GOMODCACHE="$(native "$work/go/modcache")"
    GOCACHE="$(native "$work/go/cache")"
  )
}

# Windows, before the postinstall: the Go on PATH is go_version, and the
# gentle-ai module at the pinned version is the pinned source (its go.sum hash,
# checked by Go against sum.golang.org, and its zip's SHA-256).
check_gentle_ai_source() {
  local reported fields sum zip
  reported="$(sandboxed "${go_settings[@]}" "$go" version | tr -d '\r')"
  [[ "$reported" == "go version go$go_version "* ]] \
    || { echo "gentle-ai is built with Go $go_version; the Go on PATH is: $reported" >&2; exit 1; }
  fields="$(sandboxed "${go_settings[@]}" "$go" mod download -json "$gentle_ai_module@v$gentle_ai_version" \
    | sandboxed "$node" -e 'let s = ""; process.stdin.on("data", (d) => (s += d)).on("end", () => {
  const m = JSON.parse(s); if (m.Error) { console.error(m.Error); process.exit(1); }
  console.log(`${m.Sum}\n${m.Zip}`); });' | tr -d '\r')"
  sum="$(sed -n 1p <<<"$fields")" zip="$(sed -n 2p <<<"$fields")"
  [[ "$sum" == "$gentle_ai_module_sum" ]] \
    || { echo "$gentle_ai_module@v$gentle_ai_version is $sum, not the pinned $gentle_ai_module_sum" >&2; exit 1; }
  [[ "$(sha256_of "$(cygpath -u "$zip")")" == "$gentle_ai_module_zip_sha256" ]] \
    || { echo "checksum mismatch for $gentle_ai_module@v$gentle_ai_version's zip (expected $gentle_ai_module_zip_sha256)" >&2; exit 1; }
}

# After the postinstall: node_modules/gentle-pi/.gentle-ai holds only
# v<gentle_ai_version>/, with only its executable and integrity.json, and both
# are the pinned ones: on macOS and Linux the executable's SHA-256 and the
# manifest naming the pinned release asset and its digests; on Windows the
# build information Go embedded (pinned module and hash, go_version, no cgo)
# and the manifest saying so. The manifest is compared field by field
# (same_fields, sandbox.sh), not byte for byte, so a change in how the
# postinstall formats it does not matter. The executable reports the pinned
# version.
check_gentle_ai() {
  local root="$shell/$pkg/.gentle-ai" bundle executable listing asset asset_sha binary_sha info
  bundle="$root/v$gentle_ai_version"
  listing="$(ls -A "$root" | tr '\n' ' ')"
  [[ "$listing" == "v$gentle_ai_version " ]] \
    || { echo "gentle-pi's postinstall left $root with: $listing(expected only v$gentle_ai_version)" >&2; exit 1; }
  if [[ "$windows" == 1 ]]; then executable=gentle-ai.exe; else executable=gentle-ai; fi
  listing="$(cd "$bundle" && ls -A | LC_ALL=C sort | tr '\n' ' ')"
  [[ "$listing" == "$executable integrity.json " ]] \
    || { echo "$bundle holds $listing(expected only $executable and integrity.json)" >&2; exit 1; }
  if [[ "$windows" == 1 ]]; then
    info="$(sandboxed "${go_settings[@]}" "$go" version -m "$(native "$bundle/$executable")" | tr -d '\r')"
    for line in "$(native "$bundle/$executable"): go$go_version" \
      $'\tpath\t'"$gentle_ai_module/cmd/gentle-ai" \
      $'\tmod\t'"$gentle_ai_module"$'\t'"v$gentle_ai_version"$'\t'"$gentle_ai_module_sum" \
      $'\tbuild\t-buildmode=exe' $'\tbuild\tCGO_ENABLED=0' $'\tbuild\tGOARCH=amd64' $'\tbuild\tGOOS=windows'; do
      grep -qxF -- "$line" <<<"$info" \
        || { echo "gentle-ai.exe was not built from the pinned source: no '$line' in:" >&2; echo "$info" >&2; exit 1; }
    done
    same_fields "$bundle/integrity.json" version="$gentle_ai_version" method=go-sumdb-source-build \
      package="$gentle_ai_module/cmd/gentle-ai" module="$gentle_ai_module" tag="v$gentle_ai_version" \
      architecture=x64 binarySha256="$(sha256_of "$bundle/$executable")" moduleChecksum="$gentle_ai_module_sum" \
      goVersion="go$go_version" goos=windows goarch=amd64 buildMode=exe compiler=gc cgoEnabled=0
  else
    read -r asset asset_sha binary_sha <<<"$(gentle_ai_pin "$target")"
    [[ "$(sha256_of "$bundle/$executable")" == "$binary_sha" ]] \
      || { echo "checksum mismatch for $bundle/$executable (expected $binary_sha)" >&2; exit 1; }
    same_fields "$bundle/integrity.json" version="$gentle_ai_version" asset="$asset" \
      assetSha256="$asset_sha" binarySha256="$binary_sha"
  fi
  [[ "$(sandboxed "$bundle/$executable" version | tr -d '\r')" == "gentle-ai $gentle_ai_version" ]] \
    || { echo "$bundle/$executable does not report gentle-ai $gentle_ai_version" >&2; exit 1; }
}

# Local only (`--rpc-check`, never in release.yml): starts the embedded Gentle
# Shell as the app does: `--mode rpc`, with the variables
# crates/pi-rpc/src/embedded.rs (`EmbeddedInstall::env`) sets on top of the
# sandbox, its home in the scratch folder, and stdin closed, so it exits once
# its first start (setup included, which installs packages from npm) is done.
# The sandbox's npm cache is left out, so the payload's npm takes its prefix
# and cache from its builtin npmrc, as in the app.
# Memory is off (`ENGRAM_STARTUP_POLICY=disabled`): it never reaches an Engram
# server running on this machine. One still running after <seconds> is stopped
# with everything it started (not a failure: its log's tail goes to stderr);
# so is whatever it left running when it exited. Fails when it exits on its
# own with a non-zero status. Its output goes to <log>.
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
  local env=() entry
  for entry in "${sandbox[@]}"; do [[ "$entry" == npm_config_cache=* ]] || env+=("$entry"); done
  # Its own process group (job control), so the whole tree can be stopped.
  set -m
  (
    # A session works in its project folder (the app's tab cwd), never in
    # shell/: gentle-pi writes per-project files (.atl/) there.
    cd "$work/project"
    exec env -i "${env[@]}" \
      GENTLE_SHELL_HOME="$(native "$home/agent")" PI_CODING_AGENT_DIR="$(native "$home/agent")" \
      GENTLE_PI_AGENT_HOME="$(native "$home/agent")" GENTLE_PI_CONFIG_HOME="$(native "$home/gentle-ai")" \
      GENTLE_SHELL_CONFIG="$(native "$home/config.json")" GENTLE_AI_HOME="$(native "$home/gentle-ai-state")" \
      GENTLE_AI_PI_CONFIG_DIR="$(native "$home/gentle-ai")" GENTLE_AI_NO_SELF_UPDATE=1 \
      GENTLE_SHELL_NPM_DIR="$(native "$home")/" \
      GENTLE_TOWER_HOME="$(native "$home/tower/sessions")" \
      GENTLE_AI_ENGRAM_BIN="$(native "$engram")" ENGRAM_BIN="$(native "$engram")" \
      ENGRAM_STARTUP_POLICY=disabled PATH="$sandbox_path:$global" \
      "$node" "$(native "$shell/$pkg/bin/gentle-shell.mjs")" --mode rpc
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
  sandboxed "$node" -e 'const fs = require("fs"), path = require("path"), root = process.argv[1];
for (const file of fs.readdirSync(root, { recursive: true }).sort()) {
  const stat = fs.lstatSync(path.join(root, file));
  console.log(`${file}\t${stat.size}\t${stat.mtimeMs}`);
}' "$(native "$1")"
}

work="$(mktemp -d)"
trap 'chmod -R u+w "$work" 2>/dev/null; rm -rf "$work"' EXIT

if [[ $# -eq 1 && "$1" == --update-lock ]]; then
  target="$(host_target)"
  node_pin "$target" >/dev/null || { echo "unsupported host for --update-lock: $target" >&2; exit 2; }
  windows=0
  [[ "$target" == *windows* ]] && windows=1
  fetch_node "$target" "$work/node"
  if [[ "$windows" == 1 ]]; then node_dir="$work/node"; node="$node_dir/node.exe"; npm_cli="$node_dir/node_modules/npm/bin/npm-cli.js"
  else node_dir="$work/node/bin"; node="$node_dir/node"; npm_cli="$work/node/lib/node_modules/npm/bin/npm-cli.js"; fi
  sandbox_init "$work" "$node_dir"
  (cd "$here" && sandboxed "$node" "$(native "$npm_cli")" install --package-lock-only --ignore-scripts) >&2
  echo "$here/package-lock.json"
  exit 0
fi

rpc_check=0
if [[ "${1:-}" == --rpc-check ]]; then
  rpc_check=1
  shift
fi
if [[ $# -ne 2 ]]; then
  echo "usage: $0 [--rpc-check] <target-triple> <out-dir> | $0 --update-lock" >&2
  exit 2
fi
target="$1"
node_pin "$target" >/dev/null || { echo "unsupported target: $target" >&2; exit 2; }
gentle_ai_pin "$target" >/dev/null || { echo "no pinned gentle-ai for $target" >&2; exit 2; }
if [[ "$(host_target)" != "$target" ]]; then
  echo "build $target on its own OS and architecture (this host is $(host_target))" >&2
  exit 2
fi
windows=0
[[ "$target" == *windows* ]] && windows=1
# Windows: the Go gentle-pi's postinstall builds gentle-ai with, the only one
# on the sandbox's PATH.
go_dirs=()
if [[ "$windows" == 1 ]]; then
  go="$(command -v go)" || { echo "building gentle-ai on Windows needs Go $go_version on PATH" >&2; exit 1; }
  go_dirs=("$(dirname "$go")")
  go_env
fi
mkdir -p "$2"
out="$(cd "$2" && pwd)"
shell="$out/shell"
[[ ! -e "$shell" ]] || { echo "$shell already exists" >&2; exit 1; }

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
sandbox_init "$work" "$node_dir" ${go_dirs[@]+"${go_dirs[@]}"}
[[ "$(sandboxed "$node" --version)" == "v$node_version" ]] || { echo "unexpected Node version" >&2; exit 1; }
[[ "$windows" == 0 ]] || check_gentle_ai_source

cp "$here/package.json" "$here/package-lock.json" "$shell/"
(cd "$shell" && sandboxed "$node" "$(native "$npm_dir/bin/npm-cli.js")" ci --omit=dev --ignore-scripts) >&2
# gentle-pi's postinstall, the only install script Gentle Shell's release
# allows. On Windows its own Go environment (GOTOOLCHAIN=local, GOFLAGS empty,
# Go's checksum database) replaces whatever it inherits; the settings here
# match it for any go it does not seal.
if [[ "$windows" == 1 ]]; then
  (cd "$shell" && sandboxed GOFLAGS=-mod=readonly GOTOOLCHAIN=local "$node" node_modules/gentle-pi/scripts/install-gentle-ai.mjs) >&2
else
  (cd "$shell" && sandboxed "$node" node_modules/gentle-pi/scripts/install-gentle-ai.mjs) >&2
fi
if [[ "$windows" == 1 ]]; then engram="$shell/engram/engram.exe"; else engram="$shell/engram/engram"; fi
fetch_engram "$target" "$engram"
[[ "$(sandboxed "$engram" --version)" == "engram $engram_version" ]] || { echo "unexpected Engram version" >&2; exit 1; }

# What a launch needs, at the versions package.json pins, already in place:
# nothing may have to be written inside the payload at runtime.
pinned() { sandboxed "$node" -p "require('./package.json').dependencies['$1']"; }
installed() { sandboxed "$node" -p "require('./node_modules/$1/package.json').version"; }
cd "$shell"
for package in gentle-pi @earendil-works/pi-coding-agent; do
  [[ "$(installed "$package")" == "$(pinned "$package")" ]] || { echo "$package is not the pinned version" >&2; exit 1; }
done
pkg=node_modules/gentle-pi
for required in "$pkg/bin/gentle-shell.mjs" "$pkg/web/tower/dist/index.html" \
  node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js; do
  [[ -f "$required" ]] || { echo "missing $required" >&2; exit 1; }
done
check_gentle_ai
# The payload's npm (Pi installs packages with it on a computer without one;
# agents' `npm install -g` there) keeps its global prefix and cache in the
# embedded Shell's home, not inside shell/ (its default prefix) nor in
# ~/.npm, without npm_config_* in the environment every agent command
# inherits: npm reads this builtin config (<npm package>/npmrc, below the
# user's and the global npmrc, npm_config_* and the command line, so Pi's
# `--prefix` still wins) and expands GENTLE_SHELL_NPM_DIR, which only the app
# sets (EmbeddedInstall::env: the embedded Shell's home, ending in a
# separator); another npm on PATH never reads it. `~/` and `?` keep the case
# where it is unset (the payload's npm run by hand) out of the working folder
# and the payload: npm expands an unset `${X?}` to nothing and resolves
# `~/<path>` against the user's home folder, an absolute <path> as itself, so
# set it gives <home>/npm-global and <home>/npm-cache, unset ~/npm-global and
# ~/npm-cache (a plain `${X}` would stay literal, a folder named so in the
# working folder). It replaces the one Node's Windows zip ships
# (prefix=${APPDATA}\npm). Written after npm ci, which runs without it.
printf '%s\n' "# Gentle Shell GPUI's embedded npm: its prefix and cache are set by the app." \
  'prefix=~/${GENTLE_SHELL_NPM_DIR?}npm-global' 'cache=~/${GENTLE_SHELL_NPM_DIR?}npm-cache' >"$npm_dir/npmrc"
# It starts: the launcher answers with the pinned version, from a scratch HOME,
# and writes nothing inside the payload while doing so (with --rpc-check also
# once in `--mode rpc`, as the app starts it).
listing "$shell" >"$work/before.txt"
version="$(sandboxed "$node" "$(native "$shell/$pkg/bin/gentle-shell.mjs")" --version)" || version=""
grep -qx "gentle-shell $(pinned gentle-pi)" <<<"$version" \
  || { echo "the embedded Gentle Shell does not start: $version" >&2; exit 1; }
[[ "$rpc_check" == 0 ]] || rpc_start 120 "$work/rpc.log"
listing "$shell" >"$work/after.txt"
if ! diff "$work/before.txt" "$work/after.txt" >&2; then
  echo "starting the embedded Gentle Shell changed files inside $shell" >&2
  [[ "$rpc_check" == 0 ]] || { echo "its --mode rpc output ended with:" >&2; tail -n 20 "$work/rpc.log" >&2; }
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
sandboxed "$node" -e 'const [node, gentlePi, pi, engram] = process.argv.slice(1);
process.stdout.write(JSON.stringify({ node, "gentle-pi": gentlePi, pi, engram }, null, 2) + "\n");' \
  "$node_version" "$(installed gentle-pi)" "$(installed @earendil-works/pi-coding-agent)" "$engram_version" \
  >"$work/payload.json"
mv "$work/payload.json" "$shell/payload.json"
echo "$shell"
