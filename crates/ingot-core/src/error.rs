use std::fmt;
use std::io;

use crate::guard::Refusal;

#[derive(Debug)]
pub enum Error {
    Refused(Refusal),
    Image(String),
    Io { context: String, source: io::Error },
    TooLarge { image: u64, capacity: u64 },
    SourceOnTarget,
    DriveChanged,
    AuthCancelled,
    Auth(String),
    WriteFailed { offset: u64, source: io::Error },
    ReadBackFailed { offset: u64, source: io::Error },
    SourceRead { source: io::Error },
    VerifyMismatch { offset: u64, length: u64 },
    Cancelled,
    System(String),
}

impl Error {
    pub(crate) fn io(context: impl Into<String>, source: io::Error) -> Self {
        Error::Io { context: context.into(), source }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Error::Cancelled | Error::AuthCancelled)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Refused(r) => write!(f, "{r}"),
            Error::Image(m) => write!(f, "{m}"),
            Error::Io { context, source } => write!(f, "{context}: {source}"),
            Error::TooLarge { image, capacity } => write!(
                f,
                "The image ({}) is larger than the drive ({}).",
                crate::human_bytes(*image),
                crate::human_bytes(*capacity)
            ),
            Error::SourceOnTarget => {
                write!(f, "The image file is stored on the drive you selected. Copy it to another disk first.")
            }
            Error::DriveChanged => write!(
                f,
                "The drive changed or was unplugged since it was selected. Nothing was written."
            ),
            Error::AuthCancelled => write!(f, "Authorization was cancelled. Nothing was written."),
            Error::Auth(m) => write!(f, "Could not get permission to write to the drive: {m}"),
            Error::WriteFailed { offset, source } => write!(
                f,
                "Writing failed at byte {offset}: {source}. The drive may be faulty or was removed."
            ),
            Error::ReadBackFailed { offset, source } => {
                write!(f, "Reading back for verification failed at byte {offset}: {source}")
            }
            Error::SourceRead { source } => write!(
                f,
                "Reading the image failed: {source}. If it is compressed, the archive may be damaged or incomplete."
            ),
            Error::VerifyMismatch { offset, length } => write!(
                f,
                "Verification failed: the {} block at byte {offset} does not match the image. The drive may be faulty or counterfeit.",
                crate::human_bytes(*length)
            ),
            Error::Cancelled => write!(f, "Cancelled. The drive is only partly written and will not boot."),
            Error::System(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}
