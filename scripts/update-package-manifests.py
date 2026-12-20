#!/usr/bin/env python3
"""Render Scoop and Winget package manifests from a release tag and SHA256SUMS.txt.

Used by `.github/workflows/release.yml` (and locally before submitting PRs to
Scoop buckets or microsoft/winget-pkgs) so version strings and SHA-256 checksums
are always sourced strictly from `SHA256SUMS.txt`.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

SEMVER_RE = re.compile(r"^v?(\d+\.\d+\.\d+)$")
HEX64_RE = re.compile(r"^[0-9a-fA-F]{64}$")


def parse_sha256_sums(path: Path) -> dict[str, str]:
    sums: dict[str, str] = {}
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 1)
        if len(parts) != 2:
            continue
        digest, name = parts[0], parts[1].lstrip("*").strip()
        if HEX64_RE.match(digest) and name and "/" not in name and "\\" not in name:
            sums[name] = digest.lower()
    return sums


def render_scoop_manifest(template_path: Path, version: str, portable_sha256: str) -> str:
    data = json.loads(template_path.read_text(encoding="utf-8"))
    data["version"] = version
    data["architecture"]["64bit"]["url"] = (
        f"https://github.com/motly-suana/MotlySCL/releases/download/v{version}/motly-scl.exe"
    )
    data["architecture"]["64bit"]["hash"] = portable_sha256.lower()
    return json.dumps(data, indent=4) + "\n"


def replace_yaml_scalar_field(
    text: str, field: str, new_value: str, *, allow_indent: bool = True
) -> tuple[str, int]:
    """Replace `field: <value>` lines in O(n) without backtracking regexes."""
    prefix = f"{field}:"
    count = 0
    out: list[str] = []
    for raw_line in text.splitlines(keepends=True):
        if raw_line.endswith("\r\n"):
            body, eol = raw_line[:-2], "\r\n"
        elif raw_line.endswith("\n"):
            body, eol = raw_line[:-1], "\n"
        else:
            body, eol = raw_line, ""

        if allow_indent:
            stripped = body.lstrip(" \t")
            indent = body[: len(body) - len(stripped)]
        else:
            stripped = body
            indent = ""

        if stripped.startswith(prefix):
            after_colon = stripped[len(prefix) :]
            if after_colon == "" or after_colon[0] in (" ", "\t"):
                ws_len = len(after_colon) - len(after_colon.lstrip(" \t"))
                spacing = after_colon[:ws_len] if ws_len > 0 else " "
                out.append(f"{indent}{prefix}{spacing}{new_value}{eol}")
                count += 1
                continue
        out.append(raw_line)
    return "".join(out), count


def render_winget_file(template_path: Path, version: str, installer_sha256: str | None) -> str:
    text = template_path.read_text(encoding="utf-8")
    text, ver_count = replace_yaml_scalar_field(
        text, "PackageVersion", version, allow_indent=False
    )
    if ver_count != 1:
        raise ValueError(f"{template_path.name}: expected 1 PackageVersion field, updated {ver_count}")

    text, _ = replace_yaml_scalar_field(
        text, "DisplayVersion", version, allow_indent=True
    )
    text = re.sub(
        r"(https://github\.com/motly-suana/MotlySCL/releases/tag/)v[0-9]+\.[0-9]+\.[0-9]+",
        rf"\g<1>v{version}",
        text,
    )
    if installer_sha256 is not None:
        text, url_count = re.subn(
            r"(https://github\.com/motly-suana/MotlySCL/releases/download/)v[0-9]+\.[0-9]+\.[0-9]+(/MotlySCL-Setup-x64\.exe)",
            rf"\g<1>v{version}\g<2>",
            text,
        )
        text, sha_count = replace_yaml_scalar_field(
            text, "InstallerSha256", installer_sha256.upper(), allow_indent=True
        )
        if url_count != 1 or sha_count != 1:
            raise ValueError(
                f"{template_path.name}: expected 1 InstallerUrl & 1 InstallerSha256 (got {url_count}, {sha_count})"
            )
    if "REPLACE_WITH_" in text:
        raise ValueError(f"{template_path.name}: unreplaced placeholder remains after render")
    return text


def main() -> int:
    parser = argparse.ArgumentParser(description="Update Scoop and Winget manifests from SHA256SUMS.txt")
    parser.add_argument("--tag", required=True, help="Release tag (e.g. v1.8.3)")
    parser.add_argument("--sums", required=True, type=Path, help="Path to SHA256SUMS.txt")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Repository root containing packaging/",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        required=True,
        help="Directory where rendered manifests are written",
    )
    args = parser.parse_args()

    m = SEMVER_RE.match(args.tag.strip())
    if not m:
        print(f"ERROR: invalid semver tag: {args.tag!r}", file=sys.stderr)
        return 1
    version = m.group(1)

    sums = parse_sha256_sums(args.sums)
    portable_sha = sums.get("motly-scl.exe")
    installer_sha = sums.get("MotlySCL-Setup-x64.exe")
    if not portable_sha:
        print("ERROR: motly-scl.exe hash not found in SHA256SUMS.txt", file=sys.stderr)
        return 1
    if not installer_sha:
        print("ERROR: MotlySCL-Setup-x64.exe hash not found in SHA256SUMS.txt", file=sys.stderr)
        return 1

    scoop_tpl = args.repo_root / "packaging" / "scoop" / "motlyscl.json"
    scoop_out = args.output_dir / "scoop" / "motlyscl.json"
    scoop_out.parent.mkdir(parents=True, exist_ok=True)
    scoop_out.write_text(render_scoop_manifest(scoop_tpl, version, portable_sha), encoding="utf-8")

    winget_src_dir = (
        args.repo_root / "packaging" / "winget" / "manifests" / "m" / "Motlysuana" / "MotlySCL"
    )
    winget_out_dir = (
        args.output_dir / "winget" / "manifests" / "m" / "Motlysuana" / "MotlySCL" / version
    )
    winget_out_dir.mkdir(parents=True, exist_ok=True)
    for name in (
        "Motlysuana.MotlySCL.yaml",
        "Motlysuana.MotlySCL.locale.en-US.yaml",
        "Motlysuana.MotlySCL.installer.yaml",
    ):
        sha = installer_sha if name.endswith(".installer.yaml") else None
        rendered = render_winget_file(winget_src_dir / name, version, sha)
        (winget_out_dir / name).write_text(rendered, encoding="utf-8")

    print(f"Rendered Scoop & Winget manifests for v{version} into {args.output_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
