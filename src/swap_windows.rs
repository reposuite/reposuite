use std::{ffi::{OsStr, OsString}, fs, io::{self, Write}, os::windows::ffi::{OsStrExt, OsStringExt}, path::{Component, Path, PathBuf}};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};

pub(crate) fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    if unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
        Err(io::Error::last_os_error())
    } else { Ok(()) }
}

fn journal_path(old: &Path) -> io::Result<PathBuf> {
    let mut name = OsString::from(".");
    name.push(old.file_name().ok_or_else(|| io::Error::other("invalid swap destination"))?);
    name.push(".swap-journal");
    Ok(old.with_file_name(name))
}
pub fn pending(old: &Path) -> io::Result<bool> { journal_path(old)?.try_exists() }
fn leaf(path: &Path) -> io::Result<&OsStr> {
    match (path.components().next(), path.components().nth(1)) {
        (Some(Component::Normal(name)), None) => Ok(name),
        _ => Err(io::Error::other("invalid swap journal name")),
    }
}
fn encode(name: &OsStr) -> Vec<u16> { name.encode_wide().collect() }
fn decode(value: &serde_json::Value) -> io::Result<OsString> {
    let array = value.as_array().ok_or_else(|| io::Error::other("invalid swap journal"))?;
    let chars = array.iter().map(|n| n.as_u64().and_then(|n| u16::try_from(n).ok()).ok_or_else(|| io::Error::other("invalid swap journal"))).collect::<io::Result<Vec<_>>>()?;
    if chars.contains(&0) { return Err(io::Error::other("invalid swap journal")); }
    Ok(OsString::from_wide(&chars))
}

// Callers hold the runtime lock. The immutable first record is flushed before
// either rename; later records are diagnostic. Recovery uses the names on disk
// because a crash can occur between a rename and recording its phase.
fn prepare(old: &Path, new: &Path, backup: &Path, retain_backup: bool) -> io::Result<fs::File> {
    let parent = old.parent().ok_or_else(|| io::Error::other("invalid swap destination"))?;
    if new.parent() != Some(parent) || backup.parent() != Some(parent) || old == new || old == backup || new == backup {
        return Err(io::Error::other("swap paths must be distinct siblings"));
    }
    let record = serde_json::json!({"old": encode(old.file_name().unwrap()), "new": encode(new.file_name().unwrap()), "backup": encode(backup.file_name().unwrap()), "phase": "prepared", "retain_backup": retain_backup});
    let journal = journal_path(old)?;
    let tmp = journal.with_extension("journal.tmp");
    let mut file = super::service_windows::create_private_file(&tmp)?;
    writeln!(file, "{record}")?;
    file.sync_all()?;
    drop(file);
    move_file(&tmp, &journal)?;
    fs::OpenOptions::new().append(true).open(journal)
}
fn phase(file: &mut fs::File, name: &str) -> io::Result<()> {
    writeln!(file, "{name}")?;
    file.sync_all()
}
fn exists(path: &Path) -> io::Result<bool> { path.try_exists() }

