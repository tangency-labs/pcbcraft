"""Check upstream and fork runner choices across release and CI workflows."""
import ast
from itertools import product
import re
import unittest

from test_pages_gate import jobs, WORKFLOW, WEB_BUILD


def runner(block, ref, variables, stage_pages=False, repository="tangency-labs/pcbcraft", matrix=None, event="push", linux_runner=""):
    """Evaluate the workflow's literal or bounded branch/variable runner expression."""
    value = re.search(r"^    runs-on: (.+)$", block, re.MULTILINE)[1]
    return evaluate(value, ref, variables, stage_pages, repository, matrix, event, linux_runner)


def evaluate(value, ref, variables, stage_pages, repository, matrix, event, linux_runner):
    if not value.startswith("${{"):
        return value
    expression = value[3:-2].strip().replace("github.ref", repr(ref)).replace("inputs.stage-pages", repr(stage_pages))
    expression = expression.replace("github.repository", repr(repository))
    expression = expression.replace("github.event_name", repr(event))
    expression = expression.replace("inputs.linux-runner", repr(linux_runner))
    for key, label in (matrix or {}).items():
        expression = expression.replace("matrix." + key, repr(label))
    expression = re.sub(r"vars\.([A-Z_]+)", lambda match: repr(variables.get(match[1], "")), expression)
    expression = expression.replace("&&", " and ").replace("||", " or ")
    tree = ast.parse(expression, mode="eval")
    allowed = (ast.Expression, ast.BoolOp, ast.And, ast.Or, ast.Compare, ast.Eq, ast.Constant)
    if any(not isinstance(node, allowed) for node in ast.walk(tree)):
        raise ValueError("Unsupported runner expression")
    return eval(compile(tree, str(WORKFLOW), "eval"), {"__builtins__": {}}, {})


