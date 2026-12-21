# SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for the CodeRabbit-style two-pass AI PR reviewer."""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

SCRIPTS_DIR = pathlib.Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

from ai_review.cli import (
    _partition_verified_findings,
    _post_review_with_422_fallback,
    apply_verifier_decisions,
)
from ai_review.diff_parser import (
    annotate_patch_with_line_numbers,
    build_file_diff_info,
    parse_unified_patch,
    read_safe_repo_file_context,
    should_skip_review_file,
    validate_inline_anchor,
)
from ai_review.github_api import GitHubApiError
from ai_review.llm_client import extract_json_object, parse_sse_lines, validate_https_base_url
from ai_review.renderer import (
    compute_finding_fingerprint,
    extract_existing_fingerprints,
    find_sticky_summary_comment,
    render_inline_comment_body,
    render_review_body,
    render_walkthrough_comment,
)

SAMPLE_PATCH = """@@ -10,4 +10,5 @@ fn existing() {
     let a = 1;
-    let b = 2;
+    let b = 3;
+    let c = a + b;
     println!("{c}");
@@ -40,3 +41,4 @@ fn second() {
     let x = 10;
+    let y = x * 2;
     println!("{y}");
"""


class DiffParserTests(unittest.TestCase):
    def test_parse_multi_hunk_and_validate_same_vs_cross_hunk_anchors(self) -> None:
        hunks = parse_unified_patch(SAMPLE_PATCH)
        self.assertEqual(len(hunks), 2)
        self.assertEqual(hunks[0].start_line, 10)
        self.assertEqual(hunks[0].end_line, 13)
        self.assertEqual(hunks[1].start_line, 41)
        self.assertEqual(hunks[1].end_line, 43)

        info = build_file_diff_info(
            {
                "filename": "desktop/src/demo.rs",
                "status": "modified",
                "additions": 3,
                "deletions": 1,
                "patch": SAMPLE_PATCH,
            }
        )
        # Same-hunk multi-line anchor succeeds.
        self.assertEqual(validate_inline_anchor(info, 11, 12), (11, 12))
        # Cross-hunk start_line gracefully degrades to single-line anchor at `line`.
        self.assertEqual(validate_inline_anchor(info, 11, 42), (None, 42))
        # Line outside diff returns None (downgraded to review body).
        self.assertIsNone(validate_inline_anchor(info, 25, 26))
        self.assertIsNone(validate_inline_anchor(info, None, 999))

        annotated = annotate_patch_with_line_numbers(SAMPLE_PATCH)
        self.assertIn("   11 +    let b = 3;", annotated)
        self.assertIn("      -    let b = 2;", annotated)
        self.assertIn("   42 +    let y = x * 2;", annotated)

    def test_skip_lockfiles_and_binary_assets(self) -> None:
        self.assertTrue(should_skip_review_file("desktop/Cargo.lock"))
        self.assertTrue(should_skip_review_file("assets/logo.png"))
        self.assertTrue(should_skip_review_file("docs/assets/shot.webp"))
        self.assertFalse(should_skip_review_file("desktop/src/paths.rs"))
        self.assertFalse(should_skip_review_file(".github/workflows/ai-pr-review.yml"))

    def test_safe_repo_context_rejects_traversal_and_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            target = root / "desktop" / "src" / "a.rs"
            target.parent.mkdir(parents=True)
            target.write_text("fn a() {}\nfn b() {}\n", encoding="utf-8")

            outside = pathlib.Path(tempfile.mkdtemp())
            try:
                secret = outside / "secret.txt"
                secret.write_text("top-secret", encoding="utf-8")
                link = root / "desktop" / "src" / "link.rs"
                link.symlink_to(secret)

                ctx = read_safe_repo_file_context(root, "desktop/src/a.rs", 1024, [])
                self.assertIsNotNone(ctx)
                self.assertIn("1: fn a() {}", ctx or "")
                self.assertIsNone(read_safe_repo_file_context(root, "desktop/src/link.rs", 1024, []))
                self.assertIsNone(read_safe_repo_file_context(root, "../outside.txt", 1024, []))
            finally:
                for p in outside.iterdir():
                    p.unlink()
                outside.rmdir()


