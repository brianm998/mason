// SPDX-License-Identifier: GPL-3.0-or-later

//! What a machine has for building software (task 2114, New Project wizard series): its OS,
//! memory, disk, GPU and a fixed list of toolchains, each with the version it printed. The
//! coordinator gathers its own and asks every paired node for theirs (`GET /node/inventory`),
//! and the New Project session's agent judges from the text which machines can develop what the
//! owner described.
//!
//! The shape is plain data and every parser is pure over the text a tool printed (tested on
//! fixed outputs). [`gather_local`] is the I/O at the edge: each probe runs with a short
//! deadline and reports "did not answer" instead of hanging, and none installs, signs in or
//! prompts. A node answers as its own user, so a tool only the login user has shows as missing,
//! which is the truth for the jobs it takes.

use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// What one probe found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// It runs. `version` is the first line it printed; `details` are names it listed (simulator
    /// runtimes, installed SDK packages, Rust targets).
    Yes {
        version: String,
        details: Vec<String>,
    },
    /// Not installed, or it refused to run (the macOS stubs of Xcode and Java do).
    No(String),
    /// It was started and did not finish in time, or could not be run for another reason.
    NoAnswer(String),
}

/// One tool and what the probe found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub found: Found,
}

/// A machine's facts.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Inventory {
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub cores: u64,
    pub ram_gb: Option<u64>,
    /// `(what, free GB)`: the data directory's volume, the projects volume.
    pub disks: Vec<(String, u64)>,
    /// One line per GPU: the macOS chipset and Metal family, or an NVIDIA name and memory.
    pub gpus: Vec<String>,
    pub tools: Vec<Tool>,
}

/// What a coordinator says of a node that has no inventory route.
pub const TOO_OLD: &str =
    "this node is too old to say what it has (it does not know /node/inventory); update it";

impl Tool {
    fn to_json(&self) -> Value {
        match &self.found {
            Found::Yes { version, details } => {
                json!({"name": self.name, "found": "yes", "version": version, "details": details})
            }
            Found::No(w) => json!({"name": self.name, "found": "no", "why": w}),
            Found::NoAnswer(w) => json!({"name": self.name, "found": "no_answer", "why": w}),
        }
    }

