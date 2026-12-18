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
BRANCH = "fixture/followup"
HEAD_SHA = "a" * 40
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
        "labels": {"nodes": [{"name": name} for name in labels]},
        "timelineItems": {"nodes": list(timeline)},
    }


def make_event(
    *,
    fork=True,
    run_event="pull_request",
    run_path=".github/workflows/ci.yml",
    association=(),
    head_repository=...,
    head_branch=BRANCH,
):
    owner, repo_id = ("contributor", FORK_ID) if fork else ("tangency-labs", REPOSITORY_ID)
    if head_repository is ...:
        head_repository = {"id": repo_id, "owner": {"login": owner}}
    return {
        "repository": {"id": REPOSITORY_ID},
        "workflow_run": {
            "event": run_event,
            "path": run_path,
            "head_sha": HEAD_SHA,
            "head_branch": head_branch,
            "head_repository": head_repository,
            "pull_requests": [{"number": number} for number in association],
        },
    }


def make_candidate(*, number=698, fork=True, changes=None):
    repo_id = FORK_ID if fork else REPOSITORY_ID
    candidate = {
        "number": number,
        "state": "open",
        "base": {"repo": {"id": REPOSITORY_ID}},
        "head": {"repo": {"id": repo_id}, "ref": BRANCH, "sha": HEAD_SHA},
    }
    if changes:
        candidate.update(changes)
    return candidate


class ClearFollowupLabelWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_module()

    def run_workflow(
        self,
        *,
        pr_data=None,
        fork=True,
        run_event="pull_request",
        run_path=".github/workflows/ci.yml",
        association=(),
        candidate_changes=None,
        duplicate=False,
        delete_responses=None,
        repository=REPOSITORY,
        via_entrypoint=False,
    ):
        owner = "contributor" if fork else "tangency-labs"
        candidate = make_candidate(fork=fork, changes=candidate_changes)
        event = make_event(
            fork=fork,
            run_event=run_event,
            run_path=run_path,
            association=association,
        )
        reply = {
            "data": {
                "repository": {
                    "pullRequest": pr_data
                    if pr_data is not None
                    else graphql_pr(timeline=(labeled_event(LABEL), ready_event())),
                }
            }
        }
        deleted = []
        responses = list(delete_responses or [subprocess.CompletedProcess([], 0, "", "")])

        def api(args, **kwargs):
            self.assertNotIn("secret-token-value", " ".join(args))
            if args[2:4] == ["-X", "GET"]:
                self.assertEqual(
                    args[4:],
                    [
                        f"repos/{repository}/pulls",
                        "-f",
                        "state=open",
                        "-f",
                        f"head={owner}:{BRANCH}",
                        "-F",
                        "per_page=100",
                    ],
                )
                candidates = [candidate, {**candidate, "number": 699}] if duplicate else [candidate]
                return subprocess.CompletedProcess(args, 0, json.dumps(candidates), "")
            if args[2:4] == ["--method", "DELETE"]:
                deleted.append(args[4])
                resp = responses.pop(0)
                return subprocess.CompletedProcess(args, resp.returncode, resp.stdout, resp.stderr)
            raise AssertionError(f"Unexpected subprocess.run args: {args!r}")

        env = {
            "GITHUB_EVENT_PATH": "/event.json",
            "GITHUB_REPOSITORY": repository,
            "GH_TOKEN": "secret-token-value",
        }
        with (
            patch.dict(os.environ, env, clear=False),
            patch("builtins.open", mock_open(read_data=json.dumps(event))),
            patch.object(subprocess, "check_output", return_value=json.dumps(reply)) as graphql,
            patch.object(subprocess, "run", side_effect=api),
            patch("time.sleep") as sleep_mock,
        ):
            if via_entrypoint:
                exec(SCRIPT, {"__name__": "__main__"})
            else:
                self.mod["main"]()
        return deleted, graphql, sleep_mock

    def test_happy_path_deletes_url_encoded_label(self):
        for fork, association, via_entrypoint in (
            (True, (), False),
            (False, (698,), True),
        ):
            with self.subTest(fork=fork, via_entrypoint=via_entrypoint):
                deleted, graphql, sleep_mock = self.run_workflow(
                    fork=fork,
                    association=association,
                    via_entrypoint=via_entrypoint,
                )
                self.assertEqual(
                    deleted,
                    [f"repos/{REPOSITORY}/issues/698/labels/review%3A%20needs%20follow-up"],
                )
                self.assertEqual(graphql.call_count, 1)
                gql_args = graphql.call_args.args[0]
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
        deleted, graphql, _ = self.run_workflow(pr_data=pr_data)
        self.assertEqual(deleted, [])
        self.assertEqual(graphql.call_count, 1)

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
        deleted, graphql, _ = self.run_workflow(pr_data=pr_data)
        self.assertEqual(deleted, [])
        self.assertEqual(graphql.call_count, 1)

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

        # Non-transient 401/403/422 -> fails immediately without retry.
        for code in ("401", "403", "422"):
            with self.subTest(non_transient_code=code):
                with (
                    patch.object(
                        subprocess,
                        "run",
                        return_value=subprocess.CompletedProcess([], 1, "", f"gh: Refused (HTTP {code})\n"),
                    ) as run_mock,
                    patch("time.sleep") as sleep_mock,
                ):
                    with self.assertRaises(SystemExit) as err:
                        self.mod["remove_label"](REPOSITORY, 698, LABEL)
                    self.assertIn(f"HTTP {code}", str(err.exception))
                    self.assertEqual(run_mock.call_count, 1)
                    sleep_mock.assert_not_called()

        # Persistent 500 -> retries once, then fails visibly.
        with (
            patch.object(
                subprocess,
                "run",
                side_effect=[
                    subprocess.CompletedProcess([], 1, "", "gh: Internal Server Error (HTTP 500)\n"),
                    subprocess.CompletedProcess([], 1, "", "gh: Internal Server Error (HTTP 500)\n"),
                ],
            ) as run_mock,
            patch("time.sleep") as sleep_mock,
        ):
            with self.assertRaises(SystemExit) as err_500:
                self.mod["remove_label"](REPOSITORY, 698, LABEL)
            self.assertIn("HTTP 500", str(err_500.exception))
            self.assertEqual(run_mock.call_count, 2)
            sleep_mock.assert_called_once_with(2)

        # GraphQL errors or missing pullRequest fail visibly.
        with (
            patch.dict(
                os.environ,
                {"GITHUB_EVENT_PATH": "/event.json", "GITHUB_REPOSITORY": REPOSITORY},
                clear=False,
            ),
            patch("builtins.open", mock_open(read_data=json.dumps(make_event()))),
            patch.object(
                subprocess,
                "run",
                return_value=subprocess.CompletedProcess([], 0, json.dumps([make_candidate()]), ""),
            ),
            patch.object(
                subprocess,
                "check_output",
                return_value=json.dumps({"data": {"repository": None}, "errors": [{"message": "boom"}]}),
            ),
        ):
            with self.assertRaises(SystemExit):
                self.mod["main"]()

    def test_fork_pr_resolution_and_rejection_cases(self):
        # Unique public fork match with empty or null workflow_run.pull_requests.
        for pull_requests in ([], None):
            fork_event = make_event(fork=True, association=())
            fork_event["workflow_run"]["pull_requests"] = pull_requests
            fork_candidate = make_candidate(fork=True)
            with patch.object(
                subprocess,
                "run",
                return_value=subprocess.CompletedProcess([], 0, json.dumps([fork_candidate]), ""),
            ):
                matched = self.mod["pull_request_for_run"](fork_event, REPOSITORY)
            self.assertEqual(matched["number"], 698)

        # Unrelated runs, mismatched repos/branches/SHAs, and ambiguous duplicates return None.
        reject_cases = (
            {"run_event": "push"},
            {"run_path": ".github/workflows/not-ci.yml"},
            {"candidate_changes": {"state": "closed"}},
            {"candidate_changes": {"base": {"repo": {"id": 99}}}},
            {"candidate_changes": {"head": {"repo": {"id": 99}, "ref": BRANCH, "sha": HEAD_SHA}}},
            {"candidate_changes": {"head": {"repo": None, "ref": BRANCH, "sha": HEAD_SHA}}},
            {"candidate_changes": {"head": {"repo": {"id": FORK_ID}, "ref": "other", "sha": HEAD_SHA}}},
            {"candidate_changes": {"head": {"repo": {"id": FORK_ID}, "ref": BRANCH, "sha": "b" * 40}}},
            {"association": (699,)},
            {"duplicate": True},
        )
        for case in reject_cases:
            with self.subTest(case=case):
                deleted, graphql, _ = self.run_workflow(**case)
                self.assertEqual(deleted, [])
                self.assertEqual(graphql.call_count, 0)

        # Missing head_repository or >= 100 candidates also returns None cleanly.
        self.assertIsNone(
            self.mod["pull_request_for_run"](make_event(head_repository=None), REPOSITORY)
        )
        many = [make_candidate(number=i) for i in range(100)]
        with patch.object(
            subprocess,
            "run",
            return_value=subprocess.CompletedProcess([], 0, json.dumps(many), ""),
        ):
            self.assertIsNone(self.mod["pull_request_for_run"](fork_event, REPOSITORY))

        # Invalid GITHUB_REPOSITORY fails closed before any API call.
        for bad_repo in ("", "no-slash", "../escape/repo", "owner/repo/extra"):
            with self.subTest(bad_repo=bad_repo):
                with self.assertRaises(SystemExit):
                    self.run_workflow(repository=bad_repo)

    def test_static_workflow_security_and_structure(self):
        self.assertIn("workflow_run:", WORKFLOW_TEXT)
        self.assertIn("workflows: [CI]", WORKFLOW_TEXT)
        self.assertIn("types: [requested]", WORKFLOW_TEXT)
        self.assertNotIn("pull_request_target", WORKFLOW_TEXT)

        # Concurrency must be job-level (after job if:) and guard null head_repository.
        self.assertNotRegex(WORKFLOW_TEXT, r"(?m)^concurrency:")
        self.assertRegex(WORKFLOW_TEXT, r"(?m)^    concurrency:\n      group:.*head_repository\.id.*github\.run_id")

        self.assertRegex(WORKFLOW_TEXT, r"(?m)^permissions:\s*\{\}\s*$")
        self.assertRegex(WORKFLOW_TEXT, r"(?m)^    permissions:\n      pull-requests:\s*write\s*$")
        self.assertNotIn("issues: write", WORKFLOW_TEXT)
        self.assertNotIn("contents: write", WORKFLOW_TEXT)

        self.assertNotIn("actions/checkout", WORKFLOW_TEXT)
        self.assertNotRegex(WORKFLOW_TEXT, r"(?m)^\s+-?\s*uses:")
        self.assertNotIn("${{", SCRIPT_SOURCE)


if __name__ == "__main__":
    unittest.main()
