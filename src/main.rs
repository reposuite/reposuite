// reposuite — canonical RepoSuite CLI (Rust). Manages the per-user runtime:
// versioned binary dirs, one systemd user service (gateway + relay, where
// gateway embeds the cloud transport), protected pairing over the owner-only
// Unix socket, transactional activation/rollback. The Node npm entry is only
// a launcher that forwards to this binary.
use std::env;
use std::fs;
use std::io::{IsTerminal, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod swap_windows;
#[cfg(windows)]
mod service_windows;
#[cfg(any(windows, test))]
mod scheduler_query;
#[cfg(windows)]
use windows::UnixStream;
#[cfg(unix)]
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const OWNED_BINS: [&str; 2] = ["reposuite-gateway", "reposuite-relay"];
#[cfg(unix)]
mod supervisor;
#[cfg(windows)]
#[path = "supervisor_windows.rs"]
mod supervisor;
mod upgrade;
const OWNED_UNITS: [&str; 1] = ["reposuited.service"];
const OLD_UNITS: [&str; 2] = ["reposuite-gateway.service", "reposuite-relay.service"];

fn home() -> PathBuf { PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/".into())) }
fn xdg(var: &str, def: &str) -> PathBuf {
    env::var(var).map(PathBuf::from).unwrap_or_else(|_| home().join(def))
}
struct Paths {
    root: PathBuf, versions: PathBuf, current: PathBuf, gateway: PathBuf,
    relay: PathBuf, env_file: PathBuf, socket: PathBuf, units: PathBuf,
}
#[cfg(unix)]
fn paths() -> Paths {
    let data = xdg("XDG_DATA_HOME", ".local/share");
    let conf = xdg("XDG_CONFIG_HOME", ".config");
    let run = env::var("XDG_RUNTIME_DIR").map(PathBuf::from)
        .unwrap_or_else(|_| home().join(".reposuite/run"));
    let root = data.join("reposuite");
    Paths {
        versions: root.join("versions"), current: root.join("current"),
        gateway: root.join("gateway"), relay: root.join("relay"),
        env_file: root.join("gateway.env"), socket: run.join("reposuite/gateway.sock"),
        units: conf.join("systemd/user"), root,
    }
}
#[cfg(windows)]
fn paths() -> Paths {
    let root = PathBuf::from(env::var_os("LOCALAPPDATA")
        .unwrap_or_else(|| die("LOCALAPPDATA is not set"))).join("reposuite");
    Paths {
        versions: root.join("versions"), current: root.join("current"),
        gateway: root.join("gateway"), relay: root.join("relay"),
        env_file: root.join("gateway.env"), socket: root.join("run/gateway.sock"),
        units: root.join("services"), root,
    }
}
fn die(msg: &str) -> ! { eprintln!("reposuite: {msg}"); std::process::exit(1) }
fn ok(msg: &str) { println!("reposuite: {msg}") }
fn select_gateway_label(host: Option<std::ffi::OsString>, fallback: Option<std::ffi::OsString>) -> String {
    [host, fallback].into_iter().flatten().map(|s| s.to_string_lossy().trim().to_string())
        .find(|s| !s.is_empty()).unwrap_or_else(|| "reposuite".into())
}
fn gateway_label() -> String {
    #[cfg(windows)]
    let fallback = env::var_os("COMPUTERNAME");
    #[cfg(not(windows))]
    let fallback = None;
    select_gateway_label(hostname::get().ok(), fallback)
}
#[cfg(unix)]
fn mkdir700(p: &Path) {
    if !p.exists() {
        if let Some(parent) = p.parent() {
            if !parent.exists() { mkdir700(parent); }
        }
        fs::DirBuilder::new().mode(0o700).create(p)
            .unwrap_or_else(|e| die(&format!("cannot create {}: {e}", p.display())));
    }
    // Open the directory without following its final component, then chmod the
    // opened inode so a substituted symlink cannot redirect the operation.
    let dir = fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(p).unwrap_or_else(|e| die(&format!("cannot open directory {}: {e}", p.display())));
    dir.set_permissions(fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| die(&format!("cannot chmod 700 {}: {e}", p.display())));
}
#[cfg(windows)]
fn mkdir_gateway(p: &Path) {
    if !p.exists() {
        if let Some(parent) = p.parent() { mkdir700(parent); }
        if let Err(e) = service_windows::create_gateway_directory(p) {
            if e.kind() != std::io::ErrorKind::AlreadyExists { die(&format!("cannot create {}: {e}", p.display())); }
        }
    }
    windows::reject_symlink(p).unwrap_or_else(|e| die(&format!("cannot inspect {}: {e}", p.display())));
    if !fs::symlink_metadata(p).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false) { die("unsafe directory"); }
}
#[cfg(windows)]
fn mkdir700(p: &Path) {
    if !p.exists() {
        if let Some(parent) = p.parent() {
            if !parent.exists() { mkdir700(parent); }
        }
        if let Err(e) = service_windows::create_private_directory(p) {
            if e.kind() != std::io::ErrorKind::AlreadyExists { die(&format!("cannot create {}: {e}", p.display())); }
        }
    }
    windows::reject_symlink(p).unwrap_or_else(|e| die(&format!("cannot inspect {}: {e}", p.display())));
    let m = fs::symlink_metadata(p).unwrap_or_else(|e| die(&format!("cannot inspect {}: {e}", p.display())));
    if !m.is_dir() || m.file_type().is_symlink() { die("unsafe directory"); }
}
#[cfg(unix)]
fn create_private_dir(p: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(p)
}
#[cfg(windows)]
fn create_private_dir(p: &Path) -> std::io::Result<()> {
    service_windows::create_private_directory(p)
}
// Match the gateway's ancestor policy before starting the service, so setup
// can report the offending directory while it still has the user's terminal.
#[cfg(unix)]
fn check_ancestors(path: &Path) {
    for dir in path.ancestors().skip(1) {
        let m = fs::metadata(dir).unwrap_or_else(|e| die(&format!("cannot inspect {}: {e}", dir.display())));
        let mode = m.mode() & 0o7777;
        if mode & 0o022 != 0 && !(m.uid() == 0 && mode & 0o1000 != 0) {
            let quoted = format!("'{}'", dir.display().to_string().replace('\'', "'\\''"));
            die(&format!("{} has mode {mode:04o} and is group/world writable; fix with: chmod go-w {quoted}", dir.display()));
        }
    }
}
#[cfg(windows)]
fn check_ancestors(_path: &Path) {}
#[cfg(unix)]
fn have(cmd: &str) -> bool {
    env::var("PATH").map(|p| p.split(':').any(|d| Path::new(d).join(cmd).exists())).unwrap_or(false)
}
#[cfg(windows)]
fn have(cmd: &str) -> bool {
    let Some(path) = env::var_os("PATH") else { return false };
    let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    have_in_path(cmd, &path, &extensions)
}
#[cfg(windows)]
fn have_in_path(cmd: &str, path: &std::ffi::OsStr, extensions: &str) -> bool {
    env::split_paths(path).any(|dir| extensions.split(';').filter(|ext| !ext.is_empty())
        .any(|ext| dir.join(format!("{cmd}{ext}")).is_file()))
}
fn systemd_ok() -> bool {
    cmd_ok("systemctl", &["--user", "daemon-reload"]) && cmd_ok("systemctl", &["--user", "list-units"])
}
fn cmd_ok(bin: &str, args: &[&str]) -> bool {
    Command::new(bin).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}
fn svc(verb: &str, units: &[&str]) -> bool {
    let mut a = vec!["--user", verb];
    a.extend_from_slice(units);
    cmd_ok("systemctl", &a)
}
#[cfg(unix)]
fn is_active(unit: &str) -> bool {
    Command::new("systemctl").args(["--user", "is-active", unit]).output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "active").unwrap_or(false)
}
#[cfg(windows)]
fn is_active(unit: &str) -> bool { unit == "reposuited" && service_windows::active(&paths()) }
#[cfg(unix)]
fn current_version(p: &Paths) -> Option<String> {
    fs::read_link(&p.current).ok().and_then(|t| t.file_name().map(|n| n.to_string_lossy().into_owned()))
}
#[cfg(windows)]
fn current_version(p: &Paths) -> Option<String> {
    fs::read_to_string(p.root.join("current-version")).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}
fn activate(p: &Paths, version: &str) -> std::io::Result<()> {
    let target = p.versions.join(version);
    if !target.exists() { return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "version not installed")); }
    let tmp = p.current.with_extension("tmp");
    #[cfg(unix)]
    let _ = fs::remove_file(&tmp);
    #[cfg(windows)]
    let _ = fs::remove_dir(&tmp);
    #[cfg(unix)]
    std::os::unix::fs::symlink(fs::canonicalize(&target)?, &tmp)?;
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(fs::canonicalize(&target)?, &tmp)?;
    fs::rename(&tmp, &p.current)
}
// pkg_bin_dir: binaries inside THIS installed npm package (new version).
#[cfg(unix)]
fn pkg_bin_dir() -> Option<PathBuf> {
    if let Ok(o) = env::var("REPOSUITE_BIN") {
        let p = PathBuf::from(o);
        if p.join("reposuite-gateway").exists() { return Some(p); }
    }
    let exe = env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    for cand in [dir.clone(), dir.join("../../@reposuite/linux-x64/bin"), dir.join("../node_modules/@reposuite/linux-x64/bin")] {
        if cand.join("reposuite-gateway").exists() { return Some(cand); }
    }
    None
}
#[cfg(windows)]
fn pkg_bin_dir() -> Option<PathBuf> {
    let dir = env::var_os("REPOSUITE_BIN").map(PathBuf::from).or_else(|| env::current_exe().ok()?.parent().map(Path::to_path_buf))?;
    OWNED_BINS.iter().all(|n| dir.join(format!("{n}.exe")).is_file()).then_some(dir)
}
#[cfg(unix)]
fn installed_bin_dir(p: &Paths) -> Option<PathBuf> {
    let d = p.current.join("bin");
    if d.join("reposuite-gateway").exists() { Some(d) } else { None }
}
#[cfg(windows)]
fn installed_bin_dir(p: &Paths) -> Option<PathBuf> {
    let version = current_version(p)?;
    let dir = p.versions.join(version).join("bin");
    OWNED_BINS.iter().all(|n| dir.join(format!("{n}.exe")).is_file()).then_some(dir)
}

// ---- minimal HTTP over UnixStream / TCP (local only, no TLS) ----
fn read_http(stream: &mut impl Read) -> Option<(u16, String)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    loop {
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos + 4);
            }
        }
        if let Some(he) = header_end {
            let head = String::from_utf8_lossy(&buf[..he]).to_ascii_lowercase();
            if head.contains("transfer-encoding: chunked") {
                if buf[he..].windows(5).any(|w| w == b"\r\n0\r\n") || buf[he..].ends_with(b"0\r\n\r\n") { break; }
            } else {
                let clen: usize = head.lines()
                    .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().to_string()))
                    .and_then(|v| v.parse().ok()).unwrap_or(0);
                if buf.len() >= he + clen { break; }
            }
        }
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        if buf.len() > 4 << 20 { break; }
    }
    let he = header_end?;
    let head = String::from_utf8_lossy(&buf[..he]).to_string();
    let status: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
    let raw = &buf[he..];
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < raw.len() {
            let Some(nl) = raw[i..].windows(2).position(|w| w == b"\r\n") else { break };
            let size_str = String::from_utf8_lossy(&raw[i..i + nl]).trim().to_string();
            let Ok(size) = usize::from_str_radix(size_str.split(';').next().unwrap_or("0"), 16) else { break };
            i += nl + 2;
            if size == 0 { break; }
            if i + size > raw.len() { out.extend_from_slice(&raw[i..]); break; }
            out.extend_from_slice(&raw[i..i + size]);
            i += size + 2;
        }
        String::from_utf8_lossy(&out).to_string()
    } else {
        String::from_utf8_lossy(raw).to_string()
    };
    Some((status, body))
}

fn http_unix(socket: &Path, method: &str, path: &str, body: Option<&str>) -> Option<(u16, String)> {
    let mut s = UnixStream::connect(socket).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(20)));
    let b = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
        b.len());
    s.write_all(req.as_bytes()).ok()?;
    read_http(&mut s)
}
fn http_tcp(port: u16, bearer: &str, path: &str) -> Option<(u16, String)> {
    use std::net::TcpStream;
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(4)));
    // Relay validates Host strictly (ADR-006): it must be 127.0.0.1:<port>,
    // not bare 127.0.0.1 — a portless Host gets HTTP 421 and health polling
    // would expire while the daemon is actually fine.
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {bearer}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).ok()?;
    read_http(&mut s)
}

fn cloud_status(p: &Paths) -> Option<serde_json::Value> {
    let (st, body) = http_unix(&p.socket, "GET", "/v1/cloud/status", None)?;
    if st != 200 { return None; }
    serde_json::from_str::<serde_json::Value>(&body).ok().filter(|v| v.is_object())
}
fn cloud_pair(p: &Paths, invite: &str) -> Result<serde_json::Value, String> {
    let body = serde_json::json!({ "invite": invite }).to_string();
    pair_post(p, "/v1/cloud/pair-invite", &body)
}
fn relay_probe(p: &Paths) -> Option<serde_json::Value> {
    let tok = fs::read_to_string(p.relay.join("config/api.token")).ok()?.trim().to_string();
    let cfg = fs::read_to_string(p.relay.join("config/relay.json")).ok()?;
    let j: serde_json::Value = serde_json::from_str(&cfg).ok()?;
    let port = j.get("listenPort").and_then(|v| v.as_u64())? as u16;
    let (st, body) = http_tcp(port, &tok, "/v1/daemon")?;
    if st != 200 { return None; }
    serde_json::from_str(&body).ok()
}
/// -1 = unknown → deny activation.
fn running_sessions(p: &Paths) -> i64 {
    match relay_probe(p) {
        Some(j) => {
            let count = match j.pointer("/daemon/activeSessions") {
                Some(v) => v.as_i64(),
                None => j.pointer("/daemon/sessionCount").and_then(|v| v.as_i64()),
            };
            count.filter(|n| *n >= 0).unwrap_or(-1)
        },
        None => -1,
    }
}

// Rename into place so repeating setup can replace a running executable.
#[cfg(unix)]
fn stage(src: &Path, bin: &Path, name: &str) -> std::io::Result<()> {
    let tmp = bin.join(format!(".{name}.{}", std::process::id()));
    fs::copy(src, &tmp)?;
    fs::rename(tmp, bin.join(name))
}

#[cfg(windows)]
fn stage(src: &Path, bin: &Path, name: &str) -> std::io::Result<()> {
    let dest = bin.join(name);
    swap_windows::recover(&dest)?;
    swap_windows::cleanup(&dest);
    for n in 0..1000 {
        let base = format!(".{name}.{}.{n}", std::process::id());
        let tmp = bin.join(format!("{base}.new"));
        let backup = bin.join(format!("{base}.old"));
        if backup.try_exists()? { continue; }
        let mut out = match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        std::io::copy(&mut fs::File::open(src)?, &mut out)?;
        out.sync_all()?;
        drop(out);
        return swap_windows::replace(&dest, &tmp, &backup);
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "cannot allocate staging file"))
}

fn write_unit(p: &Paths, bin: &Path, mode: &str) -> std::io::Result<()> {
    fs::create_dir_all(&p.units)?;
    let unit = format!(r#"[Unit]
Description=RepoSuite Gateway and Relay (user)

[Service]
UMask=0077
EnvironmentFile={}
Environment="XDG_DATA_HOME={}"
Environment="XDG_RUNTIME_DIR={}"
ExecStart="{}/reposuite" {mode}
KillMode=mixed
Restart=on-failure
RestartSec=3
NoNewPrivileges=yes

[Install]
WantedBy=default.target
"#, p.env_file.display(), p.root.parent().unwrap().display(),
        p.socket.parent().unwrap().parent().unwrap().display(), bin.display());
    fs::write(p.units.join(OWNED_UNITS[0]), unit)?;
    // Environment defaults apply only on first install. Keep local overrides verbatim.
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)] options.mode(0o600);
    let mut config = match options.open(&p.env_file) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    };
    #[cfg(unix)]
    config.set_permissions(fs::Permissions::from_mode(0o600))?;
    let wss = env::var("REPOSUITE_CLOUD_WSS").or_else(|_| env::var("RSC_WS_URL"))
        .unwrap_or_else(|_| "wss://app.reposuite.com/gateway".into());
    let host = gateway_label();
    writeln!(config, "REPOSUITE_CLOUD_WSS={wss}\nREPOSUITE_GATEWAY_LABEL={host}")
}

