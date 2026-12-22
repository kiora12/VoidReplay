//! Verification of VOID release metadata, packages and installation layout.
//! No network, executable paths or command lines are accepted from the feed.

mod archive;
mod manifest;
mod stage;

pub use archive::unpack;
pub use manifest::{Asset, Kind, LATEST, MANIFEST, MAX_MANIFEST, Release, digest, read_manifest};
pub use stage::{Stage, installed_dir, open_readonly, restart, update_dir};

#[must_use]
pub fn stage_name(name: &str) -> bool {
    name.strip_prefix(".void-update-")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
