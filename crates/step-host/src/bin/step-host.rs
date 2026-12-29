// SPDX-License-Identifier: GPL-3.0-or-later

//! `step-host --dir DIR --id ID [--linger-ms N] [--hb-ms N] [--cwd D] [--stdin FILE] [--clear-env] [--memory-limit-mb N] [--agent] [--env K=V]... [--env-pass NAME]... -- CMD ARGS...`

use mason_step_host::host::{run, HostConfig};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = HostConfig {
        dir: Default::default(),
        id: String::new(),
        cmd: vec![],
        cwd: None,
        env: vec![],
        clear_env: false,
        stdin: None,
        linger: Duration::from_secs(600),
        heartbeat: Duration::from_secs(1),
        memory_limit_mb: 0,
        agent: false,
    };
    let mut i = 0;
    while i < args.len() {
        let next = |i: &mut usize| -> String {
            *i += 1;
            args.get(*i).cloned().unwrap_or_else(|| usage())
        };
        match args[i].as_str() {
            "--dir" => cfg.dir = next(&mut i).into(),
            "--id" => cfg.id = next(&mut i),
            "--cwd" => cfg.cwd = Some(next(&mut i).into()),
            "--stdin" => cfg.stdin = Some(next(&mut i).into()),
            "--clear-env" => cfg.clear_env = true,
            "--agent" => cfg.agent = true,
            "--memory-limit-mb" => {
                cfg.memory_limit_mb = next(&mut i).parse().unwrap_or_else(|_| usage())
            }
            "--linger-ms" => {
                cfg.linger = Duration::from_millis(next(&mut i).parse().unwrap_or_else(|_| usage()))
            }
            "--hb-ms" => {
                cfg.heartbeat =
                    Duration::from_millis(next(&mut i).parse().unwrap_or_else(|_| usage()))
            }
            "--env" => {
                let kv = next(&mut i);
                let (k, v) = kv.split_once('=').unwrap_or_else(|| usage());
                cfg.env.push((k.into(), v.into()));
            }
            "--env-pass" => {
                let k = next(&mut i);
                let v = std::env::var(&k).unwrap_or_else(|_| usage());
                cfg.env.push((k, v));
            }
            "--" => {
                cfg.cmd = args[i + 1..].to_vec();
                break;
            }
            _ => usage(),
        }
        i += 1;
    }
    if cfg.id.is_empty() || cfg.dir.as_os_str().is_empty() || cfg.cmd.is_empty() {
        usage();
    }
    if let Err(e) = run(cfg) {
        eprintln!("step-host: {e}");
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!("usage: step-host --dir DIR --id ID [--linger-ms N] [--hb-ms N] [--cwd D] [--stdin FILE] [--clear-env] [--memory-limit-mb N] [--agent] [--env K=V]... [--env-pass NAME]... -- CMD ARGS...");
    std::process::exit(2);
}
