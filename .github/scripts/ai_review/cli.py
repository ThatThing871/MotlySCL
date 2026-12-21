# SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
# SPDX-License-Identifier: GPL-3.0-only
"""CLI orchestrator for CodeRabbit-style two-pass GitHub PR reviews."""

from __future__ import annotations

import argparse
import concurrent.futures
import os
import pathlib
import sys
import time

from . import (
    DEFAULT_BASE_URL,
    DEFAULT_CONCURRENCY,
    DEFAULT_MAX_CHUNK_BYTES,
    DEFAULT_MAX_FILE_CONTEXT_BYTES,
    DEFAULT_REASONING_EFFORT,
    DEFAULT_REVIEWER_MAX_TOKENS,
    DEFAULT_REVIEWER_MODEL,
    DEFAULT_SOCKET_TIMEOUT_SECS,
    DEFAULT_VERIFIER_MAX_TOKENS,
    DEFAULT_VERIFIER_MODEL,
    GITHUB_SUMMARY_MAX_BYTES,
    MAX_INLINE_COMMENTS_PER_REVIEW,
    REPORT_FILENAME,
)
from .diff_parser import (
    FileDiffInfo,
    annotate_patch_with_line_numbers,
    build_file_diff_info,
    should_skip_review_file,
    validate_inline_anchor,
)
from .github_api import GitHubApiError, GitHubClient
from .llm_client import extract_json_object, stream_chat_completion, validate_https_base_url
from .prompts import (
    build_file_review_blocks,
    build_reviewer_messages,
    build_verifier_messages,
    pack_review_chunks,
)
from .renderer import (
    SEVERITY_ORDER,
    compute_finding_fingerprint,
    extract_existing_fingerprints,
    find_sticky_summary_comment,
    normalize_severity,
    render_inline_comment_body,
    render_review_body,
    render_walkthrough_comment,
)


def log(msg: str) -> None:
    print(msg, flush=True)


def parse_bool_env(name: str, default: bool) -> bool:
    raw = os.environ.get(name, "").strip().lower()
    if not raw:
        return default
    return raw in ("1", "true", "yes", "on")


def apply_verifier_decisions(
    candidates: list[dict[str, object]],
    decisions_payload: dict[str, object] | None,
) -> tuple[list[dict[str, object]], int]:
    """Filters candidate findings according to Pass 2 adversarial verifier decisions."""
    if not candidates or not isinstance(decisions_payload, dict):
        return candidates, 0

    raw_decisions = decisions_payload.get("decisions")
    if not isinstance(raw_decisions, list):
        return candidates, 0

    by_id: dict[int, dict[str, object]] = {}
    for item in raw_decisions:
        if isinstance(item, dict) and isinstance(item.get("id"), int):
            by_id[int(item["id"])] = item

    kept: list[dict[str, object]] = []
    dropped = 0
    for idx, cand in enumerate(candidates):
        decision = by_id.get(idx)
        if decision is None:
            kept.append(cand)
            continue
        verdict = str(decision.get("verdict") or "keep").strip().lower()
        if verdict == "drop":
            dropped += 1
            continue
        updated = dict(cand)
        if verdict == "downgrade" and decision.get("severity"):
            updated["severity"] = normalize_severity(decision["severity"])
        kept.append(updated)
    return kept, dropped


def _collect_review_files(
    gh: GitHubClient,
    pr_number: int,
    head_sha: str,
    last_sha: str | None,
    force_full: bool,
) -> tuple[list[FileDiffInfo], dict[str, FileDiffInfo], str]:
    """Returns `(files_to_review, full_pr_anchor_map, review_mode)`.

    Always loads the full PR file list for GitHub inline-anchor validation (preventing HTTP 422
    when an incremental commit reverts a line that no longer exists in the PR diff), while sending
    only the incremental commit diff to the LLM on subsequent pushes.
    """
    raw_pr_files = gh.list_pull_files(pr_number)
    full_pr_files = [
        build_file_diff_info(f)
        for f in raw_pr_files
        if isinstance(f, dict) and f.get("filename")
    ]
    anchor_map = {f.path: f for f in full_pr_files}

    if last_sha and not force_full and last_sha != head_sha:
        cmp_data = gh.compare_commits(last_sha, head_sha)
        if cmp_data and str(cmp_data.get("status") or "") in ("ahead", "identical"):
            raw_files = cmp_data.get("files")
            if isinstance(raw_files, list) and raw_files:
                inc_files = [
                    build_file_diff_info(f)
                    for f in raw_files
                    if isinstance(f, dict) and f.get("filename")
                ]
                return inc_files, anchor_map, f"incremental {last_sha[:7]}..{head_sha[:7]}"

    return full_pr_files, anchor_map, "full PR"