struct Snapshot {
    config: Option<Vec<u8>>,
    version: Option<String>,
    units: Vec<(&'static str, Option<Vec<u8>>)>,
    active: Vec<&'static str>,
    enabled: Vec<&'static str>,
}
fn snapshot(p: &Paths) -> Snapshot {
    let config = match fs::read(&p.env_file) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => die(&format!("cannot snapshot gateway.env: {e}")),
    };
    let mut snap = Snapshot { config, version: current_version(p), units: vec![], active: vec![], enabled: vec![] };
    for unit in OWNED_UNITS.into_iter().chain(OLD_UNITS) {
        let content = match fs::read(p.units.join(unit)) {
            Ok(bytes) => {
                let name = unit.trim_end_matches(".service");
                if is_active(name) { snap.active.push(name); }
                if svc("is-enabled", &[name]) { snap.enabled.push(name); }
                Some(bytes)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => die(&format!("cannot snapshot {unit}: {e}")),
        };
        snap.units.push((unit, content));
    }
    snap
}
// owned_pids returns PIDs of live processes whose executable lives inside
// this installation's versioned tree. Strictly scoped: the /proc exe target
// must resolve under versions/ or current/bin AND match an owned binary
// name — nothing else on the host is ever matched or signalled.
fn owned_pids(p: &Paths) -> Vec<u32> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(c) = fs::canonicalize(&p.versions) { roots.push(c); }
    if let Ok(c) = fs::canonicalize(p.current.join("bin")) { roots.push(c); }
    let mut out = Vec::new();
    if roots.is_empty() { return out; }
    if let Ok(rd) = fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            if pid == std::process::id() { continue; }
            let Ok(exe) = fs::read_link(e.path().join("exe")) else { continue };
            if !roots.iter().any(|r| exe.starts_with(r)) { continue; }
            let base = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !OWNED_BINS.contains(&base.as_str()) { continue; }
            // Never terminate a systemd-managed service: only processes whose
            // owning unit is NOT active are orphans. `is_active` on a
            // deleted/unloaded unit is false, which is exactly the partial-
            // install case we must reap — a live managed unit stays untouched.
            if systemd_ok() && is_active("reposuited") { continue; }
            out.push(pid);
        }
    }
    out
}
#[cfg(unix)]
fn kill_pids(pids: &[u32]) {
    for pid in pids { unsafe { libc::kill(*pid as i32, libc::SIGTERM); } }
    for _ in 0..40 { // ~20s graceful shutdown window
        if pids.iter().all(|pid| unsafe { libc::kill(*pid as i32, 0) } != 0) { return; }
        std::thread::sleep(Duration::from_millis(500));
    }
    for pid in pids { unsafe { libc::kill(*pid as i32, libc::SIGKILL); } }
}

#[cfg(windows)]
fn kill_pids(pids: &[u32]) {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE}};
    for pid in pids {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, *pid);
            if !h.is_null() { TerminateProcess(h, 1); CloseHandle(h); }
        }
    }
}

fn restore(p: &Paths, s: &Snapshot) -> bool {
    let mut all = true;
    let managed = systemd_ok();
    if managed && p.units.join(OWNED_UNITS[0]).exists() {
        all &= svc("disable", &["--now", OWNED_UNITS[0]]);
    }
    match &s.config {
        Some(bytes) if fs::read(&p.env_file).ok().as_ref() != Some(bytes) => {
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)] options.mode(0o600);
            all &= options.open(&p.env_file).and_then(|mut f| f.write_all(bytes)).is_ok();
        }
        None if p.env_file.exists() => all &= fs::remove_file(&p.env_file).is_ok(),
        _ => (),
    }
    for (u, content) in &s.units {
        let path = p.units.join(u);
        match content {
            Some(c) => all &= fs::write(path, c).is_ok(),
            None if path.exists() => all &= fs::remove_file(path).is_ok(),
            None => (),
        }
    }
    if let Some(v) = &s.version {
        all &= activate(p, v).is_ok();
    } else {
        let _ = fs::remove_file(&p.current);
        kill_pids(&owned_pids(p));
        all &= owned_pids(p).is_empty();
    }
    if managed {
        all &= cmd_ok("systemctl", &["--user", "daemon-reload"]);
        if !s.enabled.is_empty() { all &= svc("enable", &s.enabled); }
        if !s.active.is_empty() {
            all &= svc("restart", &s.active);
            all &= s.active.iter().all(|u| is_active(u));
        }
    } else if !s.active.is_empty() || !s.enabled.is_empty() { all = false; }
    all
}
// Require a responding local API even before pairing or cloud connectivity.
fn health_wait(p: &Paths, inject: bool) -> bool {
    #[cfg(all(test, windows))]
    if service_windows::mock_scheduler() { return true; }
    if inject && env::var("REPOSUITE_FAULT_INJECT").as_deref() == Ok("health") { return false; }
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let last = loop {
        let missing = if cloud_status(p).is_none() { "gateway /v1/cloud/status probe" }
            else if !p.relay.join("config/api.token").exists() { "relay api.token" }
            else if !p.relay.join("config/relay.json").exists() { "relay listenPort" }
            else if relay_probe(p).is_none() { "relay /v1/daemon probe" }
            else { return true; };
        if std::time::Instant::now() >= deadline { break missing; }
        std::thread::sleep(Duration::from_millis(500));
    };
    #[cfg(unix)]
    eprintln!("reposuite: health check timed out waiting for {last}; inspect service errors with: journalctl --user -u reposuited.service -n 50 --no-pager");
    #[cfg(windows)]
    eprintln!("reposuite: health check timed out waiting for {last}; inspect the supervisor and daemon errors");
    false
}
enum Activation { Setup, Update, Rollback }

fn apply_runtime(p: &Paths, version: &str, bin: &Path, action: Activation, fresh_stage: bool) {
    if !systemd_ok() { die("systemd --user unavailable — staged only, activation skipped"); }
    let snap = snapshot(p);
    let gated = !matches!(action, Activation::Rollback) && p.gateway.join("store/host.sqlite3")
        .try_exists().unwrap_or_else(|e| die(&format!("cannot inspect gateway store: {e}")));
    let id = std::process::id().to_string();
    let check = upgrade::private_paths(&id);
    let migration = std::cell::OnceCell::<upgrade::Migration>::new();
    let fail = |msg: &str| -> ! {
        eprintln!("reposuite: {msg} — restoring previous runtime");
        if let Some(m) = migration.get() {
            if !svc("stop", &OWNED_UNITS) || !owned_pids(p).is_empty() {
                die("RECOVERY FAILED — cannot establish quiescence");
            }
            let _ = fs::remove_dir_all(&check.root);
            m.recover().unwrap_or_else(|e| die(&format!("RECOVERY FAILED — gateway restore: {e}")));
        }
        if migration.get().is_some() {
            // A crash loop may have hit systemd's start limit.
            let _ = svc("reset-failed", &OWNED_UNITS);
        }
        if !restore(p, &snap) {
            die(&format!("RECOVERY FAILED — manual intervention required (previous: {})", snap.version.clone().unwrap_or_else(|| "none".into())));
        }
        if migration.get().is_some() && !snap.active.is_empty() && !health_wait(p, false) {
            die("RECOVERY FAILED — previous services did not become ready");
        }
        // Only a stage created by THIS invocation may be retired on failure.
        // A reused pre-existing version directory — proven or even currently
        // active — is never deleted as failed-stage cleanup.
        if retire_failed_stage(matches!(action, Activation::Update), fresh_stage) {
            fs::remove_dir_all(p.versions.join(version)).unwrap_or_else(|e| die(&format!("failed stage cleanup: {e}")));
        }
        ok(&format!("previous runtime restored{}", snap.version.as_ref().map(|v| format!(" ({v})")).unwrap_or_default()));
        std::process::exit(1)
    };
    if let Err(msg) = require_complete_target(bin) {
        // A runtime missing a required binary is not a runtime — explicit
        // refusal, never repair-by-substitution.
        fail(msg);
    }
    for old in OLD_UNITS {
        let path = p.units.join(old);
        if !path.exists() { continue; }
        if !svc("disable", &["--now", old]) { fail("cannot retire old user service"); }
        if fs::remove_file(path).is_err() { fail("cannot remove old unit"); }
    }
    if p.units.join(OWNED_UNITS[0]).exists() && !svc("stop", &OWNED_UNITS) {
        fail("cannot stop previous supervisor");
    }
    // Orphans from a previous partial install hold the socket/port and would
    // defeat the new units' bind — reap them before restart. Scoped strictly
    // to executables inside this installation's versioned tree.
    let orphans = owned_pids(p);
    if !orphans.is_empty() {
        kill_pids(&orphans);
        // Bounded failure path: any survivor would still hold the socket/port.
        if !owned_pids(p).is_empty() { fail("could not terminate orphan processes"); }
    }
    let mode = if gated { format!("supervise-check {id}") } else { "supervise".into() };
    if activate(p, version).is_err() { fail("activation error"); }
    if write_unit(p, bin, &mode).is_err() { fail("cannot write service configuration"); }
    if !cmd_ok("systemctl", &["--user", "daemon-reload"]) { fail("daemon-reload failed"); }
    // enable only installs symlinks — it does NOT start units. Restart them
    // (start if not running) so the NEW binaries actually execute, then
    // verify the supervisor is active before health polling.
    let units = OWNED_UNITS.map(|u| u.trim_end_matches(".service"));
    if !svc("enable", &units) { fail("service enable failed"); }
    if gated {
        if create_private_dir(&check.root).is_err() { fail("cannot isolate readiness check"); }
        mkdir700(&check.gateway);
        mkdir700(&check.relay);
        migration.get_or_init(|| upgrade::Migration::begin(p)
            .unwrap_or_else(|e| fail(&format!("snapshot inspection: {e}"))));
    }
    if !svc("restart", &units) { fail("service start failed"); }
    for u in units { if !is_active(u) { fail("service did not become active"); } }
    if env::var("REPOSUITE_FAULT_INJECT").as_deref() == Ok("start") { fail("injected service failure"); }
    if !health_wait(if gated { &check } else { p }, true) { fail("health verification failed"); }
    if gated {
        if env::var("REPOSUITE_FAULT_INJECT").as_deref() == Ok("before-admission") { fail("injected before admission"); }
        if !svc("stop", &units) || !owned_pids(p).is_empty() { fail("cannot stop readiness check"); }
        let _ = fs::remove_dir_all(&check.root);
        if write_unit(p, bin, "supervise").is_err() || !cmd_ok("systemctl", &["--user", "daemon-reload"]) {
            fail("cannot prepare admission");
        }
        // A start request may admit writes even if systemctl loses its reply.
        if !svc("start", &units) || !health_wait(p, false) {
            die("public start failed — automatic rollback disabled, inspect reposuited.service");
        }
    }
    // Reaching here means the runtime is live and verified — record it so
    // rollback can distinguish proven versions from interrupted stages.
    record_activation(bin, version);
}

// ---- protected invite input: /dev/tty with echo disabled, always restored ----
#[cfg(unix)]
struct EchoGuard { fd: i32, saved: libc::termios }
#[cfg(unix)]
impl Drop for EchoGuard {
    fn drop(&mut self) { unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, &self.saved); } }
}
#[cfg(unix)]
fn read_hidden(prompt: &str, stdin: bool) -> Result<String, String> {
    use std::io::BufRead;
    let f = if stdin { None } else {
        Some(fs::OpenOptions::new().read(true).open("/dev/tty")
            .map_err(|e| format!("cannot open /dev/tty ({e})"))?)
    };
    let fd = f.as_ref().map(AsRawFd::as_raw_fd).unwrap_or(0);
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    // FAIL CLOSED: if the terminal's echo state cannot be read or disabled,
    // refuse to read the invite rather than typing a secret in cleartext.
    if unsafe { libc::tcgetattr(fd, &mut saved) } != 0 {
        return Err("cannot read terminal attributes — refusing to read the invite".into());
    }
    let mut raw = saved;
    raw.c_lflag &= !(libc::ECHO);
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
        return Err("cannot disable terminal echo — refusing to read the invite".into());
    }
    let guard = EchoGuard { fd, saved };
    eprint!("{prompt}");
    let mut line = String::new();
    let r = match &f {
        Some(f) => std::io::BufReader::new(f).read_line(&mut line),
        None => std::io::stdin().lock().read_line(&mut line),
    };
    drop(guard);
    eprintln!();
    match r {
        Ok(_) => Ok(line.trim().to_string()),
        Err(e) => Err(format!("terminal read failed ({e})")),
    }
}
#[cfg(windows)]
fn read_hidden(prompt: &str, stdin: bool) -> Result<String, String> {
    use std::io::BufRead;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::{GetConsoleMode, SetConsoleMode, ENABLE_ECHO_INPUT};

    struct EchoGuard { handle: windows_sys::Win32::Foundation::HANDLE, saved: u32 }
    impl Drop for EchoGuard {
        fn drop(&mut self) { unsafe { SetConsoleMode(self.handle, self.saved); } }
    }
    let console = if stdin { None } else {
        Some(fs::OpenOptions::new().read(true).write(true).open("CONIN$")
            .map_err(|e| format!("cannot open console ({e})"))?)
    };
    let input = std::io::stdin();
    let handle = console.as_ref().map(AsRawHandle::as_raw_handle)
        .unwrap_or_else(|| input.as_raw_handle());
    let mut saved = 0;
    if unsafe { GetConsoleMode(handle, &mut saved) } == 0 {
        return Err("cannot read terminal attributes — refusing to read the invite".into());
    }
    if unsafe { SetConsoleMode(handle, saved & !ENABLE_ECHO_INPUT) } == 0 {
        return Err("cannot disable terminal echo — refusing to read the invite".into());
    }
    let guard = EchoGuard { handle, saved };
    eprint!("{prompt}");
    let mut line = String::new();
    let result = match &console {
        Some(f) => std::io::BufReader::new(f).read_line(&mut line),
        None => input.lock().read_line(&mut line),
    };
    drop(guard);
    eprintln!();
    result.map(|_| line.trim().to_string()).map_err(|e| format!("terminal read failed ({e})"))
}
fn read_invite(value: Option<&str>) -> String {
    #[cfg(unix)]
    let stdin_tty = unsafe { libc::isatty(0) } == 1;
    #[cfg(windows)]
    let stdin_tty = std::io::stdin().is_terminal();
    let invite = if let Some(value) = value.filter(|v| *v != "-") {
        value.trim().to_string()
    } else if stdin_tty {
        match read_hidden("invite (inv_<id>.<secret>): ", value == Some("-")) {
            Ok(v) => v,
            Err(e) => die(&e),
        }
    } else {
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).unwrap_or_else(|_| die("cannot read invite from stdin"));
        s.trim().to_string()
    };
    let valid = invite.starts_with("inv_") && invite.contains('.')
        && invite.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !valid { die("malformed invite"); }
    invite
}

#[cfg(unix)]
fn cmd_setup(p: &Paths, quiet: bool) {
    let _mutation = lock_mutations(p);
    let b = pkg_bin_dir().unwrap_or_else(|| die("native binaries not found — is the platform package installed?"));
    if is_active("reposuited") || (p.units.join(OLD_UNITS[1]).exists() && is_active("reposuite-relay")) {
        let sessions = running_sessions(p);
        if sessions > 0 { die(&format!("{sessions} agent session(s) running — deferring setup")); }
        if sessions < 0 { die("Relay state unknown — deferring setup (fail closed)"); }
    }
    mkdir700(&p.root);
    migrate_legacy(p);
    let vdir = p.versions.join(VERSION).join("bin");
    // Custody precedes mutation: an aliased or redirected version directory
    // is refused before any mkdir, invalidation or binary write.
    pre_mutation_custody(p, &p.versions.join(VERSION), VERSION);
    mkdir700(&vdir);
    // In-place byte replacement invalidates activation proof and records
    // pending-stage evidence BEFORE the first mutation — if either cannot
    // be recorded, mutation is refused; an interruption can never leave
    // stale proof over mutated bytes.
    invalidate_for_mutation(&p.versions.join(VERSION));
    for f in OWNED_BINS { stage(&b.join(f), &vdir, f).unwrap_or_else(|e| die(&format!("copy {f}: {e}"))); }
    stage(&env::current_exe().unwrap(), &vdir, "reposuite").unwrap_or_else(|e| die(&e.to_string()));
    mkdir700(&p.gateway); mkdir700(&p.relay);
    mkdir700(&p.gateway.join("store"));   // SQLite store root (strict whitelist)
    mkdir700(&p.gateway.join("cloud"));   // durable cloud identity/creds
    if let Some(parent) = p.socket.parent() { mkdir700(parent); }
    check_ancestors(&p.gateway.join("store"));
    check_ancestors(p.socket.parent().unwrap());
    // The same full admission gate as update handoff — a successful copy
    // is not proof: the staged tree must be complete, exactly placed and
    // byte-identical to this package before any service transition.
    if !admit_version_tree(p, &p.versions.join(VERSION), VERSION) || !stage_reuse_ok(&p.versions.join(VERSION), &b) {
        die("staged runtime failed pre-activation verification");
    }
    apply_runtime(p, VERSION, &vdir, Activation::Setup, false);
    if quiet { return; }
    ok(&format!("setup complete (v{VERSION})"));
    let stdin = std::io::stdin();
    if stdin.is_terminal() && std::io::stdout().is_terminal() && binding(p) != Binding::Durable {
        print!("Do you want to pair your Gateway now? [Y/n] ");
        let mut answer = String::new();
        if std::io::stdout().flush().is_ok() && matches!(stdin.read_line(&mut answer), Ok(n) if n > 0)
            && matches!(answer.trim().to_ascii_lowercase().as_str(), "" | "y" | "yes") {
            cmd_pair(p, &PairOptions::default());
        }
    }
}

