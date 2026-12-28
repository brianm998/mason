// SPDX-License-Identifier: GPL-3.0-or-later

//! Builds on a node (#1953).
//!
//! A self-update build waits for a `compile` slot on the coordinator, and a hot or busy coordinator
//! can hold it for hours. When a paired node has a free job slot, the coordinator's own runtime,
//! the node runtimes and the Swift monitor can be built there instead. The node gets the source
//! as for any job (`git archive` of the commit, through its mirror), builds **unsigned**, and the
//! coordinator takes the binaries back, checks that they are Mach-O of the right architecture,
//! signs them with `sign_identity` and installs them as `update::build`,
//! `node_runtime::cross_build` and `monitor_inplace::install` do. **Signing stays on the
//! coordinator**: the Developer ID key never leaves its keychain and a node still signs nothing.
//!
//! A node build that is refused, fails, or cannot be reached is never an error of the update: the
//! caller builds locally under its lease, as before.
//!
//! Everything that touches a node goes through [`crate::node_fleet::FleetIo`], so tests stand in
//! for it with a fake node.

use crate::daemon::Daemon;
use crate::node_runtime::{cross_out_dir, host_arch, triple_for};
use crate::update::{shell, Runtimes, UpdateCfg};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---- the setting ---------------------------------------------------------------------------------

/// `build_on_nodes` in `update.toml`: when a build is handed to a node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BuildOnNodes {
    /// Only when the local `compile` lease would wait, or heat holds it (the default).
    #[default]
    WhenHeld,
    /// Whenever a node can.
    Always,
    /// Never: every build is local.
    Never,
}

impl BuildOnNodes {
    pub fn parse(s: &str) -> Result<BuildOnNodes, String> {
        match s.trim() {
            "when-held" => Ok(BuildOnNodes::WhenHeld),
            "always" => Ok(BuildOnNodes::Always),
            "never" => Ok(BuildOnNodes::Never),
            o => Err(format!(
                "update.toml: `build_on_nodes` is `when-held`, `always` or `never`, not {o:?}"
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            BuildOnNodes::WhenHeld => "when-held",
            BuildOnNodes::Always => "always",
            BuildOnNodes::Never => "never",
        }
    }

    /// [`BuildOnNodes::asks`] for the monitor: a coordinator that only coordinates treats the build
    /// as held, so the monitor is built with the toolchain its suite was proved on (#2836).
    pub fn asks_monitor(self, would_wait: bool, coordinator_only: bool) -> bool {
        self.asks(would_wait || coordinator_only)
    }

    /// Is a node asked, given whether the local lease would wait? Pure.
    pub fn asks(self, would_wait: bool) -> bool {
        match self {
            BuildOnNodes::Never => false,
            BuildOnNodes::Always => true,
            BuildOnNodes::WhenHeld => would_wait,
        }
    }
}

// ---- what a build needs of a node -------------------------------------------------------------------

/// What a node must have to take a build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Need {
    /// The node's own architecture (a node runtime is built natively); `None`: any.
    pub arch: Option<String>,
    /// The Rust target the build is for: the node's own, or one `rustup` has added there.
    pub target: Option<String>,
    /// The Swift monitor: the node must have Xcode.
    pub monitor: bool,
}

/// The node, among `nodes` (`(nid, name, status)` of the ones that answered), to build for `need`:
/// accepting, with a job slot free, with what the build needs. The one with most slots free first,
/// then by name. Pure.
pub fn pick(nodes: &[(String, String, Value)], need: &Need) -> Option<(String, String)> {
    let mut ok: Vec<(i64, &String, &String)> = nodes
        .iter()
        .filter(|(_, _, s)| lacks(s, need).is_none())
        .map(|(nid, name, s)| (free_slots(s), nid, name))
        .collect();
    ok.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.cmp(b.2)));
    ok.first()
        .map(|(_, nid, name)| ((*nid).clone(), (*name).clone()))
}

fn free_slots(s: &Value) -> i64 {
    let j = &s["jobs"];
    match (j["max"].as_i64(), j["running"].as_i64()) {
        (Some(m), Some(r)) => m - r,
        _ => 1,
    }
}

/// Why `status` cannot take a build for `need`, or `None`. Pure; `mason node doctor` words the
/// same reasons.
pub fn lacks(s: &Value, need: &Need) -> Option<String> {
    if s["accepting"].as_bool() != Some(true) {
        return Some("it is not accepting work".into());
    }
    if free_slots(s) <= 0 {
        return Some("it has no job slot free".into());
    }
    let node_triple = triple_for(s["arch"].as_str().unwrap_or_default());
    if let Some(a) = &need.arch {
        if triple_for(a).is_none() || triple_for(a) != node_triple {
            return Some(format!("it is not a {a} machine"));
        }
    }
    let tc = &s["toolchains"];
    let has = |k: &str| tc[k].as_array().is_some_and(|a| !a.is_empty());
    if need.monitor {
        if !has("xcode") {
            return Some("it has no Xcode".into());
        }
        return None;
    }
    if !has("rust") {
        return Some("it has no Rust toolchain".into());
    }
    if let Some(t) = &need.target {
        let native = node_triple == Some(t.as_str());
        let added = tc["rust_targets"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(t)));
        if !native && !added {
            return Some(format!("rustup has no target {t} there"));
        }
    }
    None
}

