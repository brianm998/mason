// SPDX-License-Identifier: GPL-3.0-or-later

//! The allowlist proxy over loopback: a listed destination is tunnelled, any
//! other gets 403 and a log line. Nothing here leaves the machine.

use mason_adapters::egress::{blocked, Proxy};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

fn ask(proxy: &Proxy, head: &str) -> TcpStream {
    let mut c = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
    write!(c, "{head}\r\nHost: x\r\n\r\n").unwrap();
    c
}

fn all(mut c: TcpStream) -> String {
    let mut s = String::new();
    c.read_to_string(&mut s).unwrap();
    s
}

#[test]
fn a_listed_host_is_tunnelled_and_any_other_is_refused_and_logged() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let echo = std::thread::spawn(move || {
        let (mut c, _) = server.accept().unwrap();
        let mut got = [0u8; 4];
        c.read_exact(&mut got).unwrap();
        c.write_all(&got).unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("egress.jsonl");
    let proxy = Proxy::start(vec![format!("127.0.0.1:{port}")], &log, "develop", None).unwrap();

    let mut c = ask(&proxy, &format!("CONNECT 127.0.0.1:{port} HTTP/1.1"));
    let established = b"HTTP/1.1 200 Connection established\r\n\r\n";
    let mut got = vec![0u8; established.len()];
    c.read_exact(&mut got).unwrap();
    assert_eq!(got, established);
    c.write_all(b"ping").unwrap();
    assert_eq!(all(c), "ping");
    echo.join().unwrap();
    assert!(blocked(&log).is_empty(), "an allowed host is not logged");

    // Another host, another port of a listed host, and plain HTTP to a listed one.
    for head in [
        "CONNECT blocked.example:443 HTTP/1.1".to_string(),
        "CONNECT 127.0.0.1:1 HTTP/1.1".to_string(),
        format!("GET http://127.0.0.1:{port}/secret HTTP/1.1"),
    ] {
        let said = all(ask(&proxy, &head));
        assert!(said.starts_with("HTTP/1.1 403 "), "{head}: {said}");
    }
    assert_eq!(
        blocked(&log),
        [
            "blocked: blocked.example:443 (develop)".to_string(),
            "blocked: 127.0.0.1:1 (develop)".to_string(),
            format!("blocked: 127.0.0.1:{port} (develop)"),
        ]
    );
}

#[test]
fn the_preferred_port_is_taken_again_and_a_busy_one_is_not_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("egress.jsonl");
    let first = Proxy::start(vec![], &log, "develop", None).unwrap();
    let port = first.port();
    let beside = Proxy::start(vec![], &log, "develop", Some(port)).unwrap();
    assert_ne!(beside.port(), port);
    drop(first);
    let again = Proxy::start(vec![], &log, "develop", Some(port)).unwrap();
    assert_eq!(again.port(), port);
}
