// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on mail_forum_service.cpp, Copyright (C) 2010 Winch Gate Property Limited
// and Copyright (C) 2014-2021 Jan BOON (Kaetemi).

use crate::mailbox::{incoming_dir, metadata};
use ryzom_common::is_link;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const SCAN_PERIOD_MS: i64 = 10_000;
const MAX_SPOOL_BYTES: u64 = 4096;

#[derive(Debug, PartialEq, Eq)]
pub struct Notice<'a> {
    pub shard: u32,
    pub receiver: &'a [u8],
    pub sender: &'a [u8],
}

#[derive(Debug, PartialEq, Eq)]
enum Spool<'a> {
    Writing,
    Malformed,
    Ready(Notice<'a>),
}

fn parse(data: &[u8]) -> Spool<'_> {
    let data = data.split(|byte| *byte == 0).next().unwrap_or_default();
    let Some(end) = data.windows(4).position(|bytes| bytes == b"$$$$") else {
        return Spool::Writing;
    };
    let mut fields = data[..end]
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty());
    let shard = fields
        .next()
        .and_then(|field| field.strip_prefix(b"shard="))
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse().ok());
    let receiver = fields.next().and_then(|field| field.strip_prefix(b"to="));
    let sender = fields.next().and_then(|field| field.strip_prefix(b"from="));
    match (shard, receiver, sender) {
        (Some(shard), Some(receiver), Some(sender))
            if (1..=255).contains(&receiver.len()) && (1..=255).contains(&sender.len()) =>
        {
            Spool::Ready(Notice {
                shard,
                receiver,
                sender,
            })
        }
        _ => Spool::Malformed,
    }
}

fn ready_to_poll(now: i64, previous: &mut i64) -> bool {
    if now.saturating_sub(*previous) < SCAN_PERIOD_MS {
        return false;
    }
    *previous = now;
    true
}

pub fn poll(
    root: &Path,
    relative: &str,
    now: i64,
    previous: &mut i64,
    mut notify: impl FnMut(Notice<'_>),
    mut warn: impl FnMut(&str),
) -> io::Result<()> {
    if !ready_to_poll(now, previous) {
        return Ok(());
    }
    let Some(directory) = incoming_dir(root, relative)? else {
        return Ok(());
    };
    let mut entries = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        if entry.file_name().to_string_lossy().ends_with(".log") {
            continue;
        }
        let path = entry.path();
        if let Err(error) = process_file(&path, &mut notify, &mut warn)
            && error.kind() != io::ErrorKind::NotFound
        {
            warn(&format!("incoming file '{}': {error}", path.display()));
        }
    }
    Ok(())
}

fn process_file(
    path: &Path,
    notify: &mut impl FnMut(Notice<'_>),
    warn: &mut impl FnMut(&str),
) -> io::Result<()> {
    let Some(meta) = metadata(path)? else {
        return Ok(());
    };
    if !meta.is_file() || is_link(&meta) || meta.len() == 0 {
        return Ok(());
    }
    let mut contents = Vec::new();
    fs::File::open(path)?
        .take(MAX_SPOOL_BYTES + 1)
        .read_to_end(&mut contents)?;
    if contents.len() > MAX_SPOOL_BYTES as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "notification exceeds 4096 bytes",
        ));
    }
    let spool = parse(&contents);
    if spool == Spool::Writing {
        return Ok(());
    }
    // The marker is the producer's commit signal. Remove the consumed spool
    // entry before sending so a failed removal cannot send duplicates.
    fs::remove_file(path)?;
    match spool {
        Spool::Ready(notice) => notify(notice),
        Spool::Malformed => warn(&format!(
            "malformed incoming file '{}', notification dropped",
            path.display()
        )),
        Spool::Writing => unreachable!(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consumes_only_complete_and_valid_legacy_notifications() {
        assert_eq!(parse(b"shard=901 to=Alice from=Bob\n$$$"), Spool::Writing);
        assert_eq!(
            parse(b"shard=901 to=Alice from=Bob\0\n$$$$"),
            Spool::Writing
        );
        assert_eq!(
            parse(b"shard=bogus to=Alice from=Bob\n$$$$"),
            Spool::Malformed
        );
        assert_eq!(parse(b"shard=901 to= from=Bob\n$$$$"), Spool::Malformed);
        assert_eq!(
            parse(b"shard=901 to=Alice from=Bob\r\n$$$$"),
            Spool::Ready(Notice {
                shard: 901,
                receiver: b"Alice",
                sender: b"Bob"
            })
        );
    }

    #[test]
    fn polls_at_the_legacy_interval() {
        let mut previous = 0;
        assert!(ready_to_poll(10_000, &mut previous));
        assert!(!ready_to_poll(19_999, &mut previous));
        assert!(ready_to_poll(20_000, &mut previous));
        assert_eq!(previous, 20_000);
    }
}