/// The paired nodes that answered their last poll, `(nid, name, status)`.
pub fn answering(d: &Daemon) -> Vec<(String, String, Value)> {
    let (rows, views) = d.nodes.snapshot();
    rows.into_iter()
        .filter_map(|r| {
            let v = views.get(&r.nid).filter(|v| v.failures == 0)?;
            Some((r.nid, r.name, v.status.clone()?))
        })
        .collect()
}

// ---- a build, as a node is asked for it -----------------------------------------------------------------

/// One build for a node to run: `build` in a checkout of `sha`, and the files to send back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildJob {
    pub label: String,
    pub sha: String,
    pub build: String,
    /// Paths (globs allowed) relative to the checkout.
    pub results: Vec<String>,
    pub limit_s: u64,
}

/// One file the node sent back, by its path in the checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// What a node runs to build the runtime. `[update] build` is a coordinator-side command (it can
/// name coordinator paths, relays or agents), so a node never gets it.
const NODE_RUNTIME_BUILD: &str = "cargo build --release --bins";

/// The note for a node build that failed: names a missing build command for exit 126/127, and
/// says what the local fallback will run.
pub fn failure_note(
    node: &str,
    label: &str,
    err: &str,
    cfg: &UpdateCfg,
    custom_ok: bool,
) -> String {
    let missing = if err.contains("code 127") || err.contains("code 126") {
        format!(" (the build command does not exist on node {node})")
    } else {
        String::new()
    };
    let here = if custom_ok && cfg.build != NODE_RUNTIME_BUILD {
        "building with the update.toml build command"
    } else {
        "building here"
    };
    format!("node {node} could not build {label}: {err}{missing}; {here}")
}

/// The build of the daemon's binaries for `triple`, as `cargo` leaves them under `out_rel`.
pub fn runtime_job(cfg: &UpdateCfg, sha: &str, triple: &str) -> Result<BuildJob, String> {
    let out_rel = cross_out_dir(&cfg.out_dir, triple)?;
    let paths: Vec<String> = cfg.bins.iter().map(|b| format!("{out_rel}/{b}")).collect();
    Ok(BuildJob {
        label: format!("runtime for {triple}"),
        sha: sha.into(),
        // The binaries come back gzipped (and are unpacked here by `run_on_node`): together
        // they can be larger than a job's results may be.
        build: format!(
            "{NODE_RUNTIME_BUILD} --target {triple} && for f in {}; do if [ -f \"$f\" ]; then gzip -9 -c \"$f\" > \"$f.gz\"; fi; done",
            paths.join(" ")
        ),
        results: paths.iter().map(|p| format!("{p}.gz")).collect(),
        limit_s: 3600,
    })
}

