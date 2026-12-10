# Sourced by build.sh and smoke.sh: the environment every program from the
# payload or from npm runs with (Node, npm, gentle-pi's install script, the
# launcher, Engram, gentle-ai, and on Windows Go).
#
#   sandbox_init <scratch> <node-dir> [<dir>...]
#   sandboxed [NAME=value...] <program> [args...]
#   same_fields <json-file> <name>=<value>...
#
# `sandboxed` runs <program> under `env -i` with only the variables
# `sandbox_init` put in `sandbox` (plus the NAME=value given), so nothing else
# of the caller's environment reaches it: on CI not the runner's command files
# (GITHUB_ENV, GITHUB_PATH, GITHUB_OUTPUT, GITHUB_STEP_SUMMARY), ACTIONS_*,
# tokens, npm settings, NODE_OPTIONS or NODE_PATH. HOME, npm's configuration
# and cache, the XDG folders, temporary files, Node's compile cache and (on
# Windows) the profile folders are in <scratch>. PATH is <node-dir>, each
# <dir>, then the system's own folders (on Windows System32 and the Windows
# folder). The proxy variables pass through when set: every download is
# checked against a pinned SHA-256 or Go's checksum database anyway.
#
# `same_fields` checks, with the payload's Node under `sandboxed`, that
# <json-file> is a JSON object with exactly those fields, each a string equal
# to its value: key order and formatting do not matter, any other difference
# fails. packaging/shell/test.sh checks both.
#
# Needs `windows` (1 under Git Bash) and `native` from the caller, and `node`
# for `same_fields`.

sandbox=()
sandbox_path=""

sandbox_init() {
  local scratch="$1" node_dir="$2" dir name root
  shift 2
  mkdir -p "$scratch/home" "$scratch/tmp" "$scratch/npm-cache" "$scratch/xdg"
  : >"$scratch/npmrc"
  : >"$scratch/npmrc-global"
  sandbox_path="$node_dir"
  for dir in "$@"; do sandbox_path="$sandbox_path:$dir"; done
  if [[ "$windows" == 1 ]]; then
    root="$(cygpath -u "${SYSTEMROOT:-C:\\Windows}")"
    sandbox_path="$sandbox_path:$root/System32:$root"
  else
    sandbox_path="$sandbox_path:/usr/bin:/bin:/usr/sbin:/sbin"
  fi
  # PATH stays in POSIX form: Git Bash converts it for Windows programs.
  sandbox=(
    PATH="$sandbox_path"
    HOME="$(native "$scratch/home")"
    TMPDIR="$(native "$scratch/tmp")"
    XDG_CONFIG_HOME="$(native "$scratch/xdg/config")" XDG_CACHE_HOME="$(native "$scratch/xdg/cache")"
    XDG_STATE_HOME="$(native "$scratch/xdg/state")" XDG_DATA_HOME="$(native "$scratch/xdg/data")"
    NODE_COMPILE_CACHE="$(native "$scratch/tmp/node-compile-cache")"
    npm_config_userconfig="$(native "$scratch/npmrc")"
    npm_config_globalconfig="$(native "$scratch/npmrc-global")"
    npm_config_cache="$(native "$scratch/npm-cache")"
    npm_config_update_notifier=false npm_config_fund=false npm_config_audit=false
  )
  if [[ "$windows" == 1 ]]; then
    mkdir -p "$scratch/home/AppData/Roaming" "$scratch/home/AppData/Local"
    sandbox+=(
      USERPROFILE="$(native "$scratch/home")"
      APPDATA="$(native "$scratch/home/AppData/Roaming")"
      LOCALAPPDATA="$(native "$scratch/home/AppData/Local")"
      TEMP="$(native "$scratch/tmp")" TMP="$(native "$scratch/tmp")"
      SystemRoot="$(native "$root")" windir="$(native "$root")"
      ComSpec="$(native "$root/System32/cmd.exe")" PATHEXT=".COM;.EXE;.BAT;.CMD"
    )
  fi
  for name in HTTPS_PROXY https_proxy HTTP_PROXY http_proxy NO_PROXY no_proxy; do
    if [[ -n "${!name:-}" ]]; then sandbox+=("$name=${!name}"); fi
  done
}

sandboxed() {
  env -i "${sandbox[@]}" "$@"
}

same_fields() {
  local file="$1"
  shift
  sandboxed "$node" -e 'const [file, ...fields] = process.argv.slice(1);
const expected = Object.fromEntries(fields.map((f) => [f.slice(0, f.indexOf("=")), f.slice(f.indexOf("=") + 1)]));
let found;
try { found = JSON.parse(require("fs").readFileSync(file, "utf8")); } catch (e) {
  console.error(`${file} is not JSON: ${e.message}`); process.exit(1); }
const keys = (o) => JSON.stringify(Object.keys(o).sort());
if (!found || typeof found !== "object" || Array.isArray(found) || keys(found) !== keys(expected)
  || Object.keys(expected).some((k) => found[k] !== expected[k])) {
  console.error(`${file} is ${JSON.stringify(found)}, not ${JSON.stringify(expected)}`); process.exit(1); }' \
    "$(native "$file")" "$@"
}
