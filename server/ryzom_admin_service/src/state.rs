// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on as_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

const REPORT_WARNING_DELAY: u32 = 5;
const COMMAND_TIMEOUT: u32 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Autostart {
    On,
    Off,
}

impl Autostart {
    pub fn persisted(self) -> &'static str {
        match self {
            Self::On => "so_autostart_on",
            Self::Off => "so_autostart_off",
        }
    }
}

pub struct ServiceStatus {
    pub shard: Vec<u8>,
    pub alias: Vec<u8>,
    // The NeL adapter formats the generated enums using their native names.
    pub row: Vec<u8>,
}

struct Report {
    received_at: u32,
    services: Vec<ServiceStatus>,
}

struct Pending {
    peer: usize,
    received_at: u32,
}

#[derive(Default)]
pub struct Coordinator {
    shards: BTreeMap<Vec<u8>, Autostart>,
    reports: BTreeMap<usize, Report>,
    pending: BTreeMap<u32, Pending>,
    next_command: u32,
    dirty: bool,
}

impl Coordinator {
    pub fn load_orders(&mut self, data: &[u8]) {
        for line in data.split(|byte| *byte == b'\n') {
            let mut remaining = line;
            if let (Some(b"ShardOrders"), Some(shard), Some(mode)) = (
                first_word(&mut remaining),
                first_word(&mut remaining),
                first_word(&mut remaining),
            ) {
                let mode = if mode.eq_ignore_ascii_case(b"so_autostart_on") {
                    Autostart::On
                } else if mode.eq_ignore_ascii_case(b"so_autostart_off") {
                    Autostart::Off
                } else {
                    continue;
                };
                self.shards.insert(shard.to_vec(), mode);
            }
        }
        self.dirty = false;
    }

    pub fn orders(&self) -> impl Iterator<Item = (&[u8], Autostart)> {
        self.shards
            .iter()
            .map(|(shard, mode)| (shard.as_slice(), *mode))
    }

    pub fn knows_shard(&self, shard: &[u8]) -> bool {
        self.shards.contains_key(shard)
    }

    pub fn set_order(&mut self, shard: &[u8], mode: Autostart) -> bool {
        let Some(order) = self.shards.get_mut(shard) else {
            return false;
        };
        *order = mode;
        self.dirty = true;
        true
    }

    pub fn save_orders(&mut self, path: &Path) -> io::Result<()> {
        if self.dirty {
            let mut data = Vec::new();
            for (shard, mode) in self.orders() {
                data.write_all(b"ShardOrders ")?;
                data.write_all(shard)?;
                writeln!(data, " {}", mode.persisted())?;
            }
            atomic_write(path, &data)?;
            self.dirty = false;
        }
        Ok(())
    }

    pub fn report(&mut self, peer: usize, received_at: u32, services: Vec<ServiceStatus>) {
        for service in &services {
            if !self.shards.contains_key(&service.shard) {
                self.shards.insert(service.shard.clone(), Autostart::On);
            }
        }
        self.reports.insert(
            peer,
            Report {
                received_at,
                services,
            },
        );
    }

    pub fn status_rows(&self, peer: usize, now: u32) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.reports.get(&peer).into_iter().flat_map(move |report| {
            let elapsed = now.wrapping_sub(report.received_at);
            report.services.iter().map(move |service| {
                let mut row = service.row.clone();
                if elapsed > REPORT_WARNING_DELAY {
                    row.extend(format!("\tAESStall={elapsed}").bytes());
                }
                row
            })
        })
    }

    pub fn route(&mut self, alias: &[u8], received_at: u32) -> Option<(u32, usize)> {
        let peer = self.reports.iter().find_map(|(&peer, report)| {
            report
                .services
                .iter()
                .any(|service| service.alias == alias)
                .then_some(peer)
        });
        loop {
            let id = self.next_command;
            self.next_command = self.next_command.wrapping_add(1);
            let peer = peer?;
            if let Entry::Vacant(slot) = self.pending.entry(id) {
                slot.insert(Pending { peer, received_at });
                return Some((id, peer));
            }
        }
    }

    pub fn complete(&mut self, id: u32, peer: usize) -> bool {
        if self
            .pending
            .get(&id)
            .is_some_and(|request| request.peer == peer)
        {
            self.pending.remove(&id);
            true
        } else {
            false
        }
    }

    pub fn cancel(&mut self, id: u32) {
        self.pending.remove(&id);
    }

    pub fn expire_one(&mut self, now: u32) -> Option<u32> {
        let id = self.pending.iter().find_map(|(&id, request)| {
            (now.wrapping_sub(request.received_at) > COMMAND_TIMEOUT).then_some(id)
        })?;
        self.cancel(id);
        Some(id)
    }

    pub fn disconnect(&mut self, peer: usize) -> Vec<u32> {
        self.reports.remove(&peer);
        let mut disconnected = Vec::new();
        self.pending.retain(|&id, request| {
            if request.peer == peer {
                disconnected.push(id);
                false
            } else {
                true
            }
        });
        disconnected
    }
}

// Mirrors NeL CSString::firstWord as used by the legacy state reader.
fn first_word<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let start = input.iter().position(|byte| !byte.is_ascii_whitespace())?;
    let input_bytes = &input[start..];
    let end = input_bytes
        .iter()
        .position(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
        .unwrap_or(input_bytes.len())
        .max(1);
    let (word, remaining) = input_bytes.split_at(end);
    *input = remaining;
    Some(word)
}

pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let written = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(shard: &[u8], alias: &[u8]) -> ServiceStatus {
        ServiceStatus {
            shard: shard.into(),
            alias: alias.into(),
            row: alias.into(),
        }
    }

    #[test]
    fn legacy_state_and_report_rows() {
        let mut state = Coordinator::default();
        state.load_orders(b"ShardOrders test so_autostart_off\r\nShardOrders bad invalid\n");
        state.report(
            1,
            100,
            vec![service(b"test", b"alpha"), service(b"new", b"beta")],
        );
        assert!(state.orders().eq([
            (b"new".as_slice(), Autostart::On),
            (b"test".as_slice(), Autostart::Off)
        ]));
        assert_eq!(state.status_rows(1, 105).next().unwrap(), b"alpha");
        assert_eq!(
            state.status_rows(1, 106).next().unwrap(),
            b"alpha\tAESStall=6"
        );
    }

    #[test]
    fn pending_commands_follow_the_selected_executor() {
        let mut state = Coordinator::default();
        state.report(1, 100, vec![service(b"test", b"alpha")]);
        state.report(2, 100, vec![service(b"test", b"beta")]);
        assert!(state.route(b"missing", 100).is_none());
        let (id, peer) = state.route(b"alpha", 100).unwrap();
        assert_eq!((id, peer), (1, 1));
        assert!(!state.complete(id, 2));
        assert!(state.complete(id, 1));
        let (id, _) = state.route(b"beta", 100).unwrap();
        assert_eq!(state.expire_one(110), None);
        assert_eq!(state.expire_one(111), Some(id));
        let (id, _) = state.route(b"alpha", 112).unwrap();
        assert_eq!(state.disconnect(1), [id]);
        assert!(state.route(b"alpha", 112).is_none());
    }
}