/// `gzip -d` of `bytes`.
pub fn gunzip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::{Read, Write};
    let mut child = std::process::Command::new("gzip")
        .args(["-dc"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run gzip: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let input = bytes.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut out = vec![];
    child
        .stdout
        .take()
        .ok_or("no stdout")?
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    let _ = writer.join();
    let st = child.wait().map_err(|e| e.to_string())?;
    if st.success() {
        Ok(out)
    } else {
        Err("a file the node sent is not valid gzip".into())
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Where `swift build --arch <arch>` leaves the monitor, relative to the checkout.
pub fn monitor_out_rel(arch: &str) -> String {
    let a = if arch == "aarch64" { "arm64" } else { arch };
    format!("clients/swift/.build/{a}-apple-macosx/release")
}

/// The Swift monitor for `arch`: the commit is stamped into `BuildStamp.swift` as
/// `monitor_inplace` does, and the binary and its resource bundles come back.
pub fn monitor_job(sha: &str, arch: &str) -> BuildJob {
    let a = if arch == "aarch64" { "arm64" } else { arch };
    let out = monitor_out_rel(a);
    BuildJob {
        label: format!("monitor for {a}"),
        sha: sha.into(),
        build: format!(
            "printf '%s' {} > {} && cd clients/swift && swift build -c release --arch {a} --product MasonMonitor",
            sh_quote(&crate::monitor_inplace::stamp_source(sha)),
            crate::monitor_inplace::STAMP_FILE
        ),
        results: vec![format!("{out}/MasonMonitor"), format!("{out}/*.bundle")],
        limit_s: 3600,
    }
}

// ---- checking what came back ------------------------------------------------------------------------------

/// The architecture a thin 64-bit Mach-O is for: `arm64` or `x86_64`; `None` for anything else
/// (a script, a fat binary, a file cut short).
pub fn macho_arch(b: &[u8]) -> Option<&'static str> {
    if b.len() < 8 || b[..4] != [0xCF, 0xFA, 0xED, 0xFE] {
        return None;
    }
    match u32::from_le_bytes([b[4], b[5], b[6], b[7]]) {
        0x0100_000C => Some("arm64"),
        0x0100_0007 => Some("x86_64"),
        _ => None,
    }
}

fn norm_arch(arch: &str) -> &'static str {
    match triple_for(arch) {
        Some("aarch64-apple-darwin") => "arm64",
        Some(_) => "x86_64",
        None => "",
    }
}

/// Is `bytes` a Mach-O of `arch`? `Err` says what it was.
pub fn check_macho(name: &str, bytes: &[u8], arch: &str) -> Result<(), String> {
    let want = norm_arch(arch);
    match macho_arch(bytes) {
        Some(a) if a == want => Ok(()),
        Some(a) => Err(format!("{name} is a {a} binary, not {want}")),
        None => Err(format!("{name} is not a {want} Mach-O binary")),
    }
}

/// Install the binaries a node sent as the runtime `final_dir`: each one checked (its path is
/// `<out_rel>/<name>` for a name in `bins`, a Mach-O of `arch`), written under `.partial`,
/// signed by `sign` (the coordinator's key), then `SHA`, `READY` and the rename. With `app`, the
/// "MASON Daemon.app" of a node runtime is made as [`crate::node_runtime::cross_build`] does.
/// Nothing is installed when anything is wrong. A runtime that is ready is left alone.
#[allow(clippy::too_many_arguments)]
pub fn install_runtime(
    cfg: &UpdateCfg,
    rt: &Runtimes,
    sha: &str,
    final_dir: &Path,
    out_rel: &str,
    files: &[BuiltFile],
    arch: &str,
    sign: &dyn Fn(&Path) -> Result<(), String>,
    app: bool,
) -> Result<(), String> {
    if final_dir.join("READY").is_file() {
        return Ok(());
    }
    let mut keep: Vec<(&str, &BuiltFile)> = vec![];
    for f in files {
        let Some(name) = f.path.strip_prefix(&format!("{out_rel}/")) else {
            return Err(format!(
                "the node sent {:?}, which was not asked for",
                f.path
            ));
        };
        if name.contains('/') || !cfg.bins.iter().any(|b| b == name) {
            return Err(format!(
                "the node sent {:?}, which was not asked for",
                f.path
            ));
        }
        if keep.iter().any(|(n, _)| *n == name) {
            return Err(format!("the node sent {name} twice"));
        }
        check_macho(name, &f.bytes, arch)?;
        keep.push((name, f));
    }
    for need in ["masond", "step-host", "mason-mcp"] {
        if !keep.iter().any(|(n, _)| *n == need) {
            return Err(format!("the node's build did not produce {need}"));
        }
    }
    let partial = final_dir.with_extension("partial");
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
    let r = (|| -> Result<(), String> {
        for (name, f) in &keep {
            let p = partial.join(name);
            std::fs::write(&p, &f.bytes).map_err(|e| format!("{name}: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| e.to_string())?;
            }
            sign(&p)?;
        }
        std::fs::write(partial.join("SHA"), sha).map_err(|e| e.to_string())?;
        if app {
            make_app(cfg, rt, sha, &partial)?;
        }
        std::fs::write(partial.join("READY"), "").map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(e);
    }
    if let Some(parent) = final_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir_all(final_dir);
    std::fs::rename(&partial, final_dir).map_err(|e| e.to_string())
}

/// "MASON Daemon.app" of the signed `masond` in `partial`, made by the script of the same
/// commit (read from the mirror). No script in that commit: no app, as in `cross_build`.
fn make_app(cfg: &UpdateCfg, rt: &Runtimes, sha: &str, partial: &Path) -> Result<(), String> {
    let app_dir = partial.join("app");
    std::fs::create_dir_all(&app_dir).map_err(|e| e.to_string())?;
    let script = rt.root.join(format!("make-daemon-app-{sha}.sh"));
    let got = shell(
        &rt.root,
        &format!(
            "git --git-dir='{}' show {sha}:scripts/make-daemon-app.sh > '{}'",
            rt.mirror().display(),
            script.display()
        ),
        &rt.root.join(format!("{sha}-app.log")),
        &[],
    );
    if got.is_err() {
        let _ = std::fs::remove_file(&script);
        return Ok(());
    }
    let r = shell(
        &rt.root,
        &format!(
            "bash '{}' '{}' '{}' '{}'",
            script.display(),
            partial.join("masond").display(),
            app_dir.display(),
            cfg.sign_identity.as_deref().unwrap_or("")
        ),
        &rt.root.join(format!("{sha}-app.log")),
        &[],
    );
    let _ = std::fs::remove_file(&script);
    r
}

/// Lay a node's monitor files out as `swift build` leaves them, in `dest`: the binary and the
/// resource bundles, which `monitor_inplace::install` then puts beside the running binary. The
/// binary must be a Mach-O of `arch`; every path is plain and under `out_rel`.
pub fn write_monitor(
    files: &[BuiltFile],
    out_rel: &str,
    arch: &str,
    dest: &Path,
) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dest);
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut binary = false;
    for f in files {
        let rel = f
            .path
            .strip_prefix(&format!("{out_rel}/"))
            .and_then(crate::node_exec::plain_relative)
            .ok_or_else(|| format!("the node sent {:?}, which was not asked for", f.path))?;
        if rel == Path::new("MasonMonitor") {
            check_macho("MasonMonitor", &f.bytes, arch)?;
            binary = true;
        }
        let to = dest.join(&rel);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        std::fs::write(&to, &f.bytes).map_err(|e| format!("{}: {e}", rel.display()))?;
        #[cfg(unix)]
        if rel == Path::new("MasonMonitor") {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755));
        }
    }
    if !binary {
        return Err("the node's build did not produce MasonMonitor".into());
    }
    Ok(())
}

