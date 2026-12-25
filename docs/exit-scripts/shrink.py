#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Turn the `text-lint`, `wrapper` and `dead` exit scripts into lint rows (#3751, s3729).

  python3 -I docs/exit-scripts/shrink.py [--base REV] [--write]

Run from the repository root. Scripts are read from REV (default: the base of #3751), so the run
repeats after they are gone. Without `--write` it only checks that every line of every script is
accounted for and that every new row passes on the tree. With it, it writes
docs/exit-scripts/converted.tsv, appends the rows to lint.toml, adds their ids to `rows!` in
exit_lint.rs, deletes the scripts and drops their weights.
"""
import glob as globmod
import os
import re
import shlex
import subprocess
import sys

BASE = "58cd3e4af3"
CLASSES = ("text-lint", "wrapper", "dead")
BEGIN = "# --- rows converted from exit scripts by shrink.py (#3751) ---"

NOTE = "wording of a stage note or decision record"
REMOVED = "the script it checked is removed by this change"
COMMENT = "wording of a source comment"
COMPILE = "the crate or the module's users do not compile without it"

# Kept whole: they do something that nothing else does.
KEEP = {
    "s1208.sh": "runs the end-to-end s1007 five times in a row (a flake check nothing else makes)",
    "s450.sh": "runs real scripts with the client skips set and checks that s438 says it skipped",
    "s704.sh": "runs real scripts with the client skips set and checks that each says it skipped",
    "s2719.sh": "the only run left of scripts/tests/ios-testflight-workflow.sh",
    "s160-manual.sh": "the owner's manual checklist; no runner runs it",
    "s25-manual.sh": "the owner's manual checklist; no runner runs it",
    "s469-real.sh": "the owner's real-device checklist (docs/real-checks.md)",
    "s79-manual.sh": "the owner's manual checklist; no runner runs it",
}


# Read by hand by #3790 as `text-lint` or `wrapper`; the census at BASE still calls them cargo-manifest.
ALSO = ["s435.sh", "s580.sh"]


def row(path, needle, kind="must_contain", regex=False, mutate=None):
    return ("row", kind, path, needle, regex, mutate)


def drop(reason):
    return ("drop", reason)


CI = ".github/workflows/ci.yml"
# A line whose check another line of the same hand entry already recorded.
SEEN = [("seen",)]
MINI = r"(?m)^internal fun MiniTaskGraph.*\n(?:(?:[^}\n].*)?\n)*?.*"
S13 = [("MASON_NO_GUI=1 bash scripts/exit/s13", [row(CI, "MASON_NO_GUI=1 bash scripts/exit/s13.sh")])]
T30 = [("timeout-minutes: 30", [row(CI, "timeout-minutes: 30")])]
CITES = [("d=docs/decisions", []), ('[ -f "$d" ]', [drop(NOTE)]), ('"$d" &&', [drop(NOTE)])]
FN_FLOOR = r"(?m)^fn two_changes_that_merge_cleanly.*\n(?:(?:[^}\n].*)?\n)*?.*"


def runs(script):
    return drop(f"only runs {script}, which the runner runs anyway")


def gate(name):
    return drop(f"the lint suites run {name}")


def parses():
    return drop("replaced by exit_scripts_shrunk::every_exit_script_parses (bash -n on each)")


def toml(table, key_line):
    """A regex for `key_line` inside the TOML table `[table]`."""
    return r"(?m)^\[" + re.escape(table) + r"\]\n(?:[^\[\n].*\n|\n)*?" + key_line


# Lines the parser does not read: script -> [(text in the line, outcomes)]. First match wins.
HAND = {
    "s1022.sh": [("export MASON_EXIT_SHARD", [drop("a sharded run sets it for s249 and s782")]),
                 ("s249", [runs("s249")]), ("s782", [runs("s782")])],
    "s1039.sh": [("unset MASON_EXIT_SHARD", [row("scripts/exit/s782.sh", r"(?m)^unset MASON_EXIT_SHARD", regex=True)]),
                 ("export MASON_EXIT_SHARD", [drop("a sharded run sets it for s249 and s782")]),
                 ("s249", [runs("s249")]), ("s782", [runs("s782")])],
    "s1026.sh": [("for n in 0905", [drop(NOTE)])],
    "s1053.sh": [("grep -rEq", [row("clients/compose/android/src/**", "add-project|AddProject|addProject",
                                    "must_not_contain", True, "addProject")])],
    "s1100.sh": [("for s in", [drop(REMOVED)]), ("f=scripts", []), ("if grep", [drop(REMOVED)]),
                 ("echo", []), ("exit 1", []), ("fi", []), ("grep -qF", [drop(REMOVED)]),
                 ('bash "$f"', [runs("s1026 and s1068 (converted here)")])],
    "s1102.sh": [("counts", [row("scripts/exit/s70.sh", 'counts[-1]["total"] == 40')]),
                 ("total_source", [row("scripts/exit/s70.sh", 'total_source"] == "expected"', "must_not_contain")]),
                 ("bash -n", [parses()]), ("bash scripts/exit/s10", [runs("s1068 and s1026 (converted here)")])],
    "s1104.sh": [("t=clients", []),
                 ("covered = model", [row("clients/compose/app/src/main/kotlin/mason/monitor/Tool.kt",
                                          "covered = model.lastViewSeq >= seq")]),
                 ("quiet exit", [row("clients/compose/app/src/main/kotlin/mason/monitor/Tool.kt",
                                     "settle: quiet exit, views at")]),
                 ("for f in", [row("clients/compose/app/src/main/kotlin/mason/monitor/Tool.kt",
                                   "QUIET_TICKS", "must_not_contain")]),
                 ("QUIET_TICKS", SEEN), ("done", []),
                 ("bash scripts/exit", [runs("s1068 and s1026 (converted here)")])],
    "s1187.sh": [("s69", [runs("s69")])],
    "s1188.sh": [("status:begin", [row("README.md", "status:(begin|end)", "must_not_contain", True,
                                       "status:begin")]),
                 ("Stage notes", [row("README.md", r"(?m)^## Stage notes", "must_not_contain", True,
                                      "## Stage notes")]),
                 ("head -3", [row("README.md", r"\A(?:.*\n){0,2}!\[.+\]\(docs/images/readme_banner\.png\)",
                                  regex=True)]),
                 ("for l in", [drop("replaced by exit_scripts_shrunk::every_readme_link_target_exists")]),
                 ("test -e", []), ("done", []), ("s127", [runs("s127 (converted here)")])],
    "s127.sh": [("head", []),
                ("readme_banner.png)' README.md", [drop("the s1188 row checks the banner at the top of README.md")]),
                ("test -f", [row("docs/images/readme_banner.png", None, "file_exists")]),
                ("social_card", [drop("replaced by exit_scripts_shrunk::the_social_card_is_1280_by_640")])],
    "s1431.sh": [("Review steps queue", [row("scripts/exit/s22.sh",
                                            "chk=$(m proposals); grep -q 'Review steps queue behind develop' <<<\"$chk\""),
                                        row("scripts/exit/s22.sh", 'grep -q "Something feels slow" "$refused"'),
                                        row("scripts/exit/s22.sh", 'grep -q "unknown metric" "$refused"'),
                                        row("scripts/exit/s22.sh", "Something feels slow\\|Morale is low"),
                                        row("scripts/exit/s22.sh", '"rule": "review"'),
                                        row("scripts/exit/s22.sh", '[ -n "$refused" ]')]),
                 ("", [drop("replaced by exit_scripts_shrunk::s22_reads_the_review_only_after_it_completed")])],
    "s1484.sh": [("s299", [runs("s299")]), ("bash -n", [parses()]), ("for n in", [parses()])],
    "s1466.sh": [("grep -B2", [drop("the windows-check suite compiles the tests for Windows")]),
                 ("grep -qF", SEEN), ("s759", [runs("s759")]), ("s299", [runs("s299")])],
    "s1482.sh": [("grep -qF", [row("scripts/exit/s759.sh", "grep -v '^MASON-EXIT-TIME '")]),
                 ("s759", [runs("s759 (sharded in CI)")]), ("out", [])],
    "s1483.sh": [("grep -qF", [row("scripts/exit/s759.sh",
                                  "grep -v '^MASON-EXIT-TIME ' | grep -v '^exit-scripts: ')\" = \"PASS s001\" ]")]),
                 ("s759", [runs("s759")])],
    "s1646.sh": [("check-spdx", [gate("check-spdx.sh")])],
    "s1654.sh": [
        ("doc=", []), ("fail=0", []), ("for f in", [drop(NOTE)]), ('[ -f "$f" ]', []), ("done", []),
        ('[ -f "$doc" ]', [row("docs/releases.md", None, "file_exists")]),
        ("for t in train", [row("docs/releases.md", f"`{t}`") for t in (
            "train|build|build number|version|draft|public|superseded|discarded|failed|ready|"
            "failed-before-upload|failed-after-upload|unconfirmed|cancelled|releasable|gate|bump|"
            "push|destinations").split("|")]),
        ("for t in visibility", [row("docs/releases.md", "`visibility`"),
                                 row("docs/releases.md", "`outcome`")]),
        ("grep -qF", SEEN),
        ("for n in", [row("docs/releases.md", rf"(?m)^- \*\*C{n}\*\* ", regex=True)
                      for n in range(1, 16)]),
        ("grep -qE", SEEN), ("c=$(grep", [row("docs/releases.md", r"(?m)^- \*\*C(1[6-9]|[2-9][0-9])\*\* ",
                                            "must_not_contain", True, "- **C16** x")]),
        ('"$c" -eq 15', []), ("Not verified", [drop(NOTE)]), ('exit "$fail"', [])],
    "s2053.sh": [("-eq 5", [drop("the windows-check suite compiles the tests for Windows")])],
    "s1249.sh": [("cli/tests/init.rs", [drop("the windows-check suite compiles the cli tests for Windows")]),
                 ("for f in", [drop("the windows-check suite compiles the cli tests for Windows")]),
                 ("grep -q", SEEN), ("done", [])],
    "s2197.sh": [("fast=", [row(".mason/mason.toml", toml("suite.cargo-workspace",
                  r"fast_command[ \t]*=.*(--lib.*\{project_test\}|\{project_test\}.*--lib)"), regex=True)]),
                 ("", [])],
    "s2198.sh": [("check-exit-guards", [gate("check-exit-guards.sh")]),
                 ("ci_jobs", [row(".mason/mason.toml", r"(?sm)\A(?:.*?^ci_jobs = ){6}", regex=True)
                              [:4] + (True, None)])],
    "s2202.sh": [("kinds.len()", [row("crates/store/src/codec.rs", r"kinds\.len\(\), [0-9]",
                                      "must_not_contain", True, "kinds.len(), 9")]),
                 ("echo", []), ("fi", []),
                 ("variants_without", [row("crates/store/src/codec.rs", "variants_without_sample")])],
    "s2209.sh": [("answer = false", [row("scripts/exit/s22.sh", "answer = false")]),
                 ("would answer", [row("scripts/exit/s22.sh", "would answer")]),
                 ("off by default", [row("scripts/exit/s22.sh", "off by default", "must_not_contain")]),
                 ("s22.sh", [runs("s22")])],
    "s2272.sh": [("ios-testflight-workflow", [drop("s2719.sh runs the same scripts/tests/ios-testflight-workflow.sh")])],
    "s2347.sh": [("line=$", [row("scripts/install.sh", r'(?m)^PINNED_PUBKEY="RW[A-Za-z0-9+/=]{54}"$', regex=True)]),
                 ("key=", []), ("grep -qF", [drop("s2733's replacement, exit_scripts_shrunk::the_pinned_keys_agree")])],
    "s2402.sh": [("if grep", [row("crates/daemon/src/releases/githost.rs", "already hold these values",
                                  "must_not_contain")]),
                 ("echo", []), ("exit 1", []), ("fi", [])],
    "s2407.sh": [("it_modules", [row("crates/daemon/tests/it/main.rs", "mason_it_modules::it_modules!();")]),
                 ("for m in", [drop("replaced by exit_scripts_shrunk::the_daemon_has_few_top_level_test_targets")]),
                 ("n=$(", [drop("replaced by exit_scripts_shrunk::the_daemon_has_few_top_level_test_targets")]),
                 ("$((n + 3))", []), ("decision 1656", [drop(COMMENT)]), ("--test $m", SEEN), ("", [])],
    "s2408.sh": [("", [drop(NOTE)])],
    "s2490.sh": [("ids=", [row("deny.toml", 'id = "RUSTSEC-2026-0620"')]),
                 ('test "$ids"', [row("deny.toml", r'(?s)id = "RUSTSEC-.*id = "RUSTSEC-',
                                      "must_not_contain", True, 'id = "RUSTSEC-1" id = "RUSTSEC-2"')])],
    "s2513.sh": [("grep -c", [row("deny.toml", r'(?s)id = ".*id = "', "must_not_contain", True,
                                  'id = "a" id = "b"')]),
                 ('grep -q \'id = "RUSTSEC', [row("deny.toml", 'id = "RUSTSEC-2026-0620"')]),
                 ("grep -Eq", [row("deny.toml", r'id = "RUSTSEC-2026-0620", *reason = "[^"]+"', regex=True)]),
                 ("chan=", [row("rust-toolchain.toml", r'(?m)^channel *= *"[^"]+"', regex=True)]),
                 ('test -n "$chan"', []),
                 ('case "$chan"', [row("rust-toolchain.toml", r'(?m)^channel *= *"nightly',
                                       "must_not_contain", True, 'channel = "nightly"')])],
    "s2576.sh": [("check-exit-guards", [gate("check-exit-guards.sh")])],
    "s2620.sh": [("backup_prune.rs &&", [row("crates/daemon/tests/it/main.rs", "mason_it_modules::it_modules!();")])],
    "s2628.sh": [("DESIGN.md ] ||", [drop("replaced by exit_scripts_shrunk::a_root_design_md_stays_a_pointer")]),
                 ("SECURITY", [row("SECURITY.md", "`main`", "must_not_contain")]),
                 ("Enforced by", [row("docs/DESIGN.md", "Enforced by")])],
    "s2656.sh": [("if cut", [row("docs/config/census.tsv", r"(?m)^(?:[^\t\n]*\t){7}delete(?:\t|$)",
                                 "must_not_contain", True, "a\tb\tc\td\te\tf\tg\tdelete")]),
                 ("echo", []), ("exit 1", []), ("fi", [])],
    "s2665.sh": [("cargo check", [gate("clippy over all targets")])],
    "s268.sh": [("command -v", [drop("actionlint only if installed; s275 does the same for release.yml")]),
                ("actionlint", []), ("else", []), ("fi", []),
                ("release-assets", [runs("scripts/tests/release-assets.sh, as s2270 and s275 do")]),
                ("windows-e2e", [row(".github/workflows/release.yml", r"(?m)^  windows-e2e:", regex=True)])],
    "s2733.sh": [("a=$", [drop("replaced by exit_scripts_shrunk::the_pinned_keys_agree")]), ("b=$", []),
                 ('[ -n "$a" ]', []), ('"${#a}"', []), ("check-spdx", [gate("check-spdx.sh")])],
    "s2754.sh": [("XCODE_VERSION:", [row(".github/actions/ios-setup/action.yml", 'XCODE_VERSION: "27.2"')]),
                 ("Xcode_", [row(".github/actions/ios-setup/action.yml", "Xcode_${XCODE_VERSION}.app")])],
    "s2780.sh": [("MASON_TESTS_ALREADY_RAN", []),
                 ("minimal", [row("crates/definition/src/tiers.rs", '"minimal"', "must_not_contain")])],
    "s280.sh": [("trim(), \"6\"", [drop("an assertion inside it::e2e, which runs in cargo-workspace")]),
                ("", [drop("trait methods of the GitHub adapter; its cargo tests (mason-adapters --test github) call them")])],
    "s2814.sh": [("check-spdx", [gate("check-spdx.sh")])],
    "s2843.sh": [("d=crates", []),
                 ("suites.rs ]", [drop(COMPILE)]), ("for f in", [drop(COMPILE)]), ('[ -f "$d/$f.rs" ]', []),
                 ("for m in", [drop(COMPILE)]), ('grep -q "^mod', SEEN), ("done", []),
                 ("base_red;", [drop(COMPILE)]),
                 ("protect.rs", [row("crates/daemon/src/protect.rs", '"crates/daemon/src/suites/**"')]),
                 ("suites_protected", [drop("it::suites_protected runs in cargo-workspace")])],
    "s2903.sh": [("refused=", [drop("order inside the refused-config arm of landing.rs: it::landing_config_hold "
                                    "drives it")]),
                 ("grep -q 'landing_hold'", [drop("it::landing_config_hold shows the refused arm holds and fails no task")]),
                 ("_line", SEEN),
                 ("check_once", [row("crates/daemon/src/update_plan.rs", "check_once")])],
    "s2909.sh": [("", [drop("order of calls in selfguard.rs: it::trust_review runs the review before the wait")])],
    "s298.sh": [("git ls-files", [drop("replaced by exit_scripts_shrunk::no_tracked_file_ends_in_dash_e")]),
                ("", [])],
    "s317.sh": [("llm_holders' crates/daemon/src/views", [row("crates/daemon/src/views.rs", "llm_holders")]),
                ("fn llm_holders", [row("crates/daemon/src/sched.rs", "fn llm_holders")]),
                ("scripts/exit/s165", [row("scripts/exit/s165.sh", "failed on all 2 runs: alpha")]),
                ("scripts/exit/s08", [row("scripts/exit/s08.sh", "compile_jobs 1")]),
                ("s129", [runs("s129 (converted here)")])],
    "s318.sh": [("portable-timeout", [drop("s226.sh runs the same scripts/tests/portable-timeout.sh")])],
    "s453.sh": [("s430", [runs("s430")])],
    "s474.sh": [("profile\\.dev\\]' Cargo", [row("Cargo.toml", r"(?m)^\[profile\.dev\]", regex=True)]),
                ("line-tables-only", [row("Cargo.toml", toml("profile.dev", 'debug = "line-tables-only"'), regex=True)]),
                ('package\\."', [row("Cargo.toml", toml('profile.dev.package."*"', "debug = false"), regex=True)]),
                ("docs/stages", [drop(NOTE)])],
    "s480.sh": [("", [drop(NOTE)])],
    "s489.sh": [("d=docs", []), ("for w in", [drop(NOTE)]), ("grep -Eq", SEEN), ("done", []),
                ("prune_task_objects", [row("crates/daemon/src/suites/**", "prune_task_objects")])],
    "s559.sh": [("", [drop(NOTE)])],
    "s592.sh": [("f=scripts", []), ("fail=0", []),
                ("FAILED scripts", [row("scripts/run-exit-scripts.sh", "FAILED scripts:")]),
                ("tail -n 1", [row("scripts/run-exit-scripts.sh", r"(?m)^exit \$fail\n*\z", regex=True)]),
                ("tot[best]", [row("scripts/run-exit-scripts.sh", "tot[best] += wt[i]")]),
                ("owner[i]", [row("scripts/run-exit-scripts.sh", "owner[i] == si")]),
                ("", [])],
    "s597.sh": [("Summary", [gate("check-stage-notes.sh")]), ("[ -e crates", [drop(COMPILE)]),
                ("! grep", [row("scripts/exit/s484.sh", r"--test (apns|limits)", "must_not_contain", True,
                                "--test apns")]),
                ("s476.sh", [drop(REMOVED)]), ("apns::", [row("scripts/exit/s484.sh", "--test it apns::")]),
                ("limits::", [drop(REMOVED)])],
    "s599.sh": [("it_modules", [row("crates/daemon/tests/it/main.rs", "mason_it_modules::it_modules!();")]),
                ("", [drop("replaced by exit_scripts_shrunk::every_smoke_test_target_exists")])],
    "s604.sh": [("bash -n", [parses()]),
                ("FAILED scripts", [row("scripts/run-exit-scripts.sh", "FAILED scripts:")]),
                ("exit \\$fail", [row("scripts/run-exit-scripts.sh", r"(?m)^exit \$fail$", regex=True)])],
    "s611.sh": [("check-spdx", [gate("check-spdx.sh")])],
    "s629.sh": [("check-exit-guards", [gate("check-exit-guards.sh")]),
                ("real-checks", [row("docs/real-checks.md", "s469-real.sh")])],
    "s630.sh": [("fail()", []), ("unset", [row("scripts/exit/s602.sh", r"(?m)^unset MASON_EXIT_SHARD", regex=True)]),
                ("", [runs("s602 (sharded in CI)")])],
    "s637.sh": CITES + S13,
    "s640.sh": [("bash -n", [parses()]),
                ("median", [row("scripts/exit/s11.sh", "median")]),
                ("bad=$(", [row("scripts/exit/s23.sh",
                                r"(?m)^ *sleep (?:[^3\n]|3[^13\n]|3[13][^\n])[^#\n]*$",
                                "must_not_contain", True, "sleep 5")]),
                ('[ -z "$bad" ]', [])],
    "s641.sh": [("grep -rnE", [drop("replaced by exit_scripts_shrunk::no_exit_script_names_a_folded_test_target")]),
                ('lim""its', [drop(REMOVED)]), ("", [runs("s597 (converted here)")])],
    "s655.sh": [("check-spdx", [gate("check-spdx.sh")])],
    "s656.sh": CITES + S13,
    "s671.sh": [("pass=", [row(".mason/mason.toml",
                              r"pass_regex = '^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$'")]),
                ("ere=${pass//' scripts", [row("scripts/exit/s634.sh", "ere=${pass//")]),
                ("if grep -E 'grep", [row("scripts/exit/s634.sh", r'grep -Eq? .*"\$pass"', "must_not_contain", True,
                                          'grep -E "$pass"')]),
                ("", [drop("samples run against the pass_regex pinned by the row above")])],
    "s679.sh": CITES + S13,
    "s696.sh": [("check-spdx", [gate("check-spdx.sh")])],
    "s697.sh": CITES + S13,
    "s714.sh": CITES + S13 + T30,
    "s718.sh": [("unset", [row("scripts/exit/s668.sh", r"(?m)^unset MASON_EXIT_SHARD", regex=True)]),
                ("", [runs("s668 (sharded in CI)")])],
    "s762.sh": [("check-exit-guards", [gate("check-exit-guards.sh")]), ("ls docs", [drop(NOTE)])],
    "s763.sh": [("", [drop(REMOVED)])],
    "s745.sh": [("decisions/0738", [drop(NOTE)]),
                ("{b} && {", [row("crates/daemon/src/suites/**", "{b} && {", "must_not_contain"),
                              row("crates/daemon/src/hostedcheck.rs", "{b} && {", "must_not_contain")]),
                ("a_build_goes", [drop("the test a_build_goes_in_its_own_field in remote.rs runs in its suite")])],
    "s775.sh": [("f=crates", []),
                ("body=", [row("crates/daemon/tests/it/landing_floor.rs", FN_FLOOR + "max_size = 2", regex=True),
                           row("crates/daemon/tests/it/landing_floor.rs", FN_FLOOR + r'window = \\"2s\\"',
                               "must_not_contain", True,
                               'fn two_changes_that_merge_cleanly_x() {\n    window = \\"2s\\"')]),
                ("if echo", SEEN), ("", [])],
    "s849.sh": [("t=$(", [row(CI, r"(?m)^  exit-scripts:\n(?:(?:    .*)?\n)*?\s*timeout-minutes:", regex=True)]),
                ('[ -n "$t" ]', []), ("from 60 to 90", [drop(NOTE)]),
                ("MASON_EXIT_SCRIPT_LIMIT_S", [row(CI, r"MASON_EXIT_SCRIPT_LIMIT_S.*workflow_dispatch.*3600", regex=True)]),
                ("full-run", []), ("s636", [drop("#3790 deleted s636, so it has no weight left")]),
                ("bad weight", [row("scripts/exit/weights.txt", r"\A(?:s[0-9]+ [0-9]+\n)+\z", regex=True)])],
    "s901.sh": [('\\["steps"\\]', [row("scripts/exit/s09.sh", '["steps"]')]),
                ("grep '\"name", [row("scripts/exit/s09.sh", "grep '\"name\":'", "must_not_contain")]),
                ("hold.err", [row(f"scripts/exit/{x}.sh", n) for x in ("s748", "s750") for n in ("hold.err", "hold.rc")]),
                ("kill -0", [row(f"scripts/exit/{x}.sh", 'kill -0 "$holder" || fail "the held slots were released"') for x in ("s748", "s750")]),
                ("s592", [row("scripts/run-exit-scripts.sh", "tot[best] += wt[i]"), drop(REMOVED)]),
                ("\"grep '", [row("scripts/exit/s09.sh", "grep '\\\"name\\\":'", "must_not_contain")]),
                ("", [])],
    "s912.sh": CITES + [('"$d" ||', [drop(NOTE)])] + S13 + T30,
    "s930.sh": [("s799", [runs("s799")])],
    "s946.sh": [("if grep", [row("crates/daemon/src/landing.rs", "does not build ({first}{cause})")])],
    "s948.sh": [("cargo check", [gate("clippy over all targets")]),
                ("Contention", [row("crates/daemon/src/landing.rs",
                                    r"(?s)\A(?:.*?Contention, not the change's fault){2}", regex=True)])],
    "s1706.sh": [("", [drop("only runs s1015 (converted here) and checks its text")])],
    "s2278.sh": [("fail() {", []),
                 ('[ -f "$f" ] &&', [row("crates/daemon/tests/it/main.rs", "mason_it_modules::it_modules!();")])],
    "s231.sh": [("cargo check", [gate("clippy over all targets")])],
    "s470.sh": [("command -v", [drop("actionlint only if installed; s2719.sh runs it on this workflow")])],
    "s556.sh": [("ok=0", []), ("for f in", [row("CLAUDE.md", "mason project reload"),
                                             row("docs/self-hosting.md", "mason project reload")]),
                ("grep -q 'mason project", SEEN), ("done", []),
                ("kickstart", [row("CLAUDE.md", r"(?i)do not[^\n]*kickstart", regex=True),
                                row("CLAUDE.md", r"(?is)kickstart.*kickstart", "must_not_contain", True,
                                    "kickstart it")]),
                ("echo", []), ("fi", []), ("ok", [])],
    "s2373.sh": [("for f in phone", [row("clients/features.toml", rf"(?m)^\[feature\.{f}\]", regex=True) for f in (
        "phone-tab-layout pad-split-layout phone-landscape-split phone-compact-pages phone-chats-screen "
        "phone-task-page pad-keyboard-pointer pad-release-actions").split()]),
        ("for t in ipad", [row("clients/features.toml", rf"(?m)^\[{re.escape(t)}\]", regex=True) for t in (
            "ipad.tab-layout ipad.landscape-split ipad.compact-pages ipad.chats-screen ipad.task-page "
            "phone.split-layout phone.keyboard-pointer phone.release-actions").split()]),
        ("grep -q", SEEN), ("done", [])],
    "s2394.sh": [("TaskGraphStripView' \"$pages\"", [row(f"clients/compose/app/src/main/kotlin/mason/monitor/ui/{p}.kt",
                                                         "TaskGraphStripView", "must_not_contain")
                                                     for p in ("Pages", "TaskGraphPage")]),
                 ("body=", []),
                 ("TaskGraphCanvas(", [row("clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt",
                                           MINI + r"TaskGraphCanvas\(", regex=True)]),
                 ("TaskCardSize.XS", [row("clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt",
                                          MINI + r"TaskCardSize\.XS", regex=True)])],
    "s2416.sh": [("awk", [row(".mason/mason.toml", toml("suite.exit-scripts-landing", "timeout"), regex=True)])],
    "s2561.sh": [("awk", [row("clients/features.toml", toml("feature.standing-approval", 'compose = "done"'), regex=True)])],
    "s2580.sh": [("block=", []),
                 ("compose = \"done\"", [row("clients/features.toml", toml("feature.needs-you-question-list", 'compose = "done"'),
                                              regex=True)]),
                 ("platform_reason", [row("clients/features.toml", toml("feature.needs-you-question-list", "platform_reason"),
                                          "must_not_contain", True,
                                          "[feature.needs-you-question-list]\nplatform_reason = 1")])],
    "s2848.sh": [("NeedsYouQuestions", [row("clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt",
                                            r"(?m)^fun NeedsYouQuestions.*\n(?:(?:[^}\n].*)?\n)*?.*owner_action", regex=True)]),
                 ("awk '/^\\[feature", [row("clients/features.toml", toml("feature.owner-action-needs-you", 'compose = "done"'), regex=True)])],
    # The first check of s2924 and of s3029 failed on the base: the row says what the code does today.
    "s2924.sh": [("'HostsSection(' \"$ui/Pages.kt\"", [
                     row("clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt", "HostsContent(model)"),
                     row("clients/compose/app/src/main/kotlin/mason/monitor/ui/HostsSection.kt", "HostsSection(model)")]),
                 ("awk", [row("clients/features.toml", toml("feature.home-hosts", 'compose = "done"'), regex=True)])],
    "s3029.sh": [("sed -n '/private", [row("clients/compose/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt",
                                           r"(?m)^private fun UsagePage.*\n(?:(?:[^}\n].*)?\n)*?.*SessionTotalLine\(",
                                           regex=True)]),
                 ("for t in home-needs", [row("clients/features.toml", toml(f"feature.{t}", 'android = "done"'), regex=True)
                                          for t in ("home-needs-you-button", "home-landing-preview", "home-hosts")]),
                 ('sed -n "/', SEEN), ("done", [])],
    "s3070.sh": [("awk", [row("clients/features.toml", toml("feature.task-graph-board", 'compose = "done"'), regex=True)])],
    "s899.sh": [("f=crates", []),
                ("a_304", [drop("it is the unit test a_304_changes_nothing_and_asks_for_nothing_more's own setup")]),
                ("fn source", [row("crates/daemon/src/remote.rs",
                                   r"(?m)fn source\(.*\n(?:.*\n){0,12}?.*token\(\);", regex=True)])],
}


def git_show(base, path):
    return subprocess.check_output(["git", "show", f"{base}:{path}"]).decode()


def open_quote(s, stack=()):
    """What is still open after `s`, read from inside `stack`: quotes, and `$(` whose inside has
    quoting of its own. Empty when nothing is."""
    st, i = list(stack), 0
    while i < len(s):
        c, top = s[i], st[-1] if st else ""
        if top == "'":
            if c == "'":
                st.pop()
        elif c == "\\":
            i += 1
        elif s.startswith("$(", i):
            st.append("(")
            i += 1
        elif top == '"':
            if c == '"':
                st.pop()
        elif c in "'\"":
            st.append(c)
        elif c == "(" and top == "(":
            st.append("(")
        elif c == ")" and top == "(":
            st.pop()
        elif c == "#" and (i == 0 or s[i - 1].isspace()):
            break
        i += 1
    return tuple(st)


def logical_lines(text):
    """(line number, text) of the non-comment lines, continuations joined, heredocs skipped. Text
    left unfinished at the end of the file is an error, never dropped."""
    out, cur, start, here, quote = [], "", 0, None, ()
    for i, raw in enumerate(text.split("\n"), 1):
        if here is not None:
            if raw.strip() == here:
                here = None
            continue
        s = raw.strip()
        if not quote and (not s or s.startswith("#")):
            continue
        start = start or i
        cur += (" " if cur else "") + s.rstrip("\\").strip()
        quote = open_quote(s, quote)
        if quote or s.endswith(("\\", "&&", "||", "|")):
            continue
        m = re.search(r"<<-?\s*['\"]?(\w+)['\"]?", cur)
        here = m.group(1) if m and "<<<" not in cur else None
        out.append((start, cur))
        cur, start = "", 0
    if cur:
        raise SystemExit(f"unfinished at line {start}: {cur}")
    return out


TRIVIAL = re.compile(
    r"^(set -|cd |echo [^|]*$|exit( |$)|done$|fi$|else$|then$|fail\(\) *\{|fail=0$|\[ \"?\$fail\"?|cat <<)")


def expand(s, env):
    return re.sub(r"\$\{?(\w+)\}?", lambda m: env.get(m.group(1), m.group(0)), s)


def bre_to_regex(p):
    """A grep basic regex as a Rust regex."""
    out, i, in_class = "", 0, False
    while i < len(p):
        c = p[i]
        if in_class:
            out += "\\\\" if c == "\\" else c
            in_class = c != "]"
        elif c == "\\" and i + 1 < len(p):
            n = p[i + 1]
            out += n if n in "|(){}+?" else "\\" + n
            i += 1
        elif c in "|(){}+?":
            out += "\\" + c
        else:
            out += c
            in_class = c == "["
        i += 1
    return out


def grep_of(cmd, env):
    """(pattern, files, regex, flags) of one `grep` command, or None."""
    try:
        words = shlex.split(cmd, posix=True)
    except ValueError:
        return None
    if not words or words[0] != "grep":
        return None
    flags, rest, i = "", [], 1
    while i < len(words):
        w = words[i]
        if w == "--":
            rest += words[i + 1:]
            break
        if w == "-e" and not rest:
            rest.append(words[i + 1])
            i += 2
            continue
        if w.startswith("-") and not rest:
            flags += w[1:]
        else:
            rest.append(w)
        i += 1
    if len(rest) < 2 or set(flags) - set("qFExrnE"):
        return None
    # A single-quoted word is not expanded by the shell.
    quoted = re.findall(r"'([^']*)'", cmd)
    pat = rest[0] if rest[0] in quoted else expand(rest[0].replace("\\$", "\0"), env).replace("\0", "$")
    files = [expand(f, env) for f in rest[1:]]
    if "F" in flags:
        regex, out = False, pat
    elif "E" in flags:
        regex, out = True, pat
    else:
        special = re.search(r"[.*\[\\]|^\^|\$$", pat)
        regex, out = bool(special), bre_to_regex(pat) if special else pat
    if "x" in flags:
        out, regex = "^" + (out if regex else re.escape(out)) + "$", True
    if regex and (out.startswith("^") or out.endswith("$")):
        out = "(?m)" + out
    return out, files, regex, flags


def files_at(base):
    return set(subprocess.check_output(["git", "ls-tree", "-r", "--name-only", base]).decode().split("\n"))


def is_test(path, name):
    """`name` is a test function in `path` (Rust `#[test]`/`#[tokio::test]`, Kotlin `@Test`)."""
    if not os.path.isfile(path):
        return False
    text = open(path, encoding="utf-8").read()
    return re.search(r"(#\[(tokio::)?test[^\]]*\]|@Test)\s*(#\[[^\]]*\]\s*)*(pub\s+)?(async\s+)?fu?n\s+"
                     + re.escape(name) + r"\b", text) is not None


def only_comments(path, needle, regex):
    if not os.path.isfile(path) or not path.endswith((".rs", ".kt", ".sh", ".toml", ".yml")):
        return False
    mark = "//" if path.endswith((".rs", ".kt")) else "#"
    lines = open(path, encoding="utf-8").read().split("\n")
    hits = [l for l in lines if (re.search(needle, l) if regex else needle in l)]
    return bool(hits) and all(l.lstrip().startswith(mark) for l in hits)


def classify_row(kind, path, needle, regex, mutate):
    """Turn a row into a drop when one of the allowed reasons applies."""
    if path.startswith(("docs/stages/", "docs/decisions/")):
        return drop(NOTE)
    if path.startswith("scripts/exit/") and os.path.basename(path) in GONE:
        return drop(REMOVED)
    in_tests = "/tests/" in path or "/test/" in path
    if kind == "file_exists":
        if in_tests:
            return drop("the file's tests run in the cargo or client suite")
        if path.endswith(".rs"):
            return drop(COMPILE)
    if kind == "must_contain":
        m = re.fullmatch(r"(?:pub )?(?:fu?n )?([a-z]\w{12,})(?:\(\\?\))?", needle)
        if m and is_test(path, m.group(1)):
            return drop(f"the test {m.group(1)} in {path} runs in its suite")
        if needle == "daemon_mods!();" or needle.endswith('"/daemon_mods.rs"));'):
            return drop(COMPILE)
        if only_comments(path, needle, regex):
            return drop(COMMENT)
    if kind == "must_not_contain" and regex and not mutate:
        # The mutation test appends this; the pattern with its escapes removed matches itself.
        mutate = re.sub(r"\\(.)", r"\1", needle)
    return row(path, needle, kind, regex, mutate)


GONE = set()  # the scripts this run removes; main fills it


# s435: each `need FILE 'TEXT'` line is one row.
_SW, _KT = "clients/swift/", "clients/compose/"
_MC, _APP = _KT + "core/src/", _KT + "app/src/main/kotlin/mason/monitor/ui/"
HAND["s435.sh"] = [("need()", SEEN)] + [
    (f"{path} '{text}'", [row(path, text)]) for path, text in [
        (_SW + "Sources/MonitorCore/Navigation.swift", "mason://section/"),
        (_MC + "main/kotlin/mason/monitor/Navigation.kt", "mason://section/"),
        (_SW + "Sources/MonitorCore/Model.swift", "tileDoubleClicked"),
        (_MC + "main/kotlin/mason/monitor/Model.kt", "tileDoubleClicked"),
        (_SW + "Sources/MonitorUI/Pages.swift", "chevron.right"),
        (_SW + "Sources/MonitorUI/Sidebar.swift", "section-open:"),
        (_APP + "Pages.kt", "section-open:"),
        (_APP + "Sidebar.kt", "section-open:"),
        (_SW + "Tests/MonitorCoreTests/MonitorCoreTests.swift", "testSectionUrlsRoundTripToTheirPages"),
        (_MC + "test/kotlin/mason/monitor/MonitorCoreTest.kt", "sectionUrlsRoundTripToTheirPages")]]
_S580 = drop("the lint suites run clippy --all-targets, which builds what --no-run did; "
             "its Windows cross-check could not fail the script")


def hand_for(name, line):
    for text, outcomes in HAND.get(name, []):
        if text in line:
            return outcomes
    return None


def read_script(name, text):
    """[(line number, outcome)] for a script, or raise on a line nothing accounts for."""
    env, out, loops, bad = {}, [], [], []
    lines = logical_lines(text)
    i = 0
    while i < len(lines):
        n, line = lines[i]
        i += 1
        h = None if line == "done" and loops else hand_for(name, line)
        if h is not None:
            if h == SEEN:
                continue
            if not h and re.search(r"\bgrep\b", line):
                bad.append(f"{name}:{n}: a check matched by a hand entry that records nothing: {line}")
            out += [(n, o) for o in h]
            continue
        m = re.match(r"^for (\w+) in (.*?); do$", line)
        if m:
            words = shlex.split(expand(m.group(2), env))
            loops.append((m.group(1), words, 0, i))
            env[m.group(1)] = words[0]
            continue
        if line == "done" and loops:
            var, words, k, at = loops.pop()
            if k + 1 < len(words):
                env[var] = words[k + 1]
                loops.append((var, words, k + 1, at))
                i = at
            continue
        if TRIVIAL.match(line):
            continue
        if line.startswith("bash -n "):
            out.append((n, parses()))
            continue
        m = re.match(r"^(\w+)=([^\s$()]*|\"[^\"$()]*\"|[^\s()]*\$[^\s()]*)$", line)
        if m:
            env[m.group(1)] = expand(m.group(2).strip('"'), env)
            continue
        # `cond || { echo ...; }`, `cond || fail ...`: the condition is what is checked.
        cond, neg = line, False
        m = re.match(r"^if (.*?); then\b.*$", cond)
        if m:
            cond, neg = m.group(1), True
        cond = re.split(r"\s+(?:\|\||&&)\s+(?:\{|fail\b|echo\b)", cond)[0].strip()
        if re.search(r"\s&&\s+\{", line) and not line.startswith("if "):
            neg = True
        if cond.startswith("! "):
            cond, neg = cond[2:], not neg
        cond = re.sub(r"\s*>\s*/dev/null$", "", cond)
        m = re.match(r"^(?:test -f|\[ -f) \"?([^\"\s\]]+)\"?(?: \])?$", cond)
        if m and not neg:
            path = expand(m.group(1), env)
            out.append((n, classify_row("file_exists", path, None, False, None)))
            continue
        g = grep_of(cond, env)
        if g and "$(" not in cond:
            pat, files, regex, flags = g
            for f in files:
                path = f + "/**" if "r" in flags and os.path.isdir(f) else f
                kind = "must_not_contain" if neg else "must_contain"
                out.append((n, classify_row(kind, path, pat, regex, None)))
            continue
        bad.append(f"{name}:{n}: {line}")
    if loops:
        bad.append(f"{name}: a loop over {loops[-1][0]} is never closed")
    if bad:
        raise SystemExit("unaccounted lines:\n" + "\n".join(bad))
    return out


def q(s):
    """A TOML string."""
    if "'" not in s and "\n" not in s and "\t" not in s:
        return f"'{s}'"
    s = s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\t", "\\t")
    return f'"{s}"'


def slug(s):
    s = re.sub(r"\(\?[a-z]+\)|\\[Az]", "", s)
    s = re.sub(r"[^A-Za-z0-9]+", "_", s).strip("_").lower()
    return "_".join(s.split("_")[:6])[:48].strip("_")


def passes(kind, path, needle, regex):
    files = [f for f in globmod.glob(path.replace("/**", "/**/*"), recursive=True) if os.path.isfile(f)]
    if not files:
        return "no file"
    if kind == "file_exists":
        return None
    pat = needle.replace(r"\z", r"\Z") if regex else None
    texts = [open(f, encoding="utf-8", errors="replace").read() for f in files]
    found = any(re.search(pat, t) if regex else needle in t for t in texts)
    return None if found == (kind == "must_contain") else "fails on the tree"


def main(argv):
    base = argv[argv.index("--base") + 1] if "--base" in argv else BASE
    census = git_show(base, "docs/exit-scripts/census.tsv").split("\n")[1:]
    names = [f[0] for f in (l.split("\t") for l in census if l) if f[1] in CLASSES] + ALSO
    GONE.update(n for n in names if n not in KEEP)
    existing = git_show(base, "docs/exit-scripts/lint.toml")
    rows, order, table, failures, deleted = {}, [], [], [], []
    used = set(re.findall(r'^id = "(\w+)"', existing, re.M))
    for name in names:
        if name == "s580.sh":
            deleted.append(name)
            table.append((name, "-", "dropped", _S580[1]))
            continue
        if name in KEEP:
            table.append((name, "-", "kept", KEEP[name]))
            continue
        outcomes = read_script(name, git_show(base, f"scripts/exit/{name}"))
        if not outcomes:
            outcomes = [(1, drop("checks nothing"))]
        deleted.append(name)
        for n, o in outcomes:
            if o[0] == "drop":
                table.append((name, str(n), "dropped", o[1]))
                continue
            _, kind, path, needle, regex, mutate = o
            why = passes(kind, path, needle, regex)
            if why:
                failures.append(f"{name}:{n}: {why}: {kind} {path} {needle!r}")
                continue
            key = (kind, path, needle)
            if key not in rows:
                stem = f"{name[:-3].replace('-', '_')}_{slug(needle or path) or 'row'}"
                rid, k = stem, 2
                while rid in used:
                    rid, k = f"{stem}_{k}", k + 1
                used.add(rid)
                rows[key] = (rid, regex, mutate, name)
                order.append(key)
            table.append((name, str(n), "row", rows[key][0]))
    if failures:
        raise SystemExit("\n".join(failures))
    print(f"{len(deleted)} scripts deleted, {len(names) - len(deleted)} kept, {len(order)} rows")
    if "--write" not in argv:
        return 0

    block = [BEGIN]
    for kind, path, needle in order:
        rid, regex, mutate, name = rows[(kind, path, needle)]
        block += ["", "[[row]]", f'id = "{rid}"', f"glob = {q(path)}"]
        block.append("file_exists = true" if kind == "file_exists" else f"{kind} = {q(needle)}")
        if regex:
            block.append("regex = true")
        if mutate:
            block.append(f"mutate = {q(mutate)}")
        verb = {"must_contain": "has", "must_not_contain": "lacks", "file_exists": "exists"}[kind]
        block.append(f"reason = {q(f'from {name}: {path} {verb} what that stage required')}")
    with open("docs/exit-scripts/lint.toml", "w", encoding="utf-8") as f:
        f.write(existing.rstrip("\n") + "\n\n" + "\n".join(block) + "\n")
    with open("docs/exit-scripts/converted.tsv", "w", encoding="utf-8") as f:
        f.write("# SPDX-License-Identifier: GPL-3.0-or-later\n")
        f.write("script\tline\toutcome\trow or reason\n")
        f.writelines("\t".join(r) + "\n" for r in dict.fromkeys(table))
    rs = "crates/daemon/tests/it/exit_lint.rs"
    text = open(rs, encoding="utf-8").read()
    listed = re.search(r"rows!\(\n(.*?)\n\);", text, re.S)
    ids = re.findall(r"\w+", git_show(base, rs).split("rows!(\n")[-1].split("\n);")[0])
    ids += [rows[k][0] for k in order]
    body = "".join(f"    {i},\n" for i in ids).rstrip("\n")
    text = text[:listed.start(1)] + body + text[listed.end(1):]
    with open(rs, "w", encoding="utf-8") as f:
        f.write(text)
    for name in deleted:
        if os.path.exists(f"scripts/exit/{name}"):
            os.remove(f"scripts/exit/{name}")
    gone = {n[:-3] for n in deleted}
    w = "scripts/exit/weights.txt"
    keep = [l for l in open(w, encoding="utf-8").read().split("\n") if l.split(" ")[0] not in gone]
    with open(w, "w", encoding="utf-8") as f:
        f.write("\n".join(keep))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
