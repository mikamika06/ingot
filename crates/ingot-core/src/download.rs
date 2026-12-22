use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::error::Error;

#[derive(Clone, Debug)]
pub struct Product {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub releases: Vec<String>,
    pub editions: Vec<String>,
    pub languages: Vec<String>,
    pub archs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub product: String,
    pub release: Option<String>,
    pub edition: Option<String>,
    pub language: Option<String>,
    pub arch: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub url: String,
    pub file_name: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct DownloadProgress {
    pub bytes: u64,
    pub total: Option<u64>,
    pub rate: f64,
    pub verifying: bool,
}

pub fn products() -> Vec<Product> {
    Vec::new()
}

pub fn options(_choice: &Choice) -> Result<Options, Error> {
    Err(Error::System("ISO download is not built yet".into()))
}

pub fn resolve(_choice: &Choice) -> Result<Resolved, Error> {
    Err(Error::System("ISO download is not built yet".into()))
}

pub fn fetch(
    _r: &Resolved,
    _dir: &Path,
    _cancel: &AtomicBool,
    _on_progress: &mut dyn FnMut(&DownloadProgress),
) -> Result<PathBuf, Error> {
    Err(Error::System("ISO download is not built yet".into()))
}
