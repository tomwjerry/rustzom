// SPDX-License-Identifier: AGPL-3.0-or-later

use nel::wire::{BinaryReader, BinaryWriter, FrameCodec, Message, MessageKind, StreamFormat};
use std::{
    env, fs,
    io::{self, BufReader},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const SHARD: u32 = 901;

struct Fixture {
    stream: BufReader<TcpStream>,
    codec: FrameCodec,
}

impl Fixture {
    fn connect(port: u16) -> io::Result<Self> {
        let start = Instant::now();
        let stream = loop {
            match TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
                Ok(stream) => break stream,
                Err(error) if start.elapsed() >= Duration::from_secs(10) => return Err(error),
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        };
        stream.set_read_timeout(Some(Duration::from_millis(13_500)))?;
        stream.set_write_timeout(Some(Duration::from_secs(4)))?;
        Ok(Self {
            stream: BufReader::new(stream),
            codec: FrameCodec::new(8192),
        })
    }

    fn send(&mut self, name: &[u8], body: &BinaryWriter) -> io::Result<()> {
        let envelope = Message {
            packet_number: 123,
            kind: MessageKind::OneWay,
            format: StreamFormat::Binary,
            name,
            payload: body.as_slice(),
        };
        self.codec.write(self.stream.get_mut(), &envelope.encode()?)
    }

    fn identify_as_egs(&mut self) -> io::Result<()> {
        let mut body = BinaryWriter::default();
        body.write_string(b"EGS")?;
        body.write_u16(0);
        body.write_u8(0);
        body.write_bool(true);
        self.send(b"UN_SIDENT", &body)
    }

    fn request(&mut self, operation: &[u8], name: &[u8], extra: Option<&[u8]>) -> io::Result<()> {
        let mut body = BinaryWriter::default();
        body.write_u32(SHARD);
        body.write_string(name)?;
        if let Some(extra) = extra {
            body.write_string(extra)?;
        }
        self.send(operation, &body)
    }

    fn expect_notice(&mut self, sender: Option<&[u8]>) -> io::Result<()> {
        let packet = self.codec.read(&mut self.stream)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::UnexpectedEof, "MFS closed before MAIL_NOTIF")
        })?;
        let envelope = Message::decode(&packet)?;
        assert_eq!(envelope.name, b"MAIL_NOTIF");
        assert_eq!(envelope.kind, MessageKind::OneWay);
        assert_eq!(envelope.format, StreamFormat::Binary);
        let mut body = BinaryReader::new(envelope.payload);
        assert_eq!(body.read_u32()?, SHARD);
        assert_eq!(body.read_string()?, b"Alice");
        if let Some(sender) = sender {
            assert_eq!(body.read_string()?, sender);
        }
        assert!(body.remaining().is_empty(), "extra bytes in MAIL_NOTIF");
        Ok(())
    }
}

fn wait_for(check: impl Fn() -> bool, failure: &str) -> io::Result<()> {
    let start = Instant::now();
    loop {
        if check() {
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(5) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, failure));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn check_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    assert_eq!(
        fs::read(path)?,
        contents,
        "wrong bytes in {}",
        path.display()
    );
    Ok(())
}

fn run_fixture(port: u16, directory: &Path) -> io::Result<()> {
    let alice = directory.join("www/901/al/alice");
    let beatrice = directory.join("www/901/be/beatrice");
    let guild = directory.join("www/901/te/test_guild");
    let incoming = directory.join("www/incoming");

    let mut peer = Fixture::connect(port)?;
    peer.identify_as_egs()?;
    peer.request(b"OPEN_SESSION", b"Alice", Some(b"fixture-token"))?;
    peer.expect_notice(None)?;
    let session = alice.join("session");
    wait_for(
        || fs::read(&session).is_ok_and(|bytes| bytes == b"fixture-token\n"),
        "session cookie differs from the original format",
    )?;
    assert!(!alice.join("new_mails").exists());
    peer.request(b"CLOSE_SESSION", b"Alice", None)?;
    wait_for(|| !session.exists(), "session file remains after logout")?;

    peer.request(b"CHANGE_UNAME", b"Alice", Some(b"ALICE"))?;
    peer.request(b"CHANGE_UNAME", b"Alice", Some(b"Beatrice"))?;
    let archived_index = alice.with_extension("renamed.00000").join("mail.index");
    wait_for(
        || archived_index.exists(),
        "mailbox was not archived after rename",
    )?;
    check_file(&archived_index, b"old")?;
    check_file(&beatrice.join("mail.index"), b"new")?;
    check_file(&beatrice.join("mail_1.html"), b"message")?;
    assert!(!alice.exists());

    peer.request(b"REMOVE_USER", b"Beatrice", None)?;
    peer.request(b"REMOVE_GUILD", b"Test Guild", None)?;
    let archived_forum = guild.with_extension("deleted.00000").join("forum.index");
    wait_for(|| archived_forum.exists(), "guild archive is missing")?;
    check_file(
        &beatrice.with_extension("deleted.00000").join("mail.index"),
        b"previous",
    )?;
    check_file(
        &beatrice.with_extension("deleted.00001").join("mail.index"),
        b"new",
    )?;
    check_file(&archived_forum, b"forum")?;
    assert!(!guild.exists());
    assert!(!beatrice.exists());

    fs::write(incoming.join("partial"), b"shard=901 to=Alice from=Bob")?;
    fs::write(incoming.join("invalid"), b"bad data $$$$")?;
    fs::write(incoming.join("valid"), b"shard=901 to=Alice from=Bob\n$$$$")?;
    peer.expect_notice(Some(b"Bob"))?;
    wait_for(
        || !incoming.join("invalid").exists() && !incoming.join("valid").exists(),
        "completed notifications were left on disk",
    )?;
    assert!(incoming.join("partial").exists());
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let port = args
        .next()
        .and_then(|port| port.into_string().ok())
        .ok_or("expected loopback port")?
        .parse()?;
    let directory = PathBuf::from(args.next().ok_or("expected fixture directory")?);
    run_fixture(port, &directory)?;
    Ok(())
}
