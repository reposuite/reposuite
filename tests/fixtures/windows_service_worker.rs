fn main() {
    let exe = std::env::current_exe().unwrap();
    std::fs::write(format!("{}.pid", exe.display()), std::process::id().to_string()).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(120));
}
