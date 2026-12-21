# SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
# SPDX-License-Identifier: GPL-3.0-only
"""Unified-diff hunk parser and GitHub inline-comment anchor validator."""

from __future__ import annotations

from dataclasses import dataclass, field
import pathlib
import re

HUNK_HEADER_RE = re.compile(
    r"^@@ -(?P<old_start>\d+)(?:,(?P<old_len>\d+))? "
    r"\+(?P<new_start>\d+)(?:,(?P<new_len>\d+))? @@"
)

SKIPPED_EXACT_FILENAMES = frozenset(
    {
        "Cargo.lock",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "go.sum",
    }
)

SKIPPED_EXTENSIONS = frozenset(
    {
        ".png",
        ".jpg",
        ".jpeg",
        ".gif",
        ".webp",
        ".ico",
        ".icns",
        ".bmp",
        ".ttf",
        ".otf",
        ".woff",
        ".woff2",
        ".mp3",
        ".ogg",
        ".wav",
        ".flac",
        ".zip",
        ".tar",
        ".gz",
        ".exe",
        ".dll",
        ".so",
        ".dylib",
        ".pdf",
        ".svg",
    }
)


@dataclass(frozen=True)
class DiffHunk:
    """Single right-side diff hunk parsed from a GitHub unified patch."""

    hunk_id: int
    start_line: int
    end_line: int
    valid_right_lines: frozenset[int]


@dataclass
class FileDiffInfo:
    """Parsed diff metadata for a single changed file in a pull request."""

    path: str
    status: str
    additions: int
    deletions: int
    patch: str
    previous_filename: str | None = None
    hunks: list[DiffHunk] = field(default_factory=list)
    valid_lines: set[int] = field(default_factory=set)
    line_to_hunk: dict[int, int] = field(default_factory=dict)


def should_skip_review_file(rel_path: str) -> bool:
    """Returns True for lockfiles, binary assets, and non-reviewable generated artifacts."""
    pure = pathlib.PurePosixPath(rel_path)
    if pure.name in SKIPPED_EXACT_FILENAMES:
        return True
    if pure.suffix.lower() in SKIPPED_EXTENSIONS:
        return True
    return rel_path.startswith("docs/assets/")


def parse_unified_patch(patch: str) -> list[DiffHunk]:
    """Parses a GitHub unified diff patch into right-side line-indexed hunks."""
    if not patch:
        return []

    hunks: list[DiffHunk] = []
    cur_hunk_id = -1
    cur_start = 0
    cur_new_line = 0
    cur_valid: set[int] = set()

    def flush_hunk() -> None:
        if cur_hunk_id >= 0 and cur_valid:
            hunks.append(
                DiffHunk(
                    hunk_id=cur_hunk_id,
                    start_line=cur_start,
                    end_line=max(cur_valid),
                    valid_right_lines=frozenset(cur_valid),
                )
            )

    for raw_line in patch.splitlines():
        match = HUNK_HEADER_RE.match(raw_line)
        if match:
            flush_hunk()
            cur_hunk_id += 1
            cur_start = int(match.group("new_start"))
            cur_new_line = cur_start
            cur_valid = set()
            continue

        if cur_hunk_id < 0 or raw_line.startswith("\\"):
            continue
        if raw_line.startswith("+"):
            cur_valid.add(cur_new_line)
            cur_new_line += 1
        elif raw_line.startswith("-"):
            continue
        else:
            # Context line (usually starts with space) exists on both sides of the hunk.
            cur_valid.add(cur_new_line)
            cur_new_line += 1

    flush_hunk()
    return hunks


def build_file_diff_info(api_file: dict[str, object]) -> FileDiffInfo:
    """Converts a GitHub PR/compare file payload into a parsed FileDiffInfo."""
    path = str(api_file.get("filename") or "").strip()
    status = str(api_file.get("status") or "modified").strip()
    additions = int(api_file.get("additions") or 0)
    deletions = int(api_file.get("deletions") or 0)
    patch = str(api_file.get("patch") or "")
    prev_raw = api_file.get("previous_filename")
    prev = str(prev_raw).strip() if isinstance(prev_raw, str) and prev_raw.strip() else None

    hunks = parse_unified_patch(patch)
    valid_lines: set[int] = set()
    line_to_hunk: dict[int, int] = {}
    for hunk in hunks:
        for line_no in hunk.valid_right_lines:
            valid_lines.add(line_no)
            line_to_hunk[line_no] = hunk.hunk_id

    return FileDiffInfo(
        path=path,
        status=status,
        additions=additions,
        deletions=deletions,
        patch=patch,
        previous_filename=prev,
        hunks=hunks,
        valid_lines=valid_lines,
        line_to_hunk=line_to_hunk,
    )


