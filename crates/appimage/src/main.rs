//! The Linux AppImage uses a small extraction runtime with a standard SquashFS payload.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    match linux::run() {
        Ok(code) => std::process::ExitCode::from(code),
        Err(error) => {
            eprintln!("PCBcraft AppImage: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("PCBcraft's AppImage packager requires Linux x86-64.");
    std::process::ExitCode::FAILURE
}