class ReleaseRunnerTests(unittest.TestCase):
    """Exercise actual runner expressions with release, main and pull-request contexts."""

    def test_only_shared_host_jobs_queue_together(self):
        local = dict(CI_RUNNER_LINUX_NATIVE="pcbcraft-linux", CI_RUNNER_MACOS="pcbcraft-mac",
                     CI_RUNNER_MACOS_RELEASE="pcbcraft-mac")
        contexts = product(("travle1/pcbcraft", "tangency-labs/pcbcraft"), (True, False),
                           ("push", "workflow_dispatch", "pull_request"), ("main", "release", "topic"))
        for repo, configured, event, branch in contexts:
            hosted = set()
            for filename, job, platforms in (
                ("ci.yml", "linux-tests", [""]),
                ("ci.yml", "macos-tests", [""]),
                ("release.yml", "tests", ["linux", "macos", "windows"]),
                ("desktop-preview.yml", "package", ["linux-x86_64", "macos-universal", "windows-x64"]),
            ):
                block = jobs(WORKFLOW.with_name(filename))[job]
                self.assertIn("      queue: max", block)
                group = re.search(r"^      group: (.+)$", block, re.MULTILINE)[1]
                # Expand the hosted job key without allowing function calls in the evaluator.
                fallback = re.search(r"format\('([^']+)', github.run_id(, matrix.platform)?\)", group)
                for platform in platforms:
                    with self.subTest(repo=repo, event=event, job=job, platform=platform,
                                      branch=branch, configured=configured):
                        matrix = dict(platform=platform, runner="upstream", hosted="hosted")
                        args = ("refs/heads/" + branch, local if configured else {}, False, repo, matrix,
                                event, "pcbcraft-linux-packages" if configured else "")
                        key = fallback[1].format(123, platform if fallback[2] else "")
                        actual = evaluate(group.replace(fallback[0], repr(key)), *args)
                        label = runner(block, *args)
                        if repo == "travle1/pcbcraft" and label.startswith("pcbcraft-"):
                            self.assertEqual(actual, "pcbcraft-local-native")
                        else:
                            self.assertNotEqual(actual, "pcbcraft-local-native")
                            self.assertNotIn(actual, hosted)
                            hosted.add(actual)

    def test_release_uses_blacksmith_except_native_desktop_smoke(self):
        for workflow in (WORKFLOW, WEB_BUILD, WORKFLOW.with_name("release.yml"), WORKFLOW.with_name("pages-release.yml")):
            for name, block in jobs(workflow).items():
                if "runs-on:" not in block:
                    continue
                with self.subTest(workflow=workflow.name, job=name):
                    if "matrix.runner" in block:
                        labels = re.findall(r"^            runner: (\S+)$", block, re.MULTILINE)
                        self.assertEqual(len(labels), 3)
                        self.assertTrue(all(label.startswith("blacksmith-") for label in labels))
                        continue
                    selected = runner(block, "refs/heads/release", {"CI_RUNNER": "custom-linux",
                                      "CI_RUNNER_WINDOWS": "custom-windows", "CI_RUNNER_MACOS": "custom-macos"})
                    if name == "windows-smoke":
                        self.assertEqual(selected, "windows-latest")
                    else:
                        self.assertTrue(selected.startswith("blacksmith-"), selected)

    def test_dedicated_mac_runner_covers_fork_ci_and_both_matrices(self):
        variables = dict(CI_RUNNER_MACOS="pcbcraft-mac", CI_RUNNER_MACOS_RELEASE="pcbcraft-mac")
        for filename, job, platform in (("ci.yml", "macos-tests", None),
                                        ("release.yml", "tests", "macos"),
                                        ("desktop-preview.yml", "package", "macos-universal")):
            block = jobs(WORKFLOW.with_name(filename))[job]
            matrix = dict(platform=platform, runner="upstream", hosted="macos-26")
            for branch in ("main", "release"):
                self.assertEqual(runner(block, "refs/heads/" + branch, variables, repository="fork/pcbcraft", matrix=matrix),
                                 "pcbcraft-mac")

    def test_package_and_test_matrices_select_each_platform(self):
        for filename, job, linux in (("desktop-preview.yml", "package", "ubuntu-22.04"),
                                     ("release.yml", "tests", "ubuntu-24.04")):
            block = jobs(WORKFLOW.with_name(filename))[job]
            rows = re.findall(r"platform: (\S+)\n +runner: (\S+)\n +hosted: (\S+)", block)
            expected = {"linux": linux, "windows": "windows-2025", "macos": "macos-26"}
            self.assertEqual({platform.split("-")[0] for platform, _, _ in rows}, set(expected))
            for platform, label, hosted in rows:
                matrix = {"platform": platform, "runner": label, "hosted": hosted}
                overrides = {"CI_RUNNER_MACOS_RELEASE": "macos-15", "CI_RUNNER_MACOS": "macos-26-intel"}
                for ref in ("refs/heads/main", "refs/heads/release", "refs/heads/topic"):
                    self.assertEqual(runner(block, ref, overrides, matrix=matrix), label)
                    self.assertEqual(runner(block, ref, overrides, repository="fork/pcbcraft", matrix=matrix),
                                     "macos-15" if platform.startswith("macos") else hosted)
                    self.assertEqual(runner(block, ref, {}, repository="fork/pcbcraft", matrix=matrix),
                                     expected[platform.split("-")[0]])

    def test_fork_release_and_pages_default_to_standard_runners(self):
        for workflow in (WORKFLOW, WEB_BUILD, WORKFLOW.with_name("release.yml"), WORKFLOW.with_name("pages-release.yml")):
            for name, block in jobs(workflow).items():
                if "runs-on:" not in block or "matrix.runner" in block:
                    continue
                expected = {"windows-tests": "windows-latest", "windows-smoke": "windows-latest",
                            "macos-tests": "macos-latest"}.get(name, "ubuntu-latest")
                for ref, stage in (("refs/heads/release", False), ("refs/tags/v1.0.0", True)):
                    with self.subTest(workflow=workflow.name, job=name, ref=ref):
                        self.assertEqual(runner(block, ref, {}, stage, "fork/pcbcraft"), expected)

    def test_local_linux_only_for_main_native_push_and_dispatch(self):
        variables = {"CI_RUNNER_LINUX_NATIVE": "pcbcraft-linux"}
        for event, ref, expected in (
            ("push", "refs/heads/main", "pcbcraft-linux"),
            ("workflow_dispatch", "refs/heads/main", "pcbcraft-linux"),
            ("workflow_dispatch", "refs/heads/topic", "ubuntu-latest"),
            ("pull_request", "refs/pull/1/merge", "ubuntu-latest"),
            ("pull_request", "refs/heads/main", "ubuntu-latest"),
            ("merge_group", "refs/heads/main", "ubuntu-latest"),
        ):
            block = jobs(WORKFLOW)["linux-tests"]
            self.assertEqual(runner(block, ref, variables, repository="fork/pcbcraft", event=event), expected)
        for name, block in jobs(WORKFLOW).items():
            if name != "linux-tests":
                self.assertNotIn("CI_RUNNER_LINUX_NATIVE", block)

    def test_local_linux_limits_compilation_independently_of_test_threads(self):
        """Keep the same compiler memory budget for both jobs on pcbcraft-linux."""
        for workflow, job in ((WORKFLOW, "linux-tests"), (WORKFLOW.with_name("release.yml"), "tests")):
            with self.subTest(workflow=workflow.name):
                block = jobs(workflow)[job]
                step = block.split("runner.name == 'pcbcraft-linux'", 1)[1].split("\n      - ", 1)[0]
                self.assertIn('echo "CARGO_BUILD_JOBS=3" >> "$GITHUB_ENV"', step)
                self.assertIn('echo "RUST_TEST_THREADS=6" >> "$GITHUB_ENV"', step)

    def test_linux_release_and_nightly_use_separate_persistent_runners(self):
        tests = jobs(WORKFLOW.with_name("release.yml"))["tests"]
        package = jobs(WORKFLOW.with_name("desktop-preview.yml"))["package"]
        variables = {"CI_RUNNER_LINUX_NATIVE": "pcbcraft-linux"}
        linux = dict(platform="linux", runner="upstream", hosted="ubuntu-24.04")
        jammy = dict(platform="linux-x86_64", runner="upstream", hosted="ubuntu-22.04")
        for branch in ("main", "release", "topic"):
            ref = "refs/heads/" + branch
            self.assertEqual(runner(tests, ref, variables, repository="fork/pcbcraft", matrix=linux,
                                    event="workflow_dispatch"),
                             "ubuntu-24.04" if branch == "topic" else "pcbcraft-linux")
            self.assertEqual(runner(tests, ref, variables, repository="fork/pcbcraft", matrix=linux,
                                    event="pull_request"), "ubuntu-24.04")
        for repo, expected in (("fork/pcbcraft", "pcbcraft-linux-packages"), ("tangency-labs/pcbcraft", "upstream")):
            self.assertEqual(runner(package, "refs/heads/main", variables, repository=repo, matrix=jammy,
                                    linux_runner="pcbcraft-linux-packages"), expected)
        for filename, job in (("nightly.yml", "nightly-packages"), ("release.yml", "packages")):
            self.assertIn("vars.CI_RUNNER_LINUX_PACKAGE", jobs(WORKFLOW.with_name(filename))[job])
        for block in (tests, package):
            self.assertIn("CARGO_TARGET_DIR=$HOME/pcbcraft-target", block)
        self.assertIn("ubuntu:22.04", package)
        self.assertNotIn('"target/release/$program"', package)

    def test_linux_package_runner_builds_one_crate_at_a_time(self):
        package = jobs(WORKFLOW.with_name("desktop-preview.yml"))["package"]
        setup = package.split("- name: Prepare persistent Linux package directory", 1)[1].split("\n      - ", 1)[0]
        self.assertIn("if: runner.environment == 'self-hosted' && runner.name == 'pcbcraft-linux-packages'", setup)
        self.assertIn('echo "CARGO_BUILD_JOBS=1" >> "$GITHUB_ENV"', setup)
        self.assertEqual(package.count("CARGO_BUILD_JOBS="), 1)

    def test_only_self_hosted_mac_packages_tune_artifact_uploads(self):
        package = jobs(WORKFLOW.with_name("desktop-preview.yml"))["package"]
        setup = package.split("- name: Prepare persistent Mac build directory", 1)[1].split("\n      - ", 1)[0]
        self.assertIn("if: runner.os == 'macOS' && runner.environment == 'self-hosted'", setup)
        self.assertIn('echo "ACTIONS_ARTIFACT_UPLOAD_CONCURRENCY=1" >> "$GITHUB_ENV"', setup)
        self.assertIn('echo "ACTIONS_ARTIFACT_UPLOAD_TIMEOUT_MS=2100000" >> "$GITHUB_ENV"', setup)
        self.assertNotIn("ACTIONS_ARTIFACT_UPLOAD_", package.replace(setup, ""))

    def test_mac_parallelism_controls(self):
        ci = jobs(WORKFLOW)["macos-tests"]
        release = jobs(WORKFLOW.with_name("release.yml"))["tests"]
        package = jobs(WORKFLOW.with_name("desktop-preview.yml"))["package"]
        for block in (ci, release):
            self.assertIn("vars.CI_BUILD_JOBS_MACOS", block)
            self.assertIn("runner.environment == 'self-hosted' && vars.CI_TEST_THREADS_MACOS || '2'", block)
            self.assertIn('echo "RUST_TEST_THREADS=$MAC_TEST_THREADS" >> "$GITHUB_ENV"', block)
        self.assertIn("matrix.platform == 'macos' && vars.CI_BUILD_JOBS_MACOS", release)
        self.assertIn("runner.environment == 'self-hosted' && vars.CI_BUILD_JOBS_MACOS || '2'", package)
        self.assertIn('--jobs "$MAC_BUILD_JOBS"', package)

    def test_published_browser_build_uses_blacksmith(self):
        block = jobs(WEB_BUILD)["build"]
        self.assertTrue(runner(block, "refs/tags/v0.2.0", {}, stage_pages=True).startswith("blacksmith-"))

    def test_normal_ci_preserves_defaults_and_custom_runner_variables(self):
        variable = {"windows-tests": "CI_RUNNER_WINDOWS", "macos-tests": "CI_RUNNER_MACOS"}
        default = {"windows-tests": "windows-latest", "macos-tests": "macos-latest",
                   "windows-smoke": "windows-latest"}
        for ref in ("refs/heads/main", "refs/pull/973/merge", "refs/heads/topic", "refs/tags/v0.2.0"):
            for workflow in (WORKFLOW, WEB_BUILD):
                for name, block in jobs(workflow).items():
                    if "runs-on:" not in block:
                        continue
                    with self.subTest(ref=ref, workflow=workflow.name, job=name):
                        self.assertEqual(runner(block, ref, {}), default.get(name, "ubuntu-latest"))
                        variables = {variable.get(name, "CI_RUNNER"): "custom-runner"}
                        self.assertEqual(runner(block, ref, variables),
                                         "windows-latest" if name == "windows-smoke" else "custom-runner")


if __name__ == "__main__":
    unittest.main()
