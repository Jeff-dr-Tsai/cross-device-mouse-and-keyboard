//! Exercise two separate CLI processes. Only --probe is allowed in this test.
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    process::{Command, Stdio},
};
const BIN: &str = env!("CARGO_BIN_EXE_cross-device-mouse-and-keyboard");

#[test]
fn two_process_probe_agrees_on_code() {
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let mut host = Command::new(BIN)
        .args(["host", "--bind", "127.0.0.1", "--port", &port, "--probe"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(host.stdout.take().unwrap());
    let mut first = String::new();
    stdout.read_line(&mut first).unwrap();
    assert!(first.contains("等待配對"));
    let mut join = Command::new(BIN)
        .args(["join", "127.0.0.1", "--port", &port, "--probe"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut other = BufReader::new(join.stdout.take().unwrap());
    let mut a = String::new();
    let mut b = String::new();
    stdout.read_line(&mut String::new()).unwrap();
    other.read_line(&mut String::new()).unwrap();
    stdout.read_line(&mut a).unwrap();
    other.read_line(&mut b).unwrap();
    assert!(a.starts_with("本次配對碼") && a == b);
    for child in [&mut host, &mut join] {
        child.stdin.take().unwrap().write_all(b"yes\n").unwrap();
    }
    let ok = host.wait().unwrap().success();
    let peer_ok = join.wait().unwrap().success();
    assert!(ok && peer_ok);
}
#[test]
fn invalid_port_and_non_lan_peers_are_rejected() {
    for args in [["join", "192.0.2.15"], ["--port=0", "self-test"]] {
        let out = Command::new(BIN).args(args).output().unwrap();
        assert!(!out.status.success());
        assert!(out.stderr.len() > 5);
    }
}
