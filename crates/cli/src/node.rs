// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason node ...`: the commands of running work on other Macs (`docs/nodes.md`). On the node:
//! `pair-code`, `accept on|off`, `status`, `jobs`, `stop-jobs`, `coordinators [remove NAME]`.
//! On the coordinator: `list`, `show`, `sync`, `add`, `remove`, `use on|off`, `set NAME KEY N`. Each is one call to the daemon of
//! the data directory in use, so on a node that runs as another macOS user, run them as that
//! user (`sudo -u masonnode mason node ...`, see docs/nodes.md).

use crate::client::Daemon;
use crate::{die, finish, or_die, Args};
use serde_json::{json, Value};

pub const COMMANDS: &str = "node pair-code | accept on|off | status | doctor | jobs | stop-jobs | coordinators [remove NAME]  (on a node)\n       node list | load [NAME] [--hours N] | show NAME | sync NAME --project P [--base BRANCH] | add [NAME | --host H:PORT --fp FINGERPRINT] [--code C] [--name N] | remove NAME | use on|off | set NAME KEY N | update NAME|--all | export-runtime --arch ARCH --out DIR  (on the coordinator)";

/// The memory readings and leftovers of a node's status, as one line.
fn memory_line(r: &serde_json::Value) -> String {
    let level = match r["memory"]["pressure"].as_u64() {
        Some(1) => "normal".to_string(),
        Some(2) => "warning".to_string(),
        Some(4) => "critical".to_string(),
        Some(n) => format!("level {n}"),
        None => "?".to_string(),
    };
    let swap = r["memory"]["swap_used_mb"]
        .as_u64()
        .map_or("?".to_string(), |mb| {
            format!("{:.1} GB", mb as f64 / 1024.0)
        });
    let note = r["memory"]["swap_note"]
        .as_str()
        .map_or(String::new(), |n| format!(" [{n}]"));
    format!(
        "memory pressure {level}   swap in use {swap} (limit {} GB){note}   leftover processes stopped {}",
        r["memory"]["max_swap_used_gb"],
        r["leftovers_stopped"].as_u64().unwrap_or(0)
    )
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("?")
}

fn on_off(a: &mut Args, what: &str) -> bool {
    match a.pos().as_deref() {
        Some("on") => true,
        Some("off") => false,
        _ => die(&format!("{what}: say `on` or `off`")),
    }
}

fn as_owner() {
    // Changing what a machine does is the owner's act: say who.
    crate::act_as_owner();
}

fn pct(v: &Value) -> String {
    v.as_u64().map_or("?".into(), |p| format!("{p}%"))
}

