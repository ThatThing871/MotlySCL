#!/usr/bin/env python3
"""Streaming, chunked AI deep audit runner for MotlySCL (manual workflow_dispatch only).

Zero external dependencies: uses only Python 3 standard library modules.
Reads DEPLOY_API_KEY from the environment without ever printing or logging it.
"""

from __future__ import annotations

import concurrent.futures
import json
import os
import pathlib
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

DEFAULT_MODEL = "deepseek-ai/deepseek-v4.1-flash-1214"
DEFAULT_BASE_URL = "https://api-sf1.deploy.com/api/v1"
ALLOWED_BASE_URL_HOSTS = frozenset({"api-sf1.deploy.com"})
DEFAULT_FOCUS = "full-security-and-logic"
DEFAULT_SCOPE = "core-security"
DEFAULT_CHUNK_BYTES = 160_000  # ~156 KiB (~38K tokens) balanced for parallel throughput
DEFAULT_MAX_TOKENS = 24000
DEFAULT_SOCKET_TIMEOUT_SECS = 150
DEFAULT_CONCURRENCY = 5
PROGRESS_INTERVAL_SECS = 15.0
REPORT_FILENAME = "ai-audit-report.md"
GITHUB_SUMMARY_MAX_BYTES = 950_000

VALID_SCOPES = ("core-security", "full-repo")

FOCUS_DIRECTIVES = {
    "full-security-and-logic": (
        "Perform a deep audit covering: (1) Security vulnerabilities "
        "(SSRF, URL/scheme/redirect validation, credential/token storage & zeroization, "
        "IPC/LAN relay auth, command/path injection, CI/CD supply-chain risks), "
        "(2) Memory safety & unsafe/FFI hazards (Win32, macOS objc2, OpenGL/glutin, mmap, "
        "drop order, lifetime/aliasing UB), (3) Concurrency & async correctness (mutex lock "
        "order / AB-BA deadlocks, cancel-safety inside tokio::select!, stale generation races, "
        "channel leaks), and (4) High-impact logic bugs & resource leaks (FD/socket/thread/GPU "
        "texture/memory leaks, decoder panics, error-handling flaws)."
    ),
    "security-only": (
        "Perform a strictly security-focused audit covering: SSRF & redirect handling, "
        "OAuth/token/session handling & secret storage (DPAPI, Secret Service, ChaCha20-Poly1305), "
        "LAN relay & Cast/DLNA exposure, Discord IPC framing, TLS/HTTPS enforcement, "
        "atomic private file writes, parser/decoder untrusted input bounds, unsafe/FFI memory "
        "corruption vectors, and GitHub Actions CI/CD supply-chain / injection / permission risks."
    ),
    "memory-and-concurrency": (
        "Perform a deep memory-safety, concurrency, and resource-lifecycle audit covering: "
        "all unsafe/FFI blocks (Win32, objc2, OpenGL/egui_glow, font_mmap), drop ordering, "
        "audio mutex lock ordering (AB-BA deadlocks), cancel-safety of futures polled in "
        "tokio::select!, generation-counter races, event-loop wake/sleep/occlusion bugs, "
        "and GPU/heap/FD/task/socket resource leaks."
    ),
}

SYSTEM_PROMPT = """\
You are a principal Rust security researcher, systems architect, and CI/CD auditor.
You are auditing the MotlySCL native Rust desktop SoundCloud client and its GitHub Actions workflows.

STRICT RULES:
1. High-signal findings ONLY. Zero generic advice, zero filler, zero praise, zero speculative "might be worth checking" fluff.
2. Every finding MUST be grounded in exact code present in the provided files. Cite the exact relative file path and line numbers (`path:start-end`).
3. Do NOT fabricate files, functions, line numbers, or vulnerabilities. If no real issues exist in this chunk, state "No high-signal issues found in this chunk." and stop.
4. Respect intentional design invariants:
   - `panic = "unwind"` is intentional for `catch_unwind` decoder recovery.
   - macOS intentionally avoids login Keychain (uses `local:v1:` ChaCha20-Poly1305 with `0600` `secrets.key`).
   - Discord IPC `"nonce"` is a JSON-RPC correlation ID, not a cryptographic nonce.
5. Group findings by severity: `Critical`, `High`, `Medium`, `Low`.
6. For each finding provide:
   - **Title & Severity**
   - **Location**: exact `path:line` (and symbol name)
   - **Root Cause & Exploit / Failure Scenario**: concrete trace through the code
   - **Concrete Fix**: exact code or workflow change required
7. Keep internal chain-of-thought ultra-brief (<25% of token budget): NEVER narrate line-by-line "Fine" checks or repeat field lists. Reserve the vast majority of output tokens for the final structured markdown report and ALWAYS finish cleanly with a compact prioritized summary table (`Severity | Location | Summary`) before hitting the token limit.
"""