def _normalize_chunk_result(parsed: dict[str, object] | None) -> tuple[str, list[dict[str, str]], list[dict[str, object]]]:
    """Normalizes a Pass 1 JSON chunk response into summary, file summaries, and candidate findings."""
    if not isinstance(parsed, dict):
        return "", [], []

    summary = str(parsed.get("walkthrough_summary") or "").strip()
    file_summaries: list[dict[str, str]] = []
    raw_fs = parsed.get("file_summaries")
    if isinstance(raw_fs, list):
        for entry in raw_fs:
            if isinstance(entry, dict) and entry.get("path"):
                file_summaries.append(
                    {
                        "path": str(entry["path"]).strip(),
                        "change": str(entry.get("change") or "").strip(),
                    }
                )

    candidates: list[dict[str, object]] = []
    raw_arch = parsed.get("architecture_findings")
    if isinstance(raw_arch, list):
        for item in raw_arch:
            if not isinstance(item, dict) or not item.get("title"):
                continue
            files = item.get("files") if isinstance(item.get("files"), list) else []
            candidates.append(
                {
                    "kind": "architecture",
                    "severity": normalize_severity(item.get("severity")),
                    "title": str(item["title"]).strip(),
                    "body": str(item.get("body") or "").strip(),
                    "files": [str(f).strip() for f in files if str(f).strip()],
                }
            )

    raw_inline = parsed.get("inline_comments")
    if isinstance(raw_inline, list):
        for item in raw_inline:
            if not isinstance(item, dict) or not item.get("path") or not item.get("title"):
                continue
            line_val = item.get("line")
            start_val = item.get("start_line")
            sugg_val = item.get("suggestion")
            candidates.append(
                {
                    "kind": "inline",
                    "severity": normalize_severity(item.get("severity")),
                    "category": str(item.get("category") or "Correctness").strip(),
                    "path": str(item["path"]).strip(),
                    "start_line": int(start_val) if isinstance(start_val, int) else None,
                    "line": int(line_val) if isinstance(line_val, int) else None,
                    "title": str(item["title"]).strip(),
                    "body": str(item.get("body") or "").strip(),
                    "suggestion": str(sugg_val) if isinstance(sugg_val, str) and sugg_val.strip() else None,
                }
            )

    return summary, file_summaries, candidates


def _extract_cfg_module_headers(source_root: pathlib.Path, rel_path: str) -> str:
    """Extracts top-level `#[cfg(...)]` + `mod ` lines so Pass 2 never misreads OS-gated modules."""
    if not rel_path.endswith(".rs"):
        return ""
    candidate = (source_root / rel_path).resolve()
    if not candidate.is_file() or candidate.is_symlink() or source_root not in candidate.parents:
        return ""
    try:
        lines = candidate.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return ""
    out: list[str] = []
    for idx, ln in enumerate(lines, start=1):
        stripped = ln.strip()
        if stripped.startswith("#[cfg") or stripped.startswith("mod ") or stripped.startswith("pub mod "):
            out.append(f"{idx}: {ln}")
    if not out:
        return ""
    return "--- MODULE / CFG GATES ---\n" + "\n".join(out[:80]) + "\n"


def _build_verifier_diff_excerpts(
    candidates: list[dict[str, object]],
    file_map: dict[str, FileDiffInfo],
    source_root: pathlib.Path,
    max_bytes: int = 120_000,
) -> str:
    """Collects annotated diffs + Rust #[cfg]/mod gates for files referenced by Pass 1 candidates."""
    referenced_paths: list[str] = []
    seen: set[str] = set()
    for item in candidates:
        paths_to_add: list[str] = []
        if isinstance(item.get("path"), str):
            paths_to_add.append(str(item["path"]))
        if isinstance(item.get("files"), list):
            paths_to_add.extend(str(p) for p in item["files"])
        for p in paths_to_add:
            if p in file_map and p not in seen:
                seen.add(p)
                referenced_paths.append(p)

    parts: list[str] = []
    used = 0
    for path in referenced_paths:
        f_info = file_map[path]
        cfg_hdr = _extract_cfg_module_headers(source_root, path)
        block = (
            f"=== FILE: {path} ===\n"
            f"{cfg_hdr}"
            f"{annotate_patch_with_line_numbers(f_info.patch)}\n"
            f"=== END FILE ===\n\n"
        )
        bsize = len(block.encode("utf-8"))
        if used + bsize > max_bytes and parts:
            break
        parts.append(block)
        used += bsize
    return "".join(parts)


