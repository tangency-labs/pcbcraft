"""Exercise exact-commit release publication without writing to GitHub."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent


@unittest.skipUnless(os.name == "posix" and shutil.which("bash") and shutil.which("jq"), "requires Bash and jq")
class ReleasePublishTests(unittest.TestCase):
    """Only a mutable draft for the selected commit can publish or dispatch Pages."""

    def publish(self, *, version="0.2.0", branch_sha="built-sha", tagged_sha="", release=None, dispatch_fails=False, publish_fails=False):
        """Run the actual publisher against a recording GitHub CLI stub."""
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = {"tag_name": f"v{version}", "draft": True, "target_commitish": "built-sha"}
            if release is not None:
                fixture.update(release)
            stub = root / "gh"
            stub.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, sys\n"
                "args = sys.argv[1:]\n"
                "with open('calls', 'a') as stream: print(json.dumps(args), file=stream)\n"
                "if args[:2] == ['api', '--paginate']: print(os.environ['FIXTURE_RELEASES'])\n"
                "elif args[0] == 'api' and 'git/ref/heads/release' in args[1]: print(os.environ['FIXTURE_BRANCH'])\n"
                "elif args[0] == 'api' and 'git/matching-refs/tags' in args[1]:\n"
                "    print(json.dumps([{'ref': 'refs/tags/v' + os.environ['RELEASE_VERSION']}] if os.environ['FIXTURE_TAG'] else []))\n"
                "elif args[0] == 'api' and 'commits/refs/tags' in args[1]: print(os.environ['FIXTURE_TAG'])\n"
                "elif args[:2] == ['release', 'edit']: sys.exit(int(os.environ['FIXTURE_PUBLISH_FAILS']))\n"
                "elif args[:2] == ['workflow', 'run']: sys.exit(int(os.environ['FIXTURE_DISPATCH_FAILS']))\n"
                "else: sys.exit('Unexpected call: ' + repr(args))\n", encoding="utf-8")
            stub.chmod(0o700)
            env = {**os.environ, "PATH": str(root) + os.pathsep + os.environ["PATH"],
                   "GITHUB_REPOSITORY": "tangency-labs/pcbcraft", "GITHUB_SHA": "newer-main-sha",
                   "RELEASE_SHA": "built-sha", "RELEASE_VERSION": version,
                   "FIXTURE_BRANCH": branch_sha, "FIXTURE_TAG": tagged_sha,
                   "FIXTURE_RELEASES": json.dumps([fixture]), "FIXTURE_DISPATCH_FAILS": str(int(dispatch_fails)),
                   "FIXTURE_PUBLISH_FAILS": str(int(publish_fails))}
            result = subprocess.run(["bash", str(ROOT / "scripts/ci/publish-release.sh")],
                                    cwd=root, env=env, capture_output=True, text=True)
            calls = [json.loads(line) for line in (root / "calls").read_text().splitlines()]
            return result, [args for args in calls if args[0] != "api"]

    def test_stable_release_publishes_then_dispatches_browser_at_exact_tag(self):
        result, calls = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [
            ["release", "edit", "v0.2.0", "--repo", "tangency-labs/pcbcraft", "--draft=false"],
            ["workflow", "run", "pages-release.yml", "--repo", "tangency-labs/pcbcraft", "--ref", "v0.2.0"],
        ])

    def test_rc_publication_does_not_deploy_stable_browser(self):
        result, calls = self.publish(version="0.2.0-rc.1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][:3], ["release", "edit", "v0.2.0-rc.1"])

    def test_moved_source_wrong_draft_or_tag_and_published_release_cannot_publish(self):
        for inputs in ({"branch_sha": "new-sha"}, {"tagged_sha": "wrong-sha"},
                       {"release": {"draft": False}}, {"release": {"immutable": True}},
                       {"release": {"target_commitish": "wrong-sha"}}, {"release": {"tag_name": "v0.3.0"}}):
            with self.subTest(inputs=inputs):
                result, calls = self.publish(**inputs)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(calls)

    def test_matching_existing_tag_can_publish(self):
        result, calls = self.publish(tagged_sha="built-sha", release={"target_commitish": "release"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls[0][:2], ["release", "edit"])

    def test_failed_publication_does_not_dispatch_browser(self):
        result, calls = self.publish(publish_fails=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual([args[0] for args in calls], ["release"])

    def test_browser_dispatch_failure_is_visible_after_publication(self):
        result, calls = self.publish(dispatch_fails=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual([args[0] for args in calls], ["release", "workflow"])
        self.assertIn("is published. Run Publish web app", result.stderr)


if __name__ == "__main__":
    unittest.main()
