# Read-only package inspection; the first argument is a verified locator root.
set -eu
root=$1
managed=0
for agent in "$HOME/.gentle-shell/agent" "$HOME/.local/share/gentle-shell/install/agent" "$HOME/.local/share/gentle-shell/agent"; do
  for candidate in "$agent/extensions/gentle-session-bridge" "$agent/git/github.com/javijec/gentle-session-bridge"; do
    if [ -f "$candidate/package.json" ]; then
      if [ -z "$1" ]; then
        [ -z "$root" ] || exit 44
        root=$candidate
      fi
      if [ "$root" = "$candidate" ] && [ "$candidate" = "$agent/git/github.com/javijec/gentle-session-bridge" ]; then managed=1; fi
    fi
  done
done
[ -n "$root" ] && [ -f "$root/package.json" ] || exit 43
[ ! -L "$root" ] && [ ! -L "$root/package.json" ] || exit 44
size=$(wc -c < "$root/package.json")
[ "$size" -le 8192 ] || exit 44
revision=''; origin=''; clean=0
if command -v git >/dev/null 2>&1 && [ -e "$root/.git" ]; then
  if prefix=$(git -C "$root" rev-parse --show-prefix 2>/dev/null) && [ -z "$prefix" ]; then
    revision=$(git -C "$root" rev-parse HEAD 2>/dev/null || true)
    origin=$(git -C "$root" config --get remote.origin.url 2>/dev/null || true)
    if dirty=$(git -C "$root" -c core.fsmonitor=false status --porcelain --untracked-files=no 2>/dev/null) && [ -z "$dirty" ]; then clean=1; fi
  fi
fi
# Never return origins containing credentials or other shell-controlled text.
if ! printf '%s\n' "$origin" | grep -Eq '^(https://github\.com/|git@github\.com:|ssh://git@github\.com/)[A-Za-z0-9_.-]+/gentle-session-bridge(\.git)?$'; then origin=''; fi
printf '%s\n%s\n%s\n%s\n' "$revision" "$origin" "$clean" "$managed"
cat "$root/package.json"
