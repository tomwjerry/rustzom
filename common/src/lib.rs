// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on as_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// True for a symbolic link or a Windows reparse point such as a junction.
/// Use metadata from symlink_metadata to inspect the entry itself.
pub fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

/// Move an entry without replacing an existing destination.
#[cfg(windows)]
pub fn move_without_replacing(from: &Path, to: &Path, _directory: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileW(existing: *const u16, destination: *const u16) -> i32;
    }

    fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid move path");
        let parent = path.parent().ok_or_else(invalid)?;
        let name = path.file_name().ok_or_else(invalid)?;
        // Resolve the parent for long paths while moving the named entry itself.
        let path = fs::canonicalize(parent)?.join(name);
        Ok(path.as_os_str().encode_wide().chain([0]).collect())
    }

    let from = wide_path(from)?;
    let to = wide_path(to)?;
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
pub fn move_without_replacing(from: &Path, to: &Path, directory: bool) -> io::Result<()> {
    if directory {
        match fs::symlink_metadata(to) {
            Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(from, to)
    } else {
        fs::hard_link(from, to)?;
        fs::remove_file(from)
    }
}

/// Read a token using the NeL CSString::firstWord rules used by state files.
pub fn first_word<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let start = input.iter().position(|byte| !byte.is_ascii_whitespace())?;
    let input_bytes = &input[start..];
    let end = input_bytes
        .iter()
        .position(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
        .unwrap_or(input_bytes.len())
        .max(1);
    let (word, remaining) = input_bytes.split_at(end);
    *input = remaining;
    Some(word)
}

/// Replace a state file after writing and flushing its complete replacement.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    stage_write(path, |file| file.write_all(data))?.replace(path)
}

/// A flushed sibling file awaiting replacement of its destination.
pub struct StagedFile(Option<PathBuf>);

impl StagedFile {
    pub fn replace(&mut self, destination: &Path) -> io::Result<()> {
        let path = self.0.as_ref().expect("uncommitted staged file");
        fs::rename(path, destination)?;
        self.0 = None;
        Ok(())
    }

    /// Keep a failed replacement on disk for recovery and return its path.
    pub fn retain(mut self) -> PathBuf {
        self.0.take().expect("uncommitted staged file")
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Write a sibling file on the same filesystem and flush it before commit.
pub fn stage_write(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<StagedFile> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let staged = StagedFile(Some(temp));
    let written = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    written.map(|()| staged)
}
