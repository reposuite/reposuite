use std::{env, fs, io::{self, Write}, os::windows::{ffi::OsStrExt, io::FromRawHandle, process::CommandExt}, path::{Path, PathBuf}, process::{Command, Stdio}, thread, time::{Duration, Instant}};
use windows_sys::Win32::{Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree, GENERIC_WRITE}, Security::{Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW}, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER, SECURITY_ATTRIBUTES}, Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ}, System::{Threading::{CREATE_NO_WINDOW, GetCurrentProcess, OpenProcessToken}, WindowsProgramming::GetUserNameW}};
use super::{Paths, windows};

fn wide(s: &std::ffi::OsStr) -> Vec<u16> { s.encode_wide().chain(Some(0)).collect() }
fn username() -> io::Result<String> {
    let mut buf = [0u16; 257];
    let mut len = buf.len() as u32;
    if unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) } == 0 { return Err(io::Error::last_os_error()); }
    String::from_utf16(&buf[..len as usize - 1]).map_err(io::Error::other)
}
fn name() -> io::Result<String> { Ok(format!("RepoSuite Supervisor ({})", username()?)) }
fn escape(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;") }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Boot, Logon }
fn xml(exe: &Path, account: &str, arguments: &str, mode: Mode, enabled: bool) -> io::Result<String> {
    let exe = exe.to_str().ok_or_else(|| io::Error::other("executable path is not Unicode"))?;
    let (trigger, logon) = match mode {
        Mode::Boot => (format!("<BootTrigger><Enabled>{enabled}</Enabled></BootTrigger>"), "S4U"),
        Mode::Logon => (format!("<LogonTrigger><Enabled>{enabled}</Enabled><UserId>{}</UserId></LogonTrigger>", escape(account)), "InteractiveToken"),
    };
    Ok(format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>{trigger}</Triggers>
  <Principals><Principal id="Author"><UserId>{account}</UserId><LogonType>{logon}</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Hidden>true</Hidden><RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure></Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>{arguments}</Arguments></Exec></Actions>
</Task>"#, account=escape(account), exe=escape(exe), arguments=escape(arguments)))
}
struct Temp(PathBuf);
impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_file(&self.0); } }
fn user_sid() -> io::Result<String> {
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 { return Err(io::Error::last_os_error()); }
        let mut len = 0;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0usize; (len as usize).div_ceil(std::mem::size_of::<usize>())];
        let result = if GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) == 0 {
            Err(io::Error::last_os_error())
        } else {
            let mut sid = std::ptr::null_mut();
            if ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut sid) == 0 { Err(io::Error::last_os_error()) }
            else {
                let mut n = 0;
                while *sid.add(n) != 0 { n += 1; }
                let result = String::from_utf16(std::slice::from_raw_parts(sid, n)).map_err(io::Error::other);
                LocalFree(sid.cast());
                result
            }
        };
        CloseHandle(token);
        result
    }
}
pub(super) fn create_private_file(path: &Path) -> io::Result<fs::File> {
    let mut sd = std::ptr::null_mut();
    let sid = user_sid()?;
    let sddl_string = format!("O:{sid}D:P(A;;FA;;;{sid})");
    let sddl = wide(std::ffi::OsStr::new(&sddl_string));
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, std::ptr::null_mut()) } == 0 { return Err(io::Error::last_os_error()); }
    let attrs = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
    let handle = unsafe { CreateFileW(wide(path.as_os_str()).as_ptr(), GENERIC_WRITE, FILE_SHARE_READ, &attrs, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut()) };
    let result = if handle == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) }
        else { Ok(unsafe { fs::File::from_raw_handle(handle) }) };
    unsafe { LocalFree(sd); }
    result
}
pub(super) fn create_private_directory(path: &Path) -> io::Result<()> {
    create_directory(path, false)
}
pub(super) fn create_gateway_directory(path: &Path) -> io::Result<()> {
    create_directory(path, true)
}
fn create_directory(path: &Path, system: bool) -> io::Result<()> {
    let mut sd = std::ptr::null_mut();
    let sid = user_sid()?;
    let system_ace = if system { "(A;OICI;FA;;;SY)" } else { "" };
    let sddl = wide(std::ffi::OsStr::new(&format!("O:{sid}D:P(A;OICI;FA;;;{sid}){system_ace}")));
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, std::ptr::null_mut()) } == 0 { return Err(io::Error::last_os_error()); }
    let attrs = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
    let result = if unsafe { windows_sys::Win32::Storage::FileSystem::CreateDirectoryW(wide(path.as_os_str()).as_ptr(), &attrs) } == 0 {
        Err(io::Error::last_os_error())
    } else { Ok(()) };
    unsafe { LocalFree(sd); }
    result
}
pub(super) fn check_private(file: &fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::{Authorization::{GetSecurityInfo, SE_FILE_OBJECT}, ACL, ACCESS_ALLOWED_ACE, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, GetAce};
    unsafe {
        let mut owner = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd = std::ptr::null_mut();
        let status = GetSecurityInfo(file.as_raw_handle(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner, std::ptr::null_mut(), &mut dacl, std::ptr::null_mut(), &mut sd);
        if status != 0 { return Err(io::Error::from_raw_os_error(status as i32)); }
        let result = (|| {
            if owner.is_null() || dacl.is_null() { return Err(io::Error::other("unsafe owner or DACL")); }
            let mut sid = std::ptr::null_mut();
            if ConvertSidToStringSidW(owner, &mut sid) == 0 { return Err(io::Error::last_os_error()); }
            let mut n = 0;
            while *sid.add(n) != 0 { n += 1; }
            let actual = String::from_utf16(std::slice::from_raw_parts(sid, n)).map_err(io::Error::other);
            LocalFree(sid.cast());
            if actual? != user_sid()? { return Err(io::Error::other("unsafe owner or DACL")); }
            for i in 0..u32::from((*dacl).AceCount) {
                let mut ace = std::ptr::null_mut();
                if GetAce(dacl, i, &mut ace) == 0 { return Err(io::Error::last_os_error()); }
                let ace = &*(ace as *const ACCESS_ALLOWED_ACE);
                // Accept only ordinary allow entries for the owner; reject unfamiliar ACE types.
                if ace.Header.AceType != 0 || windows_sys::Win32::Security::EqualSid((&ace.SidStart as *const u32).cast_mut().cast(), owner) == 0 {
                    return Err(io::Error::other("unsafe owner or DACL"));
                }
            }
            Ok(())
        })();
        LocalFree(sd);
        result
    }
}
fn private_xml(contents: &str) -> io::Result<Temp> {
    for n in 0..100 {
        let path = env::temp_dir().join(format!("reposuite-task-{}-{n}.xml", std::process::id()));
        match create_private_file(&path) {
            Ok(mut file) => {
            let tmp = Temp(path);
            file.write_all(&[0xff, 0xfe])?;
            for unit in contents.encode_utf16() { file.write_all(&unit.to_le_bytes())?; }
            return Ok(tmp);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "cannot create temporary task XML"))
}
pub fn write_config(p: &Paths) -> io::Result<()> {
    windows::reject_symlink(&p.env_file)?;
    if p.env_file.exists() { return Ok(()); }
    let wss = env::var("REPOSUITE_CLOUD_WSS").or_else(|_| env::var("RSC_WS_URL"))
        .unwrap_or_else(|_| "wss://app.reposuite.com/gateway".into());
    let host = super::gateway_label();
    if wss.contains(['\r', '\n']) || host.contains(['\r', '\n']) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid gateway configuration"));
    }
    let mut file = match create_private_file(&p.env_file) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    };
    if let Err(e) = writeln!(file, "REPOSUITE_CLOUD_WSS={wss}\nREPOSUITE_GATEWAY_LABEL={host}") {
        drop(file);
        let _ = fs::remove_file(&p.env_file);
        return Err(e);
    }
    Ok(())
}
pub fn configure_gateway(command: &mut Command, p: &Paths) -> io::Result<()> {
    windows::reject_symlink(&p.env_file)?;
    let config = match fs::read_to_string(&p.env_file) {
        Ok(config) => config,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for line in config.lines() {
        if let Some((key, value)) = line.split_once('=') {
            if matches!(key, "REPOSUITE_CLOUD_WSS" | "REPOSUITE_GATEWAY_LABEL") { command.env(key, value); }
        }
    }
    Ok(())
}
#[cfg(test)]
pub(super) fn mock_scheduler() -> bool { env::var_os("REPOSUITE_TEST_SCHEDULER_LOG").is_some() }
fn run(args: &[&std::ffi::OsStr]) -> io::Result<()> {
    #[cfg(test)]
    if let Some(log) = env::var_os("REPOSUITE_TEST_SCHEDULER_LOG") {
        let mut file = fs::OpenOptions::new().create(true).append(true).open(log)?;
        let args: Vec<_> = args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        writeln!(file, "{}", args.join("|"))?;
        if let Some(i) = args.iter().position(|s| s == "/XML") {
            let bytes = fs::read(&args[i + 1])?;
            let text = String::from_utf16_lossy(&bytes[2..].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>());
            writeln!(file, "XML:{text}")?;
        }
        return Ok(());
    }
    let output = Command::new("schtasks.exe").args(args).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).output()?;
    if output.status.success() { Ok(()) } else { Err(io::Error::other(format!("schtasks failed ({}): {} {}", output.status, String::from_utf8_lossy(&output.stdout).trim(), String::from_utf8_lossy(&output.stderr).trim()))) }
}
fn task_named(action: &str, name: &str) -> io::Result<()> {
    run(&[action.as_ref(), "/TN".as_ref(), name.as_ref()])
}
fn marker() -> PathBuf { super::paths().root.join("service-task") }
pub fn current_name() -> io::Result<String> {
    match fs::read_to_string(marker()) {
        Ok(s) => {
            let prefix = format!("{} - ", name()?);
            if !s.starts_with(&prefix) || s.len() == prefix.len() || !s[prefix.len()..].chars().all(|c| c.is_ascii_digit() || c == '-') {
                return Err(io::Error::other("invalid service task marker"));
            }
            Ok(s)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => name(),
        Err(e) => Err(e),
    }
}
// The factory is separate so the same query script can exercise controlled failures in tests.
const SCHEDULER_FACTORY: &str = "function New-SchedulerService { New-Object -ComObject 'Schedule.Service' }";
const SCHEDULER_QUERY: &str = r#"
$ErrorActionPreference = 'Stop'
try {
    $service = New-SchedulerService
    $service.Connect()
    $folder = $service.GetFolder('\')
    try { $null = $folder.GetTask($env:REPOSUITE_TASK_QUERY) }
    catch {
        $e = $_.Exception
        while ($null -ne $e) {
            if ($e.HResult -eq -2147024894) { exit 3 }
            $e = $e.InnerException
        }
        throw
    }
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.ToString())
    exit 1
}
"#;
fn query_task(name: &str, factory: &str) -> io::Result<bool> {
    let script = format!("{factory}\n{SCHEDULER_QUERY}");
    super::scheduler_query::classify(Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .env("REPOSUITE_TASK_QUERY", name)
        .creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).output())
}
pub fn exists() -> io::Result<bool> {
    #[cfg(test)]
    if mock_scheduler() { return Ok(false); }
    query_task(&current_name()?, SCHEDULER_FACTORY)
}
fn fresh_name() -> io::Result<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?.as_nanos();
    Ok(format!("{} - {}-{now}", name()?, std::process::id()))
}
fn register(name: &str, exe: &Path, args: &str, mode: Mode, enabled: bool, replace: bool) -> io::Result<()> {
    let temp = private_xml(&xml(exe, &user_sid()?, args, mode, enabled)?)?;
    // Initial registration never uses /F; replacement is only for the staged candidate.
    if replace { run(&["/Create".as_ref(), "/F".as_ref(), "/TN".as_ref(), name.as_ref(), "/XML".as_ref(), temp.0.as_os_str()]) }
    else { run(&["/Create".as_ref(), "/TN".as_ref(), name.as_ref(), "/XML".as_ref(), temp.0.as_os_str()]) }
}
pub fn remove_named(name: &str) -> io::Result<()> {
    run(&["/Delete".as_ref(), "/F".as_ref(), "/TN".as_ref(), name.as_ref()])
}
fn admin_token() -> io::Result<bool> {
    use windows_sys::Win32::Security::{CheckTokenMembership, CreateWellKnownSid, WinBuiltinAdministratorsSid};
    let mut sid = [0u32; 17];
    let mut len = std::mem::size_of_val(&sid) as u32;
    unsafe {
        if CreateWellKnownSid(WinBuiltinAdministratorsSid, std::ptr::null_mut(), sid.as_mut_ptr().cast(), &mut len) == 0 { return Err(io::Error::last_os_error()); }
        let mut member = 0;
        if CheckTokenMembership(std::ptr::null_mut(), sid.as_mut_ptr().cast(), &mut member) == 0 { return Err(io::Error::last_os_error()); }
        Ok(member != 0)
    }
}
// The effective token and an actual S4U logon exercise inherited rights, deny
// rights and local policy. A successful registration by itself does not.
fn boot_capable() -> io::Result<bool> {
    #[cfg(test)]
    if mock_scheduler() { return Ok(false); }
    if !admin_token()? { return Ok(false); }
    let probe = fresh_name()?;
    let exe = env::current_exe()?;
    if register(&probe, &exe, "version", Mode::Boot, false, false).is_err() { return Ok(false); }
    let result: io::Result<bool> = (|| {
        task_named("/Run", &probe)?;
        let output = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference='Stop'; $deadline=(Get-Date).AddSeconds(15); do { $t=Get-ScheduledTask -TaskName $env:REPOSUITE_PROBE; $i=Get-ScheduledTaskInfo -TaskName $env:REPOSUITE_PROBE; if ($i.LastRunTime.Year -gt 2000 -and $t.State -ne 'Running' -and $t.State -ne 'Queued') { if ($i.LastTaskResult -eq 0) { exit 0 } else { exit 1 } }; Start-Sleep -Milliseconds 200 } while ((Get-Date) -lt $deadline); exit 1"])
            .env("REPOSUITE_PROBE", &probe).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).output()?;
        Ok(output.status.success())
    })();
    remove_named(&probe).map_err(|e| io::Error::other(format!("cannot remove preflight task {probe}: {e}")))?;
    Ok(result.unwrap_or(false))
}
pub fn prepare(exe: &Path, args: &str) -> io::Result<(String, Mode)> {
    let mode = if boot_capable()? { Mode::Boot } else { Mode::Logon };
    Ok((prepare_mode(exe, args, mode)?, mode))
}
pub fn prepare_mode(exe: &Path, args: &str, mode: Mode) -> io::Result<String> {
    let candidate = fresh_name()?;
    register(&candidate, exe, args, mode, false, false)?;
    Ok(candidate)
}
// Keep the ordering in one place so failures can be tested without changing a
// real installation. Cleanup is restricted to newly registered task names.
pub fn stage_before_stop<P, C, S, R>(gated: bool, had_task: bool, prepare: P, check: C, stop: S, remove: R) -> Result<(String, Mode, Option<String>), String>
where P: FnOnce() -> io::Result<(String, Mode)>, C: FnOnce(Mode) -> io::Result<String>,
      S: FnOnce() -> io::Result<()>, R: Fn(&str) -> io::Result<()> {
    let (candidate, mode) = prepare().map_err(|e| format!("cannot register new service: {e}; previous task untouched"))?;
    let readiness = if gated {
        match check(mode) {
            Ok(t) => Some(t),
            Err(e) => {
                let cleanup = remove(&candidate);
                return Err(format!("cannot register readiness task: {e}; previous task untouched; candidate cleanup: {cleanup:?}"));
            }
        }
    } else { None };
    if had_task {
        if let Err(e) = stop() {
            let cleanup = remove(&candidate);
            let check_cleanup = readiness.as_ref().map(|t| remove(t));
            return Err(format!("cannot stop previous service: {e}; previous task retained; candidate cleanup: {cleanup:?}; readiness cleanup: {check_cleanup:?}"));
        }
    }
    Ok((candidate, mode, readiness))
}
pub fn cleanup_candidates<S, R>(candidate: &str, readiness: Option<&str>, check_running: bool, candidate_running: bool, stop: S, remove: R) -> io::Result<()>
where S: Fn(&str, bool) -> io::Result<()>, R: Fn(&str) -> io::Result<()> {
    if check_running {
        let name = readiness.ok_or_else(|| io::Error::other("running readiness task is unknown"))?;
        stop(name, true)?;
    }
    if candidate_running { stop(candidate, false)?; }
    if let Some(name) = readiness { remove(name)?; }
    remove(candidate)
}
// Only the newly created candidate may be overwritten; its trigger is kept
// disabled until readiness succeeds, so an interrupted staging step cannot
// start an uncommitted runtime at boot or logon.
pub fn publish(candidate: &str, exe: &Path, mode: Mode) -> io::Result<()> {
    register(candidate, exe, "supervise", mode, true, true)
}
pub fn mode_for(name: &str) -> io::Result<Mode> {
    let output = Command::new("schtasks.exe").args(["/Query", "/TN", name, "/XML"]).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).output()?;
    if !output.status.success() { return Err(io::Error::other("cannot query scheduled task XML")); }
    let text = if output.stdout.starts_with(&[0xff, 0xfe]) || output.stdout.get(1) == Some(&0) {
        String::from_utf16_lossy(&output.stdout.chunks_exact(2).map(|b| u16::from_le_bytes([b[0],b[1]])).collect::<Vec<_>>())
    } else { String::from_utf8_lossy(&output.stdout).into_owned() };
    if text.contains("<BootTrigger") && text.contains("<LogonType>S4U</LogonType>") { Ok(Mode::Boot) }
    else if text.contains("<LogonTrigger") && text.contains("<LogonType>InteractiveToken</LogonType>") { Ok(Mode::Logon) }
    else { Err(io::Error::other("unrecognized service task mode")) }
}
pub fn mode() -> io::Result<Mode> { mode_for(&current_name()?) }
pub fn commit(candidate: &str) -> io::Result<()> {
    let tmp = marker().with_extension(format!("tmp-{}", std::process::id()));
    let mut file = create_private_file(&tmp)?;
    let result = (|| { file.write_all(candidate.as_bytes())?; file.sync_all()?; drop(file); super::swap_windows::move_file(&tmp, &marker()) })();
    if result.is_err() { let _ = fs::remove_file(tmp); }
    result
}
#[cfg(test)]
fn install(exe: &Path) -> io::Result<()> {
    let (candidate, mode) = prepare(exe, "supervise")?;
    if let Err(e) = publish(&candidate, exe, mode) { let _ = remove_named(&candidate); return Err(e); }
    if let Err(e) = commit(&candidate) { let _ = remove_named(&candidate); return Err(e); }
    Ok(())
}
pub fn supervisor_lock(p: &Paths) -> io::Result<fs::File> {
    fs::create_dir_all(&p.root)?;
    let path = p.root.join(".supervisor.lock");
    windows::reject_symlink(&path)?;
    let file = fs::OpenOptions::new().read(true).write(true).create(true).open(path)?;
    windows::lock_file(&file, true)?;
    Ok(file)
}
pub fn active(p: &Paths) -> bool {
    let path = p.root.join(".supervisor.lock");
    let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(path) else { return false };
    windows::lock_file(&file, true).is_err()
}
fn wait(p: &Paths, want: bool) -> io::Result<()> {
    #[cfg(test)]
    if mock_scheduler() { return Ok(()); }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if active(p) == want { return Ok(()); }
        if Instant::now() >= deadline { return Err(io::Error::other(if want { "supervisor did not start" } else { "supervisor did not stop" })); }
        thread::sleep(Duration::from_millis(100));
    }
}
pub fn start_named(name: &str, p: &Paths) -> io::Result<()> { if !active(p) { task_named("/Run", name)?; wait(p, true)?; } Ok(()) }
pub fn stop_named(name: &str, p: &Paths) -> io::Result<()> {
    if let Err(e) = task_named("/End", name) { if active(p) { return Err(e); } }
    wait(p, false)
}
pub fn start(p: &Paths) -> io::Result<()> { start_named(&current_name()?, p) }
pub fn stop(p: &Paths) -> io::Result<()> {
    if !exists()? { return Err(io::Error::new(io::ErrorKind::NotFound, "scheduled task is not installed")); }
    stop_named(&current_name()?, p)
}
pub fn delete(p: &Paths) -> io::Result<()> {
    if !exists()? { return Ok(()); }
    stop(p)?;
    remove_named(&current_name()?)?;
    match fs::remove_file(marker()) { Ok(()) => Ok(()), Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()), Err(e) => Err(e) }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The injected object exercises the production PowerShell query and Rust classifier.
    // .NET method invocation also introduces the wrappers seen around COM failures.
    const FAKE_SCHEDULER: &str = r#"
