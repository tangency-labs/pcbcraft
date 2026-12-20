"""Render the version's changelog highlights for a GitHub release."""

from pathlib import Path
import re
import sys


def release_notes(changelog, repository, version):
    # Release candidates share the upcoming stable release's highlights.
    stable = version.partition("-rc.")[0]
    heading = f"### {stable} highlights"
    sections = re.split(r"(?=^#{1,3} )", changelog, flags=re.MULTILINE)
    matches = [section.partition("\n")[2].strip() for section in sections[1:]
               if section.partition("\n")[0].strip() == heading]
    if len(matches) != 1 or not matches[0]:
        raise SystemExit(f"Expected one nonempty '{heading}' section in CHANGELOG.md")

    # GitHub release bodies have no repository-relative link context.
    root = f"https://github.com/{repository}/blob/v{version}/"
    return re.sub(r"\]\((docs/[^)]+)\)", lambda m: f"]({root}{m[1]})", matches[0])


if __name__ == "__main__":
    print(release_notes(Path("CHANGELOG.md").read_text(encoding="utf-8"), *sys.argv[1:]))
