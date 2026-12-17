"""Exercise badge publication against a disposable local remote."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET

SCRIPT = Path(__file__).parent.resolve() / "ci/publish-badge.sh"


@unittest.skipUnless(os.name == "posix" and shutil.which("bash") and shutil.which("git"), "requires POSIX, Bash and Git")
class BadgeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.remote = self.root / "fixture.git"
        subprocess.run(["git", "init", "--quiet", "--bare", self.remote], check=True)
        gh = self.root / "gh"
        gh.write_text("""#!/bin/sh
case "$*" in
    *actions/workflows/ci.yml/runs*branch=main*event=push*per_page=1*) echo "$LATEST" ;;
    *) exit 2 ;;
esac
""")
        gh.chmod(0o755)

    def publish(self, latest):
        env = dict(os.environ, PATH=f"{self.root}{os.pathsep}{os.environ['PATH']}",
                   RUNNER_TEMP=str(self.root), GITHUB_SERVER_URL=str(self.root),
                   GITHUB_REPOSITORY="fixture", LATEST=latest)
        return subprocess.run(["bash", SCRIPT], env=env, capture_output=True, text=True)

    def git(self, *args):
        return subprocess.check_output(["git", "-C", self.remote, *args], text=True).strip()

    def test_latest_push_controls_the_badge(self):
        for latest, label in [("failure", "failing"), ("queued", "queued"),
                              ("in_progress", "building"), ("in_progress", "building"),
                              ("cancelled", "cancelled"), ("success", "passing")]:
            result = self.publish(latest)
            self.assertEqual(result.returncode, 0, result.stderr)
            svg = ET.fromstring(self.git("show", "ci-badge:ci.svg"))
            self.assertEqual(svg.attrib["aria-label"], f"CI: {label}")
            if latest in ("queued", "in_progress"):
                self.assertEqual(svg.find("{*}path").attrib["fill"], "#f2cc60")
        self.assertEqual(self.git("rev-list", "--count", "ci-badge"), "5")
        self.assertEqual(self.git("for-each-ref", "--format=%(refname)"), "refs/heads/ci-badge")
        self.assertNotEqual(self.publish("unexpected").returncode, 0)
        self.assertEqual(self.git("rev-list", "--count", "ci-badge"), "5")
