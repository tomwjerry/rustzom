// SPDX-License-Identifier: AGPL-3.0-or-later

use nel::wildcard::matches_pattern;
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
    time::{Duration, Instant},
};

const RESERVATION_TIME: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub(crate) enum ResultCode {
    Ok = 0,
    Invalid = 1,
    Taken = 2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub(crate) enum GuildRegistration {
    Unchanged = 0,
    Assigned = 1,
    Renamed = 2,
    Rejected = 3,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Assignment {
    Unchanged,
    Changed { displaced: Option<u32> },
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct CharacterSlot {
    pub(crate) user: u32,
    pub(crate) index: u8,
}

impl From<u32> for CharacterSlot {
    fn from(id: u32) -> Self {
        Self {
            user: id >> 4,
            index: (id & 0xf) as u8,
        }
    }
}

#[derive(Clone, Copy)]
struct Guild {
    shard: u32,
    id: u32,
}

struct Reservation {
    user: u32,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct NameRegistry {
    characters: HashMap<Vec<u8>, BTreeMap<u32, u32>>,
    character_names: HashMap<u32, (Vec<u8>, u32)>,
    guilds: BTreeMap<Vec<u8>, Guild>,
    guild_names: HashMap<u32, Vec<u8>>,
    reserved: HashMap<Vec<u8>, u32>,
    forbidden: Vec<Vec<u8>>,
    temporary: HashMap<Vec<u8>, BTreeMap<u32, Reservation>>,
    last_cleanup: Option<Instant>,
}

impl NameRegistry {
    pub(crate) fn forbid(&mut self, pattern: &[u8]) {
        self.forbidden.push(pattern.to_ascii_lowercase());
    }

    pub(crate) fn reserve_for_user(&mut self, name: &[u8], user: u32) {
        self.reserved.insert(name.to_ascii_lowercase(), user);
    }

    pub(crate) fn lookup(&self, name: &[u8], home: Option<u32>) -> Option<u32> {
        let homes = self.characters.get(&name.to_ascii_lowercase())?;
        match home {
            Some(home) => homes.get(&home).copied(),
            None if homes.len() == 1 => homes.values().next().copied(),
            None => None,
        }
    }

    pub(crate) fn load_character(&mut self, name: &[u8], id: u32, home: u32) -> bool {
        if self.character_names.contains_key(&id) || self.lookup(name, Some(home)).is_some() {
            return false;
        }
        self.assign(name, id, home);
        true
    }

    pub(crate) fn assign(&mut self, name: &[u8], id: u32, home: u32) -> Assignment {
        let name = name.to_ascii_lowercase();
        if let Some(homes) = self.temporary.get_mut(&name) {
            homes.remove(&home);
            if homes.is_empty() {
                self.temporary.remove(&name);
            }
        }

        let displaced = self
            .characters
            .get(&name)
            .and_then(|homes| homes.get(&home))
            .copied();
        if displaced == Some(id) {
            return Assignment::Unchanged;
        }
        if let Some(owner) = displaced {
            self.release(owner);
        }
        self.release(id);
        self.characters
            .entry(name.clone())
            .or_default()
            .insert(home, id);
        self.character_names.insert(id, (name, home));
        Assignment::Changed { displaced }
    }

    pub(crate) fn release(&mut self, id: u32) -> bool {
        let Some((name, home)) = self.character_names.remove(&id) else {
            return false;
        };
        let homes = self
            .characters
            .get_mut(&name)
            .expect("character name index");
        homes.remove(&home);
        if homes.is_empty() {
            self.characters.remove(&name);
        }
        true
    }

    fn expire_reservations(&mut self, now: Instant) {
        if self
            .last_cleanup
            .is_none_or(|last| now.duration_since(last) >= RESERVATION_TIME)
        {
            self.temporary.retain(|_, homes| {
                homes.retain(|_, reservation| reservation.expires > now);
                !homes.is_empty()
            });
            self.last_cleanup = Some(now);
        }
    }

    fn character_available(
        &self,
        name: &[u8],
        slot: CharacterSlot,
        home: u32,
        now: Instant,
    ) -> bool {
        let character = self.characters.get(name).and_then(|homes| homes.get(&home));
        let reservation = self.temporary.get(name).and_then(|homes| homes.get(&home));
        character.is_none_or(|&owner| CharacterSlot::from(owner) == slot)
            && reservation.is_none_or(|r| r.expires <= now || r.user == slot.user)
            && !self.guilds.contains_key(name)
    }

    fn guild_available(&self, name: &[u8], id: u32, now: Instant) -> bool {
        !self.characters.contains_key(name)
            && self
                .temporary
                .get(name)
                .is_none_or(|homes| homes.values().all(|r| r.expires <= now))
            && self.guilds.get(name).is_none_or(|guild| guild.id == id)
    }

    fn is_forbidden(&self, name: &[u8]) -> bool {
        self.forbidden
            .iter()
            .any(|pattern| matches_pattern(name, pattern))
    }

    pub(crate) fn check_character(
        &mut self,
        name: &[u8],
        slot: CharacterSlot,
        home: u32,
        now: Instant,
        reserve: bool,
    ) -> ResultCode {
        if !(3..=15).contains(&name.len()) || !name.iter().all(u8::is_ascii_alphabetic) {
            return ResultCode::Invalid;
        }
        let name = name.to_ascii_lowercase();
        if self.is_forbidden(&name) {
            return ResultCode::Invalid;
        }
        if self
            .reserved
            .get(&name)
            .is_some_and(|&owner| owner != slot.user)
            || !self.character_available(&name, slot, home, now)
        {
            return ResultCode::Taken;
        }
        self.expire_reservations(now);
        // Existing characters already hold their name through the ownership index.
        if reserve
            && self
                .characters
                .get(&name)
                .is_none_or(|homes| !homes.contains_key(&home))
        {
            let reservation = self
                .temporary
                .entry(name)
                .or_default()
                .entry(home)
                .or_insert(Reservation {
                    user: slot.user,
                    expires: now + RESERVATION_TIME,
                });
            if reservation.expires <= now {
                *reservation = Reservation {
                    user: slot.user,
                    expires: now + RESERVATION_TIME,
                };
            }
        }
        ResultCode::Ok
    }

    pub(crate) fn check_guild(&self, name: &[u8], id: u32, now: Instant) -> ResultCode {
        if !(3..=50).contains(&name.len())
            || !name
                .iter()
                .all(|byte| byte.is_ascii_alphabetic() || *byte == b' ')
            || name.windows(2).any(|pair| pair == b"  ")
        {
            return ResultCode::Invalid;
        }
        let name = name.to_ascii_lowercase();
        if self.is_forbidden(&name) {
            return ResultCode::Invalid;
        }
        if self.reserved.contains_key(&name) || !self.guild_available(&name, id, now) {
            return ResultCode::Taken;
        }
        ResultCode::Ok
    }

    pub(crate) fn default_character(&self, id: u32, home: u32, now: Instant) -> Option<Vec<u8>> {
        default_name(b"Default", id, |name| {
            (
                self.characters
                    .get(name)
                    .is_none_or(|homes| !homes.contains_key(&home))
                    && self.character_available(name, id.into(), home, now)
                    && self
                        .reserved
                        .get(name)
                        .is_none_or(|&owner| owner == id >> 4),
                !self.is_forbidden(name),
            )
        })
    }

    pub(crate) fn register_guild(
        &mut self,
        name: &[u8],
        shard: u32,
        id: u32,
        now: Instant,
    ) -> GuildRegistration {
        let name_is_usable = self.check_guild(name, id, now) == ResultCode::Ok;
        let mut name = name.to_ascii_lowercase();
        if let Some(previous) = self.guild_names.get(&id) {
            if self.guilds[previous].shard != shard {
                return GuildRegistration::Rejected;
            }
            if name_is_usable && *previous == name {
                return GuildRegistration::Unchanged;
            }
        }
        if !name_is_usable {
            let Some(default) = default_name(b"DefaultGuild", id, |name| {
                (
                    self.guild_available(name, id, now) && !self.reserved.contains_key(name),
                    !self.is_forbidden(name),
                )
            }) else {
                return GuildRegistration::Rejected;
            };
            name = default.to_ascii_lowercase();
        }

        if let Some(previous) = self.guild_names.insert(id, name.clone()) {
            self.guilds.remove(&previous);
        }
        self.guilds.insert(name, Guild { shard, id });
        if name_is_usable {
            GuildRegistration::Assigned
        } else {
            GuildRegistration::Renamed
        }
    }

    pub(crate) fn guild_name(&self, id: u32) -> &[u8] {
        self.guild_names.get(&id).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn release_guild(&mut self, shard: u32, id: u32) -> bool {
        let Some(name) = self.guild_names.get(&id) else {
            return false;
        };
        if self.guilds[name].shard != shard {
            return false;
        }
        self.guilds.remove(name);
        self.guild_names.remove(&id);
        true
    }

    pub(crate) fn release_shard(&mut self, shard: u32) -> usize {
        let before = self.guilds.len();
        self.guilds.retain(|_, guild| {
            if guild.shard == shard {
                self.guild_names.remove(&guild.id);
                false
            } else {
                true
            }
        });
        before - self.guilds.len()
    }

    pub(crate) fn guild_file(&self) -> String {
        let mut data = String::new();
        for (name, guild) in &self.guilds {
            // Legacy files write the unsigned IDs using signed decimal fields.
            writeln!(
                data,
                "{} {} {}",
                String::from_utf8_lossy(name),
                guild.shard as i32,
                guild.id as i32
            )
            .expect("writing to a String");
        }
        data
    }

    pub(crate) fn counts(&self) -> [usize; 3] {
        [self.guilds.len(), self.reserved.len(), self.forbidden.len()]
    }
}

fn default_name(prefix: &[u8], id: u32, check: impl Fn(&[u8]) -> (bool, bool)) -> Option<Vec<u8>> {
    const SUFFIX_COUNT: u32 = 26_u32.pow(5);
    const POLICY_ATTEMPTS: u32 = 101;
    let start = id.wrapping_mul(2_654_435_761) % SUFFIX_COUNT;
    let mut name = prefix.to_ascii_lowercase();
    name.extend_from_slice(b"aaaaa");
    let mut fallback = None;
    for offset in 0..SUFFIX_COUNT {
        let mut index = (start + offset) % SUFFIX_COUNT;
        for letter in name[prefix.len()..].iter_mut().rev() {
            *letter = b'a' + (index % 26) as u8;
            index /= 26;
        }
        let (available, policy_allowed) = check(&name);
        if available && policy_allowed {
            name[..prefix.len()].copy_from_slice(prefix);
            return Some(name);
        }
        if available && fallback.is_none() {
            fallback = Some(name.clone());
        }
        // Preserve the emergency default for configurations that forbid every
        // generated name, while keeping existing owners and reservations intact.
        if offset + 1 >= POLICY_ATTEMPTS && fallback.is_some() {
            let mut fallback = fallback?;
            fallback[..prefix.len()].copy_from_slice(prefix);
            return Some(fallback);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_insensitive_lookup_requires_an_exact_unambiguous_name() {
        let mut names = NameRegistry::default();
        assert_eq!(names.lookup(b"Anissa", None), None);
        assert!(names.load_character(b"Anissa", 16, 0));
        assert!(names.load_character(b"Anissara", 33, 302));
        assert_eq!(names.lookup(b"anISsa", None), Some(16));
        assert_eq!(names.lookup(b"Anissa", Some(301)), None);
        assert_eq!(names.lookup(b"Anis", None), None);
        assert_eq!(names.lookup(b"Zora", None), None);
        assert!(!names.load_character(b"ANISSA", 48, 0));
        assert!(!names.load_character(b"Ciera", 16, 310));
        assert!(names.load_character(b"anissa", 48, 301));
        assert_eq!(names.lookup(b"ANISSA", None), None);
        assert_eq!(names.lookup(b"ANISSA", Some(301)), Some(48));
        assert!(names.release(48));
        assert_eq!(names.lookup(b"ANISSA", None), Some(16));
    }

    #[test]
    fn reservations_last_five_minutes_and_apply_only_on_the_same_home() {
        let mut names = NameRegistry::default();
        let start = Instant::now();
        let almost_expired = start + Duration::from_secs(299);
        assert_eq!(
            names.check_character(b"Aliana", 16.into(), 301, start, true),
            ResultCode::Ok
        );
        assert_eq!(
            names.check_character(b"ALIANA", 32.into(), 301, start, true),
            ResultCode::Taken
        );
        assert_eq!(
            names.check_character(b"Aliana", 32.into(), 302, start, true),
            ResultCode::Ok
        );
        assert_eq!(
            names.check_character(b"Aliana", 17.into(), 301, almost_expired, true),
            ResultCode::Ok
        );
        assert_eq!(
            names.check_character(b"Aliana", 32.into(), 301, almost_expired, true),
            ResultCode::Taken
        );
        assert_eq!(
            names.check_guild(b"Aliana", 200, almost_expired),
            ResultCode::Taken
        );

        assert_eq!(
            names.assign(b"Aliana", 32, 302),
            Assignment::Changed { displaced: None }
        );
        assert_eq!(
            names.check_character(b"Aliana", 32.into(), 301, almost_expired, true),
            ResultCode::Taken
        );
        let expired = start + RESERVATION_TIME;
        assert_eq!(
            names.check_character(b"Aliana", 32.into(), 301, expired, true),
            ResultCode::Ok
        );
        assert_eq!(
            names.check_character(b"Aliana", 16.into(), 301, expired, true),
            ResultCode::Taken
        );
        assert_eq!(
            names.check_character(b"Aliana", 33.into(), 302, expired, true),
            ResultCode::Taken
        );
    }

    #[test]
    fn name_rules_preserve_ascii_limits_reserved_owners_and_nel_wildcards() {
        let mut names = NameRegistry::default();
        let now = Instant::now();
        names.forbid(b"*DR?GON*");
        names.forbid(b"a*?y");
        names.reserve_for_user(b"Guardian", 1);
        for invalid in [
            b"Al".as_slice(),
            b"Abcdefghijklmnop",
            b"Ab Cd",
            "Åla".as_bytes(),
            b"Dragonfly",
        ] {
            assert_eq!(
                names.check_character(invalid, 16.into(), 301, now, true),
                ResultCode::Invalid
            );
        }
        assert_eq!(
            names.check_character(b"Abcy", 16.into(), 301, now, false),
            ResultCode::Ok
        );
        assert_eq!(
            names.check_character(b"gUaRdIaN", 16.into(), 301, now, false),
            ResultCode::Ok
        );
        assert_eq!(
            names.check_character(
                b"Guardian",
                CharacterSlot {
                    user: 1,
                    index: 255
                },
                301,
                now,
                true
            ),
            ResultCode::Ok
        );
        assert_eq!(
            names.check_character(b"GUARDIAN", 32.into(), 302, now, false),
            ResultCode::Taken
        );
        assert_eq!(names.check_guild(b"Guardian", 200, now), ResultCode::Taken);
        assert_eq!(names.check_guild(b"Two Words", 200, now), ResultCode::Ok);
        assert_eq!(
            names.check_guild(b"Two  Words", 200, now),
            ResultCode::Invalid
        );
        assert_eq!(
            names.check_guild(b"Little Dragon", 200, now),
            ResultCode::Invalid
        );
    }

    #[test]
    fn forced_change_and_release_keep_both_character_indexes_consistent() {
        let mut names = NameRegistry::default();
        assert!(names.load_character(b"Anissa", 16, 301));
        assert!(names.load_character(b"Kira", 32, 301));
        assert_eq!(names.assign(b"ANISSA", 16, 301), Assignment::Unchanged);
        assert_eq!(
            names.assign(b"Kira", 16, 301),
            Assignment::Changed {
                displaced: Some(32)
            }
        );
        assert_eq!(names.lookup(b"Anissa", None), None);
        assert_eq!(names.lookup(b"Kira", None), Some(16));
        assert!(!names.release(32));
        assert!(names.release(16));
        assert_eq!(names.lookup(b"Kira", None), None);
    }

    #[test]
    fn guilds_share_a_global_namespace_and_can_change_and_release_names() {
        let mut names = NameRegistry::default();
        let now = Instant::now();
        names.load_character(b"Ciera", 16, 301);
        assert_eq!(names.check_guild(b"CIERA", 200, now), ResultCode::Taken);
        assert_eq!(
            names.register_guild(b"KIRO", 401, u32::MAX, now),
            GuildRegistration::Assigned
        );
        assert_eq!(
            names.check_character(b"Kiro", 32.into(), 302, now, true),
            ResultCode::Taken
        );
        assert_eq!(
            names.register_guild(b"Kiro", 401, u32::MAX, now),
            GuildRegistration::Unchanged
        );
        assert_eq!(
            names.register_guild(b"Rangers", 402, u32::MAX, now),
            GuildRegistration::Rejected
        );
        assert!(!names.release_guild(402, u32::MAX));
        assert_eq!(
            names.register_guild(b"Rangers", 401, u32::MAX, now),
            GuildRegistration::Assigned
        );
        assert_eq!(names.guild_name(u32::MAX), b"rangers");
        assert_eq!(names.guild_file(), "rangers 401 -1\n");
        assert_eq!(
            names.check_character(b"Kiro", 32.into(), 302, now, true),
            ResultCode::Ok
        );
        assert_eq!(
            names.register_guild(b"Rangers", 402, 201, now),
            GuildRegistration::Renamed
        );
        assert!(names.guild_name(201).starts_with(b"defaultguild"));
        assert_eq!(names.release_shard(402), 1);
        assert!(names.guild_name(201).is_empty());
        assert!(names.release_guild(401, u32::MAX));
        assert!(names.guild_file().is_empty());
    }

    #[test]
    fn a_forbidden_default_prefix_does_not_displace_existing_owners() {
        let mut names = NameRegistry::default();
        let now = Instant::now();
        let first = names.default_character(16, 301, now).unwrap();
        names.load_character(&first, 32, 301);
        names.forbid(b"Default*");
        let fallback = names.default_character(16, 301, now).unwrap();
        assert!(fallback.starts_with(b"Default"));
        assert_ne!(fallback, first);
        assert_eq!(
            names.assign(&fallback, 16, 301),
            Assignment::Changed { displaced: None }
        );
        assert_ne!(names.default_character(16, 301, now).unwrap(), fallback);
        assert_eq!(names.lookup(&first, Some(301)), Some(32));
    }
}
