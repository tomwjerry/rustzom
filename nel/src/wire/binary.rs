// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's stream and mem_stream code, Copyright (C) 2010 Winch Gate Property Limited.

use std::io;

pub(super) const MAX_STRING_UNITS: usize = 1_000_000;

/// A borrowed cursor over a binary NeL IStream payload.
#[derive(Clone, Copy)]
pub struct BinaryReader<'a> {
    remaining: &'a [u8],
}

/// Accumulates a binary NeL IStream payload.
#[derive(Default)]
pub struct BinaryWriter {
    bytes: Vec<u8>,
}

macro_rules! numbers {
    ($($ty:ty, $read:ident, $write:ident);+ $(;)?) => {
        impl BinaryReader<'_> {
            $(
                pub fn $read(&mut self) -> io::Result<$ty> {
                    let mut bytes = [0; size_of::<$ty>()];
                    bytes.copy_from_slice(self.take(size_of::<$ty>())?);
                    Ok(<$ty>::from_le_bytes(bytes))
                }
            )+
        }

        impl BinaryWriter {
            $(
                pub fn $write(&mut self, value: $ty) {
                    self.write_raw(&value.to_le_bytes());
                }
            )+
        }
    };
}

numbers!(
    u8, read_u8, write_u8;
    i8, read_i8, write_i8;
    u16, read_u16, write_u16;
    i16, read_i16, write_i16;
    u32, read_u32, write_u32;
    i32, read_i32, write_i32;
    u64, read_u64, write_u64;
    i64, read_i64, write_i64;
    f32, read_f32, write_f32;
    f64, read_f64, write_f64;
);

impl<'a> BinaryReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { remaining: bytes }
    }

    pub fn remaining(&self) -> &'a [u8] {
        self.remaining
    }

    pub fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        let (bytes, remaining) = self
            .remaining
            .split_at_checked(len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "truncated NeL field"))?;
        self.remaining = remaining;
        Ok(bytes)
    }

    pub fn read_bool(&mut self) -> io::Result<bool> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid NeL boolean",
            )),
        }
    }

    /// NeL std::string stores a byte count and accepts arbitrary bytes.
    pub fn read_string(&mut self) -> io::Result<&'a [u8]> {
        let len = self.read_u32()? as usize;
        self.take(len)
    }

    /// NeL ucstring stores a count of UTF-16 code units.
    pub fn read_ucstring(&mut self) -> io::Result<Vec<u16>> {
        let units = self.read_u32()? as usize;
        if units > self.remaining.len() / 2 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated NeL ucstring",
            ));
        }
        let (pairs, _) = self.take(units * 2)?.as_chunks::<2>();
        Ok(pairs.iter().copied().map(u16::from_le_bytes).collect())
    }

    /// A serialCont byte vector has a signed 32-bit count.
    pub fn read_byte_vector(&mut self) -> io::Result<&'a [u8]> {
        let count = self.read_i32()?;
        let len = usize::try_from(count).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "negative NeL vector length")
        })?;
        self.take(len)
    }

    pub fn read_version(&mut self) -> io::Result<u32> {
        match self.read_u8()? {
            0xff => self.read_u32(),
            version => Ok(u32::from(version)),
        }
    }
}

impl BinaryWriter {
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.bytes
    }

    pub fn write_raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    pub fn write_bool(&mut self, value: bool) {
        self.write_u8(u8::from(value));
    }

    pub fn write_string(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_u32(string_len(bytes.len())?);
        self.write_raw(bytes);
        Ok(())
    }

    pub fn write_ucstring(&mut self, units: &[u16]) -> io::Result<()> {
        self.write_u32(string_len(units.len())?);
        for &unit in units {
            self.write_u16(unit);
        }
        Ok(())
    }

    pub fn write_byte_vector(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_i32(i32::try_from(bytes.len()).map_err(length_error)?);
        self.write_raw(bytes);
        Ok(())
    }

    pub fn write_version(&mut self, version: u32) {
        if version < 0xff {
            self.write_u8(version as u8);
        } else {
            self.write_u8(0xff);
            self.write_u32(version);
        }
    }
}

fn length_error(_: std::num::TryFromIntError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "NeL field length is too large")
}

pub(super) fn string_len(len: usize) -> io::Result<u32> {
    if len > MAX_STRING_UNITS {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NeL string length is too large",
        ))
    } else {
        Ok(len as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_lengths_and_values_outside_the_binary_stream() {
        let mut stream = BinaryReader::new(&[0xff, 0xff, 0xff, 0xff]);
        assert!(stream.read_byte_vector().is_err());
        let mut stream = BinaryReader::new(&[0xff, 0xff, 0xff, 0xff, 0x31]);
        assert!(stream.read_string().is_err());
        let mut stream = BinaryReader::new(&[0xff, 0xff, 0xff, 0xff, 0x31]);
        assert!(stream.read_ucstring().is_err());
        assert!(BinaryReader::new(&[2]).read_bool().is_err());
        assert!(BinaryReader::new(&[0xff, 0]).read_version().is_err());
    }
}
