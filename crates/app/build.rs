//! Embed the source commit for About in desktop and browser builds.
use std::{env, path::Path, process::Command};

/// Read an optional Git value without making Git a requirement for source archives.
fn git(root: &Path, arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").current_dir(root).args(arguments).output().ok()?;
    output.status.success().then_some(())?;
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.trim().to_owned())
}

/// Resolve metadata paths through Git so linked worktrees and packed branches also refresh About.
fn watch_git_path(root: &Path, name: &str) {
    if let Some(path) = git(root, &["rev-parse", "--path-format=absolute", "--git-path", name])
        && let Some(existing) = Path::new(&path).ancestors().find(|path| path.exists())
    {
        println!("cargo::rerun-if-changed={}", existing.display());
    }
}

/// Watch the checked-out ref even when its next commit changes no Rust source.
fn checkout_revision(root: &Path) -> Option<String> {
    let marker = root.join(".git");
    if !marker.exists() {
        return None;
    }
    if marker.is_file() {
        println!("cargo::rerun-if-changed={}", marker.display());
    }
    watch_git_path(root, "HEAD");
    if let Some(branch) = git(root, &["symbolic-ref", "--quiet", "HEAD"]) {
        watch_git_path(root, &branch);
        if let Some(path) = git(root, &["rev-parse", "--path-format=absolute", "--git-path", "packed-refs"])
            && Path::new(&path).is_file()
        {
            println!("cargo::rerun-if-changed={path}");
        }
    }
    git(root, &["rev-parse", "--verify", "HEAD"])
}

fn main() -> Result<(), String> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=PCBCRAFT_BUILD_SHA");
    let root = env::var_os("CARGO_MANIFEST_DIR").ok_or("Cargo did not provide CARGO_MANIFEST_DIR")?;
    let revision = env::var("PCBCRAFT_BUILD_SHA").ok().or_else(|| checkout_revision(&Path::new(&root).join("../..")));
    if let Some(revision) = revision {
        if !matches!(revision.len(), 40 | 64) || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Expected a full hexadecimal commit SHA for PCBCRAFT_BUILD_SHA.".into());
        }
        println!("cargo::rustc-env=PCBCRAFT_BUILD_SHA={revision}");
    }
    Ok(())
}
