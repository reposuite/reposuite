use super::*;
use service_windows as task;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Service {
    old: Option<String>,
    active: bool,
    candidate: String,
    probe: String,
    had_config: bool,
}

impl Service {
    pub(super) fn plan(p: &Paths) -> io::Result<Self> {
        let active = task::active(p);
        let old = if task::exists() {
            Some(task::current_name()?)
        } else {
            if active || selector(&p.current)?.is_some() {
                return Err(io::Error::other("cannot identify previous task"));
            }
            None
        };
        let candidate = task::fresh_name()?;
        Ok(Self {
            old,
            active,
            probe: format!("{candidate}-0"),
            candidate,
            had_config: p.env_file.try_exists()?,
        })
    }

    pub(super) fn candidate(&self) -> &str {
        &self.candidate
    }

    pub(super) fn prepare(&self, p: &Paths, generation: &Path) -> io::Result<()> {
        let exe = generation.join("bin/reposuite.exe");
        task::prepare_named(&exe, &self.candidate, &self.probe, self.old.as_deref())?;
        if self.active {
            sessions(p, false)?;
        }
        task::write_config(p)?;
        if let Some(name) = &self.old {
            task::enable(name, false)?;
            task::stop_named(name, p)?;
        }
        Ok(())
    }

    pub(super) fn restore(&self, p: &Paths, boot: bool) -> io::Result<()> {
        // Do not remove the recovery trigger until old can start again.
        if !self.had_config && p.env_file.try_exists()? {
            durable::remove(&p.env_file)?;
        }
        if let Some(name) = &self.old {
            task::enable(name, true)?;
            if boot || self.active {
                task::start_named(name, p)?;
            }
        }
        for name in [&self.probe, &self.candidate] {
            if task::exists_named(name) {
                task::remove_named(name)?;
            }
        }
        Ok(())
    }

    pub(super) fn start(&self, p: &Paths) -> io::Result<()> {
        task::start_named(&self.candidate, p)?;
        if !health_wait(p) {
            return Err(io::Error::other(format!(
                "health failed for {}",
                self.candidate
            )));
        }
        Ok(())
    }

    pub(super) fn retire(&self) -> io::Result<()> {
        if let Some(name) = &self.old {
            task::remove_named(name)
                .map_err(|e| io::Error::other(format!("remove disabled task {name}: {e}")))?;
        }
        Ok(())
    }
}

pub(super) fn publish(p: &Paths, slot: &str, tmp: &Path, source: &Source) -> io::Result<()> {
    durable::write(tmp, slot.as_bytes())?;
    let _guard = task::supervisor_lock(p)?;
    let _workers = task::wait_for_workers(p)?;
    let _writer = source.fence()?;
    windows::move_file(tmp, &p.current)
}

pub(super) fn confirm(p: &Paths, slot: &str) -> io::Result<()> {
    // Replay a potentially interrupted write-through move.
    durable::write(&p.current, slot.as_bytes())
}

// The recovery trigger is the new service itself.
pub(super) fn disarm(_p: &Paths) -> io::Result<()> {
    Ok(())
}

// The scheduled candidate doubles as the boot/logon recovery hook. It
// must recover before taking the supervisor lock (old may need that lock).
pub fn scheduled_start(p: &Paths) -> io::Result<bool> {
    if let Some(tx) = cutover::pending(p)? {
        let bin = p.versions.join(&tx.slot).join("bin").canonicalize()?;
        if env::current_exe()?.canonicalize()?.parent() == Some(&bin) {
            let _lock = lock(p);
            recover(p, true)?;
            return Ok(selector(&p.current)?.as_ref() == Some(&tx.slot));
        }
    }
    Ok(true)
}
