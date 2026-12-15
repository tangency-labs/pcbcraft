"""Exercise the triage workflow's Python step with recorded GitHub response shapes."""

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
BRANCH = "fixture/triage"
HEAD_SHA = "a" * 40
WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/triage-labels.yml"
SCRIPT = compile(textwrap.dedent(WORKFLOW.read_text().split("python3 - <<'PY'\n", 1)[1].rsplit("          PY", 1)[0]), str(WORKFLOW), "exec")


def closing_issue(number, *labels, repository=REPOSITORY):
    return {"number": number, "repository": {"nameWithOwner": repository}, "labels": {"nodes": [{"name": label} for label in labels]}}


class TriageLabelsWorkflowTests(unittest.TestCase):
    def run_workflow(
        self, body, *, title="Review component fields in one table", existing=(), closing=(), partial=None,
        kind="pull_request", run_event="pull_request", run_path=".github/workflows/ci.yml", fork=True,
        association=(), candidate_changes=None, duplicate=False, skipped=False,
    ):
        item = {"number": 698, "title": title, "body": body, "labels": [{"name": label} for label in existing]}
        owner, repo_id = ("contributor", FORK_ID) if fork else ("tangency-labs", REPOSITORY_ID)
        candidate = {
            **item, "state": "open", "base": {"repo": {"id": REPOSITORY_ID}},
            "head": {"repo": {"id": repo_id}, "ref": BRANCH, "sha": HEAD_SHA},
            **(candidate_changes or {}),
        }
        event = {"issue": item} if kind == "issue" else {
            "repository": {"id": REPOSITORY_ID},
            "workflow_run": {
                "event": run_event, "path": run_path, "head_sha": HEAD_SHA, "head_branch": BRANCH,
                "head_repository": {"id": repo_id, "owner": {"login": owner}},
                "pull_requests": [{"number": number} for number in association],
            },
        }
        reply = {"data": {"repository": {"pullRequest": {"closingIssuesReferences": {"nodes": list(closing)}}}}}
        fetched, posted = [], []

        def api(args, **kwargs):
            if args[2:4] == ["-X", "GET"]:
                self.assertEqual(args[4:], [
                    f"repos/{REPOSITORY}/pulls", "-f", "state=open",
                    "-f", f"head={owner}:{BRANCH}", "-F", "per_page=100",
                ])
                candidates = [candidate, {**candidate, "number": 699}] if duplicate else [candidate]
                return subprocess.CompletedProcess(args, 0, json.dumps(candidates), "")
            if args[2] == "--method":
                self.assertEqual(args[3:5], ["POST", f"repos/{REPOSITORY}/issues/698/labels"])
                posted.extend(json.loads(kwargs["input"])["labels"])
                return subprocess.CompletedProcess(args, 0)
            number = int(args[2].removeprefix(f"repos/{REPOSITORY}/issues/"))
            fetched.append(number)
            response = (partial or {})[number]
            if isinstance(response, str):
                return subprocess.CompletedProcess(args, 1, "", f"gh: {response}\n")
            return subprocess.CompletedProcess(args, 0, json.dumps(response), "")

        with (
            patch.dict(os.environ, {"GITHUB_EVENT_PATH": "/event.json", "GITHUB_REPOSITORY": REPOSITORY}),
            patch("builtins.open", mock_open(read_data=json.dumps(event))),
            patch.object(subprocess, "check_output", return_value=json.dumps(reply)) as graphql,
            patch.object(subprocess, "run", side_effect=api),
        ):
            if skipped:
                with self.assertRaises(SystemExit) as exit_status:
                    exec(SCRIPT, {})
                self.assertEqual(exit_status.exception.code, 0)
            else:
                exec(SCRIPT, {})
        self.assertEqual(graphql.call_count, int(kind == "pull_request" and not skipped))
        return fetched, posted

    def test_ci_request_labels_same_repository_pull_and_public_fork(self):
        for fork, association in ((False, (698,)), (True, ())):
            with self.subTest(fork=fork):
                fetched, posted = self.run_workflow("", title="[Bug] DRC skips a crossing", fork=fork, association=association)
                self.assertEqual(fetched, [])
                self.assertEqual(posted, ["area: checks", "bug"])

    def test_unrelated_ci_runs_and_unverified_prs_get_no_labels(self):
        cases = (
            {"run_event": "push"},
            {"run_path": ".github/workflows/not-ci.yml"},
            {"candidate_changes": {"state": "closed"}},
            {"candidate_changes": {"base": {"repo": {"id": 99}}}},
            {"candidate_changes": {"head": {"repo": {"id": 99}, "ref": BRANCH, "sha": HEAD_SHA}}},
            {"candidate_changes": {"head": {"repo": {"id": FORK_ID}, "ref": "another", "sha": HEAD_SHA}}},
            {"candidate_changes": {"head": {"repo": {"id": FORK_ID}, "ref": BRANCH, "sha": "b" * 40}}},
            {"association": (699,)},
            {"duplicate": True},
        )
        for case in cases:
            with self.subTest(case=case):
                self.assertEqual(self.run_workflow("", title="[Bug] DRC skips a crossing", skipped=True, **case), ([], []))

    def test_partial_work_inherits_classification_and_areas(self):
        fetched, posted = self.run_workflow(
            "Part of #83 and #86.\nPart of #83\n\nSee also #696.",
            partial={
                83: {"labels": [{"name": label} for label in ("enhancement", "area: ui", "help wanted")]},
                86: {"labels": [{"name": "area: pcb layout"}]},
            },
        )
        self.assertEqual(fetched, [83, 86])
        self.assertEqual(posted, ["area: pcb layout", "area: ui", "enhancement"])

    def test_only_explicit_standalone_issue_lists_are_read(self):
        fetched, posted = self.run_workflow(
            "Part of other/project#1\nThis is part of #2.\n> Part of #3\n"
            "<!--\nPart of #4\n-->\n```markdown\nPart of #5\n````\n"
            "    Part of #6\nRelated to #7\npart of #8, #9, and #10.\n",
            partial={number: {"labels": []} for number in (8, 9, 10)},
        )
        self.assertEqual(fetched, [8, 9, 10])
        self.assertEqual(posted, [])

    def test_closing_classification_takes_priority_over_partial_issue(self):
        fetched, posted = self.run_workflow(
            "Fixes #611\nPart of #611 and #83",
            closing=[closing_issue(611, "bug", "area: checks"), closing_issue(83, "documentation", repository="other/project")],
            partial={83: {"labels": [{"name": "enhancement"}, {"name": "area: ui"}]}},
        )
        self.assertEqual(fetched, [83])
        self.assertEqual(posted, ["area: checks", "area: ui", "bug"])

    def test_existing_classification_is_preserved_and_conflicts_are_omitted(self):
        partial = {83: {"labels": [{"name": "enhancement"}]}, 86: {"labels": [{"name": "bug"}, {"name": "area: ui"}]}}
        for existing in ((), ("documentation",)):
            with self.subTest(existing=existing):
                _, posted = self.run_workflow("Part of #83 and #86", partial=partial, existing=existing)
                self.assertEqual(posted, ["area: ui"])
        _, posted = self.run_workflow("Part of #83", partial=partial, title="[Bug] Update component fields", existing=("documentation",))
        self.assertEqual(posted, [])
        _, posted = self.run_workflow("Part of #83", partial=partial, title="[Bug] Update component fields")
        self.assertEqual(posted, ["bug"])

    def test_missing_issues_and_pull_requests_do_not_supply_labels(self):
        fetched, posted = self.run_workflow(
            "Part of #83 and #698",
            partial={83: "Not Found (HTTP 404)", 698: {"pull_request": {}, "labels": [{"name": "bug"}]}},
        )
        self.assertEqual(fetched, [83, 698])
        self.assertEqual(posted, [])

    def test_issue_title_labeling_uses_no_link_lookups(self):
        fetched, posted = self.run_workflow("Part of #83", title="[Bug] DRC misses a crossing", kind="issue")
        self.assertEqual(fetched, [])
        self.assertEqual(posted, ["area: checks", "bug"])

    def test_library_title_prefixes_add_only_the_area_label(self):
        for prefix in ("Library", "Libraries"):
            with self.subTest(prefix=prefix):
                _, posted = self.run_workflow("", title=f"{prefix}: allow deleting items on Windows", kind="issue")
                self.assertEqual(posted, ["area: libraries"])
