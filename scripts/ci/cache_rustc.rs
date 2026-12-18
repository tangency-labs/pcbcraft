use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::process::{Command, ExitCode};

fn option_value<'a>(args: &'a [OsString], option: &str) -> Option<&'a str> {
    args.windows(2).find(|pair| pair[0] == option).and_then(|pair| pair[1].to_str())
}

/// Use sccache for a selected package from a SolidCraft Git checkout when
/// rustc is compiling a `lib` or `rlib` without `--test`. Invoke the compiler
/// directly for all other calls.
fn compiler_command(compiler: &OsStr, args: &[OsString]) -> Command {
    let packages = env::var("PCBCRAFT_COMPILER_CACHE_PACKAGES").unwrap_or_default();
    let package_is_selected = env::var("CARGO_PKG_NAME").is_ok_and(|name| packages.split_whitespace().any(|selected| selected == name));
    let from_solidcraft = env::var_os("CARGO_MANIFEST_DIR").zip(env::var_os("PCBCRAFT_CARGO_GIT_CHECKOUTS")).is_some_and(|(manifest, checkouts)| {
        Path::new(&manifest)
            .strip_prefix(checkouts)
            .ok()
            .and_then(|relative| relative.components().next())
            .and_then(|checkout| checkout.as_os_str().to_str())
            .is_some_and(|name| name.starts_with("solidcraft-"))
    });
    let is_library = matches!(option_value(args, "--crate-type"), Some("lib" | "rlib"));
    let mut command = if package_is_selected && from_solidcraft && is_library && !args.iter().any(|arg| arg == "--test") {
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
    Ok(status.code().and_then(|code| u8::try_from(code).ok()).map_or(ExitCode::FAILURE, ExitCode::from))
}