def log(msg: str) -> None:
    print(msg, flush=True)


def validate_https_base_url(raw: str) -> str:
    url = raw.strip().rstrip("/")
    parsed = urllib.parse.urlparse(url)
    host = (parsed.hostname or "").lower()
    if (
        parsed.scheme != "https"
        or not parsed.netloc
        or parsed.username
        or parsed.password
        or parsed.port is not None
    ):
        raise ValueError(
            "AUDIT_BASE_URL must be a valid https:// URL without embedded credentials or custom port."
        )
    if host not in ALLOWED_BASE_URL_HOSTS:
        raise ValueError(
            f"AUDIT_BASE_URL host '{host}' is not in the allowlist ({', '.join(sorted(ALLOWED_BASE_URL_HOSTS))})."
        )
    if any(ch.isspace() for ch in url):
        raise ValueError("AUDIT_BASE_URL must not contain whitespace.")
    return url


def file_priority(rel_posix: str) -> tuple[int, str]:
    """Group related subsystems together so each chunk keeps coherent context."""
    if rel_posix.startswith(".github/workflows/"):
        return (0, rel_posix)
    if rel_posix in ("desktop/Cargo.toml", "desktop/build.rs"):
        return (1, rel_posix)
    if rel_posix.startswith("desktop/src/api/"):
        return (2, rel_posix)
    if rel_posix.startswith("desktop/src/platform/"):
        return (3, rel_posix)
    if rel_posix.startswith(("desktop/src/cast/", "desktop/src/presence/")):
        return (4, rel_posix)
    if rel_posix.startswith("desktop/src/audio/"):
        return (5, rel_posix)
    if rel_posix.startswith("desktop/src/artwork/"):
        return (6, rel_posix)
    if rel_posix.startswith("desktop/src/ui/"):
        return (8, rel_posix)
    if rel_posix.startswith("desktop/src/i18n/"):
        return (9, rel_posix)
    return (7, rel_posix)


def collect_file_entries(
    repo_root: pathlib.Path,
    scope: str,
) -> tuple[list[tuple[str, str, int]], list[str]]:
    """Collect UTF-8 source files as (rel_path, formatted_block, block_bytes)."""
    candidates: list[pathlib.Path] = []
    seen: set[pathlib.Path] = set()

    def add_path(path: pathlib.Path) -> None:
        if not path.is_file() or path.is_symlink():
            return
        resolved = path.resolve()
        if repo_root not in resolved.parents and resolved != repo_root:
            return
        if resolved in seen:
            return
        seen.add(resolved)
        candidates.append(resolved)

    for p in sorted((repo_root / "desktop" / "src").rglob("*.rs")):
        add_path(p)
    for rel in ("desktop/build.rs", "desktop/Cargo.toml"):
        add_path(repo_root / rel)
    for p in sorted((repo_root / ".github" / "workflows").glob("*.yml")):
        add_path(p)

    candidates.sort(key=lambda p: file_priority(p.relative_to(repo_root).as_posix()))

    entries: list[tuple[str, str, int]] = []
    skipped: list[str] = []

    for path in candidates:
        rel = path.relative_to(repo_root).as_posix()
        if scope == "core-security" and rel.startswith(("desktop/src/ui/", "desktop/src/i18n/")):
            continue

        raw = path.read_bytes()
        if b"\x00" in raw:
            skipped.append(f"{rel} (binary)")
            continue
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            skipped.append(f"{rel} (non-UTF-8)")
            continue

        lines = text.splitlines()
        numbered = "\n".join(f"{idx}: {line}" for idx, line in enumerate(lines, start=1))
        block = (
            f"=== FILE: {rel} ({len(lines)} lines, {len(raw)} bytes) ===\n"
            f"{numbered}\n"
            f"=== END FILE: {rel} ===\n\n"
        )
        entries.append((rel, block, len(block.encode("utf-8"))))

    return entries, skipped


