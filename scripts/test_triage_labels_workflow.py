"""Exercise the triage workflow's Python step with recorded GitHub response shapes."""

import json
import os
from pathlib import Path
import subprocess
import textwrap
import unittest
from unittest.mock import mock_open, patch


REPOSITORY = "tangency-labs/pcbcraft"
WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/triage-labels.yml"
SCRIPT = compile(textwrap.dedent(WORKFLOW.read_text().split("python3 - <<'PY'\n", 1)[1].rsplit("          PY", 1)[0]), str(WORKFLOW), "exec")


def closing_issue(number, *labels, repository=REPOSITORY):
    return {"number": number, "repository": {"nameWithOwner": repository}, "labels": {"nodes": [{"name": label} for label in labels]}}


class TriageLabelsWorkflowTests(unittest.TestCase):
    def run_workflow(self, body, *, title="Review component fields in one table", existing=(), closing=(), partial=None, kind="pull_request"):
        item = {"number": 698, "title": title, "body": body, "labels": [{"name": label} for label in existing]}
        reply = {"data": {"repository": {"pullRequest": {"closingIssuesReferences": {"nodes": list(closing)}}}}}
        fetched, posted = [], []

        def api(args, **kwargs):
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
            patch("builtins.open", mock_open(read_data=json.dumps({kind: item}))),
            patch.object(subprocess, "check_output", return_value=json.dumps(reply)) as graphql,
            patch.object(subprocess, "run", side_effect=api),
        ):
            exec(SCRIPT, {})
        self.assertEqual(graphql.call_count, int(kind == "pull_request"))
        return fetched, posted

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
