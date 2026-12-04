// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's naming_client.cpp, copyright (C) 2010 Winch Gate Property Limited
// and (C) 2023 Jan BOON (Kaetemi).

//! A Naming Service client that owns its connection.
//!
//! NeL's `CNamingClient` sends its messages through the callback client of the
//! service runtime. This client performs the same exchange over a TCP
//! connection that it opens itself, so Rust programs do not need the C++
//! runtime to register, query, or follow naming broadcasts.
//!
//! Registration and port queries run a request/reply exchange that waits up to
//! [`Options::reply_timeout`]. Broadcasts arrive while [`Client::update`] or a
//! request is pumped. Every change is reported once, in the order received.

use crate::{
    naming,
    wire::{
        DEFAULT_FRAME_LIMIT, FrameCodec, Message, MessageKind, StreamFormat,
        naming::{self as protocol, Address, Service},
    },
};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    thread,
    time::{Duration, Instant},
};

/// How long a registration or port query waits for the Naming Service.
pub const DEFAULT_REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long opening the connection may take.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const POLL_INTERVAL: Duration = Duration::from_millis(1);
const READ_CHUNK: usize = 16 * 1024;

/// One change to the service registry reported by the Naming Service.
///
/// An unregistration of a service this client registered also clears its
/// local entry; the native client exits the service in that case.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    /// A service appeared, including this client's own service in its
    /// registration reply.
    Registered(Service),
    /// An address list was announced again for a known service.
    Updated(Service),
    /// A service left the registry. An acknowledgement is sent automatically.
    Unregistered {
        service: Service,
        /// True when the identifier is the service this client most recently
        /// registered or resent, as the native client's `_MySId` tracks it.
        own_service: bool,
    },
}

impl From<naming::Change> for Event {
    fn from(change: naming::Change) -> Self {
        match change {
            naming::Change::Added(service) => Self::Registered(service),
            naming::Change::Updated(service) => Self::Updated(service),
            naming::Change::Removed {
                service,
                own_service,
            } => Self::Unregistered {
                service,
                own_service,
            },
        }
    }
}

/// Connection settings. The defaults match the native client in binary mode.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Encoding of outgoing messages and of the text payloads we generate.
    pub format: StreamFormat,
    /// Maximum accepted frame payload.
    pub frame_limit: u32,
    /// How long to wait for a reply, or None to wait until the connection
    /// closes. A timeout closes the connection, because the next message
    /// could be the late reply; local services stay recorded so that
    /// [`Client::reconnect`] and [`Client::resend_registration`] can restore
    /// them.
    pub reply_timeout: Option<Duration>,
    /// How long opening the TCP connection may take.
    pub connect_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            format: StreamFormat::Binary,
            frame_limit: DEFAULT_FRAME_LIMIT,
            reply_timeout: Some(DEFAULT_REPLY_TIMEOUT),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }
}

/// A Naming Service connection and the registry it reports.
pub struct Client {
    registry: naming::Client,
    connection: Option<Connection>,
    options: Options,
    events: Vec<Event>,
    packet_number: u32,
}

impl Client {
    /// Connect in binary mode and with the default timeouts.
    pub fn connect(address: impl ToSocketAddrs) -> io::Result<Self> {
        Self::connect_with(address, Options::default())
    }

    /// Connect with explicit settings. The first reachable endpoint is used.
    pub fn connect_with(address: impl ToSocketAddrs, options: Options) -> io::Result<Self> {
        Ok(Self {
            registry: naming::Client::default(),
            connection: Some(open(address, &options)?),
            options,
            events: Vec::new(),
            packet_number: 0,
        })
    }

    /// Open a new connection after a failure, keeping the registry and the
    /// local service entries as the native client does. Follow it with
    /// [`Client::resend_registration`].
    pub fn reconnect(&mut self, address: impl ToSocketAddrs) -> io::Result<()> {
        self.disconnect();
        self.connection = Some(open(address, &self.options)?);
        Ok(())
    }

    /// Whether the connection is open. A peer that vanished is detected by
    /// [`Client::update`] or by the next request.
    pub fn is_connected(&self) -> bool {
        self.connection.is_some()
    }

    /// The Naming Service endpoint, or None when disconnected.
    pub fn remote_address(&self) -> Option<SocketAddr> {
        self.connection
            .as_ref()
            .and_then(|connection| connection.stream.peer_addr().ok())
    }

