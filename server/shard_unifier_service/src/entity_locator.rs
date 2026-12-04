// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on Ryzom's entity_locator.cpp, copyright (C) 2010 Winch Gate Property Limited.

use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Disconnect {
    Removed,
    Absent,
    WrongShard(u32),
}

impl Disconnect {
    fn for_shard(current: Option<u32>, sender: u32, ignore_stale: bool) -> Self {
        match current {
            None => Self::Absent,
            Some(shard) if ignore_stale && shard != sender => Self::WrongShard(shard),
            Some(_) => Self::Removed,
        }
    }
}

struct Character {
    shard: u32,
    name: Vec<u8>,
    name_key: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct EntityLocator {
    clients: BTreeMap<u32, u32>,
    shard_clients: BTreeMap<u32, u32>,
    users: BTreeMap<u32, u32>,
    characters: BTreeMap<u32, Character>,
    names: HashMap<Vec<u8>, BTreeSet<u32>>,
}

impl EntityLocator {
    pub(crate) fn register_client(&mut self, client: u32, shard: u32) -> Result<(), u32> {
        if let Some(owner) = self.client_for_shard(shard) {
            return Err(owner);
        }
        if self.clients.contains_key(&client) {
            return Err(client);
        }
        self.clients.insert(client, shard);
        self.shard_clients.insert(shard, client);
        Ok(())
    }

    pub(crate) fn client_for_shard(&self, shard: u32) -> Option<u32> {
        self.shard_clients.get(&shard).copied()
    }

    pub(crate) fn client_shard(&self, client: u32) -> Option<u32> {
        self.clients.get(&client).copied()
    }

    pub(crate) fn disconnect_client(&mut self, client: u32) -> Option<(u32, Vec<u32>)> {
        let shard = self.clients.remove(&client)?;
        self.shard_clients.remove(&shard);
        self.users
            .retain(|_, connected_shard| *connected_shard != shard);
        let disconnected: Vec<_> = self
            .characters
            .iter()
            .filter_map(|(&id, character)| (character.shard == shard).then_some(id))
            .collect();
        for &id in &disconnected {
            self.remove_character(id);
        }
        Some((shard, disconnected))
    }

    pub(crate) fn clients(&self) -> impl ExactSizeIterator<Item = (u32, u32)> + '_ {
        self.clients.iter().map(|(&id, &shard)| (id, shard))
    }

    pub(crate) fn connect_user(&mut self, user: u32, shard: u32) -> Option<u32> {
        self.users.insert(user, shard)
    }

    pub(crate) fn disconnect_user(
        &mut self,
        user: u32,
        shard: u32,
        ignore_stale: bool,
    ) -> Disconnect {
        let result = Disconnect::for_shard(self.user_shard(user), shard, ignore_stale);
        if result == Disconnect::Removed {
            self.users.remove(&user);
        }
        result
    }

    pub(crate) fn user_shard(&self, user: u32) -> Option<u32> {
        self.users.get(&user).copied()
    }

