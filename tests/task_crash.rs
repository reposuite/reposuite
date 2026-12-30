//! Exercise the actual Windows cutover and boot path with a filesystem
//! scheduler shim. SIGKILL is Unix-only. No Windows API guarantees inferred.
#![cfg(unix)]

use std::{
    env, fs, io,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::Command,
};

#[path = "../src/upgrade/cutover.rs"]
mod cutover;
#[path = "../src/upgrade/scheduled.rs"]
mod scheduled;
use cutover::recover;
use scheduled::{confirm, disarm, publish, Service};

struct Paths {
    root: PathBuf,
    versions: PathBuf,
    current: PathBuf,
    env_file: PathBuf,
}
struct Scratch {
    path: PathBuf,
    committed: bool,
}
struct Source;
impl Source {
    fn unchanged(&self) -> io::Result<()> {
        hit("source check");
        Ok(())
    }
}
fn selector(path: &Path) -> io::Result<Option<String>> {
    fs::read_to_string(path).map(Some)
}
fn sessions(_: &Paths, _: bool) -> io::Result<()> {
    Ok(())
}
fn health_wait(_: &Paths) -> bool {
    hit("health");
    true
}
fn lock(_: &Paths) -> fs::File {
    fs::File::open(".").unwrap()
}
fn hit(window: &str) {
    if env::var("KILL_AT").as_deref() == Ok(window) {
        unsafe {
            libc::raise(libc::SIGKILL);
        }
    }
}

mod durable {
    use super::*;
    pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
        fs::write(path, bytes)?;
        hit(path.file_name().unwrap().to_str().unwrap());
        Ok(())
    }
    pub fn remove(path: &Path) -> io::Result<()> {
        fs::remove_file(path)?;
        hit("remove journal");
        Ok(())
    }
}
mod windows {
    use super::*;
    pub fn move_file(from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)?;
        hit("move selector");
        Ok(())
    }
}
mod service_windows {
    use super::*;
    pub fn fresh_name() -> io::Result<String> {
        Ok("candidate".into())
    }
    pub fn current_name() -> io::Result<String> {
        Ok("old".into())
    }
    pub fn exists_named(n: &str) -> bool {
        Path::new(n).exists()
    }
    pub fn exists() -> bool {
        exists_named("old")
    }
    pub fn active(_: &Paths) -> bool {
        exists_named("running")
    }
    pub fn prepare_named(
        exe: &Path,
        candidate: &str,
        probe: &str,
        old: Option<&str>,
    ) -> io::Result<()> {
        assert_eq!(old, Some("old"));
        assert!(exe.exists());
        fs::write(probe, "disabled")?;
        hit("probe");
        fs::remove_file(probe)?;
        fs::write(candidate, "enabled")?;
        hit("registered");
        Ok(())
    }
    pub fn write_config(p: &Paths) -> io::Result<()> {
        durable::write(&p.env_file, b"config")
    }
    pub fn enable(name: &str, yes: bool) -> io::Result<()> {
        let status = if yes { "enabled" } else { "disabled" };
        fs::write(name, status)?;
        hit(status);
        Ok(())
    }
    pub fn stop_named(_: &str, _: &Paths) -> io::Result<()> {
        fs::remove_file("running")?;
        hit("end");
        Ok(())
    }
    pub fn supervisor_lock(p: &Paths) -> io::Result<fs::File> {
        Ok(lock(p))
    }
    pub fn wait_for_workers(p: &Paths) -> io::Result<Vec<fs::File>> {
        assert!(!active(p));
        hit("worker exit");
        Ok(vec![])
    }
    pub fn start_named(name: &str, p: &Paths) -> io::Result<()> {
        assert_eq!(fs::read_to_string(name)?, "enabled");
        assert_eq!(selector(&p.current)?.unwrap(), name);
        if name == "candidate" {
            assert!(cutover::pending(p)?.is_none());
        }
        fs::write("running", name)?;
        hit(&format!("start {name}"));
        Ok(())
    }
    pub fn remove_named(name: &str) -> io::Result<()> {
        if name == "old" {
            assert!(Path::new("versions/candidate/healthy").exists());
        }
        fs::remove_file(name)?;
        hit(&format!("remove {name}"));
        Ok(())
    }
}

#[test]
fn task_crash() {
    let p = Paths {
        root: ".".into(),
        versions: "versions".into(),
        current: "current-version".into(),
        env_file: "gateway.env".into(),
    };
    if let Ok(mode) = env::var("TASK_TEST_CHILD") {
        if mode == "install" {
            let service = Service::plan(&p).unwrap();
            let mut staged = Scratch {
                path: p.versions.join("candidate"),
                committed: false,
            };
            durable::write(
                &staged.path.join("service-task"),
                service.candidate().as_bytes(),
            )
            .unwrap();
            let tx = cutover::Pending {
                service,
                slot: "candidate".into(),
            };
            tx.commit(&p, &mut staged, Source).unwrap();
            tx.admit(&p).unwrap();
        } else if scheduled::scheduled_start(&p).unwrap() {
            assert_eq!(
                fs::read_to_string("versions/candidate/service-task").unwrap(),
                "candidate"
            );
            service_windows::start_named("candidate", &p).unwrap();
        }
        return;
    }
    let dir = env::temp_dir().join(format!("scheduler-{}", std::process::id()));
    for point in [
        "service-task",
        ".update-pending",
        "probe",
        "registered",
        "gateway.env",
        "disabled",
        "end",
        ".current-candidate",
        "worker exit",
        "source check",
        "enabled",
        "start old",
        "remove candidate",
        "current-version",
        "move selector",
        "remove journal",
        "start candidate",
        "health",
        "healthy",
        "remove old",
    ] {
        let exe = dir.join("versions/candidate/bin/reposuite.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::copy(env::current_exe().unwrap(), &exe).unwrap();
        for (path, value) in [
            ("old", "enabled"),
            ("current-version", "old"),
            ("running", "old"),
        ] {
            fs::write(dir.join(path), value).unwrap();
        }
        let child = |mode: &str, fault: &str| {
            let result = Command::new(&exe)
                .current_dir(&dir)
                .env("TASK_TEST_CHILD", mode)
                .env("KILL_AT", fault)
                .output()
                .unwrap();
            if fault.is_empty() {
                assert!(result.status.success(), "{result:?}");
            } else {
                assert_eq!(
                    result.status.signal(),
                    Some(libc::SIGKILL),
                    "{point}: {result:?}"
                );
            }
        };
        if point == "current-version" {
            child("install", "move selector");
            child("boot", point);
        } else if matches!(point, "enabled" | "start old" | "remove candidate") {
            child("install", "end");
            child("boot", point);
        } else {
            child("install", point);
        }
        let _ = fs::remove_file(dir.join("running"));
        if dir.join("candidate").exists() {
            child("boot", "");
        } else {
            assert_eq!(fs::read_to_string(dir.join("old")).unwrap(), "enabled");
            fs::write(dir.join("running"), "old").unwrap();
        }
        let selected = fs::read_to_string(dir.join("current-version")).unwrap();
        assert_eq!(fs::read_to_string(dir.join("running")).unwrap(), selected);
        println!("SIGKILL {point} -> {selected}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
