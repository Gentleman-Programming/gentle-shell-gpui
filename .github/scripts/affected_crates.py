#!/usr/bin/env python3
"""Prints the Cargo package arguments CI has to lint and test for a change.

A crate is affected when one of its files changed, or when it depends on an
affected crate (`cargo metadata` says which do). The answer is one of:

- `--workspace`: every crate, also for any file this script doesn't know;
- `-p <crate> -p <crate>`: only those;
- an empty line: nothing Rust reads changed.

A crate is the smallest unit: rustc compiles it whole, and any file in it can
break a test in another one. Pushes to `main` don't use this script: they test
everything, so a dependency missed here shows up there.

Usage: affected_crates.py --base HEAD^1
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from pathlib import Path

APP, CORE, SERVER = "gentle-shell-gpui", "gentle-core", "gentle-shell-server"

# Files outside `crates/` that a crate compiles in or its tests read.
INPUTS: list[tuple[re.Pattern[str], set[str]]] = [
    (re.compile(r"^CREDITS\.md$"), {CORE}),
    (re.compile(r"^docs/design-tokens\.svg$"), {APP}),
    (re.compile(r"^packaging/"), {APP}),
]

# Files no crate reads. Anything not listed here or above tests everything.
IGNORED = re.compile(
    r"^(docs/|scripts/|[^/]+\.md$|\.gitignore$|\.mailmap$|deny\.toml$"
    r"|\.github/(?!workflows/ci\.yml$|scripts/affected_crates\.py$))"
)

LOCALES = "crates/core/locales/"
# The catalog texts the server copies into the phone page (`localized_index` in
# crates/server/src/web.rs), as they show in a diff's changed lines.
SERVER_TEXT = re.compile(r'^[+-]\s*"(phone|bots)\.', re.MULTILINE)


def run(*command: str) -> str:
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout


def workspace() -> tuple[dict[str, str], dict[str, set[str]]]:
    """Each crate's folder (`crates/app/`) with its name, and who depends on each crate."""
    metadata = json.loads(run("cargo", "metadata", "--no-deps", "--format-version", "1"))
    root = Path(metadata["workspace_root"])
    folders = {
        Path(package["manifest_path"]).parent: package["name"] for package in metadata["packages"]
    }
    dependents: dict[str, set[str]] = {name: set() for name in folders.values()}
    for package in metadata["packages"]:
        for dependency in package["dependencies"]:
            # Only our crates: a change to a path outside them (`vendor/`) tests
            # everything anyway.
            path = dependency.get("path")
            if path and (name := folders.get(Path(path))):
                dependents[name].add(package["name"])
    names = {folder.relative_to(root).as_posix() + "/": name for folder, name in folders.items()}
    return names, dependents


def touched_by(path: str, folders: dict[str, str]) -> set[str] | None:
    """The crates that read `path` directly; `None` when it's unknown."""
    for folder, name in folders.items():
        # A manifest changes what every crate resolves to.
        if path.startswith(folder) and path != f"{folder}Cargo.toml":
            return {name}
    for pattern, names in INPUTS:
        if pattern.search(path):
            return names
    return set() if IGNORED.search(path) else None


def affected(base: str) -> str:
    folders, dependents = workspace()
    # Without renames, a moved file counts in the crate it left too.
    changed = run("git", "diff", "--name-only", "--no-renames", "-z", base, "HEAD").split("\0")[:-1]
    pending: set[str] = set()
    for path in changed:
        names = touched_by(path, folders)
        if names is None:
            return "--workspace"
        pending |= names
    if any(path.startswith(LOCALES) for path in changed):
        texts = run("git", "diff", "--unified=0", "--no-renames", base, "HEAD", "--", LOCALES)
        if SERVER_TEXT.search(texts):
            pending.add(SERVER)

    found: set[str] = set()
    while pending:
        name = pending.pop()
        found.add(name)
        pending |= dependents[name] - found
    if found == set(dependents):
        return "--workspace"
    return " ".join(f"-p {name}" for name in sorted(found))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", required=True, help="commit to compare HEAD with")
    print(affected(parser.parse_args().base))
