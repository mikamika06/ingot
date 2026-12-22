use std::path::Path;

use crate::error::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveFlavor {
    Casper,
    DebianLive,
}

#[derive(Clone, Debug)]
pub struct LiveIso {
    pub flavor: LiveFlavor,
    pub name: String,
}

pub fn inspect(_path: &Path) -> Result<Option<LiveIso>, Error> {
    Ok(None)
}
