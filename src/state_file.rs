use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    path::Path,
};

pub(crate) fn read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    read_bounded(&open(path)?, limit)
}

/// Open separately so configuration can check permissions on the same descriptor.
pub(crate) fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A FIFO could otherwise block before the descriptor check.
        options.custom_flags(nix::libc::O_NONBLOCK);
    }
    options.open(path)
}

/// Check the opened file, then bound the read even if it grows concurrently.
pub(crate) fn read_bounded(file: &File, limit: u64) -> io::Result<Vec<u8>> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if meta.len() > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(data)
}
