//! The libraries of one folder, listed so that one of them can be opened: KiCad keeps its
//! symbol libraries as many files side by side.

use super::{Opened, is_symbol_library};
use std::path::{Path, PathBuf};

/// What a path chosen in the window or given to its command turned out to be.
#[derive(Debug)]
pub(super) enum Found {
    Library(Opened),
    Folder(Folder),
}

impl Found {
    /// Read the library at `path`, or list the libraries in it when it is an ordinary folder.
    /// Call from a worker.
    pub(super) fn read(path: &Path) -> Result<Self, String> {
        if is_symbol_library(path) {
            return Opened::read(path).map(Self::Library);
        }
        Ok(Self::Folder(Folder::new(path.to_path_buf(), pcbcraft_storage::kicad::symbol_libraries(path)?)))
    }
}

/// A folder's libraries as they were listed, with the search and the current row.
#[derive(Debug)]
pub(super) struct Folder {
    pub(super) path: PathBuf,
    libraries: Vec<PathBuf>,
    /// The libraries' file names, in the same order.
    names: Vec<String>,
    pub(super) query: String,
    /// The positions listed for the query in `listed`.
    rows: Vec<usize>,
    listed: Option<String>,
    current: Option<usize>,
    reveal: bool,
}

impl Folder {
    fn new(path: PathBuf, libraries: Vec<PathBuf>) -> Self {
        let names = libraries.iter().map(|library| library.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        let mut folder = Self { path, libraries, names, query: String::new(), rows: Vec::new(), listed: None, current: None, reveal: false };
        folder.list();
        folder
    }

    /// How many libraries the folder has.
    pub(super) fn len(&self) -> usize {
        self.libraries.len()
    }

    /// Rebuild the rows when the query changed; every word of it must occur in the file name.
    /// The current row stays while it is listed and is the first one otherwise.
    pub(super) fn list(&mut self) {
        let query = self.query.trim().to_lowercase();
        if self.listed.as_ref() == Some(&query) {
            return;
        }
        self.rows = (0..self.names.len())
            .filter(|&position| {
                let name = self.names[position].to_lowercase();
                query.split_whitespace().all(|word| name.contains(word))
            })
            .collect();
        self.listed = Some(query);
        if !self.current.is_some_and(|current| self.rows.contains(&current)) {
            self.current = self.rows.first().copied();
        }
        self.reveal = true;
    }

    /// How many libraries are listed.
    pub(super) fn listed(&self) -> usize {
        self.rows.len()
    }

    /// The name in listed row `index` and whether it is the current one.
    pub(super) fn row(&self, index: usize) -> (&str, bool) {
        let position = self.rows[index];
        (&self.names[position], self.current == Some(position))
    }

    /// The row to scroll to, once after it changed.
    pub(super) fn take_reveal(&mut self) -> Option<usize> {
        std::mem::take(&mut self.reveal).then(|| self.at()).flatten()
    }

    fn at(&self) -> Option<usize> {
        self.rows.iter().position(|&row| Some(row) == self.current)
    }

    /// Move the current row down or up.
    pub(super) fn step(&mut self, forward: bool) {
        let Some(at) = self.at() else { return };
        let next = if forward { (at + 1).min(self.rows.len() - 1) } else { at.saturating_sub(1) };
        self.current = Some(self.rows[next]);
        self.reveal = true;
    }

    /// Make listed row `index` the current one.
    pub(super) fn pick(&mut self, index: usize) {
        self.current = self.rows.get(index).copied();
    }

    /// The current library's path, if one is listed.
    pub(super) fn library(&self) -> Option<PathBuf> {
        self.at()?;
        self.libraries.get(self.current?).cloned()
    }
}
