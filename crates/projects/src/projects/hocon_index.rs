//! Пассивный индекс HOCON использует общее шардированное хранилище фактов.
use super::document_index::FactCache;
pub use super::document_index::IndexStats;
#[cfg(test)]
use super::document_index::{bucket, key};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    io,
    path::{Path, PathBuf},
};
#[cfg(test)]
mod tests;

pub fn refresh_paths<F: Serialize>(
    root: &Path,
    paths: &[PathBuf],
    complete: bool,
    facts_version: u32,
    parse: impl Fn(&str) -> Option<F>,
    check: impl Fn() -> bool,
) -> io::Result<IndexStats> {
    FactCache::for_hocon(facts_version).refresh_paths(root, paths, complete, |_, s| parse(s), check)
}
pub fn update_paths<F: Serialize>(
    root: &Path,
    paths: &[PathBuf],
    facts_version: u32,
    parse: impl Fn(&str) -> Option<F>,
    check: impl Fn() -> bool,
) -> io::Result<IndexStats> {
    FactCache::for_hocon(facts_version).update_paths(root, paths, |_, s| parse(s), check)
}
pub fn load<F: DeserializeOwned>(
    root: &Path,
    relative: &Path,
    facts_version: u32,
) -> io::Result<Option<F>> {
    FactCache::for_hocon(facts_version).load(root, relative)
}
pub fn visit_loaded<F: DeserializeOwned>(
    root: &Path,
    paths: &[PathBuf],
    version: u32,
    visit: impl FnMut(&Path, Option<F>) -> bool,
) -> io::Result<()> {
    FactCache::for_hocon(version).visit_loaded(root, paths, visit)
}
