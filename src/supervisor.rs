use super::{Paths, OWNED_BINS};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};
use std::{env, io, thread};

static STOP: AtomicI32 = AtomicI32::new(0);
extern "C" fn shutdown(signal: i32) {
    STOP.store(signal, Ordering::Relaxed);
}

struct Worker {
    name: &'static str,
    command: Command,
    child: Option<Child>,
    deadline: Instant,
    failures: u32,
}

impl Worker {
    fn signal(&self, signal: i32) {
        if let Some(child) = &self.child {
            unsafe {
                libc::kill(-(child.id() as i32), signal);
            }
        }
    }

    fn tick(&mut self) -> io::Result<()> {
        let now = Instant::now();
        if let Some(child) = &mut self.child {
            let Some(status) = child.try_wait()? else {
                return Ok(());
            };
            eprintln!("{} exited: {status}", self.name);
            self.signal(libc::SIGKILL);
            self.child = None;
            if now >= self.deadline {
                self.failures = 0;
            }
        } else {
            if now < self.deadline {
                return Ok(());
            }
            match self.command.spawn() {
                Ok(child) => {
                    self.child = Some(child);
                    self.deadline = now + Duration::from_secs(60);
                    return Ok(());
                }
                Err(e) => eprintln!("{} spawn: {e}", self.name),
            }
        }
        if self.failures >= 4 {
            return Err(io::Error::other(format!(
                "{} exhausted restart attempts",
                self.name
            )));
        }
        self.deadline = now + Duration::from_millis(250 << self.failures);
        self.failures += 1;
        Ok(())
    }
}

pub fn run(p: &Paths, private: bool) -> io::Result<()> {
    let store = if private {
        p.gateway.join("store")
    } else {
        super::upgrade::public_store(p)?
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        if unsafe { libc::signal(signal, shutdown as *const () as libc::sighandler_t) }
            == libc::SIG_ERR
        {
            return Err(io::Error::last_os_error());
        }
    }
    let exe = env::current_exe()?;
    let bin = exe.parent().unwrap();
    let mut workers = OWNED_BINS.map(|name| {
        let mut command = Command::new(bin.join(name));
        if private {
            command
                .current_dir(&p.root)
                .env_clear()
                .env("HOME", &p.root)
                .env("PATH", "/usr/bin:/bin");
        }
        command.arg("serve").process_group(0);
        Worker {
            name,
            command,
            child: None,
            deadline: Instant::now(),
            failures: 0,
        }
    });
    workers[0]
        .command
        .env("REPOSUITE_RSR_HOME", &p.relay)
        .env("REPOSUITE_GATEWAY_STATE", &p.gateway)
        .arg("--data-dir")
        .arg(store)
        .arg("--socket")
        .arg(&p.socket);
    workers[1]
        .command
        .env("REPOSUITE_HOME", &p.root)
        .env_remove("REPOSUITE_CLOUD_WSS")
        .env_remove("REPOSUITE_GATEWAY_LABEL");

    let inject = env::var("REPOSUITE_FAULT_INJECT").as_deref() == Ok("supervisor");
    let result = 'monitor: loop {
        let signal = STOP.load(Ordering::Relaxed);
        if signal != 0 {
            if private {
                break Err(io::Error::other("readiness interrupted"));
            }
            break Ok(signal);
        }
        for worker in &mut workers {
            if let Err(e) = worker.tick() {
                break 'monitor Err(e);
            }
        }
        if inject {
            break Err(io::Error::other("injected supervisor failure"));
        }
        if private {
            if workers.iter().any(|w| w.child.is_none()) {
                break Err(io::Error::other("candidate worker failed"));
            }
            match super::upgrade::ready(p, deadline) {
                Ok(true) => break Ok(libc::SIGTERM),
                Ok(false) => (),
                Err(e) => break Err(e),
            }
        }
        thread::sleep(Duration::from_millis(100));
    };
    for worker in &workers {
        worker.signal(*result.as_ref().unwrap_or(&libc::SIGTERM));
    }
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if workers
            .iter_mut()
            .filter_map(|w| w.child.as_mut())
            .all(|c| matches!(c.try_wait(), Ok(Some(_))))
        {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    for worker in &mut workers {
        worker.signal(libc::SIGKILL);
        if let Some(child) = &mut worker.child {
            let _ = child.wait();
        }
    }
    result.map(|_| ())
}
