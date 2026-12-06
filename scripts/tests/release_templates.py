#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Checks release templates against the release contract.

Usage: python3 -I scripts/tests/release_templates.py FILE...   (FILE: *.yml or *.toml)
Rules are chosen from the file's base name, so a copy keeps being checked as its original.
YAML is converted with ruby (psych ships with macOS); TOML is read with tomllib. actionlint
runs when it is on PATH; it is never fetched.
"""
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

UPLOAD = ["altool", "--upload-app", "appDistributionUpload", "publishReleaseBundle",
          "gh release upload"]
FORBIDDEN = [r"gh release (create|edit|publish|delete)", r"draft:\s*false", r"--draft=false",
             r"make_latest", r"--latest", r"action-gh-release", r"production",
             r"submit-for-review", r"submit_for_review", r"reviewSubmission", r"promote",
             r"gh api"]
STORE = {"macos-appstore", "ios-testflight", "android-firebase"}
BUILD_TOKENS = {
    "cli-multi-os": [],
    "macos-app": ["CFBundleVersion", "CURRENT_PROJECT_VERSION"],
    "macos-appstore": ["CURRENT_PROJECT_VERSION"],
    "ios-testflight": ["CURRENT_PROJECT_VERSION"],
    "android-firebase": ["versionCode"],
    "compose-desktop": ["packageBuildVersion"],
}
VERIFY_TOKENS = {
    "cli-multi-os": ["minisign -V"],
    "macos-app": ["codesign --verify", "stapler validate"],
    "macos-appstore": ["pkgutil --check-signature"],
    "ios-testflight": ["codesign --verify"],
    "android-firebase": ["$apksigner\" verify"],
    "compose-desktop": ["$signtool\" verify", "minisign -V"],
}


def load_toml(text):
    """tomllib when this Python has it (3.11+), else a reader for the flat tables these files use."""
    try:
        import tomllib
    except ModuleNotFoundError:
        out, cur = {}, None
        for raw in text.splitlines():
            line = raw.strip()
            m = re.match(r"^\[([A-Za-z0-9_.-]+)\]$", line)
            if m:
                cur = out.setdefault(m.group(1), {})
                continue
            m = re.match(r'^([A-Za-z0-9_-]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^#\s]+))', line)
            if m and cur is not None:
                v = m.group(2) if m.group(2) is not None else m.group(3)
                cur[m.group(1)] = v.replace("\\\\", "\\") if m.group(2) is not None else v
            elif line and not line.startswith("#"):
                raise ValueError(f"cannot read TOML line: {line!r}")
        return out
    return tomllib.loads(text)


def load_yaml(path):
    out = subprocess.run(
        ["ruby", "-ryaml", "-rjson", "-e", "puts JSON.generate(YAML.safe_load(File.read(ARGV[0])))", str(path)],
        capture_output=True, text=True)
    if out.returncode != 0:
        raise ValueError("YAML does not parse: " + out.stderr.strip())
    return json.loads(out.stdout)


def reaches(jobs, name, target, seen=None):
    seen = seen or set()
    needs = jobs[name].get("needs", [])
    needs = [needs] if isinstance(needs, str) else needs
    for n in needs:
        if n == target or (n not in seen and n in jobs and reaches(jobs, n, target, seen | {n})):
            return True
    return False


def check_readme(path, problems):
    readme = path.with_name(path.stem + ".README.md")
    if not readme.is_file():
        problems.append(f"missing {readme.name}")
        return
    text = readme.read_text()
    for h in ("## Fits", "## Secrets", "## Destinations"):
        if not re.search("^" + re.escape(h) + r"\s*$", text, re.M):
            problems.append(f"{readme.name}: missing section {h}")


def check_toml(path, problems):
    try:
        d = load_toml(path.read_text())
    except Exception as e:  # noqa: BLE001
        problems.append(f"TOML does not parse: {e}")
        return
    if d.get("release", {}).get("tag") != "v{version}-{build}":
        problems.append("train: release.tag must be v{version}-{build}")
    if d.get("draft", {}).get("title") != "{version} (build {build})":
        problems.append("train: draft.title must be {version} (build {build})")

    def walk(x, where=""):
        if isinstance(x, dict):
            for k, v in x.items():
                yield from walk(k, where)
                yield from walk(v, where + "." + str(k))
        elif isinstance(x, list):
            for v in x:
                yield from walk(v, where)
        else:
            yield str(x)
    for s in walk(d):
        if re.search(r"publish|promote|submit|production|public", s, re.I):
            problems.append(f"train: names a forbidden action: {s!r}")


def check_yaml(path, name, problems):
    text = path.read_text()
    code = "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("#"))
    try:
        doc = load_yaml(path)
    except ValueError as e:
        problems.append(str(e))
        return
    on = doc.get("on") or doc.get("true") or doc.get(True) or {}
    inputs = (on.get("workflow_dispatch") or {}).get("inputs", {})
    for k in ("version", "build"):
        if not inputs.get(k, {}).get("required"):
            problems.append(f"(a) input {k} must exist and be required")
    dr = inputs.get("dry_run", {})
    if dr.get("type") != "boolean" or dr.get("default") is not True:
        problems.append("(a) input dry_run must be boolean with default true")
    jobs = doc.get("jobs", {})
    if not jobs or next(iter(jobs)) != "secrets":
        problems.append("(b) the first job must be secrets")
    for j in jobs:
        if j != "secrets" and "secrets" in jobs and not reaches(jobs, j, "secrets"):
            problems.append(f"(b) job {j} does not depend on secrets")
    for tok in BUILD_TOKENS[name]:
        if tok not in code:
            problems.append(f"(c) build number is not written into {tok}")
    n_up = 0
    for jn, job in jobs.items():
        for st in job.get("steps", []):
            if "upload-artifact" in str(st.get("uses", "")):
                n_up += 1
                if "outputs.build" not in str(st.get("with", {}).get("name", "")):
                    problems.append(f"(c) job {jn}: artifact name lacks the build number")
    if n_up == 0:
        problems.append("(c) no upload-artifact step")
    for jn, job in jobs.items():
        dumped = json.dumps(job)
        if any(t in dumped for t in UPLOAD) and "dry_run" not in str(job.get("if", "")):
            problems.append(f"(d) job {jn} uploads but its if does not mention dry_run")
        perms = job.get("permissions", {}) or {}
        if perms.get("contents") == "write" and jn != "draft":
            problems.append(f"(f) job {jn} has contents: write; only draft may")
    if "draft" not in jobs:
        problems.append("(d) no draft job")
    else:
        if "dry_run" not in str(jobs["draft"].get("if", "")):
            problems.append("(d) job draft must be skipped by dry_run")
        if (jobs["draft"].get("permissions") or {}).get("contents") != "write":
            problems.append("(f) job draft needs contents: write")
        if "gh release view" not in json.dumps(jobs["draft"]) or "isDraft" not in json.dumps(jobs["draft"]):
            problems.append("(d) job draft must check the release is a draft")
    if (doc.get("permissions") or {}).get("contents") != "read":
        problems.append("(f) workflow permissions must be contents: read")
    for pat in FORBIDDEN:
        for m in re.finditer(pat, code):
            problems.append(f"(e) forbidden: {m.group(0)!r}")
    for m in re.finditer(r"--track[ =]+[\"']?(\w+)|\btrack:\s*[\"']?(\w+)", code):
        v = m.group(1) or m.group(2)
        if v != "internal":
            problems.append(f"(e) Play track {v!r}; only internal is allowed")
    phases = ["releasable", "build", "draft"] + (["destinations"] if name in STORE else [])
    for ph in phases:
        for st in ("start", "done"):
            if f"::release-step name={ph} status={st}" not in code:
                problems.append(f"(g) missing ::release-step name={ph} status={st}")
    for tok in VERIFY_TOKENS[name]:
        if tok not in code:
            problems.append(f"(h) no verification step: {tok}")
    if name == "android-firebase":
        fb = jobs.get("firebase", {})
        if "needs.secrets.outputs.firebase" not in str(fb.get("if", "")):
            problems.append("(i) job firebase must be gated on needs.secrets.outputs.firebase")
        if not re.search(r"--track internal\b", code):
            problems.append("(e) Play upload must name --track internal")
    if shutil.which("actionlint"):
        r = subprocess.run(["actionlint", str(path)], capture_output=True, text=True)
        if r.returncode != 0:
            problems.append("(l) actionlint: " + (r.stdout + r.stderr).strip())
    else:
        print(f"{path.name}: actionlint SKIPPED (not on PATH)")


def main(files):
    bad = 0
    for f in files:
        path = Path(f)
        problems = []
        head = "\n".join(path.read_text().splitlines()[:3])
        if "SPDX-License-Identifier: MIT" not in head:
            problems.append("missing the MIT SPDX line")
        name = path.stem
        if path.suffix == ".toml":
            check_toml(path, problems)
        elif name in BUILD_TOKENS:
            check_yaml(path, name, problems)
        else:
            problems.append("unknown template name")
        check_readme(path, problems)
        for p in problems:
            print(f"{path.name}: {p}", file=sys.stderr)
        bad += bool(problems)
        if not problems:
            print(f"{path.name}: ok")
    return 1 if bad else 0


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("usage: release_templates.py FILE...")
    sys.exit(main(sys.argv[1:]))
