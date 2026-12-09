#!/usr/bin/env bash
# Checks that release.yml builds a shell/ for every target it packages:
#
#   packaging/shell/check-targets.sh [<workflow>]   # default: .github/workflows/release.yml
#
# The `shell` job's matrix targets, the outputs it records (one per target,
# named after it and reading the pack step's output of the same name) and the
# `build` job's matrix targets must be the same list, each target once; a
# build leg without its shell leg would only fail once it looks for the
# payload. It reads each `target: <triple>` line of the two jobs and each
# `<name>: ${{ steps.pack.outputs['<name>'] }}` line of `shell`. Exits 1 and
# names the lists when they differ. packaging/shell/test.sh checks it.
set -euo pipefail

workflow="${1:-$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/release.yml}"
[[ -f "$workflow" ]] || { echo "no $workflow" >&2; exit 2; }

found="$(awk '
  /^[^ #]/ { job = "" }
  /^  [A-Za-z0-9_-]+:[ ]*$/ { job = $1; sub(/:$/, "", job) }
  (job == "shell" || job == "build") && /^ +(- )?target: [A-Za-z0-9_.-]+[ ]*$/ { print job, $NF }
  job == "shell" && /steps\.pack\.outputs\[/ {
    name = $1; sub(/:$/, "", name)
    key = $0; sub(/.*steps\.pack\.outputs\[\047/, "", key); sub(/\047\].*/, "", key)
    print (name == key ? "output " name : "mismatch " name " " key)
  }
' "$workflow")"

list() { awk -v kind="$1" '$1 == kind { print $2 }' <<<"$found" | LC_ALL=C sort | tr '\n' ' '; }
shell_legs="$(list shell)" outputs="$(list output)" build_legs="$(list build)"
mismatched="$(awk '$1 == "mismatch" { print "  output " $2 " reads " $3 }' <<<"$found")"
twice="$(awk '$1 != "mismatch" { print $1, $2 }' <<<"$found" | LC_ALL=C sort | uniq -d | sed 's/^/  twice: /')"

if [[ -z "$build_legs" || "$shell_legs" != "$build_legs" || "$outputs" != "$build_legs" || -n "$mismatched" || -n "$twice" ]]; then
  {
    echo "$workflow: the shell legs, their outputs and the build legs must name the same targets:"
    echo "  shell legs:    $shell_legs"
    echo "  shell outputs: $outputs"
    echo "  build legs:    $build_legs"
    [[ -z "$mismatched" ]] || echo "$mismatched"
    [[ -z "$twice" ]] || echo "$twice"
  } >&2
  exit 1
fi
echo "ok: ${build_legs% }"
