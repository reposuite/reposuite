use super::*;
use rusqlite::{Connection, OpenFlags};
use std::io;
#[cfg(unix)]
use std::os::fd::AsRawFd;

// Serialize CLI service changes across snapshot, readiness and cutover.
#[cfg(unix)]
pub fn lock(p: &Paths) -> fs::File {
    let file = fs::File::open(&p.root).unwrap_or_else(|e| die(&e.to_string()));
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        die("another runtime change is in progress");
    }
    file
}

#[cfg(windows)]
pub fn lock(p: &Paths) -> fs::File {
    let path = p.root.join(".runtime.lock");
    windows::reject_symlink(&path).unwrap_or_else(|e| die(&e.to_string()));
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(path)
        .unwrap_or_else(|e| die(&e.to_string()));
    windows::lock_file(&file, true)
        .unwrap_or_else(|_| die("another runtime change is in progress"));
    file
}

const DB: &str = "host.sqlite3";

pub fn selector(path: &Path) -> io::Result<Option<String>> {
    #[cfg(unix)]
    let value = fs::read_link(path).and_then(|link| {
        link.file_name()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other("invalid generation link"))
    });
    #[cfg(windows)]
    let value = fs::read_to_string(path);
    match value {
        Ok(s) if valid_slot(&s) => Ok(Some(s)),
        Ok(_) => Err(io::Error::other("invalid generation selector")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn valid_slot(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_digit())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+~".contains(&b))
}

pub fn release(slot: &str) -> &str {
    slot.split('~').next().unwrap()
}

fn store(p: &Paths, slot: Option<&str>) -> PathBuf {
    match slot {
        Some(s) if s.contains('~') => p.versions.join(s).join("store"),
        _ => p.gateway.join("store"),
    }
}

// Public service entry. An unselected scheduled task (including one whose
// trigger raced publication) cannot use the durable connector.
pub fn public_store(p: &Paths) -> io::Result<PathBuf> {
    let slot = selector(&p.current)?;
    let exe = env::current_exe()?.canonicalize()?;
    if let Some(s) = &slot {
        if exe.parent() != Some(p.versions.join(s).join("bin").canonicalize()?.as_path()) {
            return Err(io::Error::other("supervisor generation is not active"));
        }
    } else if p.versions.try_exists()? && exe.starts_with(p.versions.canonicalize()?) {
        return Err(io::Error::other("no generation selected"));
    }
    let dir = store(p, slot.as_deref());
    if slot.is_some_and(|s| s.contains('~')) && !dir.join(DB).is_file() {
        return Err(io::Error::other("selected store is missing"));
    }
    Ok(dir)
}

pub fn detach(p: &Paths) -> io::Result<()> {
    if selector(&p.current)?.is_some() {
        fs::rename(&p.current, p.root.join("detached"))?;
    }
    Ok(())
}

fn data_version(db: &Connection) -> io::Result<i64> {
    db.query_row("PRAGMA data_version", [], |r| r.get(0))
        .map_err(io::Error::other)
}

struct Source {
    path: PathBuf,
    reader: Option<(Connection, i64)>,
}

impl Source {
    fn copy(dir: &Path, dest: &Path, required: bool) -> io::Result<Self> {
        let path = dir.join(DB);
        if !path.try_exists()? {
            if required || (dir.try_exists()? && fs::read_dir(dir)?.next().is_some()) {
                return Err(io::Error::other("missing gateway database"));
            }
            return Ok(Self { path, reader: None });
        }
        let db = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(io::Error::other)?;
        let version = data_version(&db)?;
        let target = dest.join(DB);
        #[cfg(unix)]
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&target)?;
        let mut out = Connection::open(target).map_err(io::Error::other)?;
        // One bounded attempt. Busy/locked is a deferral, never a partial copy.
        let backup = rusqlite::backup::Backup::new(&db, &mut out).map_err(io::Error::other)?;
        if backup.step(-1).map_err(io::Error::other)? != rusqlite::backup::StepResult::Done {
            return Err(io::Error::other("gateway snapshot busy"));
        }
        drop(backup);
        Ok(Self {
            path,
            reader: Some((db, version)),
        })
    }

    fn unchanged(&self) -> io::Result<()> {
        let exists = self.path.try_exists()?;
        let same = match &self.reader {
            Some((db, version)) => exists && data_version(db)? == *version,
            None => !exists,
        };
        if same {
            Ok(())
        } else {
            Err(io::Error::other("gateway changed during readiness, retry"))
        }
    }
}