pub fn recover(old: &Path) -> io::Result<()> {
    let journal = journal_path(old)?;
    super::windows::reject_symlink(&journal)?;
    let content = match fs::read_to_string(&journal) {
        Ok(content) => content,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let tmp = journal.with_extension("journal.tmp");
            match fs::remove_file(tmp) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
            return Ok(());
        },
        Err(e) => return Err(e),
    };
    let record: serde_json::Value = serde_json::from_str(content.lines().next().unwrap_or(""))
        .map_err(|_| io::Error::other("invalid swap journal"))?;
    let old_name = decode(&record["old"])?;
    let new_name = decode(&record["new"])?;
    let backup_name = decode(&record["backup"])?;
    let (old_name, new_name, backup_name) = (Path::new(&old_name), Path::new(&new_name), Path::new(&backup_name));
    if leaf(old_name)? != old.file_name().unwrap() || leaf(new_name)? == leaf(old_name)? || leaf(backup_name)? == leaf(old_name)? || leaf(new_name)? == leaf(backup_name)? {
        return Err(io::Error::other("invalid swap journal paths"));
    }
    let mut prefix = OsString::from(".");
    prefix.push(old.file_name().unwrap());
    prefix.push(".");
    let parts = |name: &OsStr, suffix: &str| -> Option<Vec<u16>> {
        let units = encode(name);
        let prefix = encode(&prefix);
        let suffix: Vec<u16> = OsStr::new(suffix).encode_wide().collect();
        let middle = units.strip_prefix(prefix.as_slice())?.strip_suffix(suffix.as_slice())?;
        let separator = middle.iter().position(|c| *c == b'.' as u16)?;
        if separator == 0 || separator + 1 == middle.len() || !middle.iter().enumerate().all(|(i, c)| i == separator || (*c >= b'0' as u16 && *c <= b'9' as u16)) { return None; }
        Some(middle.to_vec())
    };
    let new_parts = parts(leaf(new_name)?, ".new");
    if new_parts.is_none() || new_parts != parts(leaf(backup_name)?, ".old") {
        return Err(io::Error::other("invalid swap journal paths"));
    }
    let parent = old.parent().unwrap();
    let new = parent.join(new_name);
    let backup = parent.join(backup_name);
    for p in [old, &new, &backup] { super::windows::reject_symlink(p)?; }
    let retain_backup = match record.get("retain_backup") {
        Some(value) => value.as_bool().ok_or_else(|| io::Error::other("invalid swap journal"))?,
        None => false, // Journals created by earlier versions contain only files.
    };
    match (exists(old)?, exists(&new)?, exists(&backup)?) {
        (true, true, false) => { move_file(old, &backup)?; move_file(&new, old)?; }
        (false, true, true) => move_file(&new, old)?,
        (true, false, true) => (),
        _ => return Err(io::Error::other("inconsistent swap journal; manual recovery required")),
    }
    fs::remove_file(journal)?;
    // A running executable may keep the displaced file open.
    if !retain_backup { let _ = fs::remove_file(backup); }
    Ok(())
}

// Files displaced while still executing can only be removed after the process exits.
pub fn cleanup(old: &Path) {
    let Some(parent) = old.parent() else { return };
    let Some(name) = old.file_name().and_then(OsStr::to_str) else { return };
    let prefix = format!(".{name}.");
    let Ok(entries) = fs::read_dir(parent) else { return };
    for entry in entries.flatten() {
        let filename = entry.file_name();
        let Some(filename) = filename.to_str() else { continue };
        let Some(middle) = filename.strip_prefix(&prefix).and_then(|s| s.strip_suffix(".old")) else { continue };
        let Some((pid, index)) = middle.split_once('.') else { continue };
        if pid.is_empty() || index.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) || !index.bytes().all(|b| b.is_ascii_digit()) { continue; }
        if entry.file_type().is_ok_and(|t| t.is_file() && !t.is_symlink()) { let _ = fs::remove_file(entry.path()); }
    }
}

pub fn replace(old: &Path, new: &Path, backup: &Path) -> io::Result<()> {
    replace_inner(old, new, backup, false)
}

#[allow(dead_code)]
pub fn replace_directory(old: &Path, new: &Path, backup: &Path) -> io::Result<()> {
    replace_inner(old, new, backup, true)
}

