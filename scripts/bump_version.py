#!/usr/bin/env python3
"""Raise the app's patch version and build number by one, in project.yml and the generated Xcode project.

The release workflow runs this after every merge to main, so 0.0.1 becomes 0.0.2 with the next build number.
Prints the new version, such as 0.0.2.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROJECT_YML = ROOT / "project.yml"
PBXPROJ = ROOT / "Relay.xcodeproj" / "project.pbxproj"

YML_VERSION = re.compile(r"(MARKETING_VERSION: ')(\d+)\.(\d+)\.(\d+)(')")
YML_BUILD = re.compile(r"(CURRENT_PROJECT_VERSION: ')(\d+)(')")
PBX_VERSION = re.compile(r"(MARKETING_VERSION = )\d+\.\d+\.\d+(;)")
PBX_BUILD = re.compile(r"(CURRENT_PROJECT_VERSION = )\d+(;)")


def replace(pattern: re.Pattern[str], text: str, new: str, path: Path, expected: int) -> str:
    result, count = pattern.subn(lambda m: m.group(1) + new + m.group(m.lastindex), text)
    if count != expected:
        sys.exit(f"{path.name}: expected {expected} match(es) of {pattern.pattern}, found {count}")
    return result


def main() -> None:
    yml = PROJECT_YML.read_text()
    version = YML_VERSION.search(yml)
    build = YML_BUILD.search(yml)
    if not version or not build:
        sys.exit("project.yml: MARKETING_VERSION or CURRENT_PROJECT_VERSION not found")
    major, minor, patch = (int(part) for part in version.group(2, 3, 4))
    new_version = f"{major}.{minor}.{patch + 1}"
    new_build = str(int(build.group(2)) + 1)

    yml = replace(YML_VERSION, yml, new_version, PROJECT_YML, 1)
    yml = replace(YML_BUILD, yml, new_build, PROJECT_YML, 1)
    pbx = PBXPROJ.read_text()
    # The app target's Debug and Release configurations each carry the version.
    pbx = replace(PBX_VERSION, pbx, new_version, PBXPROJ, 2)
    pbx = replace(PBX_BUILD, pbx, new_build, PBXPROJ, 2)

    PROJECT_YML.write_text(yml)
    PBXPROJ.write_text(pbx)
    print(new_version)


if __name__ == "__main__":
    main()