struct Scratch {
    path: PathBuf,
    committed: bool,
}
impl Scratch {
    fn new(dir: PathBuf) -> io::Result<Self> {
        create_private_dir(&dir)?;
        Ok(Self {
            path: dir,
            committed: false,
        })
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Err(e) = fs::remove_dir_all(&self.path) {
            eprintln!("reposuite: cannot clean {}: {e}", self.path.display());
        }
    }
}

pub fn private_paths(id: &str) -> Paths {
    let mut p = paths();
    p.root = p.root.join(format!(".check-{id}"));
    p.socket = p.root.join("g.sock");
    p.gateway = p.root.join("gateway");
    p.relay = p.root.join("relay");
    p.env_file = p.root.join("gateway.env");
    p
}

fn prove(source: &Path, required: bool, generation: &Path) -> io::Result<Source> {
    let id = std::process::id().to_string();
    let check = private_paths(&id);
    #[cfg(unix)]
    let _scratch = Scratch::new(check.root.clone())?;
    #[cfg(windows)]
    let _scratch = {
        service_windows::create_gateway_directory(&check.root)?;
        Scratch {
            path: check.root.clone(),
            committed: false,
        }
    };
    create_private_dir(&check.gateway)?;
    create_private_dir(&check.relay)?;
    let copy = check.gateway.join("store");
    #[cfg(unix)]
    create_private_dir(&copy)?;
    #[cfg(windows)]
    service_windows::create_gateway_directory(&copy)?;
    let reader = Source::copy(source, &copy, required)?;
    let exe = generation
        .join("bin")
        .join(format!("reposuite{}", env::consts::EXE_SUFFIX));
    let status = Command::new(exe)
        .args(["supervise-check", &id])
        .stdin(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(
            "private readiness failed, previous installation unchanged",
        ));
    }
    if !copy.join(DB).is_file() {
        return Err(io::Error::other("candidate did not open a gateway store"));
    }
    fs::rename(copy, generation.join("store"))?;
    if env::var("REPOSUITE_FAULT_INJECT").as_deref() == Ok("before-admission") {
        return Err(io::Error::other("injected before admission"));
    }
    Ok(reader)
}

// Called from the private supervisor's monitor loop, while it owns both workers.
pub fn ready(p: &Paths, deadline: Instant) -> io::Result<bool> {
    match env::var("REPOSUITE_FAULT_INJECT").as_deref() {
        Ok("start") => return Err(io::Error::other("injected service failure")),
        Ok("health") => return Err(io::Error::other("injected health failure")),
        _ => (),
    }
    if Instant::now() >= deadline {
        return Err(io::Error::other("private health verification timed out"));
    }
    let Some(status) = cloud_status(p) else {
        return Ok(false);
    };
    if ["enabled", "paired", "online"]
        .iter()
        .any(|key| status[*key] != false)
    {
        return Err(io::Error::other("candidate cloud transport is not fenced"));
    }
    Ok(running_sessions(p) == 0)
}

fn sessions(p: &Paths, setup: bool) -> io::Result<()> {
    if setup
        && !is_active("reposuited")
        && !(cfg!(unix) && p.units.join(OLD_UNITS[1]).exists() && is_active("reposuite-relay"))
    {
        return Ok(());
    }
    let reason = if setup { "setup" } else { "activation" };
    match running_sessions(p) {
        0 => Ok(()),
        -1 => Err(io::Error::other(format!(
            "Relay state unknown — deferring {reason}"
        ))),
        n => Err(io::Error::other(format!(
            "{n} agent session(s) running — deferring {reason}"
        ))),
    }
}