#[cfg(windows)]
fn cmd_setup(p: &Paths, quiet: bool) {
    let exe = env::current_exe().unwrap_or_else(|e| die(&e.to_string()));
    let bin = pkg_bin_dir().unwrap_or_else(|| die("native binaries not found — is the platform package installed?"));
    // Admission and mutation both inside the guard: the service-existence
    // decision cannot go stale behind a cooperating lifecycle operation.
    let _mutation = lock_mutations(p);
    if service_windows::exists().unwrap_or_else(|e| die(&format!("cannot query scheduled task: {e}"))) { die("service already installed; uninstall it before setting up again"); }
    let vdir = p.versions.join(VERSION).join("bin");
    pre_mutation_custody(p, &p.versions.join(VERSION), VERSION);
    mkdir700(&vdir);
    invalidate_for_mutation(&p.versions.join(VERSION));
    for name in OWNED_BINS {
        let file = format!("{name}.exe");
        stage(&bin.join(&file), &vdir, &file).unwrap_or_else(|e| die(&format!("copy {file}: {e}")));
    }
    stage(&exe, &vdir, "reposuite.exe").unwrap_or_else(|e| die(&format!("copy reposuite.exe: {e}")));
    for dir in [&p.gateway, &p.gateway.join("cloud")] { mkdir700(dir); }
    mkdir_gateway(&p.gateway.join("store"));
    mkdir_gateway(p.socket.parent().unwrap());
    service_windows::write_config(p).unwrap_or_else(|e| die(&format!("cannot write gateway configuration: {e}")));
    // The same full admission gate as update handoff — copy success is not
    // proof of a complete, exactly placed, byte-identical runtime.
    if !admit_version_tree(p, &p.versions.join(VERSION), VERSION) || !stage_reuse_ok(&p.versions.join(VERSION), &bin) {
        die("staged runtime failed pre-activation verification");
    }
    apply_windows_runtime(p, VERSION, &vdir, false);
    if !quiet { ok(&format!("setup complete (v{VERSION})")); }
}

#[cfg(windows)]
fn apply_windows_runtime(p: &Paths, version: &str, bin: &Path, rollback: bool) {
    use std::cell::Cell;
    let previous = current_version(p);
    let had_task = service_windows::exists().unwrap_or_else(|e| die(&format!("cannot query scheduled task: {e}")));
    let was_active = service_windows::active(p);
    let old = service_windows::current_name().unwrap_or_else(|e| die(&format!("cannot identify previous task: {e}")));
    if had_task && previous.as_ref().is_none_or(|v| !p.versions.join(v).join("bin/reposuite.exe").is_file()) {
        die("cannot determine previous service executable");
    }
    let exe = bin.join("reposuite.exe");
    if !exe.is_file() { die("target service executable is missing"); }
    let gated = !rollback && p.gateway.join("store/host.sqlite3").try_exists()
        .unwrap_or_else(|e| die(&format!("cannot inspect gateway store: {e}")));
    // Register both tasks before stopping the old task. Neither uses /F.
    let (candidate, mode, check_task) = service_windows::stage_before_stop(
        gated, had_task,
        || service_windows::prepare(&exe, "supervise"),
        |mode| service_windows::prepare_mode(&exe, &format!("supervise-check {}", std::process::id()), mode),
        || service_windows::stop_named(&old, p), service_windows::remove_named,
    ).unwrap_or_else(|e| {
        let restart = if was_active { service_windows::start_named(&old, p) } else { Ok(()) };
        die(&format!("{e}; previous service restart: {restart:?}"));
    });
    let migration = if gated {
        match upgrade::Migration::begin(p) {
            Ok(m) => Some(m),
            Err(e) => {
                let cleanup = service_windows::remove_named(&candidate);
                let check_cleanup = check_task.as_ref().map(|t| service_windows::remove_named(t));
                let restart = if was_active { service_windows::start_named(&old, p) } else { Ok(()) };
                die(&format!("snapshot inspection: {e}; previous task retained; restart: {restart:?}; candidate cleanup: {cleanup:?}; readiness cleanup: {check_cleanup:?}"));
            }
        }
    } else { None };
    let check = upgrade::private_paths(&std::process::id().to_string());
    let check_removed = Cell::new(false);
    let version_written = Cell::new(false);
    let fail = |reason: &str| -> ! {
        service_windows::cleanup_candidates(&candidate,
            if check_removed.get() { None } else { check_task.as_deref() },
            service_windows::active(&check), service_windows::active(p),
            |name, private| service_windows::stop_named(name, if private { &check } else { p }),
            service_windows::remove_named,
        ).unwrap_or_else(|e| die(&format!("RECOVERY FAILED - {reason}; cannot clean staged tasks: {e}; previous task retained")));
        if let Some(m) = &migration { m.recover().unwrap_or_else(|e| die(&format!("RECOVERY FAILED - gateway restore: {e}; previous task retained"))); }
        let _ = fs::remove_dir_all(&check.root);
        if version_written.get() {
            let path = p.root.join("current-version");
            if let Some(v) = &previous { fs::write(path, v).unwrap_or_else(|e| die(&format!("RECOVERY FAILED - cannot restore activation: {e}"))); }
            else if let Err(e) = fs::remove_file(path) { if e.kind() != std::io::ErrorKind::NotFound { die(&format!("RECOVERY FAILED - cannot clear activation: {e}")); } }
        }
        if was_active {
            service_windows::start_named(&old, p).unwrap_or_else(|e| die(&format!("RECOVERY FAILED - cannot restart previous service: {e}; previous task retained")));
            if !health_wait(p, false) { die("RECOVERY FAILED - previous service did not become ready; previous task retained"); }
        }
        die(&format!("{reason} - previous task retained{}", if was_active { " and restarted" } else { "" }));
    };
    if gated {
        if let Err(e) = service_windows::create_gateway_directory(&check.root) { fail(&format!("cannot isolate readiness check: {e}")); }
        if let Err(e) = create_private_dir(&check.gateway) { fail(&format!("cannot create readiness gateway directory: {e}")); }
        if let Err(e) = create_private_dir(&check.relay) { fail(&format!("cannot create readiness relay directory: {e}")); }
        let t = check_task.as_ref().unwrap();
        if let Err(e) = service_windows::start_named(t, &check) { fail(&format!("cannot start readiness check: {e}")); }
        if !health_wait(&check, true) { fail("readiness check failed"); }
        if let Err(e) = service_windows::stop_named(t, &check) { fail(&format!("cannot stop readiness check: {e}")); }
        if let Err(e) = service_windows::remove_named(t) { fail(&format!("cannot remove readiness task: {e}")); }
        check_removed.set(true);
        let _ = fs::remove_dir_all(&check.root);
    }
    // Public admission can migrate the store; it is not safe to undo it after admission.
    if let Err(e) = service_windows::start_named(&candidate, p) {
        if gated { die(&format!("public start failed: {e}; previous task retained; automatic store rollback disabled; candidate task: {candidate}")); }
        fail(&format!("cannot start service: {e}"));
    }
    if !health_wait(p, !gated) {
        if gated { die(&format!("public health check failed; previous task retained; automatic store rollback disabled; candidate task: {candidate}")); }
        fail("service health verification failed");
    }
    if let Err(e) = service_windows::publish(&candidate, &exe, mode) {
        if gated { die(&format!("cannot enable candidate trigger: {e}; previous task retained; automatic store rollback disabled; candidate task: {candidate}")); }
        fail(&format!("cannot enable candidate trigger: {e}"));
    }
    version_written.set(true);
    if let Err(e) = fs::write(p.root.join("current-version"), version) {
        if gated { die(&format!("cannot record activation: {e}; previous task retained; automatic store rollback disabled; candidate task: {candidate}")); }
        fail(&format!("cannot record activation: {e}"));
    }
    if let Err(e) = service_windows::commit(&candidate) {
        if gated { die(&format!("cannot activate service task: {e}; previous task retained; automatic store rollback disabled; candidate task: {candidate}")); }
        fail(&format!("cannot activate service task: {e}"));
    }
    if had_task {
        if let Err(e) = service_windows::remove_named(&old) {
            die(&format!("new service is active, but previous task {old} could not be removed: {e}; remove it to avoid duplicate starts"));
        }
    }
    // Runtime is live and the task committed — record the proven activation.
    record_activation(bin, version);
}

fn cloud_endpoint(p: &Paths) -> String {
    env::var("REPOSUITE_CLOUD_WSS").or_else(|_| env::var("RSC_WS_URL")).ok()
        .or_else(|| fs::read_to_string(&p.env_file).ok()?.lines()
            .find_map(|line| line.strip_prefix("REPOSUITE_CLOUD_WSS=").map(str::to_owned)))
        .unwrap_or_default()
}

#[derive(PartialEq)]
enum Binding { Missing, Pending, Durable }

fn binding(p: &Paths) -> Binding {
    let state = fs::read_to_string(p.gateway.join("cloud/gateway.json")).ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).unwrap_or_default();
    let field = |k: &str| state[k].as_str().unwrap_or("");
    if !field("gateway").is_empty() && !field("credential").is_empty() {
        Binding::Durable
    // An invite remains pending even after the configured endpoint changes.
    // The gateway still owns that attempt and must reconcile it before retry.
    } else if !field("pending_invite").is_empty() {
        Binding::Pending
    } else {
        Binding::Missing
    }
}

fn attempt_path(p: &Paths) -> PathBuf { p.gateway.join("cloud/cli-pair-attempt.json") }

#[cfg(unix)]
fn attempt_lock(p: &Paths) -> std::io::Result<fs::File> {
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).mode(0o600)
        .custom_flags(libc::O_NOFOLLOW).open(p.gateway.join("cloud/cli-pair-attempt.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 { return Err(std::io::Error::last_os_error()); }
    Ok(lock)
}

#[cfg(windows)]
fn attempt_lock(p: &Paths) -> std::io::Result<fs::File> {
    let path = p.gateway.join("cloud/cli-pair-attempt.lock");
    windows::reject_symlink(&path)?;
    let file = fs::OpenOptions::new().read(true).write(true).create(true).open(path)?;
    windows::lock_file(&file, false)?;
    Ok(file)
}

fn save_pair_attempt(p: &Paths, id: &str, expires_in: u64) -> std::io::Result<()> {
    let _lock = attempt_lock(p)?;
    let raw = fs::read(p.gateway.join("cloud/gateway.json"))?;
    let state: serde_json::Value = serde_json::from_slice(&raw)?;
    if state["pair_id"] != id || state["pair_secret"].as_str().unwrap_or("").is_empty()
        || state["pair_server"] != cloud_endpoint(p) {
        return Err(std::io::Error::other("pairing attempt state is not durable"));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(std::io::Error::other)?.as_secs();
    let raw = serde_json::to_vec(&serde_json::json!({"pair_id":state["pair_id"], "pair_secret":state["pair_secret"], "initiation_id":state["initiation_id"], "pair_server":state["pair_server"], "deadline_unix":now.saturating_add(expires_in)}))?;
    let path = attempt_path(p);
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)] options.mode(0o600);
    let mut file = options.open(&tmp)?;
    let result = (|| {
        file.write_all(&raw)?;
        file.sync_all()?;
        #[cfg(windows)]
        drop(file);
        #[cfg(windows)]
        // The file is flushed and write-through is requested; without directory fsync, rename durability still depends on the filesystem and hardware.
        swap_windows::move_file(&tmp, &path)?;
        #[cfg(unix)]
        fs::rename(&tmp, &path)?;
        #[cfg(unix)]
        fs::File::open(path.parent().unwrap())?.sync_all()?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&tmp); }
    result
}

fn cancel_saved_attempt(p: &Paths, reset: bool) -> Result<(), String> {
    let _lock = attempt_lock(p).map_err(|_| "cannot lock pairing attempt")?;
    if reset {
        // Reset is an explicit owner request to abandon whichever attempt is
        // current, even if the receipt is stale or cannot be parsed. Keep the
        // receipt until the gateway confirms its durable reset.
        cloud_pair_reset(p, None)?;
        match fs::remove_file(attempt_path(p)) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err("cannot remove saved pairing attempt; retry reset before pairing".into()),
        }
        return Ok(());
    }
    let saved = match fs::read(attempt_path(p)) {
        Ok(b) => Some(serde_json::from_slice::<serde_json::Value>(&b).map_err(|_| "saved pairing attempt is invalid")?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err("cannot read saved pairing attempt".into()),
    };
    let id = saved.as_ref().and_then(|v| v["pair_id"].as_str());
    if saved.is_some() && id.is_none_or(str::is_empty) { return Err("saved pairing attempt is invalid".into()); }
    cloud_pair_cancel(p, id)?;
    if id.is_some() { fs::remove_file(attempt_path(p)).map_err(|_| "cannot remove saved pairing attempt")?; }
    Ok(())
}

fn resume_pairing(p: &Paths, claimed: bool) {
    let path = attempt_path(p);
    if path.exists() {
        let state: serde_json::Value = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| die("saved pairing attempt is invalid"));
        let id = state["pair_id"].as_str().filter(|s| !s.is_empty()).unwrap_or_else(|| die("saved pairing attempt is invalid"));
        if state["pair_secret"].as_str().unwrap_or("").is_empty() || state["pair_server"] != cloud_endpoint(p) {
            die("saved pairing attempt is invalid");
        }
        let deadline = state["deadline_unix"].as_u64().unwrap_or_else(|| die("saved pairing attempt is invalid"));
        println!("reposuite: saved invite found — checking the original pairing attempt");
        let start = Instant::now();
        let mut authorized_at: Option<Instant> = None;
        loop {
            if let Some(s) = cloud_pair_status(p, Some(id)).unwrap_or_else(|e| die(&e)) {
                match s["status"].as_str().unwrap_or("") {
                    "claimed" if binding(p) == Binding::Durable => std::process::exit(wait_paired_online(p)),
                    "authorized" => { authorized_at.get_or_insert_with(Instant::now); }
                    "expired" | "denied" | "cancelled" => die("saved pairing attempt is no longer active"),
                    _ => {}
                }
            }
            if start.elapsed() >= Duration::from_secs(600) || authorized_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(15)) {
                die("saved pairing attempt is still pending — check Control");
            }
            if authorized_at.is_none() && SystemTime::now().duration_since(UNIX_EPOCH).map_or(true, |t| t.as_secs() >= deadline) {
                die("saved pairing attempt expired — check Control");
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    match binding(p) {
        Binding::Missing if claimed => die("pairing recovery required: invite already claimed but no local invite or credentials found. Check registration in Control, then run 'reposuite pair --cancel' before retrying"),
        Binding::Missing => return,
        Binding::Pending | Binding::Durable => die("pairing attempt cannot be verified after restart; check Control before proceeding"),
    }
}

#[derive(Default, PartialEq)]
struct PairOptions { label: Option<String>, key: Option<String>, initiate: Option<String> }

impl std::fmt::Debug for PairOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairOptions").field("label", &self.label).field("key", &self.key)
            .field("initiate", &self.initiate.as_ref().map(|_| "[redacted]")).finish()
    }
}

fn parse_pair_options(args: &[&str]) -> Result<PairOptions, String> {
    let mut opts = PairOptions::default();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i];
        let value = args.get(i + 1).ok_or("pair option requires a value")?.trim();
        match flag {
            "--initiate" if opts.initiate.is_none() => {
                if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                    return Err("invalid initiation token".into());
                }
                opts.initiate = Some(value.to_owned());
            }
            "--label" if opts.label.is_none() => {
                if value.is_empty() || value.len() > 32 || value.chars().any(char::is_control) {
                    return Err("label must be printable and at most 32 bytes".into());
                }
                opts.label = Some(value.to_string());
            }
            "--key" if opts.key.is_none() => {
                let key = value.to_ascii_uppercase();
                let bytes = key.as_bytes();
                if !(3..=12).contains(&bytes.len()) || !bytes[0].is_ascii_alphanumeric()
                    || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
                    || !bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'-') {
                    return Err("key must be 3–12 ASCII letters or digits with interior hyphens".into());
                }
                opts.key = Some(key);
            }
            _ => return Err("unknown or duplicate pair option".into()),
        }
        i += 2;
    }
    if opts.key.is_none() {
        if let Some(label) = &opts.label {
            let key: String = label.to_ascii_uppercase().chars().filter(char::is_ascii_alphanumeric).take(4).collect();
            if key.len() >= 3 { opts.key = Some(key); }
        }
    }
    Ok(opts)
}

