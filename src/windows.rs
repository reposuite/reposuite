use std::{fs, io::{self, Read, Write}, os::windows::io::AsRawHandle, path::Path, sync::OnceLock, time::Duration};
use windows_sys::Win32::{Networking::WinSock::*, Storage::FileSystem::*, System::IO::OVERLAPPED};

pub struct UnixStream(SOCKET);

impl UnixStream {
    pub fn connect(path: &Path) -> io::Result<Self> {
        static INIT: OnceLock<i32> = OnceLock::new();
        let status = *INIT.get_or_init(|| unsafe {
            let mut data = std::mem::zeroed();
            WSAStartup(0x0202, &mut data)
        });
        if status != 0 { return Err(io::Error::from_raw_os_error(status)); }
        let path = path.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "socket path is not UTF-8"))?.as_bytes();
        let mut addr: SOCKADDR_UN = unsafe { std::mem::zeroed() };
        if path.contains(&0) || path.len() >= addr.sun_path.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid Unix socket path"));
        }
        addr.sun_family = AF_UNIX;
        for (dst, src) in addr.sun_path.iter_mut().zip(path) { *dst = *src as _; }
        let socket = unsafe { socket(AF_UNIX as i32, SOCK_STREAM, 0) };
        if socket == INVALID_SOCKET { return Err(socket_error()); }
        let stream = Self(socket);
        let len = (std::mem::size_of_val(&addr.sun_family) + path.len() + 1) as i32;
        if unsafe { connect(socket, &addr as *const _ as *const SOCKADDR, len) } == SOCKET_ERROR { return Err(socket_error()); }
        Ok(stream)
    }
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let millis = timeout.map(|d| d.as_millis().clamp(1, u32::MAX as u128) as u32).unwrap_or(0);
        if unsafe { setsockopt(self.0, SOL_SOCKET, SO_RCVTIMEO, &millis as *const _ as *const u8, std::mem::size_of_val(&millis) as i32) } == SOCKET_ERROR { return Err(socket_error()); }
        Ok(())
    }
}
fn socket_error() -> io::Error { io::Error::from_raw_os_error(unsafe { WSAGetLastError() }) }
impl Read for UnixStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() { return Ok(0); }
        let n = unsafe { recv(self.0, buf.as_mut_ptr(), buf.len().min(i32::MAX as usize) as i32, 0) };
        if n == SOCKET_ERROR { Err(socket_error()) } else { Ok(n as usize) }
    }
}
impl Write for UnixStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() { return Ok(0); }
        let n = unsafe { send(self.0, buf.as_ptr(), buf.len().min(i32::MAX as usize) as i32, 0) };
        if n == SOCKET_ERROR { Err(socket_error()) } else { Ok(n as usize) }
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}
impl Drop for UnixStream { fn drop(&mut self) { unsafe { closesocket(self.0); } } }

pub fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    if unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn reject_symlink(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => Err(io::Error::other("refusing reparse point")),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
pub fn lock_file(file: &fs::File, nonblocking: bool) -> io::Result<()> {
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    let flags = LOCKFILE_EXCLUSIVE_LOCK | if nonblocking { LOCKFILE_FAIL_IMMEDIATELY } else { 0 };
    if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, u32::MAX, u32::MAX, &mut overlapped) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
unsafe extern "system" fn pair_handler(event: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_C_EVENT, CTRL_BREAK_EVENT};
    if event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT {
        super::PAIR_INTERRUPTED.store(true, std::sync::atomic::Ordering::Relaxed);
        1
    } else { 0 }
}
pub fn install_pair_handler() -> bool {
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(pair_handler), 1) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn unix_socket_http_round_trip() {
        let mut data = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { WSAStartup(0x0202, &mut data) }, 0);
        let path = std::env::temp_dir().join(format!("rs-{}.sock", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut addr: SOCKADDR_UN = unsafe { std::mem::zeroed() };
        addr.sun_family = AF_UNIX;
        let name = path.to_str().unwrap().as_bytes();
        assert!(name.len() < addr.sun_path.len());
        for (dst, src) in addr.sun_path.iter_mut().zip(name) { *dst = *src as _; }
        let listener = unsafe { socket(AF_UNIX as i32, SOCK_STREAM, 0) };
        assert_ne!(listener, INVALID_SOCKET);
        assert_eq!(unsafe { bind(listener, &addr as *const _ as *const SOCKADDR, (std::mem::size_of_val(&addr.sun_family) + name.len() + 1) as i32) }, 0, "{}", socket_error());
        assert_eq!(unsafe { listen(listener, 1) }, 0);
        let server = thread::spawn(move || {
            let client = unsafe { accept(listener, std::ptr::null_mut(), std::ptr::null_mut()) };
            assert_ne!(client, INVALID_SOCKET);
            let mut buf = [0; 1024];
            let n = unsafe { recv(client, buf.as_mut_ptr(), buf.len() as i32, 0) };
            assert!(n > 0 && buf[..n as usize].starts_with(b"GET /test HTTP/1.1"));
            let response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            assert_eq!(unsafe { send(client, response.as_ptr(), response.len() as i32, 0) }, response.len() as i32);
            unsafe { shutdown(client, SD_SEND); closesocket(client); closesocket(listener); }
        });
        assert_eq!(super::super::http_unix(&path, "GET", "/test", None), Some((200, "ok".into())));
        server.join().unwrap();
        let _ = fs::remove_file(path);
    }

    #[test]
    fn lock_excludes_another_handle_until_close() {
        let path = std::env::temp_dir().join(format!("rs-lock-{}", std::process::id()));
        let first = fs::OpenOptions::new().read(true).write(true).create(true).open(&path).unwrap();
        let second = fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        lock_file(&first, true).unwrap();
        assert!(lock_file(&second, true).is_err());
        drop(first);
        lock_file(&second, true).unwrap();
        drop(second);
        fs::remove_file(path).unwrap();
    }
}