    /// Connection state in the form the native client logs it.
    pub fn info(&self) -> String {
        match self.remote_address() {
            Some(address) => format!("connected to {address}"),
            None => "Not connected".to_owned(),
        }
    }

    pub fn options(&self) -> Options {
        self.options
    }

    /// Change how long later requests wait for a reply; see
    /// [`Options::reply_timeout`].
    pub fn set_reply_timeout(&mut self, timeout: Option<Duration>) {
        self.options.reply_timeout = timeout;
    }

    /// The services the Naming Service reported, in registration order.
    pub fn registered_services(&self) -> &[Service] {
        self.registry.peers()
    }

    /// The services this client registered. They are kept when the connection
    /// closes, so a reconnect can resend them.
    pub fn local_services(&self) -> impl Iterator<Item = (u16, &[u8])> {
        self.registry.locals()
    }

    /// Close the connection and abandon any request in progress. The registry
    /// and local services are kept, as in the native client.
    pub fn disconnect(&mut self) {
        self.connection = None;
        self.registry.cancel_request();
    }

    /// Read and dispatch everything that arrived, without blocking.
    ///
    /// Returns the changes produced since the last call, including those seen
    /// while waiting for a request reply. A closed connection reports an error
    /// once; changes already queued are still returned by the next call.
    pub fn update(&mut self) -> io::Result<Vec<Event>> {
        if self.connection.is_some() {
            self.pump()?;
        }
        Ok(std::mem::take(&mut self.events))
    }

    /// Register a service and let the Naming Service choose its identifier.
    /// Returns the assigned identifier.
    pub fn register_service(&mut self, name: &[u8], addresses: &[Address]) -> io::Result<u16> {
        self.register_service_with_id(name, addresses, 0)
    }

    /// Register a service with a requested identifier, or with 0 to let the
    /// Naming Service choose one. Returns the identifier that was assigned.
    pub fn register_service_with_id(
        &mut self,
        name: &[u8],
        addresses: &[Address],
        id: u16,
    ) -> io::Result<u16> {
        let payload = protocol::registration_payload(name, addresses, id, self.options.format)?;
        if !self.registry.register(name, id) {
            return Err(busy());
        }
        self.request(b"RG", &payload)?;
        self.await_reply()
    }

