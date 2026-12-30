use super::*;
mod cutover;
pub(super) mod durable;
pub use cutover::recover;
use cutover::Pending;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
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

#[cfg(windows)]
pub use scheduled::scheduled_start;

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
    // Even a racing systemd start must cross the selector barrier. A
    // process death between rename and dirsync can leave it visible.
    #[cfg(unix)]
    if slot.is_some() {
        durable::sync_dir(&p.root)?;
    }
    let dir = store(p, slot.as_deref());
    if slot.is_some_and(|s| s.contains('~')) && !dir.join(DB).is_file() {
        return Err(io::Error::other("selected store is missing"));
    }
    Ok(dir)
}

pub fn detach(p: &Paths) -> io::Result<()> {
    if selector(&p.current)?.is_some() {
        durable::rename(&p.current, &p.root.join("detached"))?;
    }
    Ok(())
}

fn data_version(db: &Connection) -> io::Result<i64> {
    db.query_row("PRAGMA data_version", [], |r| r.get(0))
        .map_err(io::Error::other)
}

struct Source {
    path: PathBuf,
    reader: Option<SnapshotDb>,
}

struct SnapshotDb {
    db: Connection,
    version: i64,
    #[cfg(unix)]
    file: fs::Metadata,
}

impl Source {
    fn copy(dir: &Path, dest: &Path, required: bool) -> io::Result<Self> {
        if dir.with_file_name(".store.swap-journal").try_exists()? {
            return Err(io::Error::other("unfinished gateway store swap"));
        }
        let path = dir.join(DB);
        if !path.try_exists()? {
            if required || (dir.try_exists()? && fs::read_dir(dir)?.next().is_some()) {
                return Err(io::Error::other("missing gateway database"));
            }
            return Ok(Self { path, reader: None });
        }
        #[cfg(unix)]
        let file = fs::symlink_metadata(&path)?;
        let db = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(io::Error::other)?;
        // Defer on contention instead of extending the service stop.
        db.busy_timeout(Duration::ZERO).map_err(io::Error::other)?;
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
            reader: Some(SnapshotDb {
                db,
                version,
                #[cfg(unix)]
                file,
            }),
        })
    }

    // Reserve SQLite's writer slot *before* sampling data_version. A
    // concurrent commit either precedes this transaction and invalidates
    // the copy, or cannot happen until the caller drops the guard.
    fn fence(&self) -> io::Result<Option<Transaction<'_>>> {
        let guard = self
            .reader
            .as_ref()
            .map(|source| Transaction::new_unchecked(&source.db, TransactionBehavior::Immediate))
            .transpose()
            .map_err(io::Error::other)?;
        self.unchanged()?;
        Ok(guard)
    }

    fn retire(self) -> io::Result<()> {
        // Recheck on the original connection after public health. Never
        // delete a store changed since backup, even after a successful swap.
        let Some(source) = &self.reader else {
            return Err(io::Error::other("missing source database"));
        };
        // Exclude other connections even in WAL mode. Detach the directory
        // under lock, then close SQLite before deleting the files. If the
        // filesystem refuses the rename, leave the store in place.
        source
            .db
            .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE")
            .map_err(io::Error::other)?;
        self.unchanged()?;
        let dir = self.path.parent().unwrap();
        let retired = dir.with_file_name(".retired-store");
        fs::rename(dir, &retired)?;
        drop(self);
        fs::remove_dir_all(retired)
    }

    fn unchanged(&self) -> io::Result<()> {
        let same = match &self.reader {
            Some(source) => {
                let file = fs::symlink_metadata(&self.path)?;
                if !file.is_file() {
                    return Err(io::Error::other("invalid gateway database"));
                }
                // Unix allows replacing an open file under our connection.
                #[cfg(unix)]
                if file.dev() != source.file.dev() || file.ino() != source.file.ino() {
                    return Err(io::Error::other("gateway database replaced"));
                }
                data_version(&source.db)? == source.version
            }
            None => !self.path.try_exists()?,
        };
        if same {
            Ok(())
        } else {
            Err(io::Error::other("gateway changed since snapshot"))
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
    let mut staged = Scratch::new(p.versions.join(format!(".stage-{slot}")))?;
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
    let service = Service::plan(p)?;
    #[cfg(windows)]
    fs::write(staged.path.join("service-task"), service.candidate())?;
    durable::sync_tree(&staged.path)?;
    let generation = p.versions.join(&slot);
    durable::rename(&staged.path, &generation)?;
    staged.path = generation;
    #[cfg(unix)]
    durable::sync_dirs(&p.root)?;

    let pending = Pending { slot, service };
    pending.commit(p, &mut staged, &reader)?;
    if reinstall && previous.is_some() {
        durable::remove(&p.root.join("detached"))?;
    }
    pending.admit(p)?;
    if generated {
        if let Err(e) = reader.retire() {
            eprintln!(
                "reposuite: cannot remove superseded {}: {e}",
                source.display()
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
fn publish(p: &Paths, slot: &str, tmp: &Path, source: &Source) -> io::Result<()> {
    std::os::unix::fs::symlink(p.versions.join(slot).canonicalize()?, tmp)?;
    durable::sync_dir(&p.root)?;
    let _writer = source.fence()?;
    fs::rename(tmp, &p.current)?;
    confirm(p, slot)
}

#[cfg(unix)]
fn confirm(p: &Paths, _slot: &str) -> io::Result<()> {
    durable::sync_dir(&p.root)
}

#[cfg(unix)]
fn disarm(p: &Paths) -> io::Result<()> {
    durable::remove(&p.units.join("default.target.wants").join(RECOVERY))?;
    durable::remove(&p.units.join(RECOVERY))
}

#[cfg(unix)]
const RECOVERY: &str = "reposuite-recover.service";

#[cfg(unix)]
type Service = Snapshot;

#[cfg(unix)]
impl Service {
    fn plan(p: &Paths) -> io::Result<Self> {
        if !systemd_ok() {
            return Err(io::Error::other(
                "systemd --user unavailable — activation skipped",
            ));
        }
        fs::create_dir_all(p.units.join("default.target.wants"))?;
        snapshot(p)
    }

    fn prepare(&self, p: &Paths, generation: &Path) -> io::Result<()> {
        // Independent of current, gateway.env and any partially retired
        // unit. Type=simple lets replay synchronously restart old units.
        let unit = format!(
            r#"[Unit]
Description=Recover interrupted RepoSuite update
After=reposuited.service reposuite-gateway.service reposuite-relay.service

[Service]
Type=simple
Environment="XDG_DATA_HOME={}"
Environment="XDG_CONFIG_HOME={}"
ExecStart="{}/bin/reposuite" recover-update
Restart=on-failure
RestartSec=3
"#,
            p.root.parent().unwrap().display(),
            p.units.parent().unwrap().parent().unwrap().display(),
            generation.display()
        );
        durable::write(&p.units.join(RECOVERY), unit.as_bytes())?;
        let wants = p.units.join("default.target.wants");
        std::os::unix::fs::symlink(format!("../{RECOVERY}"), wants.join(RECOVERY))?;
        durable::sync_dirs(&wants)?;

        let mut removed = Vec::new();
        for old in OLD_UNITS {
            let path = p.units.join(old);
            if path.try_exists()? {
                if !svc("disable", &["--now", old]) {
                    return Err(io::Error::other("cannot retire old user service"));
                }
                durable::remove(&path)?;
                removed.push(old);
            }
        }
        // Pin ExecStart to the candidate, never to current: public_store
        // rejects it until the selector points to it. Reload *before*
        // stopping so the stop also drains starts using the old definition.
        write_unit(p, &generation.join("bin"))?;
        if !svc("daemon-reload", &[]) || !svc("enable", &["reposuited"]) {
            return Err(io::Error::other("cannot enable supervisor"));
        }
        durable::sync_dirs(&wants)?;
        if !svc("stop", &OWNED_UNITS) {
            return Err(io::Error::other("cannot stop previous supervisor"));
        }
        // A legacy start could have slipped between disable --now and
        // reload. Its definition is gone now. Fail closed if still live.
        for old in removed {
            let status = Command::new("systemctl")
                .args(["--user", "is-active", old])
                .output()?;
            if !matches!(
                String::from_utf8_lossy(&status.stdout).trim(),
                "inactive" | "failed"
            ) {
                return Err(io::Error::other("legacy service did not stop"));
            }
        }
        let orphans = owned_pids(p);
        if !orphans.is_empty() {
            kill_pids(&orphans);
            if !owned_pids(p).is_empty() {
                return Err(io::Error::other("could not terminate orphan processes"));
            }
        }
        Ok(())
    }

    fn restore(&self, p: &Paths, boot: bool) -> io::Result<()> {
        restore(p, self, boot)
    }

    fn start(&self, p: &Paths) -> io::Result<()> {
        if !svc("restart", &["reposuited"]) || !is_active("reposuited") || !health_wait(p) {
            return Err(io::Error::other("check reposuited.service"));
        }
        Ok(())
    }

    fn retire(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
mod scheduled;
#[cfg(windows)]
use scheduled::{confirm, disarm, publish, Service};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_wal_pages_are_copied_and_late_writes_invalidate_cutover() {
        let dir =
            Scratch::new(env::temp_dir().join(format!("snapshot-{}", std::process::id()))).unwrap();
        let original = dir.path.join("store");
        let dest = dir.path.join("copy");
        create_private_dir(&original).unwrap();
        create_private_dir(&dest).unwrap();
        let live = Connection::open(original.join(DB)).unwrap();
        live.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE edits (rev INTEGER); INSERT INTO edits VALUES (1);",
        )
        .unwrap();
        let source = Source::copy(&original, &dest, true).unwrap();
        let copy = Connection::open(dest.join(DB)).unwrap();
        let revision = |db: &Connection| {
            db.query_row("SELECT rev FROM edits", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(revision(&copy), 1);
        copy.execute_batch("UPDATE edits SET rev=2").unwrap();
        source.unchanged().unwrap();
        assert_eq!(revision(&live), 1);
        live.busy_timeout(Duration::ZERO).unwrap();
        let guard = source.fence().unwrap();
        let busy = live.execute_batch("UPDATE edits SET rev=3").unwrap_err();
        assert_eq!(
            busy.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        drop(guard);
        live.execute_batch("UPDATE edits SET rev=3").unwrap();
        assert!(source.fence().is_err());
        assert_eq!(revision(&live), 3);
        assert_eq!(revision(&copy), 2);
        drop(live);
        assert!(source.retire().is_err());
        assert_eq!(revision(&Connection::open(original.join(DB)).unwrap()), 3);
    }

    #[cfg(unix)]
    #[test]
    fn retirement_requires_an_idle_unchanged_wal_store() {
        let dir =
            Scratch::new(env::temp_dir().join(format!("retire-{}", std::process::id()))).unwrap();
        let original = dir.path.join("store");
        let dest = dir.path.join("copy");
        create_private_dir(&original).unwrap();
        create_private_dir(&dest).unwrap();
        let live = Connection::open(original.join(DB)).unwrap();
        live.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE edits (rev INTEGER)")
            .unwrap();
        let source = Source::copy(&original, &dest, true).unwrap();
        live.execute_batch("BEGIN IMMEDIATE; INSERT INTO edits VALUES (99)")
            .unwrap();
        assert!(source.retire().is_err());
        live.execute_batch("COMMIT").unwrap();
        drop(live);
        fs::remove_file(dest.join(DB)).unwrap();
        let source = Source::copy(&original, &dest, true).unwrap();
        drop(source.fence().unwrap());
        source.retire().unwrap();
        assert!(!original.exists());
        let copy = Connection::open(dest.join(DB)).unwrap();
        assert_eq!(
            copy.query_row("SELECT rev FROM edits", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            99
        );
    }

    #[cfg(unix)]
    #[test]
    fn retirement_cannot_delete_a_replacement_database() {
        let dir =
            Scratch::new(env::temp_dir().join(format!("replace-{}", std::process::id()))).unwrap();
        let original = dir.path.join("store");
        let dest = dir.path.join("copy");
        create_private_dir(&original).unwrap();
        create_private_dir(&dest).unwrap();
        let path = original.join(DB);
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE edits (rev INTEGER)")
            .unwrap();
        let source = Source::copy(&original, &dest, true).unwrap();
        fs::rename(&path, dir.path.join("old")).unwrap();
        fs::write(&path, "replacement").unwrap();
        assert!(source.fence().is_err());
        assert!(source.retire().is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "replacement");
    }

    #[test]
    fn pending_legacy_swap_is_not_an_empty_install() {
        let root =
            Scratch::new(env::temp_dir().join(format!("pending-swap-{}", std::process::id())))
                .unwrap();
        fs::write(root.path.join(".store.swap-journal"), "pending").unwrap();
        assert!(Source::copy(&root.path.join("store"), &root.path, false).is_err());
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