def build_chunks(
    entries: list[tuple[str, str, int]],
    max_chunk_bytes: int,
) -> list[dict[str, object]]:
    """Pack source blocks into sequential chunks up to max_chunk_bytes each."""
    chunks: list[dict[str, object]] = []
    cur_files: list[str] = []
    cur_parts: list[str] = []
    cur_bytes = 0

    for rel, block, bsize in entries:
        if cur_files and cur_bytes + bsize > max_chunk_bytes:
            chunks.append(
                {
                    "files": cur_files,
                    "bundle": "".join(cur_parts),
                    "bytes": cur_bytes,
                }
            )
            cur_files = []
            cur_parts = []
            cur_bytes = 0
        cur_files.append(rel)
        cur_parts.append(block)
        cur_bytes += bsize

    if cur_files:
        chunks.append(
            {
                "files": cur_files,
                "bundle": "".join(cur_parts),
                "bytes": cur_bytes,
            }
        )

    return chunks


def parse_sse_stream(
    resp: urllib.response.addinfourl,
    chunk_label: str,
    started: float,
) -> tuple[str, dict[str, object]]:
    """Read an OpenAI-compatible SSE stream chunk-by-chunk (with JSON fallback)."""
    content_type = (resp.headers.get("Content-Type") or "").lower()
    if "application/json" in content_type and "text/event-stream" not in content_type:
        raw = resp.read().decode("utf-8", errors="replace")
        parsed = json.loads(raw)
        choices = parsed.get("choices") or []
        first = choices[0] if choices and isinstance(choices[0], dict) else {}
        msg = first.get("message") if isinstance(first.get("message"), dict) else {}
        text = (msg.get("content") or "").strip()
        if not text:
            raise RuntimeError("API returned empty non-streaming message content.")
        return text, {
            "finish_reason": first.get("finish_reason", "unknown"),
            "usage": parsed.get("usage") if isinstance(parsed.get("usage"), dict) else {},
        }

    content_parts: list[str] = []
    reasoning_parts: list[str] = []
    finish_reason = "unknown"
    usage: dict[str, object] = {}
    content_chars = 0
    reasoning_chars = 0
    first_token_logged = False
    last_progress = started

    for raw_line in resp:
        line = raw_line.decode("utf-8", errors="replace").strip()
        if not line or line.startswith(":"):
            continue
        if not line.startswith("data:"):
            continue

        data_str = line[5:].strip()
        if data_str == "[DONE]":
            break

        try:
            event = json.loads(data_str)
        except json.JSONDecodeError:
            continue

        if isinstance(event, dict) and isinstance(event.get("error"), dict):
            err_msg = event["error"].get("message") or str(event["error"])
            raise RuntimeError(f"API stream error: {err_msg}")

        if isinstance(event, dict) and isinstance(event.get("usage"), dict):
            usage = event["usage"]

        choices = event.get("choices") if isinstance(event, dict) else None
        if not isinstance(choices, list) or not choices:
            continue
        choice = choices[0] if isinstance(choices[0], dict) else {}
        if choice.get("finish_reason"):
            finish_reason = str(choice["finish_reason"])

        delta = choice.get("delta") if isinstance(choice.get("delta"), dict) else {}
        piece = delta.get("content")
        if isinstance(piece, str) and piece:
            content_parts.append(piece)
            content_chars += len(piece)
            if not first_token_logged:
                first_token_logged = True
                log(f"  {chunk_label} first output token received after {time.monotonic() - started:.1f}s")

        r_piece = delta.get("reasoning_content") or delta.get("reasoning")
        if isinstance(r_piece, str) and r_piece:
            reasoning_parts.append(r_piece)
            reasoning_chars += len(r_piece)

        now = time.monotonic()
        if now - last_progress >= PROGRESS_INTERVAL_SECS:
            log(
                f"  {chunk_label} streaming... output={content_chars:,} chars"
                + (f", reasoning={reasoning_chars:,} chars" if reasoning_chars else "")
                + f" ({now - started:.1f}s elapsed)"
            )
            last_progress = now

    text = "".join(content_parts).strip()
    output_kind = "report"
    if not text and reasoning_parts:
        output_kind = "truncated-reasoning"
        raw_reasoning = "".join(reasoning_parts).strip()
        text = (
            "> [!WARNING]\n"
            f"> Model exhausted `max_tokens` inside internal reasoning (`finish_reason={finish_reason}`, "
            f"`content=0 chars`, `reasoning={len(raw_reasoning):,} chars`) before emitting a final structured report.\n\n"
            "<details><summary>Truncated reasoning excerpt (last 4,000 chars)</summary>\n\n"
            "```text\n"
            + raw_reasoning[-4000:]
            + "\n```\n\n</details>"
        )
    if not text:
        raise RuntimeError("SSE stream completed with empty content.")

    return text, {
        "finish_reason": finish_reason,
        "output_kind": output_kind,
        "content_chars": content_chars,
        "reasoning_chars": reasoning_chars,
        "usage": usage,
    }


