use super::*;
use rusqlite::{Connection, OpenFlags};
use std::io;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

// Serialize CLI service changes across snapshot, both starts and recovery.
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
    let file = fs::OpenOptions::new().read(true).write(true).create(true).open(path)
        .unwrap_or_else(|e| die(&e.to_string()));
    windows::lock_file(&file, true).unwrap_or_else(|_| die("another runtime change is in progress"));
    file
}

pub fn private_paths(id: &str) -> Paths {
    let mut p = paths();
    p.root = p.socket.parent().unwrap().join(format!("check-{id}"));
    p.socket = p.root.join("gateway.sock");
    p.gateway = p.root.join("gateway");
    p.relay = p.root.join("relay");
    p
}

pub struct Migration {
    #[cfg(unix)]
    store: PathBuf,
    backup: PathBuf,
    previous: Option<fs::File>,
    #[cfg(unix)]
    installation_id: String,
}

#[cfg(unix)]
fn published(path: &Path) -> io::Result<Option<fs::File>> {
    let dir = path.parent().unwrap();
    if !dir.try_exists()? {
        return Ok(None);
    }
    let safe = |m: &fs::Metadata| m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || !safe(&meta) {
        return Err(io::Error::other("unsafe snapshot directory"));
    }
    match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => {
            let m = f.metadata()?;
            if !m.is_file() || !safe(&m) || m.nlink() != 1 || m.len() == 0 {
                return Err(io::Error::other("unsafe gateway snapshot"));
            }
            Ok(Some(f))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
fn published(path: &Path) -> io::Result<Option<fs::File>> {
    let dir = path.parent().unwrap();
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_dir() || meta.file_type().is_symlink() { return Err(io::Error::other("unsafe snapshot directory")); }
    windows::reject_symlink(path)?;
    match fs::File::open(path) {
        Ok(f) if f.metadata()?.is_file() && f.metadata()?.len() > 0 => Ok(Some(f)),
        Ok(_) => Err(io::Error::other("unsafe gateway snapshot")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn database(path: &Path, snapshot: bool) -> io::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = if snapshot {
        // The private VACUUM copy is standalone. Do not create WAL/SHM sidecars.
        let mut uri = url::Url::from_file_path(path)
            .map_err(|_| io::Error::other("invalid snapshot path"))?;
        uri.set_query(Some("immutable=1"));
        Connection::open_with_flags(uri.as_str(), flags | OpenFlags::SQLITE_OPEN_URI)
    } else {
        // Read the committed WAL view of the stopped installation.
        Connection::open_with_flags(path, flags)
    }
    .map_err(io::Error::other)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")
        .map_err(io::Error::other)?;
    Ok(db)
}

fn installation(db: &Connection) -> io::Result<String> {
    let id: String = db
        .query_row(
            "SELECT installation_id FROM rsg_installation WHERE singleton_id=1
         AND (SELECT count(*) FROM rsg_installation)=1",
            [],
            |row| row.get(0),
        )
        .map_err(|e| io::Error::other(format!("cannot read installation_id: {e}")))?;
    if id.len() != 36 || !id.starts_with("ins_") {
        return Err(io::Error::other("invalid installation_id"));
    }
    Ok(id)
}

#[cfg(unix)]
fn validate_snapshot(path: &Path, expected: &str) -> io::Result<()> {
    let db = database(path, true)?;
    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|e| io::Error::other(format!("SQLite integrity check failed: {e}")))?;
    if integrity != "ok" {
        return Err(io::Error::other("SQLite integrity check failed"));
    }
    let (product, version): (String, i64) = db
        .query_row(
            "SELECT product, schema_version FROM rsg_meta WHERE singleton_id=1
         AND (SELECT count(*) FROM rsg_meta)=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| io::Error::other(format!("invalid rsg_meta: {e}")))?;
    if product != "reposuite-gateway" {
        return Err(io::Error::other(
            "snapshot product must be reposuite-gateway",
        ));
    }
    if version != 3 {
        return Err(io::Error::other("snapshot schema_version must be 3"));
    }
    if installation(&db)? != expected {
        return Err(io::Error::other(
            "snapshot installation_id differs from pre-upgrade store",
        ));
    }
    Ok(())
}

impl Migration {
    pub fn begin(p: &Paths) -> io::Result<Self> {
        let store = p.gateway.join("store").canonicalize()?;
        // Gateway locateBackup derives the sibling from the resolved store.
        let mut name = store.as_os_str().to_owned();
        name.push(".v3-backup");
        let backup = PathBuf::from(name).join("host.sqlite3");
        // Pin the inode so a retained snapshot can never look freshly published.
        let previous = published(&backup)?;
        let installation_id = installation(&database(&store.join("host.sqlite3"), false)?)?;
        #[cfg(windows)]
        let _ = installation_id;
        Ok(Self {
            #[cfg(unix)]
            installation_id,
            #[cfg(unix)]
            store,
            backup,
            previous,
        })
    }

    #[cfg(unix)]
    pub fn recover(&self) -> io::Result<()> {
        let Some(mut src) = published(&self.backup)? else {
            if self.previous.is_some() {
                return Err(io::Error::other("lost snapshot"));
            }
            return Ok(());
        };
        if let Some(old) = &self.previous {
            let (a, b) = (old.metadata()?, src.metadata()?);
            if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
                return Ok(());
            }
        }
        // Exchange whole directories so WAL, SHM and any RC-only files stay
        // together for diagnosis. Never expose a half-restored store to beta.
        let failed = self.store.with_file_name(format!(
            "failed-{}-{}",
            std::process::id(),
            src.metadata()?.ino()
        ));
        fs::DirBuilder::new().mode(0o700).create(&failed)?;
        let mut dst = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(failed.join("host.sqlite3"))?;
        io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        drop(dst);
        validate_snapshot(&failed.join("host.sqlite3"), &self.installation_id).map_err(|e| {
            io::Error::other(format!(
                "snapshot rejected: {e}. Store unchanged, inspect {}",
                failed.display()
            ))
        })?;
        fs::File::open(&failed)?.sync_all()?;
        let a = std::ffi::CString::new(failed.as_os_str().as_encoded_bytes())?;
        let b = std::ffi::CString::new(self.store.as_os_str().as_encoded_bytes())?;
        // The self-contained musl target lacks the renameat2 wrapper.
        // Both C strings remain alive through the synchronous syscall.
        if unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD as libc::c_long,
                a.as_ptr(),
                libc::AT_FDCWD as libc::c_long,
                b.as_ptr(),
                libc::RENAME_EXCHANGE as libc::c_ulong,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        fs::File::open(self.store.parent().unwrap())?.sync_all()?;
        eprintln!(
            "reposuite: restored gateway snapshot, failed store at {}",
            failed.display()
        );
        Ok(())
    }
    #[cfg(windows)]
    pub fn recover(&self) -> io::Result<()> {
        if published(&self.backup)?.is_none() && self.previous.is_none() { return Ok(()); }
        Err(io::Error::new(io::ErrorKind::Unsupported, "upgrade snapshot recovery is not yet supported on Windows"))
    }

}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn refuses(reason: &str, edit: &str) {
        let mut p = paths();
        p.gateway = env::temp_dir().join(format!("rs-recover-{}-{reason}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&p.gateway)
            .unwrap();
        let store = p.gateway.join("store");
        let live = store.join("host.sqlite3");
        mkdir700(&store);
        let beta = Connection::open(&live).unwrap();
        beta.execute_batch("
            CREATE TABLE rsg_meta(singleton_id INTEGER PRIMARY KEY, product TEXT, schema_version INTEGER);
            INSERT INTO rsg_meta VALUES(1,'reposuite-gateway',3);
            CREATE TABLE rsg_installation(singleton_id INTEGER PRIMARY KEY, installation_id TEXT);
            INSERT INTO rsg_installation VALUES(1,'ins_0123456789abcdef0123456789abcdef');
            CREATE TABLE payload(value TEXT);
            INSERT INTO payload VALUES('original');").unwrap();
        drop(beta);
        let migration = Migration::begin(&p).unwrap();
        let backup = &migration.backup;
        mkdir700(backup.parent().unwrap());
        fs::copy(&live, backup).unwrap();
        fs::set_permissions(backup, fs::Permissions::from_mode(0o600)).unwrap();
        Connection::open(&live)
            .unwrap()
            .execute_batch("UPDATE rsg_meta SET schema_version=15")
            .unwrap();
        if edit.is_empty() {
            // Damage the payload b-tree without changing either authority row.
            use std::os::unix::fs::FileExt;
            let db = Connection::open(backup).unwrap();
            let offset:i64 = db.query_row("SELECT (rootpage-1)*page_size FROM sqlite_schema, pragma_page_size WHERE name='payload'", [], |r|r.get(0)).unwrap();
            drop(db);
            fs::OpenOptions::new()
                .write(true)
                .open(backup)
                .unwrap()
                .write_all_at(&[0xff], offset as u64)
                .unwrap();
        } else {
            Connection::open(backup)
                .unwrap()
                .execute_batch(edit)
                .unwrap();
        }
        let before = [&live, backup].map(|path| {
            (
                fs::metadata(path.parent().unwrap()).unwrap().ino(),
                fs::read(path).unwrap(),
            )
        });
        let error = migration.recover().unwrap_err().to_string();
        assert!(
            error.contains(reason) && error.contains("Store unchanged"),
            "{error}"
        );
        for (path, (inode, bytes)) in [&live, backup].into_iter().zip(before) {
            assert_eq!(fs::metadata(path.parent().unwrap()).unwrap().ino(), inode);
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        fs::remove_dir_all(p.gateway).unwrap();
    }

    #[test]
    fn wrong_product() {
        refuses("product", "UPDATE rsg_meta SET product='other'");
    }

    #[test]
    fn wrong_version() {
        refuses("schema_version", "UPDATE rsg_meta SET schema_version=15");
    }

    #[test]
    fn wrong_installation() {
        refuses(
            "installation_id",
            "UPDATE rsg_installation SET installation_id='ins_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'",
        );
    }

    #[test]
    fn corrupt_payload() {
        refuses("integrity check", "");
    }
}