function New-SchedulerService {
    Add-Type -TypeDefinition @'
using System;
using System.IO;
public class TestScheduler {
    private readonly string scenario;
    public TestScheduler(string scenario) { this.scenario = scenario; }
    public void Connect() {
        if (scenario == "connect-missing") throw new FileNotFoundException("connect-missing");
    }
    public TestScheduler GetFolder(string path) {
        if (scenario == "folder-missing") throw new FileNotFoundException("folder-missing");
        return this;
    }
    public object GetTask(string name) {
        if (scenario == "missing") throw new FileNotFoundException("task-missing");
        if (scenario == "wrapped-missing") throw new Exception("wrapper", new FileNotFoundException("task-missing"));
        if (scenario == "denied") throw new UnauthorizedAccessException("task-denied");
        return new object();
    }
}
'@
    return [TestScheduler]::new($env:REPOSUITE_TASK_QUERY)
}
"#;

    #[test]
    fn scheduler_query_runs_powershell_and_classifies_failures_by_scope() {
        assert!(query_task("present", FAKE_SCHEDULER).unwrap());
        assert!(!query_task("missing", FAKE_SCHEDULER).unwrap());
        assert!(!query_task("wrapped-missing", FAKE_SCHEDULER).unwrap());
        for (scenario, message) in [("denied", "task-denied"), ("connect-missing", "connect-missing"), ("folder-missing", "folder-missing")] {
            let error = query_task(scenario, FAKE_SCHEDULER).unwrap_err();
            assert!(error.to_string().contains(message), "{scenario}: {error}");
        }
    }

    // Explicit opt-in: creates a uniquely named task in the real scheduler.
    #[test]
    #[ignore]
    fn scheduler_query_live_missing_and_existing_task() {
        let task = fresh_name().unwrap();
        println!("Disposable scheduler task: {task}");
        assert!(!query_task(&task, SCHEDULER_FACTORY).unwrap());
        register(&task, &env::current_exe().unwrap(), "version", Mode::Logon, false, false).unwrap();
        struct Cleanup(Option<String>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Some(task) = &self.0 {
                    if let Err(error) = remove_named(task) {
                        eprintln!("Failed to clean up scheduler task {task}: {error}");
                    }
                }
            }
        }
        let mut cleanup = Cleanup(Some(task.clone()));
        assert!(query_task(&task, SCHEDULER_FACTORY).unwrap());
        remove_named(&task).unwrap();
        cleanup.0 = None;
        assert!(!query_task(&task, SCHEDULER_FACTORY).unwrap());
    }

    #[test]
    fn xml_escapes_values_and_sets_required_options() {
        let s = xml(Path::new(r"C:\a & b\reposuite.exe"), "DOMAIN\\a<b", "supervise", Mode::Boot, true).unwrap();
        for part in ["a &amp; b", "a&lt;b", "<BootTrigger><Enabled>true</Enabled></BootTrigger>", "<LogonType>S4U</LogonType>", "<RunLevel>LeastPrivilege</RunLevel>", "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>", "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>", "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>", "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>", "<Hidden>true</Hidden>", "<Interval>PT1M</Interval>", "<Count>999</Count>"] { assert!(s.contains(part), "missing {part}"); }
        assert!(!s.contains("<LogonTrigger>"));
        let logon = xml(Path::new(r"C:\test.exe"), "DOMAIN\\a<b", "supervise", Mode::Logon, false).unwrap();
        assert!(logon.contains("<LogonTrigger>"));
        assert!(logon.contains("<Enabled>false</Enabled>"));
        assert!(logon.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(!logon.contains("<BootTrigger>"));
    }

    #[test]
    fn registration_failures_never_stop_or_remove_the_previous_task() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let fail = || io::Error::other("injected failure");
        let result = stage_before_stop(true, true,
            || { events.borrow_mut().push("register candidate"); Err(fail()) },
            |_| { events.borrow_mut().push("register check"); Ok("check".into()) },
            || { events.borrow_mut().push("stop old"); Ok(()) },
            |_| { events.borrow_mut().push("remove"); Ok(()) });
        assert!(result.is_err());
        assert_eq!(*events.borrow(), ["register candidate"]);
        events.borrow_mut().clear();
        let result = stage_before_stop(true, true,
            || { events.borrow_mut().push("register candidate"); Ok(("candidate".into(), Mode::Logon)) },
            |_| { events.borrow_mut().push("register check"); Err(fail()) },
            || { events.borrow_mut().push("stop old"); Ok(()) },
            |name| { assert_eq!(name, "candidate"); events.borrow_mut().push("remove candidate"); Ok(()) });
        assert!(result.is_err());
        assert_eq!(*events.borrow(), ["register candidate", "register check", "remove candidate"]);
    }

    #[test]
    fn stop_follows_both_registrations_and_failure_cleans_only_candidates() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let result = stage_before_stop(true, true,
            || { events.borrow_mut().push("candidate".to_owned()); Ok(("new".into(), Mode::Boot)) },
            |mode| { assert_eq!(mode, Mode::Boot); events.borrow_mut().push("check".to_owned()); Ok("check-task".into()) },
            || { events.borrow_mut().push("stop".to_owned()); Err(io::Error::other("injected")) },
            |name| { events.borrow_mut().push(format!("remove {name}")); Ok(()) });
        assert!(result.is_err());
        assert_eq!(*events.borrow(), ["candidate", "check", "stop", "remove new", "remove check-task"]);
    }

    #[test]
    fn recovery_never_stops_or_removes_the_old_task() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        cleanup_candidates("new", Some("check"), true, true,
            |name, private| { events.borrow_mut().push(format!("stop {name} {private}")); Ok(()) },
            |name| { events.borrow_mut().push(format!("remove {name}")); Ok(()) }).unwrap();
        assert_eq!(*events.borrow(), ["stop check true", "stop new false", "remove check", "remove new"]);
        events.borrow_mut().clear();
        let result = cleanup_candidates("new", Some("check"), true, true,
            |name, _| { events.borrow_mut().push(format!("stop {name}")); Err(io::Error::other("injected")) },
            |name| { events.borrow_mut().push(format!("remove {name}")); Ok(()) });
        assert!(result.is_err());
        assert_eq!(*events.borrow(), ["stop check"]);
    }

    #[test]
    #[ignore]
    fn live_boot_capability_probe() {
        assert!(admin_token().unwrap(), "test requires an elevated administrator token");
        assert!(boot_capable().unwrap(), "the disposable S4U task could not run");
    }

    #[test]
    fn task_xml_is_owner_private_and_removed() {
        let file = private_xml("test").unwrap();
        let path = file.0.clone();
        let acl = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", "$a = Get-Acl -LiteralPath $env:REPOSUITE_TEST_ACL; $o = (New-Object System.Security.Principal.NTAccount($a.Owner)).Translate([System.Security.Principal.SecurityIdentifier]).Value; if ($o -ne $env:REPOSUITE_TEST_SID -or !$a.AreAccessRulesProtected -or $a.Access.Count -ne 1 -or $a.Access[0].IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value -ne $o) { exit 1 }"])
            .env("REPOSUITE_TEST_ACL", &path).env("REPOSUITE_TEST_SID", user_sid().unwrap()).output().unwrap();
        assert!(acl.status.success(), "{}", String::from_utf8_lossy(&acl.stderr));
        assert!(path.exists());
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn gateway_directory_has_gateway_acl() {
        let path = env::temp_dir().join(format!("reposuite-gateway-acl-{}", std::process::id()));
        create_gateway_directory(&path).unwrap();
        let acl = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", "$a = Get-Acl -LiteralPath $env:REPOSUITE_TEST_ACL; $o = (New-Object System.Security.Principal.NTAccount($a.Owner)).Translate([System.Security.Principal.SecurityIdentifier]).Value; $ids = @($a.Access | ForEach-Object { $_.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value }); if ($o -ne $env:REPOSUITE_TEST_SID -or !$a.AreAccessRulesProtected -or $a.Access.Count -ne 2 -or $ids -notcontains $o -or $ids -notcontains 'S-1-5-18' -or @($a.Access | Where-Object { $_.IsInherited -or $_.AccessControlType -ne 'Allow' -or $_.FileSystemRights -ne 'FullControl' -or $_.InheritanceFlags -ne 'ContainerInherit, ObjectInherit' -or $_.PropagationFlags -ne 'None' }).Count -ne 0) { exit 1 }"])
            .env("REPOSUITE_TEST_ACL", &path).env("REPOSUITE_TEST_SID", user_sid().unwrap()).output().unwrap();
        fs::remove_dir(&path).unwrap();
        assert!(acl.status.success(), "{}", String::from_utf8_lossy(&acl.stderr));
    }

    #[test]
    fn provider_lookup_uses_windows_path_and_extensions() {
        let dir = env::temp_dir().join(format!("reposuite-provider-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("codex.cmd"), "").unwrap();
        let path = env::join_paths([dir.join("missing"), dir.clone()]).unwrap();
        assert!(super::super::have_in_path("codex", &path, ".EXE;.CMD"));
        assert!(!super::super::have_in_path("codex", &path, ".EXE"));
        assert!(!super::super::have_in_path("devin", &path, ".CMD"));
        fs::remove_file(dir.join("codex.cmd")).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn gateway_config_is_preserved_and_applied_only_to_gateway() {
        let mut p = super::super::paths();
        let dir = env::temp_dir().join(format!("reposuite-config-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        p.env_file = dir.join("gateway.env");
        write_config(&p).unwrap();
        fs::write(&p.env_file, "REPOSUITE_CLOUD_WSS=wss://example.invalid/gateway\nREPOSUITE_GATEWAY_LABEL=my host\nUNRELATED=ignored\n").unwrap();
        write_config(&p).unwrap();
        let mut command = Command::new("gateway.exe");
        configure_gateway(&mut command, &p).unwrap();
        let vars: Vec<_> = command.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.unwrap().to_string_lossy().into_owned())).collect();
        assert!(vars.contains(&("REPOSUITE_CLOUD_WSS".into(), "wss://example.invalid/gateway".into())));
        assert!(vars.contains(&("REPOSUITE_GATEWAY_LABEL".into(), "my host".into())));
        assert!(!vars.iter().any(|(k, _)| k == "UNRELATED"));
        fs::remove_file(&p.env_file).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    // Explicit opt-in: this test registers the current user's actual task.
    #[test]
    #[ignore]
    fn scheduled_task_lifecycle() {
        use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE}};
        let bin = PathBuf::from(env::var_os("REPOSUITE_SERVICE_TEST_BIN").expect("fixture bin required"));
        let exe = bin.join("reposuite.exe");
        let p = super::super::paths();
        assert!(!exists().unwrap() && !active(&p) && !p.root.join("current-version").exists(), "an installation already exists");
        struct Cleanup<'a>(&'a Paths);
        impl Drop for Cleanup<'_> { fn drop(&mut self) { let _ = delete(self.0); } }
        let _cleanup = Cleanup(&p);
        let cli = |verb: &str| {
            let out = Command::new(&exe).arg(verb).output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            print!("{verb} output:\n{stdout}{stderr}");
            assert!(out.status.success(), "{verb} failed");
        };
        for n in super::super::OWNED_BINS { let _ = fs::remove_file(bin.join(format!("{n}.exe.pid"))); }
        install(&exe).unwrap();
        assert!(exists().unwrap());
        println!("install: task exists");
        cli("start");
        let mut handles = Vec::new();
        let mut pids = Vec::new();
        for n in super::super::OWNED_BINS {
            let path = bin.join(format!("{n}.exe.pid"));
            let deadline = Instant::now() + Duration::from_secs(10);
            let pid: u32 = loop {
                if let Ok(s) = fs::read_to_string(&path) { if let Ok(pid) = s.parse() { break pid; } }
                assert!(Instant::now() < deadline, "worker {n} did not start");
                thread::sleep(Duration::from_millis(100));
            };
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            assert!(!handle.is_null());
            handles.push(handle);
            pids.push(pid);
            println!("worker {n}: pid {pid}");
        }
        assert!(active(&p));
        cli("status");
        cli("restart");
        for handle in handles {
            assert_eq!(unsafe { WaitForSingleObject(handle, 5000) }, WAIT_OBJECT_0, "worker survived stop");
            unsafe { CloseHandle(handle); }
        }
        println!("restart: previous workers exited");
        let mut restarted = Vec::new();
        for (n, old_pid) in super::super::OWNED_BINS.into_iter().zip(pids) {
            let path = bin.join(format!("{n}.exe.pid"));
            let deadline = Instant::now() + Duration::from_secs(10);
            let pid: u32 = loop {
                if let Ok(s) = fs::read_to_string(&path) { if let Ok(pid) = s.parse::<u32>() { if pid != old_pid { break pid; } } }
                assert!(Instant::now() < deadline, "worker {n} did not restart");
                thread::sleep(Duration::from_millis(100));
            };
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            assert!(!handle.is_null());
            restarted.push(handle);
        }
        cli("stop");
        for handle in restarted {
            assert_eq!(unsafe { WaitForSingleObject(handle, 5000) }, WAIT_OBJECT_0, "worker survived stop");
            unsafe { CloseHandle(handle); }
        }
        println!("stop: both workers exited");
        assert!(!active(&p));
        cli("start");
        cli("uninstall");
        assert!(!exists().unwrap() && !active(&p));
        println!("uninstall: task absent and supervisor stopped");
    }
}