class LlmClientTests(unittest.TestCase):
    def test_validate_https_base_url_enforces_allowlist(self) -> None:
        ep = validate_https_base_url("https://api-sf1.deploy.com/api/v1/")
        self.assertEqual(ep.host, "api-sf1.deploy.com")
        self.assertEqual(ep.base_path, "/api/v1")

        for bad in (
            "http://api-sf1.deploy.com/api/v1",
            "https://evil.example.com/api/v1",
            "https://user:pass@api-sf1.deploy.com/api/v1",
            "https://api-sf1.deploy.com:8443/api/v1",
            "file:///etc/passwd",
        ):
            with self.assertRaises(ValueError):
                validate_https_base_url(bad)

    def test_extract_json_object_handles_fences_and_preamble(self) -> None:
        self.assertEqual(extract_json_object('{"a": 1}'), {"a": 1})
        fenced = 'Sure! Here is the review:\n```json\n{"walkthrough_summary": "ok", "inline_comments": []}\n```\n'
        self.assertEqual(
            extract_json_object(fenced),
            {"walkthrough_summary": "ok", "inline_comments": []},
        )
        embedded = 'Leading text {"decisions": [{"id": 0, "verdict": "keep"}]} trailing'
        self.assertEqual(
            extract_json_object(embedded),
            {"decisions": [{"id": 0, "verdict": "keep"}]},
        )
        self.assertIsNone(extract_json_object("no json here"))

    def test_parse_sse_lines_collects_content_and_detects_reasoning_truncation(self) -> None:
        lines = [
            b'data: {"choices":[{"delta":{"reasoning_content":"checking..."}}]}\n',
            b'data: {"choices":[{"delta":{"content":"{\\"walkthrough_summary\\": \\"ok\\"}"}}]}\n',
            b'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n',
            b"data: [DONE]\n",
        ]
        res = parse_sse_lines(lines, "test", 0.0)
        self.assertEqual(res.content, '{"walkthrough_summary": "ok"}')
        self.assertEqual(res.reasoning, "checking...")
        self.assertFalse(res.truncated_in_reasoning)

        trunc_lines = [
            b'data: {"choices":[{"delta":{"reasoning_content":"deep thoughts"}}]}\n',
            b'data: {"choices":[{"delta":{},"finish_reason":"length"}]}\n',
            b"data: [DONE]\n",
        ]
        trunc = parse_sse_lines(trunc_lines, "test", 0.0)
        self.assertTrue(trunc.truncated_in_reasoning)
        self.assertEqual(trunc.content, "")


