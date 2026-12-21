#!/usr/bin/env python3
"""Keep the repository to public information.

This repository is public. Its docs, comments and examples describe what the
SDK does and cite Fugle's public API documentation (developer.fugle.tw); they
do not refer to non-public hosts or deployments, to the source of other
repositories, or to internal planning documents. This script scans every
tracked text file for the generic shapes of such references and fails with
one line per hit.

    scripts/check-public-info.py            # exit 1 with every hit listed

Where the line is
-----------------
For an endpoint or parameter listed in the public documentation, what a
caller can observe by making the call is fine to describe: that a value gets
an HTTP 400, which endpoints want `AFTERHOURS` in upper case, that a parameter
has no effect. Not fine: anything suggesting that a parameter or endpoint the
documentation does not list works or is accepted; notes of where or when
something was tried (an environment's name, a date of a test run); and a
server's error text quoted verbatim.

Rules
-----
host        a `*.fugle.tw` host other than the public ones (PUBLIC_HOSTS), or
            a host with a label ending in an environment suffix (`-dev`,
            `-stg`, `-test`, ...), with or without a scheme; file names such
            as `bench-dev.config.js` are not hosts. Examples use
            `example.com`.
mr          a GitLab merge-request reference (`!123`, `MR!123`,
            `some-repo!123`).
xref        an issue reference into another repository (`some-repo #123`,
            `some-repo#123`). An `owner/repo#123` link, this repository's own
            name, the public `fugle-marketdata-*` packages and ordinary
            hyphenated words (`follow-up #12`) are fine.
source      a path into another repository's source: a server framework file
            name (`*.gateway.ts`, `*.dto.ts`, ...) or a monorepo `apps/<name>`.
plans       a path to a planning document outside the repository.
provenance  a note that something was checked against a named environment
            ("verified against production", "recorded from staging"), or
            `prod` used as the name of one; describe what the SDK or a
            caller observes instead.
message     a server validation message quoted verbatim.

Each line is checked on its own and joined with the next one, so a reference
broken across a hard-wrapped line is still found.

A line that has to keep a match names the rule and the reason:

    ... public-info: allow <rule> -- <reason>

The marker exempts that rule on its own line only; the exempted lines are
listed in the output. A marker without a known rule or a reason is a hit.
"""
from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

PUBLIC_HOSTS = {"api.fugle.tw", "developer.fugle.tw"}

# Paths not scanned: lock files, profiler samples and bindgen output are
# generated (the bindings' docs come from `uniffi/src`, which is scanned),
# and this script and its tests spell out the patterns.
EXCLUDE = (
    re.compile(r"(^|/)(Cargo|package-lock|yarn|pnpm-lock)\.(lock|json|yaml)$"),
    re.compile(r"^benchmarks/ws/results/.*/sample-[^/]*\.txt$"),
    re.compile(r"(^|/)marketdata_uniffi\.[a-z]+$"),
    re.compile(r"^bindings/java/.*/generated/"),
    re.compile(r"^scripts/(check-public-info|test_check_public_info)\.py$"),
)

# Environment suffixes. A host label may end in `-test`; prose such as
# "verified in a test" is not an environment, so provenance leaves it out.
HOST_ENV = r"(?:dev|develop|stg|stage|staging|uat|sit|qa|test)"
PROV_ENV = r"(?:dev|develop|stg|stage|staging|uat|sit|qa)"

# A file name, not a host: `bench-dev.config.js`.
FILE_EXT = re.compile(r"\.(?:[cm]?[jt]s|jsx|tsx|json|md|ya?ml|toml|rs|py|txt)$", re.I)

# A repository-like name: lowercase words joined by hyphens.
NAME = r"[a-z][a-z0-9]*(?:-[a-z0-9]+)+"

RULES: list[tuple[str, re.Pattern[str]]] = [
    ("host", re.compile(r"\b(?:[a-z0-9-]+\.)+fugle\.tw\b", re.I)),
    ("host", re.compile(
        rf"(?<![\w.-])(?:[a-z0-9-]+\.)*[a-z0-9]+-{HOST_ENV}(?:\.[a-z0-9-]+)+(?![\w-])(?!\.\w)",
        re.I)),
    ("mr", re.compile(r"(?:(?<![\w!])|(?<=MR))![0-9]{2,}\b")),
    ("mr", re.compile(rf"(?<![\w/-]){NAME}![0-9]+\b")),
    ("xref", re.compile(rf"(?<![\w/.-])({NAME}) ?#[0-9]+\b")),
    ("source", re.compile(
        r"\b[\w-]+\.(?:gateway|controller|dto|entity|module|service|resolver)\.ts\b")),
    ("source", re.compile(r"(?<![\w.-])apps/[a-z][\w-]*")),
    ("plans", re.compile(r"\.claude/plans/|(?:^|[\s`'\"(/])\.planning/")),
    ("provenance", re.compile(
        r"\b(?:verified|measured|checked|recorded|captured|tested)\s+"
        rf"(?:against|from|on|in)\s+(?:the\s+)?(?:\S+\s+)?(?:prod|production|{PROV_ENV})\b",
        re.I)),
    ("provenance", re.compile(r"(?<![\w-])(?<!--profile )(?<!--profile=)prod(?![\w-])", re.I)),
    ("message", re.compile(r"\bshould not exist\b")),
]

