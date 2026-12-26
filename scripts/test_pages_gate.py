"""Check when Pages, Nightly and release drafts can publish."""
import ast
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest


ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github/workflows/ci.yml"
PAGES_RELEASE = WORKFLOW.with_name("pages-release.yml")
WEB_BUILD = WORKFLOW.with_name("web-build.yml")
NIGHTLY = WORKFLOW.with_name("nightly.yml")
DESKTOP_PREVIEW = WORKFLOW.with_name("desktop-preview.yml")


def jobs(workflow=WORKFLOW):
    """Read this workflow's top-level job blocks without adding a YAML dependency to CI."""
    source = workflow.read_text(encoding="utf-8").split("\njobs:\n", 1)[1]
    starts = list(re.finditer(r"^  ([A-Za-z_][A-Za-z0-9_-]*):\s*$", source, re.MULTILINE))
    return {match[1]: source[match.end():starts[index + 1].start() if index + 1 < len(starts) else len(source)]
            for index, match in enumerate(starts)}


def needs(block):
    """Read the inline dependency list used by the aggregate and deployment jobs."""
    match = re.search(r"^    needs: \[([^\]]*)\]$", block, re.MULTILINE)
    if match:
        return {item.strip() for item in match[1].split(",")}
    single = re.search(r"^    needs: ([A-Za-z_][A-Za-z0-9_-]*)$", block, re.MULTILINE)
    return {single[1]} if single else set()


def job_allowed(job, *, workflow=WORKFLOW, ancestor_results=(), cancelled=False, **changes):
    """Evaluate a job guard, including Actions' implicit ancestor success check.

    This bounded evaluator supports the workflow's boolean/comparison grammar and
    status functions; it does not simulate the hosted scheduler or deployment.
    """
    values = {"needs.changes.result": "success", "needs.checks.result": "success",
              "needs.changes.outputs.mode": "full",
              "needs.web.result": "success",
              "needs.nightly-packages.result": "success", "needs.version.result": "success",
              "needs.draft.result": "success", "needs.tests.result": "success", "needs.packages.result": "success",
              "github.ref": "refs/heads/main", "github.event_name": "push",
              "github.event.repository.private": False, "github.event.release.draft": False,
              "github.event.release.prerelease": False, "inputs.publish": False, **changes}
    block = jobs(workflow)[job]
    ancestor_results = (*ancestor_results, *(values[f"needs.{name}.result"] for name in needs(block)))
    match = re.search(r"^    if: \$\{\{ (.*?) \}\}$", block, re.MULTILINE)
    expression = match[1] if match else "True"
    status = {"always": True, "cancelled": cancelled,
              "success": not cancelled and all(result == "success" for result in ancestor_results),
              "failure": "failure" in ancestor_results}
    if not re.search(r"\b(?:always|cancelled|success|failure)\(\)", expression):
        if not status["success"]:
            return False
    expression = re.sub(r"\b(always|cancelled|success|failure)\(\)",
                        lambda match: repr(status[match[1]]), expression)
    expression = re.sub(r"\b(?:needs|github|inputs)\.[\w.-]+", lambda match: repr(values[match[0]]), expression)
    expression = re.sub(r"startsWith\(([^,]+), ([^)]+)\)",
                        lambda match: repr(ast.literal_eval(match[1]).startswith(ast.literal_eval(match[2]))), expression)
    expression = expression.replace("&&", " and ").replace("||", " or ")
    expression = re.sub(r"!(?!=)", "not ", expression)
    tree = ast.parse(expression, mode="eval")
    allowed = (ast.Expression, ast.BoolOp, ast.And, ast.Or, ast.UnaryOp, ast.Not,
               ast.Compare, ast.Eq, ast.NotEq, ast.Constant)
    if any(not isinstance(node, allowed) for node in ast.walk(tree)):
        raise ValueError("Unsupported Pages guard expression")
    return eval(compile(tree, str(workflow), "eval"), {"__builtins__": {}}, {})


def shell_step(block, name):
    """Extract the actual bash body from a workflow step."""
    step = block.split(f"      - name: {name}\n", 1)[1].split("\n      - ", 1)[0]
    return textwrap.dedent(step.split("        run: |\n", 1)[1])


