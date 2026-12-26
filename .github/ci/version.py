#!/usr/bin/env python3
"""Works out and sets the app's version for the Release workflow.

  version.py next [1.2.3]   Print the version to release. Without one given: the
                            version in Cargo.toml if it was never released,
                            otherwise the next patch version.
  version.py set 1.2.3      Write it to every file that holds it, with a changelog
                            entry made from the commits since the last release.
"""

import re
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

SEMVER = re.compile(r"(\d+)\.(\d+)\.(\d+)")
CARGO = Path("Cargo.toml")
LOCK = Path("Cargo.lock")
METAINFO = Path("assets/com.cpupowermanager.App.metainfo.xml")
CHANGELOG = Path("debian/changelog")
MAINTAINER = "JEGLY <jjjegly@gmail.com>"


def git(*args):
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def parse(text):
    match = SEMVER.fullmatch(text)
    if not match:
        sys.exit(f"The version must look like 1.2.3, not '{text}'")
    return tuple(int(part) for part in match.groups())


def current():
    match = re.search(r'^version = "(.+)"$', CARGO.read_text(), re.M)
    return match[1]


def released():
    """Released versions with their tags. Tags before 2.0.0 have no "v"."""
    versions = {}
    for tag in git("tag", "--list").split():
        match = SEMVER.fullmatch(tag.removeprefix("v"))
        if match:
            versions[tuple(int(part) for part in match.groups())] = tag
    return versions


def next_version(wanted):
    done = released()
    if wanted:
        version = parse(wanted.removeprefix("v"))
    else:
        version = parse(current())
        if version in done:
            newest = max(done)
            version = (*newest[:2], newest[2] + 1)
    if done and version <= max(done):
        newest = ".".join(map(str, max(done)))
        sys.exit(f"The version must be higher than the last release, {newest}")
    return ".".join(map(str, version))


def replace(path, pattern, new):
    text, count = re.subn(pattern, lambda _: new, path.read_text(), count=1, flags=re.M)
    if count != 1:
        sys.exit(f"Could not find the version in {path}")
    path.write_text(text)


def set_version(version):
    parse(version)
    old = current()
    if version == old:
        return
    line = f'version = "{version}"'
    replace(CARGO, r'^version = ".+"$', line)
    name = 'name = "cpu-power-manager"\n'
    replace(LOCK, f'^{name}version = ".+"$', name + line)

    now = datetime.now(timezone.utc)
    entry = f'  <releases>\n    <release version="{version}" date="{now:%Y-%m-%d}"/>'
    replace(METAINFO, r"^  <releases>$", entry)

    done = released()
    since = [f"{done[max(done)]}..HEAD"] if done else []
    subjects = git("log", "--no-merges", "--format=%s", *since).splitlines()
    changes = [s for s in subjects if not s.startswith("Release ")] or ["New version"]
    CHANGELOG.write_text(
        f"cpu-power-manager ({version}-1) unstable; urgency=medium\n\n"
        + "".join(f"  * {change}\n" for change in changes)
        + f"\n -- {MAINTAINER}  {now:%a, %d %b %Y %H:%M:%S} +0000\n\n"
        + CHANGELOG.read_text()
    )


def main():
    match sys.argv[1:]:
        case ["next"]:
            print(next_version(""))
        case ["next", wanted]:
            print(next_version(wanted.strip()))
        case ["set", version]:
            set_version(version)
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main()
