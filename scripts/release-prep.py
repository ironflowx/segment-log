#!/usr/bin/env python3
"""Makes the edits of a release prep pull request: every version string, and the CHANGELOG heading.

  release-prep.py VERSION            (or: make release-prep VERSION=x.y.z)
  release-prep.py --check VERSION    writes nothing; fails unless every place already says VERSION

The old version is the one in Cargo.toml. Nothing is written unless every place in EDITS still
holds it, so a place that moved, or that an earlier prep missed, stops the prep instead of
shipping a stale version (v0.3.0 shipped a README that said 0.2.1). scripts/release.sh runs the
check and publishes what this prepares, once the pull request is on main.
"""
import datetime
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VERSION = r"\d+\.\d+\.\d+"

# File, then the text around the version. {} is the version.
EDITS = [
    ("Cargo.toml", '\nversion = "{}"\n'),
    ("segment-log-server/Cargo.toml", 'path = "../segment-log-core", version = "{}"'),
    ("Cargo.lock", 'name = "segment-log-core"\nversion = "{}"\n'),
    ("Cargo.lock", 'name = "segment-log-server"\nversion = "{}"\n'),
    ("README.md", "**Status: {}**"),
    ("README.md", "/segment-log/clients/go@v{}"),
    ("segment-log-core/README.md", "/segment-log/blob/v{}/"),
    ("segment-log-server/README.md", "/segment-log/blob/v{}/"),
]


def expect(text, path, shape, version):
    """Fails unless `shape` is in `text`, and holds `version` everywhere it is."""
    found = re.findall(re.escape(shape).replace(r"\{\}", f"({VERSION})"), text)
    if set(found) != {version}:
        raise ValueError(f"{path}: expected {shape.format(version)!r}, found {found or 'nothing'}")


def check(files, version):
    """Fails unless `files` are ready to release as `version`."""
    for path, shape in EDITS:
        expect(files[path], path, shape, version)
    if f"\n## {version} " not in files["CHANGELOG.md"]:
        raise ValueError(f"CHANGELOG.md has no '## {version} ' section")


def prepare(files, new, today):
    """The files with `new` in place of the old version. `files` maps each path to its text."""
    if not re.fullmatch(VERSION, new):
        raise ValueError(f"not a version: {new!r}")
    old = re.search(rf'^version = "({VERSION})"$', files["Cargo.toml"], re.M).group(1)
    if new == old:
        raise ValueError(f"Cargo.toml already says {new}")
    out = dict(files)
    for path, shape in EDITS:
        expect(out[path], path, shape, old)
        out[path] = out[path].replace(shape.format(old), shape.format(new))

    protocol = files["segment-log-server/src/protocol.rs"]
    low, high = (re.search(rf"{name}_VERSION: u16 = (\d+);", protocol).group(1) for name in ("MIN", "MAX"))
    speaks = low if low == high else f"{low} to {high}"
    if out["CHANGELOG.md"].count("\n## Unreleased\n") != 1:
        raise ValueError("CHANGELOG.md: expected one '## Unreleased' section")
    unreleased = out["CHANGELOG.md"].split("\n## Unreleased\n")[1].split("\n## ")[0]
    if "\n### API breaks\n" in unreleased and new.split(".")[:2] == old.split(".")[:2]:
        raise ValueError(f"CHANGELOG.md lists API breaks, and {new} is a patch release (ADR 0064, rule 15)")
    out["CHANGELOG.md"] = out["CHANGELOG.md"].replace(
        "\n## Unreleased\n", f"\n## {new} - {today}\n\n- **Speaks protocol versions:** {speaks}.\n"
    )
    return {path: text for path, text in out.items() if text != files[path]}


def read(root=ROOT):
    paths = {path for path, _ in EDITS} | {"CHANGELOG.md", "segment-log-server/src/protocol.rs"}
    return {path: (root / path).read_text(encoding="utf-8") for path in paths}


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--check":
        try:
            return check(read(), sys.argv[2])
        except ValueError as error:
            sys.exit(f"release-prep: {error}")
    if len(sys.argv) != 2:
        sys.exit("usage: release-prep.py [--check] VERSION, e.g. release-prep.py 0.4.0")
    try:
        changed = prepare(read(), sys.argv[1], datetime.date.today())
    except ValueError as error:
        sys.exit(f"release-prep: {error}; nothing written")
    for path, text in sorted(changed.items()):
        (ROOT / path).write_text(text, encoding="utf-8")
        print(f"edited {path}")


if __name__ == "__main__":
    main()
