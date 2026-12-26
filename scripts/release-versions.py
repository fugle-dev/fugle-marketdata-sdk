#!/usr/bin/env python3
"""Single source of truth for the SDK's version.

Every package ships the same version, released by one `vX.Y.Z` or
`vX.Y.Z-rc.N` tag: Python, Node.js, C#, Go, C++, the Rust crates (and Java,
which is not published). MANIFEST_SLOTS below lists the manifests.

Usage
-----
    scripts/release-versions.py check
        Verify every manifest carries the same version (py/pyproject.toml in
        PEP 440 spelling), then verify the *derived* locations (generated
        files, hand-written docs that embed a version, the Go module path's
        major-version suffix) agree with it. Exit 1 on drift; every error
        names the command or file that fixes it.

    scripts/release-versions.py bump VERSION|rc [--dry-run]
        Rewrite the manifests (and the docs with a fixed version slot). The
        argument is an explicit version (3.0.0-rc.18, 3.0.0) or the literal
        `rc`, meaning "current rc number + 1". A version lower than the
        current one is refused. Generated files (js/index.js, Cargo.lock,
        js/package-lock.json) are never edited; the command ends with the list
        of commands that regenerate them. Afterwards re-reads the manifests
        and docs the way `check` does and restores every file if anything
        disagrees, so a failed bump leaves no half-applied state. (A full
        `check` is expected to fail until the generated files are
        regenerated.)

    scripts/release-versions.py resolve --tag v3.0.0-rc.1 [--github-output FILE]
        Run `check`, require the version to be publishable (see below) and the
        tag to equal it. Prints (and optionally appends to $GITHUB_OUTPUT) the
        values the release workflows need.

    scripts/release-versions.py require-releasable
        Fail unless the version may be published (see below).

    scripts/release-versions.py inputs
        Print every repo file `check` reads, one per line. A workflow that
        runs this script behind a `paths` filter must list all of them;
        scripts/check-ci-coverage.py verifies that (#184).

Release policy: only stable versions (`X.Y.Z`) and release candidates
(`X.Y.Z-rc.N`, N without leading zeros) may be published, on every registry;
alpha and beta versions are not. `resolve` and `require-releasable` enforce this, and `bump` refuses
to write anything else. The publish workflows repeat the check with the same
pattern (RELEASABLE below; scripts/test_release_versions.py keeps them in
step). A release candidate goes to the prerelease channel of every registry
(npm `next`), a stable version to the default one (npm `latest`).

Principle for the file lists below: what the tool can locate structurally it
rewrites itself; what a generator produces it only checks and tells you how to
regenerate. Never patch generated files with a regex.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RC = re.compile(r"^(\d+\.\d+\.\d+)-rc\.(\d+)$")
# Publishing policy: stable or release candidate. See the module docstring.
# The publish workflows guard with this exact pattern.
RELEASABLE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(-rc\.(0|[1-9][0-9]*))?$")

SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?$")
PEP440_PRE = {"alpha": "a", "beta": "b", "rc": "rc"}

# The manifest the version is read from when a single value is needed.
REF = "js/package.json"

# The requirement `fugle-marketdata` puts on the core crate. The core crate
# carries no compatibility promise, so it is pinned exactly (`=X`).
CORE_ALIAS = "Cargo.toml marketdata-core alias"

# The Go module path (bindings/go/marketdata/go.mod) carries the major version.
GO_MOD = "bindings/go/marketdata/go.mod"
GO_MODULE = "github.com/fugle-dev/fugle-marketdata-go"


def read(path: str) -> str:
    with (ROOT / path).open(newline="") as fh:  # keep the file's own line endings
        return fh.read()


def write(path: str, text: str) -> None:
    with (ROOT / path).open("w", newline="") as fh:
        fh.write(text)


def toml(path: str) -> dict:
    return tomllib.loads(read(path))


def semver_to_pep440(v: str) -> str:
    m = SEMVER.match(v)
    if not m:
        raise ValueError(f"unsupported version {v!r} (X.Y.Z or X.Y.Z-{{alpha,beta,rc}}.N)")
    base = ".".join(m.group(i) for i in (1, 2, 3))
    return base if not m.group(4) else f"{base}{PEP440_PRE[m.group(4)]}{m.group(5)}"


# --------------------------------------------------------------------------- #
# Manifests: the nine places that *define* the version.
# --------------------------------------------------------------------------- #


def collect() -> dict[str, str]:
    workspace = toml("Cargo.toml")
    csproj = read("bindings/csharp/MarketdataUniffi/MarketdataUniffi.csproj")
    gradle = read("bindings/java/build.gradle.kts")
    cs = re.search(r"<Version>([^<]+)</Version>", csproj)
    java = re.search(r'gradleProperty\("projectVersion"\)\.getOrElse\("([^"]+)"\)', gradle)
    return {
        REF: json.loads(read(REF))["version"],
        "Cargo.toml [workspace.package]": workspace["workspace"]["package"]["version"],
        "py/pyproject.toml (PEP 440)": toml("py/pyproject.toml")["project"]["version"],
        "core/Cargo.toml": toml("core/Cargo.toml")["package"]["version"],
        "rust/Cargo.toml": toml("rust/Cargo.toml")["package"]["version"],
        CORE_ALIAS: workspace["workspace"]["dependencies"]["marketdata-core"]["version"],
        "uniffi/Cargo.toml": toml("uniffi/Cargo.toml")["package"]["version"],
        "MarketdataUniffi.csproj <Version>": cs.group(1) if cs else "<missing>",
        "build.gradle.kts projectVersion default": java.group(1) if java else "<missing>",
    }


def check(versions: dict[str, str]) -> list[str]:
    ref = versions[REF]
    if not SEMVER.match(ref):
        return [f"{REF} = {ref!r} is not a supported SemVer version"]
    errors = []
    for name, value in versions.items():
        expected = semver_to_pep440(ref) if "PEP 440" in name else ref
        if name == CORE_ALIAS:
            expected = f"={ref}"
        if value != expected:
            errors.append(f"{name} = {value!r}, expected {expected!r} (from {REF})")
    return errors


def releasable_errors(versions: dict[str, str]) -> list[str]:
    if RELEASABLE.match(versions[REF]):
        return []
    return [
        f"{REF} = {versions[REF]!r} may not be published. "
        "Only stable versions (X.Y.Z) and release candidates (X.Y.Z-rc.N) are published."
    ]


def precedence(v: str) -> tuple:
    """SemVer precedence key for a SEMVER-matching version: a pre-release sorts below its release."""
    m = SEMVER.match(v)
    order = {"alpha": 0, "beta": 1, "rc": 2}
    pre = (order[m.group(4)], int(m.group(5))) if m.group(4) else (3, 0)
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), *pre)


# --------------------------------------------------------------------------- #
# Version slots in text files.
#
# A Slot is one regex whose single capture group is a version string. It is
# used both to *read* a location (check) and to *rewrite* it (bump). Every
# slot must match at least once; a slot that stops matching means the file was
# restructured and this table needs updating, which is reported as an error
# rather than silently skipped.
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class Slot:
    path: str  # repo-relative
    label: str  # shown in output
    pattern: str  # one capture group = the version; compiled with re.MULTILINE
    pep440: bool = False  # the slot spells the version the PyPI way
    table: str | None = None  # TOML table the pattern is confined to

    def regex(self) -> re.Pattern:
        return re.compile(self.pattern, re.MULTILINE)

    def expected(self, version: str) -> str:
        return semver_to_pep440(version) if self.pep440 else version


def _toml_table_span(text: str, table: str) -> tuple[int, int]:
    """Character span of the body of `[table]` (header excluded, up to the next header)."""
    header = re.search(rf"^\[{re.escape(table)}\]\s*$", text, re.MULTILINE)
    if not header:
        raise ValueError(f"TOML table [{table}] not found")
    nxt = re.search(r"^\[", text[header.end():], re.MULTILINE)
    end = header.end() + nxt.start() if nxt else len(text)
    return header.end(), end


def _slot_region(text: str, slot: Slot) -> tuple[int, int]:
    if slot.table:
        return _toml_table_span(text, slot.table)
    return 0, len(text)


def slot_values(text: str, slot: Slot) -> list[str]:
    start, end = _slot_region(text, slot)
    return [m.group(1) for m in slot.regex().finditer(text, start, end)]


def slot_replace(text: str, slot: Slot, new: str) -> str:
    start, end = _slot_region(text, slot)
    out, pos = [], start
    for m in slot.regex().finditer(text, start, end):
        out.append(text[pos:m.start(1)])
        out.append(new)
        pos = m.end(1)
    out.append(text[pos:end])
    return text[:start] + "".join(out) + text[end:]


# The write side of collect(). Same nine locations, addressed by pattern so
# bump can rewrite them; collect() re-reads them structurally afterwards.
MANIFEST_SLOTS = [
    Slot("js/package.json", "js/package.json", r'^  "version": "([^"]+)",$'),
    Slot("Cargo.toml", "Cargo.toml [workspace.package]", r'^version = "([^"]+)"$', table="workspace.package"),
    Slot("py/pyproject.toml", "py/pyproject.toml (PEP 440)", r'^version = "([^"]+)"$', pep440=True, table="project"),
    Slot("core/Cargo.toml", "core/Cargo.toml", r'^version = "([^"]+)"$', table="package"),
    Slot("rust/Cargo.toml", "rust/Cargo.toml", r'^version = "([^"]+)"$', table="package"),
    Slot(
        "Cargo.toml",
        CORE_ALIAS,
        # The `=` stays outside the group, so bump keeps it.
        r'^marketdata-core = \{.*\bversion = "=([^"]+)".*\}$',
        table="workspace.dependencies",
    ),
    Slot("uniffi/Cargo.toml", "uniffi/Cargo.toml", r'^version = "([^"]+)"$', table="package"),
    Slot(
        "bindings/csharp/MarketdataUniffi/MarketdataUniffi.csproj",
        "MarketdataUniffi.csproj <Version>",
        r"<Version>([^<]+)</Version>",
    ),
    Slot(
        "bindings/java/build.gradle.kts",
        "build.gradle.kts projectVersion default",
        r'gradleProperty\("projectVersion"\)\.getOrElse\("([^"]+)"\)',
    ),
]

# Hand-written docs that quote the version at a fixed place. bump rewrites
# these too; check reports drift and points at the file. VER is the character
# class of a version string, so trailing punctuation (a closing backtick, a
# period) stays outside the capture group and survives a rewrite.
VER = r"[0-9A-Za-z.\-]+"
GO_GET = rf"fugle-marketdata-go(?:/v[0-9]+)?@v({VER})"
DOC_SLOTS = [
    Slot("docs/INSTALL.md", "INSTALL.md current version", r"^Current version: `([^`]+)`"),
    Slot("docs/INSTALL.md", "INSTALL.md current version (PEP 440)", r"^Current version: .*\(PyPI spells it `([^`]+)`\)", pep440=True),
    Slot("docs/INSTALL.md", "INSTALL.md fugle-marketdata==<PEP 440>", rf"fugle-marketdata==({VER})", pep440=True),
    Slot("docs/INSTALL.md", "INSTALL.md go get ...@v<version>", GO_GET),
    Slot("docs/INSTALL.md", "INSTALL.md VERSION=<version>", rf"^VERSION=({VER})"),
    # `=` pins a release candidate exactly; a stable release may drop it.
    Slot("docs/INSTALL.md", "INSTALL.md cargo add ...@=<version>", rf"cargo add fugle-marketdata@=?({VER})"),
    Slot("rust/README.md", "Rust README cargo add ...@=<version>", rf"cargo add (?:--dev )?fugle-marketdata@=?({VER})"),
    Slot("bindings/go/README.md", "Go README go get ...@v<version>", GO_GET),
    Slot("bindings/go/README.md", "Go README assemble-go-module.sh <version>", rf"assemble-go-module\.sh \S+ \S+ ({VER})$"),
]


@dataclass(frozen=True)
class Derived:
    """One derived location: what it says, what it should say, how to fix it."""

    label: str
    found: list[str]  # every version the location carries ([] = pattern not found)
    expected: str
    fix: str  # command or edit that makes it agree

    @property
    def ok(self) -> bool:
        return bool(self.found) and set(self.found) == {self.expected}

    def error(self) -> str:
        if not self.found:
            return f"{self.label}: nothing found where a version was expected. {self.fix}"
        got = ", ".join(sorted(set(self.found)))
        n = f" ({len(self.found)} sites)" if len(self.found) > 1 else ""
        return f"{self.label} = {got!r}{n}, expected {self.expected!r}. {self.fix}"


def derived_docs(version: str) -> list[Derived]:
    texts = {p: read(p) for p in {s.path for s in DOC_SLOTS}}
    return [
        Derived(s.label, slot_values(texts[s.path], s), s.expected(version), f"Edit {s.path} by hand.")
        for s in DOC_SLOTS
    ]


def derived_go_module(version: str) -> Derived:
    """Go requires the module path to end in /vN from major version 2 on."""
    major = int(version.split(".", 1)[0])
    return Derived(
        "go.mod module path",
        re.findall(r"^module (\S+)$", read(GO_MOD), re.MULTILINE),
        GO_MODULE + (f"/v{major}" if major >= 2 else ""),
        f"Change the module path in {GO_MOD} and every import of it.",
    )


# Generated files that embed a version, and the workspace crates whose
# Cargo.lock entry is checked (by crate directory).
INDEX_JS, PACKAGE_LOCK, CARGO_LOCK = GENERATED = ("js/index.js", "js/package-lock.json", "Cargo.lock")
CRATE_DIRS = ("core", "rust", "uniffi", "py", "js")


def inputs() -> list[str]:
    """Every repo file `check` reads, this script included."""
    files = {s.path for s in MANIFEST_SLOTS} | {s.path for s in DOC_SLOTS} | set(GENERATED)
    files |= {f"{d}/Cargo.toml" for d in CRATE_DIRS}
    files.add(GO_MOD)
    files.add(f"scripts/{Path(__file__).name}")
    return sorted(files)


def derived_generated(version: str) -> list[Derived]:
    """Generated files. Checked only; the fix is always to re-run the generator."""
    out = []

    # js/index.js: napi emits a `bindingPackageVersion !== '<version>'` check and
    # an `expected <version> but got` message for every platform package.
    index_js = read(INDEX_JS)
    found = re.findall(r"bindingPackageVersion !== '([^']+)'", index_js)
    found += re.findall(r"expected (\S+) but got ", index_js)
    out.append(
        Derived(
            "js/index.js napi version check",
            found,
            version,
            "Run `npm run build:debug` (in js/) to regenerate js/index.js.",
        )
    )

    # js/package-lock.json: root package version, twice.
    lock = json.loads(read(PACKAGE_LOCK))
    found = [lock.get("version", "<missing>"), lock.get("packages", {}).get("", {}).get("version", "<missing>")]
    out.append(
        Derived(
            "js/package-lock.json root version",
            found,
            version,
            "Run `npm install --package-lock-only` (in js/) to refresh js/package-lock.json.",
        )
    )

    # Cargo.lock: one [[package]] entry per workspace crate.
    lock_pkgs = {p["name"]: p["version"] for p in toml(CARGO_LOCK).get("package", [])}
    for crate_dir in CRATE_DIRS:
        name = toml(f"{crate_dir}/Cargo.toml")["package"]["name"]
        out.append(
            Derived(
                f"Cargo.lock {name}",
                [lock_pkgs[name]] if name in lock_pkgs else [],
                version,
                "Run `cargo update --workspace` to refresh Cargo.lock.",
            )
        )
    return out


def derived_all(version: str) -> list[Derived]:
    return derived_docs(version) + [derived_go_module(version)] + derived_generated(version)


def print_versions(versions: dict[str, str], derived: list[Derived]) -> None:
    for name, value in versions.items():
        print(f"manifest  {name:<42} {value}")
    for d in derived:
        shown = ", ".join(sorted(set(d.found))) if d.found else "<missing>"
        if len(d.found) > 1 and len(set(d.found)) == 1:
            shown += f" ({len(d.found)} sites)"
        print(f"derived   {d.label:<42} {shown}")


def full_check() -> tuple[dict[str, str], list[str]]:
    """Manifest check, then the derived locations. Prints the table; returns errors."""
    versions = collect()
    errors = check(versions)
    derived: list[Derived] = []
    if not errors:
        # The manifests agree, so the version is well defined and the derived
        # locations can be compared against it.
        try:
            derived = derived_all(versions[REF])
        except FileNotFoundError as e:
            return versions, [f"{Path(e.filename).relative_to(ROOT)} is missing; it is a derived version location"]
        except (tomllib.TOMLDecodeError, json.JSONDecodeError, KeyError) as e:
            return versions, [f"a derived version location could not be parsed ({type(e).__name__}: {e}); regenerate it"]
        errors = [d.error() for d in derived if not d.ok]
    print_versions(versions, derived)
    return versions, errors


# --------------------------------------------------------------------------- #
# bump
# --------------------------------------------------------------------------- #


def next_version(current: str, requested: str) -> str:
    """Resolve `rc` or an explicit version; raises ValueError."""
    if requested == "rc":
        m = RC.match(current)
        if not m:
            raise ValueError(f"current version {current!r} is not an rc; pass an explicit version")
        return f"{m.group(1)}-rc.{int(m.group(2)) + 1}"
    if not SEMVER.match(requested):
        raise ValueError(f"{requested!r} is not a supported SemVer version (X.Y.Z or X.Y.Z-{{alpha,beta,rc}}.N)")
    if not RELEASABLE.match(requested):
        raise ValueError(
            f"{requested!r} may not be published. Only stable versions (X.Y.Z) and "
            "release candidates (X.Y.Z-rc.N) are; bump refuses to write anything else."
        )
    if SEMVER.match(current) and precedence(requested) < precedence(current):
        raise ValueError(f"{requested!r} is lower than the current version {current!r}")
    return requested


@dataclass(frozen=True)
class Edit:
    path: str
    label: str
    old: list[str]
    new: str


def plan_edits(version: str) -> tuple[dict[str, str], list[Edit]]:
    """Apply every slot to in-memory copies of the files."""
    texts: dict[str, str] = {}
    edits: list[Edit] = []
    for slot in MANIFEST_SLOTS + DOC_SLOTS:
        text = texts.setdefault(slot.path, read(slot.path))
        old = slot_values(text, slot)
        if not old:
            raise ValueError(f"{slot.path}: {slot.label} not found; update the slot table in {Path(__file__).name}")
        new = slot.expected(version)
        texts[slot.path] = slot_replace(text, slot, new)
        edits.append(Edit(slot.path, slot.label, old, new))
    return texts, edits


NEXT_STEPS = [
    "cd js && npm run build:debug              # regenerates js/index.js (napi embeds the version per platform)",
    "cd js && npm install --package-lock-only  # refreshes js/package-lock.json",
    "cargo update --workspace                  # refreshes Cargo.lock for the workspace crates",
    "Write the CHANGELOG.md entry by hand.",
    "python3 scripts/release-versions.py check  # must pass before tagging",
]


def bump(args: argparse.Namespace) -> int:
    versions = collect()
    manifest_errors = check(versions)
    if manifest_errors:
        for e in manifest_errors:
            print(f"::error::{e}")
        print("Manifests disagree; fix them (or `git checkout` them) before bumping.")
        return 1
    current = versions[REF]

    try:
        target = next_version(current, args.version)
        if target == current:
            print(f"Already {target}, nothing to do.")
            return 0
        texts, edits = plan_edits(target)
    except ValueError as e:
        print(f"::error::{e}")
        return 1

    print(f"version   {current} -> {target}")
    print()
    for e in edits:
        old = ", ".join(sorted(set(e.old)))
        n = f" ({len(e.old)} sites)" if len(e.old) > 1 else ""
        print(f"  {e.label:<44} {old} -> {e.new}{n}")
    print()

    if args.dry_run:
        print("Dry run: nothing written.")
    else:
        # Snapshot, write, verify, and roll everything back on any disagreement.
        snapshot = {p: read(p) for p in texts}
        interrupted: BaseException | None = None
        try:
            for p, t in texts.items():
                write(p, t)
            after = collect()
            errors = check(after)
            if not errors:
                if after[REF] != target:
                    errors.append(f"manifests read back {after[REF]!r}, expected {target!r}")
                errors += [d.error() for d in derived_docs(after[REF]) if not d.ok]
        except Exception as e:  # noqa: BLE001 - anything wrong means roll back
            errors = [f"{type(e).__name__}: {e}"]
        except BaseException as e:  # Ctrl-C mid-write must not leave half the files bumped
            errors, interrupted = ["interrupted"], e
        if errors:
            for p, t in snapshot.items():
                write(p, t)
            if interrupted is not None:
                print("Interrupted; every file has been restored.")
                raise interrupted
            for e in errors:
                print(f"::error::{e}")
            print("Post-bump check failed; every file has been restored.")
            return 1
        print(f"Wrote {len(texts)} files; manifests and docs agree.")

    print()
    print("Next steps (not done by this tool; generated files are only checked, never edited):")
    for i, step in enumerate(NEXT_STEPS, 1):
        print(f"  {i}. {step}")
    return 0


# --------------------------------------------------------------------------- #
# CLI
# --------------------------------------------------------------------------- #


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("check")
    b = sub.add_parser("bump")
    b.add_argument("version", metavar="VERSION|rc", help="new version, or `rc` for rc number + 1")
    b.add_argument("--dry-run", action="store_true", help="print the planned edits without writing")
    r = sub.add_parser("resolve")
    r.add_argument("--tag", required=True)
    r.add_argument("--github-output")
    sub.add_parser("require-releasable")
    sub.add_parser("inputs")
    args = ap.parse_args()

    if args.cmd == "bump":
        return bump(args)
    if args.cmd == "inputs":
        print("\n".join(inputs()))
        return 0

    versions, errors = full_check()
    for e in errors:
        print(f"::error::{e}")
    if errors:
        return 1
    if args.cmd == "check":
        print("Every version location agrees.")
        return 0

    policy_errs = releasable_errors(versions)
    for e in policy_errs:
        print(f"::error::{e}")
    if policy_errs:
        return 1
    if args.cmd == "require-releasable":
        return 0

    version = versions[REF]
    tag_version = args.tag.removeprefix("refs/tags/").removeprefix("v")
    if tag_version != version:
        print(f"::error::Tag {args.tag} does not match the version {version}. Release tags are v{version}.")
        return 1
    prerelease = "-" in version
    out = {
        "version": version,
        "python_version": semver_to_pep440(version),
        "channel": "prerelease" if prerelease else "stable",
        "npm_tag": "next" if prerelease else "latest",
    }
    for k, v in out.items():
        print(f"{k}={v}")
    if args.github_output:
        with open(args.github_output, "a") as fh:
            fh.writelines(f"{k}={v}\n" for k, v in out.items())
    return 0


if __name__ == "__main__":
    sys.exit(main())
