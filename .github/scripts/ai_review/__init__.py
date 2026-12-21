# SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
# SPDX-License-Identifier: GPL-3.0-only
"""CodeRabbit-style two-pass AI PR reviewer for MotlySCL (Python stdlib only)."""

from __future__ import annotations

DEFAULT_REVIEWER_MODEL = "deepseek-ai/deepseek-v4.1-flash-1214"
DEFAULT_VERIFIER_MODEL = "zai-org/glm-5.3-flash"
DEFAULT_BASE_URL = "https://api-sf1.deploy.com/api/v1"
ALLOWED_API_HOSTS = frozenset({"api-sf1.deploy.com"})

SUMMARY_MARKER = "<!-- motly-ai-review:summary -->"
STATE_PREFIX = "<!-- motly-ai-review:state "
STATE_SUFFIX = " -->"
FINGERPRINT_PREFIX = "<!-- motly-ai-review:fp:"
FINGERPRINT_SUFFIX = " -->"

DEFAULT_MAX_CHUNK_BYTES = 45_000
DEFAULT_MAX_FILE_CONTEXT_BYTES = 24_000
DEFAULT_REVIEWER_MAX_TOKENS = 32_000
DEFAULT_VERIFIER_MAX_TOKENS = 16_000
DEFAULT_REASONING_EFFORT = "low"
DEFAULT_SOCKET_TIMEOUT_SECS = 150
DEFAULT_CONCURRENCY = 5
MAX_INLINE_COMMENTS_PER_REVIEW = 25
PROGRESS_INTERVAL_SECS = 15.0
REPORT_FILENAME = "ai-pr-review.md"
GITHUB_SUMMARY_MAX_BYTES = 950_000
