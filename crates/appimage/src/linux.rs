use backhand::{FilesystemCompressor, FilesystemReader, FilesystemWriter, InnerNode, NodeHeader, compression::Compressor};
use std::{
    error::Error,
    ffi::OsStr,
    fs::{self, File, OpenOptions, Permissions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::ExitStatusExt,
    },
    path::{Component, Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const MARKER: &[u8] = b"AI\x02";
/// Desktop launchers such as AppImageLauncher start a copy of the runtime with the type marker
/// cleared and name the image to open in this variable.
const TARGET: &str = "TARGET_APPIMAGE";

/// Package the supplied AppDir when run as a build tool, or unpack and launch the payload of
/// this image. A runtime copy without the marker opens the image its launcher names instead.
pub(super) fn run() -> Result<u8> {
    let (mut image, mut header) = open("/proc/self/exe".as_ref())?;
    let mut exe = std::env::current_exe()?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let target = std::env::var_os(TARGET).filter(|path| !path.is_empty()).map(PathBuf::from);
    let mut own = true;
    if let Some(target) = target
        && header[8..11] != *MARKER
    {
        (image, header) = open(&target)?;
        if header[8..11] != *MARKER {
            return Err(format!("{TARGET} does not name an AppImage: {}", target.display()).into());
        }
        // The application gets the absolute path of the image file, as from a direct start.
        exe = fs::canonicalize(&target)?;
        own = false;
    }
    let offset = payload_offset(&header)?;
    if &header[8..11] == MARKER {
        match args.as_slice() {
            [arg] if arg == "--appimage-offset" => {
                println!("{offset}");
                Ok(0)
            }
            [arg] if arg == "--appimage-extract" => {
                let output = std::env::current_dir()?.join("squashfs-root");
                fs::create_dir(&output)?;
                if let Err(error) = unpack(image, offset, &output) {
                    let _ = fs::remove_dir_all(output);
                    return Err(error);
                }
                Ok(0)
            }
            [first, rest @ ..] if first == "--appimage-extract-and-run" => launch(image, offset, &exe, rest, own),
            _ => launch(image, offset, &exe, &args, own),
        }
    } else if let [command, appdir, output] = args.as_slice()
        && command == "pack"
    {
        pack(image, offset, Path::new(appdir), Path::new(output))?;
        Ok(0)
    } else {
        Err("Usage: pcbcraft-appimage pack <AppDir> <output.AppImage>".into())
    }
}

/// Open a runtime or image and read its ELF header.
fn open(path: &Path) -> Result<(File, [u8; 64])> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    Ok((file, header))
}

/// A type 2 AppImage payload starts just after the ELF64 section table.
fn payload_offset(header: &[u8; 64]) -> Result<u64> {
    if !header.starts_with(b"\x7fELF\x02\x01") || header[18..20] != [62, 0] {
        return Err("Expected a little-endian x86-64 ELF runtime.".into());
    }
    let section_offset = u64::from_le_bytes(header[40..48].try_into()?);
    let entry_size = u64::from(u16::from_le_bytes(header[58..60].try_into()?));
    let count = u64::from(u16::from_le_bytes(header[60..62].try_into()?));
    if section_offset < 64 || entry_size != 64 || count == 0 {
        return Err("The ELF runtime is missing its section table.".into());
    }
    section_offset.checked_add(entry_size * count).ok_or_else(|| "Invalid ELF section table size.".into())
}

/// Write the standard type 2 marker and append the compressed AppDir to a copy of the runtime.
/// The payload uses zlib, the one method every SquashFS reader supports, so desktop integration
/// tools can read the desktop entry and icon.
fn pack(mut runtime: File, offset: u64, appdir: &Path, output: &Path) -> Result<()> {
    if !appdir.join("AppRun").is_file() {
        return Err("The AppDir must contain AppRun.".into());
    }
    let mut filesystem = FilesystemWriter::default();
    filesystem.set_root_mode(0o755);
    filesystem.set_compressor(FilesystemCompressor::new(Compressor::Gzip, None)?);
    add_entries(&mut filesystem, appdir, Path::new(""))?;

    let parent = output.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    runtime.rewind()?;
    if io::copy(&mut runtime.take(offset), staged.as_file_mut())? != offset {
        return Err("The ELF runtime is truncated.".into());
    }
    staged.as_file_mut().seek(SeekFrom::Start(8))?;
    staged.as_file_mut().write_all(MARKER)?;
    filesystem.write_with_offset(staged.as_file_mut(), offset)?;
    staged.as_file().set_permissions(Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(output)?;
    Ok(())
}

/// Add regular files and directories with normalized owners and deterministic ordering.
fn add_entries(filesystem: &mut FilesystemWriter<'_, '_, '_>, root: &Path, relative: &Path) -> Result<()> {
    let mut entries = fs::read_dir(root.join(relative))?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = relative.join(entry.file_name());
        let metadata = entry.metadata()?;
        let permissions = (metadata.permissions().mode() & 0o777) as u16;
        let header = NodeHeader::new(permissions, 0, 0, 0);
        if metadata.is_dir() {
            filesystem.push_dir(&path, header)?;
            add_entries(filesystem, root, &path)?;
        } else if metadata.is_file() {
            filesystem.push_file_from_path(entry.path(), &path, header)?;
        } else {
            return Err(format!("Unsupported AppDir entry: {}", path.display()).into());
        }
    }
    Ok(())
}

/// Extract into a new, privately owned directory. Reject links, special files and path escapes.
fn unpack(image: File, offset: u64, into: &Path) -> Result<()> {
    let filesystem = FilesystemReader::from_reader_with_offset(BufReader::new(image), offset)?;
    for node in filesystem.files() {
        let relative = node.fullpath.strip_prefix("/")?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        if relative.components().any(|part| !matches!(part, Component::Normal(_))) {
            return Err("An AppImage entry points outside the AppDir.".into());
        }
        let path = into.join(relative);
        match &node.inner {
            InnerNode::Dir(_) => fs::create_dir_all(path)?,
            InnerNode::File(file) => {
                fs::create_dir_all(path.parent().ok_or("Missing AppDir parent.")?)?;
                let mut output = OpenOptions::new().write(true).create_new(true).open(path)?;
                io::copy(&mut filesystem.file(file).reader(), &mut output)?;
                output.set_permissions(Permissions::from_mode(u32::from(node.header.permissions & 0o777)))?;
            }
            _ => return Err("Unsupported entry in AppImage payload.".into()),
        }
    }
    Ok(())
}

/// Keep the AppDir alive until the editor exits. Identify the image inode to the updater only
/// when the image runs as this program (`own`): Linux refuses writes to the file of a running
/// program, and gives no such hold on an image that a launcher names.
fn launch(image: File, offset: u64, exe: &Path, args: &[impl AsRef<OsStr>], own: bool) -> Result<u8> {
    const INODE: &str = "PCBCRAFT_APPIMAGE_INODE";
    let metadata = image.metadata()?;
    let unpacked = tempfile::Builder::new().prefix("pcbcraft-appimage-").tempdir()?;
    unpack(image, offset, unpacked.path())?;
    let mut command = Command::new(unpacked.path().join("AppRun"));
    command.args(args).env("APPIMAGE", exe).env("APPDIR", unpacked.path()).env_remove(INODE);
    if own {
        command.env(INODE, format!("{}:{}", metadata.dev(), metadata.ino()));
    }
    let status = command.status()?;
    Ok(status.code().or_else(|| status.signal().map(|signal| 128 + signal)).and_then(|code| u8::try_from(code).ok()).unwrap_or(1))
}
