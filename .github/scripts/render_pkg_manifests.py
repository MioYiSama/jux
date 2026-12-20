#!/usr/bin/env python3
"""Render Homebrew and Scoop package manifests for a jux release.

The script is executable (``chmod +x .github/scripts/render_pkg_manifests.py``)
and can be run from the repository root after release archives have been
checksummed::

    python3 -B .github/scripts/render_pkg_manifests.py \
        --version 1.0.0 \
        --sums release-assets/SHA256SUMS.txt \
        --output release-assets

It replaces ``@@VERSION@@`` and the per-architecture ``@@..._SHA@@``
placeholders in ``packaging/homebrew/jux.rb.tmpl`` and
``packaging/scoop/jux.json.tmpl``, writing ``jux.rb`` and ``jux.json`` into the
output directory.

The module is also importable: pass a version and a mapping of archive
filename to SHA-256 digest to :func:`render_manifests`.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path
from typing import Mapping

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_HOMEBREW_TEMPLATE = REPO_ROOT / "packaging" / "homebrew" / "jux.rb.tmpl"
DEFAULT_SCOOP_TEMPLATE = REPO_ROOT / "packaging" / "scoop" / "jux.json.tmpl"

_VERSION_RE = re.compile(r"^[0-9A-Za-z][0-9A-Za-z0-9.+-]*$")
_SHA256_RE = re.compile(r"^[0-9a-fA-F]{64}$")
_PLACEHOLDER_RE = re.compile(r"@@[A-Z0-9_]+@@")

_PLACEHOLDERS = {
    "@@MACOS_ARM64_SHA@@": ("aarch64-apple-darwin", "tar.gz"),
    "@@MACOS_X86_64_SHA@@": ("x86_64-apple-darwin", "tar.gz"),
    "@@LINUX_ARM64_SHA@@": ("aarch64-unknown-linux-gnu", "tar.gz"),
    "@@LINUX_X86_64_SHA@@": ("x86_64-unknown-linux-gnu", "tar.gz"),
    "@@WINDOWS_ARM64_SHA@@": ("aarch64-pc-windows-msvc", "zip"),
    "@@WINDOWS_X86_64_SHA@@": ("x86_64-pc-windows-msvc", "zip"),
}


def normalize_version(version: str) -> str:
    """Return the release version without an optional leading ``v``."""
    normalized = version[1:] if version.startswith("v") else version
    if not _VERSION_RE.fullmatch(normalized):
        raise ValueError(f"invalid version: {version!r}")
    return normalized


def parse_sha256sums(path: Path | str) -> dict[str, str]:
    """Parse a ``SHA256SUMS.txt`` file into a filename -> digest mapping."""
    sums: dict[str, str] = {}
    with Path(path).open("r", encoding="utf-8") as handle:
        for line_number, raw_line in enumerate(handle, 1):
            line = raw_line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split(None, 1)
            if len(parts) != 2:
                raise ValueError(f"{path}:{line_number}: malformed SHA256SUMS line")
            digest, name = parts
            if not _SHA256_RE.fullmatch(digest):
                raise ValueError(f"{path}:{line_number}: invalid SHA-256 digest")
            name = name.strip()
            if name.startswith("*"):
                name = name[1:]
            name = name.replace("\\", "/").rsplit("/", 1)[-1]
            if not name:
                raise ValueError(f"{path}:{line_number}: missing archive name")
            digest = digest.lower()
            if name in sums and sums[name] != digest:
                raise ValueError(f"{path}:{line_number}: conflicting digest for {name}")
            sums[name] = digest
    return sums


def _normalize_sums(sums: Mapping[str, str]) -> dict[str, str]:
    normalized: dict[str, str] = {}
    for name, digest in sums.items():
        digest_text = str(digest)
        if not _SHA256_RE.fullmatch(digest_text):
            raise ValueError(f"invalid SHA-256 digest for {name!r}")
        base = str(name).replace("\\", "/").rsplit("/", 1)[-1]
        normalized[base] = digest_text.lower()
    return normalized


def _render_template(template_path: Path | str, version: str, sums: Mapping[str, str]) -> str:
    template = Path(template_path)
    text = template.read_text(encoding="utf-8")
    replacements = {"@@VERSION@@": version}
    for placeholder, (target, extension) in _PLACEHOLDERS.items():
        archive = f"jux-{version}-{target}.{extension}"
        if archive not in sums:
            raise ValueError(f"missing SHA-256 digest for {archive}")
        replacements[placeholder] = sums[archive]
    for placeholder, value in replacements.items():
        text = text.replace(placeholder, value)
    leftover = sorted(set(_PLACEHOLDER_RE.findall(text)))
    if leftover:
        raise ValueError(f"unresolved placeholders in {template}: {', '.join(leftover)}")
    return text


def render_manifests(
    version: str,
    sums: Mapping[str, str],
    homebrew_template: Path | str | None = None,
    scoop_template: Path | str | None = None,
) -> dict[str, str]:
    """Render both manifests and return a ``filename -> content`` mapping."""
    normalized_version = normalize_version(version)
    normalized_sums = _normalize_sums(sums)
    homebrew_path = (
        Path(homebrew_template) if homebrew_template is not None else DEFAULT_HOMEBREW_TEMPLATE
    )
    scoop_path = Path(scoop_template) if scoop_template is not None else DEFAULT_SCOOP_TEMPLATE
    return {
        "jux.rb": _render_template(homebrew_path, normalized_version, normalized_sums),
        "jux.json": _render_template(scoop_path, normalized_version, normalized_sums),
    }


def write_manifests(output_dir: Path | str, rendered: Mapping[str, str]) -> Path:
    """Write rendered manifests into ``output_dir`` and return its path."""
    output = Path(output_dir)
    output.mkdir(parents=True, exist_ok=True)
    for filename, content in rendered.items():
        with (output / filename).open("w", encoding="utf-8", newline="\n") as handle:
            handle.write(content)
    return output


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Render the Homebrew formula and Scoop manifest for a jux release."
    )
    parser.add_argument(
        "--version",
        required=True,
        help="Release version, with or without a leading v",
    )
    parser.add_argument(
        "--sums",
        "--sha256sums",
        dest="sums",
        required=True,
        type=Path,
        help="Path to SHA256SUMS.txt",
    )
    parser.add_argument(
        "--output",
        "--output-dir",
        "-o",
        dest="output",
        required=True,
        type=Path,
        help="Directory to write jux.rb and jux.json into",
    )
    parser.add_argument(
        "--homebrew-template",
        type=Path,
        default=DEFAULT_HOMEBREW_TEMPLATE,
        help="Homebrew formula template path",
    )
    parser.add_argument(
        "--scoop-template",
        type=Path,
        default=DEFAULT_SCOOP_TEMPLATE,
        help="Scoop manifest template path",
    )
    args = parser.parse_args(argv)
    try:
        version = normalize_version(args.version)
        sums = parse_sha256sums(args.sums)
        rendered = render_manifests(
            version,
            sums,
            homebrew_template=args.homebrew_template,
            scoop_template=args.scoop_template,
        )
        write_manifests(args.output, rendered)
    except (OSError, ValueError) as error:
        print(f"render_pkg_manifests: error: {error}", file=sys.stderr)
        return 1
    print(f"Rendered jux.rb and jux.json for jux {version} in {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
