//! Standalone CLI for headless installations without a desktop executable.
fn main() -> std::process::ExitCode {
    pcbcraft_cli::run(std::env::args_os().skip(1).collect())
}
