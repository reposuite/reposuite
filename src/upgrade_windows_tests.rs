use super::*;

fn fixture(name: &str) -> (Paths, PathBuf) {
    let mut p = paths();
    let root = env::temp_dir().join(format!("rs-migration-{}-{name}", std::process::id()));
    fs::create_dir(&root).unwrap();
    p.gateway = root.join("gateway");
    fs::create_dir(&p.gateway).unwrap();
    let store = p.gateway.join("store");
    fs::create_dir(&store).unwrap();
    let db = Connection::open(store.join("host.sqlite3")).unwrap();
    db.execute_batch("CREATE TABLE rsg_meta(singleton_id INTEGER PRIMARY KEY, product TEXT, schema_version INTEGER);
        INSERT INTO rsg_meta VALUES(1,'reposuite-gateway',3);
        CREATE TABLE rsg_installation(singleton_id INTEGER PRIMARY KEY, installation_id TEXT);
        INSERT INTO rsg_installation VALUES(1,'ins_0123456789abcdef0123456789abcdef');").unwrap();
    drop(db);
    (p, root)
}

fn publish(migration: &Migration) {
    service_windows::create_private_directory(migration.backup.parent().unwrap()).unwrap();
    let mut source = fs::File::open(migration.store.join("host.sqlite3")).unwrap();
    let mut dest = service_windows::create_private_file(&migration.backup).unwrap();
    io::copy(&mut source, &mut dest).unwrap();
}

#[test]
fn restores_fresh_snapshot_and_preserves_failed_store() {
    let (p, root) = fixture("restore");
    let m = Migration::begin(&p).unwrap();
    publish(&m);
    Connection::open(m.store.join("host.sqlite3")).unwrap().execute_batch("UPDATE rsg_meta SET schema_version=15").unwrap();
    fs::write(m.store.join("extra"), b"diagnostic").unwrap();
    m.recover().unwrap();
    let db = database(&m.store.join("host.sqlite3"), false).unwrap();
    assert_eq!(db.query_row("SELECT schema_version FROM rsg_meta", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    drop(db);
    let failed = fs::read_dir(&p.gateway).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "old")).unwrap();
    assert_eq!(fs::read(failed.join("extra")).unwrap(), b"diagnostic");
    drop(m);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ignores_previous_snapshot_and_rejects_invalid_fresh_snapshot() {
    let (p, root) = fixture("invalid");
    let first = Migration::begin(&p).unwrap();
    publish(&first);
    drop(first);
    let m = Migration::begin(&p).unwrap();
    m.recover().unwrap();
    let old = m.backup.with_extension("old");
    fs::rename(&m.backup, &old).unwrap();
    let mut source = fs::File::open(m.store.join("host.sqlite3")).unwrap();
    let mut dest = service_windows::create_private_file(&m.backup).unwrap();
    io::copy(&mut source, &mut dest).unwrap();
    drop(dest);
    Connection::open(&m.backup).unwrap().execute_batch("UPDATE rsg_meta SET product='other'").unwrap();
    let before = fs::read(m.store.join("host.sqlite3")).unwrap();
    assert!(m.recover().unwrap_err().to_string().contains("snapshot rejected"));
    assert_eq!(fs::read(m.store.join("host.sqlite3")).unwrap(), before);
    drop(m);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejects_snapshot_with_inherited_permissions() {
    let (p, root) = fixture("permissions");
    let m = Migration::begin(&p).unwrap();
    fs::create_dir(m.backup.parent().unwrap()).unwrap();
    assert!(published(&m.backup).is_err());
    drop(m);
    fs::remove_dir_all(root).unwrap();
}
