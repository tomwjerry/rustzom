// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on chat_unifier.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use std::collections::{BTreeMap, btree_map::Entry};

#[derive(Default)]
pub struct ChatRoutes {
    clients: BTreeMap<u32, u32>,
}

#[repr(u32)]
#[derive(Debug, PartialEq, Eq)]
pub enum TellFailure {
    NoLocator = 1,
    Offline = 2,
    NoClient = 3,
}

impl ChatRoutes {
    pub fn register(&mut self, shard: u32, client: u32) -> Result<(), u32> {
        match self.clients.entry(shard) {
            Entry::Occupied(entry) => Err(*entry.get()),
            Entry::Vacant(entry) => {
                entry.insert(client);
                Ok(())
            }
        }
    }

    pub fn disconnect(&mut self, client: u32) {
        self.clients.retain(|_, current| *current != client);
    }

    pub fn route(&self, destination: Option<u32>) -> Result<u32, TellFailure> {
        let shard = destination.ok_or(TellFailure::NoLocator)?;
        if shard == 0 {
            return Err(TellFailure::Offline);
        }
        self.clients
            .get(&shard)
            .copied()
            .ok_or(TellFailure::NoClient)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_use_the_first_client_until_it_disconnects() {
        let mut routes = ChatRoutes::default();
        assert_eq!(routes.route(None), Err(TellFailure::NoLocator));
        assert_eq!(routes.route(Some(0)), Err(TellFailure::Offline));
        assert_eq!(routes.route(Some(301)), Err(TellFailure::NoClient));

        assert_eq!(routes.register(301, 1), Ok(()));
        assert_eq!(routes.register(302, 2), Ok(()));
        assert_eq!(routes.register(301, 3), Err(1));
        routes.disconnect(3);
        assert_eq!(routes.route(Some(301)), Ok(1));
        assert_eq!(routes.route(Some(302)), Ok(2));
        routes.disconnect(1);
        assert_eq!(routes.route(Some(301)), Err(TellFailure::NoClient));
        assert_eq!(routes.register(301, 3), Ok(()));
        assert_eq!(routes.route(Some(301)), Ok(3));
    }
}
