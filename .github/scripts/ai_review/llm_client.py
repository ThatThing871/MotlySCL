# SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
# SPDX-License-Identifier: GPL-3.0-only
"""HTTPS-only OpenAI-compatible SSE streaming client with robust JSON extraction."""

from __future__ import annotations

from dataclasses import dataclass
import http.client
import json
import ssl
import time
import urllib.parse

from . import ALLOWED_API_HOSTS, PROGRESS_INTERVAL_SECS

RETRYABLE_STATUS_CODES = frozenset({429, 502, 503, 504})


@dataclass(frozen=True)
class ParsedEndpoint:
    """Validated HTTPS endpoint components."""

    host: str
    base_path: str


@dataclass(frozen=True)
class LlmResponse:
    """Result returned from a streaming chat completion request."""

    content: str
    reasoning: str
    finish_reason: str
    elapsed_secs: float
    truncated_in_reasoning: bool = False
    usage: dict[str, object] | None = None


def validate_https_base_url(
    raw_url: str,
    allowed_hosts: frozenset[str] = ALLOWED_API_HOSTS,
) -> ParsedEndpoint:
    """Strictly validates that `raw_url` is an allowlisted HTTPS endpoint with no SSRF vectors."""
    url = raw_url.strip().rstrip("/")
    if not url or any(ch.isspace() for ch in url):
        raise ValueError("Base URL must be a non-empty HTTPS URL without whitespace.")

    parsed = urllib.parse.urlparse(url)
    host = (parsed.hostname or "").lower()
    if (
        parsed.scheme != "https"
        or not parsed.netloc
        or parsed.username
        or parsed.password
        or parsed.port is not None
        or parsed.query
        or parsed.fragment
    ):
        raise ValueError(
            "Base URL must be a clean https:// URL without credentials, query, or custom port."
        )
    if host not in allowed_hosts:
        allowed = ", ".join(sorted(allowed_hosts))
        raise ValueError(f"Base URL host '{host}' is not in the allowlist ({allowed}).")

    base_path = parsed.path.rstrip("/")
    return ParsedEndpoint(host=host, base_path=base_path)


def parse_sse_lines(
    raw_lines: object,
    label: str,
    started: float,
    log_fn: object = None,
) -> LlmResponse:
    """Consumes OpenAI-compatible SSE `data:` lines into a structured LlmResponse."""
    content_parts: list[str] = []
    reasoning_parts: list[str] = []
    finish_reason = "unknown"
    usage: dict[str, object] = {}
    first_token_logged = False
    last_progress = started
    content_chars = 0
    reasoning_chars = 0

    for raw in raw_lines:  # type: ignore[attr-defined]
        line = (
            raw.decode("utf-8", errors="replace") if isinstance(raw, (bytes, bytearray)) else str(raw)
        ).strip()
        if not line or line.startswith(":") or not line.startswith("data:"):
            continue
        data_str = line[5:].strip()
        if data_str == "[DONE]":
            break
        try:
            event = json.loads(data_str)
        except json.JSONDecodeError:
            continue
        if not isinstance(event, dict):
            continue
        if isinstance(event.get("error"), dict):
            err_msg = event["error"].get("message") or str(event["error"])
            raise RuntimeError(f"{label} API stream error: {err_msg}")
        if isinstance(event.get("usage"), dict):
            usage = event["usage"]

        choices = event.get("choices")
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
            if not first_token_logged and callable(log_fn):
                first_token_logged = True
                log_fn(f"  {label} first output token after {time.monotonic() - started:.1f}s")

        r_piece = delta.get("reasoning_content") or delta.get("reasoning")
        if isinstance(r_piece, str) and r_piece:
            reasoning_parts.append(r_piece)
            reasoning_chars += len(r_piece)

        now = time.monotonic()
        if callable(log_fn) and now - last_progress >= PROGRESS_INTERVAL_SECS:
            log_fn(
                f"  {label} streaming... output={content_chars:,} chars, "
                f"reasoning={reasoning_chars:,} chars ({now - started:.1f}s)"
            )
            last_progress = now

    content = "".join(content_parts).strip()
    reasoning = "".join(reasoning_parts).strip()
    elapsed = time.monotonic() - started
    return LlmResponse(
        content=content,
        reasoning=reasoning,
        finish_reason=finish_reason,
        elapsed_secs=elapsed,
        truncated_in_reasoning=(not content and bool(reasoning)),
        usage=usage or None,
    )


