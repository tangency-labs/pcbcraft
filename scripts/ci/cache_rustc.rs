use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::process::{Command, ExitCode};

fn option_value<'a>(args: &'a [OsString], option: &str) -> Option<&'a str> {
    args.windows(2).find(|pair| pair[0] == option).and_then(|pair| pair[1].to_str())
}

fn compiler_command(compiler: &OsStr, args: &[OsString]) -> Command {
    let cached_crates = env::var("PCBCRAFT_COMPILER_CACHE_CRATES").unwrap_or_default();
    let wanted = option_value(args, "--crate-name").is_some_and(|name| cached_crates.split_whitespace().any(|cached| cached == name));
    let is_library = matches!(option_value(args, "--crate-type"), Some("lib" | "rlib"));
    let mut command = if wanted && is_library && !args.iter().any(|arg| arg == "--test") {
        let mut sccache = Command::new("sccache");
        sccache.arg(compiler);
        sccache
    } else {
        Command::new(compiler)
    };
    command.args(args);
    command
}

fn main() -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    let compiler = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Cargo must supply the rustc path"))?;
    let args = args.collect::<Vec<_>>();
    let status = compiler_command(&compiler, &args).status()?;
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}
