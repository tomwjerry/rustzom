// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on backup_file_access.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use crate::path::{PathError, inspect, resolve};
use ryzom_common::{StagedFile, stage_write};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const REPLACEMENT_RETRIES: u32 = 5;
const INITIAL_WAIT_MS: i64 = 100;

const MAJOR_MISSING: u32 = 1;
const MINOR_MISSING: u32 = 2;
const LOAD_UNREADABLE: u32 = 4;
const MAJOR_EXISTS: u32 = 4;
const MINOR_EXISTS: u32 = 8;
const UNWRITABLE: u32 = 16;
const WRITE_ARCHIVE: u32 = 64;
const DELETE_ARCHIVE: u32 = 4;
const UNDELETABLE: u32 = 8;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Success,
    Minor,
    Major,
    Retry,
}

#[derive(Debug)]
pub struct Failure {
    pub status: Status,
    pub detail: String,
}

impl Failure {
    fn new(major: bool, detail: impl Into<String>) -> Self {
        Self {
            status: if major { Status::Major } else { Status::Minor },
            detail: detail.into(),
        }
    }

    fn io(flags: u32, flag: u32, operation: &str, error: io::Error) -> Self {
        Self::new(flags & flag != 0, format!("{operation}: {error}"))
    }

    fn from_path(flags: u32, flag: u32, error: PathError) -> Self {
        match error {
            PathError::Refused => Self::new(false, "file name is not a safe relative path"),
            PathError::Io(error) => Self::io(flags, flag, "can't access file path", error),
        }
    }
}

fn check_presence(flags: u32, present: bool, major: u32, minor: u32) -> Result<(), Failure> {
    if flags & (major | minor) != 0 {
        return Err(Failure::new(
            flags & major != 0,
            if present {
                "file already exists"
            } else {
                "file does not exist"
            },
        ));
    }
    Ok(())
}

pub struct Loaded {
    pub data: Vec<u8>,
    pub timestamp: u32,
}

pub fn load(root: &Path, name: &[u8], flags: u32) -> Result<Option<Loaded>, Failure> {
    let (path, metadata) =
        resolve(root, name).map_err(|e| Failure::from_path(flags, LOAD_UNREADABLE, e))?;
    let Some(_) = metadata.filter(Metadata::is_file) else {
        check_presence(flags, false, MAJOR_MISSING | LOAD_UNREADABLE, 0)?;
        return Ok(None);
    };
    let file_error = |error| Failure::io(flags, LOAD_UNREADABLE, "can't load file", error);
    let mut file = File::open(path).map_err(file_error)?;
    let metadata = file.metadata().map_err(file_error)?;
    let size = u32::try_from(metadata.len()).map_err(|_| {
        Failure::new(
            flags & LOAD_UNREADABLE != 0,
            "file is too large for the NeL reply",
        )
    })?;
    if size == 0 {
        return Err(Failure::new(
            flags & LOAD_UNREADABLE != 0,
            "can't load an empty file",
        ));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(size as usize).map_err(|_| {
        Failure::new(
            flags & LOAD_UNREADABLE != 0,
            "could not allocate the file reply",
        )
    })?;
    data.resize(size as usize, 0);
    file.read_exact(&mut data).map_err(file_error)?;
    let timestamp = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_secs() as u32);
    Ok(Some(Loaded { data, timestamp }))
}

#[repr(C)]
pub struct WriteOptions {
    pub flags: u32,
    pub append: bool,
    pub backup: bool,
    pub create_dir: bool,
    pub use_temp_file: bool,
}

#[repr(C)]
#[derive(Default)]
pub struct Retry {
    failures: u32,
    next_try: i64,
}

impl Retry {
    fn ready(&mut self, now: i64) -> bool {
        let wait = self.next_try.saturating_sub(now);
        if self.next_try != 0 && wait > 0 && wait <= INITIAL_WAIT_MS << REPLACEMENT_RETRIES {
            return false;
        }
        self.next_try = 0;
        true
    }

    fn failed(&mut self, now: i64, staged: StagedFile, major: bool, error: io::Error) -> Failure {
        if self.failures < REPLACEMENT_RETRIES {
            let delay = INITIAL_WAIT_MS << self.failures;
            self.failures += 1;
            self.next_try = now.saturating_add(delay);
            return Failure {
                status: Status::Retry,
                detail: format!(
                    "can't replace file, try {} of {} in {delay} ms: {error}",
                    self.failures + 1,
                    REPLACEMENT_RETRIES + 1
                ),
            };
        }
        self.failures = 0;
        let mut detail = format!("can't replace file: {error}");
        if !major {
            detail.push_str(&format!(
                "; replacement retained at {}",
                staged.retain().display()
            ));
        }
        Failure::new(major, detail)
    }
}

