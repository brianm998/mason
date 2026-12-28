// SPDX-License-Identifier: GPL-3.0-or-later

//! A sharded run builds the workspace tests once (#2892): `.github/workflows/mason-run.yml` has a
//! `build` job that uploads the built tests, and the `run` job needs it and downloads the same
//! artifact. These read the workflow file as text, as `ci_jobs_pay` reads the CI files.

fn workflow() -> String {
    std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.github/workflows/mason-run.yml"
    ))
    .unwrap()
}

/// The lines of the top-level job `name`, up to the next job (a line of two spaces and a key).
fn job(text: &str, name: &str) -> String {
    let head = format!("  {name}:");
    let mut out = String::new();
    let mut inside = false;
    for l in text.lines() {
        let b = l.as_bytes();
        let is_key = b.len() > 3 && b[0] == b' ' && b[1] == b' ' && b[2] != b' ' && b[2] != b'#';
        if is_key {
            inside = l == head;
        }
        if inside {
            out.push_str(l);
            out.push('\n');
        }
    }
    assert!(!out.is_empty(), "no job {name}");
    out
}

fn artifact_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("name: mason-prebuilt"))
        .map(|s| format!("mason-prebuilt{s}"))
        .collect()
}

#[test]
fn the_run_job_needs_the_build_job() {
    let w = workflow();
    let run = job(&w, "run");
    assert!(
        run.lines().any(|l| l.trim() == "needs: build"),
        "the run job does not need build"
    );
}

#[test]
fn the_run_job_downloads_the_artifact_the_build_job_uploads() {
    let w = workflow();
    let up = job(&w, "build");
    let down = job(&w, "run");
    assert!(up.contains("actions/upload-artifact@"));
    assert!(down.contains("actions/download-artifact@"));
    let up_names = artifact_names(&up);
    let down_names = artifact_names(&down);
    assert_eq!(up_names, vec!["mason-prebuilt".to_string()]);
    assert_eq!(up_names, down_names);
}

#[test]
fn the_build_job_emits_the_manifest_only_for_a_sharded_run() {
    let w = workflow();
    let build = job(&w, "build");
    assert!(build.contains("MASON_EMIT_MANIFEST="));
    assert!(build.contains("if: ${{ inputs.sharded == 'true' }}"));
    // The shards run what was built and never build again.
    let run = job(&w, "run");
    assert!(run.contains("export MASON_PREBUILT="));
    assert!(!run.contains("MASON_EMIT_MANIFEST"));
}

/// The text from the `*test-shard.py*)` case arm to its `;;`, or "" when there is none.
fn test_shard_arm(job_text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for l in job_text.lines() {
        if l.trim() == "*test-shard.py*)" {
            inside = true;
        } else if inside && l.trim() == ";;" {
            break;
        } else if inside {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

#[test]
fn only_a_test_shard_split_is_built_once_and_other_split_suites_run_their_own_command() {
    // An exit-scripts split ran shard 1's scripts in the build job for up to 88 min and then
    // every shard failed with "the build job produced no prebuilt tests" (2026-12-17, s3170).
    let w = workflow();
    let build = job(&w, "build");
    let arm = test_shard_arm(&build);
    assert!(
        arm.contains("MASON_EMIT_MANIFEST="),
        "the build job emits outside the test-shard.py arm"
    );
    assert_eq!(build.matches("MASON_EMIT_MANIFEST=").count(), 1);
    assert!(build.contains("nothing to build"));
    let run = job(&w, "run");
    let arm = test_shard_arm(&run);
    assert!(arm.contains("export MASON_PREBUILT="));
    assert!(arm.contains("produced no prebuilt tests"));
    assert_eq!(run.matches("export MASON_PREBUILT=").count(), 1);
    assert_eq!(run.matches("produced no prebuilt tests").count(), 1);
}