def _partition_verified_findings(
    verified: list[dict[str, object]],
    file_map: dict[str, FileDiffInfo],
    existing_fps: set[str],
) -> tuple[
    list[dict[str, object]],
    list[dict[str, object]],
    list[dict[str, object]],
    list[dict[str, object]],
    int,
]:
    """Separates findings into valid GitHub inline payloads, outside-diff, and architecture lists."""
    sorted_items = sorted(
        verified,
        key=lambda x: (SEVERITY_ORDER.get(normalize_severity(x.get("severity")), 2), str(x.get("path") or "")),
    )

    arch_findings: list[dict[str, object]] = []
    outside_diff: list[dict[str, object]] = []
    inline_payloads: list[dict[str, object]] = []
    posted_inline_meta: list[dict[str, object]] = []
    skipped_dups = 0
    seen_this_run: set[str] = set()

    for item in sorted_items:
        if item.get("kind") == "architecture":
            arch_findings.append(item)
            continue

        path = str(item.get("path") or "")
        title = str(item.get("title") or "")
        body = str(item.get("body") or "")
        start_line = item.get("start_line") if isinstance(item.get("start_line"), int) else None
        line = item.get("line") if isinstance(item.get("line"), int) else None

        anchor = validate_inline_anchor(file_map.get(path), start_line, line)
        if anchor is None:
            outside_diff.append(item)
            continue

        valid_start, valid_line = anchor
        fp = compute_finding_fingerprint(path, valid_line, title, body)
        if fp in existing_fps or fp in seen_this_run:
            skipped_dups += 1
            continue
        seen_this_run.add(fp)

        if len(inline_payloads) >= MAX_INLINE_COMMENTS_PER_REVIEW:
            outside_diff.append(item)
            continue

        comment_payload: dict[str, object] = {
            "path": path,
            "line": valid_line,
            "side": "RIGHT",
            "body": render_inline_comment_body(item, fp),
        }
        if valid_start is not None:
            comment_payload["start_line"] = valid_start
            comment_payload["start_side"] = "RIGHT"

        inline_payloads.append(comment_payload)
        posted_inline_meta.append(
            {**item, "start_line": valid_start, "line": valid_line}
        )

    return inline_payloads, posted_inline_meta, outside_diff, arch_findings, skipped_dups


def _count_severities(items: list[dict[str, object]]) -> dict[str, int]:
    counts = {"critical": 0, "major": 0, "minor": 0}
    for item in items:
        sev = normalize_severity(item.get("severity"))
        counts[sev] = counts.get(sev, 0) + 1
    return counts


def _write_outputs(walkthrough_md: str, review_md: str, repo_root: pathlib.Path) -> None:
    combined = f"{walkthrough_md}\n\n---\n\n{review_md}\n"
    (repo_root / REPORT_FILENAME).write_text(combined, encoding="utf-8")

    summary_path = os.environ.get("GITHUB_STEP_SUMMARY", "").strip()
    if not summary_path:
        return
    encoded = combined.encode("utf-8")
    if len(encoded) > GITHUB_SUMMARY_MAX_BYTES:
        trimmed = encoded[:GITHUB_SUMMARY_MAX_BYTES].decode("utf-8", errors="ignore")
        out = trimmed + "\n\n---\n> Truncated for GitHub Step Summary limit.\n"
    else:
        out = combined
    with open(summary_path, "a", encoding="utf-8") as fh:
        fh.write(out)


