#!/usr/bin/env python3
"""Resolve and validate the jux release version from git refs and Cargo.toml."""

from __future__ import annotations

import argparse
import os
import re
import sys
import tomllib
from pathlib import Path

_VERSION_RE = re.compile(r"^[0-9A-Za-z][0-9A-Za-z0-9._+-]*$")


class ReleaseVersionError(ValueError):
    """Raised when the release version cannot be resolved or does not match."""


def read_cargo_version(cargo_toml: Path | str) -> str:
    """Read ``[workspace.package].version`` from ``Cargo.toml``."""
    path = Path(cargo_toml)
    try:
        with path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ReleaseVersionError(
            f"cannot read workspace version from {path}: {error}"
        ) from error
    try:
        version = manifest["workspace"]["package"]["version"]
    except (KeyError, TypeError) as error:
        raise ReleaseVersionError(
            f"{path} is missing [workspace.package].version"
        ) from error
    if not isinstance(version, str) or not _VERSION_RE.fullmatch(version):
        raise ReleaseVersionError(
            f"invalid [workspace.package].version in {path}: {version!r}"
        )
    return version


def resolve_release_version(
    cargo_version: str,
    event_name: str,
    ref_type: str,
    ref_name: str,
) -> tuple[str, str]:
    """Return ``(version, tag)`` for a tag push or a non-tag dispatch."""
    if not _VERSION_RE.fullmatch(cargo_version):
        raise ReleaseVersionError(f"invalid Cargo workspace version: {cargo_version!r}")

    if event_name == "workflow_dispatch" and ref_type != "tag":
        return cargo_version, f"v{cargo_version}"

    tag = ref_name
    if not tag.startswith("v"):
        raise ReleaseVersionError(f"Release tag must start with 'v': {tag or '<empty>'}")
    version = tag[1:]
    if not _VERSION_RE.fullmatch(version):
        raise ReleaseVersionError(f"Unable to determine a valid release version from tag: {tag}")
    if version != cargo_version:
        raise ReleaseVersionError(
            f"Release tag {tag} version {version} does not match "
            f"Cargo.toml [workspace.package].version {cargo_version}"
        )
    return version, tag


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Resolve and validate the jux release version."
    )
    parser.add_argument(
        "--cargo-toml",
        type=Path,
        default=Path("Cargo.toml"),
        help="Path to the workspace Cargo.toml",
    )
    parser.add_argument(
        "--event-name",
        default=os.environ.get("GITHUB_EVENT_NAME", ""),
        help="GitHub event name (defaults to GITHUB_EVENT_NAME)",
    )
    parser.add_argument(
        "--ref-type",
        default=os.environ.get("GITHUB_REF_TYPE", ""),
        help="GitHub ref type (defaults to GITHUB_REF_TYPE)",
    )
    parser.add_argument(
        "--ref-name",
        default=os.environ.get("GITHUB_REF_NAME", ""),
        help="GitHub ref name (defaults to GITHUB_REF_NAME)",
    )
    parser.add_argument(
        "--github-output",
        type=Path,
        default=None,
        help="Append version and tag outputs to this GitHub Actions output file",
    )
    args = parser.parse_args(argv)

    try:
        cargo_version = read_cargo_version(args.cargo_toml)
        version, tag = resolve_release_version(
            cargo_version,
            args.event_name,
            args.ref_type,
            args.ref_name,
        )
    except ReleaseVersionError as error:
        print(f"check_release_version: error: {error}", file=sys.stderr)
        return 1

    if args.github_output is not None:
        with args.github_output.open("a", encoding="utf-8") as handle:
            handle.write(f"version={version}\n")
            handle.write(f"tag={tag}\n")
    print(f"Releasing jux {version} (tag {tag})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
