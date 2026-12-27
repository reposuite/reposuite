use super::*;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;

// Serialize CLI service changes across snapshot, both starts and recovery.
pub fn lock(p: &Paths) -> fs::File {
    let file = fs::File::open(&p.root).unwrap_or_else(|e| die(&e.to_string()));
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        die("another runtime change is in progress");
    }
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
    store: PathBuf,
    backup: PathBuf,
    previous: Option<fs::File>,
}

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

impl Migration {
    pub fn begin(p: &Paths) -> io::Result<Self> {
        let store = p.gateway.join("store").canonicalize()?;
        // Gateway locateBackup derives the sibling from the resolved store.
        let mut name = store.as_os_str().to_owned();
        name.push(".v3-backup");
        let backup = PathBuf::from(name).join("host.sqlite3");
        // Pin the inode so a retained snapshot can never look freshly published.
        let previous = published(&backup)?;
        Ok(Self {
            store,
            backup,
            previous,
        })
    }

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
        fs::File::open(&failed)?.sync_all()?;
        let a = std::ffi::CString::new(failed.as_os_str().as_encoded_bytes())?;
        let b = std::ffi::CString::new(self.store.as_os_str().as_encoded_bytes())?;
        if unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_EXCHANGE,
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
}