def _review_single_bundle(
    base_url: str,
    api_key: str,
    model: str,
    pr_number: int,
    pr_title: str,
    pr_body: str,
    review_mode: str,
    chunk_idx: int,
    total_chunks: int,
    chunk_files: list[str],
    bundle: str,
    max_tokens: int,
    timeout_secs: int,
    reasoning_effort: str,
    label: str,
) -> tuple[str, list[dict[str, str]], list[dict[str, object]], bool, str | None]:
    msgs = build_reviewer_messages(
        pr_number=pr_number,
        pr_title=pr_title,
        pr_body=pr_body,
        review_mode=review_mode,
        chunk_idx=chunk_idx,
        total_chunks=total_chunks,
        chunk_files=chunk_files,
        bundle=bundle,
    )
    resp = stream_chat_completion(
        base_url=base_url,
        api_key=api_key,
        model=model,
        messages=msgs,
        max_tokens=max_tokens,
        socket_timeout_secs=timeout_secs,
        label=label,
        reasoning_effort=reasoning_effort,
        log_fn=log,
    )
    log(
        f"{label} Completed in {resp.elapsed_secs:.1f}s "
        f"(finish_reason={resp.finish_reason}, chars={len(resp.content):,})."
    )
    if resp.truncated_in_reasoning:
        return "", [], [], True, f"{label} exhausted max_tokens inside reasoning"

    parsed = extract_json_object(resp.content)
    if parsed is None:
        return "", [], [], False, f"{label} returned non-JSON output"
    summary, f_sums, cands = _normalize_chunk_result(parsed)
    return summary, f_sums, cands, False, None