class PagesGateTests(unittest.TestCase):
    """A failed/skipped stage or a different revision cannot reach deployment."""

    def test_all_validation_jobs_feed_the_gate_without_a_deployment_cycle(self):
        graph = jobs()
        validation = set(graph) - {"checks"}
        self.assertEqual(needs(graph["checks"]), validation)
        self.assertEqual(needs(jobs(PAGES_RELEASE)["pages-deploy"]), {"web"})
        self.assertNotIn("prepare-release", graph)
        source = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("push:\n    branches: [main]", source)

    def test_manual_release_requires_its_own_tests_and_explicit_publication(self):
        workflow = WORKFLOW.with_name("release.yml")
        graph = jobs(workflow)
        self.assertEqual(set(graph), {"version", "tests", "packages", "draft", "publish"})
        self.assertFalse(needs(graph["version"]))
        self.assertEqual(needs(graph["packages"]), {"version"})
        self.assertEqual(needs(graph["tests"]), {"version"})
        self.assertEqual(needs(graph["draft"]), {"version", "tests", "packages"})
        self.assertEqual(needs(graph["publish"]), {"version", "draft"})
        self.assertIn("ref: release", graph["version"])
        self.assertIn("ref: ${{ needs.version.outputs.sha }}", graph["packages"])
        desktop = jobs(DESKTOP_PREVIEW)["package"]
        self.assertIn("ref: ${{ inputs.ref || github.sha }}", desktop)
        self.assertIn('PCBCRAFT_BUILD_SHA: ${{ inputs.ref || github.sha }}', desktop)
        for job in ("draft", "publish"):
            self.assertIn("RELEASE_SHA: ${{ needs.version.outputs.sha }}", graph[job])
        self.assertIn("publish:\n        description:", workflow.read_text(encoding="utf-8"))
        self.assertIn("default: false", workflow.read_text(encoding="utf-8"))
        self.assertNotIn("workflow_call:", workflow.read_text(encoding="utf-8"))
        self.assertTrue(job_allowed("publish", workflow=workflow, **{
            "github.event_name": "workflow_dispatch", "inputs.publish": True}))
        self.assertFalse(job_allowed("publish", workflow=workflow, **{
            "github.event_name": "workflow_dispatch", "inputs.publish": False}))
        for result in ("failure", "cancelled", "skipped"):
            self.assertFalse(job_allowed("publish", workflow=workflow,
                ancestor_results=(result,), **{"github.event_name": "workflow_dispatch", "inputs.publish": True}))

    def test_release_tests_use_the_pinned_source_and_failures_block_drafts(self):
        workflow = WORKFLOW.with_name("release.yml")
        block = jobs(workflow)["tests"]
        self.assertIn("ref: ${{ needs.version.outputs.sha }}", block)
        self.assertIn("CI_MODE: full", block)
        self.assertIn("python -B scripts/ci/native.py", block)
        self.assertIn("python -X utf8 -B scripts/ci/windows.py --artifacts ci-artifacts", block)
        self.assertIn("cargo test --locked --profile ci --workspace", block)
        self.assertNotIn("continue-on-error", block)
        self.assertNotIn("scripts/ci/window_smoke.py", block)
        for job in ("tests", "packages"):
            for result in ("failure", "cancelled", "skipped"):
                self.assertFalse(job_allowed("draft", workflow=workflow, **{f"needs.{job}.result": result}))
        self.assertTrue(job_allowed("draft", workflow=workflow))

    def test_pages_workflow_runs_only_for_published_stable_public_releases(self):
        source = PAGES_RELEASE.read_text(encoding="utf-8")
        triggers = source.split("\non:\n", 1)[1].split("\npermissions:", 1)[0].strip()
        self.assertEqual(triggers, "release:\n    types: [published]\n  workflow_dispatch:")
        self.assertTrue(job_allowed("web", workflow=PAGES_RELEASE, **{"github.event_name": "release"}))
        self.assertTrue(job_allowed("web", workflow=PAGES_RELEASE, **{
            "github.event_name": "workflow_dispatch", "github.ref": "refs/tags/v0.2.0"}))
        self.assertFalse(job_allowed("web", workflow=PAGES_RELEASE, **{"github.event_name": "workflow_dispatch"}))
        for flag in ("github.event.release.draft", "github.event.release.prerelease", "github.event.repository.private"):
            with self.subTest(flag=flag):
                self.assertFalse(job_allowed("web", workflow=PAGES_RELEASE, **{"github.event_name": "release", flag: True}))

    def test_failed_or_skipped_web_build_cannot_publish(self):
        self.assertTrue(job_allowed("pages-deploy", workflow=PAGES_RELEASE))
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result=result):
                self.assertFalse(job_allowed("pages-deploy", workflow=PAGES_RELEASE, **{"needs.web.result": result}))
        self.assertFalse(job_allowed("pages-deploy", workflow=PAGES_RELEASE, cancelled=True))

    def test_pages_deploy_keeps_pending_jobs_when_builds_finish_out_of_order(self):
        deploy = jobs(PAGES_RELEASE)["pages-deploy"]
        concurrency = re.search(r"^    concurrency:\n((?:^      .+\n)+)", deploy, re.MULTILINE)
        self.assertIsNotNone(concurrency)
        self.assertCountEqual(concurrency[1].splitlines(), [
            "      group: pages",
            "      cancel-in-progress: false",
            "      queue: max",
        ])

    def test_ci_and_pages_share_one_web_build_and_only_releases_upload(self):
        ci_web = jobs()["web"]
        release_web = jobs(PAGES_RELEASE)["web"]
        for web in (ci_web, release_web):
            self.assertIn("uses: ./.github/workflows/web-build.yml", web)
        self.assertNotIn("stage-pages:", ci_web)
        self.assertIn("stage-pages: true", release_web)
        build = jobs(WEB_BUILD)["build"]
        self.assertIn("stage-pages:\n        type: boolean\n        default: false", WEB_BUILD.read_text(encoding="utf-8"))
        self.assertIn("ref: ${{ github.sha }}", build)
        self.assertIn("if: inputs.stage-pages\n        uses: actions/upload-pages-artifact@", build)
        sources = {path: path.read_text(encoding="utf-8") for path in WORKFLOW.parent.glob("*.yml")}
        self.assertEqual(sum(source.count("trunk build --release --locked") for source in sources.values()), 1)
        self.assertEqual({path for path, source in sources.items() if "actions/deploy-pages@" in source}, {PAGES_RELEASE})

    def test_standalone_nightly_packages_run_on_schedule_or_manual_main_dispatch(self):
        source = NIGHTLY.read_text(encoding="utf-8")
        triggers = source.split("\non:\n", 1)[1].split("\npermissions:\n", 1)[0].strip()
        self.assertEqual(triggers, "schedule:\n    - cron: '23 6 * * *'\n  workflow_dispatch:")
        self.assertNotIn("\n  schedule:", WORKFLOW.read_text(encoding="utf-8"))
        self.assertTrue({"nightly-packages", "nightly-release"}.isdisjoint(jobs()))
        package = jobs(NIGHTLY)["nightly-packages"]
        self.assertFalse(needs(package))
        self.assertIn("uses: ./.github/workflows/desktop-preview.yml", package)
        for event in ("schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                self.assertTrue(job_allowed("nightly-packages", workflow=NIGHTLY, **{
                    "github.event_name": event,
                }))
        self.assertFalse(job_allowed("nightly-packages", workflow=NIGHTLY, **{
            "github.event_name": "workflow_dispatch", "github.ref": "refs/heads/topic",
        }))

    def test_nightly_release_depends_only_on_successful_packaging(self):
        self.assertEqual(needs(jobs(NIGHTLY)["nightly-release"]), {"nightly-packages"})
        self.assertTrue(job_allowed("nightly-release", workflow=NIGHTLY))
        for result in ("failure", "cancelled", "skipped", "in_progress", "", None):
            with self.subTest(result=result):
                self.assertFalse(job_allowed("nightly-release", workflow=NIGHTLY, **{
                    "needs.nightly-packages.result": result,
                }))
        self.assertFalse(job_allowed("nightly-release", workflow=NIGHTLY, cancelled=True))

    def test_desktop_packaging_uses_blacksmith_for_manual_runs_and_callers(self):
        source = DESKTOP_PREVIEW.read_text(encoding="utf-8")
        self.assertIn("  workflow_dispatch:\n  workflow_call:", source)
        package = jobs(DESKTOP_PREVIEW)["package"]
        self.assertIn("runs-on: ${{ matrix.runner }}", package)
        self.assertEqual({platform: (runner, target) for platform, runner, target in re.findall(
            r"^          - platform: (\S+)\n            runner: (\S+)\n            target: (\S+)$",
            package,
            re.MULTILINE,
        )}, {
            "linux-x86_64": ("blacksmith-8vcpu-ubuntu-2204", "x86_64-unknown-linux-gnu"),
            "windows-x64": ("blacksmith-8vcpu-windows-2025", "x86_64-pc-windows-msvc"),
            "macos-aarch64": ("blacksmith-6vcpu-macos-15", "aarch64-apple-darwin"),
            "macos-x86_64": ("blacksmith-6vcpu-macos-15", "x86_64-apple-darwin"),
        })

    @unittest.skipUnless(os.name == "posix" and shutil.which("bash") and shutil.which("sha256sum"),
                         "requires Bash and sha256sum")
    def test_release_draft_collects_and_checksums_intel_macos_assets(self):
        release = WORKFLOW.with_name("release.yml")
        script = shell_step(jobs(release)["draft"], "Verify checksums and collect release assets")
        with tempfile.TemporaryDirectory(prefix="pcbcraft-release-assets-") as temporary:
            root = Path(temporary)
            packages = root / "packages"
            assets = {
                "linux-x86_64": (".AppImage", ".tar.gz", ".deb", ".rpm", "-cli.tar.gz"),
                "windows-x64": (".zip", "-cli.zip"),
                "macos-aarch64": (".dmg", "-cli.zip"),
                "macos-x86_64": (".dmg", "-cli.zip"),
            }
            for platform, suffixes in assets.items():
                directory = packages / f"pcbcraft-release-{platform}"
                directory.mkdir(parents=True)
                for suffix in suffixes:
                    path = directory / f"pcbcraft-0.3.0-{platform}{suffix}"
                    path.write_text(platform, encoding="utf-8")
                subprocess.run(["bash", "-c", "sha256sum -- * > SHA256SUMS.txt"], cwd=directory, check=True)

            result = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
                                    cwd=root, env={**os.environ, "RELEASE_VERSION": "0.3.0"},
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            published = {path.name for path in (root / "release").iterdir()}
            for filename in (
                "pcbcraft-0.3.0-macos-x86_64.dmg",
                "pcbcraft-0.3.0-macos-x86_64-cli.zip",
                "pcbcraft-macos-x86_64.dmg",
                "pcbcraft-macos-x86_64-cli.zip",
            ):
                self.assertIn(filename, published)
            subprocess.run(["sha256sum", "--check", "--strict", "SHA256SUMS.txt"],
                           cwd=root / "release", check=True, capture_output=True)

    def revision_check(self, *, latest="42\tv0.1.1", tagged="a" * 40, failed="", release_id="42"):
        """Exercise the final release check with a local stand-in for GitHub."""
        script = shell_step(jobs(PAGES_RELEASE)["pages-deploy"], "Check current stable release and tagged revision")
        with tempfile.TemporaryDirectory(prefix="pcbcraft-pages-gate-") as temporary:
            directory = Path(temporary)
            stub = directory / "gh"
            stub.write_text(textwrap.dedent("""\
                #!/bin/sh
                case "$2" in
                    */releases/latest) kind=latest; value=$TEST_LATEST ;;
                    */releases/tags/v0.1.1) kind=release; value=42 ;;
                    */commits/refs/tags/v0.1.1) kind=tag; value=$TEST_TAGGED ;;
                    *) exit 2 ;;
                esac
                test "$kind" != "$TEST_FAILED" || exit 1
                printf '%s\\n' "$value"
                """), encoding="utf-8")
            stub.chmod(0o700)
            output = directory / "outputs"
            environment = {**os.environ, "PATH": str(directory) + os.pathsep + os.defpath,
                           "GITHUB_REPOSITORY": "example/pcbcraft", "GITHUB_OUTPUT": str(output),
                           "GITHUB_SHA": "a" * 40, "PAGES_RELEASE_ID": release_id, "PAGES_RELEASE_TAG": "v0.1.1",
                           "TEST_LATEST": latest, "TEST_TAGGED": tagged, "TEST_FAILED": failed}
            result = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
                                    env=environment, capture_output=True, text=True)
            return result, output.read_text(encoding="utf-8") if output.exists() else ""

    @unittest.skipIf(os.name == "nt", "the deployment check runs on Ubuntu's bash")
    def test_manual_pages_dispatch_resolves_release_id_and_keeps_latest_tag_guard(self):
        result, output = self.revision_check(release_id="")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output, "current=true\n")
        result, output = self.revision_check(release_id="", latest="43\tv0.2.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output, "")
        result, output = self.revision_check(release_id="", failed="release")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(output, "")

    @unittest.skipIf(os.name == "nt", "the deployment check runs on Ubuntu's bash")
    def test_superseded_releases_skip_and_moved_tags_or_api_failures_cannot_publish(self):
        result, output = self.revision_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output, "current=true\n")
        for latest in ("43\tv0.1.2", "42\tv0.1.2"):
            result, output = self.revision_check(latest=latest)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(output, "")
        for options in ({"tagged": "b" * 40}, {"failed": "latest"}, {"failed": "tag"}):
            result, output = self.revision_check(**options)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(output, "")
        deploy = jobs(PAGES_RELEASE)["pages-deploy"]
        self.assertIn("if: steps.revision.outputs.current == 'true'\n        uses: actions/deploy-pages@", deploy)

    @unittest.skipIf(os.name == "nt", "the release tag check runs on Ubuntu's bash")
    def test_web_build_qualifies_the_exact_stable_workspace_version(self):
        script = shell_step(jobs(WEB_BUILD)["build"], "Verify the release tag matches the workspace version")
        with tempfile.TemporaryDirectory(prefix="pcbcraft-pages-version-") as temporary:
            manifest = Path(temporary) / "Cargo.toml"
            manifest.write_text('[workspace.package]\nversion = "0.1.1"\n\n[package]\nversion = "0.2.0"\n', encoding="utf-8")
            for tag, allowed in (("v0.1.1", True), ("v0.2.0", False), ("nightly", False), ("v0.1.1-rc.1", False)):
                with self.subTest(tag=tag):
                    result = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
                                            cwd=temporary, env={**os.environ, "PAGES_RELEASE_TAG": tag},
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode == 0, allowed, result.stderr)


if __name__ == "__main__":
    unittest.main()
