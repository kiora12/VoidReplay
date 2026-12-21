//! The gallery's advisory preferences and its explicitly requested inventory.
//! Nothing in this module schedules scans or removes media.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub limit_gb: u16,
    favorites: BTreeSet<String>,
}

fn key(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) { path.replace('/', "\\").to_lowercase() } else { path.into_owned() }
}

impl Preferences {
    #[must_use]
    pub fn favorite(&self, path: &Path) -> bool {
        !self.favorites.is_empty() && self.favorites.contains(&key(path))
    }

    pub fn set_favorite(&mut self, path: &Path, yes: bool) {
        if yes {
            self.favorites.insert(key(path));
        } else {
            self.favorites.remove(&key(path));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Path relative to the library (or the matching tree in the trash).
    pub relative: PathBuf,
    pub bytes: u64,
    pub modified: SystemTime,
    pub duplicate_of: Option<PathBuf>,
}

#[derive(Debug, Default, Clone)]
pub struct Inventory {
    pub root: PathBuf,
    pub files: Vec<Entry>,
    pub trash: Vec<Entry>,
    pub bytes: u64,
    pub trash_bytes: u64,
    pub verified: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LibraryView {
    pub preferences: Arc<Preferences>,
    pub inventory: Option<Arc<Inventory>>,
    pub working: bool,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum LibraryAction {
    Analyze,
    Duplicates,
    Close,
    SetFavorite(PathBuf, bool),
    SetLimit(u16),
    ToTrash(Entry),
    Restore(Entry),
    OpenTrash,
}
