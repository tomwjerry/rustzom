// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's naming_client.cpp, copyright (C) 2010 Winch Gate Property Limited.

use crate::wire::naming::{Address, Incoming, Service};
use std::{collections::BTreeMap, io};

pub(crate) type Reply = Result<u16, Vec<u8>>;

enum Request {
    Register { name: Vec<u8>, id: u16 },
    QueryPort,
    Completed(Reply),
}

pub(crate) enum Change {
    Added(Service),
    Updated(Service),
    Removed { service: Service, own_service: bool },
}

#[derive(Default)]
pub(crate) struct Received {
    pub assigned_id: u16,
    pub changes: Vec<Change>,
}

#[derive(Default)]
pub(crate) struct Client {
    // The native startup code connects to services in the order received.
    peers: Vec<Service>,
    locals: BTreeMap<u16, Vec<u8>>,
    own_id: Option<u16>,
    request: Option<Request>,
}

impl Client {
    fn begin(&mut self, request: Request) -> bool {
        if self.request.is_some() {
            return false;
        }
        self.request = Some(request);
        true
    }

    pub fn register(&mut self, name: &[u8], id: u16) -> bool {
        self.begin(Request::Register {
            name: name.to_vec(),
            id,
        })
    }

    pub fn query_port(&mut self) -> bool {
        self.begin(Request::QueryPort)
    }

    pub fn cancel_request(&mut self) {
        self.request = None;
    }

    pub fn take_reply(&mut self) -> Option<Reply> {
        if !matches!(self.request, Some(Request::Completed(_))) {
            return None;
        }
        match self.request.take() {
            Some(Request::Completed(reply)) => Some(reply),
            _ => unreachable!("checked request state"),
        }
    }

    pub fn receive(&mut self, message: Incoming) -> io::Result<Received> {
        let mut received = Received::default();
        match message {
            Incoming::Registered { id, peers } => {
                let Some(Request::Register {
                    id: requested_id, ..
                }) = &self.request
                else {
                    return Err(unexpected_reply());
                };
                if id == 0 || (*requested_id != 0 && *requested_id != id) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected assigned service ID",
                    ));
                }
                let Some(Request::Register { name, .. }) =
                    self.request.replace(Request::Completed(Ok(id)))
                else {
                    unreachable!("checked registration request");
                };
                self.locals.insert(id, name);
                self.own_id = Some(id);
                received.assigned_id = id;
                received.changes = self.add_peers(peers);
            }
            Incoming::Denied(reason) => {
                if !matches!(self.request, Some(Request::Register { .. })) {
                    return Err(unexpected_reply());
                }
                self.request = Some(Request::Completed(Err(reason)));
            }
            Incoming::Port(port) => {
                if !matches!(self.request, Some(Request::QueryPort)) {
                    return Err(unexpected_reply());
                }
                self.request = Some(Request::Completed(Ok(port)));
            }
            Incoming::Broadcast(peers) => received.changes = self.add_peers(peers),
            Incoming::Unregister { id, name } => {
                let service = match self.peers.iter().position(|peer| peer.id == id) {
                    Some(index) => self.peers.remove(index),
                    None => Service {
                        id,
                        name,
                        addresses: Vec::new(),
                    },
                };
                let own_service = self.own_id == Some(id);
                self.forget_local(id);
                if own_service {
                    self.own_id = None;
                }
                received.changes.push(Change::Removed {
                    service,
                    own_service,
                });
            }
        }
        Ok(received)
    }

    fn add_peers(&mut self, peers: Vec<Service>) -> Vec<Change> {
        let mut changes = Vec::with_capacity(peers.len());
        for peer in peers {
            if let Some(current) = self.peers.iter_mut().find(|current| current.id == peer.id) {
                *current = peer.clone();
                changes.push(Change::Updated(peer));
            } else {
                self.peers.push(peer.clone());
                changes.push(Change::Added(peer));
            }
        }
        changes
    }

    /// The registry in the order the Naming Service reported it.
    pub fn peers(&self) -> &[Service] {
        &self.peers
    }

    /// Services this client registered, ordered by identifier.
    pub fn locals(&self) -> impl Iterator<Item = (u16, &[u8])> {
        self.locals.iter().map(|(&id, name)| (id, name.as_slice()))
    }

    /// The first address of the first service with this name that has one.
    pub fn first(&self, name: &[u8]) -> Option<Address> {
        self.peers
            .iter()
            .filter(|peer| peer.name == name)
            .find_map(|peer| peer.addresses.first().copied())
    }

    /// Record a service that registered again after a Naming Service restart.
    pub fn remember_local(&mut self, name: &[u8], id: u16) {
        self.locals.insert(id, name.to_vec());
        self.own_id = Some(id);
    }

    pub fn lookup(&self, name: &[u8]) -> Vec<Address> {
        self.peers
            .iter()
            .filter(|peer| peer.name == name)
            .filter_map(|peer| peer.addresses.first().copied())
            .collect()
    }

    pub fn lookup_id(&self, id: u16) -> Option<Address> {
        self.peers
            .iter()
            .find(|peer| peer.id == id)?
            .addresses
            .first()
            .copied()
    }

    pub fn forget_address(&mut self, address: Address) -> Option<u16> {
        let index = self
            .peers
            .iter()
            .position(|peer| peer.addresses.first() == Some(&address))?;
        Some(self.peers.remove(index).id)
    }

    pub fn forget_local(&mut self, id: u16) -> Option<Vec<u8>> {
        self.locals.remove(&id)
    }

    pub fn first_local(&self) -> Option<u16> {
        self.locals.first_key_value().map(|(&id, _)| id)
    }
}