    /// Register again after the Naming Service restarted, keeping the
    /// identifier assigned earlier. No reply is sent and no registration
    /// broadcast is emitted by the service.
    ///
    /// `id` must be the identifier of an earlier registration, because a
    /// restart does not report a new allocation. The service must no longer
    /// hold it, which is the case after a restart; on a live service the
    /// identifier is still registered.
    pub fn resend_registration(
        &mut self,
        name: &[u8],
        addresses: &[Address],
        id: u16,
    ) -> io::Result<()> {
        if id == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a resent registration needs the identifier assigned earlier",
            ));
        }
        let payload = protocol::registration_payload(name, addresses, id, self.options.format)?;
        self.send(b"RRG", &payload)?;
        self.registry.remember_local(name, id);
        Ok(())
    }

    /// Remove one of this client's services from the Naming Service.
    pub fn unregister_service(&mut self, id: u16) -> io::Result<()> {
        let payload = protocol::service_id_payload(id, self.options.format);
        self.send(b"UNI", &payload)?;
        self.registry.forget_local(id);
        Ok(())
    }

    /// Remove every service this client registered.
    pub fn unregister_all_services(&mut self) -> io::Result<()> {
        while let Some(id) = self.registry.first_local() {
            self.unregister_service(id)?;
        }
        Ok(())
    }

    /// Ask the Naming Service to allocate a free port.
    pub fn query_service_port(&mut self) -> io::Result<u16> {
        if !self.registry.query_port() {
            return Err(busy());
        }
        self.request(b"QP", &[])?;
        self.await_reply()
    }

    /// The first address of the first service with this name.
    pub fn lookup(&self, name: &[u8]) -> Option<Address> {
        self.registry.first(name)
    }

    /// The first address of every service with this name, in registry order.
    pub fn lookup_all(&self, name: &[u8]) -> Vec<Address> {
        self.registry.lookup(name)
    }

    /// The first address of the service with this identifier.
    pub fn lookup_id(&self, id: u16) -> Option<Address> {
        self.registry.lookup_id(id)
    }

    /// Forget a service address that did not respond and look the name up
    /// again, as `CNamingClient::lookupAlternate` does.
    pub fn lookup_alternate(&mut self, name: &[u8], failed: Address) -> Option<Address> {
        self.registry.forget_address(failed);
        self.lookup(name)
    }

    /// Look up a service and connect to the first address that accepts, moving
    /// on to another service of that name when a connection fails. The stream
    /// carries NeL frames, which the caller reads and writes with
    /// [`FrameCodec`].
    pub fn lookup_and_connect(&mut self, name: &[u8], timeout: Duration) -> io::Result<TcpStream> {
        let mut address = self.lookup(name).ok_or_else(|| not_found(name))?;
        loop {
            if let Some(endpoint) = address.socket_addr()
                && let Ok(stream) = TcpStream::connect_timeout(&endpoint, timeout)
            {
                return Ok(stream);
            }
            address = self
                .lookup_alternate(name, address)
                .ok_or_else(|| not_found(name))?;
        }
    }

    fn request(&mut self, name: &[u8], payload: &[u8]) -> io::Result<()> {
        if let Err(error) = self.send(name, payload) {
            self.registry.cancel_request();
            return Err(error);
        }
        Ok(())
    }

    fn send(&mut self, name: &[u8], payload: &[u8]) -> io::Result<()> {
        let Some(connection) = self.connection.as_mut() else {
            return Err(not_connected());
        };
        self.packet_number = self.packet_number.wrapping_add(1);
        let message = Message {
            packet_number: self.packet_number,
            kind: MessageKind::OneWay,
            format: self.options.format,
            name,
            payload,
        };
        // The frame is written whole or buffered; a partial write is normal.
        connection.queue(&message)?;
        if let Err(error) = connection.flush() {
            self.connection = None;
            return Err(error);
        }
        Ok(())
    }

    fn await_reply(&mut self) -> io::Result<u16> {
        let deadline = self
            .options
            .reply_timeout
            .and_then(|timeout| Instant::now().checked_add(timeout));
        loop {
            if let Some(reply) = self.registry.take_reply() {
                return reply.map_err(denied);
            }
            if self.connection.is_none() {
                self.registry.cancel_request();
                return Err(not_connected());
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                self.registry.cancel_request();
                // The late reply would otherwise arrive with no request
                // waiting for it and close the connection later. The service
                // removes the socket's registrations when it closes.
                self.connection = None;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the Naming Service did not reply",
                ));
            }
            if let Err(error) = self.pump() {
                self.registry.cancel_request();
                return Err(error);
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn pump(&mut self) -> io::Result<()> {
        let Some(mut connection) = self.connection.take() else {
            return Ok(());
        };
        match self.pump_connection(&mut connection) {
            Ok(()) => {
                self.connection = Some(connection);
                Ok(())
            }
            // A protocol or transport failure ends the connection, as the
            // native callback disconnects an invalid peer.
            Err(error) => Err(error),
        }
    }

    fn pump_connection(&mut self, connection: &mut Connection) -> io::Result<()> {
        connection.flush()?;
        for frame in connection.receive()? {
            self.handle_frame(connection, &frame)?;
        }
        // Acknowledgements for unregistrations follow the same pump.
        connection.flush()
    }

    fn handle_frame(&mut self, connection: &mut Connection, frame: &[u8]) -> io::Result<()> {
        let message = Message::decode(frame)?;
        if !matches!(message.name, b"RG" | b"RGB" | b"UNB" | b"QP") {
            return Err(protocol_error("unknown Naming Service message"));
        }
        let incoming = protocol::decode(message.name, message.payload, message.format)?;
        let received = self.registry.receive(incoming)?;
        for change in received.changes {
            if let naming::Change::Removed { service, .. } = &change {
                let payload = protocol::service_id_payload(service.id, self.options.format);
                self.packet_number = self.packet_number.wrapping_add(1);
                let acknowledgement = Message {
                    packet_number: self.packet_number,
                    kind: MessageKind::OneWay,
                    format: self.options.format,
                    name: b"ACK_UNI",
                    payload: &payload,
                };
                connection.queue(&acknowledgement)?;
            }
            self.events.push(change.into());
        }
        Ok(())
    }
}