class VerifierAndRendererTests(unittest.TestCase):
    def test_verifier_keep_downgrade_drop_and_fallback(self) -> None:
        candidates = [
            {"kind": "inline", "severity": "critical", "title": "real bug"},
            {"kind": "inline", "severity": "major", "title": "false positive"},
            {"kind": "architecture", "severity": "critical", "title": "overstated"},
        ]
        decisions = {
            "decisions": [
                {"id": 0, "verdict": "keep", "severity": "critical", "reason": "verified"},
                {"id": 1, "verdict": "drop", "severity": "minor", "reason": "already guarded"},
                {"id": 2, "verdict": "downgrade", "severity": "minor", "reason": "edge case"},
            ]
        }
        kept, dropped = apply_verifier_decisions(candidates, decisions)
        self.assertEqual(dropped, 1)
        self.assertEqual(len(kept), 2)
        self.assertEqual(kept[0]["title"], "real bug")
        self.assertEqual(kept[1]["severity"], "minor")

        # Malformed verifier payload keeps all Pass 1 candidates safely.
        kept_fb, dropped_fb = apply_verifier_decisions(candidates, None)
        self.assertEqual(len(kept_fb), 3)
        self.assertEqual(dropped_fb, 0)

    def test_sticky_state_roundtrip_and_dedup_partitioning(self) -> None:
        walkthrough = render_walkthrough_comment(
            pr_number=60,
            head_sha="abcdef1234567890",
            review_mode="full PR",
            reviewer_model="deepseek-ai/deepseek-v4.1-flash-1214",
            verifier_model="zai-org/glm-5.3-flash",
            walkthrough_summary="Hardens storage paths.",
            file_summaries=[{"path": "desktop/src/demo.rs", "change": "Updates demo math."}],
            counts={"critical": 0, "major": 1, "minor": 0},
            reviewed_commits=["abcdef1234567890"],
            elapsed_secs=12.4,
        )
        cid, state = find_sticky_summary_comment([{"id": 777, "body": walkthrough}])
        self.assertEqual(cid, 777)
        self.assertEqual(state["last_sha"], "abcdef1234567890")

        info = build_file_diff_info(
            {
                "filename": "desktop/src/demo.rs",
                "status": "modified",
                "additions": 3,
                "deletions": 1,
                "patch": SAMPLE_PATCH,
            }
        )
        f_inline = {
            "kind": "inline",
            "severity": "major",
            "category": "Correctness",
            "path": "desktop/src/demo.rs",
            "start_line": 11,
            "line": 12,
            "title": "Duplicate finding",
            "body": "Already posted earlier.",
            "suggestion": "    let b = 4;\n    let c = a + b;",
        }
        f_new = {
            "kind": "inline",
            "severity": "critical",
            "category": "Security",
            "path": "desktop/src/demo.rs",
            "start_line": None,
            "line": 42,
            "title": "New finding",
            "body": "Overflow risk.",
            "suggestion": "    let y = x.saturating_mul(2);",
        }
        f_outside = {
            "kind": "inline",
            "severity": "minor",
            "category": "Correctness",
            "path": "desktop/src/demo.rs",
            "start_line": None,
            "line": 200,
            "title": "Outside diff",
            "body": "Line 200 is outside hunk.",
            "suggestion": None,
        }

        fp_dup = compute_finding_fingerprint("desktop/src/demo.rs", 12, "Duplicate finding", "Already posted earlier.")
        existing_body = render_inline_comment_body(f_inline, fp_dup)
        self.assertIn("```suggestion", existing_body)
        existing_fps = extract_existing_fingerprints([{"body": existing_body}])
        self.assertIn(fp_dup, existing_fps)

        payloads, posted_meta, outside, arch, skipped = _partition_verified_findings(
            [f_inline, f_new, f_outside],
            {"desktop/src/demo.rs": info},
            existing_fps,
        )
        self.assertEqual(skipped, 1)
        self.assertEqual(len(payloads), 1)
        self.assertEqual(payloads[0]["line"], 42)
        self.assertEqual(len(posted_meta), 1)
        self.assertEqual(len(outside), 1)
        self.assertEqual(len(arch), 0)

        review_md = render_review_body(
            head_sha="abcdef1234567890",
            review_mode="full PR",
            reviewer_model="deepseek-ai/deepseek-v4.1-flash-1214",
            verifier_model="zai-org/glm-5.3-flash",
            verifier_status="verified",
            inline_posted_count=1,
            skipped_duplicate_count=1,
            outside_diff_findings=outside,
            arch_findings=arch,
            posted_inline_findings=posted_meta,
            counts={"critical": 1, "major": 0, "minor": 1},
            dropped_by_verifier=2,
        )
        self.assertIn("Prompt to fix all issues", review_md)
        self.assertIn("Additional Findings (Outside Diff Hunks)", review_md)

    def test_markdown_sanitization_and_repo_validation(self) -> None:
        from ai_review.github_api import GitHubClient

        with self.assertRaises(ValueError):
            GitHubClient("tok", "owner/repo/extra")
        with self.assertRaises(ValueError):
            GitHubClient("tok", "/repo")

        body_md = render_review_body(
            head_sha="abcdef1234567890",
            review_mode="incremental",
            reviewer_model="deepseek",
            verifier_model="glm",
            verifier_status="verified",
            inline_posted_count=0,
            skipped_duplicate_count=0,
            outside_diff_findings=[],
            arch_findings=[{"severity": "minor", "title": "t", "body": "x </details> y", "files": []}],
            posted_inline_findings=[],
            counts={"critical": 0, "major": 0, "minor": 1},
            dropped_by_verifier=0,
            chunk_warnings=["line1\nline2"],
        )
        self.assertIn("&lt;/details&gt;", body_md)
        self.assertIn("> - line1 line2", body_md)

    def test_post_review_422_fallback_downgrades_inline_comments(self) -> None:
        calls: list[tuple[str, int]] = []

        class FakeGitHub:
            def create_pull_review(self, pr_number, commit_id, body, comments):
                calls.append((body, len(comments)))
                if comments:
                    raise GitHubApiError(422, "/pulls/1/reviews", "line must be part of the diff")
                return {}

        _post_review_with_422_fallback(
            gh=FakeGitHub(),  # type: ignore[arg-type]
            pr_number=1,
            head_sha="abc123",
            review_body="initial body",
            inline_payloads=[{"path": "a.rs", "line": 10, "side": "RIGHT", "body": "x"}],
            posted_inline_meta=[{"path": "a.rs", "line": 10, "title": "t"}],
            fallback_body_builder=lambda downgraded: f"fallback body ({len(downgraded)})",
        )
        self.assertEqual(calls, [("initial body", 1), ("fallback body (1)", 0)])


if __name__ == "__main__":
    unittest.main()
