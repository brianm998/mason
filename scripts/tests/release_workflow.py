#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Static checks of .github/workflows/release.yml against the release contract (task 2244).

Usage: python3 -I scripts/tests/release_workflow.py [WORKFLOW]
YAML is converted with ruby (psych ships with macOS). actionlint runs when it is on PATH; it is
never fetched.
"""
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SECRETS = ["APPLE_CERTIFICATE_P12_BASE64", "APPLE_CERTIFICATE_PASSWORD", "KEYCHAIN_PASSWORD",
           "APPLE_TEAM_ID",
           "MINISIGN_SECRET_KEY", "MINISIGN_PASSWORD"]
FORBIDDEN = [r"action-gh-release", r"generate_release_notes", r"draft:\s*false", r"make_latest",
             r"--draft=false", r"--latest", r"gh release (create|edit|publish|delete)"]


def load_yaml(path):
    out = subprocess.run(
        ["ruby", "-ryaml", "-rjson", "-e",
         "puts JSON.generate(YAML.safe_load(File.read(ARGV[0])))", str(path)],
        capture_output=True, text=True)
    if out.returncode != 0:
        raise SystemExit(f"cannot parse {path}: {out.stderr}")
    return json.loads(out.stdout)


def needs_of(job):
    n = job.get("needs", [])
    return [n] if isinstance(n, str) else list(n)


def reaches(jobs, name, target, seen=None):
    seen = seen or set()
    for n in needs_of(jobs[name]):
        if n == target or (n not in seen and not seen.add(n) and reaches(jobs, n, target, seen)):
            return True
    return False


def check(path):
    text = path.read_text()
    wf = load_yaml(path)
    jobs = wf["jobs"]
    p = []
    on = wf.get("on") or wf.get("true") or {}
    ins = on["workflow_dispatch"]["inputs"]
    for k in ("version", "build"):
        if k not in ins or not ins[k].get("required"):
            p.append(f"input {k} missing or not required")
    d = ins.get("dry_run", {})
    if d.get("type") != "boolean" or d.get("default") is not True:
        p.append("input dry_run must be a boolean defaulting to true")
    for pat in FORBIDDEN:
        if re.search(pat, text):
            p.append(f"forbidden pattern {pat}")
    if wf.get("permissions") != {"contents": "read"}:
        p.append("workflow permissions must be contents: read")
    writers = [n for n, j in jobs.items() if "write" in json.dumps(j.get("permissions", {}))]
    if writers != ["upload"]:
        p.append(f"contents: write only on upload, found {writers}")

    cs = jobs.get("check-secrets")
    if not cs:
        p.append("no check-secrets job")
    else:
        body = json.dumps(cs)
        for s in SECRETS:
            if f"secrets.{s}" not in body:
                p.append(f"check-secrets does not read {s}")
        if needs_of(cs) or "if" in cs:
            p.append("check-secrets must be first and unconditional")
        for n in jobs:
            if n != "check-secrets" and not reaches(jobs, n, "check-secrets"):
                p.append(f"job {n} does not depend on check-secrets")

    v = jobs["version"]["steps"]
    vs = json.dumps(v)
    if "release-version.sh --build" not in vs or "has no build number" not in vs:
        p.append("version job must read --build and fail when it is empty")
    if "${{ inputs." in "\n".join(s.get("run", "") for j in jobs.values() for s in j.get("steps", [])):
        p.append("inputs must go through env, not inline in run")

    up = jobs.get("upload")
    if not up:
        p.append("no upload job")
    else:
        steps = up["steps"]
        names = [s.get("name", "") for s in steps]
        runs = [s.get("run", "") for s in steps]
        i_draft = next((i for i, r in enumerate(runs) if "isDraft" in r), None)
        i_up = next((i for i, r in enumerate(runs) if "gh release upload" in r and "--clobber" in r), None)
        i_exp = next((i for i, r in enumerate(runs) if "EXPECTED-ASSETS-BEGIN" in r), None)
        if None in (i_draft, i_up, i_exp):
            p.append("upload needs the isDraft check, the expected-assets check and gh release upload --clobber")
        else:
            if not i_draft < i_up:
                p.append("isDraft must be checked before the upload")
            if not i_exp < i_up:
                p.append("expected assets must be checked before the upload")
            for i in (i_draft, i_up):
                if "dry_run != 'true'" not in steps[i].get("if", ""):
                    p.append(f"step '{names[i]}' must be skipped on a dry run")
        if "contents" not in up.get("permissions", {}):
            p.append("upload lacks permissions")

    bm = (ROOT / "scripts/bundle-monitor.sh").read_text()
    if "MASON_BUILD_NUMBER" not in bm or "CFBundleVersion" not in bm:
        p.append("bundle-monitor.sh does not set CFBundleVersion from MASON_BUILD_NUMBER")
    if "MASON_BUILD_NUMBER" not in json.dumps(jobs["macos-package"]):
        p.append("macos-package does not pass MASON_BUILD_NUMBER")

    # jpackage strips the java launcher; the compose e2e jobs must test for libjvm / jvm.dll.
    for job in ("compose-deb-e2e", "compose-msi-e2e"):
        js = json.dumps(jobs.get(job, {}))
        if re.search(r"bin[/\\]+java(\.exe)?(?![\w.])", js):
            p.append(f"{job} tests for bin/java, which jpackage strips from the runtime")
    if "if dpkg -L" in json.dumps(jobs.get("compose-deb-e2e", {})).replace("\\n", "\n"):
        p.append("compose-deb-e2e uses dpkg -L as the removal probe; dpkg -L succeeds for a removed package; use dpkg-query Status")
    if "libjvm.so" not in json.dumps(jobs.get("compose-deb-e2e", {})):
        p.append("compose-deb-e2e must check lib/runtime/lib/server/libjvm.so")
    if "jvm.dll" not in json.dumps(jobs.get("compose-msi-e2e", {})):
        p.append("compose-msi-e2e must check runtime\\bin\\server\\jvm.dll")
    if re.search(r"if\s+dpkg\s+-L", text):
        p.append("'if dpkg -L' is not an installed test: a removed package with kept config still lists files")
    if "dpkg-query" not in json.dumps(jobs.get("compose-deb-e2e", {})):
        p.append("compose-deb-e2e must test the dpkg-query Status after removal")
    if "if ! " not in (ROOT / "clients/compose/packaging/name-installers.sh").read_text():
        p.append("name-installers.sh must make the .deb's xdg menu calls best-effort")

    # One name set for the App Store Connect key, in every file that names it (task 2301).
    asc = ["ASC_KEY_P8", "ASC_KEY_ID", "ASC_ISSUER_ID"]
    toml = (ROOT / ".mason/release.toml").read_text()
    other = ROOT / ".github/workflows/ios-testflight.yml"
    # A remote run before this change lands carries the base branch's workflows (the trust
    # overlay, as in s1110 and s1631): the workflow text is checked only where it is this tree's.
    overlay = (ROOT / ".mason/run.json").exists() and "secrets.ASC_KEY_P8" not in text
    if overlay:
        print("release_workflow: base branch release.yml in this snapshot; its secret names not checked")
    own = "" if overlay else text
    for n in asc:
        if not overlay and f"secrets.{n}" not in own:
            p.append(f"release.yml does not read {n}")
        if other.exists() and f"secrets.{n}" not in other.read_text():
            p.append(f"ios-testflight.yml does not read {n}")
        if f'name = "{n}"' not in toml:
            p.append(f"release.toml does not list {n}")
    for old in ("APPLE_API_KEY_P8_BASE64", "secrets.APPLE_API_KEY_ID", "secrets.APPLE_API_ISSUER_ID"):
        if old in own or old in toml:
            p.append(f"{old} is the retired name of an App Store Connect secret")

    # Every secret the setup prompt's table lists is read by some workflow or template.
    reads = set()
    for f in [*(ROOT / ".github/workflows").glob("*.yml"), *(ROOT / "templates/release").glob("*.yml")]:
        reads.update(re.findall(r"secrets\.([A-Z0-9_]+)", f.read_text()))
    for line in (ROOT / "prompts/release-setup.md").read_text().splitlines():
        if line.startswith("| ") and "`" in line:
            cells = line.split("|")
            if len(cells) > 3 and re.fullmatch(r"[A-Z0-9_`, ]+", cells[2].strip()):
                for n in re.findall(r"`([A-Z0-9_]+)`", cells[2]):
                    if n not in reads:
                        p.append(f"the release-setup prompt asks for {n}, which no workflow reads")

    for jn, j in jobs.items():
        for st in j.get("steps", []):
            run = st.get("run", "")
            if "MASON_DATA_DIR" not in run:
                continue
            for line in run.splitlines():
                if re.match(r"\s*masond\s", line) and "--demo" in line and "--data-dir" not in line:
                    p.append(f"job {jn}: masond started without --data-dir while MASON_DATA_DIR is set")
            for line in run.splitlines():
                if re.search(r"Start-Process\b.*masond", line) and "--data-dir" not in line:
                    p.append(f"job {jn}: Start-Process masond without --data-dir while MASON_DATA_DIR is set")
    for jn, j in jobs.items():
        for st in j.get("steps", []):
            run = st.get("run", "")
            if st.get("shell", "bash") != "bash" or "pipefail" not in run:
                continue
            for line in run.splitlines():
                if re.search(r"\|\s*head\b", line) and not line.lstrip().startswith("#"):
                    p.append(f"job {jn}: '| head' under pipefail breaks the pipe: {line.strip()}")
    for jn in ("linux-e2e", "macos-pkg-e2e"):
        runs = [st.get("run", "") for st in jobs.get(jn, {}).get("steps", []) if "masond --demo" in st.get("run", "")]
        if not runs:
            p.append(f"{jn}: no step starts masond --demo")
        for r in runs:
            if "masond --demo --data-dir" not in r:
                p.append(f"{jn}: masond --demo must pass --data-dir")
            if not re.search(r"trap .*masond\.log.* ERR", r):
                p.append(f"{jn}: step must dump masond.log on failure")

    # Task 3698: the installed binaries land a task and the last release updates to this run's
    # packages; those jobs take no secrets and no release environment, and upload waits for them.
    collect = "\n".join(str(s.get("run", "")) for s in (up or {}).get("steps", []))
    for jn, assets in (("linux-land-e2e", ("linux-cli-amd64", "linux-cli-arm64")),
                       ("macos-land-e2e", ("macos-pkg", "macos-cli-tarballs"))):
        job = jobs.get(jn)
        if not job:
            p.append(f"no {jn} job")
            continue
        body = json.dumps(job)
        if re.search(r"\bsecrets\b", body) or "environment" in job or "write" in json.dumps(job.get("permissions", {})):
            p.append(f"{jn} must take no secrets, release environment or write permission")
        if "scripts/package/e2e-installed.sh" not in body or "scripts/package/e2e-previous.sh" not in body:
            p.append(f"{jn} must run e2e-previous.sh and e2e-installed.sh")
        for st in job.get("steps", []):
            if "e2e-installed.sh" in st.get("run", "") and "GH_TOKEN" in json.dumps(st.get("env", {})):
                p.append(f"{jn}: the step that runs the binaries must not hold the job token")
        if up and jn not in needs_of(up):
            p.append(f"upload does not need {jn}")
        for a in assets:
            if not re.search(rf"\b{a}:[a-z0-9+-]*\b{jn}\b", collect):
                p.append(f"upload does not drop {a} when {jn} did not succeed")

    for line in text.splitlines():
        if re.search(r"\bapt-get\s+update\b", line) and not line.lstrip().startswith("#"):
            p.append("release.yml runs apt-get update directly; use scripts/package/apt-update.sh")
    if not (ROOT / "scripts/package/apt-update.sh").exists():
        p.append("scripts/package/apt-update.sh is missing")

    for jn, job in jobs.items():
        steps = job.get("steps", [])
        uses_checkout = any(str(s.get("uses", "")).startswith("actions/checkout@") for s in steps)
        runs = "\n".join(str(s.get("run", "")) for s in steps)
        if re.search(r"(^|[\s'\"(])\.?/?scripts/", runs, re.M) and not uses_checkout:
            p.append(f"{jn}: runs a scripts/ path but has no actions/checkout step")

    # Task 2551: a pinned key means install.sh needs minisign and a signature in the e2e jobs, and
    # a tag must start one run, not two (MASON pushes the tag and dispatches).
    if "push" in on:
        p.append("release.yml runs on tag push and is also dispatched by MASON: two runs per tag")
    for jn in ("linux-e2e", "macos-tarball-e2e"):
        for st in jobs.get(jn, {}).get("steps", []):
            run = st.get("run", "")
            if "scripts/install.sh" not in run:
                continue
            if not re.search(r"(apt-get install[^\n]*\bminisign\b|brew install minisign|/minisign-[0-9.]+-macos\.zip)", run):
                p.append(f"{jn}: the install.sh step does not install minisign")
            if "MASON_MINISIGN_PUBKEY" not in run:
                p.append(f"{jn}: the install.sh step does not set MASON_MINISIGN_PUBKEY")
            # minisign 2 (Homebrew or its own macOS release) needs -E for an Ed25519 key
            # (install.sh refuses its SLH-DSA default); apt's minisign 0.11 has no -E at all.
            if not re.search(r"apt-get install[^\n]*\bminisign\b", run):
                keygen = r"minisign -G\b(?=[^\n]*-E\b)[^\n]*-W"
            else:
                keygen = r"minisign -G\b(?![^\n]*-E\b)[^\n]*-W"
            if not re.search(keygen, run) or "minisign -S" not in run:
                p.append(f"{jn}: the install.sh step does not sign SHA256SUMS with a throwaway key")
            if "SHA256SUMS.minisig" not in run or "then" not in run.split("install.sh", 1)[1]:
                p.append(f"{jn}: the install.sh step has no refusal check without the signature")

    e2e = jobs.get("windows-e2e", {})
    e2e_steps = e2e.get("steps", [])
    msi_run = "\n".join(str(s.get("run", "")) for s in e2e_steps if "msi" in str(s.get("name", "")).lower())
    for needle in ("user PATH lacks", "-notcontains $root.TrimEnd", "reg query", "HKCU\\Environment"):
        if needle not in msi_run:
            p.append(f"windows-e2e: msi step must contain {needle!r}")
    if not any(
        str(s.get("uses", "")).startswith("actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02")
        and "always()" in str(s.get("if", ""))
        and "msi.log" in str((s.get("with") or {}).get("path", ""))
        for s in e2e_steps
    ):
        p.append("windows-e2e: needs a pinned upload-artifact step (if: always()) for msi.log")
    alltext = "\n".join(str(s.get("run", "")) for j in jobs.values() for s in j.get("steps", []))
    if re.search(r"dpkg -r[^\n]*\n\s*if dpkg -L ", alltext):
        p.append("dpkg -L used as a 'still installed' check after dpkg -r (state rc keeps exit 0); use dpkg-query Status-Abbrev")
    if re.search(r"-(not)?contains \$root(?!\.TrimEnd)", alltext):
        p.append("windows PATH checks must trim the trailing backslash (TrimEnd)")

    al = shutil.which("actionlint")
    if al:
        r = subprocess.run([al, str(path)], capture_output=True, text=True)
        if r.returncode != 0:
            p.append("actionlint: " + r.stdout + r.stderr)
    return p


def main(argv):
    path = Path(argv[1]) if len(argv) > 1 else ROOT / ".github/workflows/release.yml"
    problems = check(path)
    for x in problems:
        print("FAIL:", x)
    if problems:
        return 1
    print("release_workflow: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
