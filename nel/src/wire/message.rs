// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's message.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use super::{BinaryReader, BinaryWriter, binary::string_len};
use std::io;

const LONG_FORMAT: u8 = 1;
const STRING_MODE: u8 = 1 << 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MessageKind {
    OneWay = 0,
    Request = 1,
    Response = 2,
    Exception = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamFormat {
    Binary,
    Text,
}

/// A CMessage stored inside a buffered TCP frame or embedded in another message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message<'a> {
    pub packet_number: u32,
    pub kind: MessageKind,
    pub format: StreamFormat,
    pub name: &'a [u8],
    pub payload: &'a [u8],
}

impl<'a> Message<'a> {
    /// Decode the envelope, leaving any message-specific payload borrowed.
    pub fn decode(bytes: &'a [u8]) -> io::Result<Self> {
        let mut reader = BinaryReader::new(bytes);
        let packet_number = reader.read_u32()?;
        let flags = reader.read_u8()?;
        let kind = match (flags >> 2) & 3 {
            0 => MessageKind::OneWay,
            1 => MessageKind::Request,
            2 => MessageKind::Response,
            _ => MessageKind::Exception,
        };
        // The native top-level reader always reads a name, even if an older
        // sender left the long-format flag clear.
        let (format, name) = if flags & STRING_MODE != 0 {
            let len = read_text_length(&mut reader)?;
            let name = reader.take(len)?;
            if reader.read_u8()? != b' ' {
                return Err(invalid("missing NeL text name separator"));
            }
            (StreamFormat::Text, name)
        } else {
            (StreamFormat::Binary, reader.read_string()?)
        };
        if name.is_empty() {
            return Err(invalid("empty NeL message name"));
        }
        Ok(Self {
            packet_number,
            kind,
            format,
            name,
            payload: reader.remaining(),
        })
    }

    /// Encode the envelope and the already serialized message body.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.name.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty NeL message name",
            ));
        }
        let mut writer = BinaryWriter::default();
        writer.write_u32(self.packet_number);
        let mut flags = LONG_FORMAT | ((self.kind as u8) << 2);
        if self.format == StreamFormat::Text {
            flags |= STRING_MODE;
        }
        writer.write_u8(flags);
        match self.format {
            StreamFormat::Binary => writer.write_string(self.name)?,
            StreamFormat::Text => {
                let len = string_len(self.name.len())?;
                writer.write_raw(len.to_string().as_bytes());
                writer.write_u8(b' ');
                writer.write_raw(self.name);
                writer.write_u8(b' ');
            }
        }
        writer.write_raw(self.payload);
        Ok(writer.into_vec())
    }
}

fn read_text_length(reader: &mut BinaryReader<'_>) -> io::Result<usize> {
    // CMemStream takes a uint32 as at most ten decimal digits plus a space.
    let end = reader
        .remaining()
        .iter()
        .take(11)
        .position(|&byte| byte == b' ')
        .ok_or_else(|| invalid("invalid NeL text name length"))?;
    let digits = reader.take(end)?;
    reader.take(1)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(invalid("invalid NeL text name length"));
    }
    let digits =
        std::str::from_utf8(digits).map_err(|_| invalid("invalid NeL text name length"))?;
    let len = digits
        .parse::<u32>()
        .map_err(|_| invalid("invalid NeL text name length"))?;
    Ok(len as usize)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_a_native_cmessage_with_binary_istream_fields() {
        // Emitted by the upstream C++ CMessage and IStream implementations.
        let native = [
            0x7b, 0x00, 0x00, 0x00, 0x09, 0x04, 0x00, 0x00, 0x00, b'W', b'I', b'R', b'E', 0x34,
            0x12, 0xfe, 0xff, 0xff, 0xff, 0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01, 0x00,
            0x00, 0xc0, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xc0, 0x01, 0x03, 0x00,
            0x00, 0x00, b'a', 0xff, 0x00, 0x03, 0x00, 0x00, 0x00, 0xac, 0x20, 0x3c, 0xd8, 0x0d,
            0xdf, 0x03, 0x00, 0x00, 0x00, 0x00, 0x41, 0xff, 0xfe, 0xff, 0x34, 0x12, 0x00, 0x00,
        ];
        let unicode = [0x20ac, 0xd83c, 0xdf0d];
        let message = Message::decode(&native).unwrap();
        assert_eq!(message.packet_number, 123);
        assert_eq!(message.name, b"WIRE");
        assert_eq!(message.kind, MessageKind::Response);
        assert_eq!(message.format, StreamFormat::Binary);
        let mut reader = BinaryReader::new(message.payload);
        assert_eq!(reader.read_u16().unwrap(), 0x1234);
        assert_eq!(reader.read_i32().unwrap(), -2);
        assert_eq!(reader.read_u64().unwrap(), 0x0123_4567_89ab_cdef);
        assert_eq!(reader.read_f32().unwrap(), 1.5);
        assert_eq!(reader.read_f64().unwrap(), -2.25);
        assert!(reader.read_bool().unwrap());
        assert_eq!(reader.read_string().unwrap(), b"a\xff\0");
        assert_eq!(reader.read_ucstring().unwrap(), unicode);
        assert_eq!(reader.read_byte_vector().unwrap(), b"\0A\xff");
        assert_eq!(reader.read_version().unwrap(), 254);
        assert_eq!(reader.read_version().unwrap(), 0x1234);
        assert!(reader.remaining().is_empty());

        let mut writer = BinaryWriter::default();
        writer.write_u16(0x1234);
        writer.write_i32(-2);
        writer.write_u64(0x0123_4567_89ab_cdef);
        writer.write_f32(1.5);
        writer.write_f64(-2.25);
        writer.write_bool(true);
        writer.write_string(b"a\xff\0").unwrap();
        writer.write_ucstring(&unicode).unwrap();
        writer.write_byte_vector(b"\0A\xff").unwrap();
        writer.write_version(254);
        writer.write_version(0x1234);
        let message = Message {
            payload: writer.as_slice(),
            ..message
        };
        assert_eq!(message.encode().unwrap(), native);
    }

    #[test]
    fn decodes_long_binary_and_text_envelopes() {
        let cases: &[(StreamFormat, &[u8])] = &[
            (StreamFormat::Binary, b"\x7b\0\0\0\x05\x03\0\0\0a\xffb31"),
            (StreamFormat::Text, b"\x7b\0\0\0\x073 a\xffb 31"),
        ];
        for &(format, bytes) in cases {
            let expected = Message {
                packet_number: 123,
                kind: MessageKind::Request,
                format,
                name: b"a\xffb",
                payload: b"31",
            };
            assert_eq!(Message::decode(bytes).unwrap(), expected);
            assert_eq!(expected.encode().unwrap(), bytes);
        }
        assert!(Message::decode(b"\0\0\0\0\x01\0\0\0\0").is_err());
        assert!(Message::decode(b"\0\0\0\0\x03-1 a ").is_err());
        assert!(Message::decode(b"\0\0\0\0\x03\x31 a!").is_err());
    }
}