def request_chunk_audit(
    base_url: str,
    api_key: str,
    model: str,
    focus: str,
    scope: str,
    chunk_idx: int,
    total_chunks: int,
    chunk_files: list[str],
    bundle: str,
    bundle_bytes: int,
    max_tokens: int,
    socket_timeout_secs: int,
) -> tuple[str, dict[str, object], float]:
    focus_text = FOCUS_DIRECTIVES.get(focus, FOCUS_DIRECTIVES[DEFAULT_FOCUS])
    file_list = "\n".join(f"- `{f}`" for f in chunk_files)
    user_prompt = (
        f"Audit scope: `{scope}` · Focus: `{focus}` · Chunk `{chunk_idx}/{total_chunks}`\n"
        f"{focus_text}\n\n"
        f"Files in this chunk ({len(chunk_files)} files, {bundle_bytes / 1024:.1f} KB):\n"
        f"{file_list}\n\n"
        f"Analyze ONLY the files provided below (1-based line numbers). "
        f"Do not assume issues in files outside this chunk.\n\n"
        f"{bundle}"
    )

    payload = {
        "model": model,
        "temperature": 0.1,
        "max_tokens": max_tokens,
        "stream": True,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": user_prompt},
        ],
    }
    body = json.dumps(payload).encode("utf-8")
    endpoint = f"{base_url}/chat/completions"
    chunk_label = f"[chunk {chunk_idx}/{total_chunks}]"

    log(
        f"{chunk_label} Sending streaming request: {len(chunk_files)} files, "
        f"{bundle_bytes / 1024:.1f} KB source, {len(body) / 1024:.1f} KB JSON payload "
        f"(max_tokens={max_tokens}, socket_timeout={socket_timeout_secs}s)..."
    )

    req = urllib.request.Request(
        endpoint,
        data=body,
        method="POST",
        headers={
            "Authorization": f"Bearer {api_key}",
            "Content-Type": "application/json",
            "Accept": "text/event-stream, application/json",
            "User-Agent": "MotlySCL-AI-Deep-Audit/1.1",
        },
    )

    started = time.monotonic()
    try:
        with urllib.request.urlopen(req, timeout=socket_timeout_secs) as resp:
            content, meta = parse_sse_stream(resp, chunk_label, started)
    except urllib.error.HTTPError as exc:
        err_snippet = ""
        try:
            err_snippet = exc.read().decode("utf-8", errors="replace")[:500].strip()
        except Exception:
            err_snippet = ""
        raise RuntimeError(
            f"{chunk_label} API HTTP {exc.code} ({exc.reason})."
            + (f" Response snippet: {err_snippet}" if err_snippet else "")
        ) from None
    except urllib.error.URLError as exc:
        raise RuntimeError(f"{chunk_label} API network/timeout error: {exc.reason}") from None
    except TimeoutError:
        raise RuntimeError(
            f"{chunk_label} API socket read timed out after {socket_timeout_secs}s of inactivity."
        ) from None

    elapsed = time.monotonic() - started
    log(
        f"{chunk_label} Completed in {elapsed:.1f}s "
        f"(output={len(content):,} chars, finish_reason={meta.get('finish_reason')})."
    )
    return content, meta, elapsed


