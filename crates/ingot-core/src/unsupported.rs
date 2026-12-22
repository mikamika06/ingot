use std::fs::File;
use std::path::Path;

use crate::error::Error;
use crate::flash::AuthMode;
use crate::guard::{Drive, Policy, Verdict};

const UNSUPPORTED: &str = "writing to devices is not implemented on this operating system yet";

pub(crate) fn check(device: &str, _policy: Policy) -> Verdict {
    Verdict::refused(device, UNSUPPORTED)
}

pub(crate) fn list(_policy: Policy) -> Result<Vec<Drive>, Error> {
    Ok(Vec::new())
}

pub(crate) fn mount_of(_path: &Path) -> Option<(String, String)> {
    None
}

pub(crate) fn device_of_mount_source(from: &str) -> Option<String> {
    from.strip_prefix("/dev/").map(str::to_string)
}

pub(crate) fn unmount_disk(_drive: &Drive) -> Result<(), Error> {
    Err(Error::System(UNSUPPORTED.into()))
}

pub(crate) fn eject_disk(_drive: &Drive) -> Result<(), Error> {
    Err(Error::System(UNSUPPORTED.into()))
}

pub(crate) fn open_raw(_drive: &Drive, _auth: AuthMode, _prompt: &str) -> Result<File, Error> {
    Err(Error::System(UNSUPPORTED.into()))
}

pub(crate) fn sync_device(file: &File) -> Result<(), Error> {
    file.sync_all().map_err(|e| Error::io("Flushing the drive failed", e))
}

pub(crate) fn set_nocache(_file: &File) {}

pub(crate) fn is_test_disk(drive: &Drive) -> bool {
    drive.kind.is_test_disk()
}
