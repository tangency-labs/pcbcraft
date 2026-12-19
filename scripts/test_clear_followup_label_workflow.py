"""Exercise the follow-up label clearing workflow with recorded GitHub response shapes."""

import json
import os
from pathlib import Path
import subprocess
import textwrap
import unittest
from unittest.mock import mock_open, patch


REPOSITORY = "tangency-labs/pcbcraft"
REPOSITORY_ID = 1446206994
FORK_ID = 1459662194
LABEL = "review: needs follow-up"
WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/clear-followup-label.yml"
WORKFLOW_TEXT = WORKFLOW.read_text(encoding="utf-8")
SCRIPT_SOURCE = textwrap.dedent(
    WORKFLOW_TEXT.split("python3 - <<'PY'\n", 1)[1].rsplit("          PY", 1)[0]
)
SCRIPT = compile(SCRIPT_SOURCE, str(WORKFLOW), "exec")


def load_module():
    namespace = {"__name__": "clear_followup_label"}
    exec(SCRIPT, namespace)
    return namespace


def labeled_event(name):
    return {
        "__typename": "LabeledEvent",
        "label": None if name is None else {"name": name},
    }


def ready_event():
    return {"__typename": "ReadyForReviewEvent"}


def graphql_pr(*, state="OPEN", is_draft=False, labels=(LABEL,), timeline=()):
    return {
        "state": state,
        "isDraft": is_draft,
        "headRefOid": "a" * 40,
        "lastReopen": {"nodes": []},
        "labels": {"nodes": [{"name": name} for name in labels]},
        "timelineItems": {"nodes": list(timeline)},
    }


def make_event(fork=True):
    return {
        "action": "requested",
        "repository": {"id": REPOSITORY_ID, "full_name": REPOSITORY},
        "workflow_run": {
            "event": "pull_request",
            "path": ".github/workflows/ci.yml",
            "created_at": "2026-12-18T15:00:00Z",
            "head_repository": {"id": FORK_ID if fork else REPOSITORY_ID, "owner": {"login": "author"}},
            "head_sha": "a" * 40,
            "head_branch": "fix/board",
            "pull_requests": [] if fork else [{"number": 698}],
        },
    }


def candidate(fork=True):
    return {
        "number": 698, "state": "open",
        "base": {"repo": {"id": REPOSITORY_ID}},
        "head": {"repo": {"id": FORK_ID if fork else REPOSITORY_ID}, "ref": "fix/board", "sha": "a" * 40},
        "created_at": "2026-12-17T15:00:00Z", "closed_at": None,
    }


def response(pr):
    return json.dumps({"data": {"repository": {"pullRequest": pr}}})


class ClearFollowupLabelWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_module()

    def run_workflow(
        self,
        *,
        pr_data=None,
        fork=True,
        event=None,
        candidates=None,
        retry_data=None,
        delete_responses=None,
        repository=REPOSITORY,
        via_entrypoint=False,
    ):
        if event is None:
            event = make_event(fork)
        if pr_data is None:
            pr_data = graphql_pr(timeline=(labeled_event(LABEL), ready_event()))
        replies = [response(pr_data), response(pr_data if retry_data is None else retry_data)]
        lookup = json.dumps([candidate(fork)] if candidates is None else candidates)
        deleted = []
        responses = list(delete_responses or [subprocess.CompletedProcess([], 0, "", "")])

        def api(args, **kwargs):
            self.assertNotIn("secret-token-value", " ".join(args))
            if args[2:4] == ["--method", "DELETE"]:
                deleted.append(args[4])
                resp = responses.pop(0)
                return subprocess.CompletedProcess(args, resp.returncode, resp.stdout, resp.stderr)
            raise AssertionError(f"Unexpected subprocess.run args: {args!r}")

        def read(args, **kwargs):
            if args[2] == "graphql":
                return replies.pop(0)
            self.assertEqual(args[2:], ["-X", "GET", f"repos/{repository}/pulls", "-f", "state=all",
                                        "-f", "head=author:fix/board", "-F", "per_page=100"])
            return lookup

        env = {
            "GITHUB_EVENT_PATH": "/event.json",
            "GITHUB_REPOSITORY": repository,
            "GH_TOKEN": "secret-token-value",
        }
        with (
            patch.dict(os.environ, env, clear=False),
            patch("builtins.open", mock_open(read_data=json.dumps(event))),
            patch.object(subprocess, "check_output", side_effect=read) as reads,
            patch.object(subprocess, "run", side_effect=api),
            patch("time.sleep") as sleep_mock,
        ):
            if via_entrypoint:
                exec(SCRIPT, {"__name__": "__main__"})
            else:
                self.mod["main"]()
        return deleted, reads, sleep_mock

    def test_happy_path_deletes_url_encoded_label(self):
        for fork, via_entrypoint in ((True, False), (False, True)):
            with self.subTest(fork=fork, via_entrypoint=via_entrypoint):
                deleted, reads, sleep_mock = self.run_workflow(
                    fork=fork,
                    via_entrypoint=via_entrypoint,
                )
                self.assertEqual(
                    deleted,
                    [f"repos/{REPOSITORY}/issues/698/labels/review%3A%20needs%20follow-up"],
                )
                self.assertEqual(reads.call_count, 2)
                gql_args = reads.call_args.args[0]
                self.assertEqual(gql_args[:3], ["gh", "api", "graphql"])
                self.assertIn("-f", gql_args)
                self.assertIn("owner=tangency-labs", gql_args)
                self.assertIn("name=pcbcraft", gql_args)
                self.assertIn("-F", gql_args)
                self.assertIn("number=698", gql_args)
                sleep_mock.assert_not_called()

    def test_synchronize_push_without_ready_for_review_preserves_label(self):
        pr_data = graphql_pr(timeline=(labeled_event(LABEL),))
        self.assertIsNone(self.mod["label_to_clear"](pr_data))
        deleted, reads, _ = self.run_workflow(pr_data=pr_data)
        self.assertEqual(deleted, [])
        self.assertEqual(reads.call_count, 2)

    def test_readded_label_after_ready_for_review_is_preserved(self):
        pr_data = graphql_pr(
            timeline=(
                labeled_event(LABEL),
                ready_event(),
                labeled_event(LABEL),
            )
        )
        self.assertIsNone(self.mod["label_to_clear"](pr_data))
        deleted, _, _ = self.run_workflow(pr_data=pr_data)
        self.assertEqual(deleted, [])

        # An unrelated label added after ReadyForReviewEvent must not block clearing.
        unrelated_pr = graphql_pr(
            labels=(LABEL, "approved-for-ci"),
            timeline=(
                labeled_event(LABEL),
                ready_event(),
                labeled_event("approved-for-ci"),
            ),
        )
        self.assertEqual(self.mod["label_to_clear"](unrelated_pr), LABEL)

    def test_draft_or_closed_pr_preserves_label(self):
        timeline = (labeled_event(LABEL), ready_event())
        for kwargs in (
            {"is_draft": True},
            {"state": "CLOSED"},
            {"state": "MERGED"},
        ):
            with self.subTest(kwargs=kwargs):
                pr_data = graphql_pr(timeline=timeline, **kwargs)
                self.assertIsNone(self.mod["label_to_clear"](pr_data))
                deleted, _, _ = self.run_workflow(pr_data=pr_data)
                self.assertEqual(deleted, [])

    def test_absent_label_makes_no_delete_call(self):
        pr_data = graphql_pr(
            labels=("bug", "area: checks"),
            timeline=(labeled_event(LABEL), ready_event()),
        )
        self.assertIsNone(self.mod["label_to_clear"](pr_data))
        deleted, reads, _ = self.run_workflow(pr_data=pr_data)
        self.assertEqual(deleted, [])
        self.assertEqual(reads.call_count, 2)

    def test_case_insensitive_match_deletes_exact_matched_name(self):
        mixed = "Review: Needs Follow-Up"
        pr_data = graphql_pr(
            labels=(mixed,),
            timeline=(labeled_event(mixed), ready_event()),
        )
        self.assertEqual(self.mod["label_to_clear"](pr_data), mixed)
        deleted, _, _ = self.run_workflow(pr_data=pr_data)
        self.assertEqual(
            deleted,
            [f"repos/{REPOSITORY}/issues/698/labels/Review%3A%20Needs%20Follow-Up"],
        )

    def test_deleted_label_event_with_null_label_is_ignored(self):
        pr_data = graphql_pr(
            timeline=(
                labeled_event(LABEL),
                ready_event(),
                labeled_event(None),
                None,
            )
        )
        self.assertEqual(self.mod["label_to_clear"](pr_data), LABEL)
        deleted, _, _ = self.run_workflow(pr_data=pr_data)
        self.assertEqual(
            deleted,
            [f"repos/{REPOSITORY}/issues/698/labels/review%3A%20needs%20follow-up"],
        )

    def test_delete_404_transient_retry_and_persistent_errors(self):
        # HTTP 404 race -> clean exit 0, no retry.
        deleted, _, sleep_mock = self.run_workflow(
            delete_responses=[subprocess.CompletedProcess([], 1, "", "gh: Label does not exist (HTTP 404)\n")]
        )
        self.assertEqual(len(deleted), 1)
        sleep_mock.assert_not_called()

        # Transient 429/500/502/503/504 (both JSON parenthesized and bare non-JSON gh stderr) -> retries once.
        for code, stderr in (
            ("429", "gh: API rate limit exceeded (HTTP 429)\n"),
            ("500", "gh: Internal Server Error (HTTP 500)\n"),
            ("502", "gh: HTTP 502\n"),
            ("503", "gh: HTTP 503\n"),
            ("504", "gh: Gateway Timeout (HTTP 504)\n"),
        ):
            with self.subTest(transient_code=code, stderr=stderr):
                deleted, _, sleep_mock = self.run_workflow(
                    delete_responses=[
                        subprocess.CompletedProcess([], 1, "", stderr),
                        subprocess.CompletedProcess([], 0, "", ""),
                    ]
                )
                self.assertEqual(len(deleted), 2)
                sleep_mock.assert_called_once_with(2)

        for code in ("401", "403", "422", "500"):
            with self.subTest(code=code), self.assertRaisesRegex(SystemExit, f"HTTP {code}"):
                failure = subprocess.CompletedProcess([], 1, "", f"gh: Refused (HTTP {code})")
                self.run_workflow(delete_responses=[failure] * (2 if code == "500" else 1))

    def test_retry_reads_live_state_after_backoff(self):
        for changed in (
            graphql_pr(timeline=(ready_event(), labeled_event(LABEL))),
            graphql_pr(is_draft=True, timeline=(ready_event(),)),
            graphql_pr(state="CLOSED", timeline=(ready_event(),)),
            graphql_pr(labels=(), timeline=(ready_event(),)),
        ):
            with self.subTest(changed=changed):
                deleted, reads, sleep = self.run_workflow(
                    retry_data=changed,
                    delete_responses=[subprocess.CompletedProcess([], 1, "", "gh: HTTP 503")],
                )
                sleep.assert_called_once_with(2)
                self.assertEqual(reads.call_count, 3)
                self.assertEqual(len(deleted), 1)

    def test_query_failure_stops_before_delete(self):
        # GraphQL errors or missing pullRequest fail visibly.
        with (
            patch.dict(
                os.environ,
                {"GITHUB_EVENT_PATH": "/event.json", "GITHUB_REPOSITORY": REPOSITORY},
                clear=False,
            ),
            patch("builtins.open", mock_open(read_data=json.dumps(make_event()))),
            patch.object(subprocess, "run", side_effect=AssertionError("unexpected mutation")),
            patch.object(
                subprocess,
                "check_output",
                side_effect=[json.dumps([candidate()]), json.dumps({"data": {"repository": None}, "errors": [{"message": "boom"}]})],
            ),
        ):
            with self.assertRaises(SystemExit):
                self.mod["main"]()

    def test_fork_branch_reuse_does_not_redirect_cleanup(self):
        """A closed origin must still disambiguate PRs targeting different bases."""
        event = make_event()
        event["workflow_run"]["pull_requests"] = None
        pr = candidate()
        other = {**pr, "number": 799, "state": "closed", "closed_at": "2026-12-18T15:00:01Z"}
        for rows in ([pr, other], [other], [{**pr, "created_at": "2026-12-18T15:00:01Z"}],
                     [pr, {**other, "head": {**pr["head"], "sha": "c" * 40}}]):
            with self.subTest(rows=rows):
                self.assertEqual(self.run_workflow(event=event, candidates=rows)[0], [])
        other["closed_at"] = "2026-12-18T14:59:59Z"
        deleted, _, _ = self.run_workflow(event=event, candidates=[other, pr])
        self.assertEqual(deleted, [f"repos/{REPOSITORY}/issues/698/labels/review%3A%20needs%20follow-up"])

    def test_latest_reopen_and_revision_checked_before_each_delete(self):
        """REST shows closed_at null for a PR that reopened after this request."""
        ready = graphql_pr(timeline=(labeled_event(LABEL), ready_event()))
        for changed in (
            {**ready, "headRefOid": "c" * 40},
            {**ready, "lastReopen": {"nodes": [{"createdAt": "2026-12-18T15:00:00Z"}]}},
            {**ready, "lastReopen": {"nodes": [{"createdAt": "2026-12-18T15:00:01Z"}]}},
        ):
            with self.subTest(changed=changed):
                self.assertEqual(self.run_workflow(pr_data=changed)[0], [])
                deleted, _, _ = self.run_workflow(
                    retry_data=changed, delete_responses=[subprocess.CompletedProcess([], 1, "", "gh: HTTP 503")]
                )
                self.assertEqual(len(deleted), 1)
        ready["lastReopen"]["nodes"] = [{"createdAt": "2026-12-18T14:59:59Z"}]
        self.assertEqual(len(self.run_workflow(pr_data=ready)[0]), 1)

    def test_association_disambiguates_without_trusting_ci_title(self):
        event = make_event(False)
        event["workflow_run"]["display_title"] = "changed by contributor"
        pr = candidate(False)
        deleted, _, _ = self.run_workflow(event=event, candidates=[pr, {**pr, "number": 799}])
        self.assertEqual(deleted, [f"repos/{REPOSITORY}/issues/698/labels/review%3A%20needs%20follow-up"])

    def test_only_the_originating_pr_can_be_targeted(self):
        for changes in ({"event": "push"}, {"path": "other"}, {"created_at": None},
                        {"head_repository": None}, {"pull_requests": [{"number": 699}]}, {"head_sha": "c" * 40}):
            event = make_event()
            event["workflow_run"].update(changes)
            with self.subTest(changes=changes):
                deleted, calls, _ = self.run_workflow(event=event)
                self.assertEqual(deleted, [])
                self.assertLessEqual(calls.call_count, 1)

        # Even a sole open PR from the same fork and commit may target another base.
        pr = candidate()
        for rows in ([], [pr] * 100,
                     [{**pr, "base": {"repo": {"id": 99}}}], [pr, {**pr, "number": 699}],
                     [{**pr, "head": {**pr["head"], "repo": None}}]):
            with self.subTest(rows=rows):
                deleted, calls, _ = self.run_workflow(candidates=rows)
                self.assertEqual(deleted, [])
                self.assertEqual(calls.call_count, 1)

        # Invalid GITHUB_REPOSITORY fails closed before any API call.
        for bad_repo in ("", "no-slash", "../escape/repo", "owner/repo/extra"):
            with self.subTest(bad_repo=bad_repo):
                with self.assertRaises(SystemExit):
                    self.run_workflow(repository=bad_repo)

    def test_static_workflow_security_and_structure(self):
        self.assertIn("workflow_run:", WORKFLOW_TEXT)
        self.assertIn("workflows: [CI]", WORKFLOW_TEXT)
        self.assertIn("types: [requested]", WORKFLOW_TEXT)
        self.assertNotIn("pull_request_target:", WORKFLOW_TEXT)
        self.assertIn("concurrency:", WORKFLOW_TEXT)
        self.assertIn("queue: max", WORKFLOW_TEXT)
        self.assertIn("github.event.workflow_run.head_branch", WORKFLOW_TEXT)
        self.assertNotIn("display_title", WORKFLOW_TEXT)
        self.assertNotIn("pull_request.head", WORKFLOW_TEXT)
        self.assertNotIn("secrets.", WORKFLOW_TEXT)
        self.assertRegex(WORKFLOW_TEXT, r"(?m)^permissions:\s*\{\}\s*$")
        self.assertRegex(WORKFLOW_TEXT, r"(?m)^    permissions:\n      pull-requests:\s*write\s*$")
        self.assertNotIn("issues: write", WORKFLOW_TEXT)
        self.assertNotIn("contents: write", WORKFLOW_TEXT)

        self.assertNotIn("actions/checkout", WORKFLOW_TEXT)
        self.assertNotRegex(WORKFLOW_TEXT, r"(?m)^\s+-?\s*uses:")
        self.assertNotIn("${{", SCRIPT_SOURCE)


if __name__ == "__main__":
    unittest.main()
