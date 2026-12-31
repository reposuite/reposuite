use std::{io, process::Output};

// The query adapter reserves exit code 3 for GetTask's ERROR_FILE_NOT_FOUND.
// All other failures are errors, including failures to connect to the service.
pub fn classify(output: io::Result<Output>) -> io::Result<bool> {
    let output = output?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(3) => Ok(false),
        _ => Err(io::Error::other(format!("scheduler query failed ({}): {} {}",
            output.status, String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    fn output(code: i32) -> io::Result<Output> {
        use std::os::unix::process::ExitStatusExt;
        Ok(Output { status: std::process::ExitStatus::from_raw(code << 8), stdout: vec![], stderr: b"access denied".to_vec() })
    }
    #[cfg(windows)]
    fn output(code: i32) -> io::Result<Output> {
        use std::os::windows::process::ExitStatusExt;
        Ok(Output { status: std::process::ExitStatus::from_raw(code as u32), stdout: vec![], stderr: b"access denied".to_vec() })
    }

    #[test]
    fn classifies_only_the_reserved_missing_status_as_absent() {
        assert!(classify(output(0)).unwrap());
        assert!(!classify(output(3)).unwrap());
        let err = classify(output(1)).unwrap_err();
        assert!(err.to_string().contains("access denied"));
        assert!(classify(Err(io::Error::new(io::ErrorKind::PermissionDenied, "cannot launch"))).is_err());
    }
}
