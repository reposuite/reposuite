// Exercise the real CLI and both supervisors without installing a system task.
// The test binary doubles as Gateway and Relay when launched with "serve".
use rusqlite::Connection;
use std::{
    env, fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

const CLI: &str = env!("CARGO_BIN_EXE_reposuite");
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn schema(db: &Connection) -> i64 {
    db.query_row("SELECT schema_version FROM rsg_meta", [], |r| r.get(0))
        .unwrap()
}

fn worker() {
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    if let Some(state) = env::var_os("REPOSUITE_GATEWAY_STATE") {
        let args: Vec<_> = env::args_os().collect();
        let state = PathBuf::from(state);
        let dir = PathBuf::from(&args[3]);
        assert_eq!(args[2], "--data-dir");
        assert_eq!(dir, state.join("store"));
        let db = Connection::open(dir.join("host.sqlite3")).unwrap();
        if state == home.join("gateway") {
            assert!(home
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".check-"));
            assert_eq!(args[5], home.join("g.sock"));
            assert_eq!(
                env::var_os("REPOSUITE_RSR_HOME").unwrap(),
                home.join("relay")
            );
            for key in [
                "REPOSUITE_CLOUD_WSS",
                "RSC_WS_URL",
                "REPOSUITE_GATEWAY_LABEL",
            ] {
                assert!(env::var_os(key).is_none());
            }
            assert!(!state.join("cloud/gateway.json").exists());
            assert_eq!(schema(&db), 3); // committed in the old worker's WAL
            db.execute_batch("UPDATE rsg_meta SET schema_version=16")
                .unwrap();
            assert_eq!(schema(&db), 16);
            eprintln!("fixture migrated isolated copy to 16 then rejected");
            std::process::exit(12);
        }
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE rsg_meta(schema_version INTEGER); INSERT INTO rsg_meta VALUES(3)",
        )
        .unwrap();
        fs::write(state.join("pid"), std::process::id().to_string()).unwrap();
        loop {
            thread::sleep(Duration::from_secs(1));
            assert_eq!(schema(&db), 3);
        }
    }
    let dir = PathBuf::from(env::var_os("REPOSUITE_HOME").unwrap()).join("relay/config");
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("api.token"), "test").unwrap();
    let port = server.local_addr().unwrap().port();
    fs::write(
        dir.join("relay.json"),
        format!(r#"{{"listenPort":{port}}}"#),
    )
    .unwrap();
    for mut stream in server.incoming().flatten() {
        let mut buf = [0; 2048];
        if stream.read(&mut buf).is_err() {
            continue;
        }
        let body = format!(
            r#"{{"daemon":{{"activeSessions":0,"pid":{}}}}}"#,
            std::process::id()
        );
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }
}

struct Runtime(PathBuf, Child);
impl Drop for Runtime {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(self.1.id() as i32, libc::SIGTERM);
        }
        #[cfg(windows)]
        let _ = self.1.kill();
        let _ = self.1.wait();
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn probe(root: &Path) -> String {
    let cfg: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("relay/config/relay.json")).unwrap()).unwrap();
    let mut stream =
        TcpStream::connect(("127.0.0.1", cfg["listenPort"].as_u64().unwrap() as u16)).unwrap();
    stream
        .write_all(b"GET /v1/daemon HTTP/1.0\r\n\r\n")
        .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.contains("activeSessions"));
    reply
}

fn main() {
    if env::args().nth(1).as_deref() == Some("serve") {
        return worker();
    }
    let tmp = env::temp_dir().join(format!("tx-{}", std::process::id()));
    let root = tmp.join("reposuite");
    let old = root.join("versions").join(VERSION);
    let bin = old.join("bin");
    let package = tmp.join("pkg");
    let gateway = root.join("gateway");
    for dir in [
        &bin,
        &package,
        &gateway.join("store"),
        &gateway.join("cloud"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(gateway.join("cloud/gateway.json"), "private identity").unwrap();
    for name in ["reposuite-gateway", "reposuite-relay"] {
        let file = format!("{name}{}", env::consts::EXE_SUFFIX);
        fs::copy(env::current_exe().unwrap(), bin.join(&file)).unwrap();
        fs::copy(env::current_exe().unwrap(), package.join(file)).unwrap();
    }
    let supervisor = bin.join(format!("reposuite{}", env::consts::EXE_SUFFIX));
    fs::copy(CLI, &supervisor).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::os::unix::fs::symlink(&old, root.join("current")).unwrap();
        let ctl = package.join("systemctl");
        fs::write(
            &ctl,
            "#!/bin/sh\necho \"$2\" >> \"$HOME/calls\"\necho active\n",
        )
        .unwrap();
        fs::set_permissions(ctl, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    fs::write(root.join("current-version"), VERSION).unwrap();
    let cli = |exe: &Path| {
        let mut c = Command::new(exe);
        c.env("HOME", &tmp)
            .env("XDG_DATA_HOME", &tmp)
            .env("XDG_RUNTIME_DIR", &tmp)
            .env("LOCALAPPDATA", &tmp)
            .env("XDG_CONFIG_HOME", &tmp)
            .env("REPOSUITE_BIN", &package)
            .env("REPOSUITE_CLOUD_WSS", "wss://example.invalid")
            .env("RSC_WS_URL", "private")
            .env("REPOSUITE_GATEWAY_LABEL", "private")
            .env_remove("REPOSUITE_FAULT_INJECT");
        #[cfg(unix)]
        c.env("PATH", &package);
        c
    };
    let mut live = Runtime(
        tmp.clone(),
        cli(&supervisor).arg("supervise").spawn().unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !gateway.join("pid").exists() || !root.join("relay/config/relay.json").exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(50));
    }
    let relay = probe(&root);
    let pid = fs::read(gateway.join("pid")).unwrap();
    let db = Connection::open(gateway.join("store/host.sqlite3")).unwrap();
    let original = fs::read(&supervisor).unwrap();
    for args in [["update", "apply"], ["setup", "--quiet"]] {
        let result = cli(Path::new(CLI)).args(args).output().unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success());
        assert!(
            stderr.contains("fixture migrated isolated copy to 16 then rejected"),
            "{stderr}"
        );
        assert!(live.1.try_wait().unwrap().is_none());
        assert_eq!(schema(&db), 3);
        assert_eq!(fs::read(gateway.join("pid")).unwrap(), pid);
        assert_eq!(probe(&root), relay);
        assert_eq!(fs::read(&supervisor).unwrap(), original);
        assert_eq!(fs::read_dir(root.join("versions")).unwrap().count(), 1);
        assert!(!fs::read_dir(&root)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".check-")));
        #[cfg(unix)]
        {
            assert_eq!(fs::read_link(root.join("current")).unwrap(), old);
            if let Ok(calls) = fs::read_to_string(tmp.join("calls")) {
                assert!(calls.lines().all(|s| s == "is-active"), "{calls}");
            }
        }
        #[cfg(windows)]
        assert_eq!(
            fs::read_to_string(root.join("current-version")).unwrap(),
            VERSION
        );
        println!("{args:?} rejected after private migration to 16, supervisor {} and workers unchanged, WAL schema 3", live.1.id());
    }
}