// ---- asking a node ----------------------------------------------------------------------------------------------

/// Would a `compile` lease be granted at once? It is asked for and given back. Heat and full
/// slots both read as "would wait".
pub fn lease_would_wait(broker: &crate::sched::Broker, label: &str, promoted: bool) -> bool {
    let id = broker.lease_open_update(label, promoted);
    let waits = !matches!(
        broker.lease_poll(id),
        crate::sched::LeaseState::Granted { .. }
    );
    broker.lease_close(id);
    waits
}

fn note(d: &Daemon, line: String) {
    tracing::info!("{line}");
    d.update_status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .log
        .push(line);
    d.poke();
}

/// What a build is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Product {
    /// The coordinator's own runtime, cross-built for its architecture.
    Coordinator,
    /// The runtime of a node of `arch`, built natively on a node of that architecture.
    NodeRuntime { arch: String },
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// Build `sha` on a node and install it, when `build_on_nodes` says to and one can. Returns the
/// node's name when the runtime is installed; `None` when the caller must build it itself (the
/// setting, no fit node, the node failed or sent the wrong thing: each said in the update's log).
pub fn build_runtime_on_node(
    d: &Arc<Daemon>,
    cfg: &UpdateCfg,
    rt: &Runtimes,
    sha: &str,
    product: &Product,
    would_wait: &dyn Fn() -> bool,
) -> Option<String> {
    if cfg.build_on_nodes == BuildOnNodes::Never || !cfg.build_on_nodes.asks(would_wait()) {
        return None;
    }
    let (arch, app) = match product {
        Product::Coordinator => (host_arch().to_string(), false),
        Product::NodeRuntime { arch } => (arch.clone(), true),
    };
    let triple = triple_for(&arch)?;
    let need = Need {
        arch: match product {
            Product::Coordinator => None,
            Product::NodeRuntime { arch } => Some(arch.clone()),
        },
        target: Some(triple.to_string()),
        monitor: false,
    };
    let io = d.nodes.io();
    let (nid, name) = io.pick_builder(d, &need)?;
    let job = match runtime_job(cfg, sha, triple) {
        Ok(j) => j,
        Err(e) => {
            note(d, format!("not building on a node: {e}"));
            return None;
        }
    };
    let final_dir = match product {
        Product::Coordinator => rt.dir(sha),
        Product::NodeRuntime { .. } => rt.root.join("node").join(triple).join(sha),
    };
    if matches!(product, Product::Coordinator) {
        set_where(d, Some(format!("building on {name}")), None);
    }
    note(
        d,
        format!("building {} of {} on {name}", job.label, short(sha)),
    );
    let started = Instant::now();
    let out_rel = cross_out_dir(&cfg.out_dir, triple).ok()?;
    let r = io.node_build(d, &nid, &job).and_then(|files| {
        install_runtime(
            cfg,
            rt,
            sha,
            &final_dir,
            &out_rel,
            &files,
            &arch,
            &|p| crate::update::sign_installed(p, cfg.sign_identity.as_deref()),
            app,
        )
    });
    match r {
        Ok(()) => {
            let secs = started.elapsed().as_secs();
            note(
                d,
                format!("built {} on {name} in {secs} s, signed here", job.label),
            );
            if matches!(product, Product::Coordinator) {
                set_where(d, Some(name.clone()), Some(secs));
            }
            Some(name)
        }
        Err(e) => {
            note(
                d,
                failure_note(
                    &name,
                    &job.label,
                    &e,
                    cfg,
                    matches!(product, Product::Coordinator),
                ),
            );
            if matches!(product, Product::Coordinator) {
                set_where(d, None, None);
            }
            None
        }
    }
}

/// Where the update's build ran and how long it took, for `mason update status` and the monitor.
pub fn set_where(d: &Daemon, at: Option<String>, secs: Option<u64>) {
    let mut s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
    s.build_where = at;
    s.build_secs = secs;
    drop(s);
    d.poke();
}

/// Build the Swift monitor of `sha` on a node, for the coordinator's architecture. Returns the
/// node's name and a directory laid out as `swift build` leaves it, for
/// [`crate::monitor_inplace::install`]; `None` to build here.
pub fn monitor_on_node(
    d: &Arc<Daemon>,
    cfg: &UpdateCfg,
    rt: &Runtimes,
    sha: &str,
    would_wait: &dyn Fn() -> bool,
) -> Option<(String, PathBuf)> {
    let only = crate::place::coordinator_only(d);
    if !cfg.build_on_nodes.asks_monitor(would_wait(), only) {
        note(
            d,
            if cfg.build_on_nodes == BuildOnNodes::Never {
                "building the monitor here: build_on_nodes = never".to_string()
            } else {
                "building the monitor here: a compile slot is free here".to_string()
            },
        );
        return None;
    }
    let arch = host_arch();
    let io = d.nodes.io();
    let Some((nid, name)) = io.pick_builder(
        d,
        &Need {
            monitor: true,
            ..Default::default()
        },
    ) else {
        note(
            d,
            "building the monitor here: no node offers monitor builds".to_string(),
        );
        return None;
    };
    let job = monitor_job(sha, arch);
    note(
        d,
        format!("building the monitor of {} on {name}", short(sha)),
    );
    let dest = rt
        .root
        .join("src")
        .join(format!("monitor-node-{}", short(sha)));
    let r = io
        .node_build(d, &nid, &job)
        .and_then(|files| write_monitor(&files, &monitor_out_rel(arch), arch, &dest));
    match r {
        Ok(()) => Some((name, dest)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dest);
            note(
                d,
                format!("node {name} could not build the monitor: {e}; building here"),
            );
            None
        }
    }
}