fn append_backup_extension(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(".backup");
    PathBuf::from(name)
}

fn backup_existing(file: &Path) -> Result<(), Failure> {
    let archive = append_backup_extension(file);
    inspect(&archive).map_err(|e| Failure::from_path(0, 0, e))?;
    stage_write(&archive, |out| {
        io::copy(&mut File::open(file)?, out)?;
        Ok(())
    })
    .and_then(|mut staged| staged.replace(&archive))
    .map_err(|error| Failure::io(0, 0, "can't backup file", error))
}

pub fn write(
    root: &Path,
    name: &[u8],
    data: &[u8],
    options: &WriteOptions,
    now: i64,
    retry: &mut Retry,
) -> Result<Option<String>, Failure> {
    if !retry.ready(now) {
        return Err(Failure {
            status: Status::Retry,
            detail: String::new(),
        });
    }
    let flags = options.flags;
    let (path, metadata) =
        resolve(root, name).map_err(|e| Failure::from_path(flags, UNWRITABLE, e))?;
    if data.is_empty() {
        return if options.append {
            Ok(None)
        } else {
            Err(Failure::new(false, "file is not saved without content"))
        };
    }
    let exists = metadata.as_ref().is_some_and(Metadata::is_file);
    if exists {
        check_presence(flags, true, MAJOR_EXISTS, MINOR_EXISTS)?;
    } else {
        check_presence(flags, false, MAJOR_MISSING, MINOR_MISSING)?;
    }
    if metadata.is_some() && !exists {
        return Err(Failure::new(
            flags & UNWRITABLE != 0,
            "destination is not a regular file",
        ));
    }
    let io_error = |error| Failure::io(flags, UNWRITABLE, "can't write file", error);
    if options.create_dir {
        fs::create_dir_all(path.parent().expect("resolved file has a parent")).map_err(io_error)?;
    }

    let staged = if options.use_temp_file {
        Some(
            stage_write(&path, |out| {
                if options.append && exists {
                    io::copy(&mut File::open(&path)?, out)?;
                }
                out.write_all(data)
            })
            .map_err(io_error)?,
        )
    } else {
        None
    };

    let mut backup_failure = None;
    if options.backup
        && exists
        && let Err(error) = backup_existing(&path)
    {
        let major = flags & WRITE_ARCHIVE != 0;
        let failure = Failure::new(major, error.detail);
        if major {
            return Err(failure);
        }
        backup_failure = Some(failure);
    }
    if let Some(mut staged) = staged {
        if let Err(error) = staged.replace(&path) {
            return Err(retry.failed(now, staged, flags & UNWRITABLE != 0, error));
        }
    } else {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(options.append)
            .truncate(!options.append)
            .open(&path)
            .map_err(io_error)?;
        file.write_all(data)
            .and_then(|()| file.sync_all())
            .map_err(io_error)?;
    }
    retry.failures = 0;
    if let Some(error) = backup_failure {
        return Err(error);
    }

    let saved = path.to_string_lossy().replace('\\', "/");
    if saved.contains("characters") {
        let journal = root.join("new_save.txt");
        let result = inspect(&journal).and_then(|_| {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(journal)
                .and_then(|mut file| writeln!(file, "{saved}"))
                .map_err(PathError::Io)
        });
        if let Err(error) = result {
            return Ok(Some(Failure::from_path(0, 0, error).detail));
        }
    }
    Ok(None)
}

