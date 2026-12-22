#!/usr/bin/env python3
"""Pick the tag a release's generated notes start from.

The GitHub Release that release.yml creates lists the pull requests merged
since a previous tag. Left to choose that tag itself, GitHub picked
v3.0.0-rc.1 for rc.2 through rc.7 and v3.0.0-rc.7 for rc.8 through rc.16, so
rc.15 listed every pull request since rc.7 (#356). release.yml now names the
tag, and this script chooses it:

    gh api --paginate repos/OWNER/REPO/releases \\
        --jq '.[] | select(.draft | not) | .tag_name' \\
      | scripts/previous-release-tag.py --tag v3.0.0-rc.16
    # prints v3.0.0-rc.15

Rule
----
Read the published Releases (one tag name per line on stdin) and print the
highest release version below --tag. Release tags are `vX.Y.Z` and
`vX.Y.Z-rc.N`, the versions release-versions.py accepts as releasable;
anything else is ignored, the `rust-v*` tags the Rust crates had before they
shared the version included. rc numbers
compare as numbers (rc.10 follows rc.9), and X.Y.Z follows every X.Y.Z-rc.N,
so a stable release starts from its last release candidate, and the first rc
after it from the stable release.

Releases rather than tags: a tag whose Release was never created (the release
gate failed) is skipped, so its pull requests appear in the next Release
instead of in none. --tag itself is excluded, so re-running a release that
already has its Release picks the same tag as the first run.

Prints an empty line when nothing is below --tag; release.yml then leaves
the choice to GitHub. Exits 2 when --tag is not a release tag.
"""
from __future__ import annotations

import argparse
import re
import sys

# The same versions as RELEASABLE in release-versions.py, behind a `v`: a tag
# the pipeline can release must not be skipped here. An rc number with a
# leading zero is not releasable.
TAG = re.compile(r"v([0-9]+)\.([0-9]+)\.([0-9]+)(?:-rc\.(0|[1-9][0-9]*))?")


def version_key(tag: str) -> tuple[int, int, int, int, int] | None:
    """Sort key of a release tag, or None for any other tag."""
    m = TAG.fullmatch(tag)
    if m is None:
        return None
    major, minor, patch, rc = m.groups()
    # A stable release sorts after every release candidate of its version.
    stage = (0, int(rc)) if rc is not None else (1, 0)
    return (int(major), int(minor), int(patch), *stage)


def previous_tag(tag: str, released: list[str]) -> str | None:
    current = version_key(tag)
    if current is None:
        raise ValueError(f"{tag!r} is not a release tag (vX.Y.Z or vX.Y.Z-rc.N)")
    below = [(key, t) for t in released if (key := version_key(t)) is not None and key < current]
    return max(below)[1] if below else None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--tag", required=True, help="the tag being released, e.g. v3.0.0-rc.17")
    args = parser.parse_args(argv)
    released = [line.strip() for line in sys.stdin if line.strip()]
    try:
        prev = previous_tag(args.tag, released)
    except ValueError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2
    print(prev or "")
    return 0


if __name__ == "__main__":
    sys.exit(main())
