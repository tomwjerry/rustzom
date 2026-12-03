// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::{archive::DecodedArchive, archive_stamp};
use ryzom_common::{is_link, move_without_replacing};
use std::{fs, io, path::Path};

pub fn recover(root: &Path, mut warn: impl FnMut(&Path, &io::Error)) -> io::Result<usize> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    // Enumerate before moving entries so an active directory walk cannot skip
    // checkpoints as their names change.
    let mut checkpoints = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(stamp) = name
            .to_str()
            .and_then(|name| name.strip_prefix("minutely_"))
            .and_then(|name| name.strip_suffix(".binlog"))
            .and_then(|stamp| archive_stamp(stamp.as_bytes()).ok())
        else {
            continue;
        };
        checkpoints.push((stamp.to_owned(), entry.path()));
    }
    checkpoints.sort_unstable();
    let mut recovered = 0;
    for (stamp, source) in checkpoints {
        match recover_checkpoint(root, &source, &stamp) {
            Ok(true) => recovered += 1,
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => warn(&source, &error),
        }
    }
    Ok(recovered)
}

fn recover_checkpoint(root: &Path, source: &Path, stamp: &str) -> io::Result<bool> {
    let meta = fs::symlink_metadata(source)?;
    if !meta.is_file() || is_link(&meta) {
        return Ok(false);
    }
    let bytes = fs::read(source)?;
    DecodedArchive::read(&bytes)?;

    // Keep each checkpoint's definitions, event order and time range. In the
    // usual case an atomic move is sufficient to publish the complete archive.
    for slot in 0..=u32::MAX {
        let name = if slot == 0 {
            format!("hourly_{stamp}.binlog")
        } else {
            format!("hourly_{stamp}_recovered_{slot:05}.binlog")
        };
        let target = root.join(name);
        let meta = match fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match move_without_replacing(source, &target, false) {
                    Ok(()) => return Ok(true),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        fs::symlink_metadata(&target)?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        if meta.is_file()
            && !is_link(&meta)
            && meta.len() == bytes.len() as u64
            && fs::read(&target).is_ok_and(|archive| archive == bytes)
        {
            fs::remove_file(source)?;
            return Ok(true);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free recovered archive name",
    ))
}
