#!/usr/bin/env python3
"""Refuse to release a tag whose commit is not on main.

A release tag can be pushed from any branch. release.yml runs this before
anything is built or uploaded:

    scripts/check-tag-on-main.py "$GITHUB_SHA"

The argument is any revision that names the tagged commit: a SHA, or a tag
(`v3.0.0`, lightweight or annotated). It passes when that commit is
origin/main or one of its ancestors, so an older commit on main is fine.
The clone needs full history (`fetch-depth: 0` for actions/checkout).

Exits 0 when the commit is on main, 1 when it is not, and 2 when that cannot
be decided (shallow clone, unknown revision, git failure), which must stop a
release too.
"""
from __future__ import annotations

import argparse
import subprocess
import sys


class GitError(Exception):
    pass


def git(*args: str, ok: tuple[int, ...] = (0,)) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(["git", *args], capture_output=True, text=True)
    if proc.returncode not in ok:
        detail = proc.stderr.strip() or f"exit status {proc.returncode}"
        raise GitError(f"git {' '.join(args)}: {detail}")
    return proc


def commit_of(rev: str) -> str:
    """The commit `rev` names, peeling an annotated tag."""
    return git("rev-parse", "--verify", "--end-of-options", f"{rev}^{{commit}}").stdout.strip()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("rev", help="the tagged commit: a SHA or a tag name")
    parser.add_argument("--main", default="origin/main", help="branch to check against (default: %(default)s)")
    args = parser.parse_args(argv)

    try:
        if git("rev-parse", "--is-shallow-repository").stdout.strip() != "false":
            raise GitError("the clone is shallow; fetch the full history (actions/checkout: fetch-depth: 0)")
        commit = commit_of(args.rev)
        tip = commit_of(args.main)
        # 0: ancestor, 1: not an ancestor, anything else: git failed.
        on_main = git("merge-base", "--is-ancestor", commit, tip, ok=(0, 1)).returncode == 0
    except (GitError, OSError) as e:
        print(f"::error::Cannot tell whether {args.rev} is on {args.main}: {e}", file=sys.stderr)
        return 2

    if not on_main:
        print(
            f"::error::Refusing to release {args.rev}: commit {commit} is not on {args.main}. "
            "Merge it into main, then tag a commit that is on main.",
            file=sys.stderr,
        )
        return 1
    print(f"{args.rev} (commit {commit}) is on {args.main}.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
