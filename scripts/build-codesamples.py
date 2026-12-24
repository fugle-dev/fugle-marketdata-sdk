#!/usr/bin/env python3
"""Build docs/codesamples/codesamples.json from the sample source files (#547).

    scripts/build-codesamples.py           write the file
    scripts/build-codesamples.py --check   fail if it is stale or a sample is invalid
"""

import json
import re
import sys
from pathlib import Path

DIR = Path(__file__).resolve().parent.parent / "docs" / "codesamples"
OUTPUT = DIR / "codesamples.json"
PLACEHOLDER = "YOUR_API_KEY"

# In output order: lang -> (label, where the source of a slug lives).
LANGS = {
    "python": ("Python SDK", "python/{}.py"),
    "node": ("Node.js SDK", "node/{}.js"),
    "csharp": ("C# SDK", "csharp/{}.cs"),
    "go": ("Go SDK", "go/{}/main.go"),
}
# Files in the language directories that are not samples.
SUPPORT = {"go/go.mod", "node/tsconfig.json"}

# What is passed as a credential in any of the four languages.
CREDENTIAL = re.compile(
    r"""(?:api_key\s*=|apiKey\s*:|RestClient\(|WithApiKey\()\s*(['"])(.*?)\1"""
)
# A long unbroken token with a digit in it, the shape of a real key.
KEY_LIKE = re.compile(r"(?=[A-Za-z0-9+=_-]*\d)[A-Za-z0-9+=_-]{32,}")


def load_endpoints():
    return json.loads((DIR / "endpoints.json").read_text(encoding="utf-8"))


def stray_files(slugs):
    expected = {pattern.format(slug) for _, pattern in LANGS.values() for slug in slugs}
    for lang in LANGS:
        for path in sorted((DIR / lang).rglob("*")):
            name = path.relative_to(DIR).as_posix()
            if path.is_file() and name not in expected | SUPPORT:
                yield name


def build(endpoints):
    samples = {}
    for key, slug in endpoints.items():
        entries = []
        for lang, (label, pattern) in LANGS.items():
            path = DIR / pattern.format(slug)
            if path.is_file():
                source = path.read_text(encoding="utf-8")
                entries.append({"lang": lang, "label": label, "source": source})
        if entries:
            samples[key] = entries
    return samples


def validate(samples, endpoints):
    for key, entries in samples.items():
        if key not in endpoints:
            yield f"{key}: not in endpoints.json"
        for entry in entries:
            where = f"{key} ({entry.get('lang')})"
            if entry.get("lang") not in LANGS:
                yield f"{where}: lang must be one of {', '.join(LANGS)}"
            source = entry.get("source", "")
            credentials = [m.group(2) for m in CREDENTIAL.finditer(source)]
            if (
                PLACEHOLDER not in source
                or any(value != PLACEHOLDER for value in credentials)
                or KEY_LIKE.search(source)
            ):
                yield f"{where}: the only API key allowed is {PLACEHOLDER}"


def main():
    check = sys.argv[1:] == ["--check"]
    if sys.argv[1:] and not check:
        sys.exit(__doc__)

    endpoints = load_endpoints()
    samples = build(endpoints)
    text = json.dumps(samples, indent=2, ensure_ascii=False) + "\n"

    errors = [f"{name}: no such slug in endpoints.json" for name in stray_files(endpoints.values())]
    errors += validate(samples, endpoints)
    if check:
        committed = OUTPUT.read_text(encoding="utf-8") if OUTPUT.is_file() else ""
        if committed != text:
            errors.append("codesamples.json is stale: run scripts/build-codesamples.py")
        try:
            errors += validate(json.loads(committed or "{}"), endpoints)
        except json.JSONDecodeError as error:
            errors.append(f"codesamples.json is not valid JSON: {error}")

    if errors:
        print("\n".join(dict.fromkeys(errors)), file=sys.stderr)
        sys.exit(1)
    if not check:
        OUTPUT.write_bytes(text.encode("utf-8"))
    count = sum(len(entries) for entries in samples.values())
    print(f"{len(samples)} endpoints, {count} samples")


if __name__ == "__main__":
    main()