fn open(address: impl ToSocketAddrs, options: &Options) -> io::Result<Connection> {
    let mut last_error = None;
    for address in address.to_socket_addrs()? {
        match Connection::open(&address, options) {
            Ok(connection) => return Ok(connection),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the Naming Service address resolved to no endpoints",
        )
    }))
}

struct Connection {
    stream: TcpStream,
    frames: FrameCodec,
    outgoing: Vec<u8>,
    buffer: Vec<u8>,
}

impl Connection {
    fn open(address: &SocketAddr, options: &Options) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(address, options.connect_timeout)?;
        stream.set_nodelay(true)?;
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            frames: FrameCodec::new(options.frame_limit),
            outgoing: Vec::new(),
            buffer: vec![0; READ_CHUNK],
        })
    }

    fn queue(&mut self, message: &Message<'_>) -> io::Result<()> {
        let encoded = message.encode()?;
        self.frames.write(&mut self.outgoing, &encoded)
    }

    fn flush(&mut self) -> io::Result<()> {
        while !self.outgoing.is_empty() {
            match self.stream.write(&self.outgoing) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, closed())),
                Ok(count) => {
                    self.outgoing.drain(..count);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> io::Result<Vec<Vec<u8>>> {
        let mut frames = Vec::new();
        loop {
            match self.stream.read(&mut self.buffer) {
                // Deliver frames that arrived before the close; the next pump
                // reports the lost connection.
                Ok(0) if frames.is_empty() => {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, closed()));
                }
                Ok(0) => break,
                Ok(count) => {
                    let mut input = &self.buffer[..count];
                    while let Some(frame) = self.frames.push(&mut input)? {
                        frames.push(frame);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        Ok(frames)
    }
}

fn denied(reason: Vec<u8>) -> io::Error {
    let reason = String::from_utf8_lossy(&reason);
    io::Error::other(format!("the Naming Service denied the request: {reason}"))
}

fn busy() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "a Naming Service request is already in progress",
    )
}

fn not_connected() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "not connected to the Naming Service",
    )
}

fn protocol_error(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn closed() -> &'static str {
    "the Naming Service closed the connection"
}