    fn from_json(v: &Value) -> Option<Tool> {
        let name = v["name"].as_str()?.to_string();
        let why = || v["why"].as_str().unwrap_or_default().to_string();
        let found = match v["found"].as_str()? {
            "yes" => Found::Yes {
                version: v["version"].as_str().unwrap_or_default().to_string(),
                details: v["details"]
                    .as_array()
                    .map(|l| {
                        l.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "no" => Found::No(why()),
            "no_answer" => Found::NoAnswer(why()),
            _ => return None,
        };
        Some(Tool { name, found })
    }
}

impl Inventory {
    pub fn to_json(&self) -> Value {
        json!({
            "os": self.os, "os_version": self.os_version, "arch": self.arch,
            "cores": self.cores, "ram_gb": self.ram_gb,
            "disks": self.disks.iter().map(|(n, g)| json!({"what": n, "free_gb": g})).collect::<Vec<_>>(),
            "gpus": self.gpus,
            "tools": self.tools.iter().map(Tool::to_json).collect::<Vec<_>>(),
        })
    }

    pub fn from_json(v: &Value) -> Result<Inventory, String> {
        if !v.is_object() || v["tools"].as_array().is_none() {
            return Err("not an inventory".into());
        }
        Ok(Inventory {
            os: v["os"].as_str().unwrap_or_default().into(),
            os_version: v["os_version"].as_str().unwrap_or_default().into(),
            arch: v["arch"].as_str().unwrap_or_default().into(),
            cores: v["cores"].as_u64().unwrap_or(0),
            ram_gb: v["ram_gb"].as_u64(),
            disks: v["disks"]
                .as_array()
                .map(|l| {
                    l.iter()
                        .filter_map(|d| {
                            Some((d["what"].as_str()?.to_string(), d["free_gb"].as_u64()?))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            gpus: v["gpus"]
                .as_array()
                .map(|l| {
                    l.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            tools: v["tools"]
                .as_array()
                .map(|l| l.iter().filter_map(Tool::from_json).collect())
                .unwrap_or_default(),
        })
    }

    /// The tool of that name.
    pub fn tool(&self, name: &str) -> Option<&Tool> {
        self.tools.iter().find(|t| t.name == name)
    }

    /// Does the tool run here.
    pub fn has(&self, name: &str) -> bool {
        self.tool(name)
            .is_some_and(|t| matches!(t.found, Found::Yes { .. }))
    }

    /// The compact text block for the agent. Pure.
    pub fn render(&self, machine: &str) -> String {
        let mut t = format!(
            "## {machine}\n{} {} {}, {} cores, {}",
            self.os,
            self.os_version,
            self.arch,
            self.cores,
            self.ram_gb
                .map_or("memory unknown".to_string(), |g| format!("{g} GB memory"))
        );
        for (what, gb) in &self.disks {
            t.push_str(&format!(", {gb} GB free on {what}"));
        }
        t.push('\n');
        t.push_str(&format!(
            "GPU: {}\n",
            if self.gpus.is_empty() {
                "none found".to_string()
            } else {
                self.gpus.join("; ")
            }
        ));
        for tool in &self.tools {
            match &tool.found {
                Found::Yes { version, details } => {
                    t.push_str(&format!("- {}: {version}", tool.name));
                    if !details.is_empty() {
                        t.push_str(&format!(" [{}]", details.join(", ")));
                    }
                    t.push('\n');
                }
                Found::No(w) if w.is_empty() => {
                    t.push_str(&format!("- {}: not found\n", tool.name))
                }
                Found::No(w) => t.push_str(&format!("- {}: not found ({w})\n", tool.name)),
                Found::NoAnswer(w) => {
                    t.push_str(&format!("- {}: did not answer ({w})\n", tool.name))
                }
            }
        }
        t
    }
}

/// What a coordinator makes of a node's answer to `GET /node/inventory`. Pure.
pub fn from_reply(status: u16, body: &Value) -> Result<Inventory, String> {
    match status {
        200 => Inventory::from_json(body),
        404 | 405 => Err(TOO_OLD.into()),
        s => Err(format!(
            "the node answered {s}: {}",
            body["error"].as_str().unwrap_or("no reason given")
        )),
    }
}

// ---- parsers -------------------------------------------------------------------------------

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

/// The runtimes `xcrun simctl list runtimes` lists that are usable: `iOS 17.5`, `watchOS 10.5`.
pub fn parse_simctl_runtimes(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("==") && !l.is_empty() && !l.contains("unavailable"))
        .filter_map(|l| l.split(" (").next())
        .filter(|n| {
            ["iOS ", "watchOS ", "tvOS ", "visionOS ", "xrOS "]
                .iter()
                .any(|p| n.starts_with(p))
        })
        .map(String::from)
        .collect()
}

/// The package paths of `sdkmanager --list_installed`: the first column below the dashes.
pub fn parse_sdkmanager_installed(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut in_table = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with("---") {
            in_table = true;
            continue;
        }
        if in_table {
            if l.is_empty() {
                break;
            }
            if let Some(p) = l.split('|').next().map(str::trim).filter(|p| !p.is_empty()) {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// The targets of `rustup target list --installed`, one per line.
pub fn parse_rustup_targets(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|t| t.contains('-') && !t.contains(':'))
        .map(String::from)
        .collect()
}

/// The GPUs of macOS `system_profiler SPDisplaysDataType`: `Apple M2 Pro, Metal 3`.
pub fn parse_metal(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in text.lines().map(str::trim) {
        if let Some(c) = l.strip_prefix("Chipset Model:") {
            out.push(c.trim().to_string());
        } else if let Some(m) = l
            .strip_prefix("Metal Support:")
            .or(l.strip_prefix("Metal:"))
        {
            if let Some(last) = out.last_mut() {
                last.push_str(&format!(", {}", m.trim()));
            }
        }
    }
    out
}

/// The lines of `nvidia-smi --query-gpu=name,memory.total --format=csv,noheader`.
pub fn parse_nvidia(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.to_ascii_lowercase().contains("failed"))
        .map(|l| l.replace(", ", " with "))
        .collect()
}

/// A tool's probe result from what running it did. Pure.
pub fn judge_probe(
    ran: Result<(bool, String), String>,
    details: impl Fn(&str) -> Vec<String>,
) -> Found {
    match ran {
        Ok((true, text)) => Found::Yes {
            version: first_line(&text),
            details: details(&text),
        },
        Ok((false, text)) => Found::No(first_line(&text)),
        Err(e) if e.contains("os error 2") || e.contains("not found") => Found::No(String::new()),
        Err(e) => Found::NoAnswer(e),
    }
}

// ---- gathering -----------------------------------------------------------------------------

const SHORT: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(25);

type DetailFn = fn(&str) -> Vec<String>;

fn none(_: &str) -> Vec<String> {
    vec![]
}

/// One probe: the name, the program, its arguments, how long it may take, and what to list.
struct Spec {
    name: &'static str,
    cmd: String,
    args: &'static [&'static str],
    limit: Duration,
    details: DetailFn,
}

fn spec(name: &'static str, cmd: &str, args: &'static [&'static str]) -> Spec {
    Spec {
        name,
        cmd: cmd.to_string(),
        args,
        limit: SHORT,
        details: none,
    }
}

fn specs(android_home: Option<&Path>) -> Vec<Spec> {
    let mut v = vec![
        spec("git", "git", &["--version"]),
        spec("xcodebuild", "xcodebuild", &["-version"]),
        Spec {
            details: parse_simctl_runtimes,
            ..spec(
                "simulator-runtimes",
                "xcrun",
                &["simctl", "list", "runtimes"],
            )
        },
        spec("swift", "swift", &["--version"]),
        spec("java", "java", &["-version"]),
        Spec {
            limit: LONG,
            ..spec("gradle", "gradle", &["--version"])
        },
        spec("cargo", "cargo", &["--version"]),
        Spec {
            details: parse_rustup_targets,
            ..spec("rustup", "rustup", &["target", "list", "--installed"])
        },
        spec("go", "go", &["version"]),
        spec("python3", "python3", &["--version"]),
        spec("uv", "uv", &["--version"]),
        spec("node", "node", &["--version"]),
        spec("npm", "npm", &["--version"]),
        spec("pnpm", "pnpm", &["--version"]),
        spec("dotnet", "dotnet", &["--version"]),
        spec("docker", "docker", &["--version"]),
        spec("podman", "podman", &["--version"]),
        spec("cmake", "cmake", &["--version"]),
        spec("ninja", "ninja", &["--version"]),
    ];
    let sdkmanager = android_home
        .map(|h| h.join("cmdline-tools/latest/bin/sdkmanager"))
        .filter(|p| p.is_file())
        .map_or("sdkmanager".to_string(), |p| p.display().to_string());
    v.push(Spec {
        limit: LONG,
        details: parse_sdkmanager_installed,
        ..spec("android-sdk", &sdkmanager, &["--list_installed"])
    });
    v
}

fn run_spec(s: &Spec) -> Tool {
    let args: Vec<&str> = s.args.to_vec();
    let ran = crate::node_doctor::run_status(&s.cmd, &args, s.limit);
    // A program that is there but needs more than it was given, or an `xcrun` that has no Xcode,
    // is reported as it said.
    Tool {
        name: s.name.to_string(),
        found: judge_probe(ran, s.details),
    }
}

fn gpus() -> Vec<String> {
    if cfg!(target_os = "macos") {
        crate::node_doctor::run_status("/usr/sbin/system_profiler", &["SPDisplaysDataType"], LONG)
            .map(|(_, t)| parse_metal(&t))
            .unwrap_or_default()
    } else {
        crate::node_doctor::run_status(
            "nvidia-smi",
            &["--query-gpu=name,memory.total", "--format=csv,noheader"],
            SHORT,
        )
        .ok()
        .filter(|(ok, _)| *ok)
        .map(|(_, t)| parse_nvidia(&t))
        .unwrap_or_default()
    }
}

fn ram_gb() -> Option<u64> {
    if cfg!(target_os = "macos") {
        let (ok, t) =
            crate::node_doctor::run_status("/usr/sbin/sysctl", &["-n", "hw.memsize"], SHORT)
                .ok()?;
        ok.then(|| t.trim().parse::<u64>().ok())
            .flatten()
            .map(|b| b >> 30)
    } else {
        let t = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = t
            .lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        Some(kb >> 20)
    }
}

fn os_version() -> String {
    if cfg!(target_os = "macos") {
        crate::node_doctor::run_status("/usr/bin/sw_vers", &["-productVersion"], SHORT)
            .map(|(_, t)| first_line(&t))
            .unwrap_or_default()
    } else {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                    .map(|v| v.trim_matches('"').to_string())
            })
            .unwrap_or_default()
    }
}

/// This machine's inventory, as the user MASON runs as. `data_dir` and `projects_dir` are the
/// volumes whose free space matters. Probes run in parallel, each with its own deadline.
pub fn gather_local(data_dir: &Path, projects_dir: Option<&Path>) -> Inventory {
    let home = std::env::var_os("ANDROID_HOME")
        .or_else(|| std::env::var_os("ANDROID_SDK_ROOT"))
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir());
    let list = specs(home.as_deref());
    let (tools, gpus) = std::thread::scope(|sc| {
        let hs: Vec<_> = list.iter().map(|s| sc.spawn(|| run_spec(s))).collect();
        let g = sc.spawn(gpus);
        (
            hs.into_iter()
                .zip(&list)
                .map(|(h, s)| {
                    h.join().unwrap_or_else(|_| Tool {
                        name: s.name.to_string(),
                        found: Found::NoAnswer("the probe failed".into()),
                    })
                })
                .collect::<Vec<_>>(),
            g.join().unwrap_or_default(),
        )
    });
    let mut tools = tools;
    // Where the Android SDK is, said even when `sdkmanager` is not on the path.
    if let Some(h) = &home {
        if let Some(t) = tools.iter_mut().find(|t| t.name == "android-sdk") {
            if let Found::No(w) = &mut t.found {
                *w = format!(
                    "ANDROID_HOME is {}, but sdkmanager did not run",
                    h.display()
                );
            }
        }
    }
    let mut disks = vec![];
    for (what, p) in [
        ("the data directory", Some(data_dir)),
        ("the projects folder", projects_dir),
    ] {
        if let Some(b) = p.and_then(mason_platform::disk::available_bytes) {
            disks.push((what.to_string(), (b >> 30) as u64));
        }
    }
    Inventory {
        os: std::env::consts::OS.to_string(),
        os_version: os_version(),
        arch: std::env::consts::ARCH.to_string(),
        cores: std::thread::available_parallelism().map_or(0, |n| n.get() as u64),
        ram_gb: ram_gb(),
        disks,
        gpus,
        tools,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simctl_runtimes_keep_the_usable_ones() {
        let t = "== Runtimes ==\n\
            iOS 17.5 (17.5 - 21F79) - com.apple.CoreSimulator.SimRuntime.iOS-17-5\n\
            iOS 16.0 (16.0 - 20A360) - com.apple.CoreSimulator.SimRuntime.iOS-16-0 (unavailable, runtime profile not found)\n\
            watchOS 10.5 (10.5 - 21T575) - com.apple.CoreSimulator.SimRuntime.watchOS-10-5\n\
            visionOS 1.2 (1.2 - 21O5) - x\n";
        assert_eq!(
            parse_simctl_runtimes(t),
            ["iOS 17.5", "watchOS 10.5", "visionOS 1.2"]
        );
        assert!(parse_simctl_runtimes("== Runtimes ==\n").is_empty());
    }

    #[test]
    fn sdkmanager_lists_package_paths_only() {
        let t = "Installed packages:\n  Path                 | Version | Description | Location\n  -------              | ------- | -------     | -------\n  build-tools;34.0.0   | 34.0.0  | Build-Tools | build-tools/34.0.0\n  platforms;android-34 | 3       | Android 34  | platforms/android-34\n\n";
        assert_eq!(
            parse_sdkmanager_installed(t),
            ["build-tools;34.0.0", "platforms;android-34"]
        );
        assert!(parse_sdkmanager_installed("nothing\n").is_empty());
    }

    #[test]
    fn rustup_targets_drop_noise() {
        let t = "aarch64-apple-darwin\naarch64-apple-ios (installed)\ninfo: syncing channel\n\n";
        assert_eq!(
            parse_rustup_targets(t),
            ["aarch64-apple-darwin", "aarch64-apple-ios"]
        );
    }

    #[test]
    fn gpus_are_read_from_system_profiler_and_nvidia_smi() {
        let t = "Graphics/Displays:\n\n    Apple M2 Pro:\n\n      Chipset Model: Apple M2 Pro\n      Type: GPU\n      Metal Support: Metal 3\n";
        assert_eq!(parse_metal(t), ["Apple M2 Pro, Metal 3"]);
        assert_eq!(
            parse_nvidia("NVIDIA RTX 4090, 24564 MiB\n"),
            ["NVIDIA RTX 4090 with 24564 MiB"]
        );
        assert!(parse_nvidia("NVIDIA-SMI has failed because it couldn't communicate\n").is_empty());
    }

    #[test]
    fn a_probe_is_found_missing_refused_or_silent() {
        let found = judge_probe(Ok((true, "git version 2.45\n".into())), none);
        assert_eq!(
            found,
            Found::Yes {
                version: "git version 2.45".into(),
                details: vec![]
            }
        );
        assert_eq!(
            judge_probe(Err("No such file or directory (os error 2)".into()), none),
            Found::No(String::new())
        );
        assert_eq!(
            judge_probe(
                Ok((false, "xcode-select: error: no developer tools\n".into())),
                none
            ),
            Found::No("xcode-select: error: no developer tools".into())
        );
        assert_eq!(
            judge_probe(Err("did not finish in 10 s".into()), none),
            Found::NoAnswer("did not finish in 10 s".into())
        );
    }

    fn sample() -> Inventory {
        Inventory {
            os: "macos".into(),
            os_version: "15.1".into(),
            arch: "aarch64".into(),
            cores: 10,
            ram_gb: Some(32),
            disks: vec![("the data directory".into(), 120)],
            gpus: vec!["Apple M2 Pro, Metal 3".into()],
            tools: vec![
                Tool {
                    name: "git".into(),
                    found: Found::Yes {
                        version: "git version 2.45".into(),
                        details: vec![],
                    },
                },
                Tool {
                    name: "simulator-runtimes".into(),
                    found: Found::Yes {
                        version: "== Runtimes ==".into(),
                        details: vec!["iOS 17.5".into()],
                    },
                },
                Tool {
                    name: "java".into(),
                    found: Found::No(String::new()),
                },
                Tool {
                    name: "gradle".into(),
                    found: Found::NoAnswer("did not finish in 25 s".into()),
                },
            ],
        }
    }

    #[test]
    fn an_inventory_survives_json_and_renders_one_block() {
        let i = sample();
        assert_eq!(Inventory::from_json(&i.to_json()).unwrap(), i);
        assert!(i.has("git") && !i.has("java") && !i.has("gradle") && !i.has("nothing"));
        let t = i.render("coordinator");
        for w in [
            "## coordinator",
            "32 GB memory",
            "120 GB free on the data directory",
            "Apple M2 Pro, Metal 3",
            "- git: git version 2.45",
            "[iOS 17.5]",
            "- java: not found",
            "- gradle: did not answer (did not finish in 25 s)",
        ] {
            assert!(t.contains(w), "{w} in {t}");
        }
        assert!(Inventory::from_json(&json!({})).is_err());
    }

    #[test]
    fn a_node_without_the_route_is_too_old_and_other_failures_say_why() {
        let i = sample();
        assert_eq!(from_reply(200, &i.to_json()).unwrap(), i);
        assert_eq!(from_reply(404, &json!(null)).unwrap_err(), TOO_OLD);
        assert!(from_reply(403, &json!({"error": "not paired"}))
            .unwrap_err()
            .contains("not paired"));
        assert!(from_reply(200, &json!({"x": 1})).is_err());
    }
}