def _parse_json_body(raw_bytes: bytes, started: float) -> LlmResponse:
    """Parses a non-streaming OpenAI chat completion JSON payload."""
    parsed = json.loads(raw_bytes.decode("utf-8", errors="replace"))
    choices = parsed.get("choices") or []
    first = choices[0] if choices and isinstance(choices[0], dict) else {}
    msg = first.get("message") if isinstance(first.get("message"), dict) else {}
    content = str(msg.get("content") or "").strip()
    reasoning = str(msg.get("reasoning_content") or msg.get("reasoning") or "").strip()
    usage = parsed.get("usage") if isinstance(parsed.get("usage"), dict) else None
    return LlmResponse(
        content=content,
        reasoning=reasoning,
        finish_reason=str(first.get("finish_reason") or "unknown"),
        elapsed_secs=time.monotonic() - started,
        truncated_in_reasoning=(not content and bool(reasoning)),
        usage=usage,
    )


def _iter_response_lines(resp: http.client.HTTPResponse):
    """Yields lines from an HTTPResponse until EOF without buffering the entire stream."""
    while True:
        line = resp.readline()
        if not line:
            break
        yield line


def stream_chat_completion(
    base_url: str,
    api_key: str,
    model: str,
    messages: list[dict[str, str]],
    max_tokens: int,
    socket_timeout_secs: int,
    label: str,
    temperature: float = 0.1,
    reasoning_effort: str | None = None,
    log_fn: object = None,
    max_attempts: int = 2,
) -> LlmResponse:
    """Sends a streaming HTTPS chat completion request to an allowlisted OpenAI-compatible host."""
    endpoint = validate_https_base_url(base_url)
    path = f"{endpoint.base_path}/chat/completions"
    body_obj: dict[str, object] = {
        "model": model,
        "temperature": temperature,
        "max_tokens": max_tokens,
        "stream": True,
        "messages": messages,
    }
    if reasoning_effort in ("low", "medium", "high"):
        body_obj["reasoning_effort"] = reasoning_effort
    payload = json.dumps(body_obj).encode("utf-8")
    headers = {
        "Host": endpoint.host,
        "Authorization": f"Bearer {api_key}",
        "Content-Type": "application/json",
        "Accept": "text/event-stream, application/json",
        "User-Agent": "MotlySCL-AI-PR-Reviewer/1.0",
    }

    last_error = "unknown error"
    ssl_ctx = ssl.create_default_context()

    for attempt in range(1, max_attempts + 1):
        started = time.monotonic()
        conn = http.client.HTTPSConnection(
            endpoint.host,
            timeout=socket_timeout_secs,
            context=ssl_ctx,
        )
        try:
            conn.request("POST", path, body=payload, headers=headers)
            resp = conn.getresponse()
            if resp.status != 200:
                snippet = resp.read(600).decode("utf-8", errors="replace").strip()
                last_error = f"{label} HTTP {resp.status} ({resp.reason}): {snippet}"
                if resp.status in RETRYABLE_STATUS_CODES and attempt < max_attempts:
                    time.sleep(2.0 * attempt)
                    continue
                raise RuntimeError(last_error)

            ctype = (resp.getheader("Content-Type") or "").lower()
            if "application/json" in ctype and "text/event-stream" not in ctype:
                return _parse_json_body(resp.read(), started)
            return parse_sse_lines(_iter_response_lines(resp), label, started, log_fn=log_fn)
        except (OSError, http.client.HTTPException, json.JSONDecodeError) as exc:
            last_error = f"{label} network/parse/timeout error: {exc}"
            if attempt < max_attempts:
                time.sleep(2.0 * attempt)
                continue
            raise RuntimeError(last_error) from None
        finally:
            conn.close()

    raise RuntimeError(last_error)


def _iter_fenced_blocks(text: str):
    """Linear-time fence extractor avoiding regex catastrophic backtracking (Sonar S8786)."""
    cursor = 0
    while True:
        start = text.find("```", cursor)
        if start < 0:
            break
        nl = text.find("\n", start + 3)
        if nl < 0:
            break
        end = text.find("\n```", nl + 1)
        if end < 0:
            break
        yield text[nl + 1 : end]
        cursor = end + 4


def extract_json_object(text: str) -> dict[str, object] | None:
    """Extracts the first valid JSON object from raw LLM text or Markdown code fences."""
    cleaned = text.strip()
    if not cleaned:
        return None

    try:
        direct = json.loads(cleaned)
        if isinstance(direct, dict):
            return direct
    except json.JSONDecodeError:
        pass

    for block in _iter_fenced_blocks(cleaned):
        candidate = block.strip()
        try:
            parsed = json.loads(candidate)
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            continue

    decoder = json.JSONDecoder()
    idx = 0
    while True:
        brace = cleaned.find("{", idx)
        if brace < 0:
            return None
        try:
            parsed, _ = decoder.raw_decode(cleaned[brace:])
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            pass
        idx = brace + 1
