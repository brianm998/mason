// SPDX-License-Identifier: GPL-3.0-or-later

//! `masond`: the MASON daemon.
//!
//! `masond [--data-dir D] [--config-dir C] [--max-concurrent N] [--sweep-ms N]
//!         [--port P (0: any free port)] [--lan] [--lan-port P] [--host-bin B] [--mcp-bin B] [--reload-interval-ms N] [--fetch-interval-ms N]
//!         [--demo | --demo-manual] [--demo-step-ms N] [--debug]`

use mason_daemon::config::DaemonConfig;
use mason_daemon::{http, Daemon};
use std::path::PathBuf;
use std::time::Duration;

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn usage() -> ! {
    eprintln!("usage: masond [--data-dir D] [--config-dir C] [--max-concurrent N] [--sweep-ms N] [--port P] [--host-bin B] [--mcp-bin B] [--network-backoff-ms A,B,C] [--debug]");
    std::process::exit(2);
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!(
            "{}",
            mason_daemon::version::line(env!("CARGO_PKG_VERSION"), env!("MASON_COMMIT"))
        );
        return;
    }
    // `masond covmap-job`: what a GitHub runner runs to make the coverage map (#780).
    if std::env::args().nth(1).as_deref() == Some("covmap-job") {
        std::process::exit(mason_daemon::covmap::job_main());
    }
    // `masond exitcov-job`: what a runner runs to measure exit scripts for the coverage map.
    if std::env::args().nth(1).as_deref() == Some("exitcov-job") {
        std::process::exit(mason_daemon::exitcov_job::job_main());
    }
    // `masond contentscan`: the secret and banned-word scan, by hand.
    if std::env::args().nth(1).as_deref() == Some("contentscan") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(mason_daemon::contentscan::cli(&args));
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(mason_daemon::logfmt::log_ansi(
            std::io::IsTerminal::is_terminal(&std::io::stderr()),
            std::env::var_os("NO_COLOR").as_deref(),
        ))
        .init();
    mason_daemon::fdlimit::raise();
    let exe = std::env::current_exe().unwrap_or_default();
    let sibling = |n: &str| exe.with_file_name(n);
    let default_data = if cfg!(target_os = "macos") {
        home().join("Library/Application Support/mason")
    } else {
        home().join(".local/share/mason")
    };
    let mut cfg = DaemonConfig::new(
        default_data,
        home().join(".config/mason"),
        sibling("step-host"),
        sibling("mason-mcp"),
    );
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `masond exitcov-request [--data-dir D]`: ask the running daemon to make the exit-script
    // coverage map now (the first one after a deploy).
    if args.first().map(String::as_str) == Some("exitcov-request") {
        let data = args
            .iter()
            .position(|a| a == "--data-dir")
            .and_then(|i| args.get(i + 1))
            .map_or_else(|| cfg.data_dir.clone(), PathBuf::from);
        std::process::exit(mason_daemon::exitcov_job::request_main(&data));
    }
    // `masond exitcov-status [--map FILE | --data-dir D]`: what the map covers, and the scripts
    // that cannot be measured.
    if args.first().map(String::as_str) == Some("exitcov-status") {
        let flag = |f: &str| {
            args.iter()
                .position(|a| a == f)
                .and_then(|i| args.get(i + 1))
                .map(PathBuf::from)
        };
        let data = flag("--data-dir").unwrap_or_else(|| cfg.data_dir.clone());
        std::process::exit(mason_daemon::exitcov_job::status_main(
            &data,
            flag("--map").as_deref(),
        ));
    }
    // `masond exitcov-merge --old FILE --tip REV [--out FILE] SHARD...`: what a rebuild keeps.
    if args.first().map(String::as_str) == Some("exitcov-merge") {
        std::process::exit(mason_daemon::exitcov_job::merge_main(&args[1..]));
    }
    // `masond exitcov-select [--map FILE] BASE HEAD`: what a change selects, and why.
    if args.first().map(String::as_str) == Some("exitcov-select") {
        std::process::exit(mason_daemon::exitcov_job::select_main(
            &args[1..],
            &cfg.data_dir,
        ));
    }
    // `masond selftest --db COPY`: what a new build proves before it takes over.
    if args.first().map(String::as_str) == Some("selftest") {
        let db = args
            .iter()
            .position(|a| a == "--db")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from);
        let Some(db) = db else { usage() };
        // The live configuration, which this build must be able to read before it takes over.
        // An older daemon does not pass it.
        let config_dir = args
            .iter()
            .position(|a| a == "--config-dir")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from);
        match mason_daemon::selftest::run(&db, config_dir.as_deref()) {
            Ok(said) => {
                println!("{said}\nself-test passed");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("self-test FAILED: {e}");
                std::process::exit(1);
            }
        }
    }
    // `masond compat`: what this build reads, as JSON, recorded as `runtimes/<sha>/COMPAT`.
    if args.first().map(String::as_str) == Some("compat") {
        println!("{}", mason_daemon::update::Compat::this_build().to_json());
        std::process::exit(0);
    }
    let managed = args.iter().any(|a| a == "--managed");
    let mut owners_set = false;
    let (mut demo, mut demo_manual, mut demo_step) = (false, false, Duration::from_millis(1500));
    let mut cli_port: Option<u16> = None;
    let (mut cli_lan, mut cli_lan_port) = (false, None::<u16>);
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].clone();
        let mut val = || {
            i += 1;
            args.get(i).cloned().unwrap_or_else(|| usage())
        };
        match flag.as_str() {
            "--data-dir" => cfg.data_dir = val().into(),
            "--config-dir" => cfg.config_dir = val().into(),
            "--max-concurrent" => cfg.max_concurrent = val().parse().unwrap_or_else(|_| usage()),
            "--sweep-ms" => {
                cfg.sweep_interval =
                    Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--port" => cli_port = Some(val().parse().unwrap_or_else(|_| usage())),
            "--host-bin" => cfg.host_bin = val().into(),
            "--mcp-bin" => cfg.mcp_bin = val().into(),
            "--heartbeat-ms" => {
                cfg.heartbeat = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--watch-tick-ms" => {
                cfg.watch_tick = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--hold-retry-s" => {
                cfg.hold_retry = Duration::from_secs(val().parse().unwrap_or_else(|_| usage()))
            }
            "--network-backoff-ms" => {
                cfg.network_backoff = val()
                    .split(',')
                    .map(|s| s.trim().parse().map(Duration::from_millis))
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap_or_else(|_| usage())
            }
            "--reload-ms" | "--reload-interval-ms" => {
                cfg.reload_interval =
                    Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--fetch-interval-ms" => {
                cfg.fetch_interval =
                    Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--attention-ms" => {
                cfg.attention_interval =
                    Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--stuck-after-ms" => {
                cfg.stuck_after = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--fetch-alert-after-ms" => {
                cfg.fetch_alert_after =
                    Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--agent-run-park-ms" => {
                cfg.agent_run_park_after =
                    Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--introspect-ms" => {
                cfg.introspect_interval =
                    Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--schedule-ms" => {
                cfg.schedule_tick = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--env-retry-ms" => {
                cfg.env_retry = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--env-wait-ms" => {
                cfg.env_wait = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--base-red-poll-ms" => {
                cfg.base_red_poll = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--owner" => {
                // The first --owner replaces the default identity; more add to it.
                if !owners_set {
                    cfg.owner_names.clear();
                    owners_set = true;
                }
                cfg.owner_names.push(val());
            }
            "--demo" => demo = true,
            "--demo-manual" => {
                demo = true;
                demo_manual = true;
            }
            "--demo-step-ms" => {
                demo_step = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--lan" => cli_lan = true,
            "--lan-port" => cli_lan_port = Some(val().parse().unwrap_or_else(|_| usage())),
            "--debug" => cfg.debug = true,
            "--managed" => {}
            "--runtime-sha" => cfg.runtime_sha = Some(val()),
            "--healthy-after-ms" => {
                cfg.healthy_after = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            _ => usage(),
        }
        i += 1;
    }
    // The port: --port, then daemon.toml, then the fixed default (0 for a demo).
    let file_port = match mason_daemon::config::load_daemon_port(&cfg.config_dir) {
        Ok(p) => p,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    };
    match mason_daemon::config::load_retention_days(&cfg.config_dir) {
        Ok(Some(n)) => cfg.retention_days = n,
        Ok(None) => {}
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_force_ttl_h(&cfg.config_dir) {
        Ok(Some(n)) => cfg.force_ttl = std::time::Duration::from_secs(n.saturating_mul(3600)),
        Ok(None) => {}
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_debts(&cfg.config_dir) {
        Ok((after, max)) => {
            if let Some(h) = after {
                cfg.repay_after = std::time::Duration::from_secs(h.saturating_mul(3600));
            }
            if let Some(n) = max {
                cfg.max_repay_tasks = n;
            }
        }
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_debt_pay(&cfg.config_dir) {
        Ok(p) => cfg.debt_pay = p,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_debt_budget(&cfg.config_dir) {
        Ok(b) => cfg.debt_budget = b,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_idle_end_h(&cfg.config_dir) {
        Ok(Some(n)) => cfg.idle_end_h = n,
        Ok(None) => {}
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_move_after(&cfg.config_dir) {
        Ok(v) => cfg.move_after_ms = v,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_health(&cfg.config_dir) {
        Ok(Some(h)) => cfg.health = h,
        Ok(None) => {}
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_flow(&cfg.config_dir) {
        Ok(Some(f)) => cfg.flow = f,
        Ok(None) => {}
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_task_budget(&cfg.config_dir) {
        Ok(Some(b)) => cfg.task_budget = b,
        Ok(None) => {}
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_release_window(&cfg.config_dir) {
        Ok(w) => cfg.release_window = w,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_second_stage(&cfg.config_dir) {
        Ok(on) => cfg.second_stage = on,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_onboarding(&cfg.config_dir) {
        Ok(o) => cfg.onboarding = o,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    match mason_daemon::config::load_newproject(&cfg.config_dir) {
        Ok(n) => cfg.newproject = n,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    // `default_port` stands in for the built-in default in a test-config build only (s51).
    let file_port = file_port.or_else(|| mason_daemon::testcfg::num("default_port"));
    cfg.port = mason_daemon::config::resolve_port(cli_port, file_port, demo);
    // LAN access: daemon.toml `[lan]`, or --lan. Off by default.
    cfg.lan = match mason_daemon::config::load_lan(&cfg.config_dir) {
        Ok(l) => l,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    };
    cfg.node = match mason_daemon::config::load_node(&cfg.config_dir) {
        Ok(n) => n,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    };
    cfg.llm_policy = match mason_daemon::config::load_llm_policy(&cfg.config_dir) {
        Ok(p) => p,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    };
    cfg.llm_routing = match mason_daemon::config::load_llm_routing(&cfg.config_dir) {
        Ok(p) => p,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    };
    cfg.telemetry = match mason_daemon::config::load_telemetry(&cfg.config_dir) {
        Ok(t) => t,
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    };
    // `[nodes]` is read live afterwards; a bad table is refused here, as a bad `[lan]` is.
    if let Err(e) = mason_daemon::config::load_nodes(&cfg.config_dir) {
        bad_config(&cfg, demo, &e);
    }
    cfg.lan.enabled |= cli_lan;
    if let Some(p) = cli_lan_port {
        cfg.lan.port = p;
    }
    // What to start again with when a new runtime takes over.
    {
        let mut keep = vec![];
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--managed" => {}
                "--runtime-sha" => {
                    it.next();
                }
                _ => keep.push(a.clone()),
            }
        }
        // Explicit paths, so the new runtime finds the same data and configuration.
        if !keep.iter().any(|a| a == "--data-dir") {
            keep.extend(["--data-dir".into(), cfg.data_dir.display().to_string()]);
        }
        if !keep.iter().any(|a| a == "--config-dir") {
            keep.extend(["--config-dir".into(), cfg.config_dir.display().to_string()]);
        }
        cfg.exec_args = keep;
    }
    // Where the store lives (#2936): `[store] dir`, else on a new macOS install with the data
    // directory on another volume, the system volume. A move needs the single-instance lock.
    match mason_daemon::config::load_store_dir(&cfg.config_dir) {
        Ok(Some(d)) => cfg.store_dir = Some(d),
        Ok(None) => {
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
            cfg.store_dir =
                home.and_then(|h| mason_daemon::store_move::default_store_dir(&cfg.data_dir, &h));
        }
        Err(e) => {
            bad_config(&cfg, demo, &e);
        }
    }
    if let Some(dir) = cfg.store_dir.clone() {
        let moved = http::ensure_single(&cfg)
            .map_err(|e| e.to_string())
            .and_then(|()| {
                mason_daemon::store_move::ensure_moved(
                    &cfg.data_dir,
                    &dir,
                    mason_daemon::daemon::now_ms(),
                    &|a, b| std::fs::copy(a, b),
                )
            });
        match moved {
            Ok(mason_daemon::store_move::Outcome::Moved(sfx)) => eprintln!(
                "masond: moved the store to {} (old files kept as store.db{sfx})",
                dir.display()
            ),
            Ok(_) => {}
            Err(e) => {
                // Never stop the pipeline for this: keep using the original place.
                eprintln!(
                    "masond: store not moved to {}: {e}; using the data directory",
                    dir.display()
                );
                cfg.store_dir = None;
            }
        }
    }
    // Run from `runtimes/<sha>/`: the loader picks the runtime, rolling back by itself
    // after three crashes in five minutes. Unix replaces itself with it (exec); Windows
    // has no exec, so the loader stays and supervises the daemon as a child.
    if managed && cfg.runtime_sha.is_none() {
        #[cfg(unix)]
        {
            let _ = managed_once(&cfg);
        }
        #[cfg(windows)]
        supervise(&cfg);
    }
    // A successor started by a takeover on Windows: the old daemon still holds the port
    // until it has gone. Wait for that (a condition, bounded), then carry on as usual.
    if let Some(pid) = mason_platform::process::predecessor() {
        mason_platform::process::wait_until(Duration::from_secs(60), || {
            !mason_platform::process::is_alive(pid)
        });
    }
    // A launchd loader older than the bundle support execs the runtime path: move into the bundle.
    mason_daemon::stable_app::relaunch_in_bundle(&cfg);
    mason_daemon::stable_app::check_at_start(&cfg);
    if let Some(sha) = &cfg.runtime_sha {
        // Healthy is marked by the running daemon, after its milestones (#2382).
        mason_daemon::update::track_health(
            &cfg.data_dir,
            sha,
            cfg.healthy_after,
            cfg.store_path(),
            cfg.config_dir.clone(),
        );
        spawn_serving_probe(cfg.info_path());
    }
    // One event loop, as the design says (Part 2): it only dispatches. Anything
    // that blocks belongs on a pool, and the watchdog proves nothing blocks it.
    // This thread runs the loop: rank it above the builds and tests beside it.
    mason_daemon::loop_priority::raise_loop_thread();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if demo {
        // A demo keeps nothing: its own scratch data directory, no projects.
        if !args.iter().any(|a| a == "--data-dir") {
            cfg.data_dir = std::env::temp_dir().join(format!("mason-demo-{}", std::process::id()));
        }
        cfg.max_concurrent = 0;
    }
    // A refusal is not a crash: say so in boots.log before exiting, so the
    // loader does not count the start it recorded as a build that died.
    let refuse = |cfg: &mason_daemon::config::DaemonConfig, e: &dyn std::fmt::Display| -> ! {
        eprintln!("masond: {e}");
        if let Some(sha) = &cfg.runtime_sha {
            use mason_daemon::update::{Boots, Runtimes};
            Boots::new(&Runtimes::new(&cfg.data_dir)).record(
                mason_daemon::daemon::now_ms(),
                sha,
                "refused",
            );
        }
        std::process::exit(1);
    };
    if let Err(e) = http::ensure_single(&cfg) {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            refuse(&cfg, &e);
        }
        eprintln!(
            "masond: cannot take the single-instance lock in {}: {e}",
            cfg.data_dir.display()
        );
        std::process::exit(1);
    }
    // A database that is gone while copies of it remain (a restore that failed half way) must
    // not be replaced by an empty one (#3996).
    if !demo {
        let rt = mason_daemon::update::Runtimes::new(&cfg.data_dir);
        if let Some(why) = mason_daemon::update::missing_database(&cfg.store_path(), &rt) {
            refuse(&cfg, &why);
        }
    }
    let cfg_after = cfg.clone();
    let result = rt.block_on(async {
        // Starting the daemon touches git and the store: keep it off the loop.
        let d = tokio::task::spawn_blocking(move || {
            if demo {
                Daemon::start_demo(cfg)
            } else {
                // A reboot empties the SSH agent: load the Keychain's keys before anything
                // fetches.
                if cfg!(target_os = "macos") {
                    mason_daemon::ssh_keys::load_keychain_at_start();
                }
                Daemon::start(cfg)
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        if !demo {
            mason_daemon::config_check::clear(&d.cfg.data_dir);
        }
        if demo && !demo_manual {
            d.spawn_demo_player(demo_step);
        }
        // A deliberate stop (a restart, ctrl-C) is logged, and the server is
        // shut down gracefully, bounded so launchd's 5 s exit timeout is not hit.
        // Step hosts are separate processes and keep running.
        // Installed once the daemon is up, so a stuck start can still be killed.
        if let Err(e) = mason_daemon::stopsig::install() {
            tracing::warn!("cannot handle SIGTERM: {e}");
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let d_stop = d.clone();
        let d_label = d.clone();
        let on_stop = async move {
            let what = mason_daemon::stopsig::wait().await;
            tracing::info!("masond stopping: {what}");
            mason_daemon::hostloss::note_daemon_stop(
                &d_stop.cfg.hosts_dir(),
                mason_daemon::daemon::now_ms(),
                &what,
            );
            // Tell the monitors this stop is on purpose, bounded so launchd's timeout holds.
            mason_daemon::restart_notice::announce_async(
                &d_stop,
                "stop",
                "",
                mason_daemon::restart_notice::FLUSH_BOUND,
            )
            .await;
            let d_save = d_stop.clone();
            let _ = tokio::task::spawn_blocking(move || {
                // The next start reads this: a stop on purpose is not a crash (#3995). First,
                // so a slow save cannot cost it.
                let _ = d_save.store.add_health(
                    "stopped",
                    "",
                    None,
                    "",
                    mason_daemon::daemon::now_ms(),
                );
                d_save.save_cpu_history();
                d_save.save_disk_history();
            })
            .await;
            let _ = tx.send(());
        };
        tokio::spawn(mason_daemon::loop_label::labelled(
            d_label,
            "stop-signal",
            on_stop,
        ));
        let stopped = std::sync::Arc::new(tokio::sync::Notify::new());
        let stopped2 = stopped.clone();
        let serving = http::serve_until(d, async move {
            if rx.await.is_ok() {
                stopped2.notify_one();
            } else {
                std::future::pending::<()>().await;
            }
        });
        tokio::pin!(serving);
        let r = tokio::select! {
            r = &mut serving => r,
            _ = async {
                stopped.notified().await;
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            } => Ok(()),
        };
        Ok::<_, String>(r)
    });
    match result {
        Ok(Ok(())) => {
            // Serve only returns when told to stop: say so in boots.log, so
            // the next start does not count this one as a crash.
            if let Some(sha) = &cfg_after.runtime_sha {
                use mason_daemon::update::{Boots, Runtimes};
                Boots::new(&Runtimes::new(&cfg_after.data_dir)).record(
                    mason_daemon::daemon::now_ms(),
                    sha,
                    "stopped",
                );
            }
            std::process::exit(0);
        }
        // The port is held by another program: refused, not crashed.
        Ok(Err(e))
            if matches!(
                e.kind(),
                std::io::ErrorKind::AddrInUse | std::io::ErrorKind::AlreadyExists
            ) =>
        {
            refuse(&cfg_after, &e)
        }
        Ok(Err(e)) => {
            // Name the data directory the failing I/O was under (#2552).
            eprintln!(
                "masond: serving failed (data dir {}): {e}",
                cfg_after.data_dir.display()
            );
            std::process::exit(1);
        }
        // The database was migrated by a newer build: not a crash. Say so in boots.log and
        // leave with a status of its own, so the loader goes back to a runtime that can read it.
        Err(e) if e.starts_with(mason_daemon::daemon::NEWER_SCHEMA) => {
            eprintln!("masond: {e}");
            if let Some(sha) = &cfg_after.runtime_sha {
                use mason_daemon::update::{Boots, Runtimes};
                Boots::new(&Runtimes::new(&cfg_after.data_dir)).record(
                    mason_daemon::daemon::now_ms(),
                    sha,
                    "incompatible",
                );
            }
            std::process::exit(mason_daemon::daemon::INCOMPATIBLE_EXIT);
        }
        Err(e) => {
            // A database that cannot be opened still counts as a crash and rolls back.
            if !demo
                && !e.starts_with("cannot open the store")
                && mason_daemon::config_check::check(&cfg_after.config_dir).is_err()
            {
                bad_config(&cfg_after, demo, &e);
            }
            eprintln!("masond: {e}");
            std::process::exit(1);
        }
    }
}

/// A configuration file cannot be read: a refusal, not a crash. Say so in boots.log, so the
/// loader does not count the start it recorded as a build that died and roll it back, and keep
/// the reason for the owner (task #3990). A demo leaves nothing behind.
fn bad_config(cfg: &DaemonConfig, demo: bool, e: &str) -> ! {
    let why = mason_daemon::config_check::check(&cfg.config_dir)
        .err()
        .unwrap_or_else(|| format!("{}: {e}", cfg.config_dir.display()));
    eprintln!("masond: {why}");
    if let Some(sha) = &cfg.runtime_sha {
        use mason_daemon::update::{Boots, Runtimes};
        Boots::new(&Runtimes::new(&cfg.data_dir)).record(
            mason_daemon::daemon::now_ms(),
            sha,
            "refused",
        );
    }
    if !demo {
        mason_daemon::config_check::note(&cfg.data_dir, &why);
    }
    std::process::exit(1);
}

/// Nothing that exists can read the database and no backup can be put back: leave an alert and
/// exit with the incompatible status, so launchd's restarts run nothing new (#2376).
fn stranded_exit(rt: &mason_daemon::update::Runtimes, from: &str, why: &str, schema: u32) -> ! {
    let text = format!(
        "nothing runs: the database is at schema {schema} and {} cannot be started on it; this build reads up to {}. {why}. The database was left as it is",
        &from[..from.len().min(12)],
        mason_store::migrations::SCHEMA_VERSION
    );
    rt.leave_alert(&text);
    eprintln!("masond: {text}");
    std::process::exit(mason_daemon::daemon::INCOMPATIBLE_EXIT);
}

/// Answers "the server is up" for the health mark: once the daemon announces itself in
/// `daemon.json` (with its own pid), a request to its `/status` over loopback must get an HTTP
/// reply, as a client's would.
fn spawn_serving_probe(info: std::path::PathBuf) {
    let _ = std::thread::Builder::new()
        .name("serving-probe".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(100));
            let Some(port) = std::fs::read_to_string(&info)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .filter(|v| v["pid"].as_u64() == Some(u64::from(std::process::id())))
                .and_then(|v| v["port"].as_u64())
            else {
                continue;
            };
            use std::io::{Read, Write};
            let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port as u16)) else {
                continue;
            };
            let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
            if c.write_all(b"GET /status HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
                .is_err()
            {
                continue;
            }
            let mut head = [0u8; 5];
            if c.read_exact(&mut head).is_ok() && &head == b"HTTP/" {
                mason_daemon::update::reached(mason_daemon::update::Milestone::Serving);
                return;
            }
        });
}

/// What one try at starting the chosen runtime came to.
enum Started {
    /// Nothing usable to start (no current runtime, or it would not start): run this build.
    Fallback,
    /// Windows: the child ran and exited with this code (`None`: killed), and had this pid.
    #[cfg(windows)]
    Exited(Option<i32>, u32),
}

/// Pick the runtime (rolling back after three crashes in five minutes) and start it:
/// by `exec` on Unix, which only returns if that fails; as a child on Windows.
fn managed_once(cfg: &DaemonConfig) -> Started {
    use mason_daemon::update::{decide, Boots, Decision, Needs, Runtimes};
    let rt = Runtimes::new(&cfg.data_dir);
    let Some(cur) = rt.current().filter(|c| rt.is_ready(c)) else {
        return Started::Fallback;
    };
    let boots = Boots::new(&rt);
    let now = mason_daemon::daemon::now_ms();
    let db = cfg.store_path();
    let needs = mason_store::db_needs(&db)
        .ok()
        .map(|(schema, kinds)| Needs { schema, kinds });
    let backup = rt.backup_for(&cur).and_then(|p| {
        mason_store::db_needs(&p).ok().map(|(v, k)| {
            (
                p,
                Needs {
                    schema: v,
                    kinds: k,
                },
            )
        })
    });
    let backup_needs = backup.as_ref().map(|(_, n)| n.clone());
    let chosen = match decide(
        &cur,
        rt.previous().as_deref(),
        &boots.all(),
        now,
        needs.as_ref(),
        &rt.candidates(&cur),
        backup.as_ref().map(|(p, n)| (p.as_path(), n)),
    ) {
        Decision::Run(s) => s,
        Decision::RollBack { from, to } => {
            rt.mark_bad(&from);
            rt.record_rollback(&from, &to, now);
            let _ = rt.roll_back_to(&to);
            let rule = mason_daemon::update::crash_rule(&boots.all(), &from, now);
            rt.set_rollback_rule(rule.map_or("incompatible", |r| r.name()));
            let said = rule.map_or("could not read the database", |r| r.says());
            rt.leave_alert(&format!(
                "{} {said} ({} rule) and was rolled back to {}",
                &from[..from.len().min(12)],
                rule.map_or("incompatible", |r| r.name()),
                &to[..to.len().min(12)]
            ));
            eprintln!("masond: {from} {said}: rolling back to {to}");
            to
        }
        Decision::RunAnyway { sha, crashes } => {
            rt.leave_alert(&format!(
                "{} has crashed {crashes} times and there is no earlier runtime to go back to",
                &sha[..sha.len().min(12)]
            ));
            sha
        }
        Decision::Restore {
            from,
            to,
            backup,
            why,
        } => {
            let schemas = needs.as_ref().map_or(0, |n| n.schema);
            match mason_daemon::update::restore_database(
                &db,
                &backup,
                &rt.root.join("backups"),
                now,
            ) {
                Ok((stranded, lost, kept)) => {
                    rt.mark_bad(&from);
                    rt.record_rollback(&from, &to, now);
                    let _ = rt.roll_back_to(&to);
                    rt.set_rollback_rule("incompatible");
                    let kept_schema = backup_needs.as_ref().map_or(0, |n| n.schema);
                    rt.leave_alert(&format!(
                        "no runtime can read the database (it is at schema {schemas}): {why}. The live database was set aside as {} (last event {lost}); the pre-takeover backup {} (schema {kept_schema}, last event {kept}) was restored, so {} event(s) are lost. Running {}.",
                        stranded.display(),
                        backup.display(),
                        lost.saturating_sub(kept),
                        &to[..to.len().min(12)],
                    ));
                    eprintln!(
                        "masond: {from} left a database nothing can read; restored {} for {to}",
                        backup.display()
                    );
                    to
                }
                Err(e) => stranded_exit(
                    &rt,
                    &from,
                    &format!("{why}; the restore failed: {e}"),
                    schemas,
                ),
            }
        }
        Decision::Stranded { from, why } => {
            stranded_exit(&rt, &from, &why, needs.as_ref().map_or(0, |n| n.schema))
        }
    };
    if !rt.is_ready(&chosen) {
        return Started::Fallback;
    }
    // Recorded here, not by the daemon: a build that dies at once never would.
    boots.record(now, &chosen, "start");
    let mut a = cfg.exec_args.clone();
    a.extend(["--runtime-sha".into(), chosen.clone()]);
    // On macOS the coordinator runs from one bundle whose path never changes (`stable_app.rs`).
    let staged = mason_daemon::stable_app::stage(cfg, &rt, &chosen);
    let exe = mason_daemon::stable_app::executable(staged.as_ref(), &rt, &chosen);
    let mut cmd = std::process::Command::new(exe);
    cmd.args(&a);
    #[cfg(unix)]
    {
        let err = mason_platform::process::replace_process(&mut cmd);
        eprintln!("masond: cannot start runtime {chosen}: {err}; running this build instead");
        Started::Fallback
    }
    #[cfg(windows)]
    match cmd.spawn() {
        Ok(mut child) => {
            let pid = child.id();
            match child.wait() {
                Ok(st) => Started::Exited(st.code(), pid),
                Err(_) => Started::Exited(None, pid),
            }
        }
        Err(err) => {
            eprintln!("masond: cannot start runtime {chosen}: {err}; running this build instead");
            Started::Fallback
        }
    }
}

/// Windows loader: keep one daemon running. A clean exit ends the loader; a handover
/// (the daemon started a successor and left) is followed to the successor's end; a crash
/// starts again, and `managed_once` counts it and rolls back. Returns only to fall back
/// to running this build.
#[cfg(windows)]
fn supervise(cfg: &DaemonConfig) {
    use mason_platform::process::{is_alive, wait_until, HANDOVER_EXIT};
    loop {
        match managed_once(cfg) {
            Started::Fallback => return,
            Started::Exited(Some(0), _) => std::process::exit(0),
            Started::Exited(Some(HANDOVER_EXIT), old) => {
                // The successor announces itself in daemon.json once it holds the port.
                let info = cfg.info_path();
                let mut succ = None;
                let found = wait_until(Duration::from_secs(120), || {
                    succ = std::fs::read_to_string(&info)
                        .ok()
                        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                        .and_then(|v| v["pid"].as_u64())
                        .map(|p| p as u32)
                        .filter(|p| *p != old && is_alive(*p));
                    succ.is_some()
                });
                if let (true, Some(p)) = (found, succ) {
                    wait_until(Duration::from_secs(u64::MAX / 4), || !is_alive(p));
                }
            }
            Started::Exited(..) => {
                // Not a clean stop: a short breath so a build that dies at once does not spin.
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}
