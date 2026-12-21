# SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
# SPDX-License-Identifier: GPL-3.0-only
"""HTTPS-only GitHub REST API client for PR metadata, diffs, sticky comments, and reviews."""

from __future__ import annotations

import http.client
import json
import ssl
import urllib.parse

GITHUB_API_HOST = "api.github.com"
API_VERSION = "2022-11-28"


class GitHubApiError(RuntimeError):
    """Structured error raised on non-2xx responses from api.github.com."""

    def __init__(self, status: int, path: str, message: str) -> None:
        super().__init__(f"GitHub API HTTP {status} on {path}: {message}")
        self.status = status
        self.path = path
        self.api_message = message


class GitHubClient:
    """Minimal zero-dependency HTTPS client locked strictly to api.github.com."""

    def __init__(self, token: str, repo: str, timeout_secs: int = 30) -> None:
        parts = [p for p in repo.split("/") if p]
        if len(parts) != 2 or repo.count("/") != 1:
            raise ValueError(f"Repository must be in 'owner/name' form, got: {repo!r}")
        owner, name = parts
        self.owner = urllib.parse.quote(owner, safe="")
        self.name = urllib.parse.quote(name, safe="")
        self.repo = f"{owner}/{name}"
        self._token = token
        self._timeout = timeout_secs
        self._ssl_ctx = ssl.create_default_context()

    def _request(
        self,
        method: str,
        path: str,
        payload: dict[str, object] | None = None,
    ) -> object:
        body = json.dumps(payload).encode("utf-8") if payload is not None else None
        headers = {
            "Host": GITHUB_API_HOST,
            "Authorization": f"Bearer {self._token}",
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": API_VERSION,
            "User-Agent": "MotlySCL-AI-PR-Reviewer/1.0",
        }
        if body is not None:
            headers["Content-Type"] = "application/json"

        conn = http.client.HTTPSConnection(
            GITHUB_API_HOST,
            timeout=self._timeout,
            context=self._ssl_ctx,
        )
        try:
            conn.request(method, path, body=body, headers=headers)
            resp = conn.getresponse()
            raw = resp.read()
            if resp.status < 200 or resp.status >= 300:
                snippet = raw.decode("utf-8", errors="replace")[:500].strip()
                raise GitHubApiError(resp.status, path, snippet)
            if not raw:
                return {}
            return json.loads(raw.decode("utf-8", errors="replace"))
        finally:
            conn.close()

    def _paginate(self, base_path: str, max_pages: int = 10) -> list[dict[str, object]]:
        items: list[dict[str, object]] = []
        sep = "&" if "?" in base_path else "?"
        for page in range(1, max_pages + 1):
            data = self._request("GET", f"{base_path}{sep}per_page=100&page={page}")
            if not isinstance(data, list) or not data:
                break
            items.extend(x for x in data if isinstance(x, dict))
            if len(data) < 100:
                break
        return items

    def get_pull_request(self, pr_number: int) -> dict[str, object]:
        data = self._request("GET", f"/repos/{self.owner}/{self.name}/pulls/{pr_number}")
        if not isinstance(data, dict):
            raise RuntimeError("Unexpected PR metadata payload from GitHub API.")
        return data

    def list_pull_files(self, pr_number: int) -> list[dict[str, object]]:
        return self._paginate(f"/repos/{self.owner}/{self.name}/pulls/{pr_number}/files")

    def compare_commits(self, base_sha: str, head_sha: str) -> dict[str, object] | None:
        """Fetches incremental commit diff; returns None if history diverged or base is gone."""
        b = urllib.parse.quote(base_sha, safe="")
        h = urllib.parse.quote(head_sha, safe="")
        try:
            data = self._request("GET", f"/repos/{self.owner}/{self.name}/compare/{b}...{h}")
        except GitHubApiError:
            return None
        return data if isinstance(data, dict) else None

    def list_issue_comments(self, pr_number: int) -> list[dict[str, object]]:
        return self._paginate(f"/repos/{self.owner}/{self.name}/issues/{pr_number}/comments")

    def list_review_comments(self, pr_number: int) -> list[dict[str, object]]:
        return self._paginate(f"/repos/{self.owner}/{self.name}/pulls/{pr_number}/comments")

    def upsert_issue_comment(
        self,
        pr_number: int,
        body: str,
        existing_comment_id: int | None = None,
    ) -> dict[str, object]:
        if existing_comment_id is not None:
            path = f"/repos/{self.owner}/{self.name}/issues/comments/{existing_comment_id}"
            data = self._request("PATCH", path, {"body": body})
        else:
            path = f"/repos/{self.owner}/{self.name}/issues/{pr_number}/comments"
            data = self._request("POST", path, {"body": body})
        return data if isinstance(data, dict) else {}

    def create_pull_review(
        self,
        pr_number: int,
        commit_id: str,
        body: str,
        comments: list[dict[str, object]],
    ) -> dict[str, object]:
        """Posts a non-blocking COMMENT review with anchored inline comments."""
        payload: dict[str, object] = {
            "commit_id": commit_id,
            "event": "COMMENT",
            "body": body,
        }
        if comments:
            payload["comments"] = comments
        path = f"/repos/{self.owner}/{self.name}/pulls/{pr_number}/reviews"
        data = self._request("POST", path, payload)
        return data if isinstance(data, dict) else {}
