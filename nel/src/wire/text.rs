// SPDX-License-Identifier: AGPL-3.0-or-later

use super::BinaryReader;
use std::io;

/// A borrowed cursor over the decimal fields and byte-counted strings of a
/// NeL text-mode memory stream.
pub struct TextReader<'a>(BinaryReader<'a>);

impl<'a> TextReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(BinaryReader::new(bytes))
    }

    pub fn remaining(&self) -> &'a [u8] {
        self.0.remaining()
    }

    pub fn read_u32(&mut self) -> io::Result<u32> {
        let end = self
            .0
            .remaining()
            .iter()
            .take(11)
            .position(|&byte| byte == b' ')
            .ok_or_else(|| invalid("invalid NeL text integer"))?;
        let digits = self.0.take(end)?;
        self.0.take(1)?;
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return Err(invalid("invalid NeL text integer"));
        }
        std::str::from_utf8(digits)
            .ok()
            .and_then(|digits| digits.parse().ok())
            .ok_or_else(|| invalid("invalid NeL text integer"))
    }

    pub fn read_string(&mut self) -> io::Result<&'a [u8]> {
        let len = self.read_u32()? as usize;
        let text = self.0.take(len)?;
        if self.0.read_u8()? != b' ' {
            return Err(invalid("missing NeL text string separator"));
        }
        Ok(text)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