fn cloud_pair_begin(p: &Paths, opts: &PairOptions) -> Result<serde_json::Value, String> {
    let mut body = serde_json::Map::new();
    if let Some(label) = &opts.label { body.insert("suggested_label".into(), label.clone().into()); }
    if let Some(key) = &opts.key { body.insert("suggested_key".into(), key.clone().into()); }
    if let Some(token) = &opts.initiate { body.insert("initiation_token".into(), token.clone().into()); }
    let payload = serde_json::Value::Object(body).to_string();
    pair_post(p, "/v1/cloud/pair-begin", &payload)
}

fn pair_error(status: u16, response: &serde_json::Value) -> String {
    let code = response["error"]["code"].as_str().unwrap_or("");
    let guidance = match code {
        "pair_recovery_required" => "Binding uncertain. Check registration in Control, then run 'reposuite pair --cancel'; if it cannot resolve the attempt, use 'reposuite pair --reset'.",
        "pair_registration_consumed" => "Control consumed the invite. Restore the original gateway credentials or contact support to reconcile the registration.",
        "pair_check_control" => "The registration outcome is uncertain. Retry cancellation or run 'reposuite pair --reset' to abandon the local attempt.",
        "pair_rejected" => "Invite rejected. Start again with 'reposuite pair'.",
        "pair_connecting" => "Gateway offline or saving credentials. Check 'reposuite status' and retry later.",
        "pair_none" => "No pairing in progress.",
        "pair_in_progress" => "Pairing already in progress. Finish it or run 'reposuite pair --cancel'.",
        "pair_attempt_stale" => "Pairing attempt is no longer current; the saved attempt is stale.",
        "pair_initiation_transport" => "Pairing transport refused.",
        _ => return format!("gateway HTTP {status}: pairing request failed"),
    };
    format!("{code}: {guidance}")
}

fn pair_post(p: &Paths, route: &str, body: &str) -> Result<serde_json::Value, String> {
    let (status, raw) = http_unix(&p.socket, "POST", route, Some(body))
        .ok_or("gateway socket unavailable")?;
    parse_pair_response(status, &raw)
}

fn parse_pair_response(status: u16, raw: &str) -> Result<serde_json::Value, String> {
    let response = serde_json::from_str(raw).map_err(|_| format!("invalid gateway response (HTTP {status})"))?;
    if status != 200 { return Err(pair_error(status, &response)); }
    Ok(response)
}

fn cloud_pair_status(p: &Paths, attempt: Option<&str>) -> Result<Option<serde_json::Value>, String> {
    // Retry transient transport and server failures, never a recovery conflict.
    let body = attempt.map(|id| serde_json::json!({"pair_id":id}).to_string()).unwrap_or_else(|| "{}".into());
    let Some((status, raw)) = http_unix(&p.socket, "POST", "/v1/cloud/pair-status", Some(&body)) else {
        return Ok(None);
    };
    if status >= 500 || status == 429 { return Ok(None); }
    if status == 409 {
        let response: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|_| "invalid gateway response (HTTP 409)")?;
        if response["error"]["code"] == "pair_connecting" { return Ok(None); }
        return Err(pair_error(status, &response));
    }
    parse_pair_response(status, &raw).map(Some)
}

fn cloud_pair_cancel(p: &Paths, attempt: Option<&str>) -> Result<(), String> {
    let body = attempt.map(|id| serde_json::json!({"pair_id":id}).to_string()).unwrap_or_else(|| "{}".into());
    let response = pair_post(p, "/v1/cloud/pair-cancel", &body)?;
    if response["ok"] != true { return Err("gateway did not confirm cancellation".into()); }
    Ok(())
}

fn cloud_pair_reset(p: &Paths, attempt: Option<&str>) -> Result<(), String> {
    let body = attempt.map(|id| serde_json::json!({"pair_id":id}).to_string()).unwrap_or_else(|| "{}".into());
    let response = pair_post(p, "/v1/cloud/pair-reset", &body)?;
    if response["ok"] != true { return Err("gateway did not confirm reset".into()); }
    Ok(())
}

fn abort_pairing(p: &Paths, reason: &str, attempt: Option<&str>) -> ! {
    if let Err(e) = cloud_pair_cancel(p, attempt) { die(&format!("{reason}. Cancellation failed: {e}")); }
    die(reason)
}

fn open_browser(url: &str) {
    // best-effort launcher; failure is non-fatal (headless boxes approve
    // from any other device using the printed code). Only http(s) URLs —
    // never hand a server-provided string to a shell-open primitive blindly.
    if !(url.starts_with("https://") || url.starts_with("http://")) { return; }
    for (cmd, args) in [("xdg-open", vec![url]), ("wslview", vec![url]), ("open", vec![url])] {
        if have(cmd) {
            let _ = Command::new(cmd).args(&args).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
            return;
        }
    }
}

// Returns the process exit code: 0 = paired AND cloud-online confirmed;
// 2 = durable identity claimed but connectivity not yet observed (pairing
// itself succeeded — not a failure, but NOT full success either).
fn wait_paired_online(p: &Paths) -> i32 {
    for _ in 0..30 {
        if binding(p) == Binding::Durable { break; }
        std::thread::sleep(Duration::from_millis(500));
    }
    if binding(p) != Binding::Durable {
        // Hello can fail after the gateway accepted an invite, including on restart.
        if let Err(e) = cloud_pair_status(p, None) { die(&e); }
        die("gateway hello has not established durable credentials — check 'reposuite status'");
    }
    ok("durably paired — checking authenticated cloud connectivity");
    for _ in 0..20 {
        if let Some(s) = cloud_status(p) {
            if s["paired"] == true && s["online"] == true {
                ok("cloud ONLINE (authenticated WSS)");
                return 0;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    eprintln!("reposuite: paired but cloud connectivity not yet confirmed —");
    eprintln!("reposuite: durable gateway identity is saved; check: reposuite status / reposuite doctor");
    2
}

fn valid_pair_url(raw: &str, endpoint: &str, id: &str) -> bool {
    let (Ok(link), Ok(server)) = (url::Url::parse(raw), url::Url::parse(endpoint)) else { return false; };
    let mut ids = link.query_pairs().filter(|(k, _)| k == "r");
    server.scheme() == "wss" && link.scheme() == "https" && raw.starts_with("https://")
        && !raw.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\')
        && link.username().is_empty() && link.password().is_none()
        && link.host() == server.host() && link.port_or_known_default() == server.port_or_known_default()
        && link.path() == "/pair" && link.fragment().is_none()
        && ids.next().is_some_and(|(_, value)| value == id) && ids.next().is_none()
}

fn pair_instructions<'a>(begin: &'a serde_json::Value, endpoint: &str) -> Result<(&'a str, &'a str, Option<u64>), &'static str> {
    let required = |field: &str| begin.get(field).and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
    let url = required("verification_url_complete")
        .ok_or("incomplete server response: missing verification_url_complete")?;
    let code = required("user_code").ok_or("incomplete server response: missing user_code")?;
    let id = required("pair_id").ok_or("incomplete server response: missing pair_id")?;
    if !valid_pair_url(url, endpoint, id) { return Err("invalid pairing URL for configured Control or pair_id"); }
    Ok((url, code, begin.get("expires_in").and_then(|v| v.as_u64())))
}

static PAIR_INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn interrupt_pair(_: libc::c_int) {
    PAIR_INTERRUPTED.store(true, Ordering::Relaxed);
}

fn cmd_pair(p: &Paths, opts: &PairOptions) {
    if opts.initiate.is_some() {
        let saved_attempt = match fs::symlink_metadata(attempt_path(p)) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => die("cannot inspect saved pairing attempt"),
        };
        if saved_attempt || binding(p) != Binding::Missing {
            die("cannot start initiation: gateway already paired or pairing in progress");
        }
    } else {
        resume_pairing(p, false);
    }
    // Browser device-authorization flow (ADR-PAIR-001): the gateway daemon
    // owns the device_secret. The app initiation token is provided in argv.
    // Only set a flag in the signal handler. Cancel over the socket in normal code.
    #[cfg(unix)]
    let previous = unsafe { libc::signal(libc::SIGINT, interrupt_pair as *const () as libc::sighandler_t) };
    #[cfg(unix)]
    if previous == libc::SIG_ERR { die("cannot install pairing interrupt handler"); }
    #[cfg(windows)]
    if !windows::install_pair_handler() { die("cannot install pairing interrupt handler"); }
    let begin = match cloud_pair_begin(p, opts) {
        Ok(v) => v,
        Err(e) => die(&format!("cannot start browser pairing: {e}")),
    };
    let attempt = Some(begin.get("pair_id").and_then(|v| v.as_str()).filter(|v| !v.is_empty()).unwrap_or_else(|| die("incomplete server response: missing pair_id")));
    if save_pair_attempt(p, attempt.unwrap(), begin["expires_in"].as_u64().unwrap_or(600)).is_err() { abort_pairing(p, "cannot save pairing attempt", attempt); }
    let expiry = if opts.initiate.is_some() {
        let expiry = begin.get("expires_in").and_then(|v| v.as_u64()).filter(|v| *v > 0)
            .unwrap_or_else(|| abort_pairing(p, "incomplete server response: missing expires_in", attempt));
        println!("reposuite: approve the new pairing request in the App (Ctrl-C to abort)...");
        Some(expiry)
    } else {
        let (url, code, expiry) = pair_instructions(&begin, &cloud_endpoint(p)).unwrap_or_else(|msg| {
            abort_pairing(p, msg, attempt)
        });
        println!("reposuite: open {url}");
        println!("reposuite: enter the required code {code} on the pairing page");
        match expiry {
            Some(seconds) => println!("reposuite: expires in {seconds} seconds"),
            None => println!("reposuite: expiry unavailable from gateway"),
        }
        if !PAIR_INTERRUPTED.load(Ordering::Relaxed) { open_browser(url); }
        println!("reposuite: approve in the browser to finish pairing (Ctrl-C to abort)...");
        expiry
    };
    let start = Instant::now();
    let timeout = Duration::from_secs(expiry.unwrap_or(600));
    let mut authorized_at: Option<Instant> = None;
    loop {
        if PAIR_INTERRUPTED.load(Ordering::Relaxed) { abort_pairing(p, "pairing interrupted", attempt); }
        let checked_after_deadline = start.elapsed() >= timeout;
        if let Some(s) = cloud_pair_status(p, attempt).unwrap_or_else(|e| die(&e)) {
            match s.get("status").and_then(|v| v.as_str()).unwrap_or("unknown") {
                "claimed" => {
                    if binding(p) != Binding::Durable { die("pairing recovery required: no durable credentials found"); }
                    #[cfg(unix)]
                    unsafe { libc::signal(libc::SIGINT, previous); }
                    std::process::exit(wait_paired_online(p));
                }
                "approved" | "authorized" => { authorized_at.get_or_insert_with(Instant::now); },
                "cancelled" => die("pairing cancelled"),
                "denied" => die("pairing denied"),
                "expired" => die("pairing request expired — run 'reposuite pair' again"),
                _ => {}
            }
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            if authorized_at.is_none() {
                if !checked_after_deadline { continue; }
                abort_pairing(p, "pairing timed out", attempt);
            }
        }
        if authorized_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(15)) {
            die("gateway hello is still pending — check 'reposuite status'");
        }
        let remaining = timeout.saturating_sub(elapsed);
        let delay = if remaining.is_zero() { Duration::from_millis(500) } else { remaining.min(Duration::from_millis(500)) };
        std::thread::sleep(delay);
    }
}

fn cmd_pair_manual(p: &Paths, value: Option<&str>) {
    resume_pairing(p, false);
    let invite = read_invite(value);
    match cloud_pair(p, &invite) {
        Ok(_) => ok("invite accepted — waiting for the cloud handshake"),
        Err(e) => die(&format!("pairing failed: {e}")),
    }
    std::process::exit(wait_paired_online(p));
}

fn cmd_doctor(p: &Paths) -> i32 {
    let mut fail = 0;
    let mut chk = |name: &str, v: bool| { println!(" {} {name}", if v { " ok " } else { "FAIL" }); if !v { fail = 1; } };
    println!("reposuite doctor  (v{VERSION})");
    println!(" pre-pair:");
    #[cfg(unix)]
    chk("linux platform", cfg!(target_os = "linux"));
    #[cfg(windows)]
    chk("windows platform", true);
    chk("native binaries", pkg_bin_dir().is_some() || installed_bin_dir(p).is_some());
    chk("provider cli (any)", have("codex") || have("devin") || have("opencode"));
    #[cfg(unix)]
    chk("systemd --user", systemd_ok());
    #[cfg(windows)]
    match service_windows::exists() {
        Ok(installed) => chk("scheduled task installed", installed),
        Err(e) => { chk("scheduled task installed", false); println!("  info: scheduled task query failed: {e}"); }
    }
    #[cfg(windows)]
    match service_windows::mode() {
        Ok(service_windows::Mode::Boot) => println!("  info: service mode: boot (unattended)"),
        Ok(service_windows::Mode::Logon) => println!("  info: service mode: logon"),
        Err(e) => println!("  info: service mode unavailable: {e}"),
    }
    println!(" services:");
    chk("reposuited active", is_active("reposuited"));
    chk("relay API reachable", relay_probe(p).is_some());
    let tok = p.relay.join("config/api.token");
    #[cfg(unix)]
    chk("relay api.token 0600", tok.exists() && fs::metadata(&tok).map(|m| m.permissions().mode() & 0o777 == 0o600).unwrap_or(false));
    #[cfg(windows)]
    chk("relay api.token exists", tok.is_file());
    println!(" cloud:");
    match cloud_status(p) {
        None => chk("gateway cloud status reachable", false),
        Some(cs) => {
            let b = |k: &str| cs.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
            chk("cloud transport enabled", b("enabled"));
            chk("gateway paired (durable identity)", b("paired"));
            if b("paired") { chk("cloud ONLINE (authenticated WSS)", b("online")); }
            if cs.get("last_error").and_then(|v| v.as_str()).is_some_and(|e| !e.is_empty()) {
                println!("  info: cloud reported an error (details withheld)");
            }
        }
    }
    fail
}

fn cmd_status(p: &Paths) {
    for u in OWNED_UNITS {
        let n = u.trim_end_matches(".service");
        println!("{:<24} {}", n, if is_active(n) { "active" } else { "inactive" });
    }
    let cs = cloud_status(p);
    println!("gateway API:            {}", if cs.is_some() { "reachable" } else { "unreachable" });
    println!("relay API:              {}", if relay_probe(p).is_some() { "reachable" } else { "unreachable" });
    let durable = binding(p) == Binding::Durable;
    let online = match cs.as_ref().and_then(|c| c["online"].as_bool()) {
        Some(true) => "yes", Some(false) => "no", None => "unknown",
    };
    let key = cs.as_ref().and_then(|c| c.get("gateway_key")).and_then(|v| v.as_str());
    println!("durably paired:         {}", if durable { "yes" } else { "no" });
    println!("cloud online:           {}{}", online, key.map(|k| format!("  ({k})")).unwrap_or_default());
    println!("activated version:      {}", current_version(p).unwrap_or_else(|| "none".into()));
}

#[cfg(unix)]
fn service_op(verb: &str) {
    if !systemd_ok() { die("systemd --user unavailable"); }
    let units: Vec<&str> = OWNED_UNITS.iter().map(|u| u.trim_end_matches(".service")).collect();
    if !svc(verb, &units) { die(&format!("{verb} failed (systemctl returned nonzero)")); }
    let want = verb != "stop";
    let mut bad: Vec<&str> = units.clone();
    for _ in 0..40 { // bounded ~20s: Type=simple units pass through 'activating'
        bad = units.iter().copied().filter(|u| is_active(u) != want).collect();
        if bad.is_empty() { break; }
        std::thread::sleep(Duration::from_millis(500));
    }
    if !bad.is_empty() { die(&format!("{verb} incomplete: {} not {}", bad.join(", "), if want { "active" } else { "stopped" })); }
    ok(&format!("{verb}: {} {}", units.join(", "), if want { "active" } else { "stopped" }));
    cmd_status(&paths());
}
#[cfg(windows)]
fn service_op(verb: &str) {
    let p = paths();
    let result = match verb {
        "start" => service_windows::start(&p),
        "stop" => service_windows::stop(&p),
        "restart" => service_windows::stop(&p).and_then(|_| service_windows::start(&p)),
        _ => unreachable!(),
    };
    result.unwrap_or_else(|e| die(&format!("{verb} failed: {e}")));
    ok(&format!("{verb}: reposuited {}", if verb == "stop" { "stopped" } else { "active" }));
    cmd_status(&p);
}