fn not_found(name: &[u8]) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "no Naming Service address for {}",
            String::from_utf8_lossy(name)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{BinaryReader, BinaryWriter, TextReader};
    use std::{
        collections::VecDeque,
        net::{IpAddr, Ipv4Addr, TcpListener},
    };

    const EGS: u16 = 129;

    fn address(port: u16) -> Address {
        Address::from_socket_addr(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port))
    }

    fn write_address(writer: &mut BinaryWriter, address: Address) {
        match address.ip().expect("test address") {
            IpAddr::V4(ip) => {
                writer.write_u8(2);
                writer.write_raw(&ip.octets());
            }
            IpAddr::V6(ip) => {
                writer.write_u8(23);
                writer.write_raw(&ip.octets());
            }
        }
        writer.write_u16(address.port());
    }

    fn peers_body(peers: &[(&[u8], u16, u16)]) -> Vec<u8> {
        let mut writer = BinaryWriter::default();
        writer.write_u16(peers.len() as u16);
        for (name, id, port) in peers {
            writer.write_string(name).unwrap();
            writer.write_u16(*id);
            writer.write_i32(1);
            write_address(&mut writer, address(*port));
        }
        writer.into_vec()
    }

    fn registration_body(id: u16, peers: &[(&[u8], u16, u16)]) -> Vec<u8> {
        let mut writer = BinaryWriter::default();
        writer.write_u8(1);
        writer.write_u16(id);
        writer.write_raw(&peers_body(peers));
        writer.into_vec()
    }

    /// Decode a registration independently of the encoder under test.
    fn decode_registration(payload: &[u8]) -> (Vec<u8>, Vec<Address>, u16) {
        let mut reader = BinaryReader::new(payload);
        let name = reader.read_string().unwrap().to_vec();
        let count = reader.read_i32().unwrap();
        let mut addresses = Vec::new();
        for _ in 0..count {
            assert_eq!(reader.read_u8().unwrap(), 2, "IPv4 test addresses");
            let octets: [u8; 4] = reader.take(4).unwrap().try_into().unwrap();
            let port = reader.read_u16().unwrap();
            addresses.push(Address::from_socket_addr(SocketAddr::new(
                Ipv4Addr::from(octets).into(),
                port,
            )));
        }
        let id = reader.read_u16().unwrap();
        assert!(reader.remaining().is_empty());
        (name, addresses, id)
    }

    struct Peer {
        stream: TcpStream,
        frames: FrameCodec,
        queue: VecDeque<(Vec<u8>, Vec<u8>, StreamFormat)>,
    }

    impl Peer {
        fn accept(listener: &TcpListener) -> Self {
            let (stream, _) = listener.accept().expect("client connection");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            Self {
                stream,
                frames: FrameCodec::default(),
                queue: VecDeque::new(),
            }
        }

        fn receive(&mut self) -> (Vec<u8>, Vec<u8>, StreamFormat) {
            while self.queue.is_empty() {
                let mut buffer = [0; 4096];
                let count = self.stream.read(&mut buffer).expect("read from client");
                assert_ne!(count, 0, "client closed the connection");
                let mut input = &buffer[..count];
                while let Some(frame) = self.frames.push(&mut input).expect("frame") {
                    let message = Message::decode(&frame).expect("message");
                    assert_eq!(message.kind, MessageKind::OneWay);
                    self.queue.push_back((
                        message.name.to_vec(),
                        message.payload.to_vec(),
                        message.format,
                    ));
                }
            }
            self.queue.pop_front().expect("queued message")
        }

        fn write(&mut self, format: StreamFormat, name: &[u8], payload: &[u8]) -> Vec<u8> {
            let message = Message {
                packet_number: 1,
                kind: MessageKind::OneWay,
                format,
                name,
                payload,
            };
            let mut encoded = Vec::new();
            FrameCodec::default()
                .write(&mut encoded, &message.encode().unwrap())
                .unwrap();
            encoded
        }

        fn send(&mut self, format: StreamFormat, name: &[u8], payload: &[u8]) {
            let encoded = self.write(format, name, payload);
            self.stream.write_all(&encoded).unwrap();
        }
    }

    /// The next events; a disconnect error delays queued ones by one call.
    fn queued(client: &mut Client) -> Vec<Event> {
        match client.update() {
            Ok(events) => events,
            Err(_) if !client.is_connected() => client.update().expect("queued events"),
            Err(error) => panic!("update: {error}"),
        }
    }

    fn collect(client: &mut Client, count: usize) -> Vec<Event> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut events = Vec::new();
        while events.len() < count {
            assert!(
                Instant::now() < deadline,
                "expected {count} events, received {events:?}"
            );
            events.extend(client.update().expect("update"));
            thread::sleep(Duration::from_millis(1));
        }
        events
    }

    #[test]
    fn registers_follows_broadcasts_acknowledges_and_unregisters() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, payload, format) = peer.receive();
            assert_eq!(name, b"RG");
            assert_eq!(format, StreamFormat::Binary);
            let (service, addresses, id) = decode_registration(&payload);
            assert_eq!(service, b"MFS");
            assert_eq!(addresses, [address(43980)]);
            assert_eq!(id, 0);

            peer.send(
                StreamFormat::Binary,
                b"RG",
                &registration_body(128, &[(b"MFS", 128, 43980)]),
            );
            peer.send(
                StreamFormat::Binary,
                b"RGB",
                &peers_body(&[(b"EGS", EGS, 43981)]),
            );
            let mut departure = BinaryWriter::default();
            departure.write_string(b"EGS").unwrap();
            departure.write_u16(EGS);
            peer.send(StreamFormat::Binary, b"UNB", &departure.into_vec());

            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"ACK_UNI");
            assert_eq!(payload, EGS.to_le_bytes());

            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"UNI");
            assert_eq!(payload, 128u16.to_le_bytes());
        });

        let mut client = Client::connect(service_address).unwrap();
        assert_eq!(
            client.register_service(b"MFS", &[address(43980)]).unwrap(),
            128
        );
        assert_eq!(
            client.local_services().collect::<Vec<_>>(),
            [(128, b"MFS".as_slice())]
        );

        let events = collect(&mut client, 3);
        assert!(matches!(
            &events[0],
            Event::Registered(Service { id: 128, .. })
        ));
        assert!(matches!(
            &events[1],
            Event::Registered(Service { id: EGS, .. })
        ));
        assert!(matches!(
            &events[2],
            Event::Unregistered {
                own_service: false,
                ..
            }
        ));
        assert_eq!(client.lookup(b"EGS"), None);
        assert_eq!(client.lookup(b"MFS"), Some(address(43980)));

        client.unregister_service(128).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn queries_the_port_and_reports_a_denied_registration() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"QP");
            assert!(payload.is_empty());
            let mut reply = BinaryWriter::default();
            reply.write_u16(41000);
            peer.send(StreamFormat::Binary, b"QP", &reply.into_vec());

            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            let mut denial = BinaryWriter::default();
            denial.write_u8(0);
            denial.write_string(b"already registered").unwrap();
            peer.send(StreamFormat::Binary, b"RG", &denial.into_vec());
        });

        let mut client = Client::connect(service_address).unwrap();
        assert_eq!(client.query_service_port().unwrap(), 41000);
        let error = client
            .register_service(b"MFS", &[address(43980)])
            .unwrap_err();
        assert!(error.to_string().contains("already registered"));
        assert!(client.is_connected());
        server.join().unwrap();
    }

    #[test]
    fn reads_text_replies_split_across_reads() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, payload, format) = peer.receive();
            assert_eq!(name, b"RG");
            assert_eq!(format, StreamFormat::Text);
            let mut fields = TextReader::new(&payload);
            assert_eq!(fields.read_string().unwrap(), b"MFS");
            assert_eq!(fields.read_u32().unwrap(), 1);
            assert_eq!(fields.read_string().unwrap(), b"127.0.0.1");
            assert_eq!(fields.read_u32().unwrap(), 43980);
            assert_eq!(fields.read_u32().unwrap(), 0);

            let encoded = peer.write(
                StreamFormat::Text,
                b"RG",
                b"1 128 1 3 MFS 128 1 9 127.0.0.1 43980 ",
            );
            peer.stream.write_all(&encoded[..5]).unwrap();
            thread::sleep(Duration::from_millis(20));
            peer.stream.write_all(&encoded[5..]).unwrap();

            let (name, payload, format) = peer.receive();
            assert_eq!(name, b"UNI");
            assert_eq!(format, StreamFormat::Text);
            assert_eq!(payload, b"128 ");
        });

        let mut client = Client::connect_with(
            service_address,
            Options {
                format: StreamFormat::Text,
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(
            client.register_service(b"MFS", &[address(43980)]).unwrap(),
            128
        );
        let events = collect(&mut client, 1);
        assert!(matches!(
            &events[0],
            Event::Registered(Service { id: 128, .. })
        ));
        client.unregister_service(128).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn reports_a_lost_connection_once() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            drop(peer);
        });

        let mut client = Client::connect(service_address).unwrap();
        let error = client
            .register_service(b"MFS", &[address(43980)])
            .unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
        ));
        assert!(!client.is_connected());
        assert!(client.update().unwrap().is_empty());
        assert_eq!(
            client.unregister_service(128).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
        server.join().unwrap();
    }

    #[test]
    fn finds_alternate_services_after_a_failed_address() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"RG");
            assert_eq!(decode_registration(&payload).0, b"NSCLT");
            peer.send(
                StreamFormat::Binary,
                b"RG",
                &registration_body(
                    128,
                    &[
                        (b"NSCLT", 128, 43980),
                        (b"EGS", EGS, 43981),
                        (b"EGS", 130, 43982),
                    ],
                ),
            );
            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"UNI");
            assert_eq!(payload, 128u16.to_le_bytes());
        });

        let mut client = Client::connect(service_address).unwrap();
        client
            .register_service(b"NSCLT", &[address(43980)])
            .unwrap();
        collect(&mut client, 3);
        assert_eq!(client.lookup(b"EGS"), Some(address(43981)));
        assert_eq!(client.lookup_id(130), Some(address(43982)));
        assert_eq!(
            client.lookup_alternate(b"EGS", address(43981)),
            Some(address(43982))
        );
        assert_eq!(client.lookup_alternate(b"EGS", address(43982)), None);
        client.unregister_service(128).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn connects_to_a_looked_up_service_and_unregisters_everything() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_address = target.local_addr().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let peers = [
                (b"MFS".as_slice(), 128, 43980),
                (b"SVC".as_slice(), 130, target_address.port()),
            ];
            let mut peer = Peer::accept(&listener);
            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            peer.send(StreamFormat::Binary, b"RG", &registration_body(128, &peers));

            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            peer.send(StreamFormat::Binary, b"RG", &registration_body(129, &peers));

            for id in [128u16, 129] {
                let (name, payload, _) = peer.receive();
                assert_eq!(name, b"UNI");
                assert_eq!(payload, id.to_le_bytes());
            }
        });

        let mut client = Client::connect(service_address).unwrap();
        assert_eq!(
            client.register_service(b"MFS", &[address(43980)]).unwrap(),
            128
        );
        assert_eq!(
            client.register_service(b"EGS", &[address(43981)]).unwrap(),
            129
        );
        let stream = client
            .lookup_and_connect(b"SVC", Duration::from_secs(2))
            .unwrap();
        assert_eq!(stream.peer_addr().unwrap().port(), target_address.port());
        let (accepted, _) = target.accept().unwrap();
        drop(accepted);
        drop(stream);

        client.unregister_all_services().unwrap();
        assert_eq!(client.local_services().count(), 0);
        server.join().unwrap();
    }

    #[test]
    fn returns_queued_changes_after_a_lost_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            peer.send(
                StreamFormat::Binary,
                b"RG",
                &registration_body(128, &[(b"MFS", 128, 43980)]),
            );
        });

        let mut client = Client::connect(service_address).unwrap();
        assert_eq!(
            client.register_service(b"MFS", &[address(43980)]).unwrap(),
            128
        );
        server.join().unwrap();
        let error = client.update().unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
        ));
        assert!(!client.is_connected());
        let events = client.update().unwrap();
        assert!(matches!(
            &events[..],
            [Event::Registered(Service { id: 128, .. })]
        ));
    }

    #[test]
    fn a_reply_timeout_closes_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            thread::sleep(Duration::from_millis(200));
            drop(peer);
        });

        let mut client = Client::connect(service_address).unwrap();
        client.set_reply_timeout(Some(Duration::from_millis(50)));
        assert_eq!(
            client.options().reply_timeout,
            Some(Duration::from_millis(50))
        );
        let error = client
            .register_service(b"MFS", &[address(43980)])
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(!client.is_connected());
        assert_eq!(
            client
                .register_service(b"MFS", &[address(43980)])
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected
        );
        server.join().unwrap();
    }

    #[test]
    fn resending_a_registration_records_the_local_service() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"RRG");
            let (service, addresses, id) = decode_registration(&payload);
            assert_eq!(service, b"MFS");
            assert_eq!(addresses, [address(43980)]);
            assert_eq!(id, 128);
        });

        let mut client = Client::connect(service_address).unwrap();
        client
            .resend_registration(b"MFS", &[address(43980)], 128)
            .unwrap();
        assert_eq!(
            client.local_services().collect::<Vec<_>>(),
            [(128, b"MFS".as_slice())]
        );
        assert_eq!(
            client
                .resend_registration(b"MFS", &[address(43980)], 0)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        server.join().unwrap();
    }

    #[test]
    fn reconnects_and_resends_after_a_service_restart() {
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        let first_address = first.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&first);
            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            peer.send(StreamFormat::Binary, b"RG", &registration_body(128, &[]));
        });

        let second = TcpListener::bind("127.0.0.1:0").unwrap();
        let second_address = second.local_addr().unwrap();
        let restarted = thread::spawn(move || {
            let mut peer = Peer::accept(&second);
            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"RRG");
            let (service, addresses, id) = decode_registration(&payload);
            assert_eq!(service, b"MFS");
            assert_eq!(addresses, [address(43980)]);
            assert_eq!(id, 128);

            let mut departure = BinaryWriter::default();
            departure.write_string(b"MFS").unwrap();
            departure.write_u16(128);
            peer.send(StreamFormat::Binary, b"UNB", &departure.into_vec());

            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"ACK_UNI");
            assert_eq!(payload, 128u16.to_le_bytes());
        });

        let mut client = Client::connect(first_address).unwrap();
        assert_eq!(
            client.register_service(b"MFS", &[address(43980)]).unwrap(),
            128
        );
        server.join().unwrap();
        let error = client.update().unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
        ));
        assert!(!client.is_connected());
        assert_eq!(
            client.local_services().collect::<Vec<_>>(),
            [(128, b"MFS".as_slice())]
        );

        client.reconnect(second_address).unwrap();
        assert!(client.is_connected());
        client
            .resend_registration(b"MFS", &[address(43980)], 128)
            .unwrap();
        let event = wait_for(&mut client, "the removal", |event| {
            matches!(
                event,
                Event::Unregistered {
                    own_service: true,
                    ..
                }
            )
        });
        assert_eq!(
            event,
            Event::Unregistered {
                service: Service {
                    id: 128,
                    name: b"MFS".to_vec(),
                    addresses: Vec::new(),
                },
                own_service: true,
            }
        );
        assert_eq!(client.local_services().count(), 0);
        restarted.join().unwrap();

        let unused = TcpListener::bind("127.0.0.1:0").unwrap();
        let unused_address = unused.local_addr().unwrap();
        drop(unused);
        let error = client.reconnect(unused_address).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
        assert!(!client.is_connected());
        assert_eq!(
            client
                .register_service(b"MFS", &[address(43980)])
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected
        );
    }

    #[test]
    fn a_removed_own_service_leaves_the_local_set() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service_address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = Peer::accept(&listener);
            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            peer.send(StreamFormat::Binary, b"RG", &registration_body(128, &[]));

            let (name, _, _) = peer.receive();
            assert_eq!(name, b"RG");
            peer.send(StreamFormat::Binary, b"RG", &registration_body(129, &[]));

            let mut departure = BinaryWriter::default();
            departure.write_string(b"EGS").unwrap();
            departure.write_u16(129);
            peer.send(StreamFormat::Binary, b"UNB", &departure.into_vec());

            let (name, payload, _) = peer.receive();
            assert_eq!(name, b"ACK_UNI");
            assert_eq!(payload, 129u16.to_le_bytes());
        });

        let mut client = Client::connect(service_address).unwrap();
        assert_eq!(
            client.register_service(b"MFS", &[address(43980)]).unwrap(),
            128
        );
        assert_eq!(
            client.register_service(b"EGS", &[address(43981)]).unwrap(),
            129
        );
        let events = queued(&mut client);
        assert!(matches!(
            &events[0],
            Event::Unregistered {
                service: Service { id: 129, .. },
                own_service: true,
            }
        ));
        assert_eq!(
            client.local_services().collect::<Vec<_>>(),
            [(128, b"MFS".as_slice())]
        );
        server.join().unwrap();
    }

    fn wait_for(client: &mut Client, what: &str, mut found: impl FnMut(&Event) -> bool) -> Event {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            for event in client.update().expect("update") {
                if found(&event) {
                    return event;
                }
            }
            assert!(Instant::now() < deadline, "{what} did not arrive");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    #[ignore = "needs a running Naming Service; set NEL_NAMING_SERVICE to its host:port"]
    fn interoperates_with_a_native_naming_service() {
        let Ok(service) = std::env::var("NEL_NAMING_SERVICE") else {
            return;
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let other_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let other_port = other_listener.local_addr().unwrap().port();

        let format = if std::env::var_os("NEL_NAMING_TEXT").is_some() {
            StreamFormat::Text
        } else {
            StreamFormat::Binary
        };
        let options = Options {
            format,
            ..Options::default()
        };
        let mut client = Client::connect_with(service.as_str(), options).unwrap();
        let id = client.register_service(b"NSCLT", &[address(port)]).unwrap();
        assert_ne!(id, 0);
        assert!(
            client
                .lookup_id(id)
                .is_some_and(|found| found.port() == port),
            "the Naming Service did not report the registered address"
        );

        // A second client's registration and departure are announced, and the
        // departure is acknowledged to the service.
        let mut other = Client::connect_with(service.as_str(), options).unwrap();
        let other_id = other
            .register_service(b"NSCLT", &[address(other_port)])
            .unwrap();
        assert_ne!(other_id, id);
        wait_for(
            &mut client,
            "the second registration",
            |event| matches!(event, Event::Registered(service) if service.id == other_id),
        );
        assert_eq!(
            client.lookup_id(other_id).map(|found| found.port()),
            Some(other_port)
        );

        other.unregister_service(other_id).unwrap();
        wait_for(&mut client, "the departure", |event| {
            matches!(
                event,
                Event::Unregistered { service, own_service: false } if service.id == other_id
            )
        });
        assert_eq!(client.lookup_id(other_id), None);

        assert_ne!(client.query_service_port().unwrap(), 0);
        assert!(client.is_connected());
        client.unregister_service(id).unwrap();
    }
}
