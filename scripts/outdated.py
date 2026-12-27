#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""List the newer releases of MASON's dependencies, for its `deps` schedule.

    python3 -I scripts/outdated.py [--recorded DIR]

Run from the repository root. It prints one line per newer release, tab separated: ecosystem,
name, from, to, published (Unix seconds), notes URL (decision 1409). The ecosystems are:

    cargo           direct dependencies of the workspace's members, at the versions in Cargo.lock
    swift           clients/swift/Package.resolved
    gradle          the versions named in the Compose build files
    github-actions  the pinned actions, at the release in the trailing comment

It only reads public registries. A request carries a package's name (and, for Maven, one of the
registry's own versions) and a generic User-Agent, nothing else. If a registry cannot be reached
the whole list fails: nothing is printed and the exit status is 1. What cannot be listed (a
version that is not dotted numbers, a field outside the format's characters) is left out with a
line on stderr.

`--recorded DIR` answers every request from DIR/<host>/<path> (the query string is ignored)
instead of the network. A file ending `.404` there is a "not found" answer; a request with
neither file fails like an unreachable registry. A recorded HEAD answer is the Last-Modified
date.
"""

import argparse
import calendar
import email.utils
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

USER_AGENT = "outdated-dependency-list/1"
TIMEOUT_S = 30
# crates.io asks automated clients for at most one request a second.
CRATES_PAUSE_S = 1.0

CRATES = "https://crates.io/api/v1/crates"
GITHUB = "https://api.github.com/repos"
# (repository, the page of one release). Asked in this order.
MAVEN = [
    ("https://repo1.maven.org/maven2",
     "https://central.sonatype.com/artifact/{group}/{artifact}/{version}"),
    ("https://dl.google.com/dl/android/maven2",
     "https://maven.google.com/web/index.html#{group}:{artifact}:{version}"),
    ("https://plugins.gradle.org/m2",
     "https://plugins.gradle.org/plugin/{plugin}/{version}"),
]


class Unreachable(Exception):
    pass


def warn(text):
    print("outdated: " + text, file=sys.stderr)


class Web:
    """The registries, or the recorded answers standing in for them."""

    def __init__(self, recorded):
        self.recorded = recorded
        self.last_crates = 0.0

    def get(self, url):
        """The body, or None when the registry says there is no such thing."""
        return self._ask(url, "GET")

    def last_modified(self, url):
        """The Last-Modified header of `url` ("" if it has none), or None when not found."""
        return self._ask(url, "HEAD")

    def _ask(self, url, method):
        if self.recorded:
            return self._replay(url)
        if url.startswith(CRATES):
            time.sleep(max(0.0, self.last_crates + CRATES_PAUSE_S - time.monotonic()))
            self.last_crates = time.monotonic()
        request = urllib.request.Request(url, method=method, headers={"User-Agent": USER_AGENT})
        try:
            with urllib.request.urlopen(request, timeout=TIMEOUT_S) as answer:
                if method == "HEAD":
                    return answer.headers.get("Last-Modified", "")
                return answer.read().decode("utf-8")
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            raise Unreachable("%s answered %d" % (url, error.code))
        except (OSError, ValueError) as error:
            raise Unreachable("%s: %s" % (url, error))

    def _replay(self, url):
        parts = urllib.parse.urlsplit(url)
        path = os.path.join(self.recorded, parts.netloc, *parts.path.strip("/").split("/"))
        if os.path.isfile(path):
            return read(path)
        if os.path.isfile(path + ".404"):
            return None
        raise Unreachable("%s: no recorded answer" % url)


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def numbers(version):
    """A dotted numeric version as a comparable tuple, or None (a pre-release, a word). The
    same versions as `mason_core::deps` reads."""
    match = re.fullmatch(r"v?([0-9]+(?:\.[0-9]+)*)", version)
    if not match:
        return None
    parts = [int(p) for p in match.group(1).split(".")]
    return tuple(parts + [0] * (8 - len(parts)))


def newer(have, releases):
    """Of `releases` [(version, anything)], those newer than `have`, oldest first, one each."""
    base = numbers(have)
    found = {}
    for version, extra in releases:
        n = numbers(version)
        if n is not None and n > base:
            found.setdefault(n, (version, extra))
    return [found[n] for n in sorted(found)]


def unix(date):
    """Unix seconds of a registry's ISO 8601 date, or None."""
    match = re.match(r"(\d{4}-\d\d-\d\d)T(\d\d:\d\d:\d\d)(\.\d+)?(Z|[+-]\d\d:\d\d)$", date or "")
    if not match:
        return None
    seconds = calendar.timegm(time.strptime(match.group(1) + " " + match.group(2),
                                            "%Y-%m-%d %H:%M:%S"))
    zone = match.group(4)
    if zone != "Z":
        offset = int(zone[1:3]) * 3600 + int(zone[4:]) * 60
        seconds += -offset if zone[0] == "+" else offset
    return seconds


# ---- what the tree depends on: each returns [(name, from, ...)] ----


def cargo_dependencies(root):
    """(name, locked version) of every registry dependency a workspace member names. Read from
    Cargo.lock, which needs no cargo and no TOML library. The workspace-hack's list is made by a
    script from the others' trees, so it is not a member's own choice."""
    packages = []
    for block in read(os.path.join(root, "Cargo.lock")).split("[[package]]")[1:]:
        name = re.search(r'^name = "([^"]+)"', block, re.M).group(1)
        version = re.search(r'^version = "([^"]+)"', block, re.M).group(1)
        source = re.search(r'^source = "([^"]+)"', block, re.M)
        deps = re.search(r"^dependencies = \[\n(.*?)^\]", block, re.M | re.S)
        packages.append((name, version, source.group(1) if source else None,
                         re.findall(r'"([^"]+)"', deps.group(1)) if deps else []))
    versions = {}
    for name, version, source, _ in packages:
        versions.setdefault(name, []).append((version, source))
    found = set()
    for name, _, source, deps in packages:
        if source is not None or name == "mason-workspace-hack":
            continue
        for entry in deps:
            # "name", or "name version ..." when the lock holds more than one.
            words = entry.split()
            for version, dep_source in versions.get(words[0], []):
                if len(words) > 1 and version != words[1]:
                    continue
                if dep_source is None:
                    continue
                if dep_source.startswith("registry+https://github.com/rust-lang/crates.io-index"):
                    found.add((words[0], version))
                else:
                    warn("cargo %s: not from crates.io, not listed" % words[0])
    return sorted(found)


def swift_dependencies(root):
    """(identity, version, owner/repo) of each pin."""
    found = []
    for pin in json.loads(read(os.path.join(root, "clients/swift/Package.resolved")))["pins"]:
        repo = re.match(r"https://github\.com/([^/]+/[^/]+?)(?:\.git)?/?$", pin["location"])
        version = pin["state"].get("version")
        if repo and version:
            found.append((pin["identity"], version, repo.group(1)))
        else:
            warn("swift %s: no version, or not on GitHub, not listed" % pin["identity"])
    return found


def gradle_dependencies(root):
    """(name, version, group, artifact, plugin id) of each version a build file names."""
    found = {}

    def add(name, version, group, artifact, plugin=""):
        found[(name, version)] = (name, version, group, artifact, plugin)

    for folder, dirs, files in os.walk(os.path.join(root, "clients/compose")):
        dirs[:] = sorted(d for d in dirs if d != "build" and not d.startswith("."))
        for file in sorted(files):
            if not file.endswith(".gradle.kts"):
                continue
            text = re.sub(r"(?m)^\s*//.*$", "", read(os.path.join(folder, file)))
            # "group:artifact:version"
            for group, artifact, version in re.findall(
                    r'"([A-Za-z0-9_.-]+):([A-Za-z0-9_.-]+):([0-9][^"$:]*)"', text):
                add(group + ":" + artifact, version, group, artifact)
            # id("x") version "y" and kotlin("jvm") version "y"
            for kind, plugin, version in re.findall(
                    r'\b(id|kotlin)\("([^"]+)"\)\s+version\s+"([^"]+)"', text):
                if kind == "kotlin":
                    plugin = "org.jetbrains.kotlin." + plugin
                add(plugin, version, plugin, plugin + ".gradle.plugin", plugin)
            # The ProGuard that Compose's release build downloads.
            for version in re.findall(r'proguard\s*\{[^}]*?version\.set\("([^"]+)"\)', text):
                add("com.guardsquare:proguard-gradle", version,
                    "com.guardsquare", "proguard-gradle")
    return [found[k] for k in sorted(found)]


def action_pins(root):
    """(owner/repo, release) of each action pinned to a commit."""
    found = set()
    folders = [os.path.join(root, ".github", d) for d in ("workflows", "actions")]
    for top in folders:
        for folder, _, files in os.walk(top):
            for file in files:
                if not file.endswith((".yml", ".yaml")):
                    continue
                for line in read(os.path.join(folder, file)).splitlines():
                    pin = re.match(
                        r"\s*(?:-\s+)?uses:\s*([^/\s]+/[^/@\s]+)[^@\s]*@[0-9a-f]{40}"
                        r"(?:\s+#\s*(\S+))?", line)
                    if pin:
                        found.add((pin.group(1), pin.group(2) or ""))
    return sorted(found)


# ---- what is newer: each yields (name, from, to, published, notes) ----


def cargo_releases(web, name, have):
    body = web.get("%s/%s/versions" % (CRATES, urllib.parse.quote(name)))
    if body is None:
        warn("cargo %s: crates.io does not have it" % name)
        return
    # Build metadata (`+spec-1.1.0`) is not part of the version's order, and the schedule
    # reads dotted numbers only.
    have = have.split("+")[0]
    releases = [(v["num"].split("+")[0], v.get("created_at"))
                for v in json.loads(body)["versions"] if not v.get("yanked")]
    for to, date in newer(have, releases):
        yield name, have, to, unix(date), "https://crates.io/crates/%s/%s" % (name, to)


def github_releases(web, ecosystem, name, have, repo):
    # The newest 100 releases: enough to hold the newest patch and minor of anything recent.
    body = web.get("%s/%s/releases?per_page=100" % (GITHUB, repo))
    if body is None:
        warn("%s %s: GitHub has no releases for %s" % (ecosystem, name, repo))
        return
    releases = [(r["tag_name"], r) for r in json.loads(body)
                if not r.get("draft") and not r.get("prerelease")]
    prefix = "v" if have.startswith("v") else ""
    for tag, release in newer(have, releases):
        yield (name, have, prefix + tag.lstrip("v"), unix(release.get("published_at")),
               release.get("html_url") or "")


def maven_releases(web, name, have, group, artifact, plugin):
    path = "%s/%s" % (group.replace(".", "/"), artifact)
    for repository, page in MAVEN:
        body = web.get("%s/%s/maven-metadata.xml" % (repository, path))
        if body is None:
            continue
        releases = [(v, None) for v in re.findall(r"<version>\s*([^<\s]+)\s*</version>", body)]
        for to, _ in newer(have, releases):
            # Maven's index has no dates; the date of the release's POM is when it was put there.
            modified = web.last_modified(
                "%s/%s/%s/%s-%s.pom" % (repository, path, to, artifact, to))
            date = email.utils.parsedate_tz(modified or "")
            yield (name, have, to, email.utils.mktime_tz(date) if date else None,
                   page.format(group=group, artifact=artifact, version=to,
                               plugin=plugin or artifact))
        return
    warn("gradle %s: no Maven repository has it" % name)


# ---- the list ----

# The characters the schedule accepts (crates/core/src/deps.rs).
WORD = re.compile(r"[A-Za-z0-9@/._+:~-]+")


def line(ecosystem, name, have, to, published, notes):
    """The release's line, or None (said on stderr) when it does not fit the format."""
    what = "%s %s %s -> %s" % (ecosystem, ascii(name), ascii(have), ascii(to))
    if not (len(name) <= 200 and len(have) <= 64 and len(to) <= 64
            and all(WORD.fullmatch(s) for s in (name, have, to))):
        warn("%s: a name or version has unexpected characters, not listed" % what)
        return None
    if published is None:
        warn("%s: the registry gives no date, not listed" % what)
        return None
    if notes and not (len(notes) <= 500 and notes.startswith(("https://", "http://"))
                      and all("!" <= c <= "~" and c not in '<>`"' for c in notes)):
        warn("%s: the notes link has unexpected characters, left out" % what)
        notes = ""
    return "\t".join((ecosystem, name, have, to, "%d" % published, notes))


def dotted(ecosystem, name, version):
    if numbers(version.split("+")[0]) is not None:
        return True
    warn("%s %s: the version %s is not dotted numbers, not listed"
         % (ecosystem, name, ascii(version)))
    return False


def outdated(web, root):
    for name, have in cargo_dependencies(root):
        if dotted("cargo", name, have):
            for found in cargo_releases(web, name, have):
                yield ("cargo",) + found
    for name, have, repo in swift_dependencies(root):
        if dotted("swift", name, have):
            for found in github_releases(web, "swift", name, have, repo):
                yield ("swift",) + found
    for name, have, group, artifact, plugin in gradle_dependencies(root):
        if dotted("gradle", name, have):
            for found in maven_releases(web, name, have, group, artifact, plugin):
                yield ("gradle",) + found
    for repo, have in action_pins(root):
        if dotted("github-actions", repo, have):
            for found in github_releases(web, "github-actions", repo, have, repo):
                yield ("github-actions",) + found


def main():
    args = argparse.ArgumentParser(description="List MASON's outdated dependencies.")
    args.add_argument("--recorded", metavar="DIR", help="answer requests from DIR, no network")
    web = Web(args.parse_args().recorded)
    try:
        # All of it first: a list that fails part way prints nothing.
        lines = [line(*found) for found in outdated(web, ".")]
    except Unreachable as error:
        warn("a registry could not be reached, so there is no list: %s" % error)
        return 1
    for text in lines:
        if text:
            print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
