// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's unified_network.cpp, copyright (C) 2010 Winch Gate Property Limited.

use super::{BinaryReader, BinaryWriter, StreamFormat, TextReader, binary::string_len};
use std::io::{self, Write};

/// The payload of a NeL `UN_SIDENT` message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerIdentification<'a> {
    pub service_name: &'a [u8],
    pub service_id: u16,
    pub connection_index: u8,
    pub external: bool,
}

impl<'a> PeerIdentification<'a> {
    pub fn decode(payload: &'a [u8], format: StreamFormat) -> io::Result<Self> {
        match format {
            StreamFormat::Binary => {
                let mut fields = BinaryReader::new(payload);
                Ok(Self {
                    service_name: fields.read_string()?,
                    service_id: fields.read_u16()?,
                    connection_index: fields.read_u8()?,
                    external: fields.read_bool()?,
                })
            }
            StreamFormat::Text => {
                let mut fields = TextReader::new(payload);
                let invalid = |_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid peer identification number",
                    )
                };
                let service_name = fields.read_string()?;
                let service_id = u16::try_from(fields.read_u32()?).map_err(invalid)?;
                let connection_index = u8::try_from(fields.read_u32()?).map_err(invalid)?;
                let external = u8::try_from(fields.read_u32()?).map_err(invalid)? != 0;
                Ok(Self {
                    service_name,
                    service_id,
                    connection_index,
                    external,
                })
            }
        }
    }

    pub fn encode(self, format: StreamFormat) -> io::Result<Vec<u8>> {
        match format {
            StreamFormat::Binary => {
                let mut fields = BinaryWriter::default();
                fields.write_string(self.service_name)?;
                fields.write_u16(self.service_id);
                fields.write_u8(self.connection_index);
                fields.write_bool(self.external);
                Ok(fields.into_vec())
            }
            StreamFormat::Text => {
                let mut fields = Vec::new();
                write!(fields, "{} ", string_len(self.service_name.len())?)?;
                fields.extend_from_slice(self.service_name);
                write!(
                    fields,
                    " {} {} {} ",
                    self.service_id,
                    self.connection_index,
                    u8::from(self.external)
                )?;
                Ok(fields)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_identification_preserves_nel_wire_fields() {
        let peer = PeerIdentification {
            service_name: b"EGS",
            service_id: 0x1234,
            connection_index: 0,
            external: true,
        };
        for (format, expected) in [
            (
                StreamFormat::Binary,
                b"\x03\0\0\0EGS\x34\x12\0\x01".as_slice(),
            ),
            (StreamFormat::Text, b"3 EGS 4660 0 1 ".as_slice()),
        ] {
            assert_eq!(peer.encode(format).unwrap(), expected);
            assert_eq!(PeerIdentification::decode(expected, format).unwrap(), peer);
            assert!(PeerIdentification::decode(&expected[..expected.len() - 1], format).is_err());
        }
        assert!(PeerIdentification::decode(b"3 EGS 65536 0 0 ", StreamFormat::Text).is_err());
        assert!(PeerIdentification::decode(b"3 EGS 1 256 0 ", StreamFormat::Text).is_err());
    }
}