def format_report(
    results: list[dict[str, object]],
    model: str,
    focus: str,
    scope: str,
    total_files: int,
    total_bytes: int,
    skipped: list[str],
    total_elapsed: float,
) -> str:
    sha = os.environ.get("GITHUB_SHA", "local")[:12]
    ref = os.environ.get("GITHUB_REF_NAME", "local")

    lines = [
        "# MotlySCL AI Deep Audit Report",
        "",
        f"- **Ref / Commit:** `{ref}` (`{sha}`)",
        f"- **Model:** `{model}`",
        f"- **Scope:** `{scope}` · **Focus:** `{focus}`",
        f"- **Files Audited:** `{total_files}` (`{total_bytes / 1024:.1f} KB` across `{len(results)}` streaming chunk(s))",
        f"- **Total Duration:** `{total_elapsed:.1f}s`",
        "",
        "## Chunk Execution Summary",
        "",
        "| Chunk | Files | Size (KB) | Duration | Finish Reason | Output Kind | Output Chars |",
        "| :--- | ---: | ---: | ---: | :--- | :--- | ---: |",
    ]
    for r in results:
        lines.append(
            f"| {r['index']}/{len(results)} | {len(r['files'])} | {r['bytes'] / 1024:.1f} | "
            f"{r['elapsed']:.1f}s | `{r['finish_reason']}` | `{r.get('output_kind', 'report')}` | {len(r['content']):,} |"
        )
    lines.append("")

    if skipped:
        lines.append("<details><summary>Skipped non-text files</summary>\n")
        for item in skipped:
            lines.append(f"- `{item}`")
        lines.append("\n</details>\n")

    for r in results:
        lines.append("---\n")
        if len(results) > 1:
            lines.append(
                f"## Chunk {r['index']}/{len(results)} "
                f"({len(r['files'])} files, {r['bytes'] / 1024:.1f} KB)\n"
            )
            lines.append("<details><summary>Files in this chunk</summary>\n")
            for f in r["files"]:
                lines.append(f"- `{f}`")
            lines.append("\n</details>\n")
        lines.append(str(r["content"]))
        lines.append("")

    return "\n".join(lines)


def write_step_summary(report: str) -> None:
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY", "").strip()
    if not summary_path:
        return
    encoded = report.encode("utf-8")
    if len(encoded) > GITHUB_SUMMARY_MAX_BYTES:
        trimmed = encoded[:GITHUB_SUMMARY_MAX_BYTES].decode("utf-8", errors="ignore")
        out = (
            trimmed
            + "\n\n---\n> Output truncated for GitHub Step Summary limit. "
            + f"Download the full `{REPORT_FILENAME}` workflow artifact.\n"
        )
    else:
        out = report
    with open(summary_path, "a", encoding="utf-8") as fh:
        fh.write(out)


