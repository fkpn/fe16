//! The read-only original contents of a file: memory-mapped when possible.

use memmap2::Mmap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::ops::Deref;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_SHARE_DELETE: u32 = 0x4;
const ERROR_SHARING_VIOLATION: i32 = 32;
/// Files that another program is writing to are copied into memory up to this size.
const MAX_COPY: u64 = 1 << 30;

pub enum Source {
    Empty,
    /// The file stays open (others may read but not write it) while it is mapped.
    Mapped { map: Mmap, _file: File },
    Owned(Vec<u8>),
}

impl Source {
    pub fn open(path: &Path) -> io::Result<Source> {
        match OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path) {
            Ok(file) => Self::map(file),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                // Another program has the file open for writing: work on a copy.
                let mut file = OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                    .open(path)?;
                let len = file.metadata()?.len();
                if len > MAX_COPY {
                    return Err(io::Error::other(
                        "The file is in use by another program and is too large to copy into memory.",
                    ));
                }
                let mut v = Vec::with_capacity(len as usize);
                file.read_to_end(&mut v)?;
                Ok(Source::Owned(v))
            }
            Err(e) => Err(e),
        }
    }

    fn map(mut file: File) -> io::Result<Source> {
        let meta = file.metadata()?;
        if meta.is_dir() {
            return Err(io::Error::other("That is a folder, not a file."));
        }
        if meta.len() == 0 {
            return Ok(Source::Empty);
        }
        // SAFETY: the file is opened without FILE_SHARE_WRITE, so no other process can
        // modify it while the mapping exists.
        match unsafe { Mmap::map(&file) } {
            Ok(map) => Ok(Source::Mapped { map, _file: file }),
            Err(_) => {
                let mut v = Vec::with_capacity(meta.len() as usize);
                file.read_to_end(&mut v)?;
                Ok(Source::Owned(v))
            }
        }
    }
}

impl Deref for Source {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Source::Empty => &[],
            Source::Mapped { map, .. } => map,
            Source::Owned(v) => v,
        }
    }
}