fn cmp_ver(a: &str, b: &str) -> std::cmp::Ordering {
    let num = |s: &str| -> Vec<i64> { s.split(|c: char| c == '.' || c == '-' || c == '+')
        .map(|p| p.parse::<i64>().unwrap_or(0)).collect() };
    num(a).cmp(&num(b))
}

// ---- versioned-runtime eligibility: canonical activation contract ----
//
// One canonical contract, no legacy fallback, no compatibility shim:
// a version directory is a rollback/apply candidate ONLY when it carries
// validated activation evidence for the exact admitted runtime.
//
//   `.pending`   written BEFORE the first binary mutation of any stage or
//                in-place replacement; failure to record it fails closed
//                before anything is mutated. Removed only after a
//                successful verified activation. Its presence means
//                "modern stage, never proven" — never eligible.
//   `.activated` written after the runtime is live and verified, content
//                `version=<v>`; validated on read — malformed, foreign or
//                mismatched content is missing evidence, and missing
//                evidence means not eligible. In-place byte replacement
//                must invalidate it BEFORE the first mutation; if the
//                invalidation itself cannot be recorded the operation
//                refuses to mutate.
//   neither      unsupported/ambiguous state — NOT eligible, no fallback.
//                Rollback with no proven target fails closed with an
//                actionable diagnostic.
fn bin_file(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() }
}
fn expected_binaries() -> Vec<String> {
    let mut v: Vec<String> = OWNED_BINS.iter().map(|n| bin_file(n)).collect();
    v.push(bin_file("reposuite"));
    v
}
fn activation_marker(vdir: &Path) -> PathBuf { vdir.join(".activated") }
fn pending_marker(vdir: &Path) -> PathBuf { vdir.join(".pending") }
// Atomic no-follow receipt publication: same-directory temporary write
// plus rename. Rename replaces the leaf itself — a preexisting redirected
// entry is unlinked, never followed, so no receipt write can land on a
// foreign object through .pending/.activated.
fn write_receipt(path: &Path, content: String) -> std::io::Result<()> {
    // The temporary leaf itself is created EXCLUSIVELY: create_new never
    // opens, truncates or follows a preexisting entry — a redirected or
    // stale temp is a collision, never a write target. Only the ordinary
    // invocation-owned temp is ever renamed into the final leaf, so no
    // preexisting object can be modified through the receipt path and no
    // redirected temp can be published as the receipt.
    let base = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    for attempt in 0..8u32 {
        let mut tmpname = base.clone();
        tmpname.push(format!(".writing{attempt}"));
        let tmp = path.with_file_name(tmpname);
        match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(mut f) => {
                use std::io::Write as _;
                let written = f.write_all(content.as_bytes());
                drop(f);
                match written {
                    Ok(()) => return fs::rename(&tmp, path),
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        return Err(e);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists,
        "cannot allocate exclusive receipt temporary — repeated collisions; inspect the version directory manually"))
}
// Pre-mutation discriminator. Recorded before the first byte of any stage;
// failure here must abort before any mutation — fail closed.
fn record_pending(vdir: &Path, version: &str) {
    write_receipt(&pending_marker(vdir), format!("version={version}\n"))
        .unwrap_or_else(|e| die(&format!("cannot record pending-stage evidence: {e} — refusing to mutate")));
}
// Verified-live activation proof. Failure after public commit is degraded
// evidence — reported loudly, never silently claimed.
fn record_activation(bin: &Path, version: &str) {
    if let Some(vdir) = bin.parent() {
        let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        match write_receipt(&activation_marker(vdir), format!("version={version} activated_at={epoch}\n")) {
            // Proof landed — the pending transition is complete only when
            // the pending marker is actually gone; a cleanup failure leaves
            // the incoherent coexistence, which never qualifies as proven.
            Ok(()) => match fs::remove_file(pending_marker(vdir)) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => eprintln!("reposuite: warning — activation proof written for {version} but pending-stage evidence could not be cleared: {e}; the coexisting state is never proven — remove {} manually", pending_marker(vdir).display()),
            }
            // Missing proof after public commit: degraded evidence, reported
            // loudly. Pending stays — the incoherent state never qualifies.
            Err(e) => eprintln!("reposuite: warning — activation receipt write failed for {version}: {e}; rollback evidence degraded, the runtime itself is live"),
        }
    }
}
// The one canonical positive proof predicate. ALL of:
//   - the receipt is an ordinary version-local file (never a redirect);
//   - exact writer grammar: `version=<V> activated_at=<digits>\n`, nothing
//     else — truncated, bare, prefixed or suffixed content is not proof;
//   - the version matches the directory it claims;
//   - no `.pending` marker coexists — pending+activated is an incoherent,
//     never-proven transition state.
// Used identically for rollback selection, handoff revalidation and the
// already-active no-op decision.
fn valid_activation(vdir: &Path, version: &str) -> bool {
    let marker = activation_marker(vdir);
    match fs::symlink_metadata(&marker) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => (),
        _ => return false,
    }
    #[cfg(windows)]
    {
        if windows::reject_symlink(&marker).is_err() { return false; }
    }
    match fs::symlink_metadata(pending_marker(vdir)) {
        // Any entry in any form — even a dangling redirect — is incoherent.
        Ok(_) => return false,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        // Ambiguous inspection is never proof of absence.
        Err(_) => return false,
    }
    let content = match fs::read_to_string(&marker) { Ok(c) => c, Err(_) => return false };
    let expected_prefix = format!("version={version} activated_at=");
    let Some(rest) = content.strip_prefix(&expected_prefix) else { return false };
    let Some(digits) = rest.strip_suffix('\n') else { return false };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}
// In-place byte replacement must invalidate activation proof BEFORE the
// first mutation. If proof cannot be invalidated, mutation is refused —
// otherwise an interruption would leave stale proof over mutated bytes.
fn invalidate_for_mutation(vdir: &Path) {
    match fs::symlink_metadata(activation_marker(vdir)) {
        // Present in any form — remove the leaf itself, never follow it.
        Ok(_) => fs::remove_file(activation_marker(vdir))
            .unwrap_or_else(|e| die(&format!("cannot invalidate activation evidence: {e} — refusing to mutate"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => die(&format!("cannot inspect activation evidence: {e} — refusing to mutate")),
    }
    let vname = vdir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    record_pending(vdir, &vname);
}
// No redirected objects anywhere in the admitted tree: the version
// directory itself, bin, and every binary must be real ordinary objects,
// never links or reparse points.
fn artifact_is_real_file(path: &Path) -> bool {
    let meta = match fs::symlink_metadata(path) { Ok(m) => m, Err(_) => return false };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 { return false; }
    #[cfg(windows)]
    {
        if windows::reject_symlink(path).is_err() { return false; }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o100 == 0 { return false; }
        if meta.uid() != unsafe { libc::geteuid() } { return false; }
    }
    true
}
fn version_complete(vdir: &Path) -> bool {
    // The version directory itself must be a real, non-redirected directory.
    match fs::symlink_metadata(vdir) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => (),
        _ => return false,
    }
    #[cfg(windows)]
    {
        if windows::reject_symlink(vdir).is_err() { return false; }
    }
    let bin = vdir.join("bin");
    match fs::symlink_metadata(&bin) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => (),
        _ => return false,
    }
    #[cfg(windows)]
    {
        if windows::reject_symlink(&bin).is_err() { return false; }
    }
    expected_binaries().iter().all(|f| artifact_is_real_file(&bin.join(f)))
}
// Exact version-directory identity: the canonicalized directory must BE the
// canonical root's child named exactly as selected — never a sibling alias.
fn exact_version_identity(p: &Paths, vdir: &Path, version: &str) -> bool {
    let (Ok(v), Ok(r)) = (fs::canonicalize(vdir), fs::canonicalize(&p.versions)) else { return false };
    if v != r.join(version) { return false; }
    expected_binaries().iter().all(|f| {
        match fs::canonicalize(vdir.join("bin").join(f)) {
            Ok(real) => real.starts_with(&v),
            Err(_) => false,
        }
    })
}
// Full admission predicate for lifecycle candidates and stage reuse.
fn admit_version_tree(p: &Paths, vdir: &Path, version: &str) -> bool {
    exact_version_identity(p, vdir, version) && version_complete(vdir)
}

// Pre-mutation custody for setup/replacement: BEFORE any mkdir, chmod,
// receipt invalidation or binary write, an existing version directory must
// be a real, non-redirected directory with exact canonical identity —
// aliases and reparse points are refused, never followed into mutation.
// A not-yet-existing directory is fine: fresh staging creates it.
fn check_pre_mutation_custody(p: &Paths, vdir: &Path, version: &str) -> Result<(), String> {
    match fs::symlink_metadata(vdir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot inspect version directory: {e}")),
        Ok(m) => {
            if !m.is_dir() || m.file_type().is_symlink() {
                return Err(format!("version directory {} is not an ordinary directory — refusing to mutate", vdir.display()));
            }
        }
    }
    #[cfg(windows)]
    {
        if let Err(e) = windows::reject_symlink(vdir) {
            return Err(format!("version directory {} is redirected: {e} — refusing to mutate", vdir.display()));
        }
    }
    if !exact_version_identity(p, vdir, version) {
        return Err(format!("version directory {} fails exact identity custody — refusing to mutate", vdir.display()));
    }
    Ok(())
}
fn pre_mutation_custody(p: &Paths, vdir: &Path, version: &str) {
    if let Err(e) = check_pre_mutation_custody(p, vdir, version) { die(&e); }
}

// Already-active no-op decision — production seam shared by both apply
// paths: never a bare pointer, only validated canonical proof.
fn already_active_noop(cur: &Option<String>, vdir: &Path, version: &str) -> bool {
    cur.as_deref() == Some(version) && valid_activation(vdir, version)
}
// Canonical candidate selection: only versions with validated activation
// evidence for the exact admitted tree. Highest proven version wins.
// No legacy class, no unmarked fallback.
// Pure selection seam — testable without process exit. Empty means no
// proven target exists; the CLI wrapper fails closed with the diagnostic.
fn proven_rollback_candidates(p: &Paths, cur: &Option<String>) -> Vec<String> {
    let mut versions: Vec<String> = fs::read_dir(&p.versions).ok().map(|it| it.flatten()
        .filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    versions.retain(|v| Some(v) != cur.as_ref());
    let mut proven: Vec<String> = versions.into_iter()
        .filter(|v| {
            let vdir = p.versions.join(v);
            valid_activation(&vdir, v) && admit_version_tree(p, &vdir, v)
        })
        .collect();
    proven.sort_by(|a, b| cmp_ver(a, b));
    proven
}
fn rollback_target(p: &Paths, cur: &Option<String>) -> String {
    proven_rollback_candidates(p, cur).pop().unwrap_or_else(|| die(
        "no proven previous runtime to roll back to — only versions with validated activation evidence are eligible; reinstall a known-good package manually if none exists"))
}
// Reuse of an already-present stage is allowed only when every expected binary
// is byte-identical to what this package would stage — anything else is an
// ambiguous, possibly partial or foreign stage and must fail closed.
fn stage_reuse_ok(vdir: &Path, pkg: &Path) -> bool {
    if !version_complete(vdir) { return false; }
    let bin = vdir.join("bin");
    let cli = env::current_exe().unwrap_or_default();
    expected_binaries().iter().all(|f| {
        let src = if *f == bin_file("reposuite") { cli.clone() } else { pkg.join(f) };
        match (fs::read(bin.join(f)), fs::read(&src)) {
            (Ok(d), Ok(s)) => !d.is_empty() && d == s,
            _ => false,
        }
    })
}
// Production cleanup-ownership decision: a failed apply may retire only a
// stage the failing invocation itself created. Exercised both by the
// failure closure and by tests — one shared decision, never a copy.
fn retire_failed_stage(action_is_update: bool, fresh_stage: bool) -> bool {
    action_is_update && fresh_stage
}
// Target-runtime precondition before activation: every required binary
// present. Missing is explicit refusal — never repair-by-substitution.
fn require_complete_target(bin: &Path) -> Result<(), &'static str> {
    // The one shared completeness predicate: EVERY required artifact —
    // both daemons and the CLI — a real, ordinary, non-empty file.
    for f in expected_binaries() {
        match fs::symlink_metadata(bin.join(&f)) {
            Ok(m) if m.is_file() && !m.file_type().is_symlink() && m.len() > 0 => (),
            _ => return Err("target runtime is incomplete — every required binary (gateway, relay, CLI) must be a real non-empty file"),
        }
    }
    Ok(())
}

// ---- serialization of cooperating lifecycle mutations ----
// Exactly one setup/update-apply/rollback may mutate the versioned runtime
// at a time. The guard is an OS-held exclusive lock on a kept-open File —
// the kernel releases it on ANY process exit, including die()/crash paths
// that bypass Drop. No name-unlinking, no age-based takeover: a held lock
// is proof of a live writer.
struct MutationLock {
    _file: fs::File,
}
#[cfg(unix)]
fn lock_mutations(p: &Paths) -> MutationLock {
    use std::os::unix::io::AsRawFd;
    mkdir700(&p.versions);
    let path = p.versions.join(".mutation-lock");
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)
        .unwrap_or_else(|e| die(&format!("cannot open mutation lock: {e}")));
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 { die("another setup/update/rollback operation is in progress"); }
    MutationLock { _file: file }
}
#[cfg(windows)]
fn lock_mutations(p: &Paths) -> MutationLock {
    mkdir700(&p.versions);
    let path = p.versions.join(".mutation-lock");
    windows::reject_symlink(&path).unwrap_or_else(|e| die(&format!("cannot inspect mutation lock: {e}")));
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)
        .unwrap_or_else(|e| die(&format!("cannot open mutation lock: {e}")));
    windows::lock_file(&file, true).unwrap_or_else(|_| die("another setup/update/rollback operation is in progress"));
    MutationLock { _file: file }
}

