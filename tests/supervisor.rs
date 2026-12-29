#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

struct Runtime(PathBuf, Child);
impl Runtime {
    fn start(case: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("reposuite-{}-{case}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let cli = dir.join("reposuite");
        fs::copy(env!("CARGO_BIN_EXE_reposuite"), &cli).unwrap();
        for name in ["reposuite-gateway", "reposuite-relay"] {
            let path = dir.join(name);
            fs::write(
                &path,
                r#"#!/bin/sh
set -eu
test "$1" = serve
case "$0" in
  *gateway)
    test "$REPOSUITE_GATEWAY_STATE" = "$PWD/reposuite/gateway"
    test "$3" = "$REPOSUITE_GATEWAY_STATE/store"
    test "$5" = "$PWD/reposuite/gateway.sock"
    echo $$ >> attempts
    if test "$CASE" = crash || test "$(wc -l < attempts)" = 1; then exit 0; fi
    ;;
  *relay) test "$REPOSUITE_HOME" = "$PWD/reposuite";;
esac
trap 'echo TERM > "$0.done"; exit' TERM
trap 'echo INT > "$0.done"; exit' INT
echo $$ >> "$0.ready"
sleep 60
"#,
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let child = Command::new(cli)
            .current_dir(&dir)
            .env("XDG_DATA_HOME", &dir)
            .env("XDG_RUNTIME_DIR", &dir)
            .env("CASE", case)
            .env("REPOSUITE_FAULT_INJECT", case)
            .arg("supervise")
            .spawn()
            .unwrap();
        Self(dir, child)
    }
    fn wait(&mut self, success: bool) {
        let start = Instant::now();
        loop {
            if let Some(status) = self.1.try_wait().unwrap() {
                assert_eq!(status.success(), success);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(25));
        }
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if matches!(self.1.try_wait(), Ok(None)) {
            unsafe {
                libc::kill(self.1.id() as i32, libc::SIGTERM);
            }
            let _ = self.1.wait();
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn retries_only_failed_worker_and_forwards_signals_to_groups() {
    for (signal, name) in [(libc::SIGINT, "INT"), (libc::SIGTERM, "TERM")] {
        let mut r = Runtime::start(name);
        let start = Instant::now();
        while !r.0.join("reposuite-gateway.ready").exists()
            || !r.0.join("reposuite-relay.ready").exists()
        {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(25));
        }
        assert!(start.elapsed() >= Duration::from_millis(240));
        assert_eq!(r.read("reposuite-relay.ready").lines().count(), 1);
        unsafe {
            libc::kill(r.1.id() as i32, signal);
        }
        r.wait(true);
        for daemon in ["gateway", "relay"] {
            assert_eq!(r.read(&format!("reposuite-{daemon}.done")).trim(), name);
        }
    }
}
#[test]
fn persistent_exit_stops_peer() {
    let mut r = Runtime::start("crash");
    r.wait(false);
    assert_eq!(r.read("attempts").lines().count(), 5);
    assert_eq!(r.read("reposuite-relay.done").trim(), "TERM");
}
#[test]
fn injected_failure_is_nonzero() {
    Runtime::start("supervisor").wait(false);
}
