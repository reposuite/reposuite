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
        for code in [1, 2, 4, 255] {
            let err = classify(output(code)).unwrap_err();
            assert!(err.to_string().contains("access denied"), "exit code {code}: {err}");
        }
        let err = classify(Err(io::Error::new(io::ErrorKind::PermissionDenied, "cannot launch"))).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[cfg(unix)]
    #[test]
    fn terminated_query_is_an_error() {
        use std::os::unix::process::ExitStatusExt;
        let output = Output { status: std::process::ExitStatus::from_raw(9), stdout: vec![], stderr: b"terminated".to_vec() };
        assert!(classify(Ok(output)).unwrap_err().to_string().contains("terminated"));
    }
}
