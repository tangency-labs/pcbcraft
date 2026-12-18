//! Verify headless dispatch before window creation, even without a display server.
use std::process::Command;

/// The same help flag must reach the correct parser and bad CLI arguments must still exit 2.
#[test]
fn cli_mode_preserves_the_desktop_and_cli_contracts() -> std::io::Result<()> {
    for (args, prefix, code) in [
        (&["--help"][..], "Usage: pcbcraft ", 0),
        (&["--cli", "--help"][..], "Usage: pcbcraft-cli ", 0),
        (&["--cli", "--invalid-option"][..], "Usage: pcbcraft-cli ", 2),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_pcbcraft")).args(args).output()?;
        assert_eq!(output.status.code(), Some(code));
        let (message, empty) = if code == 0 { (output.stdout, output.stderr) } else { (output.stderr, output.stdout) };
        assert!(message.starts_with(prefix.as_bytes()), "{args:?}");
        assert!(empty.is_empty(), "{args:?}");
    }
    Ok(())
}