pub fn apply(p: &Paths, bin: &Path, version: &str, setup: bool) -> io::Result<()> {
    sessions(p, setup)?;
    #[cfg(windows)]
    windows::reject_symlink(&p.versions)?;
    if !fs::symlink_metadata(&p.versions)?.is_dir() {
        return Err(io::Error::other("invalid versions directory"));
    }
    let current = selector(&p.current)?;
    let reinstall = current.is_none();
    let previous = match current {
        Some(s) => Some(s),
        None => selector(&p.root.join("detached"))?,
    };
    let source = store(p, previous.as_deref());
    let generated = previous.as_ref().is_some_and(|s| s.contains('~'));
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let slot = format!("{version}~{id}");
    let mut staged = Scratch::new(p.versions.join(&slot))?;
    let dest = staged.path.join("bin");
    create_private_dir(&dest)?;
    for name in OWNED_BINS {
        let file = format!("{name}{}", env::consts::EXE_SUFFIX);
        fs::copy(bin.join(&file), dest.join(&file))?;
    }
    fs::copy(
        env::current_exe()?,
        dest.join(format!("reposuite{}", env::consts::EXE_SUFFIX)),
    )?;
    if let Some(s) = &previous {
        fs::write(staged.path.join("previous"), s)?;
    }
    let reader = prove(&source, generated, &staged.path)?;
    sessions(p, setup)?;
    reader.unchanged()?;
    // Each platform returns success exactly at selector replacement.
    let service = cutover(p, &slot, &reader)?;
    staged.committed = true; // the selector now owns this generation
    drop(reader);
    if reinstall && previous.is_some() {
        let _ = fs::remove_file(p.root.join("detached"));
    }
    service.start(p).map_err(|e| {
        io::Error::other(format!(
            "committed {slot}, public service needs attention: {e}"
        ))
    })?;
    if generated {
        if let Err(e) = fs::remove_dir_all(&source) {
            eprintln!(
                "reposuite: cannot remove superseded {}: {e}",
                source.display()
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
struct Service;

#[cfg(unix)]
fn cutover(p: &Paths, slot: &str, source: &Source) -> io::Result<Service> {
    if !systemd_ok() {
        return Err(io::Error::other(
            "systemd --user unavailable — activation skipped",
        ));
    }
    let snap = snapshot(p)?;
    let swap = || {
        for old in OLD_UNITS {
            let path = p.units.join(old);
            if path.try_exists()? {
                if !svc("disable", &["--now", old]) {
                    return Err(io::Error::other("cannot retire old user service"));
                }
                fs::remove_file(path)?;
            }
        }
        if p.units.join(OWNED_UNITS[0]).try_exists()? && !svc("stop", &OWNED_UNITS) {
            return Err(io::Error::other("cannot stop previous supervisor"));
        }
        let orphans = owned_pids(p);
        if !orphans.is_empty() {
            kill_pids(&orphans);
            if !owned_pids(p).is_empty() {
                return Err(io::Error::other("could not terminate orphan processes"));
            }
        }
        write_unit(p, &p.current.join("bin"))?;
        if !svc("daemon-reload", &[]) || !svc("enable", &["reposuited"]) {
            return Err(io::Error::other("cannot enable supervisor"));
        }
        let tmp = p.root.join(format!(".current-{slot}"));
        std::os::unix::fs::symlink(p.versions.join(slot).canonicalize()?, &tmp)?;
        let result = source
            .unchanged()
            .and_then(|_| fs::rename(&tmp, &p.current));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    };
    if let Err(e) = swap() {
        if !restore(p, &snap) {
            return Err(io::Error::other(format!(
                "{e}, RECOVERY FAILED for previous runtime"
            )));
        }
        return Err(io::Error::other(format!("{e}, previous runtime restored")));
    }
    Ok(Service)
}

#[cfg(unix)]
impl Service {
    fn start(self, p: &Paths) -> io::Result<()> {
        if !svc("restart", &["reposuited"]) || !is_active("reposuited") || !health_wait(p) {
            return Err(io::Error::other("check reposuited.service"));
        }
        Ok(())
    }
}

#[cfg(windows)]
struct Service {
    old: Option<String>,
    candidate: String,
}

#[cfg(windows)]
fn cutover(p: &Paths, slot: &str, source: &Source) -> io::Result<Service> {
    use service_windows as task;
    let active = task::active(p);
    let old = if task::exists() {
        Some(task::current_name()?)
    } else {
        if active || selector(&p.current)?.is_some() {
            return Err(io::Error::other("cannot identify previous task"));
        }
        None
    };
    let generation = p.versions.join(slot);
    let exe = generation.join("bin/reposuite.exe");
    let candidate = task::prepare(&exe)?;
    let tmp = p.root.join(format!(".current-{slot}"));
    let mut disabled = false;
    let mut created_config = false;
    let mut swap = || {
        fs::write(generation.join("service-task"), &candidate)?;
        let mut marker = task::create_private_file(&tmp)?;
        marker.write_all(slot.as_bytes())?;
        marker.sync_all()?;
        drop(marker);
        if active {
            sessions(p, false)?;
        }
        source.unchanged()?;
        created_config = task::write_config(p)?;
        if let Some(name) = &old {
            task::enable(name, false)?;
            disabled = true;
            task::stop_named(name, p)?;
        }
        source.unchanged()?;
        windows::move_file(&tmp, &p.current)
    };
    if let Err(e) = swap() {
        let _ = fs::remove_file(tmp);
        let cleanup = task::remove_named(&candidate);
        if created_config {
            if let Err(err) = fs::remove_file(&p.env_file) {
                eprintln!("reposuite: could not remove new configuration: {err}");
            }
        }
        if disabled {
            let name = old.as_ref().unwrap();
            let restore = task::enable(name, true).and_then(|_| {
                if active {
                    task::start_named(name, p)
                } else {
                    Ok(())
                }
            });
            if let Err(err) = restore {
                return Err(io::Error::other(format!(
                    "{e}, RECOVERY FAILED for {name}: {err}"
                )));
            }
        }
        return Err(io::Error::other(format!(
            "{e}, previous task retained, candidate cleanup: {cleanup:?}"
        )));
    }
    Ok(Service { old, candidate })
}

#[cfg(windows)]
impl Service {
    fn start(self, p: &Paths) -> io::Result<()> {
        service_windows::start_named(&self.candidate, p)?;
        if !health_wait(p) {
            return Err(io::Error::other(format!(
                "health failed for {}",
                self.candidate
            )));
        }
        if let Some(name) = self.old {
            service_windows::remove_named(&name)
                .map_err(|e| io::Error::other(format!("remove disabled task {name}: {e}")))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_wal_pages_are_copied_and_late_writes_invalidate_cutover() {
        let dir =
            Scratch::new(env::temp_dir().join(format!("snapshot-{}", std::process::id()))).unwrap();
        let dest = dir.path.join("store");
        create_private_dir(&dest).unwrap();
        let live = Connection::open(dir.path.join(DB)).unwrap();
        live.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE edits (rev INTEGER); INSERT INTO edits VALUES (1);",
        )
        .unwrap();
        let source = Source::copy(&dir.path, &dest, true).unwrap();
        let copy = Connection::open(dest.join(DB)).unwrap();
        let revision = |db: &Connection| {
            db.query_row("SELECT rev FROM edits", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(revision(&copy), 1);
        copy.execute_batch("UPDATE edits SET rev=2").unwrap();
        source.unchanged().unwrap();
        assert_eq!(revision(&live), 1);
        live.execute_batch("UPDATE edits SET rev=3").unwrap();
        assert!(source.unchanged().is_err());
        assert_eq!(revision(&live), 3);
        assert_eq!(revision(&copy), 2);
    }

    #[test]
    fn missing_selected_store_is_never_reinitialized() {
        let dir =
            Scratch::new(env::temp_dir().join(format!("missing-store-{}", std::process::id())))
                .unwrap();
        let missing = dir.path.join("missing");
        assert!(Source::copy(&missing, &dir.path, true).is_err());
        let pending = Source::copy(&missing, &dir.path, false).unwrap();
        create_private_dir(&missing).unwrap();
        fs::write(missing.join(DB), b"created during first setup").unwrap();
        assert!(pending.unchanged().is_err());
    }
}