/// Get the build's commit to the node and its job started there. A node that already has the
/// commit is sent no bundle (s2230); one that says it lacks the commit after all gets the whole
/// history once more.
pub(crate) fn deliver(
    c: &dyn crate::node_exec::SnapshotNode,
    mirror: &Path,
    project: &str,
    id: &crate::node_run::NodeJobId,
    sha: &str,
    body: &Value,
) -> Result<(), String> {
    use crate::node_exec::{send_snapshot_to, Started};
    let mut full = false;
    for attempt in 0..2 {
        send_snapshot_to(c, mirror, project, id, sha, sha, None, full)?;
        match c.start(body)? {
            Started::Yes => return Ok(()),
            Started::NoRoom(w) => return Err(format!("node {} has no room: {w}", c.node_name())),
            Started::Lacks if attempt == 0 => full = true,
            Started::Lacks => break,
        }
    }
    Err(format!("node {} still lacks the commit", c.node_name()))
}

/// The `POST /node/jobs` body of a build job.
fn update_build_body(
    id: &crate::node_run::NodeJobId,
    project: &str,
    job: &BuildJob,
    lease_s: u64,
) -> Value {
    json!({
        "id": id.as_str(), "project": project, "sha": job.sha,
        "run": {
            "command": "true",
            "build": job.build,
            "results_file": job.results.join(" "),
            // The commit a runtime build stamps into `--version`.
            "env": {"MASON_BUILD_SHA": job.sha},
        },
        "limit_s": job.limit_s, "lease_s": lease_s,
    })
}

