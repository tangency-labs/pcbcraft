//! Native library folders named with `--library`, for headless modes that otherwise know just
//! the bundled libraries. Each folder is read as the desktop's Add library does, including the
//! 3D model files in its `models/assets/`; nothing is written or remembered.

use std::{
    io::{self, Write},
    path::Path,
    sync::Arc,
};

use pcbcraft_engine::{
    Session,
    library::sources::{Catalog, NativeSource},
};

/// The bundled libraries together with the folders a command line named.
#[derive(Debug)]
pub(crate) struct Libraries {
    /// Every library, for reading models without a session.
    pub(crate) catalog: Arc<Catalog>,
    /// The named folders under their session source IDs, in command line order.
    pub(crate) sources: Vec<(String, Arc<NativeSource>)>,
}

/// Read `folders` and check them against each other and the bundled libraries. An item file that
/// cannot be read is a warning on stderr and the rest of its library loads, as on the desktop.
///
/// # Errors
///
/// A folder that is missing, is not a library or exceeds the library limits, and an item revision
/// whose content differs from the same revision elsewhere: the catalog would offer neither copy.
/// The message names the folder.
pub(crate) fn open(folders: &[&Path]) -> Result<Libraries, String> {
    let mut session = Session::default();
    let mut sources = Vec::new();
    for (index, folder) in folders.iter().enumerate() {
        let refused = |error: String| format!("could not load library {}: {error}", folder.display());
        // The model reader opens this path at export time, so it must not depend on the working folder.
        let root = std::path::absolute(folder).map_err(|error| refused(error.to_string()))?;
        let source = Arc::new(pcbcraft_storage::library::load(&root).map_err(refused)?);
        let id = format!("native-{}", index + 1);
        session.install_library_source(&id, Arc::clone(&source)).map_err(|error| refused(error.to_string()))?;
        if let Some(item) = source.items().iter().find(|item| session.libraries().conflicting(&item.key)) {
            let key = &item.key;
            return Err(refused(format!(
                "{}: conflicting {:?} {}/{} revision {}; use a new revision",
                item.file, key.kind, key.library, key.id, key.revision
            )));
        }
        for problem in source.problems() {
            // A closed stderr must not stop the command the warning belongs to.
            let _ = writeln!(io::stderr(), "pcbcraft-cli: warning: library {}: {problem}", folder.display());
        }
        sources.push((id, source));
    }
    Ok(Libraries { catalog: session.model_catalog(), sources })
}