RULE_NAMES = {rule for rule, _ in RULES} | {"marker"}

# The repository's own name and the public packages it replaces.
OWN_REPOS = re.compile(r"^fugle-marketdata(?:-[a-z]+)*$")

# Hyphenated English words that are not repository names, by prefix or
# suffix: "follow-up #12", "opt-in #46", "re-run #12".
WORDS = re.compile(
    r"^(?:re|pre|co|non|self|multi|sub|un|de|opt|follow|built|read|write|"
    r"one|two|long|short|well|high|low|cross|end|top|back|per|post|semi|anti|"
    r"in|out|on|off|up|down|over|under|by|no)-"
    r"|-(?:up|in|out|on|off|only|based|safe|aware|time|level|side|wide|free|"
    r"related|specific|friendly|like|style)$"
)

MARKER = re.compile(r"public-info: allow\b(?:\s+([a-z]+)\s+--\s+\S.*)?")

# Comment and quote leaders dropped before two lines are joined.
LEADER = re.compile(r"^\s*(?://[/!]?|#+(?=\s)|\*|>|--|;)?\s*")


def allowed(line: str) -> tuple[set[str], bool]:
    """Rules the line's marker exempts, and whether a marker is malformed."""
    m = MARKER.search(line)
    if not m:
        return set(), False
    rule = m.group(1)
    if rule is None or rule not in RULE_NAMES - {"marker"}:
        return set(), True
    return {rule}, False


def raw_hits(text: str) -> list[tuple[str, str]]:
    """Every (rule, matched text) in a piece of text, markers ignored."""
    found = []
    for rule, pattern in RULES:
        for m in pattern.finditer(text):
            if rule == "host" and (
                m.group(0).lower() in PUBLIC_HOSTS or FILE_EXT.search(m.group(0))
            ):
                continue
            if rule == "xref" and (OWN_REPOS.match(m.group(1)) or WORDS.search(m.group(1))):
                continue
            found.append((rule, m.group(0)))
    return found


def hits(line: str) -> list[tuple[str, str]]:
    """Every (rule, matched text) on one line, after its marker."""
    exempt, malformed = allowed(line)
    found = [h for h in raw_hits(line) if h[0] not in exempt]
    if malformed:
        found.append(("marker", "public-info: allow needs `<rule> -- <reason>`"))
    return found


def scan_text(rel: str, text: str) -> tuple[list[str], list[str]]:
    """(report lines, exempted-line notes) for one file's text."""
    report, exempted = [], []
    lines = text.splitlines()
    for i, line in enumerate(lines):
        lineno = i + 1
        exempt, _ = allowed(line)
        if exempt:
            exempted.append(f"{rel}:{lineno}: allow {', '.join(sorted(exempt))}")
        for rule, match in hits(line):
            report.append(f"{rel}:{lineno}: [{rule}] {match}")
        if i + 1 == len(lines):
            continue
        nxt = lines[i + 1]
        if not line.strip() or not nxt.strip():
            continue
        joined = LEADER.sub("", line).rstrip() + " " + LEADER.sub("", nxt).strip()
        single = set(raw_hits(line)) | set(raw_hits(nxt))
        skip = exempt | allowed(nxt)[0]
        for rule, match in raw_hits(joined):
            if (rule, match) in single or rule in skip:
                continue
            report.append(f"{rel}:{lineno}-{lineno + 1}: [{rule}] {match}")
    return report, exempted


def tracked() -> list[str]:
    out = subprocess.run(
        ["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True
    ).stdout
    return [p for p in out.decode().split("\0") if p]


def scan(paths: list[str]) -> tuple[list[str], list[str]]:
    report, exempted = [], []
    for rel in paths:
        if any(p.search(rel) for p in EXCLUDE):
            continue
        try:
            text = (ROOT / rel).read_text(encoding="utf-8")
        except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
            continue
        r, e = scan_text(rel, text)
        report += r
        exempted += e
    return report, exempted


def main() -> int:
    report, exempted = scan(tracked())
    if exempted:
        print(f"check-public-info: {len(exempted)} exempted line(s):")
        for line in exempted:
            print(f"  {line}")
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
