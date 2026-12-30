use super::{Paths, OWNED_BINS};
use std::{env, io, os::windows::{io::AsRawHandle, process::CommandExt}, process::{Child, Command}, sync::atomic::{AtomicBool, Ordering}, thread, time::{Duration, Instant}};
use windows_sys::Win32::{Foundation::{CloseHandle, HANDLE}, System::{Console::{SetConsoleCtrlHandler, CTRL_C_EVENT, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT}, JobObjects::*}};

static STOP: AtomicBool = AtomicBool::new(false);
unsafe extern "system" fn shutdown(event: u32) -> i32 {
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT) {
        STOP.store(true, Ordering::Relaxed);
        1
    } else { 0 }
}
struct Job(HANDLE);
impl Job {
    fn new() -> io::Result<Self> {
        let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if h.is_null() { return Err(io::Error::last_os_error()); }
        let job = Self(h);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe { SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as _, std::mem::size_of_val(&info) as u32) } == 0 { return Err(io::Error::last_os_error()); }
        Ok(job)
    }
    fn assign(&self, child: &Child) -> io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) } == 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    }
}
impl Drop for Job { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }
struct Worker { name: &'static str, command: Command, child: Option<Child>, job: Option<Job>, deadline: Instant, failures: u32 }
impl Worker {
    fn tick(&mut self) -> io::Result<()> {
        let now = Instant::now();
        if let Some(child) = &mut self.child {
            let Some(status) = child.try_wait()? else { return Ok(()); };
            eprintln!("{} exited: {status}", self.name);
            self.job = None;
            self.child = None;
            if now >= self.deadline { self.failures = 0; }
        } else {
            if now < self.deadline { return Ok(()); }
            match self.command.spawn() {
                Ok(mut child) => {
                    let job = match Job::new().and_then(|job| { job.assign(&child)?; Ok(job) }) {
                        Ok(job) => job,
                        Err(e) => { let _ = child.kill(); let _ = child.wait(); return Err(e); }
                    };
                    self.child = Some(child);
                    self.job = Some(job);
                    self.deadline = now + Duration::from_secs(60);
                    return Ok(());
                }
                Err(e) => eprintln!("{} spawn: {e}", self.name),
            }
        }
        if self.failures >= 4 { return Err(io::Error::other(format!("{} exhausted restart attempts", self.name))); }
        self.deadline = now + Duration::from_millis(250 << self.failures);
        self.failures += 1;
        Ok(())
    }
}
pub fn run(p: &Paths, private: bool) -> io::Result<()> {
    if !private {
        if !super::upgrade::scheduled_start(p)? { return Ok(()); }
        // A stale trigger must never signal readiness through the lock.
        super::upgrade::public_store(p)?;
    }
    let _lock = super::service_windows::supervisor_lock(p)?;
    let store = if private { p.gateway.join("store") } else { super::upgrade::public_store(p)? };
    let deadline = Instant::now() + Duration::from_secs(30);
    STOP.store(false, Ordering::Relaxed);
    if unsafe { SetConsoleCtrlHandler(Some(shutdown), 1) } == 0 { return Err(io::Error::last_os_error()); }
    let exe = env::current_exe()?;
    let bin = exe.parent().unwrap();
    let mut workers = OWNED_BINS.map(|name| {
        let mut command = Command::new(bin.join(format!("{name}.exe")));
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        if private {
            let system_root = env::var_os("SystemRoot");
            command.current_dir(&p.root).env_clear();
            for key in ["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP"] {
                command.env(key, &p.root);
            }
            if let Some(root) = system_root { command.env("SystemRoot", root); }
        }
        command.arg("serve");
        Worker { name, command, child: None, job: None, deadline: Instant::now(), failures: 0 }
    });
    workers[0].command.env("REPOSUITE_RSR_HOME", &p.relay).env("REPOSUITE_GATEWAY_STATE", &p.gateway)
        .arg("--data-dir").arg(store).arg("--socket").arg(&p.socket);
    if !private { super::service_windows::configure_gateway(&mut workers[0].command, p)?; }
    workers[1].command.env("REPOSUITE_HOME", &p.root).env_remove("REPOSUITE_CLOUD_WSS").env_remove("REPOSUITE_GATEWAY_LABEL");
    let inject = env::var("REPOSUITE_FAULT_INJECT").as_deref() == Ok("supervisor");
    let result = 'monitor: loop {
        if STOP.load(Ordering::Relaxed) {
            if private { break Err(io::Error::other("readiness interrupted")); }
            break Ok(());
        }
        for worker in &mut workers { if let Err(e) = worker.tick() { break 'monitor Err(e); } }
        if inject { break Err(io::Error::other("injected supervisor failure")); }
        if private {
            if workers.iter().any(|w| w.child.is_none()) {
                break Err(io::Error::other("candidate worker failed"));
            }
            match super::upgrade::ready(p, deadline) {
                Ok(true) => break Ok(()),
                Ok(false) => (),
                Err(e) => break Err(e),
            }
        }
        thread::sleep(Duration::from_millis(100));
    };
    for worker in &mut workers {
        worker.job = None;
        if let Some(child) = &mut worker.child { let _ = child.kill(); let _ = child.wait(); }
    }
    unsafe { SetConsoleCtrlHandler(Some(shutdown), 0); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_job_terminates_child() {
        let mut child = Command::new("powershell.exe").args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let job = Job::new().unwrap();
        job.assign(&child).unwrap();
        drop(job);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().unwrap().is_some() { break; }
            if Instant::now() >= deadline { let _ = child.kill(); panic!("child survived job closure"); }
            thread::sleep(Duration::from_millis(25));
        }
    }
}