pub fn delete(root: &Path, name: &[u8], flags: u32, backup: bool) -> Result<(), Failure> {
    let (path, metadata) =
        resolve(root, name).map_err(|e| Failure::from_path(flags, UNDELETABLE, e))?;
    if !metadata.as_ref().is_some_and(Metadata::is_file) {
        return check_presence(flags, false, MAJOR_MISSING, MINOR_MISSING);
    }
    if !backup {
        return fs::remove_file(path)
            .map_err(|e| Failure::io(flags, UNDELETABLE, "can't delete file", e));
    }
    let filename = path
        .file_name()
        .expect("validated filename")
        .to_string_lossy();
    for index in 0..10_000 {
        let candidate = path.with_file_name(format!("delete.{index:04}.{filename}"));
        match inspect(&candidate) {
            Ok(None) => {
                return fs::rename(&path, candidate).map_err(|e| {
                    Failure::io(flags, DELETE_ARCHIVE, "can't archive deleted file", e)
                });
            }
            Ok(Some(_)) | Err(PathError::Refused) => continue,
            Err(PathError::Io(e)) => {
                return Err(Failure::io(
                    flags,
                    DELETE_ARCHIVE,
                    "can't archive deleted file",
                    e,
                ));
            }
        }
    }
    Err(Failure::new(
        flags & DELETE_ARCHIVE != 0,
        "no free deletion archive name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "ryzom-backup-test-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create test directory: {error}"),
                }
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn options() -> WriteOptions {
        WriteOptions {
            flags: UNWRITABLE | WRITE_ARCHIVE,
            append: false,
            backup: true,
            create_dir: true,
            use_temp_file: true,
        }
    }

    #[test]
    fn save_append_restore_copy_and_delete_archive_round_trip() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let mut retry = Retry::default();
        let mut options = options();
        let name = b"/./shard/characters/account.bin";
        write(root, name, b"a\0\xff", &options, 0, &mut retry).unwrap();
        let loaded = load(root, name, 0).unwrap().unwrap();
        assert_eq!(loaded.data, b"a\0\xff");
        assert!(loaded.timestamp > 0);
        options.append = true;
        write(root, name, b"bc", &options, 0, &mut retry).unwrap();
        assert_eq!(load(root, name, 0).unwrap().unwrap().data, b"a\0\xffbc");
        assert_eq!(
            fs::read(root.join("shard/characters/account.bin.backup")).unwrap(),
            b"a\0\xff"
        );
        assert_eq!(
            fs::read_to_string(root.join("new_save.txt"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        fs::write(
            root.join("shard/characters/delete.0000.account.bin"),
            b"previous",
        )
        .unwrap();
        delete(root, name, MAJOR_MISSING, true).unwrap();
        assert!(load(root, name, 0).unwrap().is_none());
        assert_eq!(
            fs::read(root.join("shard/characters/delete.0001.account.bin")).unwrap(),
            b"a\0\xffbc"
        );
    }

    #[test]
    fn empty_payload_and_failure_flags_do_not_replace_saved_data() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let mut retry = Retry::default();
        let mut options = options();
        let name = b"save.bin";
        write(root, name, b"good", &options, 0, &mut retry).unwrap();
        assert_eq!(
            write(root, name, b"", &options, 0, &mut retry)
                .unwrap_err()
                .status,
            Status::Minor
        );
        assert_eq!(fs::read(root.join("save.bin")).unwrap(), b"good");
        options.flags |= MAJOR_EXISTS;
        assert_eq!(
            write(root, name, b"bad", &options, 0, &mut retry)
                .unwrap_err()
                .status,
            Status::Major
        );
        assert_eq!(fs::read(root.join("save.bin")).unwrap(), b"good");
        options.append = true;
        write(root, b"missing", b"", &options, 0, &mut retry).unwrap();
        assert!(!root.join("missing").exists());
        assert_eq!(
            delete(root, b"missing", MAJOR_MISSING, false)
                .unwrap_err()
                .status,
            Status::Major
        );
    }

    #[test]
    fn in_place_mode_keeps_the_old_content_in_the_backup() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        fs::write(root.join("file"), b"original").unwrap();
        let mut options = options();
        let mut retry = Retry::default();
        options.use_temp_file = false;
        write(root, b"file", b"new", &options, 0, &mut retry).unwrap();
        assert_eq!(fs::read(root.join("file.backup")).unwrap(), b"original");
        options.append = true;
        write(root, b"file", b" tail", &options, 0, &mut retry).unwrap();
        assert_eq!(fs::read(root.join("file.backup")).unwrap(), b"new");
        assert_eq!(fs::read(root.join("file")).unwrap(), b"new tail");
    }

    #[cfg(windows)]
    #[test]
    fn sharing_violation_retries_without_truncating_the_destination() {
        use std::os::windows::fs::OpenOptionsExt;
        let scratch = Scratch::new();
        let root = &scratch.0;
        let path = root.join("file");
        fs::write(&path, b"old").unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        let mut options = options();
        options.backup = false;
        let mut retry = Retry::default();
        assert_eq!(
            write(root, b"file", b"new", &options, 1000, &mut retry)
                .unwrap_err()
                .status,
            Status::Retry
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
        drop(lock);
        assert_eq!(
            write(root, b"file", b"new", &options, 1099, &mut retry)
                .unwrap_err()
                .status,
            Status::Retry
        );
        write(root, b"file", b"new", &options, 1100, &mut retry).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"new");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    }
}
