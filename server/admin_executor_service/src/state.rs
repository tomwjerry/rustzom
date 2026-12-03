// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on aes_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use ryzom_common::{atomic_write, first_word};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::PathBuf,
};

const WARNING_INTERVAL: u32 = 30;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Off,
    On,
}

impl Order {
    pub fn from_enabled(enabled: bool) -> Self {
        if enabled { Self::On } else { Self::Off }
    }

    fn text(self, shard: bool) -> &'static str {
        match (shard, self) {
            (true, Self::Off) => "so_autostart_off",
            (true, Self::On) => "so_autostart_on",
            (false, Self::Off) => "ro_deactivated",
            (false, Self::On) => "ro_activated",
        }
    }
}

pub struct ShutdownAction {
    pub shard: Vec<u8>,
    pub time_left: u32,
}

struct Shutdown {
    shard: Vec<u8>,
    started: u32,
    delay: u32,
    last_warning: Option<u32>,
}

pub struct ExecutorState {
    path: PathBuf,
    shard_orders: BTreeMap<Vec<u8>, Order>,
    service_orders: BTreeMap<Vec<u8>, Order>,
    dirty: bool,
    shutdowns: Vec<Shutdown>,
}

impl ExecutorState {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            shard_orders: BTreeMap::new(),
            service_orders: BTreeMap::new(),
            dirty: false,
            shutdowns: Vec::new(),
        }
    }

    pub fn load(&mut self) -> io::Result<()> {
        match fs::read(&self.path) {
            Ok(data) => self.parse(&data),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn parse(&mut self, data: &[u8]) {
        for mut line in data.split(|byte| *byte == b'\n') {
            let (Some(kind), Some(name), Some(value)) = (
                first_word(&mut line),
                first_word(&mut line),
                first_word(&mut line),
            ) else {
                continue;
            };
            let shard = match kind {
                b"ShardOrders" => true,
                b"ServiceState" => false,
                _ => continue,
            };
            if let Some(order) = [Order::Off, Order::On]
                .into_iter()
                .find(|order| value.eq_ignore_ascii_case(order.text(shard).as_bytes()))
            {
                self.map_mut(shard).insert(name.to_vec(), order);
            }
        }
    }

    fn serialize(&self) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        for (shard, label) in [
            (true, b"ShardOrders ".as_slice()),
            (false, b"ServiceState "),
        ] {
            for (name, order) in self.orders(shard) {
                data.write_all(label)?;
                data.write_all(name)?;
                writeln!(data, " {}", order.text(shard))?;
            }
        }
        Ok(data)
    }

    pub fn save(&mut self) -> io::Result<()> {
        if self.dirty {
            atomic_write(&self.path, &self.serialize()?)?;
            self.dirty = false;
        }
        Ok(())
    }

    fn map(&self, shard: bool) -> &BTreeMap<Vec<u8>, Order> {
        if shard {
            &self.shard_orders
        } else {
            &self.service_orders
        }
    }

    fn map_mut(&mut self, shard: bool) -> &mut BTreeMap<Vec<u8>, Order> {
        if shard {
            &mut self.shard_orders
        } else {
            &mut self.service_orders
        }
    }

    pub fn get(&self, shard: bool, name: &[u8]) -> Option<Order> {
        self.map(shard).get(name).copied()
    }

    pub fn set(&mut self, shard: bool, name: &[u8], order: Order) {
        if self.get(shard, name) != Some(order) {
            self.map_mut(shard).insert(name.to_vec(), order);
            self.dirty = true;
        }
    }

    pub fn remove_service(&mut self, name: &[u8]) {
        self.dirty |= self.service_orders.remove(name).is_some();
    }

    pub fn orders(&self, shard: bool) -> impl Iterator<Item = (&[u8], Order)> {
        self.map(shard)
            .iter()
            .map(|(key, value)| (key.as_slice(), *value))
    }

    pub fn shutdown(&mut self, shard: &[u8], started: u32, delay: u32) {
        self.shutdowns.push(Shutdown {
            shard: shard.into(),
            started,
            delay,
            last_warning: None,
        });
    }

    pub fn shutdown_actions(&mut self, now: u32) -> Vec<ShutdownAction> {
        let mut actions = Vec::new();
        self.shutdowns.retain_mut(|shutdown| {
            let elapsed = now.wrapping_sub(shutdown.started);
            let time_left = shutdown.delay.saturating_sub(elapsed);
            if time_left == 0
                || (elapsed.is_multiple_of(WARNING_INTERVAL) && shutdown.last_warning != Some(now))
            {
                actions.push(ShutdownAction {
                    shard: shutdown.shard.clone(),
                    time_left,
                });
                shutdown.last_warning = Some(now);
            }
            time_left != 0
        });
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_state_records_round_trip_in_order() {
        let mut state = ExecutorState::new(PathBuf::from("aes_state.txt"));
        state.parse(b"ServiceState service_x RO_ACTIVATED\r\nShardOrders blue so_autostart_off// comment\nInvalid a b\n");
        assert!(state.get(false, b"service_x") == Some(Order::On));
        assert!(state.get(true, b"blue") == Some(Order::Off));
        state.set(true, b"blue", Order::On);
        state.set(false, b"service_a", Order::Off);
        assert_eq!(state.serialize().unwrap(), b"ShardOrders blue so_autostart_on\nServiceState service_a ro_deactivated\nServiceState service_x ro_activated\n");
        state.remove_service(b"service_x");
        assert!(state.get(false, b"service_x").is_none());
    }

    #[test]
    fn shard_shutdown_warns_once_per_interval_and_fires_at_deadline() {
        let mut state = ExecutorState::new(PathBuf::from("aes_state.txt"));
        state.shutdown(b"blue", 100, 40);
        assert_eq!(state.shutdown_actions(100)[0].time_left, 40);
        assert!(state.shutdown_actions(100).is_empty());
        assert!(state.shutdown_actions(129).is_empty());
        assert_eq!(state.shutdown_actions(130)[0].time_left, 10);
        let actions = state.shutdown_actions(140);
        assert_eq!(actions[0].shard, b"blue");
        assert_eq!(actions[0].time_left, 0);
        assert!(state.shutdown_actions(141).is_empty());
        state.shutdown(b"green", 141, 0);
        assert_eq!(state.shutdown_actions(141)[0].time_left, 0);
    }
}