def main() -> int:
    api_key = os.environ.get("DEPLOY_API_KEY", "").strip()
    if not api_key:
        print(
            "ERROR: DEPLOY_API_KEY environment variable is missing or empty. "
            "Configure repository secret DEPLOY_API_KEY before running this workflow.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    model = os.environ.get("AUDIT_MODEL", DEFAULT_MODEL).strip() or DEFAULT_MODEL
    raw_base_url = os.environ.get("AUDIT_BASE_URL", DEFAULT_BASE_URL).strip() or DEFAULT_BASE_URL
    focus = os.environ.get("AUDIT_FOCUS", DEFAULT_FOCUS).strip() or DEFAULT_FOCUS
    scope = os.environ.get("AUDIT_SCOPE", DEFAULT_SCOPE).strip() or DEFAULT_SCOPE

    if focus not in FOCUS_DIRECTIVES:
        print(
            f"ERROR: Unsupported AUDIT_FOCUS '{focus}'. Allowed: {', '.join(FOCUS_DIRECTIVES)}",
            file=sys.stderr,
            flush=True,
        )
        return 1
    if scope not in VALID_SCOPES:
        print(
            f"ERROR: Unsupported AUDIT_SCOPE '{scope}'. Allowed: {', '.join(VALID_SCOPES)}",
            file=sys.stderr,
            flush=True,
        )
        return 1

    try:
        base_url = validate_https_base_url(raw_base_url)
    except ValueError as exc:
        print(f"ERROR: {exc}", file=sys.stderr, flush=True)
        return 1

    try:
        max_chunk_bytes = int(os.environ.get("AUDIT_CHUNK_BYTES", str(DEFAULT_CHUNK_BYTES)))
        max_tokens = int(os.environ.get("AUDIT_MAX_TOKENS", str(DEFAULT_MAX_TOKENS)))
        socket_timeout = int(
            os.environ.get("AUDIT_TIMEOUT_SECS", str(DEFAULT_SOCKET_TIMEOUT_SECS))
        )
        concurrency = max(
            1, min(8, int(os.environ.get("AUDIT_CONCURRENCY", str(DEFAULT_CONCURRENCY))))
        )
    except ValueError:
        print(
            "ERROR: AUDIT_CHUNK_BYTES, AUDIT_MAX_TOKENS, AUDIT_TIMEOUT_SECS, and AUDIT_CONCURRENCY must be integers.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    repo_root = pathlib.Path.cwd().resolve()
    log(f"Collecting source files (scope={scope}, focus={focus}, model={model})...")
    entries, skipped = collect_file_entries(repo_root, scope)
    if not entries:
        print("ERROR: No source files matched audit patterns.", file=sys.stderr, flush=True)
        return 1

    chunks = build_chunks(entries, max_chunk_bytes)
    total_files = len(entries)
    total_bytes = sum(e[2] for e in entries)
    workers = min(concurrency, len(chunks))
    log(
        f"Collected {total_files} files ({total_bytes / 1024:.1f} KB with line numbers), "
        f"packed into {len(chunks)} chunk(s) (max {max_chunk_bytes / 1024:.0f} KB/chunk, "
        f"concurrency={workers})."
    )

    overall_start = time.monotonic()
    file_map = {rel: (block, bsize) for rel, block, bsize in entries}
    report_path = repo_root / REPORT_FILENAME
    results_by_idx: dict[int, dict[str, object]] = {}
    write_lock = threading.Lock()
    failed_chunks = 0

    def persist_incremental() -> None:
        ordered = [results_by_idx[i] for i in sorted(results_by_idx)]
        partial = format_report(
            results=ordered,
            model=model,
            focus=focus,
            scope=scope,
            total_files=total_files,
            total_bytes=total_bytes,
            skipped=skipped,
            total_elapsed=time.monotonic() - overall_start,
        )
        report_path.write_text(partial, encoding="utf-8")

    def run_one_chunk(idx: int, ch: dict[str, object]) -> tuple[dict[str, object], bool]:
        ch_files = ch["files"]
        ch_bundle = ch["bundle"]
        ch_bytes = ch["bytes"]
        assert isinstance(ch_files, list) and isinstance(ch_bundle, str) and isinstance(ch_bytes, int)

        try:
            content, meta, elapsed = request_chunk_audit(
                base_url=base_url,
                api_key=api_key,
                model=model,
                focus=focus,
                scope=scope,
                chunk_idx=idx,
                total_chunks=len(chunks),
                chunk_files=ch_files,
                bundle=ch_bundle,
                bundle_bytes=ch_bytes,
                max_tokens=max_tokens,
                socket_timeout_secs=socket_timeout,
            )
            # If a multi-file chunk exhausted tokens in reasoning_content, automatically split
            # it in half once (running both halves in parallel) so reasoning models finish cleanly.
            if meta.get("output_kind") == "truncated-reasoning" and len(ch_files) > 1:
                mid = len(ch_files) // 2
                halves = (ch_files[:mid], ch_files[mid:])
                log(
                    f"[chunk {idx}/{len(chunks)}] Truncated in reasoning; auto-splitting into "
                    f"2 parallel sub-chunks ({mid} + {len(ch_files) - mid} files)..."
                )

                def run_sub(sub_i: int, sub_files: list[str]) -> tuple[str, dict[str, object], float]:
                    sub_bundle = "".join(file_map[f][0] for f in sub_files)
                    sub_bytes = sum(file_map[f][1] for f in sub_files)
                    return request_chunk_audit(
                        base_url=base_url,
                        api_key=api_key,
                        model=model,
                        focus=focus,
                        scope=scope,
                        chunk_idx=idx,
                        total_chunks=len(chunks),
                        chunk_files=sub_files,
                        bundle=sub_bundle,
                        bundle_bytes=sub_bytes,
                        max_tokens=max_tokens,
                        socket_timeout_secs=socket_timeout,
                    )

                with concurrent.futures.ThreadPoolExecutor(max_workers=2) as sub_pool:
                    f1 = sub_pool.submit(run_sub, 1, halves[0])
                    f2 = sub_pool.submit(run_sub, 2, halves[1])
                    sc1, sm1, se1 = f1.result()
                    sc2, sm2, se2 = f2.result()

                sub_parts = [
                    f"### Sub-chunk {idx}.1 ({len(halves[0])} files)\n\n{sc1}",
                    f"### Sub-chunk {idx}.2 ({len(halves[1])} files)\n\n{sc2}",
                ]
                sub_kinds = [str(sm1.get("output_kind", "report")), str(sm2.get("output_kind", "report"))]
                sub_reasons = [str(sm1.get("finish_reason", "unknown")), str(sm2.get("finish_reason", "unknown"))]
                content = "\n\n".join(sub_parts)
                elapsed = elapsed + max(se1, se2)
                meta = {
                    "finish_reason": "+".join(sub_reasons),
                    "output_kind": (
                        "report (auto-split)"
                        if all(k == "report" for k in sub_kinds)
                        else "partial-split"
                    ),
                }
            return (
                {
                    "index": idx,
                    "files": ch_files,
                    "bytes": ch_bytes,
                    "elapsed": elapsed,
                    "finish_reason": meta.get("finish_reason", "unknown"),
                    "output_kind": meta.get("output_kind", "report"),
                    "content": content,
                },
                False,
            )
        except RuntimeError as exc:
            print(f"ERROR: {exc}", file=sys.stderr, flush=True)
            return (
                {
                    "index": idx,
                    "files": ch_files,
                    "bytes": ch_bytes,
                    "elapsed": 0.0,
                    "finish_reason": "error",
                    "output_kind": "error",
                    "content": f"> **Chunk audit failed:** {exc}",
                },
                True,
            )

    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        future_map = {
            pool.submit(run_one_chunk, idx, ch): idx
            for idx, ch in enumerate(chunks, start=1)
        }
        for fut in concurrent.futures.as_completed(future_map):
            res, failed = fut.result()
            if failed:
                failed_chunks += 1
            with write_lock:
                results_by_idx[int(res["index"])] = res
                persist_incremental()

    results = [results_by_idx[i] for i in range(1, len(chunks) + 1)]
    total_elapsed = time.monotonic() - overall_start
    report = format_report(
        results=results,
        model=model,
        focus=focus,
        scope=scope,
        total_files=total_files,
        total_bytes=total_bytes,
        skipped=skipped,
        total_elapsed=total_elapsed,
    )

    report_path.write_text(report, encoding="utf-8")
    write_step_summary(report)
    log(
        f"Audit finished in {total_elapsed:.1f}s "
        f"({len(chunks) - failed_chunks}/{len(chunks)} chunks succeeded). "
        f"Report written to {REPORT_FILENAME}."
    )

    return 1 if failed_chunks > 0 else 0


if __name__ == "__main__":
    sys.exit(main())