fn unexpected_reply() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unexpected Naming Service reply",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{StreamFormat, naming::decode};

    #[test]
    fn keeps_initial_peer_order_updates_existing_entries_and_removes_departures() {
        let mut client = Client::default();
        assert!(client.register(b"MFS", 0));
        let initial = decode(
            b"RG",
            b"1 128 2 3 EGS 129 1 9 127.0.0.1 43980 3 MFS 128 1 9 127.0.0.1 43981 ",
            StreamFormat::Text,
        )
        .unwrap();
        let received = client.receive(initial).unwrap();
        assert_eq!(received.assigned_id, 128);
        assert!(
            matches!(received.changes.as_slice(), [Change::Added(first), Change::Added(second)]
            if first.id == 129 && second.id == 128)
        );
        assert_eq!(client.take_reply(), Some(Ok(128)));
        assert_eq!(client.first_local(), Some(128));
        let update = decode(
            b"RGB",
            b"1 3 EGS 129 1 9 127.0.0.1 43982 ",
            StreamFormat::Text,
        )
        .unwrap();
        let received = client.receive(update).unwrap();
        assert!(
            matches!(received.changes.as_slice(), [Change::Updated(service)] if service.id == 129)
        );
        assert_eq!(
            client.lookup(b"EGS"),
            client.lookup_id(129).into_iter().collect::<Vec<_>>()
        );
        let received = client
            .receive(Incoming::Unregister {
                id: 129,
                name: b"EGS".to_vec(),
            })
            .unwrap();
        assert!(
            matches!(received.changes.as_slice(), [Change::Removed { service, own_service: false }]
            if service.name == b"EGS" && service.addresses.len() == 1)
        );
        assert!(client.lookup(b"EGS").is_empty());
        let received = client
            .receive(Incoming::Unregister {
                id: 128,
                name: b"MFS".to_vec(),
            })
            .unwrap();
        assert!(matches!(
            received.changes.as_slice(),
            [Change::Removed {
                own_service: true,
                ..
            }]
        ));
        assert!(client.first_local().is_none());
    }

    #[test]
    fn a_service_removed_by_the_naming_service_leaves_the_local_set() {
        let mut client = Client::default();
        assert!(client.register(b"MFS", 0));
        client
            .receive(Incoming::Registered {
                id: 128,
                peers: Vec::new(),
            })
            .unwrap();
        assert_eq!(client.take_reply(), Some(Ok(128)));
        assert!(client.register(b"EGS", 0));
        client
            .receive(Incoming::Registered {
                id: 129,
                peers: Vec::new(),
            })
            .unwrap();
        assert_eq!(client.take_reply(), Some(Ok(129)));
        assert_eq!(client.locals().count(), 2);

        let received = client
            .receive(Incoming::Unregister {
                id: 129,
                name: b"EGS".to_vec(),
            })
            .unwrap();
        assert!(matches!(
            received.changes.as_slice(),
            [Change::Removed {
                own_service: true,
                ..
            }]
        ));
        assert_eq!(
            client.locals().collect::<Vec<_>>(),
            [(128, b"MFS".as_slice())]
        );
        assert_eq!(client.first_local(), Some(128));
    }

    #[test]
    fn keeps_port_requests_failures_and_cancelled_requests_independent() {
        let mut client = Client::default();
        assert!(client.query_port());
        assert!(!client.register(b"MFS", 0));
        assert!(
            client
                .receive(Incoming::Denied(b"unexpected".to_vec()))
                .is_err()
        );
        client.receive(Incoming::Port(41000)).unwrap();
        assert_eq!(client.take_reply(), Some(Ok(41000)));
        assert!(client.register(b"MFS", 128));
        client
            .receive(Incoming::Denied(b"already registered".to_vec()))
            .unwrap();
        assert_eq!(
            client.take_reply(),
            Some(Err(b"already registered".to_vec()))
        );
        assert!(client.register(b"MFS", 128));
        client.cancel_request();
        assert!(client.query_port());
    }
}
