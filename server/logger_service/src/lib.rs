// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_storage.h, Copyright (C) 2010 Winch Gate Property Limited.

mod archive;
mod query;
mod query_bridge;
mod read_bridge;
mod recovery;

use archive::Archive;
use nel::{Bytes, TextSink, emit_text};
use ryzom_common::stage_write;
use std::{
    ffi::c_void,
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

pub(crate) fn archive_path(raw: &[u8]) -> io::Result<&Path> {
    std::str::from_utf8(raw)
        .map(Path::new)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn archive_stamp(stamp: &[u8]) -> io::Result<&str> {
    let valid = stamp.len() == 19
        && stamp.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 | 13 | 16 => *byte == b'-',
            10 => *byte == b'_',
            _ => byte.is_ascii_digit(),
        });
    if valid {
        std::str::from_utf8(stamp)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid archive timestamp",
        ))
    }
}

fn save(root: &[u8], stamp: &[u8], minutely: bool, wire: &[u8]) -> io::Result<Option<PathBuf>> {
    let archive = Archive::from_wire(wire)?;
    if archive.is_empty() {
        return Ok(None);
    }
    let root = archive_path(root)?;
    let stamp = archive_stamp(stamp)?;
    let prefix = if minutely { "minutely" } else { "hourly" };
    let path = root.join(format!("{prefix}_{stamp}.binlog"));
    fs::create_dir_all(root)?;
    stage_write(&path, |file| {
        let mut buffered = BufWriter::new(file);
        archive.write(&mut buffered)?;
        buffered.flush()
    })?
    .replace(&path)?;
    Ok(Some(path))
}

// Inputs stay borrowed for the synchronous call. The native sinks copy text
// before returning and never throw or re-enter the archive writer.
#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_write_archive(
    root: Bytes,
    stamp: Bytes,
    minutely: bool,
    wire: Bytes,
    sink: TextSink,
    output: *mut c_void,
    diagnostic: *mut c_void,
) -> bool {
    match save(
        unsafe { root.as_slice() },
        unsafe { stamp.as_slice() },
        minutely,
        unsafe { wire.as_slice() },
    ) {
        Ok(Some(path)) => {
            emit_text(sink, output, path.to_string_lossy().as_bytes());
            true
        }
        Ok(None) => true,
        Err(error) => {
            emit_text(sink, diagnostic, error.to_string().as_bytes());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_timestamp_requires_the_legacy_filename_shape() {
        assert_eq!(
            archive_stamp(b"2025-11-18_15-42-02").unwrap(),
            "2025-11-18_15-42-02"
        );
        assert!(archive_stamp(b"2025-11-18/15-42-02").is_err());
        assert!(archive_stamp(b"2025-11-18_15-42-").is_err());
    }

    #[test]
    fn writes_a_minute_checkpoint_and_keeps_it_if_encoding_fails() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("ryzom-logger-{}-{nonce}", std::process::id()));
        let root = directory.to_str().unwrap().as_bytes();
        // One definition called 'L', then one datestamped log from shard 42.
        let mut wire = vec![1, 0, 0, 0, 1, 0, 0, 0, b'L', 0];
        wire.extend_from_slice(&[0; 12]); // text length, scalar count, list count
        let definitions = wire.len();
        wire.extend_from_slice(&[42, 0, 0, 0, 1, 0, 0, 0, b'L']);
        wire.extend_from_slice(&1u32.to_le_bytes());
        wire.extend_from_slice(&[0; 8]); // scalar count and list count

        let stamp = b"2025-11-18_15-42-02";
        let path = save(root, stamp, true, &wire).unwrap().unwrap();
        assert_eq!(path, directory.join("minutely_2025-11-18_15-42-02.binlog"));
        let committed = fs::read(&path).unwrap();
        assert_eq!(&committed[..definitions], &wire[..definitions]);
        assert!(save(root, stamp, true, &wire[..wire.len() - 1]).is_err());
        assert_eq!(fs::read(&path).unwrap(), committed);
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
