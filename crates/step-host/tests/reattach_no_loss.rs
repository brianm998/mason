// SPDX-License-Identifier: GPL-3.0-or-later
//! Controllers that go away while their command is still printing: the host keeps journaling,
//! and each new controller reads all of the output from the start, with no gap and no duplicate.
//! The cargo form of `scripts/exit/s04.sh`. The child waits for a file between blocks of lines,
//! so where each controller is lost does not depend on how fast the machine is.

use mason_step_host::client::{Event, HostClient};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::protocol;
use mason_step_host::registry::{pid_alive, read_journal, ExitRecord};
use std::path::Path;
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_step-host");

/// Hang guard for every wait: never a speed check, only a stop for a lost exit or output.
const GUARD: Duration = Duration::from_secs(30);

/// Prints 200 lines in four blocks of 50, waiting for `go1`..`go3` between them, then exits 9.
/// The pause before the last block is longer than the memory watcher's interval, so the host
/// has read this command's memory at least once, under the default limit.
const SCRIPT: &str = r#"
i=1
for block in 1 2 3 4; do
  while [ $i -le $((block * 50)) ]; do echo line $i; i=$((i+1)); done
  if [ $block -lt 4 ]; then while [ ! -f go$block ]; do sleep 0.02; done; fi
  if [ $block -eq 3 ]; then sleep 1.5; fi
done
exit 9
"#;

/// The first `n` lines the command prints.
fn lines(n: u32) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

/// Attach at offset 0 and read until `n` lines have arrived, or, with `None`, until the exit.
/// Each chunk must start where the one before it ended.
fn read(c: &mut HostClient, n: Option<u32>) -> (String, Option<ExitRecord>) {
    c.attach(0).unwrap();
    let want = n.map(|n| lines(n).len());
    let end = Instant::now() + GUARD;
    let mut got = vec![];
    while want.is_none_or(|w| got.len() < w) {
        let event = c.next_event_until(&|| Instant::now() >= end);
        match event.unwrap_or_else(|e| panic!("{e:?}; read {:?}", String::from_utf8_lossy(&got))) {
            Event::Data { offset, bytes } => {
                assert_eq!(offset, got.len() as u64, "a gap or a duplicate");
                got.extend(bytes);
            }
            Event::Heartbeat { .. } => {}
            Event::Exit(rec) => return (String::from_utf8(got).unwrap(), Some(rec)),
        }
    }
    (String::from_utf8(got).unwrap(), None)
}

fn wait_for_journal(dir: &Path, text: &str) {
    let end = Instant::now() + GUARD;
    while !read_journal(dir, 0, 64 * 1024).is_ok_and(|j| j == text.as_bytes()) {
        assert!(Instant::now() < end, "the host stopped journaling");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn three_controllers_killed_mid_output_reattach_with_no_loss_and_exit_9() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("h");
    let shell = mason_platform::shell::shell_program().unwrap();
    let shell = shell.to_string_lossy();
    let mut o = SpawnOptions::new(HOST, &root, "a", &[&shell, "-c", SCRIPT]);
    o.cwd = Some(d.path().to_path_buf());
    o.heartbeat = Duration::from_millis(50);
    o.linger = Duration::from_secs(30);
    let info = spawn_host(&o).unwrap();
    let connect =
        || HostClient::connect(&info.sock, protocol::PREVIOUS, protocol::CURRENT, "test").unwrap();

    for round in 1..=3 {
        {
            let mut controller = connect();
            let (seen, exit) = read(&mut controller, Some(round * 50));
            assert_eq!(seen, lines(round * 50), "round {round}");
            assert!(exit.is_none(), "round {round}: exited early: {exit:?}");
            // The controller goes away here, without a word to the host.
        }
        assert!(pid_alive(info.host_pid), "round {round}");
        std::fs::write(d.path().join(format!("go{round}")), "").unwrap();
        // Nobody is attached; the host takes the next block all the same.
        wait_for_journal(&root.join("a"), &lines((round + 1) * 50));
    }

    let mut last = connect();
    let (all, exit) = read(&mut last, None);
    // Equality also rules out a `step-host:` line from the memory watcher.
    assert_eq!(all, lines(200));
    let exit = exit.expect("an exit record");
    assert_eq!(
        (exit.code, exit.signal, exit.output_len),
        (9, 0, all.len() as u64)
    );
    last.release().unwrap();
}
