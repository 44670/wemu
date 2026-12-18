// SPDX-License-Identifier: Apache-2.0
//! The subset of I/O used by wemu's host-file and journal implementations.
use alloc::vec::Vec;
use core::fmt;
use three_dos::fs;

pub type Result<T> = core::result::Result<T, Error>;
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound,
    PermissionDenied,
    IsADirectory,
    AlreadyExists,
    DirectoryNotEmpty,
    NotADirectory,
    InvalidInput,
    OutOfMemory,
    StorageFull,
    WouldBlock,
    UnexpectedEof,
    Other,
}

#[derive(Debug)]
pub struct Error(ErrorKind, &'static str);
impl Error {
    pub fn new(kind: ErrorKind, description: &'static str) -> Self {
        Self(kind, description)
    }
    pub fn kind(&self) -> ErrorKind {
        self.0
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} {}", self.0, self.1)
    }
}
impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self(kind, "")
    }
}
impl From<fs::Error> for Error {
    fn from(e: fs::Error) -> Self {
        use fs::Error as E;
        match e {
            E::NotFound => ErrorKind::NotFound,
            E::PermissionDenied | E::ReadOnly => ErrorKind::PermissionDenied,
            E::AlreadyExists => ErrorKind::AlreadyExists,
            E::IsDirectory => ErrorKind::IsADirectory,
            E::NotDirectory => ErrorKind::NotADirectory,
            E::NoSpace => ErrorKind::StorageFull,
            E::Overflow | E::InvalidPath | E::InvalidSeek => ErrorKind::InvalidInput,
            E::UnexpectedEof => ErrorKind::UnexpectedEof,
            E::Busy => ErrorKind::WouldBlock,
            _ => ErrorKind::Other,
        }
        .into()
    }
}

pub enum SeekFrom {
    Start(u64),
    Current(i64),
    End(i64),
}
pub trait Seek {
    fn seek(&mut self, seek: SeekFrom) -> Result<u64>;
    fn stream_position(&mut self) -> Result<u64>;
}
pub trait Read {
    fn read(&mut self, dest: &mut [u8]) -> Result<usize>;
    fn read_to_end(&mut self, dest: &mut Vec<u8>) -> Result<usize>;
}
pub trait Write {
    fn write(&mut self, data: &[u8]) -> Result<usize>;
    fn write_all(&mut self, data: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
    fn write_fmt(&mut self, args: fmt::Arguments<'_>) -> Result<()> {
        self.write_all(alloc::fmt::format(args).as_bytes())
    }
}
