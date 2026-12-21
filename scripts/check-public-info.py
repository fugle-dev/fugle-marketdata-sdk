#!/usr/bin/env python3
"""Keep the repository to public information.

This repository is public. Its docs, comments and examples describe what the
SDK does and cite Fugle's public API documentation (developer.fugle.tw); they
do not refer to non-public hosts or deployments, to the source of other
repositories, or to internal planning documents. This script scans every
tracked text file for the generic shapes of such references and fails with
one line per hit.

    scripts/check-public-info.py            # exit 1 with every hit listed

Rules
-----
host        a `*.fugle.tw` host other than the public ones (PUBLIC_HOSTS), or
            any host whose first label ends in an environment suffix
            (`-dev`, `-stg`, `-uat`, ...). Examples use `example.com`.
mr          a GitLab merge-request reference (`!123`).
xref        an issue reference into another repository (`some-repo #123`; the
            `owner/repo#123` form GitHub links is fine);
            this repository's own and the public `fugle-marketdata-*` ones
            are fine.
source      a path into another repository's source: a server framework file
            name (`*.gateway.ts`, `*.dto.ts`, ...) or a monorepo `apps/<name>/`.
plans       a path to a planning document outside the repository.
provenance  a note that something was checked against a named environment
            ("verified against prod", "recorded from staging") or that
            describes what `prod` sends; describe the SDK's behaviour instead.
message     a server validation message quoted verbatim.

A line that has to keep a match carries the marker `public-info: allow`.
"""
from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

PUBLIC_HOSTS = {"api.fugle.tw", "developer.fugle.tw"}

ALLOW_MARKER = "public-info: allow"

# Paths not scanned: lock files and recorded benchmark output are generated,
# and this script and its tests spell out the patterns.
EXCLUDE = (
    re.compile(r"(^|/)(Cargo|package-lock|yarn|pnpm-lock)\.(lock|json|yaml)$"),
    re.compile(r"^benchmarks/ws/results/"),
    re.compile(r"^scripts/(check-public-info|test_check_public_info)\.py$"),
)

ENV = r"(?:dev|develop|stg|stage|staging|uat|sit|qa|test|standby)"

RULES: list[tuple[str, re.Pattern[str]]] = [
    ("host", re.compile(r"\b(?:[a-z0-9-]+\.)+fugle\.tw\b", re.I)),
    ("host", re.compile(rf"\b[a-z0-9]+-{ENV}\.(?:[a-z0-9-]+\.)+[a-z]{{2,}}\b", re.I)),
    ("mr", re.compile(r"(?<![\w!])![0-9]{2,}\b")),
    ("xref", re.compile(r"\b([a-z][a-z0-9]*(?:-[a-z0-9]+)+) #[0-9]+\b")),
    ("source", re.compile(
        r"\b[\w-]+\.(?:gateway|controller|dto|entity|module|service|resolver)\.ts\b")),
    ("source", re.compile(r"(?<![\w.-])apps/[a-z][\w-]*")),
    ("plans", re.compile(r"\.claude/plans/|(?:^|[\s`'\"(/])\.planning/")),
    ("provenance", re.compile(
        r"\b(?:verified|measured|checked|recorded|captured|tested)\s+"
        rf"(?:against|from|on|in)\s+(?:the\s+)?(?:\S+\s+)?(?:prod|production|{ENV})\b",
        re.I)),
    ("provenance", re.compile(r"(?<![\w-])prod(?![\w-])", re.I)),
    ("message", re.compile(r"\bshould not exist\b")),
]

# The repository's own name and the public packages it replaces.
OWN_REPOS = re.compile(r"^fugle-marketdata(?:-[a-z]+)*$")


def hits(line: str) -> list[tuple[str, str]]:
    """Every (rule, matched text) on one line."""
    if ALLOW_MARKER in line:
        return []
    found = []
    for rule, pattern in RULES:
        for m in pattern.finditer(line):
            text = m.group(0)
            if rule == "host" and text.lower() in PUBLIC_HOSTS:
                continue
            if rule == "xref" and OWN_REPOS.match(m.group(1)):
                continue
            found.append((rule, text))
    return found


def tracked() -> list[str]:
    out = subprocess.run(
        ["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True
    ).stdout
    return [p for p in out.decode().split("\0") if p]


def scan(paths: list[str]) -> list[str]:
    report = []
    for rel in paths:
        if any(p.search(rel) for p in EXCLUDE):
            continue
        try:
            text = (ROOT / rel).read_text(encoding="utf-8")
        except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
            continue
        for lineno, line in enumerate(text.splitlines(), 1):
            for rule, match in hits(line):
                report.append(f"{rel}:{lineno}: [{rule}] {match}")
    return report


def main() -> int:
    report = scan(tracked())
    for line in report:
        print(line)
    if report:
        print(
            f"\ncheck-public-info: {len(report)} hit(s). Describe the SDK's own "
            "behaviour or cite developer.fugle.tw; see the rules at the top of "
            "scripts/check-public-info.py.",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
