//! Embed the application icon and version in the Windows executable.
#![forbid(unsafe_code)]

/// On a Windows target, compile `assets/app-icon/pcbcraft.ico` into `pcbcraft.exe` as icon
/// resource 1, the icon Explorer, shortcuts and a pinned taskbar entry show for the file, with the
/// crate version beside it. Other targets build without a resource. The window's own icon is set at runtime and does not depend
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
    let icon = copy.display().to_string().replace('\\', "/");
    std::fs::write(&rc, resource_script(&icon, &std::env::var("CARGO_PKG_VERSION")?)?)?;
    embed_resource::compile_for(&rc, ["pcbcraft"], embed_resource::NONE).manifest_required()?;
    Ok(())
}

/// The resource script: the icon, and the version and names Windows shows for the program
/// (Properties > Details, Task Manager, "Open with"). Installers read the version from it too.
fn resource_script(icon: &str, version: &str) -> Result<String, Box<dyn std::error::Error>> {
    // The numeric fields have no pre-release part; the text keeps it.
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let numbers = core.split('.').map(str::parse::<u16>).collect::<Result<Vec<_>, _>>()?;
    let [major, minor, patch] = numbers[..] else { return Err(format!("unexpected version {version}").into()) };
    Ok(format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "PCBcraft contributors"
      VALUE "FileDescription", "PCBcraft"
      VALUE "FileVersion", "{version}"
      VALUE "OriginalFilename", "pcbcraft.exe"
      VALUE "ProductName", "PCBcraft"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    ))
}