pub fn run(a: &mut Args, d: &Daemon, json_out: bool) {
    let sub = a
        .pos()
        .unwrap_or_else(|| die(&format!("which node command?\n       {COMMANDS}")));
    match sub.as_str() {
        "pair-code" => {
            finish(a);
            let r = or_die(d.call("POST", "/node/pair-code", Some(&json!({}))));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "Pairing code: {}   (valid {} s, used once)",
                s(&r["code"]),
                r["expires_in_s"]
            );
            println!("Fingerprint:  {}", s(&r["fingerprint"]));
            println!("Port:         {}", r["port"]);
            println!(
                "\nOn the coordinator:  mason node add {} --code {}\n  or, if mDNS cannot see this Mac:\n  mason node add --host <address>:{} --fp {} --code {}",
                s(&r["host"]).trim_end_matches(".local"),
                s(&r["code"]),
                r["port"],
                s(&r["fingerprint"]),
                s(&r["code"]),
            );
        }
        "accept" => {
            let on = on_off(a, "mason node accept");
            finish(a);
            as_owner();
            let r = or_die(d.call("POST", "/node/accept", Some(&json!({"on": on}))));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "This Mac {} work from other Macs. Running jobs are not stopped (`mason node stop-jobs` does that).",
                if on { "now accepts" } else { "no longer accepts new" }
            );
        }
        "status" => {
            finish(a);
            let r = or_die(d.call("GET", "/node/status", None));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "{} ({} {}, {} cores): {}",
                s(&r["name"]),
                s(&r["arch"]),
                s(&r["os"]),
                r["cores"],
                if r["accepting"] == true {
                    "accepting work".to_string()
                } else {
                    format!("not accepting: {}", s(&r["why_not"]))
                }
            );
            println!(
                "switch {}   CPU {} (other work {})   die {}   disk {} GB free   jobs {} of {}",
                if r["switch"]["on"] == true {
                    "on"
                } else {
                    "off"
                },
                pct(&r["cpu_pct"]),
                pct(&r["other_cpu_pct"]),
                r["thermal"]["die_c"]
                    .as_f64()
                    .map_or("?".into(), |c| format!("{c:.0} °C")),
                r["disk_free_gb"],
                r["jobs"]["running"],
                r["jobs"]["max"],
            );
            println!("{}", memory_line(&r));
            for v in r["disks"].as_array().into_iter().flatten() {
                println!(
                    "disk {}: {} GB free (needs {})",
                    s(&v["path"]),
                    v["free_gb"],
                    v["needs_gb"]
                );
            }
            for p in r["disks_unreadable"].as_array().into_iter().flatten() {
                println!("disk {}: free space could not be read", s(p));
            }
            for k in r["signing"]["keychains"].as_array().into_iter().flatten() {
                println!(
                    "signing keychain {}: {}",
                    s(&k["path"]),
                    if k["locked"] == true {
                        "LOCKED"
                    } else {
                        "unlocked"
                    }
                );
            }
            if let Some(cmd) = signing_unlock_command(&r["signing"]) {
                println!("to unlock it, on the node:\n{cmd}");
            }
            for sl in r["build_dirs"].as_array().into_iter().flatten() {
                for dd in sl["dirs"].as_array().into_iter().flatten() {
                    let mb = dd["deps_bytes"].as_u64().unwrap_or(0) as f64 / (1024.0 * 1024.0);
                    println!(
                        "build dir {} {}: deps {mb:.1} MB{}",
                        s(&sl["slot"]),
                        s(&dd["path"]),
                        if dd["over_limit"] == true {
                            "  WARNING: over the limit, renamed aside before the next job there"
                        } else {
                            ""
                        }
                    );
                }
            }
            println!("serving as a node: {}", r["serving"]);
            println!("settings in force: {}", r["settings"]);
            let cs = r["coordinators"].as_array().cloned().unwrap_or_default();
            if cs.is_empty() {
                println!("no coordinator is paired (`mason node pair-code`)");
            }
            for c in cs {
                println!("coordinator {}", s(&c["name"]));
            }
        }
        "doctor" => {
            finish(a);
            let r = or_die(d.call("POST", "/node/doctor", Some(&json!({}))));
            if json_out {
                println!("{r:#}");
            } else {
                for c in r["checks"].as_array().cloned().unwrap_or_default() {
                    let mark = match (c["ok"] == true, c["blocks"] == true) {
                        (true, _) => "ok  ",
                        (false, true) => "FAIL",
                        (false, false) => "note",
                    };
                    println!("{mark} {:<13} {}", s(&c["name"]), s(&c["detail"]));
                    if let Some(cmd) = c["command"].as_str().filter(|c| !c.is_empty()) {
                        println!("{cmd}");
                    }
                }
                if let Ok(st) = d.call("GET", "/node/status", None) {
                    println!("{}", memory_line(&st));
                }
                println!(
                    "{}",
                    if r["ok"] == true {
                        "This node can take work."
                    } else {
                        "This node will not take work until the FAIL lines are fixed (docs/nodes.md)."
                    }
                );
            }
            if r["ok"] != true {
                std::process::exit(1);
            }
        }
        "jobs" => {
            finish(a);
            let r = or_die(d.call("GET", "/node/jobs", None));
            if json_out {
                return println!("{r:#}");
            }
            let jobs = r["jobs"].as_array().cloned().unwrap_or_default();
            if jobs.is_empty() {
                println!("no jobs are running here");
            }
            for j in jobs {
                println!("{j}");
            }
        }
        "stop-jobs" => {
            finish(a);
            as_owner();
            let r = or_die(d.call("POST", "/node/stop-jobs", Some(&json!({}))));
            if json_out {
                return println!("{r:#}");
            }
            println!("cancelled {} job(s)", r["cancelled"]);
        }
        "coordinators" => match a.pos().as_deref() {
            None | Some("list") => {
                finish(a);
                let r = or_die(d.call("GET", "/node/coordinators", None));
                if json_out {
                    return println!("{r:#}");
                }
                let cs = r["coordinators"].as_array().cloned().unwrap_or_default();
                if cs.is_empty() {
                    println!("no coordinator is paired");
                }
                for c in cs {
                    println!("{:<24} {}", s(&c["name"]), s(&c["fingerprint"]));
                }
            }
            Some("remove") => {
                let name = a.pos().unwrap_or_else(|| {
                    die("which coordinator? `mason node coordinators remove NAME`")
                });
                finish(a);
                as_owner();
                let r = or_die(d.call(
                    "POST",
                    "/node/coordinators/remove",
                    Some(&json!({"name": name})),
                ));
                if json_out {
                    return println!("{r:#}");
                }
                println!("{name} is no longer trusted by this node");
            }
            Some(other) => die(&format!("unknown command {other:?}\n       {COMMANDS}")),
        },
        "list" => {
            finish(a);
            let r = or_die(d.call("GET", "/nodes", None));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "nodes are {} (prefer {})",
                if r["enabled"] == true { "on" } else { "off" },
                s(&r["prefer"])
            );
            let rows = r["nodes"].as_array().cloned().unwrap_or_default();
            if rows.is_empty() {
                println!("no node found or paired (`mason node add`)");
            }
            for n in rows {
                let paired = n["paired"] == true;
                let mut line = format!(
                    "{:<16} {:<22} {}",
                    s(&n["name"]),
                    format!("{}:{}", s(&n["host"]), n["port"]),
                    s(&n["state"])
                );
                if let Some(u) = n["update"].as_str().filter(|_| paired) {
                    line.push_str(&format!("  [runtime: {u}]"));
                }
                if paired && n["cpu_pct"].is_number() {
                    line.push_str(&format!(
                        "  CPU {}  die {}  jobs {}/{}  compile free {}",
                        pct(&n["cpu_pct"]),
                        n["thermal"]["die_c"]
                            .as_f64()
                            .map_or("?".into(), |c| format!("{c:.0} °C")),
                        n["jobs"]["running"],
                        n["jobs"]["max"],
                        n["slots"]["compile"]["free"],
                    ));
                    if n["memory"].is_object() {
                        line.push_str(&format!("  {}", memory_line(&n)));
                    }
                }
                if paired && n["settings"].is_object() {
                    line.push_str(&format!(
                        "  [max_jobs {}, max_other_cpu_pct {}, max_swap_used_gb {}]",
                        n["settings"]["max_jobs"],
                        n["settings"]["max_other_cpu_pct"],
                        n["settings"]["max_swap_used_gb"]
                    ));
                }
                println!("{line}");
            }
        }
        "load" => {
            let hours = a.opt("--hours");
            let name = a.pos();
            finish(a);
            let hours = hours.map_or(24, |h| {
                h.parse::<u64>()
                    .ok()
                    .filter(|h| *h > 0)
                    .unwrap_or_else(|| die("mason node load: --hours takes a whole number above 0"))
            });
            let mut path = format!("/nodes/load?hours={hours}");
            if let Some(n) = &name {
                // A node's name is a host name, so nothing else can name one.
                if !n
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                {
                    die(&format!("no paired node is called {n:?}"));
                }
                path.push_str(&format!("&name={n}"));
            }
            let r = or_die(d.call("GET", &path, None));
            if json_out {
                return println!("{r:#}");
            }
            let nodes = r["nodes"].as_array().cloned().unwrap_or_default();
            if nodes.is_empty() {
                println!("no node is paired (`mason node add`)");
            }
            for n in &nodes {
                for line in load_lines(n) {
                    println!("{line}");
                }
            }
        }
        "show" => {
            let name = a
                .pos()
                .unwrap_or_else(|| die("which node? `mason node show NAME`"));
            finish(a);
            let r = or_die(d.call("POST", "/nodes/show", Some(&json!({"name": name}))));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "{} ({}:{}): {}",
                s(&r["name"]),
                s(&r["host"]),
                r["port"],
                s(&r["state"])
            );
            if let Some(e) = r["mirrors_error"].as_str() {
                println!("mirrors: not known: {e}");
                std::process::exit(1);
            }
            for line in mirror_lines(&r["mirrors"]) {
                println!("{line}");
            }
        }
        "sync" => {
            let project = a.opt("--project");
            let base = a.opt("--base");
            let name = a.pos();
            finish(a);
            let (Some(name), Some(project)) = (name, project) else {
                die("`mason node sync NAME --project P [--base BRANCH]`");
            };
            as_owner();
            let r = or_die(d.call(
                "POST",
                "/nodes/sync",
                Some(&json!({"name": name, "project": project, "base": base})),
            ));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "{} {}: origin/{} = {}",
                s(&r["node"]),
                s(&r["path"]),
                s(&r["base"]),
                s(&r["sha"])
            );
            if r["sha"] != r["tip"] {
                println!(
                    "not moved to {}: a job of the project is running there; sync again when it has ended",
                    s(&r["tip"])
                );
                std::process::exit(1);
            }
        }
        "add" => {
            let host = a.opt("--host");
            let fp = a.opt("--fp");
            let code = a.opt("--code");
            let name = a.opt("--name");
            let target = if host.is_none() { a.pos() } else { None };
            finish(a);
            if host.is_none() && target.is_none() {
                die("which node? `mason node add NAME` (found over mDNS) or `mason node add --host H:PORT --fp FINGERPRINT`");
            }
            let code = code.unwrap_or_else(|| {
                eprint!("Pairing code (from `mason node pair-code` on the node): ");
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                line.trim().to_string()
            });
            as_owner();
            let r = or_die(d.call(
                "POST",
                "/nodes/add",
                Some(
                    &json!({"target": target, "host": host, "fp": fp, "code": code, "name": name}),
                ),
            ));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "paired with {} ({}:{})",
                s(&r["paired"]),
                s(&r["host"]),
                r["port"]
            );
            println!("`mason node list` shows whether it is taking work; `mason node use on` lets runs go to it.");
        }
        "remove" => {
            let name = a
                .pos()
                .unwrap_or_else(|| die("which node? `mason node remove NAME`"));
            finish(a);
            as_owner();
            let r = or_die(d.call("POST", "/nodes/remove", Some(&json!({"name": name}))));
            if json_out {
                return println!("{r:#}");
            }
            println!("{} is no longer paired", s(&r["removed"]));
        }
        "update" => {
            let all = a.flag("--all");
            let name = if all { None } else { a.pos() };
            finish(a);
            if !all && name.is_none() {
                die("which node? `mason node update NAME` or `mason node update --all`");
            }
            as_owner();
            let r = or_die(d.call(
                "POST",
                "/nodes/update",
                Some(&json!({"name": name, "all": all})),
            ));
            if json_out {
                return println!("{r:#}");
            }
            println!("runtime {}", s(&r["runtime"]));
            for n in r["nodes"].as_array().into_iter().flatten() {
                println!(
                    "{:<16} {}: {}",
                    s(&n["name"]),
                    s(&n["state"]),
                    s(&n["note"])
                );
            }
        }
        "use" => {
            let on = on_off(a, "mason node use");
            finish(a);
            as_owner();
            let r = or_die(d.call("POST", "/nodes/use", Some(&json!({"on": on}))));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "[nodes] enabled = {} (written to daemon.toml; the next run uses it, no restart)",
                r["enabled"]
            );
        }
        "set" => {
            let name = a.pos().unwrap_or_else(|| die("mason node set NAME KEY N"));
            let key = a.pos().unwrap_or_else(|| die("mason node set NAME KEY N"));
            if !["max_jobs", "max_other_cpu_pct", "max_swap_used_gb"].contains(&key.as_str()) {
                die(&format!(
                    "mason node set: only `max_jobs`, `max_other_cpu_pct` and `max_swap_used_gb` can be set here, not {key:?}"
                ));
            }
            let n = a.pos().unwrap_or_else(|| die("mason node set NAME KEY N"));
            finish(a);
            as_owner();
            // A word that is not a number goes on as it is: the daemon rejects it with the file's text.
            let v = n.parse::<i64>().map_or(json!(n), |n| json!(n));
            let r = or_die(d.call(
                "POST",
                "/nodes/settings",
                Some(&json!({"name": name, key.as_str(): v})),
            ));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "[nodes.{name}] {key} = {} (was {}); {}",
                r["now"],
                r["was"],
                s(&r["note"])
            );
        }
        other => die(&format!(
            "unknown node command {other:?}\n       {COMMANDS}"
        )),
    }
}