def annotate_patch_with_line_numbers(patch: str) -> str:
    """Prefixes right-side lines in a unified diff with explicit 1-based line numbers."""
    if not patch:
        return "(no textual diff patch returned by GitHub API)"

    out: list[str] = []
    new_line = 0
    in_hunk = False
    for raw_line in patch.splitlines():
        match = HUNK_HEADER_RE.match(raw_line)
        if match:
            new_line = int(match.group("new_start"))
            in_hunk = True
            out.append(raw_line)
            continue
        if not in_hunk or raw_line.startswith("\\"):
            out.append(raw_line)
            continue
        if raw_line.startswith("-"):
            out.append(f"      {raw_line}")
        elif raw_line.startswith("+"):
            out.append(f"{new_line:5d} {raw_line}")
            new_line += 1
        else:
            out.append(f"{new_line:5d} {raw_line}")
            new_line += 1
    return "\n".join(out)


def validate_inline_anchor(
    file_info: FileDiffInfo | None,
    start_line: int | None,
    line: int | None,
) -> tuple[int | None, int] | None:
    """Validates a candidate inline comment anchor against GitHub's diff-line rules.

    Returns:
      - ``(start_line, line)`` when both lines are valid right-side lines in the SAME hunk
        and ``start_line < line``.
      - ``(None, line)`` when only ``line`` is valid (or ``start_line`` is invalid/cross-hunk).
      - ``None`` when the file is removed/unknown or ``line`` does not exist in any diff hunk.
    """
    if file_info is None or file_info.status == "removed":
        return None
    if not isinstance(line, int) or line <= 0 or line not in file_info.valid_lines:
        return None

    if isinstance(start_line, int) and 0 < start_line < line:
        hunk_start = file_info.line_to_hunk.get(start_line)
        hunk_end = file_info.line_to_hunk.get(line)
        if hunk_start is not None and hunk_start == hunk_end:
            return (start_line, line)
    return (None, line)


def read_safe_repo_file_context(
    repo_root: pathlib.Path,
    rel_path: str,
    max_bytes: int,
    hunks: list[DiffHunk],
) -> str | None:
    """Safely reads UTF-8 source context for a changed file inside `repo_root`.

    Refuses symlinks and path traversal outside `repo_root`. If the file exceeds `max_bytes`,
    returns numbered windows (+/- 60 lines) around every diff hunk instead of truncating blindly.
    """
    if not rel_path or rel_path.startswith("/") or ".." in pathlib.PurePosixPath(rel_path).parts:
        return None

    root_resolved = repo_root.resolve()
    candidate = root_resolved.joinpath(*pathlib.PurePosixPath(rel_path).parts)
    if not candidate.exists() or candidate.is_symlink() or not candidate.is_file():
        return None

    resolved = candidate.resolve()
    if root_resolved not in resolved.parents:
        return None

    raw = resolved.read_bytes()
    if b"\x00" in raw:
        return None
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        return None

    lines = text.splitlines()
    if len(raw) <= max_bytes:
        return "\n".join(f"{idx}: {ln}" for idx, ln in enumerate(lines, start=1))

    return _slice_context_windows(lines, hunks, max_bytes)


def _slice_context_windows(
    lines: list[str],
    hunks: list[DiffHunk],
    max_bytes: int,
    pad: int = 35,
) -> str:
    """Extracts merged numbered line windows around diff hunks within `max_bytes`."""
    total = len(lines)
    if not hunks:
        out_lines: list[str] = []
        used = 0
        for idx, ln in enumerate(lines[:300], start=1):
            entry = f"{idx}: {ln}"
            entry_bytes = len(entry.encode("utf-8")) + 1
            if used + entry_bytes > max_bytes and out_lines:
                break
            out_lines.append(entry)
            used += entry_bytes
        return "\n".join(out_lines)

    raw_ranges = [
        (max(1, h.start_line - pad), min(total, h.end_line + pad)) for h in hunks
    ]
    raw_ranges.sort()
    merged: list[tuple[int, int]] = []
    for lo, hi in raw_ranges:
        if merged and lo <= merged[-1][1] + 5:
            merged[-1] = (merged[-1][0], max(merged[-1][1], hi))
        else:
            merged.append((lo, hi))

    parts: list[str] = []
    budget = max_bytes
    for lo, hi in merged:
        header = f"--- lines {lo}-{hi} of {total} ---\n"
        body = "\n".join(f"{i}: {lines[i - 1]}" for i in range(lo, hi + 1)) + "\n"
        chunk = header + body
        chunk_bytes = len(chunk.encode("utf-8"))
        if chunk_bytes > budget and parts:
            parts.append("... (remaining file context omitted due to size budget)")
            break
        parts.append(chunk)
        budget -= chunk_bytes
    return "\n".join(parts)