/// The real thing: the node's job machinery. The mirror's commits go as a bundle, the job runs
/// the build, and its result files come back as the job's artifact.
pub fn run_on_node(d: &Arc<Daemon>, nid: &str, job: &BuildJob) -> Result<Vec<BuiltFile>, String> {
    use crate::node_client::block_on;
    use crate::node_exec::Candidate;
    let (row, client, _) = d
        .nodes
        .client_for(d, nid)
        .ok_or("the node is not paired any more")?;
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let rt = Runtimes::new(&d.cfg.data_dir);
    let c = Candidate {
        nid: nid.to_string(),
        name: row.name.clone(),
        client,
        lease_s: cfg.settings_for(&row.name).lease_s,
    };
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = format!(
        "update-build-{}-{}-{}",
        short(&job.sha),
        crate::daemon::now_ms(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let id = crate::node_run::NodeJobId::for_run(&id);
    let project = "mason";
    let body = update_build_body(&id, project, job, c.lease_s);
    deliver(&c, &rt.mirror(), project, &id, &job.sha, &body)?;
    let poll = crate::node_exec::poll_interval();
    let lost_after = cfg.lost_after_polls.max(1);
    let give_up = Instant::now() + Duration::from_secs(job.limit_s + 120);
    let mut misses = 0u32;
    let cancel = |why: &str| {
        let _ = block_on(c.client.request("DELETE", &id.path(""), None));
        why.to_string()
    };
    loop {
        if d.is_shutting_down() {
            return Err(cancel("the daemon is shutting down"));
        }
        if Instant::now() > give_up {
            return Err(cancel("the build did not finish in time"));
        }
        match block_on(c.client.request("GET", &id.path(""), None)) {
            Ok(r) if r.status == 200 => {
                misses = 0;
                let j = r.json()["job"].clone();
                match j["state"].as_str().unwrap_or("running") {
                    "running" => {}
                    "done" => break,
                    s => {
                        let why = j["why"].as_str().unwrap_or_default();
                        let _ = block_on(c.client.request("POST", &id.path("/ack"), None));
                        return Err(format!("node {} {s} the build: {why}", c.name));
                    }
                }
            }
            _ => {
                misses += 1;
                if misses >= lost_after {
                    return Err(format!("node {} stopped answering", c.name));
                }
            }
        }
        std::thread::sleep(poll);
    }
    let art = block_on(c.client.request("GET", &id.path("/artifact"), None))
        .map_err(|e| e.to_string())?;
    let _ = block_on(c.client.request("POST", &id.path("/ack"), None));
    if art.status != 200 {
        return Err(format!(
            "node {} gave no result: {}",
            c.name,
            art.error_text()
        ));
    }
    let a = art.json();
    let code = a["result"]["code"].as_i64().unwrap_or(-1);
    if code != 0 || a["result"]["timed_out"].as_bool() == Some(true) {
        return Err(format!(
            "the build on node {} ended with code {code} in its {} step",
            c.name,
            a["result"]["phase"].as_str().unwrap_or("?")
        ));
    }
    let mut out = vec![];
    for f in a["results"].as_array().into_iter().flatten() {
        let path = f["path"].as_str().unwrap_or_default().to_string();
        let bytes = crate::node_run::base64_decode(f["b64"].as_str().unwrap_or_default())
            .ok_or("a result file is not base64")?;
        match path.strip_suffix(".gz") {
            Some(plain) => out.push(BuiltFile {
                path: plain.to_string(),
                bytes: gunzip(&bytes)?,
            }),
            None => out.push(BuiltFile { path, bytes }),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn macho(arch: &str) -> Vec<u8> {
        let cpu: u32 = if arch == "arm64" {
            0x0100_000C
        } else {
            0x0100_0007
        };
        let mut b = vec![0xCF, 0xFA, 0xED, 0xFE];
        b.extend_from_slice(&cpu.to_le_bytes());
        b.extend_from_slice(b"fake binary");
        b
    }

    fn node(name: &str, arch: &str, running: i64, tc: Value) -> (String, String, Value) {
        (
            format!("n-{name}"),
            name.into(),
            json!({"accepting": true, "arch": arch, "jobs": {"running": running, "max": 4}, "toolchains": tc}),
        )
    }

    fn cfg() -> UpdateCfg {
        UpdateCfg::parse("repo = \"x\"\n").unwrap()
    }

    fn files(arch: &str, out_rel: &str) -> Vec<BuiltFile> {
        ["masond", "step-host", "mason-mcp"]
            .iter()
            .map(|n| BuiltFile {
                path: format!("{out_rel}/{n}"),
                bytes: macho(arch),
            })
            .collect()
    }

    #[test]
    fn the_setting_reads_and_decides() {
        assert_eq!(cfg().build_on_nodes, BuildOnNodes::WhenHeld);
        for (t, m) in [
            ("when-held", BuildOnNodes::WhenHeld),
            ("always", BuildOnNodes::Always),
            ("never", BuildOnNodes::Never),
        ] {
            let c = UpdateCfg::parse(&format!("repo = \"x\"\nbuild_on_nodes = \"{t}\"\n")).unwrap();
            assert_eq!(c.build_on_nodes, m);
            assert_eq!(m.name(), t);
        }
        assert!(UpdateCfg::parse("repo = \"x\"\nbuild_on_nodes = \"sometimes\"\n").is_err());
        assert!(!BuildOnNodes::Never.asks(true));
        assert!(BuildOnNodes::Always.asks(false));
        assert!(BuildOnNodes::WhenHeld.asks(true));
        assert!(!BuildOnNodes::WhenHeld.asks(false));
    }

    #[test]
    fn a_coordinator_that_only_coordinates_asks_a_node_for_the_monitor() {
        // A free local slot (would_wait = false) still asks, unless the setting says never.
        assert!(BuildOnNodes::WhenHeld.asks_monitor(false, true));
        assert!(BuildOnNodes::Always.asks_monitor(false, true));
        assert!(!BuildOnNodes::Never.asks_monitor(true, true));
        assert!(!BuildOnNodes::WhenHeld.asks_monitor(false, false));
        assert!(BuildOnNodes::WhenHeld.asks_monitor(true, false));
    }

    #[test]
    fn a_node_is_picked_only_with_what_the_build_needs() {
        let rust = json!({"rust": ["1.96.0"], "xcode": ["27.0"]});
        let with_target =
            json!({"rust": ["1.96.0"], "rust_targets": ["x86_64-apple-darwin"], "xcode": []});
        let cross = Need {
            target: Some("x86_64-apple-darwin".into()),
            ..Default::default()
        };
        // An arm64 node without the x86_64 target is not chosen; one with it is.
        let nodes = vec![
            node("plain", "arm64", 0, rust.clone()),
            node("ready", "arm64", 3, with_target),
        ];
        assert_eq!(pick(&nodes, &cross).unwrap().1, "ready");
        assert!(pick(&nodes[..1], &cross).is_none());
        // Native needs no target.
        let native = Need {
            arch: Some("arm64".into()),
            target: Some("aarch64-apple-darwin".into()),
            ..Default::default()
        };
        assert_eq!(pick(&nodes, &native).unwrap().1, "plain", "most free slots");
        let intel = Need {
            arch: Some("x86_64".into()),
            ..native.clone()
        };
        assert!(pick(&nodes, &intel).is_none());
        // The monitor needs Xcode.
        let mon = Need {
            monitor: true,
            ..Default::default()
        };
        assert_eq!(pick(&nodes, &mon).unwrap().1, "plain");
        assert!(pick(&nodes[1..], &mon).is_none());
        // Full, or not accepting.
        let full = vec![node("full", "arm64", 4, rust.clone())];
        assert!(pick(&full, &native).is_none());
        let mut off = node("off", "arm64", 0, rust);
        off.2["accepting"] = json!(false);
        assert!(pick(&[off], &native).is_none());
    }

    #[test]
    fn mach_o_architecture_is_read_from_the_header() {
        assert_eq!(macho_arch(&macho("arm64")), Some("arm64"));
        assert_eq!(macho_arch(&macho("x86_64")), Some("x86_64"));
        assert_eq!(macho_arch(b"#!/bin/sh\n echo hi"), None);
        assert_eq!(macho_arch(&[0xCF, 0xFA]), None);
        assert!(check_macho("masond", &macho("arm64"), "x86_64")
            .unwrap_err()
            .contains("arm64 binary, not x86_64"));
        assert!(check_macho("masond", b"nope....", "arm64").is_err());
        assert!(check_macho("masond", &macho("arm64"), "aarch64").is_ok());
    }

    #[test]
    fn right_binaries_are_signed_here_and_installed() {
        let t = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(t.path());
        std::fs::create_dir_all(&rt.root).unwrap();
        let out_rel = cross_out_dir(&cfg().out_dir, "x86_64-apple-darwin").unwrap();
        let signed = std::sync::Mutex::new(vec![]);
        install_runtime(
            &cfg(),
            &rt,
            SHA,
            &rt.dir(SHA),
            &out_rel,
            &files("x86_64", &out_rel),
            "x86_64",
            &|p| {
                signed
                    .lock()
                    .unwrap()
                    .push(p.file_name().unwrap().to_owned());
                Ok(())
            },
            false,
        )
        .unwrap();
        assert!(rt.is_ready(SHA));
        assert_eq!(
            std::fs::read_to_string(rt.dir(SHA).join("SHA")).unwrap(),
            SHA
        );
        assert!(rt.dir(SHA).join("masond").is_file());
        assert_eq!(
            signed.lock().unwrap().len(),
            3,
            "each binary signed by the coordinator"
        );
        assert!(!rt.root.join(format!("{SHA}.partial")).exists());
    }

    #[test]
    fn wrong_binaries_are_refused_and_nothing_is_installed() {
        let t = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(t.path());
        std::fs::create_dir_all(&rt.root).unwrap();
        let out_rel = cross_out_dir(&cfg().out_dir, "x86_64-apple-darwin").unwrap();
        let sign = |_: &Path| -> Result<(), String> { panic!("nothing wrong is signed") };
        // The wrong architecture.
        let e = install_runtime(
            &cfg(),
            &rt,
            SHA,
            &rt.dir(SHA),
            &out_rel,
            &files("arm64", &out_rel),
            "x86_64",
            &sign,
            false,
        )
        .unwrap_err();
        assert!(e.contains("not x86_64"), "{e}");
        // A script in place of a binary, a file not asked for, a missing binary.
        let mut script = files("x86_64", &out_rel);
        script[0].bytes = b"#!/bin/sh\n".to_vec();
        let mut extra = files("x86_64", &out_rel);
        extra.push(BuiltFile {
            path: "../escape".into(),
            bytes: macho("x86_64"),
        });
        for (name, fs) in [
            ("script", script),
            ("extra", extra),
            ("missing", files("x86_64", &out_rel)[..2].to_vec()),
        ] {
            let r = install_runtime(
                &cfg(),
                &rt,
                SHA,
                &rt.dir(SHA),
                &out_rel,
                &fs,
                "x86_64",
                &sign,
                false,
            );
            assert!(r.is_err(), "{name}");
        }
        assert!(!rt.is_ready(SHA));
        assert!(!rt.dir(SHA).exists());
    }

    #[test]
    fn the_monitor_comes_back_with_its_bundles_and_installs_beside_the_binary() {
        let t = tempfile::tempdir().unwrap();
        let out = monitor_out_rel("arm64");
        let got = vec![
            BuiltFile {
                path: format!("{out}/MasonMonitor"),
                bytes: macho("arm64"),
            },
            BuiltFile {
                path: format!("{out}/MasonMonitor_MasonMascot.bundle/a.png"),
                bytes: b"art".to_vec(),
            },
            BuiltFile {
                path: format!("{out}/MasonMonitor_Other.bundle/sub/b.txt"),
                bytes: b"b".to_vec(),
            },
        ];
        let built = t.path().join("built");
        write_monitor(&got, &out, "arm64", &built).unwrap();
        // Beside a running binary.
        let run = t.path().join("run");
        std::fs::create_dir_all(&run).unwrap();
        let binary = run.join("MasonMonitor");
        std::fs::write(&binary, b"old").unwrap();
        crate::monitor_inplace::install(&built, &binary).unwrap();
        assert_eq!(std::fs::read(&binary).unwrap(), macho("arm64"));
        assert_eq!(
            std::fs::read(run.join("MasonMonitor_MasonMascot.bundle/a.png")).unwrap(),
            b"art"
        );
        assert_eq!(
            std::fs::read(run.join("MasonMonitor_Other.bundle/sub/b.txt")).unwrap(),
            b"b"
        );
        // The wrong architecture, no binary, or a path out of the tree is refused.
        assert!(write_monitor(&got, &out, "x86_64", &t.path().join("w1")).is_err());
        assert!(write_monitor(&got[1..], &out, "arm64", &t.path().join("w2")).is_err());
        let evil = vec![BuiltFile {
            path: format!("{out}/../../x"),
            bytes: vec![1],
        }];
        assert!(write_monitor(&evil, &out, "arm64", &t.path().join("w3")).is_err());
    }

    #[test]
    fn the_jobs_ask_for_the_builds_the_local_ones_make() {
        let c = cfg();
        let j = runtime_job(&c, SHA, "x86_64-apple-darwin").unwrap();
        assert!(
            j.build
                .starts_with("cargo build --release --bins --target x86_64-apple-darwin && "),
            "{}",
            j.build
        );
        assert!(j
            .results
            .contains(&"target/x86_64-apple-darwin/release/masond.gz".to_string()));
        assert!(j.build.contains("gzip -9"), "{}", j.build);
        let mut custom = cfg();
        custom.build = "bash /some/coordinator/script.sh".into();
        let j = runtime_job(&custom, SHA, "aarch64-apple-darwin").unwrap();
        assert!(j
            .build
            .starts_with("cargo build --release --bins --target aarch64-apple-darwin && "));
        assert!(
            !j.build.contains("/some/coordinator/script.sh"),
            "{}",
            j.build
        );
        let n = failure_note(
            "marmot",
            "runtime",
            "ended with code 127 in its build step",
            &custom,
            true,
        );
        assert!(n.contains("does not exist on node marmot"), "{n}");
        assert!(
            n.contains("update.toml build command") && !n.contains("building here"),
            "{n}"
        );
        let n = failure_note("marmot", "runtime", "boom", &c, true);
        assert!(n.contains("building here"), "{n}");
        // Packed with the system gzip, unpacked the same way.
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("x");
        std::fs::write(&f, b"hello hello hello").unwrap();
        let z = std::process::Command::new("gzip")
            .args(["-9", "-c"])
            .arg(&f)
            .output()
            .unwrap()
            .stdout;
        assert_eq!(gunzip(&z).unwrap(), b"hello hello hello");
        assert!(gunzip(b"not gzip").is_err());
        let m = monitor_job(SHA, "arm64");
        assert!(
            m.build.contains("--arch arm64 --product MasonMonitor"),
            "{}",
            m.build
        );
        assert!(
            m.build.contains(SHA),
            "the commit is stamped in: {}",
            m.build
        );
        assert!(m.build.contains(crate::monitor_inplace::STAMP_FILE));
        assert!(m.results.iter().any(|r| r.ends_with("*.bundle")));
    }

    #[test]
    fn a_node_that_already_has_the_commit_starts_the_build_with_no_bundle() {
        use crate::node_exec::fake::*;
        let t = tempfile::tempdir().unwrap();
        let c = repo(t.path(), 2);
        let node = FakeNode::having(&[&c[1]]);
        let body = json!({"id": "b"});
        assert_eq!(
            deliver(
                &node,
                t.path(),
                "mason",
                &crate::node_run::NodeJobId::for_run("s2230-f"),
                &c[1],
                &body
            ),
            Ok(())
        );
        assert!(node.bundles.borrow().is_empty());
        assert_eq!(*node.started.borrow(), 1);
    }

    #[test]
    fn a_node_whose_mirror_lost_the_commit_gets_the_whole_history_once() {
        use crate::node_exec::fake::*;
        use crate::node_exec::Started;
        let t = tempfile::tempdir().unwrap();
        let c = repo(t.path(), 2);
        let node = FakeNode::having(&[&c[1]]);
        node.starts.borrow_mut().push_back(Started::Lacks);
        let body = json!({"id": "b"});
        assert_eq!(
            deliver(
                &node,
                t.path(),
                "mason",
                &crate::node_run::NodeJobId::for_run("s2230-g"),
                &c[1],
                &body
            ),
            Ok(())
        );
        let bundles = node.bundles.borrow();
        assert_eq!(bundles.len(), 1, "one full bundle after Lacks");
        assert!(
            bundle_header(&bundles[0]).0.is_empty(),
            "a full bundle needs nothing"
        );
        assert_eq!(*node.started.borrow(), 2);
        // A node that still lacks it is an error, which the caller builds here for.
        let node = FakeNode::having(&[&c[1]]);
        node.starts
            .borrow_mut()
            .extend([Started::Lacks, Started::Lacks]);
        let e = deliver(
            &node,
            t.path(),
            "mason",
            &crate::node_run::NodeJobId::for_run("s2230-h"),
            &c[1],
            &body,
        )
        .unwrap_err();
        assert!(e.contains("still lacks the commit"), "{e}");
    }

    #[test]
    fn an_update_build_start_body_passes_the_nodes_check() {
        let job = BuildJob {
            label: "monitor".into(),
            sha: "a".repeat(40),
            build: "make".into(),
            results: vec!["out/*".into(), "x".into()],
            limit_s: 600,
        };
        let id = crate::node_run::NodeJobId::for_run("update-build-aaaaaaaaaa-1797710531504-3");
        let body = update_build_body(&id, "mason", &job, 300);
        let req = crate::node_run::StartReq::parse(&body).expect("the node takes the body");
        assert_eq!(req.id, id.as_str());
        assert_eq!(req.project, "mason");
        let commit = ("MASON_BUILD_SHA".to_string(), job.sha.clone());
        assert!(req.env.contains(&commit), "{:?}", req.env);
    }
}
