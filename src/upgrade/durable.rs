use super::*;

#[cfg(unix)]
pub fn sync_dir(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

// Include new ancestors (first setup, a new systemd wants directory, etc).
#[cfg(unix)]
pub fn sync_dirs(path: &Path) -> io::Result<()> {
    for dir in path.ancestors().filter(|d| !d.as_os_str().is_empty()) {
        sync_dir(dir)?;
    }
    Ok(())
}

pub fn sync_file(path: &Path) -> io::Result<()> {
    // FlushFileBuffers needs a write handle.
    fs::OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(path)?
        .sync_all()
}

// Called with the private workers gone. Include SQLite sidecars and any
// nested store files. On Windows publish the whole tree by write-through move.
pub fn sync_tree(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            sync_file(&entry.path())?;
        } else {
            return Err(io::Error::other("unexpected file in staged generation"));
        }
    }
    #[cfg(unix)]
    sync_dir(path)?;
    Ok(())
}

pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::rename(from, to)?;
        sync_dir(to.parent().unwrap())
    }
    #[cfg(windows)]
    windows::move_file(from, to)
}

// Sibling temp file. Neither publication nor replay ever truncates live data.
pub fn write(path: &Path, contents: &[u8]) -> io::Result<()> {
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let tmp = path.with_file_name(format!(".reposuite-{id}.tmp"));
    #[cfg(unix)]
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    #[cfg(windows)]
    let mut file = service_windows::create_private_file(&tmp)?;
    let result = (|| {
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub fn remove(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        // A lost unlink must not resurrect a completed transaction.
        let done = path.with_file_name(".reposuite-unlinked");
        match windows::move_file(path, &done) {
            Ok(()) => {
                let _ = fs::remove_file(done);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        match fs::remove_file(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        sync_dir(path.parent().unwrap())
    }
}
