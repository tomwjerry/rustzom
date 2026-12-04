// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on aes_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use ryzom_common::atomic_write;
use std::{fs, io, path::PathBuf};

#[derive(Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct RunnerStatus {
    pub starts: u32,
    pub running: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum RunnerCommand {
    Launch,
    Stop,
}

pub(crate) struct RunnerFiles<'a> {
    directory: String,
    alias: &'a str,
}

impl<'a> RunnerFiles<'a> {
    pub fn new(launcher_prefix: &[u8], alias: &'a [u8]) -> io::Result<Self> {
        let invalid_path = |error| io::Error::new(io::ErrorKind::InvalidInput, error);
        let launcher_prefix = std::str::from_utf8(launcher_prefix).map_err(invalid_path)?;
        let alias = std::str::from_utf8(alias).map_err(invalid_path)?;
        let directory = format!("{launcher_prefix}{alias}/").replace('\\', "/");
        Ok(Self { directory, alias })
    }

    fn file(&self, suffix: &str) -> PathBuf {
        PathBuf::from(format!("{}{}.{suffix}", self.directory, self.alias))
    }

    pub fn status(&self) -> RunnerStatus {
        let state = fs::read(self.file("state")).unwrap_or_default();
        let counter = fs::read(self.file("start_count")).unwrap_or_default();
        RunnerStatus {
            starts: start_count(text_mode(&counter)),
            running: text_mode(&state) == b"RUNNING",
        }
    }

    pub fn write_control(&self, command: RunnerCommand, deferred: bool) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        let suffix = if deferred {
            "deferred_launch_ctrl"
        } else {
            "launch_ctrl"
        };
        let data = match command {
            RunnerCommand::Launch => b"LAUNCH".as_slice(),
            RunnerCommand::Stop => b"STOP",
        };
        atomic_write(&self.file(suffix), data)
    }
}

fn text_mode(data: &[u8]) -> &[u8] {
    // The Windows CRT treats Ctrl-Z as EOF when reading a text file.
    if cfg!(windows) {
        data.split(|&byte| byte == 0x1a).next().unwrap_or_default()
    } else {
        data
    }
}

fn start_count(data: &[u8]) -> u32 {
    // NeL's unsigned fromString accepts a decimal prefix, except when the
    // input contains a minus sign or the value overflows uint32.
    if data.contains(&b'-') {
        return 0;
    }
    let mut digits = data
        .iter()
        .copied()
        .skip_while(|byte| byte.is_ascii_whitespace() || *byte == b'\x0b')
        .peekable();
    if digits.peek() == Some(&b'+') {
        digits.next();
    }
    digits
        .take_while(u8::is_ascii_digit)
        .try_fold(0_u32, |value, byte| {
            value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::Path,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let directory = std::env::temp_dir()
                    .join(format!("ryzom executor runner {}-{id}", std::process::id()));
                match fs::create_dir(&directory) {
                    Ok(()) => return Self(directory),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create runner fixture: {error}"),
                }
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reads_legacy_runner_state_and_publishes_all_control_files() {
        let scratch = Scratch::new();
        let launcher = format!("{}/nested launcher/", scratch.0.display());
        let runner = RunnerFiles::new(launcher.as_bytes(), b"test_service").unwrap();
        let directory = Path::new(&launcher).join("test_service");
        let control = directory.join("test_service.launch_ctrl");
        let deferred = directory.join("test_service.deferred_launch_ctrl");
        assert_eq!(runner.status(), RunnerStatus::default());

        runner.write_control(RunnerCommand::Launch, false).unwrap();
        assert_eq!(fs::read(&control).unwrap(), b"LAUNCH");
        fs::write(directory.join("test_service.state"), b"RUNNING").unwrap();
        fs::write(directory.join("test_service.start_count"), b" +9\r\n").unwrap();
        assert_eq!(
            runner.status(),
            RunnerStatus {
                starts: 9,
                running: true
            }
        );

        runner.write_control(RunnerCommand::Launch, true).unwrap();
        runner.write_control(RunnerCommand::Stop, false).unwrap();
        assert_eq!(fs::read(control).unwrap(), b"STOP");
        assert_eq!(fs::read(deferred).unwrap(), b"LAUNCH");
    }

    #[test]
    fn matches_the_legacy_unsigned_counter_parser() {
        for (text, expected) in [
            (b"\x0b+4294967295\r\n".as_slice(), u32::MAX),
            (b"4294967296", 0),
            (b"12 trailing text", 12),
            (b"12 - ignored", 0),
            (b"-12", 0),
            (b"++12", 0),
            (b"", 0),
        ] {
            assert_eq!(start_count(text), expected, "{text:?}");
        }
        #[cfg(windows)]
        assert_eq!(start_count(text_mode(b"12\x1a-13")), 12);
    }

    #[test]
    fn propagates_errors_when_the_control_path_cannot_be_replaced() {
        let scratch = Scratch::new();
        let launcher = format!("{}/", scratch.0.display());
        let runner = RunnerFiles::new(launcher.as_bytes(), b"test_service").unwrap();
        let control = scratch.0.join("test_service/test_service.launch_ctrl");
        fs::create_dir_all(&control).unwrap();
        assert!(runner.write_control(RunnerCommand::Launch, false).is_err());
        assert!(control.is_dir());
        assert_eq!(fs::read_dir(control.parent().unwrap()).unwrap().count(), 1);
    }
}
