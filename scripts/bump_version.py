#!/usr/bin/env python3
"""Set the app's version from the number of changes merged to main, in project.yml and the generated Xcode project.

The version is 0.0.N, where N counts the commits on main's first-parent history since versioning started, leaving
out the release commits this script's workflow adds. Each merged pull request adds one such commit, so the first
merge gives 0.0.1, the next 0.0.2, and so on. Because the number is counted rather than incremented, rerunning
the workflow, a skipped run or two merges handled by one run still land on the right version.

The build number is N + 2, so it stays above build 2, the last one uploaded before automatic versioning.
Prints the version, such as 0.0.2.
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROJECT_YML = ROOT / "project.yml"
PBXPROJ = ROOT / "Relay.xcodeproj" / "project.pbxproj"

# main's last commit before automatic versioning; changes after it are counted.
BASE = "43c1d61ddd894efce691ffb252dd22f2f770572a"
RELEASE_AUTHOR = "github-actions[bot]"
RELEASE_SUBJECT = re.compile(r"chore\(release\): \d+\.\d+\.\d+ \[skip ci\]")
BUILD_OFFSET = 2

YML_VERSION = re.compile(r"(MARKETING_VERSION: ')\d+\.\d+\.\d+(')")
YML_BUILD = re.compile(r"(CURRENT_PROJECT_VERSION: ')\d+(')")
PBX_VERSION = re.compile(r"(MARKETING_VERSION = )\d+\.\d+\.\d+(;)")
PBX_BUILD = re.compile(r"(CURRENT_PROJECT_VERSION = )\d+(;)")


def merged_changes() -> int:
    output = subprocess.run(
        ["git", "log", "--first-parent", "--format=%an%x00%s", f"{BASE}..HEAD"],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    # Git ends each record with a newline; splitlines() would also split on Unicode separators inside a subject.
    subjects = [line for line in output.split("\n") if line]
    releases = 0
    for line in subjects:
        author, subject = line.split("\0", 1)
        if author == RELEASE_AUTHOR and RELEASE_SUBJECT.fullmatch(subject):
            releases += 1
    return len(subjects) - releases


def replace(pattern: re.Pattern[str], text: str, new: str, path: Path, expected: int) -> str:
    result, count = pattern.subn(lambda m: m.group(1) + new + m.group(2), text)
    if count != expected:
        sys.exit(f"{path.name}: expected {expected} match(es) of {pattern.pattern}, found {count}")
    return result


def main() -> None:
    changes = merged_changes()
    version = f"0.0.{changes}"
    build = str(changes + BUILD_OFFSET)

    yml = PROJECT_YML.read_text()
    yml = replace(YML_VERSION, yml, version, PROJECT_YML, 1)
    yml = replace(YML_BUILD, yml, build, PROJECT_YML, 1)
    pbx = PBXPROJ.read_text()
    # The app target's Debug and Release configurations each carry the version.
    pbx = replace(PBX_VERSION, pbx, version, PBXPROJ, 2)
    pbx = replace(PBX_BUILD, pbx, build, PBXPROJ, 2)

    PROJECT_YML.write_text(yml)
    PBXPROJ.write_text(pbx)
    print(version)


if __name__ == "__main__":
    main()