    pub(crate) fn users(&self) -> impl ExactSizeIterator<Item = (u32, u32)> + '_ {
        self.users.iter().map(|(&id, &shard)| (id, shard))
    }

    pub(crate) fn connect_character(
        &mut self,
        id: u32,
        shard: u32,
        name: &[u8],
        name_key: &[u8],
    ) -> Option<u32> {
        if let Some(character) = self.characters.get_mut(&id) {
            return Some(std::mem::replace(&mut character.shard, shard));
        }
        self.characters.insert(
            id,
            Character {
                shard,
                name: name.to_vec(),
                name_key: name_key.to_vec(),
            },
        );
        self.add_name(name_key, id);
        None
    }

    pub(crate) fn character_shard(&self, id: u32) -> Option<u32> {
        self.characters.get(&id).map(|character| character.shard)
    }

    /// The NeL adapter folds the fully qualified name before this lookup.
    pub(crate) fn name_shard(&self, name_key: &[u8]) -> Option<u32> {
        let ids = self.names.get(name_key)?;
        if ids.len() != 1 {
            return None;
        }
        self.character_shard(*ids.first()?)
    }

    pub(crate) fn rename_character(&mut self, id: u32, name: &[u8], name_key: &[u8]) {
        let Some(character) = self.characters.get_mut(&id) else {
            return;
        };
        character.name = name.to_vec();
        if character.name_key != name_key {
            let old_key = std::mem::replace(&mut character.name_key, name_key.to_vec());
            self.remove_name(&old_key, id);
            self.add_name(name_key, id);
        }
    }

    pub(crate) fn disconnect_character(
        &mut self,
        id: u32,
        shard: u32,
        ignore_stale: bool,
    ) -> Disconnect {
        let result = Disconnect::for_shard(self.character_shard(id), shard, ignore_stale);
        if result == Disconnect::Removed {
            self.remove_character(id);
        }
        result
    }

    pub(crate) fn characters(&self) -> impl ExactSizeIterator<Item = (u32, u32, &[u8])> + '_ {
        self.characters
            .iter()
            .map(|(&id, character)| (id, character.shard, character.name.as_slice()))
    }

    fn remove_character(&mut self, id: u32) {
        if let Some(character) = self.characters.remove(&id) {
            self.remove_name(&character.name_key, id);
        }
    }

    fn add_name(&mut self, key: &[u8], id: u32) {
        if !key.is_empty() {
            self.names.entry(key.to_vec()).or_default().insert(id);
        }
    }

    fn remove_name(&mut self, key: &[u8], id: u32) {
        if let Some(ids) = self.names.get_mut(key) {
            ids.remove(&id);
            if ids.is_empty() {
                self.names.remove(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_client_cannot_replace_the_shard_owner_or_evict_its_players() {
        let mut locator = EntityLocator::default();
        assert_eq!(locator.register_client(99, 301), Ok(()));
        locator.connect_user(17, 301);
        assert_eq!(locator.register_client(100, 301), Err(99));
        assert_eq!(locator.register_client(99, 302), Err(99));
        assert_eq!(locator.client_shard(99), Some(301));
        assert_eq!(locator.client_for_shard(301), Some(99));
        assert_eq!(locator.client_for_shard(302), None);
        assert_eq!(locator.disconnect_client(100), None);
        assert_eq!(locator.user_shard(17), Some(301));
        assert_eq!(locator.disconnect_client(99), Some((301, vec![])));
        assert_eq!(locator.user_shard(17), None);
        assert_eq!(locator.client_for_shard(301), None);
        assert_eq!(locator.register_client(100, 301), Ok(()));
    }

    #[test]
    fn stale_disconnect_respects_the_config_after_a_transfer() {
        let mut locator = EntityLocator::default();
        assert_eq!(locator.connect_user(17, 0), None);
        assert_eq!(
            locator.connect_character(272, 0, b"Anissa", b"anissa"),
            None
        );
        assert_eq!(locator.connect_user(17, 301), Some(0));
        assert_eq!(locator.connect_character(272, 301, b"", b""), Some(0));
        assert_eq!(
            locator.disconnect_user(17, 0, true),
            Disconnect::WrongShard(301)
        );
        assert_eq!(
            locator.disconnect_character(272, 0, true),
            Disconnect::WrongShard(301)
        );
        assert_eq!(locator.user_shard(17), Some(301));
        assert_eq!(locator.name_shard(b"anissa"), Some(301));
        assert_eq!(locator.disconnect_user(17, 0, false), Disconnect::Removed);
        assert_eq!(
            locator.disconnect_character(272, 0, false),
            Disconnect::Removed
        );
        assert_eq!(locator.disconnect_user(17, 0, true), Disconnect::Absent);
        assert_eq!(locator.name_shard(b"anissa"), None);
    }

    #[test]
    fn name_lookup_resolves_the_shard_and_rename_updates_both_indices() {
        let mut locator = EntityLocator::default();
        locator.connect_character(272, 301, b"Anissa(Mainland)", b"anissa(mainland)");
        assert_eq!(locator.name_shard(b"anissa(mainland)"), Some(301));
        locator.rename_character(272, b"Aliana(Mainland)", b"aliana(mainland)");
        assert_eq!(locator.name_shard(b"anissa(mainland)"), None);
        assert_eq!(locator.name_shard(b"aliana(mainland)"), Some(301));
        assert_eq!(
            locator.characters().next(),
            Some((272, 301, b"Aliana(Mainland)".as_slice()))
        );
        assert_eq!(
            locator.disconnect_character(272, 301, true),
            Disconnect::Removed
        );
        assert_eq!(
            locator.disconnect_character(272, 301, true),
            Disconnect::Absent
        );
        assert_eq!(locator.name_shard(b"aliana(mainland)"), None);
    }

    #[test]
    fn losing_a_shard_only_evicts_its_current_occupants() {
        let mut locator = EntityLocator::default();
        locator.register_client(99, 301).unwrap();
        locator.register_client(100, 302).unwrap();
        locator.connect_user(17, 301);
        locator.connect_user(18, 301);
        locator.connect_character(272, 301, b"Anissa", b"anissa");
        locator.connect_character(288, 301, b"Aliana", b"aliana");
        locator.connect_character(289, 301, b"", b"");
        locator.connect_user(18, 302);
        locator.connect_character(288, 302, b"", b"");
        assert_eq!(locator.disconnect_client(99), Some((301, vec![272, 289])));
        assert_eq!(locator.users().collect::<Vec<_>>(), vec![(18, 302)]);
        assert_eq!(locator.name_shard(b"anissa"), None);
        assert_eq!(locator.name_shard(b"aliana"), Some(302));
        assert_eq!(locator.name_shard(b""), None);
        assert_eq!(locator.client_for_shard(302), Some(100));
        assert_eq!(locator.disconnect_client(99), None);
    }

    #[test]
    fn an_ambiguous_name_becomes_routable_when_one_character_disconnects() {
        let mut locator = EntityLocator::default();
        locator.connect_character(272, 301, b"Anissa", b"anissa");
        locator.connect_character(288, 302, b"anissa", b"anissa");
        assert_eq!(locator.name_shard(b"anissa"), None);
        assert_eq!(
            locator.disconnect_character(272, 301, true),
            Disconnect::Removed
        );
        assert_eq!(locator.name_shard(b"anissa"), Some(302));
    }
}
