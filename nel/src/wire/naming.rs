// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's naming_client.cpp and ipv6_address.cpp, copyright (C) 2010
// Winch Gate Property Limited and (C) 2023 Jan BOON (Kaetemi).

use super::{BinaryReader, BinaryWriter, StreamFormat, TextReader, binary::string_len};
use std::{
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

const IPV4_FAMILY: u8 = 2;
#[cfg(windows)]
const IPV6_FAMILY: u8 = 23;
#[cfg(not(windows))]
const IPV6_FAMILY: u8 = 10;
const NULL_FAMILY: u8 = 255;

/// NeL stores IPv4 addresses in the IPv4-mapped IPv6 representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub(crate) struct Address {
    octets: [u8; 16],
    port: u16,
    present: bool,
}

impl Address {
    fn new(ip: Option<IpAddr>, port: u16) -> Self {
        let octets = match ip {
            Some(IpAddr::V4(ip)) => ip.to_ipv6_mapped().octets(),
            Some(IpAddr::V6(ip)) => ip.octets(),
            None => [0; 16],
        };
        Self {
            octets,
            port,
            present: ip.is_some(),
        }
    }

    fn ip(self) -> Option<IpAddr> {
        self.present.then(|| {
            let ip = Ipv6Addr::from(self.octets);
            match ip.to_ipv4_mapped() {
                Some(ip) => IpAddr::V4(ip),
                None => IpAddr::V6(ip),
            }
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Service {
    pub id: u16,
    pub name: Vec<u8>,
    pub addresses: Vec<Address>,
}

pub(crate) enum Incoming {
    Registered { id: u16, peers: Vec<Service> },
    Denied(Vec<u8>),
    Port(u16),
    Broadcast(Vec<Service>),
    Unregister { id: u16, name: Vec<u8> },
}

pub(crate) fn decode(name: &[u8], body: &[u8], format: StreamFormat) -> io::Result<Incoming> {
    let mut fields = match format {
        StreamFormat::Binary => Fields::Binary(BinaryReader::new(body)),
        StreamFormat::Text => Fields::Text(TextReader::new(body)),
    };
    Ok(match name {
        b"RG" if fields.byte()? == 0 => Incoming::Denied(fields.string()?.to_vec()),
        b"RG" => Incoming::Registered {
            id: fields.short()?,
            peers: read_peers(&mut fields)?,
        },
        b"RGB" => Incoming::Broadcast(read_peers(&mut fields)?),
        b"UNB" => {
            let name = fields.string()?.to_vec();
            Incoming::Unregister {
                id: fields.short()?,
                name,
            }
        }
        b"QP" => Incoming::Port(fields.short()?),
        _ => return Err(invalid("unknown Naming Service message")),
    })
}

fn read_peers(fields: &mut Fields<'_>) -> io::Result<Vec<Service>> {
    let count = fields.short()?;
    let mut peers = Vec::new();
    for _ in 0..count {
        let name = fields.string()?;
        let id = fields.short()?;
        let addresses = fields.addresses()?;
        if addresses.is_empty() {
            return Err(invalid("Naming Service peer has no addresses"));
        }
        peers.push(Service {
            id,
            name: name.to_vec(),
            addresses,
        });
    }
    Ok(peers)
}

enum Fields<'a> {
    Binary(BinaryReader<'a>),
    Text(TextReader<'a>),
}

impl<'a> Fields<'a> {
    fn byte(&mut self) -> io::Result<u8> {
        match self {
            Self::Binary(fields) => fields.read_u8(),
            Self::Text(fields) => {
                u8::try_from(fields.read_u32()?).map_err(|_| invalid("invalid Naming Service byte"))
            }
        }
    }

    fn short(&mut self) -> io::Result<u16> {
        match self {
            Self::Binary(fields) => fields.read_u16(),
            Self::Text(fields) => u16::try_from(fields.read_u32()?)
                .map_err(|_| invalid("invalid Naming Service service ID or port")),
        }
    }

    fn string(&mut self) -> io::Result<&'a [u8]> {
        match self {
            Self::Binary(fields) => fields.read_string(),
            Self::Text(fields) => fields.read_string(),
        }
    }

    fn addresses(&mut self) -> io::Result<Vec<Address>> {
        let count = match self {
            Self::Binary(fields) => usize::try_from(fields.read_i32()?)
                .map_err(|_| invalid("negative Naming Service address count"))?,
            Self::Text(fields) => usize::try_from(fields.read_u32()?)
                .map_err(|_| invalid("invalid Naming Service address count"))?,
        };
        let mut addresses = Vec::new();
        for _ in 0..count {
            addresses.push(self.address()?);
        }
        Ok(addresses)
    }

    fn address(&mut self) -> io::Result<Address> {
        match self {
            Self::Binary(fields) => {
                let ip = match fields.read_u8()? {
                    IPV4_FAMILY => {
                        let octets: [u8; 4] =
                            fields.take(4)?.try_into().expect("four address octets");
                        Some(IpAddr::V4(Ipv4Addr::from(octets)))
                    }
                    IPV6_FAMILY => {
                        let octets: [u8; 16] =
                            fields.take(16)?.try_into().expect("sixteen address octets");
                        Some(IpAddr::V6(Ipv6Addr::from(octets)))
                    }
                    NULL_FAMILY => None,
                    _ => return Err(invalid("unknown Naming Service address family")),
                };
                Ok(Address::new(ip, fields.read_u16()?))
            }
            Self::Text(fields) => {
                let ip = match fields.read_string()? {
                    b"null" => None,
                    literal => Some(
                        std::str::from_utf8(literal)
                            .ok()
                            .and_then(|literal| literal.parse().ok())
                            .ok_or_else(|| invalid("invalid Naming Service IP address"))?,
                    ),
                };
                let port = u16::try_from(fields.read_u32()?)
                    .map_err(|_| invalid("invalid Naming Service port"))?;
                Ok(Address::new(ip, port))
            }
        }
    }
}

pub(crate) fn registration_payload(
    name: &[u8],
    addresses: &[Address],
    id: u16,
    format: StreamFormat,
) -> io::Result<Vec<u8>> {
    let count =
        i32::try_from(addresses.len()).map_err(|_| invalid("too many Naming Service addresses"))?;
    match format {
        StreamFormat::Binary => {
            let mut fields = BinaryWriter::default();
            fields.write_string(name)?;
            fields.write_i32(count);
            for address in addresses {
                match address.ip() {
                    Some(IpAddr::V4(ip)) => {
                        fields.write_u8(IPV4_FAMILY);
                        fields.write_raw(&ip.octets());
                    }
                    Some(IpAddr::V6(ip)) => {
                        fields.write_u8(IPV6_FAMILY);
                        fields.write_raw(&ip.octets());
                    }
                    None => fields.write_u8(NULL_FAMILY),
                }
                fields.write_u16(address.port);
            }
            fields.write_u16(id);
            Ok(fields.into_vec())
        }
        StreamFormat::Text => {
            let mut fields = Vec::new();
            write_text_string(&mut fields, name)?;
            write!(fields, "{count} ")?;
            for address in addresses {
                let ip = address
                    .ip()
                    .map_or_else(|| "null".to_owned(), |ip| ip.to_string());
                write_text_string(&mut fields, ip.as_bytes())?;
                write!(fields, "{} ", address.port)?;
            }
            write!(fields, "{id} ")?;
            Ok(fields)
        }
    }
}

pub(crate) fn service_id_payload(id: u16, format: StreamFormat) -> Vec<u8> {
    match format {
        StreamFormat::Binary => id.to_le_bytes().to_vec(),
        StreamFormat::Text => format!("{id} ").into_bytes(),
    }
}

fn write_text_string(output: &mut Vec<u8>, value: &[u8]) -> io::Result<()> {
    write!(output, "{} ", string_len(value.len())?)?;
    output.extend_from_slice(value);
    output.push(b' ');
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_uses_the_native_name_address_vector_and_service_id_order() {
        let addresses = [
            Address::new(Some(Ipv4Addr::LOCALHOST.into()), 43980),
            Address::new(Some(Ipv6Addr::LOCALHOST.into()), 43981),
            Address::new(None, 0),
        ];
        let mut binary = b"\x03\0\0\0MFS\x03\0\0\0\x02\x7f\0\0\x01\xcc\xab".to_vec();
        binary.push(IPV6_FAMILY);
        binary.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        binary.extend_from_slice(b"\xcd\xab\xff\0\0\x80\0");
        assert_eq!(
            registration_payload(b"MFS", &addresses, 128, StreamFormat::Binary).unwrap(),
            binary
        );
        assert_eq!(
            registration_payload(b"MFS", &addresses, 128, StreamFormat::Text).unwrap(),
            b"3 MFS 3 9 127.0.0.1 43980 3 ::1 43981 4 null 0 128 "
        );
        assert_eq!(service_id_payload(128, StreamFormat::Binary), [128, 0]);
        assert_eq!(service_id_payload(128, StreamFormat::Text), b"128 ");
    }

    #[test]
    fn decodes_registration_with_peers_and_rejects_a_truncated_snapshot() {
        let body = b"\x01\x80\0\x01\0\x03\0\0\0EGS\x81\0\x01\0\0\0\x02\x7f\0\0\x01\xcc\xab";
        let Incoming::Registered { id, peers } = decode(b"RG", body, StreamFormat::Binary).unwrap()
        else {
            panic!("expected successful registration");
        };
        assert_eq!(id, 128);
        assert_eq!(
            peers,
            [Service {
                id: 129,
                name: b"EGS".to_vec(),
                addresses: vec![Address::new(Some(Ipv4Addr::LOCALHOST.into()), 43980)],
            }]
        );
        assert!(decode(b"RG", &body[..body.len() - 1], StreamFormat::Binary).is_err());
        let Incoming::Broadcast(text_peers) = decode(
            b"RGB",
            b"1 3 EGS 129 1 9 127.0.0.1 43980 ",
            StreamFormat::Text,
        )
        .unwrap() else {
            panic!("expected registration broadcast");
        };
        assert_eq!(peers, text_peers);
    }
}