#[cfg(unix)]
fn cmd_update_apply(p: &Paths) {
    // All cooperating lifecycle decisions happen inside the mutation guard:
    // current version and session state observed here cannot go stale while
    // another writer completes its own lifecycle operation first.
    let _mutation = lock_mutations(p);
    let cur = current_version(p);
    let s = running_sessions(p);
    if s != 0 {
        if s > 0 { die(&format!("{s} agent session(s) running — deferring activation")); }
        die("Relay state unknown — deferring activation (fail closed)");
    }
    let b = pkg_bin_dir().unwrap_or_else(|| die("new package carries no platform binaries"));
    mkdir700(&p.versions);
    let version_dir = p.versions.join(VERSION);
    let mut fresh = false;
    if version_dir.exists() {
        // Idempotent retry: reuse only a complete byte-identical stage.
        if !admit_version_tree(p, &version_dir, VERSION) || !stage_reuse_ok(&version_dir, &b) {
            die(&format!("existing stage at {} is incomplete or differs from this package — remove it manually before re-applying", version_dir.display()));
        }
        // Byte-verified re-apply of the already-active version is a no-op
        // ONLY when the canonical proof validates — a bare current pointer
        // is never proof. Without proof the same authorized activation path
        // runs: health verification, then proof publication.
        if already_active_noop(&cur, &version_dir, VERSION) {
            ok(&format!("{VERSION} already active — nothing to apply"));
            return;
        }
    } else {
        create_private_dir(&version_dir)
            .unwrap_or_else(|e| die(&format!("cannot stage {VERSION}: {e}")));
        // Pending-stage evidence BEFORE the first binary mutation — an
        // interrupted stage is thereafter never mistakable for anything else.
        record_pending(&version_dir, VERSION);
        let vbin = version_dir.join("bin");
        create_private_dir(&vbin)
            .unwrap_or_else(|e| die(&format!("cannot create staging directory: {e}")));
        for f in OWNED_BINS { stage(&b.join(f), &vbin, f).unwrap_or_else(|e| die(&format!("copy {f}: {e}"))); }
        stage(&env::current_exe().unwrap(), &vbin, "reposuite").unwrap_or_else(|e| die(&e.to_string()));
        fresh = true;
    }
    // Final verification immediately before use: no substitution since inspection.
    let vdir = version_dir.join("bin");
    if !admit_version_tree(p, &version_dir, VERSION) || !stage_reuse_ok(&version_dir, &b) { die("staged runtime failed pre-activation verification"); }
    apply_runtime(p, VERSION, &vdir, Activation::Update, fresh);
    ok(&format!("activated {VERSION}{}", cur.filter(|c| c != VERSION).map(|c| format!(" (previous {c} kept for rollback)")).unwrap_or_default()));
}
#[cfg(windows)]
fn cmd_update_apply(p: &Paths) {
    let _mutation = lock_mutations(p);
    let cur = current_version(p);
    let sessions = running_sessions(p);
    if sessions != 0 {
        if sessions > 0 { die(&format!("{sessions} agent session(s) running — deferring activation")); }
        die("Relay state unknown — deferring activation (fail closed)");
    }
    let b = pkg_bin_dir().unwrap_or_else(|| die("new package carries no platform binaries"));
    mkdir700(&p.versions);
    let version_dir = p.versions.join(VERSION);
    if version_dir.exists() {
        // Idempotent retry: reuse only a complete byte-identical stage.
        if !admit_version_tree(p, &version_dir, VERSION) || !stage_reuse_ok(&version_dir, &b) {
            die(&format!("existing stage at {} is incomplete or differs from this package — remove it manually before re-applying", version_dir.display()));
        }
        // Byte-verified re-apply of the already-active version is a no-op
        // ONLY with validated canonical proof — a bare pointer is not proof.
        if already_active_noop(&cur, &version_dir, VERSION) {
            ok(&format!("{VERSION} already active — nothing to apply"));
            return;
        }
    } else {
        create_private_dir(&version_dir).unwrap_or_else(|e| die(&format!("cannot stage {VERSION}: {e}")));
        record_pending(&version_dir, VERSION);
        let vbin = version_dir.join("bin");
        create_private_dir(&vbin).unwrap_or_else(|e| die(&format!("cannot create staging directory: {e}")));
        for name in OWNED_BINS {
            let file = format!("{name}.exe");
            stage(&b.join(&file), &vbin, &file).unwrap_or_else(|e| die(&format!("copy {file}: {e}")));
        }
        stage(&env::current_exe().unwrap(), &vbin, "reposuite.exe").unwrap_or_else(|e| die(&e.to_string()));
    }
    // Final verification immediately before use: no substitution since inspection.
    let vdir = version_dir.join("bin");
    if !admit_version_tree(p, &version_dir, VERSION) || !stage_reuse_ok(&version_dir, &b) { die("staged runtime failed pre-activation verification"); }
    apply_windows_runtime(p, VERSION, &vdir, false);
    ok(&format!("activated {VERSION}{}", cur.filter(|c| c != VERSION).map(|c| format!(" (previous {c} kept for rollback)")).unwrap_or_default()));
}

#[cfg(unix)]
fn cmd_rollback(p: &Paths) {
    let _mutation = lock_mutations(p);
    let cur = current_version(p);
    let target = rollback_target(p, &cur);
    let s = running_sessions(p);
    if s != 0 {
        if s > 0 { die(&format!("{s} agent session(s) running — stop them first")); }
        die("Relay state unknown — refusing rollback (fail closed)");
    }
    // Re-verify at the handoff with the SAME canonical predicate used at
    // selection: validated activation proof plus the exact admitted tree.
    if !valid_activation(&p.versions.join(&target), &target) || !admit_version_tree(p, &p.versions.join(&target), &target) {
        die("rollback target failed pre-activation verification");
    }
    apply_runtime(p, &target, &p.versions.join(&target).join("bin"), Activation::Rollback, false);
    ok(&format!("rolled back {} -> {target}", cur.unwrap_or_else(|| "none".into())));
}
#[cfg(windows)]
fn cmd_rollback(p: &Paths) {
    let _mutation = lock_mutations(p);
    let cur = current_version(p);
    let target = rollback_target(p, &cur);
    let sessions = running_sessions(p);
    if sessions != 0 {
        if sessions > 0 { die(&format!("{sessions} agent session(s) running — stop them first")); }
        die("Relay state unknown — refusing rollback (fail closed)");
    }
    if !valid_activation(&p.versions.join(&target), &target) || !admit_version_tree(p, &p.versions.join(&target), &target) {
        die("rollback target failed pre-activation verification");
    }
    apply_windows_runtime(p, &target, &p.versions.join(&target).join("bin"), true);
    ok(&format!("rolled back {} -> {target}", cur.unwrap_or_else(|| "none".into())));
}

fn cmd_update_check() {
    let out = Command::new("npm").args(["view", "reposuite", "dist-tags", "--json"]).output()
        .unwrap_or_else(|_| die("npm registry unreachable"));
    if !out.status.success() { die("npm registry unreachable"); }
    let j: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or(serde_json::Value::Null);
    let beta = j.get("beta").and_then(|v| v.as_str());
    let latest = j.get("latest").and_then(|v| v.as_str());
    let chan = if VERSION.contains("beta") || VERSION.contains("rc") { beta.or(latest) } else { latest.or(beta) };
    match chan {
        Some(c) if c == VERSION => println!("installed {VERSION}  channel {c}  (up to date)"),
        Some(c) => println!("installed {VERSION}  channel {c}  — run: npm update -g reposuite"),
        None => println!("installed {VERSION}  (channel unknown)"),
    }
}

#[cfg(unix)]
fn cmd_uninstall(p: &Paths) {
    if systemd_ok() {
        let units = OWNED_UNITS.map(|u| u.trim_end_matches(".service"));
        let _ = svc("stop", &units);          // never leave daemons running on deleted state
        let _ = svc("disable", &units);
    }
    for u in OWNED_UNITS { let _ = fs::remove_file(p.units.join(u)); }
    if systemd_ok() { let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).status(); }
    let _ = fs::remove_file(&p.current);
    ok(&format!("unit + activation removed; state preserved under {}", p.root.display()));
    println!("  full state removal: reposuite purge-state");
}
#[cfg(windows)]
fn cmd_uninstall(p: &Paths) {
    service_windows::delete(p).unwrap_or_else(|e| die(&format!("cannot uninstall service: {e}")));
    match fs::remove_file(p.root.join("current-version")) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => die(&format!("cannot remove activation: {e}")),
    }
    ok(&format!("task + activation removed; state preserved under {}", p.root.display()));
    println!("  full state removal: reposuite purge-state");
}

fn cmd_purge(p: &Paths, yes: bool) {
    let data = xdg("XDG_DATA_HOME", ".local/share");
    let roots = [p.root.clone(), data.join("reposuite-gateway"), home().join(".reposuite"), data.join("rsc-connector")];
    if !yes {
        println!("purge-state permanently removes:");
        for r in &roots { println!("  {}", r.display()); }
        #[cfg(unix)]
        let tty = unsafe { libc::isatty(0) } == 1;
        #[cfg(windows)]
        let tty = std::io::stdin().is_terminal();
        if !tty { die("non-interactive: pass --yes to confirm"); }
        let mut line = String::new();
        eprint!("type 'purge' to confirm: ");
        let _ = std::io::stdin().read_line(&mut line);
        if line.trim() != "purge" { die("aborted"); }
    }
    cmd_uninstall(p);
    for r in &roots { let _ = fs::remove_dir_all(r); }
    let _ = fs::remove_file(&p.env_file);
    ok("RepoSuite state purged (owned roots only; unrelated state untouched)");
}

fn migrate_legacy(p: &Paths) {
    let data = xdg("XDG_DATA_HOME", ".local/share");
    let pairs = [
        (data.join("reposuite-gateway"), p.gateway.join("store")),
        (home().join(".reposuite/relay"), p.relay.clone()),
        (data.join("rsc-connector"), p.gateway.join("cloud")),
    ];
    for (from, to) in pairs {
        if !from.exists() { continue; }
        let populated = to.exists() && fs::read_dir(&to).map(|mut d| d.next().is_some()).unwrap_or(false);
        if populated { println!("  legacy {} left in place (target populated)", from.display()); continue; }
        if let Some(parent) = to.parent() { mkdir700(parent); }
        match fs::rename(&from, &to) {
            Ok(_) => println!("  migrated {} -> {}", from.display(), to.display()),
            Err(e) => println!("  legacy {} not migrated ({e})", from.display()),
        }
    }
}

// ---- local debug: strict read-only config gate, no env fallback ----
#[derive(Debug, PartialEq)]
enum DebugGate { Enabled, Missing, Malformed, NotObject, NotBool }

struct DebugConfig { gate: DebugGate, path: PathBuf }

fn debug_config(home: &Path) -> DebugConfig {
    let path = home.join(".reposuite/config.json");
    let gate = match fs::read_to_string(&path) {
        Err(_) => DebugGate::Missing,
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Err(_) => DebugGate::Malformed,
            Ok(v) if !v.is_object() => DebugGate::NotObject,
            Ok(v) => match v.get("debug_mode") {
                Some(serde_json::Value::Bool(true)) => DebugGate::Enabled,
                _ => DebugGate::NotBool,
            },
        },
    };
    DebugConfig { gate, path }
}

fn debug_home() -> Option<PathBuf> {
    env::var("HOME").ok().filter(|h| !h.is_empty()).map(PathBuf::from)
}

fn debug_reason(g: &DebugGate) -> &'static str {
    match g {
        DebugGate::Enabled => "enabled",
        DebugGate::Missing => "config missing",
        DebugGate::Malformed => "config malformed",
        DebugGate::NotObject => "config not a JSON object",
        DebugGate::NotBool => "debug_mode not literal true",
    }
}

// Returns Ok(output) or Err(message). Caller formats/prints.
fn debug_execute(p: &Paths, cfg: &DebugConfig, action: Option<&str>)
    -> Result<serde_json::Value, String>
{
    if cfg.gate != DebugGate::Enabled {
        return Err(format!("debug disabled ({})", debug_reason(&cfg.gate)));
    }
    match action {
        Some("paths") => Ok(serde_json::json!({
            "action": "paths",
            "paths": {
                "root": p.root, "versions": p.versions, "current": p.current,
                "gateway": p.gateway, "relay": p.relay,
                "env_file": p.env_file, "socket": p.socket, "units": p.units,
            }
        })),
        Some("config") => Ok(serde_json::json!({
            "action": "config",
            "enabled": true,
            "detail": debug_reason(&cfg.gate),
            "config_path": cfg.path,
        })),
        _ => Err("usage: reposuite debug <paths|config> [--json]".into()),
    }
}

fn render_debug(v: &serde_json::Value, json: bool) -> String {
    if json { return serde_json::to_string(v).unwrap_or_default(); }
    let mut out = String::new();
    match v.get("action").and_then(|a| a.as_str()) {
        Some("paths") => {
            if let Some(m) = v.get("paths").and_then(|x| x.as_object()) {
                for (k, val) in m {
                    out.push_str(&format!("{k}={}\n", val.as_str().unwrap_or("")));
                }
            }
        }
        Some("config") => {
            out.push_str(&format!("enabled={}\ndetail={}\nconfig={}\n",
                v["enabled"], v["detail"].as_str().unwrap_or(""),
                v["config_path"].as_str().unwrap_or("")));
        }
        _ => {}
    }
    out.trim_end().to_string()
}

fn cmd_debug(p: &Paths, args: &[&str]) -> i32 {
    let json = args.iter().any(|a| *a == "--json");
    let rest: Vec<&str> = args.iter().filter(|a| **a != "--json").copied().collect();
    let action = match rest.as_slice() { [a] => Some(*a), _ => None };
    let cfg = match debug_home() {
        Some(h) => debug_config(&h),
        None => DebugConfig { gate: DebugGate::Missing, path: PathBuf::new() },
    };
    match debug_execute(p, &cfg, action) {
        Ok(v) => { println!("{}", render_debug(&v, json)); 0 }
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"ok": false, "error": e}));
            } else {
                eprintln!("reposuite: {e}");
            }
            1
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    #[cfg(all(test, windows))]
    let args = if env::var_os("REPOSUITE_TEST_SETUP_CHILD").is_some() { vec!["setup".into()] } else { args };
    let p = paths();
    let sub: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let _lock = match sub.as_slice() {
        ["setup", ..] | ["update", "apply"] | ["update-apply" | "rollback" | "start" | "stop" | "restart" | "uninstall" | "purge-state" | "migrate", ..] => {
            #[cfg(unix)]
            if matches!(sub.as_slice(), ["setup", ..]) && env::var_os("XDG_DATA_HOME").is_none() {
                for dir in [home().join(".local"), home().join(".local/share")] {
                    if dir.exists() {
                        let mode = fs::metadata(&dir).unwrap_or_else(|e| die(&format!("cannot inspect {}: {e}", dir.display()))).permissions().mode() & 0o7777;
                        if mode & 0o022 != 0 {
                            let quoted = format!("'{}'", dir.display().to_string().replace('\'', "'\\''"));
                            die(&format!("{} has mode {mode:04o} and is group/world writable; fix with: chmod 700 {quoted}", dir.display()));
                        }
                    } else { mkdir700(&dir); }
                }
            }
            if !p.root.exists() { mkdir700(&p.root); }
            Some(upgrade::lock(&p))
        }
        _ => None,
    };
    #[cfg(windows)]
    if _lock.is_some() {
        upgrade::recover_store(&p).unwrap_or_else(|e| die(&format!("cannot recover gateway store: {e}")));
    }
    match sub.as_slice() {
        ["supervise-check", id] if id.parse::<u32>().is_ok() => {
            supervisor::run(&upgrade::private_paths(id), &p.gateway.join("store"), true).unwrap_or_else(|e| die(&e.to_string()))
        }
        ["supervise"] => supervisor::run(&p, &p.gateway.join("store"), false).unwrap_or_else(|e| die(&e.to_string())),
        ["setup"] => cmd_setup(&p, false),
        ["setup", "--quiet" | "-q"] => cmd_setup(&p, true),
        ["pair", "--cancel"] => match cancel_saved_attempt(&p, false) {
            Ok(()) => ok("pairing cancelled"),
            Err(e) => die(&format!("cannot cancel pairing: {e}")),
        },
        ["pair", "--reset"] => match cancel_saved_attempt(&p, true) {
            Ok(()) => ok("local pairing attempt reset; the old Control registration may still exist"),
            Err(e) => die(&format!("cannot reset pairing: {e}")),
        },
        ["pair", "--invite"] => cmd_pair_manual(&p, None),
        ["pair", "--invite", value] => cmd_pair_manual(&p, Some(value)),
        ["pair", rest @ ..] => {
            let opts = parse_pair_options(rest).unwrap_or_else(|e| die(&e));
            cmd_pair(&p, &opts);
        }
        ["doctor"] => std::process::exit(cmd_doctor(&p)),
        ["status"] => cmd_status(&p),
        ["start"] => service_op("start"),
        ["stop"] => service_op("stop"),
        ["restart"] => service_op("restart"),
        ["update", "check"] | ["update-check"] => cmd_update_check(),
        ["update", "apply"] | ["update-apply"] => cmd_update_apply(&p),
        ["rollback"] => cmd_rollback(&p),
        ["uninstall"] => cmd_uninstall(&p),
        ["purge-state", rest @ ..] => cmd_purge(&p, rest.iter().any(|a| *a == "--yes")),
        ["migrate"] => { mkdir700(&p.root); migrate_legacy(&p); }
        ["debug", rest @ ..] => std::process::exit(cmd_debug(&p, rest)),
        ["version"] => println!("{VERSION}"),
        _ => println!("reposuite <command>\n\n  setup [--quiet]  install+enable user service (versioned runtime)\n  doctor           readiness checks (pre-pair / services / cloud)\n  pair [--label LABEL] [--key KEY]  browser pairing\n  pair --invite [VALUE|-]  manual invite; - reads one line from stdin (avoids process arguments)\n  pair --initiate TOKEN  approve the request in App\n  pair --cancel    cancel pending pairing\n  pair --reset     abandon local pairing attempt if cancellation cannot be confirmed\n  start|stop|restart|status   service control + state\n  update check     compare installed vs npm channel\n  update apply     activate safely (defers on live/unknown sessions)\n  rollback         re-activate the previous runtime version\n  migrate          idempotent legacy-state migration\n  uninstall        remove unit+activation, preserve state\n  purge-state      remove all owned state roots (explicit)\n  debug <action>   local diagnostics (enabled via debug_mode=true in ~/.reposuite/config.json; local CLI only)"),
    }
}

#[cfg(test)]
mod portability_tests {
    use super::*;

