mod mount;
mod sys;

use std::io;

pub use mount::{
    AddOptions, MountInfoEntry, MountOptions, Step, Target, add_mount, list_mounts, remount,
    remove_mount,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("{operation} failed at {step}: {source}")]
    Worker {
        operation: &'static str,
        step: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("{operation} worker process crashed")]
    WorkerCrashed { operation: &'static str },
}

impl Error {
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
