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
[ ! -L "$root" ] && [ ! -L "$root/package.json" ] || exit 45
size=$(wc -c < "$root/package.json")
[ "$size" -le 8192 ] || exit 46
revision=''; origin=''; clean=0
# Desktop-managed source bundles have a manifest, not a .git directory.
# Report a revision only when the installed runtime files match its digests.
marker="$root/.desktop-bridge-bundle"
if [ -f "$marker" ] && [ ! -L "$marker" ] && [ -d "$root/src" ] && [ ! -L "$root/src" ]; then
  if [ "$(wc -c < "$marker")" -le 32768 ]; then
    candidate_revision=$(head -n 1 "$marker" | tr -d '\r')
    if printf '%s\n' "$candidate_revision" | grep -Eq '^[a-f0-9]{40}
if [ ! -e "$marker" ] && command -v git >/dev/null 2>&1 && [ -e "$root/.git" ]; then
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
 &&
      tail -n +2 "$marker" | awk '
        BEGIN { ok=1; n=0 }
        { sub(/\r$/, ""); n++; h=substr($0,1,64); p=substr($0,67);
          if (length(h)!=64 || h ~ /[^0-9a-f]/ || substr($0,65,2)!="  " ||
              p !~ /^(package\.json|src\/[A-Za-z0-9_-]+\.(ts|mjs))$/ || seen[p]++) ok=0;
          if(p=="package.json")pkg=1; if(p=="src/index.ts")idx=1; if(p=="src/cli.ts")cli=1; }
        END { exit !(ok && n<=128 && pkg && idx && cli) }'; then
      # Do not run hash tools against links or paths outside the package.
      actual=$(find "$root/src" -mindepth 1 -maxdepth 1 -type f | wc -l)
      expected=$(tail -n +2 "$marker" | grep -c '  src/' || true)
      if [ "$actual" -eq "$expected" ] &&
        [ "$(find "$root/src" -mindepth 1 -maxdepth 1 | wc -l)" -eq "$expected" ] &&
        [ "$(find "$root" -mindepth 1 -maxdepth 1 | wc -l)" -eq 3 ]; then
        if command -v sha256sum >/dev/null 2>&1; then
          if (cd "$root" && tail -n +2 "$marker" | tr -d '\r' | sha256sum -c - >/dev/null 2>&1); then clean=1; fi
        elif command -v shasum >/dev/null 2>&1; then
          if (cd "$root" && tail -n +2 "$marker" | tr -d '\r' | shasum -a 256 -c - >/dev/null 2>&1); then clean=1; fi
        fi
      fi
      if [ "$clean" -eq 1 ]; then
        revision=$candidate_revision
        origin='https://github.com/javijec/gentle-session-bridge.git'
        for agent in "$HOME/.gentle-shell/agent" "$HOME/.local/share/gentle-shell/install/agent" "$HOME/.local/share/gentle-shell/agent"; do
          if [ "$root" = "$agent/extensions/gentle-session-bridge" ]; then managed=1; fi
        done
      fi
    fi
  fi
fi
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