    #[test]
    fn setup_preserves_config_and_pair_receipt_is_saved() {
        let root = env::temp_dir().join(format!("reposuite-portability-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("gateway/cloud")).unwrap();
        let p = Paths {
            versions: root.join("versions"), current: root.join("current"),
            gateway: root.join("gateway"), relay: root.join("relay"),
            env_file: root.join("gateway.env"), socket: root.join("run/gateway.sock"),
            units: root.join("units"), root: root.clone(),
        };
        #[cfg(unix)] write_unit(&p, &root, "supervise").unwrap();
        #[cfg(windows)] service_windows::write_config(&p).unwrap();
        let config = fs::read_to_string(&p.env_file).unwrap();
        let hostname = hostname::get().expect("test requires a usable hostname");
        let host = hostname.to_string_lossy().trim().to_string();
        assert!(!host.is_empty());
        assert_ne!(host, "reposuite", "test hostname must differ from the default label");
        assert!(config.lines().any(|line| line == format!("REPOSUITE_GATEWAY_LABEL={host}")));
        let existing = b"custom settings\r\n";
        fs::write(&p.env_file, existing).unwrap();
        #[cfg(unix)] write_unit(&p, &root, "supervise").unwrap();
        #[cfg(windows)] service_windows::write_config(&p).unwrap();
        assert_eq!(fs::read(&p.env_file).unwrap(), existing);

        let state = serde_json::json!({"pair_id":"id", "pair_secret":"secret", "pair_server":cloud_endpoint(&p)});
        fs::write(p.gateway.join("cloud/gateway.json"), state.to_string()).unwrap();
        save_pair_attempt(&p, "id", 600).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(attempt_path(&p)).unwrap()).unwrap();
        assert_eq!(saved["pair_id"], "id");
        assert_eq!(saved["pair_secret"], "secret");
        let state = serde_json::json!({"pair_id":"id", "pair_secret":"replacement", "pair_server":cloud_endpoint(&p)});
        fs::write(p.gateway.join("cloud/gateway.json"), state.to_string()).unwrap();
        save_pair_attempt(&p, "id", 600).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(attempt_path(&p)).unwrap()).unwrap();
        assert_eq!(saved["pair_id"], "id");
        assert_eq!(saved["pair_secret"], "replacement");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gateway_label_skips_empty_candidates() {
        assert_eq!(select_gateway_label(Some(" host ".into()), Some("other".into())), "host");
        assert_eq!(select_gateway_label(None, Some(" computer ".into())), "computer");
        assert_eq!(select_gateway_label(Some(" \t".into()), Some("computer".into())), "computer");
        assert_eq!(select_gateway_label(None, None), "reposuite");
        assert_eq!(select_gateway_label(Some(" ".into()), Some(" ".into())), "reposuite");
    }
}

#[cfg(test)]
mod pair_tests {
    use super::*;

    #[test]
    fn required_pair_instructions() {
        let endpoint = "wss://test.invalid/gateway";
        let url = "https://test.invalid/pair?r=a%2Fb&x=1";
        let begin = serde_json::json!({
            "pair_id": "a/b", "verification_url_complete": url, "user_code": "ABCD-EFGH", "expires_in": 120
        });
        assert_eq!(pair_instructions(&begin, endpoint), Ok((url, "ABCD-EFGH", Some(120))));
        for field in ["verification_url_complete", "user_code", "pair_id"] {
            let mut incomplete = begin.clone();
            incomplete.as_object_mut().unwrap().remove(field);
            assert!(pair_instructions(&incomplete, endpoint).unwrap_err().contains(field));
            incomplete[field] = "  ".into();
            assert!(pair_instructions(&incomplete, endpoint).unwrap_err().contains(field));
        }
    }

    #[test]
    fn reject_untrusted_pair_links() {
        for url in [
            "https://app.reposuite.com/pair?r=id", "http://test.invalid/pair?r=id",
            "https://test.invalid:8443/pair?r=id", "https://test.invalid/other?r=id",
            "https://test.invalid/pair?r=other", "https://test.invalid/pair",
            "https://test.invalid/pair?r=id&r=other",
        ] {
            assert!(!valid_pair_url(url, "wss://test.invalid/gateway", "id"));
        }
    }

    #[test]
    fn suggestions_and_legacy_pair() {
        assert_eq!(parse_pair_options(&[]).unwrap(), PairOptions::default());
        assert_eq!(parse_pair_options(&["--label", "Work Linux"]).unwrap(),
            PairOptions { label: Some("Work Linux".into()), key: Some("WORK".into()), initiate: None });
        assert_eq!(parse_pair_options(&["--key", "wrk", "--label", "Work Linux"]).unwrap(),
            PairOptions { label: Some("Work Linux".into()), key: Some("WRK".into()), initiate: None });
    }

    #[test]
    fn initiation_token_option_is_private() {
        let token = "a".repeat(64);
        let opts = parse_pair_options(&["--initiate", &token]).unwrap();
        assert_eq!(opts.initiate.as_deref(), Some(token.as_str()));
        assert!(!format!("{opts:?}").contains(&token));
        assert!(parse_pair_options(&["--initiate", "bad"]).is_err());
        assert!(parse_pair_options(&["--initiate", &token, "--initiate", &token]).is_err());
    }

    #[test]
    fn rejects_bad_options() {
        for args in [&["--key", "ab"][..], &["--key", "-ABC"][..], &["--label"][..],
                     &["--key", "ABC", "--key", "DEF"][..]] {
            assert!(parse_pair_options(args).is_err(), "{args:?}");
        }
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;

    fn fixture(tag: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target").join("debug-fixtures").join(tag);
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join(".reposuite")).unwrap();
        d
    }

    fn write_cfg(home: &Path, body: &str) {
        fs::write(home.join(".reposuite/config.json"), body).unwrap();
    }

    #[test]
    fn gate_matrix() {
        let h = fixture("gate");
        assert_eq!(debug_config(&h).gate, DebugGate::Missing);
        write_cfg(&h, "{\"debug_mode\": true}");
        assert_eq!(debug_config(&h).gate, DebugGate::Enabled);
        for (body, want) in [
            ("{\"debug_mode\": false}", DebugGate::NotBool),
            ("{\"debug_mode\": \"true\"}", DebugGate::NotBool),
            ("{\"debug_mode\": 1}", DebugGate::NotBool),
            ("{\"other\": 1}", DebugGate::NotBool),
            ("not json {", DebugGate::Malformed),
            ("[1,2]", DebugGate::NotObject),
            ("\"x\"", DebugGate::NotObject),
        ] {
            write_cfg(&h, body);
            assert_eq!(debug_config(&h).gate, want, "body={body}");
        }
    }

    #[test]
    fn execute_gated_and_actions() {
        let h = fixture("exec");
        let p = paths();
        let off = debug_config(&h);
        assert!(debug_execute(&p, &off, Some("paths")).is_err());
        write_cfg(&h, "{\"debug_mode\": true, \"secret\": \"s3cr3t\"}");
        let on = debug_config(&h);
        let v = debug_execute(&p, &on, Some("paths")).unwrap();
        assert_eq!(v["action"], "paths");
        let c = debug_execute(&p, &on, Some("config")).unwrap();
        assert_eq!(c["enabled"], true);
        assert!(!serde_json::to_string(&c).unwrap().contains("s3cr3t"));
        assert!(debug_execute(&p, &on, Some("bogus")).is_err());
        assert!(debug_execute(&p, &on, None).is_err());
    }

    #[test]
    fn render_text_and_json() {
        let h = fixture("render");
        write_cfg(&h, "{\"debug_mode\": true}");
        let p = paths();
        let on = debug_config(&h);
        let v = debug_execute(&p, &on, Some("paths")).unwrap();
        let t = render_debug(&v, false);
        assert!(t.contains("root=") && t.contains("socket="));
        let j = render_debug(&v, true);
        let back: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(back["action"], "paths");
    }
}

#[cfg(test)]
mod scheduler_log_test {
    fn element<'a>(document: &'a str, tag: &str) -> Result<&'a str, String> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let (_, rest) = document.split_once(&open).ok_or_else(|| format!("missing {open}"))?;
        let (value, after) = rest.split_once(&close).ok_or_else(|| format!("missing {close}"))?;
        if after.contains(&open) { return Err(format!("duplicate {open}")); }
        Ok(value)
    }

    pub(super) fn check(log: &str, candidate: &str, executable: &str) -> Result<(), String> {
        let mut operations: Vec<(&str, String)> = Vec::new();
        for line in log.lines() {
            if line.starts_with('/') {
                operations.push((line, String::new()));
            } else if let Some((_, document)) = operations.last_mut() {
                document.push_str(line);
                document.push('\n');
            } else {
                return Err("text before first operation".into());
            }
        }
        if operations.len() != 3
            || !operations[0].0.starts_with(&format!("/Create|/TN|{candidate}|/XML|"))
            || operations[1].0 != format!("/Run|/TN|{candidate}")
            || !operations[2].0.starts_with(&format!("/Create|/F|/TN|{candidate}|/XML|"))
            || !operations[1].1.is_empty()
        {
            return Err("unexpected scheduler operations".into());
        }
        let escaped = executable.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;");
        for (index, enabled) in [(0, "false"), (2, "true")] {
            let document = operations[index].1.strip_prefix("XML:").ok_or("missing XML document")?;
            let trigger = element(document, "LogonTrigger")?;
            if element(trigger, "Enabled")? != enabled { return Err(format!("wrong trigger state for operation {index}")); }
            if element(document, "Command")? != escaped { return Err(format!("wrong command for operation {index}")); }
            if element(document, "Arguments")? != "supervise" { return Err(format!("wrong arguments for operation {index}")); }
        }
        Ok(())
    }

    #[test]
    fn validates_each_registration_independently() {
        let document = |enabled: &str| format!("XML:<?xml version=\"1.0\"?>\n<Task><Triggers><LogonTrigger><Enabled>{enabled}</Enabled><UserId>user</UserId></LogonTrigger></Triggers><Settings><Enabled>true</Enabled></Settings><Actions><Exec><Command>C:\\state &amp; data\\reposuite.exe</Command><Arguments>supervise</Arguments></Exec></Actions></Task>\n");
        let first = document("false");
        let second = document("true");
        let log = |a: &str, b: &str| format!("/Create|/TN|candidate|/XML|one\n{a}/Run|/TN|candidate\n/Create|/F|/TN|candidate|/XML|two\n{b}");
        let validate = |a: &str, b: &str| check(&log(a, b), "candidate", "C:\\state & data\\reposuite.exe");
        assert!(validate(&first, &second).is_ok());
        assert!(validate(&second, &first).is_err());
        for bad in [first.replace("reposuite.exe", "other.exe"), first.replace("supervise", "other")] {
            assert!(validate(&bad, &second).is_err());
        }
        for bad in [second.replace("reposuite.exe", "other.exe"), second.replace("supervise", "other")] {
            assert!(validate(&first, &bad).is_err());
        }
    }
}

#[cfg(all(test, windows))]
mod windows_setup_dispatch_test {
    use super::*;
    use std::process::Command;