fn replace_inner(old: &Path, new: &Path, backup: &Path, retain_backup: bool) -> io::Result<()> {
    recover(old)?;
    for path in [old, new, backup] { super::windows::reject_symlink(path)?; }
    if !exists(old)? { return move_file(new, old); }
    if exists(backup)? { return Err(io::Error::new(io::ErrorKind::AlreadyExists, "swap backup already exists")); }
    let mut journal = prepare(old, new, backup, retain_backup)?;
    move_file(old, backup)?;
    phase(&mut journal, "old-moved")?;
    move_file(new, old)?;
    phase(&mut journal, "new-moved")?;
    drop(journal);
    fs::remove_file(journal_path(old)?)?;
    if !retain_backup { let _ = fs::remove_file(backup); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn crash(point: u8) {
        let dir = std::env::temp_dir().join(format!("rs-swap-{}-{point}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = dir.join("old.exe");
        let new = dir.join(".old.exe.123.1.new");
        let backup = dir.join(".old.exe.123.1.old");
        fs::write(&old, b"old").unwrap();
        fs::write(&new, b"new").unwrap();
        let mut journal = prepare(&old, &new, &backup, false).unwrap();
        if point >= 1 { move_file(&old, &backup).unwrap(); }
        if point >= 2 { phase(&mut journal, "old-moved").unwrap(); }
        if point >= 3 { move_file(&new, &old).unwrap(); }
        if point >= 4 { phase(&mut journal, "new-moved").unwrap(); }
        drop(journal);
        recover(&old).unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"new");
        assert!(!new.exists() && !backup.exists() && !journal_path(&old).unwrap().exists());
        recover(&old).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn crash_prepared() { crash(0); }
    #[test] fn crash_after_first_rename() { crash(1); }
    #[test] fn crash_after_first_phase() { crash(2); }
    #[test] fn crash_after_second_rename() { crash(3); }
    #[test] fn crash_after_second_phase() { crash(4); }

    fn directory_crash(point: u8) {
        let dir = std::env::temp_dir().join(format!("rs-swap-dir-{}-{point}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = dir.join("store");
        let new = dir.join(".store.123.1.new");
        let backup = dir.join(".store.123.1.old");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        fs::write(old.join("host.sqlite3"), b"failed").unwrap();
        fs::write(old.join("host.sqlite3-wal"), b"wal").unwrap();
        fs::write(new.join("host.sqlite3"), b"snapshot").unwrap();
        let mut journal = prepare(&old, &new, &backup, true).unwrap();
        if point >= 1 { move_file(&old, &backup).unwrap(); }
        if point >= 2 { phase(&mut journal, "old-moved").unwrap(); }
        if point >= 3 { move_file(&new, &old).unwrap(); }
        if point >= 4 { phase(&mut journal, "new-moved").unwrap(); }
        drop(journal);
        recover(&old).unwrap();
        assert_eq!(fs::read(old.join("host.sqlite3")).unwrap(), b"snapshot");
        assert_eq!(fs::read(backup.join("host.sqlite3")).unwrap(), b"failed");
        assert_eq!(fs::read(backup.join("host.sqlite3-wal")).unwrap(), b"wal");
        assert!(!new.exists() && !journal_path(&old).unwrap().exists());
        recover(&old).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn directory_crash_prepared() { directory_crash(0); }
    #[test] fn directory_crash_after_first_rename() { directory_crash(1); }
    #[test] fn directory_crash_after_first_phase() { directory_crash(2); }
    #[test] fn directory_crash_after_second_rename() { directory_crash(3); }
    #[test] fn directory_crash_after_second_phase() { directory_crash(4); }

    #[test]
    fn running_executable_child() {
        let Some(dir) = std::env::var_os("REPOSUITE_SWAP_TEST_CHILD") else { return };
        let dir = PathBuf::from(dir);
        fs::write(dir.join("ready"), b"ready").unwrap();
        while !dir.join("stop").exists() { std::thread::sleep(std::time::Duration::from_millis(20)); }
    }

    #[test]
    fn replaces_running_executable_and_cleans_up_after_exit() {
        let dir = std::env::temp_dir().join(format!("rs-swap-running-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = dir.join("old.exe");
        let new = dir.join(".old.exe.123.1.new");
        let backup = dir.join(".old.exe.123.1.old");
        fs::copy(std::env::current_exe().unwrap(), &old).unwrap();
        fs::write(&new, b"replacement").unwrap();
        let mut child = std::process::Command::new(&old).args(["--exact", "swap_windows::tests::running_executable_child"])
            .env("REPOSUITE_SWAP_TEST_CHILD", &dir).spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !dir.join("ready").exists() {
            if std::time::Instant::now() >= deadline { let _ = child.kill(); let _ = child.wait(); panic!("child did not start"); }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let result = replace(&old, &new, &backup);
        fs::write(dir.join("stop"), b"stop").unwrap();
        assert!(child.wait().unwrap().success());
        result.unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"replacement");
        cleanup(&old);
        assert!(!backup.exists());
        fs::remove_dir_all(dir).unwrap();
    }


    #[test]
    fn directory_swap_keeps_displaced_store() {
        let dir = std::env::temp_dir().join(format!("rs-swap-dir-direct-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = dir.join("store");
        let new = dir.join(".store.123.1.new");
        let backup = dir.join(".store.123.1.old");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        fs::write(old.join("old"), b"failed").unwrap();
        fs::write(new.join("new"), b"snapshot").unwrap();
        replace_directory(&old, &new, &backup).unwrap();
        assert_eq!(fs::read(old.join("new")).unwrap(), b"snapshot");
        assert_eq!(fs::read(backup.join("old")).unwrap(), b"failed");
        fs::remove_dir_all(dir).unwrap();
    }

}
