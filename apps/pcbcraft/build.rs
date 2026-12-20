//! Embed the application icon in the Windows executable.
#![forbid(unsafe_code)]

/// On a Windows target, compile `assets/app-icon/pcbcraft.ico` into `pcbcraft.exe` as icon
/// resource 1, the icon Explorer, shortcuts and a pinned taskbar entry show for the file. Other
/// targets build without a resource. The window's own icon is set at runtime and does not depend
/// on this.
///
/// # Errors
/// Fails the build when the icon cannot be copied or the resource compiler fails.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/app-icon/pcbcraft.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    let copy = out.join("pcbcraft.ico");
    std::fs::copy(icon, &copy)?;
    let rc = out.join("pcbcraft.rc");
    std::fs::write(&rc, format!("1 ICON \"{}\"\n", copy.display().to_string().replace('\\', "/")))?;
    embed_resource::compile_for(&rc, ["pcbcraft"], embed_resource::NONE).manifest_required()?;
    Ok(())
}