    #[test]
    fn setup_activates_through_scheduler() {
        if env::var_os("REPOSUITE_TEST_SETUP_CHILD").is_some() {
            main();
            return;
        }
        let root = env::temp_dir().join(format!("reposuite-setup-dispatch-&-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for name in OWNED_BINS { fs::write(bin.join(format!("{name}.exe")), b"fixture").unwrap(); }
        let log = root.join("scheduler.log");
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", "windows_setup_dispatch_test::setup_activates_through_scheduler", "--nocapture"])
            .env("REPOSUITE_TEST_SETUP_CHILD", "1")
            .env("REPOSUITE_TEST_SCHEDULER_LOG", &log)
            .env("LOCALAPPDATA", &root)
            .env("REPOSUITE_BIN", &bin)
            .env_remove("REPOSUITE_FAULT_INJECT")
            .output().unwrap();
        assert!(output.status.success(), "child failed: stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("setup complete"));
        let state = root.join("reposuite");
        let candidate = fs::read_to_string(state.join("service-task")).unwrap();
        assert_eq!(fs::read_to_string(state.join("current-version")).unwrap(), VERSION);
        let executable = state.join("versions").join(VERSION).join("bin").join("reposuite.exe");
        assert!(executable.is_file());
        let log = fs::read_to_string(log).unwrap();
        scheduler_log_test::check(&log, &candidate, executable.to_str().unwrap())
            .unwrap_or_else(|error| panic!("{error}: {log}"));
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod rollback_eligibility_tests {
    use super::*;

    fn fixture(tag: &str) -> PathBuf {
        let root = env::temp_dir().join(format!("reposuite-rb-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        root
    }
    fn test_paths(root: &Path) -> Paths {
        Paths {
            versions: root.join("versions"), current: root.join("current"),
            gateway: root.join("gateway"), relay: root.join("relay"),
            env_file: root.join("gateway.env"), socket: root.join("run/gateway.sock"),
            units: root.join("units"), root: root.to_path_buf(),
        }
    }
    fn write_real_file(path: &Path, content: &[u8]) {
        fs::write(path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    // kind: "proven" = valid activation receipt, "pending" = pending evidence
    // only (interrupted/never-live), "receiptless" = no evidence at all,
    // "malformed" = garbage receipt content, "foreign" = receipt for another version.
    fn make_version(p: &Paths, version: &str, files: &[&str], kind: &str) {
        let vdir = p.versions.join(version);
        let bin = vdir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for f in files {
            write_real_file(&bin.join(f), b"fixture-binary");
        }
        match kind {
            "proven" => {
                fs::write(activation_marker(&vdir), format!("version={version} activated_at=1\n")).unwrap();
            }
            "pending" => {
                fs::write(pending_marker(&vdir), format!("version={version}\n")).unwrap();
            }
            "malformed" => {
                fs::write(activation_marker(&vdir), b"garbage not a receipt").unwrap();
            }
            "foreign" => {
                fs::write(activation_marker(&vdir), b"version=9.9.9 activated_at=1\n").unwrap();
            }
            _ => {}
        }
    }
    fn all_bin_refs() -> Vec<String> { expected_binaries() }

    #[test]
    fn proven_activation_is_the_rollback_target() {
        let root = fixture("proven");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        assert_eq!(rollback_target(&p, &Some("0.5.0".into())), "0.4.0");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn highest_proven_wins_among_several() {
        let root = fixture("several");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        make_version(&p, "0.4.7", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        assert_eq!(rollback_target(&p, &Some("0.5.0".into())), "0.4.7");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn receiptless_complete_dir_is_never_eligible() {
        // Canonical contract: no legacy fallback — directory presence is not proof.
        let root = fixture("receiptless");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "receiptless");
        assert!(proven_rollback_candidates(&p, &Some("0.5.0".into())).is_empty(),
            "receiptless directories are not rollback candidates — no legacy fallback");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pending_but_never_activated_is_refused_even_when_complete() {
        // Interrupted modern stage: pending evidence before mutation means it
        // can never masquerade as anything else — and it is never eligible.
        let root = fixture("pending");
        let p = test_paths(&root);
        make_version(&p, "0.6.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "pending");
        assert!(proven_rollback_candidates(&p, &Some("0.5.0".into())).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_receipt_is_not_proof() {
        let root = fixture("malformed");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "malformed");
        assert!(proven_rollback_candidates(&p, &Some("0.5.0".into())).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn foreign_version_receipt_is_not_proof() {
        let root = fixture("foreign");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "foreign");
        assert!(proven_rollback_candidates(&p, &Some("0.5.0".into())).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mixed_scenario_selects_only_the_proven() {
        // The review's migration scenario under the canonical contract:
        // receiptless 0.4.0, proven 0.4.5, pending never-live 0.6.0, current 0.5.0.
        let root = fixture("mixed");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "receiptless");
        make_version(&p, "0.4.5", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        make_version(&p, "0.6.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "pending");
        assert_eq!(rollback_target(&p, &Some("0.5.0".into())), "0.4.5",
            "only validated activation evidence is eligible — never the higher never-live stage nor the receiptless dir");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_replacement_after_invalidation_carries_no_proof() {
        // Invalidation before mutation: .activated removed, .pending recorded.
        // Interrupted replacement therefore leaves zero proof.
        let root = fixture("invrepl");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        let vdir = p.versions.join("0.4.0");
        assert!(valid_activation(&vdir, "0.4.0"));
        invalidate_for_mutation(&vdir);
        assert!(!activation_marker(&vdir).exists(), "proof must die before mutation");
        assert!(pending_marker(&vdir).exists(), "pending evidence must precede mutation");
        assert!(!valid_activation(&vdir, "0.4.0"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pending_is_recorded_before_any_binary_mutation() {
        let root = fixture("predisc");
        let p = test_paths(&root);
        let vdir = p.versions.join("0.5.0");
        fs::create_dir_all(&vdir).unwrap();
        // The staging protocol: evidence first, copies after.
        record_pending(&vdir, "0.5.0");
        assert!(pending_marker(&vdir).exists());
        assert!(!activation_marker(&vdir).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn zero_length_binaries_are_incomplete() {
        let root = fixture("zerolen");
        let p = test_paths(&root);
        let bin = p.versions.join("0.5.0").join("bin");
        fs::create_dir_all(&bin).unwrap();
        for f in expected_binaries() { fs::write(bin.join(f), b"").unwrap(); }
        assert!(!version_complete(&p.versions.join("0.5.0")));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unix_owner_exec_matrix() {
        use std::os::unix::fs::PermissionsExt;
        for (mode, want, tag) in [(0o700u32, true, "owner-exec"), (0o600, false, "no-exec"), (0o650, false, "group-exec-only"), (0o640, false, "group-read-only"), (0o601, false, "other-exec-only")] {
            let root = fixture(&format!("matrix{mode:o}"));
            let p = test_paths(&root);
            make_version(&p, "0.5.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
            let cli = p.versions.join("0.5.0").join("bin").join("reposuite");
            fs::set_permissions(&cli, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(version_complete(&p.versions.join("0.5.0")), want, "{tag}: mode {mode:o}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_artifacts_are_refused() {
        let root = fixture("symlink");
        let p = test_paths(&root);
        make_version(&p, "0.5.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        let vdir = p.versions.join("0.5.0");
        assert!(version_complete(&vdir), "control: real files admitted");
        let cli = vdir.join("bin").join("reposuite");
        let target = vdir.join("bin").join(bin_file(OWNED_BINS[0]));
        fs::remove_file(&cli).unwrap();
        std::os::unix::fs::symlink(&target, &cli).unwrap();
        assert!(!version_complete(&vdir), "symlinked binary must not be admitted");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_bin_directory_is_refused() {
        let root = fixture("symlinkbin");
        let p = test_paths(&root);
        make_version(&p, "0.5.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        let vdir = p.versions.join("0.5.0");
        let real = root.join("elsewhere");
        fs::create_dir_all(&real).unwrap();
        fs::remove_dir_all(vdir.join("bin")).unwrap();
        std::os::unix::fs::symlink(&real, vdir.join("bin")).unwrap();
        assert!(!version_complete(&vdir), "symlinked bin dir must not be admitted");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn sibling_alias_version_directory_is_refused() {
        // An in-root alias to a sibling version must never satisfy the exact
        // version identity of the selected version.
        let root = fixture("sibling");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        std::os::unix::fs::symlink(p.versions.join("0.4.0"), p.versions.join("0.4.9")).unwrap();
        // The alias must neither complete nor admit as its own identity.
        assert!(!version_complete(&p.versions.join("0.4.9")), "symlinked version dir itself must be refused");
        assert!(!admit_version_tree(&p, &p.versions.join("0.4.9"), "0.4.9"), "canonical identity of an alias is the sibling, not the selection");
        // And the genuine directory still admits exactly.
        assert!(admit_version_tree(&p, &p.versions.join("0.4.0"), "0.4.0"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stage_reuse_accepts_byte_identical_and_rejects_drift() {
        let root = fixture("reuse");
        let p = test_paths(&root);
        let pkg = root.join("pkg");
        fs::create_dir_all(&pkg).unwrap();
        for f in expected_binaries() {
            if f != bin_file("reposuite") { fs::write(pkg.join(&f), b"daemon-bytes").unwrap(); }
        }
        let vdir = p.versions.join("0.5.0");
        let bin = vdir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for f in expected_binaries() {
            let content = if f == bin_file("reposuite") { fs::read(env::current_exe().unwrap()).unwrap() } else { b"daemon-bytes".to_vec() };
            write_real_file(&bin.join(&f), &content);
        }
        assert!(stage_reuse_ok(&vdir, &pkg), "byte-identical complete stage must be reusable");
        fs::write(bin.join(bin_file(OWNED_BINS[0])), b"tampered").unwrap();
        assert!(!stage_reuse_ok(&vdir, &pkg), "mismatched stage must not be reused");
        assert!(exact_version_identity(&p, &vdir, "0.5.0"));
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        assert!(!exact_version_identity(&p, &outside, "0.5.0"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retirement_decision_is_the_production_seam() {
        // Exercises the SAME production predicate the failure closure uses —
        // never a test-local copy.
        assert!(retire_failed_stage(true, true), "fresh interrupted stage may be cleaned");
        assert!(!retire_failed_stage(true, false), "reused pre-existing or current runtime must survive a failed apply");
        assert!(!retire_failed_stage(false, true), "setup/rollback never retire update stages");
        assert!(!retire_failed_stage(false, false));
    }

    #[test]
    fn strict_receipt_grammar_negatives() {
        let root = fixture("grammar");
        let p = test_paths(&root);
        for (content, tag) in [
            ("version=0.4.0\n", "bare version without activation proof fields"),
            ("version=0.4.0 activated_at=123", "truncated — missing newline"),
            ("version=0.4.0 activated_at=\n", "empty epoch"),
            ("version=0.4.0 activated_at=12x\n", "non-digit epoch"),
            ("version=0.4.0 activated_at=123\nextra garbage\n", "suffixed content"),
            ("version=0.4.0 activated_at=123 junk\n", "junk after digits"),
        ] {
            make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "receiptless");
            let vdir = p.versions.join("0.4.0");
            fs::write(activation_marker(&vdir), content).unwrap();
            assert!(!valid_activation(&vdir, "0.4.0"), "{tag} must not be proof");
            fs::remove_file(activation_marker(&vdir)).unwrap();
        }
        // Positive control: exact writer grammar is proof.
        let vdir = p.versions.join("0.4.0");
        fs::write(activation_marker(&vdir), "version=0.4.0 activated_at=123\n").unwrap();
        assert!(valid_activation(&vdir, "0.4.0"), "exact writer output must be proof");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pending_coexisting_with_activated_is_never_proven() {
        let root = fixture("incoherent");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        let vdir = p.versions.join("0.4.0");
        assert!(valid_activation(&vdir, "0.4.0"));
        // Incoherent transition state: both markers — never proof.
        fs::write(pending_marker(&vdir), "version=0.4.0\n").unwrap();
        assert!(!valid_activation(&vdir, "0.4.0"), "pending+activated conflict is unproven");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn redirected_receipt_is_not_proof() {
        let root = fixture("receiptlink");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "receiptless");
        let vdir = p.versions.join("0.4.0");
        let elsewhere = root.join("receipt-elsewhere");
        fs::write(&elsewhere, "version=0.4.0 activated_at=123\n").unwrap();
        std::os::unix::fs::symlink(&elsewhere, activation_marker(&vdir)).unwrap();
        assert!(!valid_activation(&vdir, "0.4.0"), "a linked receipt is never proof even with perfect content");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_proof_write_keeps_pending() {
        // record_activation cannot land proof when the receipt path is
        // obstructed — pending must survive, so the state stays incoherent
        // and never qualifies.
        let root = fixture("writefail");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "pending");
        let vdir = p.versions.join("0.4.0");
        // Obstruct the receipt path with a directory — writes fail.
        fs::create_dir(activation_marker(&vdir)).unwrap();
        record_activation(&vdir.join("bin"), "0.4.0");
        assert!(pending_marker(&vdir).exists(), "pending must survive a failed proof write");
        assert!(!valid_activation(&vdir, "0.4.0"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn successful_activation_clears_pending_and_proves() {
        let root = fixture("activate");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "pending");
        let vdir = p.versions.join("0.4.0");
        record_activation(&vdir.join("bin"), "0.4.0");
        assert!(!pending_marker(&vdir).exists(), "pending is consumed by successful proof");
        assert!(valid_activation(&vdir, "0.4.0"), "the writer's own output validates");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn noop_decision_requires_proof_not_pointer() {
        // The production seam: current pointer + byte-identical tree but
        // unproven activation is NOT a no-op — the canonical activation path
        // must run instead.
        let root = fixture("noop");
        let p = test_paths(&root);
        make_version(&p, "0.5.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "receiptless");
        let vdir = p.versions.join("0.5.0");
        let cur = Some("0.5.0".to_string());
        assert!(!already_active_noop(&cur, &vdir, "0.5.0"), "unproven current is never a no-op");
        record_activation(&vdir.join("bin"), "0.5.0");
        assert!(already_active_noop(&cur, &vdir, "0.5.0"), "proven current is the exact no-op");
        assert!(!already_active_noop(&Some("0.4.0".into()), &vdir, "0.5.0"), "different current is not a no-op");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn setup_custody_refuses_sibling_alias_before_mutation() {
        // An in-root alias to a sibling with unrelated bytes must be refused
        // BEFORE any mkdir, invalidation or copy — proof and bytes of the
        // sibling remain untouched.
        let root = fixture("setupalias");
        let p = test_paths(&root);
        make_version(&p, "0.4.0", &all_bin_refs().iter().map(String::as_str).collect::<Vec<_>>(), "proven");
        let sibling_receipt = fs::read(activation_marker(&p.versions.join("0.4.0"))).unwrap();
        std::os::unix::fs::symlink(p.versions.join("0.4.0"), p.versions.join("0.5.0")).unwrap();
        assert!(check_pre_mutation_custody(&p, &p.versions.join("0.5.0"), "0.5.0").is_err(),
            "alias must be refused before mutation");
        assert!(check_pre_mutation_custody(&p, &p.versions.join("0.4.0"), "0.4.0").is_ok(),
            "genuine directory passes custody");
        assert!(check_pre_mutation_custody(&p, &p.versions.join("0.6.0"), "0.6.0").is_ok(),
            "not-yet-existing fresh directory passes custody");
        assert_eq!(fs::read(activation_marker(&p.versions.join("0.4.0"))).unwrap(), sibling_receipt,
            "sibling proof untouched");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn incomplete_target_matrix_is_explicit_refusal() {
        let root = fixture("missingcli");
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        assert!(require_complete_target(&bin).is_err(), "empty target refuses");
        write_real_file(&bin.join(bin_file("reposuite")), b"x");
        assert!(require_complete_target(&bin).is_err(),
            "CLI-only is NOT a complete target — daemons required");
        // Every required artifact present but one empty — still not a runtime.
        for f in expected_binaries() {
            write_real_file(&bin.join(&f), b"x");
        }
        fs::write(bin.join(expected_binaries().iter().next().unwrap()), b"").unwrap();
        assert!(require_complete_target(&bin).is_err(), "an empty artifact is not a runtime");
        write_real_file(&bin.join(expected_binaries().iter().next().unwrap()), b"x");
        assert!(require_complete_target(&bin).is_ok(), "all three real non-empty artifacts pass");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn receipt_writer_replaces_redirect_without_following() {
        use std::os::unix::fs::symlink;
        let root = fixture("redirwrite");
        let vdir = root.join("0.5.0");
        fs::create_dir_all(&vdir).unwrap();
        // A preexisting redirected .pending must never carry the write to
        // its foreign target — rename replaces the leaf itself.
        let foreign = root.join("foreign-target");
        fs::write(&foreign, b"foreign").unwrap();
        symlink(&foreign, pending_marker(&vdir)).unwrap();
        record_pending(&vdir, "0.5.0");
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign", "foreign object untouched");
        let meta = fs::symlink_metadata(pending_marker(&vdir)).unwrap();
        assert!(meta.is_file() && !meta.file_type().is_symlink(), "receipt is now an ordinary leaf");
        assert_eq!(fs::read_to_string(pending_marker(&vdir)).unwrap(), "version=0.5.0\n");
        // Same for the activation receipt.
        symlink(&foreign, activation_marker(&vdir)).unwrap();
        record_activation(&vdir.join("bin"), "0.5.0");
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign", "activation write never follows a redirect");
        let meta = fs::symlink_metadata(activation_marker(&vdir)).unwrap();
        assert!(meta.is_file() && !meta.file_type().is_symlink());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn redirected_temp_leaf_is_never_written_through() {
        use std::os::unix::fs::symlink;
        let root = fixture("redirtemp");
        let vdir = root.join("0.5.0");
        fs::create_dir_all(&vdir).unwrap();
        // A preexisting REDIRECTED temp entry must never be opened by the
        // writer: the foreign target stays byte-untouched and publication
        // still succeeds through a fresh exclusive allocation.
        let foreign = root.join("foreign-temp-target");
        fs::write(&foreign, b"foreign").unwrap();
        symlink(&foreign, vdir.join(".pending.writing0")).unwrap();
        record_pending(&vdir, "0.5.0");
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign", "redirected temp never carries the write");
        assert_eq!(fs::read_to_string(pending_marker(&vdir)).unwrap(), "version=0.5.0\n",
            "publication still succeeds through a fresh exclusive temp");
        // Same control for the activation writer.
        symlink(&foreign, vdir.join(".activated.writing0")).unwrap();
        record_activation(&vdir.join("bin"), "0.5.0");
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign", "activation temp redirect never followed");
        let meta = fs::symlink_metadata(activation_marker(&vdir)).unwrap();
        assert!(meta.is_file() && !meta.file_type().is_symlink(), "published receipt is an ordinary leaf");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_temp_collision_never_truncated() {
        let root = fixture("staletemp");
        let vdir = root.join("0.5.0");
        fs::create_dir_all(&vdir).unwrap();
        // A stale ORDINARY temp leftover is a collision — never truncated,
        // never published; the writer allocates the next exclusive name.
        fs::write(vdir.join(".pending.writing0"), b"stale-garbage").unwrap();
        record_pending(&vdir, "0.5.0");
        assert_eq!(fs::read(vdir.join(".pending.writing0")).unwrap(), b"stale-garbage",
            "preexisting temp content untouched");
        assert_eq!(fs::read_to_string(pending_marker(&vdir)).unwrap(), "version=0.5.0\n");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dangling_pending_is_never_absent() {
        use std::os::unix::fs::symlink;
        let root = fixture("danglepending");
        let vdir = root.join("0.5.0");
        fs::create_dir_all(&vdir).unwrap();
        fs::write(activation_marker(&vdir), "version=0.5.0 activated_at=1700000000\n").unwrap();
        // A DANGLING redirect — exists() would report it absent; strict
        // inspection must still refuse proof.
        symlink(root.join("nonexistent-target"), pending_marker(&vdir)).unwrap();
        assert!(!valid_activation(&vdir, "0.5.0"), "dangling pending is incoherent, never proof");
        fs::remove_file(pending_marker(&vdir)).unwrap();
        assert!(valid_activation(&vdir, "0.5.0"), "explicitly absent pending passes");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn activation_with_unclearable_pending_never_proves() {
        let root = fixture("unclearable");
        let vdir = root.join("0.5.0");
        fs::create_dir_all(&vdir).unwrap();
        // Pending as a DIRECTORY — remove_file cannot clear it. The write
        // itself succeeds and does not panic, but the coexisting state
        // must never qualify as proven.
        fs::create_dir(pending_marker(&vdir)).unwrap();
        record_activation(&vdir.join("bin"), "0.5.0");
        assert!(fs::symlink_metadata(activation_marker(&vdir)).is_ok(), "proof write landed");
        assert!(!valid_activation(&vdir, "0.5.0"), "uncleared pending keeps the state unproven");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn staged_tree_admission_matrix() {
        let root = fixture("stagematrix");
        let pkg = root.join("pkg");
        fs::create_dir_all(&pkg).unwrap();
        for f in OWNED_BINS { write_real_file(&pkg.join(bin_file(f)), b"daemon-bytes"); }
        let vdir = root.join("0.5.0");
        let bin = vdir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        // CLI-only stage — missing daemons refuse admission.
        fs::copy(env::current_exe().unwrap(), bin.join(bin_file("reposuite"))).unwrap();
        assert!(!version_complete(&vdir), "CLI-only stage is incomplete");
        assert!(!stage_reuse_ok(&vdir, &pkg), "CLI-only never reuses");
        // Complete byte-identical stage passes both predicates.
        for f in OWNED_BINS {
            fs::copy(pkg.join(bin_file(f)), bin.join(bin_file(f))).unwrap();
        }
        assert!(version_complete(&vdir), "complete staged tree admits");
        assert!(stage_reuse_ok(&vdir, &pkg), "byte-identical complete stage reuses");
        // Foreign bytes in one daemon refuse reuse.
        fs::write(bin.join(bin_file(OWNED_BINS[0])), b"tampered").unwrap();
        assert!(!stage_reuse_ok(&vdir, &pkg), "substituted bytes never reuse");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn flock_excludes_a_second_holder_while_held() {
        // The production mechanism itself: a second nonblocking flock on an
        // independent descriptor of the same file fails while the first hold
        // lives, and succeeds after release — kernel custody, no Drop reliance.
        use std::os::unix::io::AsRawFd;
        let root = fixture("flock");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("lock");
        let f1 = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).unwrap();
        assert_eq!(unsafe { libc::flock(f1.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        let f2 = fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        assert_ne!(unsafe { libc::flock(f2.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0,
            "second holder must be excluded while the first is held");
        drop(f1);
        assert_eq!(unsafe { libc::flock(f2.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0,
            "release of the first holder — including process-death release — frees the lock");
        fs::remove_dir_all(root).unwrap();
    }
}