def _run_pass1_chunks(
    chunks: list[dict[str, object]],
    file_block_map: dict[str, str],
    base_url: str,
    api_key: str,
    model: str,
    pr_number: int,
    pr_title: str,
    pr_body: str,
    review_mode: str,
    max_tokens: int,
    timeout_secs: int,
    reasoning_effort: str,
    concurrency: int,
) -> tuple[list[str], list[dict[str, str]], list[dict[str, object]], list[str]]:
    """Runs Pass 1 reviewer across diff chunks concurrently (with split / low-effort retry)."""
    total = len(chunks)
    workers = max(1, min(concurrency, total))

    def review_one(
        idx: int,
        ch: dict[str, object],
    ) -> tuple[int, list[str], list[dict[str, str]], list[dict[str, object]], list[str]]:
        raw_files = ch["files"]
        ch_bundle = ch["bundle"]
        if not isinstance(raw_files, list) or not isinstance(ch_bundle, str):
            return idx, [], [], [], []
        ch_files = [str(f) for f in raw_files]
        label = f"[Pass 1 · chunk {idx}/{total}]"
        log(f"{label} Reviewing {len(ch_files)} file(s) with {model} (effort={reasoning_effort})...")
        try:
            summary, f_sums, cands, truncated, warn = _review_single_bundle(
                base_url, api_key, model, pr_number, pr_title, pr_body, review_mode,
                idx, total, ch_files, ch_bundle, max_tokens, timeout_secs, reasoning_effort, label,
            )
            if truncated and len(ch_files) > 1:
                mid = len(ch_files) // 2
                halves = (ch_files[:mid], ch_files[mid:])
                log(f"{label} Truncated in reasoning; splitting into 2 parallel sub-chunks ({mid} + {len(ch_files) - mid})...")

                def run_sub(sub_i: int, sub_files: list[str]):
                    sub_bundle = "".join(file_block_map.get(p, "") for p in sub_files)
                    return _review_single_bundle(
                        base_url, api_key, model, pr_number, pr_title, pr_body, review_mode,
                        idx, total, sub_files, sub_bundle, max_tokens, timeout_secs, "low",
                        f"[Pass 1 · chunk {idx}.{sub_i}/{total}]",
                    )

                with concurrent.futures.ThreadPoolExecutor(max_workers=2) as sub_pool:
                    f1 = sub_pool.submit(run_sub, 1, halves[0])
                    f2 = sub_pool.submit(run_sub, 2, halves[1])
                    sub_results = [f1.result(), f2.result()]

                sub_sums: list[str] = []
                sub_fs: list[dict[str, str]] = []
                sub_cands: list[dict[str, object]] = []
                sub_warns: list[str] = []
                for s_sum, s_fs, s_cands, _, s_warn in sub_results:
                    if s_sum:
                        sub_sums.append(s_sum)
                    sub_fs.extend(s_fs)
                    sub_cands.extend(s_cands)
                    if s_warn:
                        sub_warns.append(s_warn)
                return idx, sub_sums, sub_fs, sub_cands, sub_warns

            if truncated and reasoning_effort != "low":
                log(f"{label} Single-file chunk truncated; retrying with reasoning_effort=low...")
                summary, f_sums, cands, _, warn = _review_single_bundle(
                    base_url, api_key, model, pr_number, pr_title, pr_body, review_mode,
                    idx, total, ch_files, ch_bundle, max_tokens, timeout_secs, "low",
                    f"{label} [retry-low]",
                )

            return idx, ([summary] if summary else []), f_sums, cands, ([warn] if warn else [])
        except RuntimeError as exc:
            log(f"{label} ERROR: {exc}")
            return idx, [], [], [], [str(exc)]

    ordered_results: dict[
        int, tuple[list[str], list[dict[str, str]], list[dict[str, object]], list[str]]
    ] = {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futs = [pool.submit(review_one, idx, ch) for idx, ch in enumerate(chunks, start=1)]
        for fut in concurrent.futures.as_completed(futs):
            idx, sums, f_sums, cands, warns = fut.result()
            ordered_results[idx] = (sums, f_sums, cands, warns)

    summaries: list[str] = []
    all_file_summaries: list[dict[str, str]] = []
    all_candidates: list[dict[str, object]] = []
    all_warnings: list[str] = []
    for idx in sorted(ordered_results):
        sums, f_sums, cands, warns = ordered_results[idx]
        summaries.extend(sums)
        all_file_summaries.extend(f_sums)
        all_candidates.extend(cands)
        all_warnings.extend(warns)
    return summaries, all_file_summaries, all_candidates, all_warnings


def _run_pass2_verifier(
    candidates: list[dict[str, object]],
    file_map: dict[str, FileDiffInfo],
    source_root: pathlib.Path,
    base_url: str,
    api_key: str,
    verifier_model: str,
    max_tokens: int,
    timeout_secs: int,
) -> tuple[list[dict[str, object]], int, str]:
    """Runs Pass 2 adversarial verifier (GLM 5.3 Flash); falls back gracefully on errors."""
    if not candidates:
        return [], 0, "no candidates"

    excerpts = _build_verifier_diff_excerpts(candidates, file_map, source_root)
    msgs = build_verifier_messages(candidates, excerpts)
    label = "[Pass 2 · verifier]"
    log(f"{label} Verifying {len(candidates)} candidate finding(s) with {verifier_model}...")
    try:
        resp = stream_chat_completion(
            base_url=base_url,
            api_key=api_key,
            model=verifier_model,
            messages=msgs,
            max_tokens=max_tokens,
            socket_timeout_secs=timeout_secs,
            label=label,
            reasoning_effort="low",
            log_fn=log,
        )
        log(
            f"{label} Completed in {resp.elapsed_secs:.1f}s "
            f"(finish_reason={resp.finish_reason}, chars={len(resp.content):,})."
        )
        parsed = extract_json_object(resp.content)
        if parsed is None:
            log(f"{label} Could not parse verifier JSON; retaining Pass 1 findings.")
            return candidates, 0, "parse-fallback"
        kept, dropped = apply_verifier_decisions(candidates, parsed)
        return kept, dropped, "verified"
    except RuntimeError as exc:
        log(f"{label} Verifier failed ({exc}); retaining Pass 1 findings.")
        return candidates, 0, "error-fallback"


def _post_review_with_422_fallback(
    gh: GitHubClient,
    pr_number: int,
    head_sha: str,
    review_body: str,
    inline_payloads: list[dict[str, object]],
    posted_inline_meta: list[dict[str, object]],
    fallback_body_builder: object,
) -> None:
    """Posts PR review with inline comments; downgrades gracefully if GitHub returns HTTP 422."""
    try:
        gh.create_pull_review(pr_number, head_sha, review_body, inline_payloads)
    except GitHubApiError as exc:
        if exc.status != 422 or not inline_payloads:
            raise
        log(
            f"GitHub rejected inline anchor(s) with HTTP 422 ({exc.api_message[:200]}); "
            f"downgrading {len(inline_payloads)} inline finding(s) into review body..."
        )
        fallback_body = fallback_body_builder(posted_inline_meta)  # type: ignore[operator]
        gh.create_pull_review(pr_number, head_sha, fallback_body, [])


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="CodeRabbit-style two-pass AI PR reviewer.")
    parser.add_argument("--dry-run", action="store_true", help="Do not post comments/reviews to GitHub.")
    parser.add_argument("--pr-number", type=int, default=0, help="Override PR_NUMBER env var.")
    args = parser.parse_args(argv)

    api_key = os.environ.get("DEPLOY_API_KEY", "").strip()
    gh_token = os.environ.get("GITHUB_TOKEN", "").strip()
    repo = os.environ.get("GITHUB_REPOSITORY", "").strip()
    pr_number = args.pr_number or int(os.environ.get("PR_NUMBER", "0").strip() or "0")

    if not api_key:
        log("DEPLOY_API_KEY secret is not configured; skipping AI PR review cleanly.")
        return 0
    if not gh_token or not repo or pr_number <= 0:
        print("ERROR: GITHUB_TOKEN, GITHUB_REPOSITORY, and valid PR_NUMBER are required.", file=sys.stderr)
        return 1

    base_url = os.environ.get("REVIEW_BASE_URL", DEFAULT_BASE_URL).strip() or DEFAULT_BASE_URL
    reviewer_model = os.environ.get("REVIEWER_MODEL", DEFAULT_REVIEWER_MODEL).strip() or DEFAULT_REVIEWER_MODEL
    enable_verifier = parse_bool_env("ENABLE_VERIFIER", True)
    verifier_model = (
        (os.environ.get("VERIFIER_MODEL", DEFAULT_VERIFIER_MODEL).strip() or DEFAULT_VERIFIER_MODEL)
        if enable_verifier
        else None
    )
    force_full = parse_bool_env("FORCE_FULL_REVIEW", False)
    dry_run = args.dry_run or parse_bool_env("REVIEW_DRY_RUN", False)
    raw_effort = os.environ.get("REVIEW_REASONING_EFFORT", DEFAULT_REASONING_EFFORT).strip().lower()
    reasoning_effort = raw_effort if raw_effort in ("low", "medium", "high") else DEFAULT_REASONING_EFFORT

    try:
        validate_https_base_url(base_url)
    except ValueError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1

    started = time.monotonic()
    gh = GitHubClient(token=gh_token, repo=repo)
    pr = gh.get_pull_request(pr_number)

    head_info = pr.get("head") if isinstance(pr.get("head"), dict) else {}
    base_info = pr.get("base") if isinstance(pr.get("base"), dict) else {}
    head_repo = head_info.get("repo") if isinstance(head_info.get("repo"), dict) else {}
    base_repo = base_info.get("repo") if isinstance(base_info.get("repo"), dict) else {}
    head_full = str(head_repo.get("full_name") or "")
    base_full = str(base_repo.get("full_name") or repo)
    if head_full and head_full.lower() != base_full.lower():
        log(f"Skipping fork PR #{pr_number} ({head_full} != {base_full}) for secret safety.")
        return 0

    head_sha = str(head_info.get("sha") or "").strip()
    pr_title = str(pr.get("title") or "").strip()
    pr_body = str(pr.get("body") or "")

    issue_comments = gh.list_issue_comments(pr_number)
    sticky_id, prev_state = find_sticky_summary_comment(issue_comments)
    last_sha = str(prev_state.get("last_sha") or "").strip() or None
    prev_commits_raw = prev_state.get("reviewed_commits")
    reviewed_commits = [str(c) for c in prev_commits_raw] if isinstance(prev_commits_raw, list) else []

    if last_sha == head_sha and not force_full:
        log(f"Commit {head_sha[:10]} already reviewed; skipping duplicate run.")
        return 0

    all_changed, anchor_map, review_mode = _collect_review_files(
        gh, pr_number, head_sha, last_sha, force_full
    )
    reviewable = [f for f in all_changed if not should_skip_review_file(f.path)]
    if not reviewable:
        log("No reviewable source files changed (only lockfiles/assets); skipping review.")
        return 0

    cwd_root = pathlib.Path.cwd().resolve()
    custom_root = os.environ.get("REVIEW_REPO_ROOT", "").strip()
    source_root = (
        (cwd_root / custom_root).resolve() if custom_root else cwd_root
    )
    blocks = build_file_review_blocks(reviewable, source_root, DEFAULT_MAX_FILE_CONTEXT_BYTES)
    file_block_map = {f_info.path: block for f_info, block, _ in blocks}
    chunks = pack_review_chunks(blocks, DEFAULT_MAX_CHUNK_BYTES)
    log(
        f"PR #{pr_number} ({review_mode}, head={head_sha[:10]}): "
        f"{len(reviewable)} reviewable file(s) packed into {len(chunks)} chunk(s)."
    )

    summaries, file_summaries, candidates, chunk_warnings = _run_pass1_chunks(
        chunks=chunks,
        file_block_map=file_block_map,
        base_url=base_url,
        api_key=api_key,
        model=reviewer_model,
        pr_number=pr_number,
        pr_title=pr_title,
        pr_body=pr_body,
        review_mode=review_mode,
        max_tokens=DEFAULT_REVIEWER_MAX_TOKENS,
        timeout_secs=DEFAULT_SOCKET_TIMEOUT_SECS,
        reasoning_effort=reasoning_effort,
        concurrency=DEFAULT_CONCURRENCY,
    )

    review_file_map = {f.path: f for f in reviewable}
    if verifier_model:
        verified, dropped_count, verifier_status = _run_pass2_verifier(
            candidates=candidates,
            file_map=review_file_map,
            source_root=source_root,
            base_url=base_url,
            api_key=api_key,
            verifier_model=verifier_model,
            max_tokens=DEFAULT_VERIFIER_MAX_TOKENS,
            timeout_secs=DEFAULT_SOCKET_TIMEOUT_SECS,
        )
    else:
        verified, dropped_count, verifier_status = candidates, 0, "disabled"

    existing_fps = extract_existing_fingerprints(gh.list_review_comments(pr_number))
    inline_payloads, posted_inline_meta, outside_diff, arch_findings, skipped_dups = (
        _partition_verified_findings(verified, anchor_map, existing_fps)
    )

    all_active = posted_inline_meta + outside_diff + arch_findings
    counts = _count_severities(all_active)
    if head_sha and head_sha not in reviewed_commits:
        reviewed_commits.append(head_sha)

    elapsed = time.monotonic() - started
    walkthrough_summary = (
        "\n".join(f"- {s}" for s in summaries) if len(summaries) > 1 else (summaries[0] if summaries else "")
    )
    walkthrough_md = render_walkthrough_comment(
        pr_number=pr_number,
        head_sha=head_sha,
        review_mode=review_mode,
        reviewer_model=reviewer_model,
        verifier_model=verifier_model,
        walkthrough_summary=walkthrough_summary,
        file_summaries=file_summaries,
        counts=counts,
        reviewed_commits=reviewed_commits,
        elapsed_secs=elapsed,
    )

    def build_review_md(extra_outside: list[dict[str, object]], inline_count: int) -> str:
        return render_review_body(
            head_sha=head_sha,
            review_mode=review_mode,
            reviewer_model=reviewer_model,
            verifier_model=verifier_model,
            verifier_status=verifier_status,
            inline_posted_count=inline_count,
            skipped_duplicate_count=skipped_dups,
            outside_diff_findings=outside_diff + extra_outside,
            arch_findings=arch_findings,
            posted_inline_findings=[] if extra_outside else posted_inline_meta,
            counts=counts,
            dropped_by_verifier=dropped_count,
            chunk_warnings=chunk_warnings,
        )

    review_md = build_review_md([], len(inline_payloads))
    _write_outputs(walkthrough_md, review_md, cwd_root)

    if dry_run:
        log(
            f"[DRY-RUN] Would upsert walkthrough + post review with {len(inline_payloads)} inline "
            f"comment(s), {len(outside_diff)} outside-diff, {len(arch_findings)} arch findings "
            f"(verifier filtered {dropped_count}). Output saved to {REPORT_FILENAME}."
        )
        return 0

    gh.upsert_issue_comment(pr_number, walkthrough_md, existing_comment_id=sticky_id)
    _post_review_with_422_fallback(
        gh=gh,
        pr_number=pr_number,
        head_sha=head_sha,
        review_body=review_md,
        inline_payloads=inline_payloads,
        posted_inline_meta=posted_inline_meta,
        fallback_body_builder=lambda downgraded: build_review_md(downgraded, 0),
    )
    log(
        f"Posted CodeRabbit-style review on PR #{pr_number} in {elapsed:.1f}s: "
        f"{len(inline_payloads)} inline, {len(outside_diff)} outside-diff, "
        f"{len(arch_findings)} architecture findings (filtered {dropped_count})."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
