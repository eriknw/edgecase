#!/usr/bin/env python3
"""Set the package's version, which the build takes from Cargo.toml.

The version lives nowhere in the repository: pyproject.toml declares it dynamic, so maturin
reads it from the crate's version in Cargo.toml, which is kept at the placeholder 0.0.0. The
release workflow sets it from the tag (v0.2.0 makes 0.2.0) before building, so the tag is the
one place a version is written down.

Without a version, this takes one from Git, as setuptools-scm does: the version of the latest
tag of the form vX.Y.Z when it's on the commit checked out, and otherwise the next version after
it, as a development release counting the commits since (0.1.1.dev12 for 12 commits past
v0.1.0). The docs workflow uses that, so the site shows which commit it was built from.

The version is a PEP 440 one of the forms X.Y.Z, X.Y.ZaN, X.Y.ZbN and X.Y.ZrcN, any of them
with .devN on the end. Cargo.toml gets it as the semver version that maturin turns back into it
(0.2.0rc1 is 0.2.0-rc.1). This rewrites Cargo.toml and Cargo.lock in place, so don't commit
them after running it locally.

Usage:
    python scripts/set_version.py 0.2.0     # or v0.2.0, as a tag
    python scripts/set_version.py           # from `git describe`
    python scripts/set_version.py --check 0.2.0   # only check the version's form

The version set is printed.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CRATE = "edgecase-core"
PEP440 = re.compile(r"(\d+)\.(\d+)\.(\d+)(?:(a|b|rc)(\d+))?(?:\.dev(\d+))?")
PRE = {"a": "alpha", "b": "beta", "rc": "rc"}


def parse(version: str) -> re.Match[str]:
    match = PEP440.fullmatch(version.removeprefix("v"))
    if match is None:
        raise SystemExit(
            f"{version!r} isn't a version of the form X.Y.Z, X.Y.ZaN, X.Y.ZbN or X.Y.ZrcN "
            "(optionally with .devN on the end)"
        )
    return match


def semver(match: re.Match[str]) -> str:
    """The Cargo version that maturin turns into this PEP 440 one."""
    major, minor, patch, pre, number, dev = match.groups()
    tail = []
    if pre:
        tail += [PRE[pre], number]
    if dev is not None:
        tail += ["dev", dev]
    return f"{major}.{minor}.{patch}" + (f"-{'.'.join(tail)}" if tail else "")


def from_git() -> str:
    """The latest vX.Y.Z tag's version, or the next one's development release past it."""
    try:
        described = subprocess.run(
            ["git", "describe", "--tags", "--long", "--match", "v[0-9]*"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except subprocess.CalledProcessError as error:
        raise SystemExit(f"git describe found no vX.Y.Z tag: {error.stderr.strip()}") from None
    tag, distance, _ = described.rsplit("-", 2)
    match = parse(tag)
    major, minor, patch, pre, number, dev = match.groups()
    if distance == "0":
        return match.group(0)
    if dev is not None:
        raise SystemExit(f"can't number the commits past the development release {tag}")
    # The next release: the next of the pre-release's number, or else the next patch
    if pre:
        base = f"{major}.{minor}.{patch}{pre}{int(number) + 1}"
    else:
        base = f"{major}.{minor}.{int(patch) + 1}"
    return f"{base}.dev{distance}"


def stamp(path: Path, pattern: str, version: str) -> None:
    """Put `version` in the first match of `pattern`'s group 2, between groups 1 and 3."""
    text = path.read_text()
    new, count = re.subn(pattern, rf"\g<1>{version}\g<3>", text, count=1, flags=re.M)
    if count != 1:
        raise SystemExit(f"didn't find the version of {CRATE} in {path.name}")
    path.write_text(new)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("version", nargs="?", help="the version, or tag; Git's if left out")
    parser.add_argument("--check", action="store_true", help="only check the version's form")
    args = parser.parse_args()
    version = args.version if args.version is not None else from_git()
    match = parse(version)
    if not args.check:
        cargo = semver(match)
        name = re.escape(CRATE)
        # The [package] table's version, and the crate's entry in the lockfile
        stamp(ROOT / "Cargo.toml", r'(\[package\]\n(?:.*\n)*?version = ")([^"]*)(")', cargo)
        stamp(ROOT / "Cargo.lock", rf'(^name = "{name}"\nversion = ")([^"]*)(")', cargo)
    print(match.group(0))


if __name__ == "__main__":
    sys.exit(main())
