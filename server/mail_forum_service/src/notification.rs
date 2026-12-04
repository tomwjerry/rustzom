// SPDX-License-Identifier: AGPL-3.0-or-later

use nel::wire::{BinaryReader, TextReader};
use std::io;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum MailboxRequest<'a> {
    Open(u32, &'a [u8], &'a [u8]),
    Close(u32, &'a [u8]),
    Remove(u32, &'a [u8]),
    Rename(u32, &'a [u8], &'a [u8]),
}

enum Fields<'a> {
    Binary(BinaryReader<'a>),
    Text(TextReader<'a>),
}

impl<'a> Fields<'a> {
    fn shard(&mut self) -> io::Result<u32> {
        match self {
            Self::Binary(fields) => fields.read_u32(),
            Self::Text(fields) => fields.read_u32(),
        }
    }

    fn string(&mut self) -> io::Result<&'a [u8]> {
        match self {
            Self::Binary(fields) => fields.read_string(),
            Self::Text(fields) => fields.read_string(),
        }
    }
}

impl<'a> MailboxRequest<'a> {
    pub(crate) fn decode(name: &[u8], payload: &'a [u8], text_mode: bool) -> io::Result<Self> {
        let mut fields = if text_mode {
            Fields::Text(TextReader::new(payload))
        } else {
            Fields::Binary(BinaryReader::new(payload))
        };
        let shard = fields.shard()?;
        let user = fields.string()?;
        match name {
            b"OPEN_SESSION" => Ok(Self::Open(shard, user, fields.string()?)),
            b"CLOSE_SESSION" => Ok(Self::Close(shard, user)),
            b"REMOVE_USER" | b"REMOVE_GUILD" => Ok(Self::Remove(shard, user)),
            b"CHANGE_UNAME" => Ok(Self::Rename(shard, user, fields.string()?)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown mailbox request",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nel::wire::BinaryWriter;

    #[test]
    fn parses_binary_and_text_mailbox_requests_with_byte_counted_fields() {
        let mut payload = BinaryWriter::default();
        payload.write_u32(901);
        payload.write_string(b"Alice").unwrap();
        payload.write_string(b"a b\0").unwrap();
        assert_eq!(
            MailboxRequest::decode(b"OPEN_SESSION", payload.as_slice(), false).unwrap(),
            MailboxRequest::Open(901, b"Alice", b"a b\0")
        );
        assert_eq!(
            MailboxRequest::decode(b"OPEN_SESSION", b"901 5 Alice 4 a b\0 ", true).unwrap(),
            MailboxRequest::Open(901, b"Alice", b"a b\0")
        );
        assert_eq!(
            MailboxRequest::decode(b"REMOVE_GUILD", b"901 10 Test Guild ", true).unwrap(),
            MailboxRequest::Remove(901, b"Test Guild")
        );
    }

    #[test]
    fn rejects_incomplete_requests_before_dispatch() {
        assert!(MailboxRequest::decode(b"OPEN_SESSION", b"901 5 Alice 5 short", true).is_err());
        assert!(MailboxRequest::decode(b"REMOVE_USER", b"901 5 broken", true).is_err());
        assert!(MailboxRequest::decode(b"CHANGE_UNAME", b"901 5 Alice ", true).is_err());
        assert!(
            MailboxRequest::decode(b"OPEN_SESSION", b"\x85\x03\0\0\xff\xff\xff\xff", false)
                .is_err()
        );
    }
}
