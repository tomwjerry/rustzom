// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's buf_sock.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use std::{io, mem};

/// Default receive limit for NeL frames. NeL's buffered socket accepts up to
/// `i32::MAX`; this crate keeps a smaller bound for its own connections.
pub const DEFAULT_FRAME_LIMIT: u32 = 10 * 1024 * 1024;
const HEADER_SIZE: usize = size_of::<u32>();

pub(crate) fn encode_length(len: u32) -> [u8; HEADER_SIZE] {
    len.to_be_bytes()
}

pub(crate) fn decode_length(prefix: [u8; HEADER_SIZE], limit: u32) -> Result<u32, u32> {
    let len = u32::from_be_bytes(prefix);
    if len > limit { Err(len) } else { Ok(len) }
}

/// NeL frames begin with a big-endian payload length that excludes the prefix.
/// A decoder belongs to one byte stream and retains partially received frames.
pub struct FrameCodec {
    limit: u32,
    header: [u8; HEADER_SIZE],
    header_len: usize,
    payload_len: usize,
    payload: Vec<u8>,
}

impl Default for FrameCodec {
    fn default() -> Self {
        Self::new(DEFAULT_FRAME_LIMIT)
    }
}

impl FrameCodec {
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            header: [0; HEADER_SIZE],
            header_len: 0,
            payload_len: 0,
            payload: Vec::new(),
        }
    }

    /// Consume input through the next complete frame or until input runs out.
    /// Empty length prefixes are skipped, as in the native receiver. An invalid
    /// length is a protocol error and the caller should close the connection.
    pub fn push(&mut self, input: &mut &[u8]) -> io::Result<Option<Vec<u8>>> {
        while !input.is_empty() {
            if self.payload_len == 0 {
                let count = (HEADER_SIZE - self.header_len).min(input.len());
                let (prefix, rest) = input.split_at(count);
                self.header[self.header_len..self.header_len + count].copy_from_slice(prefix);
                self.header_len += count;
                *input = rest;
                if self.header_len != HEADER_SIZE {
                    break;
                }

                self.header_len = 0;
                let len = decode_length(self.header, self.limit).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "NeL frame exceeds the configured size limit",
                    )
                })?;
                if len == 0 {
                    continue;
                }
                self.payload_len = len as usize;
            }

            let count = (self.payload_len - self.payload.len()).min(input.len());
            let (payload, rest) = input.split_at(count);
            self.payload.extend_from_slice(payload);
            *input = rest;
            if self.payload.len() == self.payload_len {
                self.payload_len = 0;
                return Ok(Some(mem::take(&mut self.payload)));
            }
        }
        Ok(None)
    }

    /// Report whether EOF occurred between frames or inside one.
    pub fn finish(&self) -> io::Result<()> {
        if self.header_len == 0 && self.payload_len == 0 {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete NeL frame",
            ))
        }
    }

    /// Read one frame from a buffered stream, or return None for a clean EOF.
    pub fn read(&mut self, stream: &mut impl io::BufRead) -> io::Result<Option<Vec<u8>>> {
        loop {
            let input = match stream.fill_buf() {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if input.is_empty() {
                self.finish()?;
                return Ok(None);
            }
            let mut remaining = input;
            let result = self.push(&mut remaining);
            let consumed = input.len() - remaining.len();
            stream.consume(consumed);
            if let Some(frame) = result? {
                return Ok(Some(frame));
            }
        }
    }

    /// Write one frame. A write error may leave a partial frame on the stream.
    pub fn write(&self, stream: &mut impl io::Write, payload: &[u8]) -> io::Result<()> {
        let len = u32::try_from(payload.len())
            .ok()
            .filter(|len| *len != 0 && *len <= self.limit);
        let len = len.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid NeL frame length")
        })?;
        stream.write_all(&encode_length(len))?;
        stream.write_all(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fragmented_and_coalesced_frames_and_skips_empty_blocks() {
        let codec = FrameCodec::new(4);
        let mut encoded = vec![0; HEADER_SIZE];
        codec.write(&mut encoded, &[1, 2, 3]).unwrap();
        codec.write(&mut encoded, &[4, 5]).unwrap();
        assert_eq!(encoded, [0, 0, 0, 0, 0, 0, 0, 3, 1, 2, 3, 0, 0, 0, 2, 4, 5]);

        for split in 0..=encoded.len() {
            let mut codec = FrameCodec::new(4);
            let mut frames = Vec::new();
            for mut input in [&encoded[..split], &encoded[split..]] {
                while let Some(frame) = codec.push(&mut input).unwrap() {
                    frames.push(frame);
                }
                assert!(input.is_empty());
            }
            assert_eq!(frames, [vec![1, 2, 3], vec![4, 5]]);
            codec.finish().unwrap();
        }
    }

    #[test]
    fn rejects_bad_lengths_and_distinguishes_truncated_eof() {
        let mut codec = FrameCodec::new(4);
        assert_eq!(
            codec.read(&mut &[0, 0, 0, 5][..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut output = Vec::new();
        assert!(codec.write(&mut output, &[]).is_err());
        assert!(codec.write(&mut output, &[0; 5]).is_err());
        assert!(output.is_empty());

        for mut input in [&[0, 0, 0][..], &[0, 0, 0, 3, 1, 2][..]] {
            assert_eq!(
                FrameCodec::default().read(&mut input).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
        assert_eq!(FrameCodec::default().read(&mut &[][..]).unwrap(), None);
    }
}