/// The lines of `mason node load` for one node: its name and `max_jobs` now, one line per hour,
/// and the summary.
fn load_lines(n: &Value) -> Vec<String> {
    let num = |v: &Value| v.as_f64().map_or("?".to_string(), |x| format!("{x:.0}"));
    let jobs = |v: &Value| v.as_f64().map_or("?".to_string(), |x| format!("{x:.1}"));
    let gb = |v: &Value| {
        v.as_f64()
            .map_or("?".to_string(), |mb| format!("{:.1} GB", mb / 1024.0))
    };
    let minutes = |v: &Value| format!("{}m", (v.as_u64().unwrap_or(0) + 30) / 60);
    let mut out = vec![format!(
        "{}  (max_jobs now {})",
        s(&n["name"]),
        n["max_jobs"]
    )];
    for h in n["hours"].as_array().into_iter().flatten() {
        if h["observed_s"].as_u64().unwrap_or(0) == 0 {
            out.push(format!("{}  no data", s(&h["time"])));
            continue;
        }
        let coordinator = match (h["coord_cpu_mean"].as_f64(), h["other_cpu_mean"].as_f64()) {
            (Some(c), Some(o)) => format!(
                " (MASON's coordinator {c:.0}%, peak {}%; the rest {:.0}%)",
                num(&h["coord_cpu_peak"]),
                (o - c).max(0.0)
            ),
            _ => String::new(),
        };
        let mut line = format!(
            "{}  CPU {}/{}%  other {}/{}%{coordinator}  jobs {}/{}  pressure {}  swap {}  disk {} GB  unreachable {}  at max {}",
            s(&h["time"]),
            num(&h["cpu_mean"]),
            num(&h["cpu_peak"]),
            num(&h["other_cpu_mean"]),
            num(&h["other_cpu_peak"]),
            jobs(&h["jobs_mean"]),
            num(&h["jobs_peak"]),
            num(&h["mem_pressure_peak"]),
            gb(&h["swap_mb_peak"]),
            num(&h["disk_gb_low"]),
            minutes(&h["unreachable_s"]),
            minutes(&h["full_s"]),
        );
        for (why, secs) in h["refused_s"].as_object().into_iter().flatten() {
            line.push_str(&format!("  refused ({why}) {}", minutes(secs)));
        }
        out.push(line);
    }
    let sum = &n["summary"];
    let share = |v: &Value| {
        v.as_f64()
            .map_or("?".to_string(), |x| format!("{:.0}%", x * 100.0))
    };
    let top = sum["top_reason"]
        .as_str()
        .map_or(String::new(), |r| format!(" (most: {r})"));
    out.push(format!(
        "summary: at max_jobs {}  refusing {}{top}  unreachable {}  peak swap {}",
        share(&sum["full_share"]),
        share(&sum["refused_share"]),
        share(&sum["unreachable_share"]),
        gb(&sum["swap_mb_peak"]),
    ));
    out.extend(
        n["first_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(mason_daemon::placement_audit::first_run_line),
    );
    out
}

/// The lines of `mason node show` for a node's mirrors: each path, then each `origin/<name>` and
/// its commit, saying so when the project's own base is not among them.
/// The command that unlocks the first locked keychain a node's `signing` status names.
fn signing_unlock_command(signing: &Value) -> Option<String> {
    // The node says what to do (it knows its session and whether it has a password file).
    if let Some(a) = signing["unlock"].as_str() {
        return Some(a.to_string());
    }
    let user = signing["user"].as_str().unwrap_or_default();
    let k = signing["keychains"]
        .as_array()?
        .iter()
        .find(|k| k["locked"] == true)?;
    Some(if user.is_empty() {
        format!("security unlock-keychain {}", s(&k["path"]))
    } else {
        format!(
            "sudo -u {user} -H security unlock-keychain {}",
            s(&k["path"])
        )
    })
}

fn mirror_lines(mirrors: &Value) -> Vec<String> {
    let mirrors = mirrors.as_array().cloned().unwrap_or_default();
    if mirrors.is_empty() {
        return vec!["it keeps no mirror for this coordinator yet".into()];
    }
    let mut out = vec![];
    for m in mirrors {
        out.push(format!("mirror {}  {}", s(&m["project"]), s(&m["path"])));
        if let Some(e) = m["error"].as_str() {
            out.push(format!("  cannot be read: {e}"));
            continue;
        }
        for (name, sha) in m["origin"].as_object().into_iter().flatten() {
            out.push(format!("  origin/{name} {}", s(sha)));
        }
        if let Some(base) = m["base"].as_str() {
            if m["origin"][base].is_null() {
                out.push(format!("  origin/{base} not set"));
            }
        }
    }
    out
}

/// `mason node export-runtime --arch ARCH --out DIR`: the signed runtime, "MASON Daemon.app" and
/// the node user's `mason` wrapper for a node of another architecture, written into `DIR` to copy
/// to the node (docs/nodes.md). It
/// needs no daemon: it reads `update.toml` and the runtimes directory. A cross build is a build:
/// run it as `mason run --needs compile -- <runtime's mason> node export-runtime ...` to wait for
/// a slot (`mason run` execs a file, so a `mason` shell function will not do after `--`).
pub fn export_runtime(
    mut rest: Vec<String>,
    data_dir: &std::path::Path,
    config_dir: &std::path::Path,
) -> i32 {
    let mut opt = |name: &str| -> Option<String> {
        let i = rest.iter().position(|a| a == name)?;
        rest.remove(i);
        (i < rest.len()).then(|| rest.remove(i))
    };
    let (Some(arch), Some(out)) = (opt("--arch"), opt("--out")) else {
        eprintln!("error: mason node export-runtime --arch arm64|x86_64 --out DIR");
        return 1;
    };
    let cfg = match mason_daemon::update::UpdateCfg::load(config_dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let rt = mason_daemon::update::Runtimes::new(data_dir);
    let out = std::path::PathBuf::from(out);
    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("error: {}: {e}", out.display());
        return 1;
    }
    match mason_daemon::node_runtime::export(&cfg, &rt, &arch, &out) {
        Ok(sha) => {
            println!(
                "wrote the signed runtime {} for {arch} to {}/runtimes/{sha}, and MASON Daemon.app and the mason wrapper to {}/",
                &sha[..sha.len().min(10)],
                out.display(),
                out.display()
            );
            println!("Copy the folder to the node and install it as docs/nodes.md says.");
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}
