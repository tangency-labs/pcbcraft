/// Use the per-user OS cache location and ignore relative environment overrides.
pub(crate) fn directory() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    fn absolute_env(name: &str) -> Option<PathBuf> {
        std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute())
    }

    let base = if cfg!(target_os = "windows") {
        absolute_env("LOCALAPPDATA")?.join("PCBcraft").join("Cache")
    } else if cfg!(target_os = "macos") {
        absolute_env("HOME")?.join("Library").join("Caches").join("pcbcraft")
    } else {
        absolute_env("XDG_CACHE_HOME").or_else(|| absolute_env("HOME").map(|home| home.join(".cache")))?.join("pcbcraft")
    };
    Some(base)
}
