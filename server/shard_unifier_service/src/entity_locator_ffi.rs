// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::entity_locator::{Disconnect, EntityLocator};
use nel::Bytes;
use std::ffi::c_void;

type IdSink = extern "C" fn(*mut c_void, u32);
type ShardSink = extern "C" fn(*mut c_void, u32, u32);
type CharacterSink = extern "C" fn(*mut c_void, u32, u32, Bytes);

#[repr(u32)]
enum DisconnectStatus {
    Removed = 0,
    Absent = 1,
    WrongShard = 2,
}

#[repr(C)]
struct Counts {
    clients: usize,
    users: usize,
    characters: usize,
}

fn write_value(value: Option<u32>, output: &mut u32) -> bool {
    if let Some(value) = value {
        *output = value;
        true
    } else {
        false
    }
}

fn disconnect_status(result: Disconnect, current: &mut u32) -> DisconnectStatus {
    match result {
        Disconnect::Removed => DisconnectStatus::Removed,
        Disconnect::Absent => DisconnectStatus::Absent,
        Disconnect::WrongShard(shard) => {
            *current = shard;
            DisconnectStatus::WrongShard
        }
    }
}

// Each module owns a locator and calls it on the NeL module thread. Sinks
// consume borrowed data synchronously and never call back into the locator.
#[unsafe(no_mangle)]
extern "C" fn su_locator_new() -> *mut EntityLocator {
    Box::into_raw(Box::new(EntityLocator::default()))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_locator_free(locator: *mut EntityLocator) {
    unsafe { drop(Box::from_raw(locator)) };
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_register_client(
    locator: &mut EntityLocator,
    client: u32,
    shard: u32,
    owner: &mut u32,
) -> bool {
    match locator.register_client(client, shard) {
        Ok(()) => true,
        Err(existing) => {
            *owner = existing;
            false
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_client_for_shard(
    locator: &EntityLocator,
    shard: u32,
    client: &mut u32,
) -> bool {
    write_value(locator.client_for_shard(shard), client)
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_client_shard(
    locator: &EntityLocator,
    client: u32,
    shard: &mut u32,
) -> bool {
    write_value(locator.client_shard(client), shard)
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_disconnect_client(
    locator: &mut EntityLocator,
    client: u32,
    shard: &mut u32,
    context: *mut c_void,
    sink: IdSink,
) -> bool {
    let Some((removed_shard, disconnected)) = locator.disconnect_client(client) else {
        return false;
    };
    *shard = removed_shard;
    for id in disconnected {
        sink(context, id);
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_user_connected(
    locator: &mut EntityLocator,
    user: u32,
    shard: u32,
    previous: &mut u32,
) -> bool {
    write_value(locator.connect_user(user, shard), previous)
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_user_disconnected(
    locator: &mut EntityLocator,
    user: u32,
    shard: u32,
    ignore_stale: bool,
    current: &mut u32,
) -> DisconnectStatus {
    disconnect_status(locator.disconnect_user(user, shard, ignore_stale), current)
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_user_online(locator: &EntityLocator, user: u32) -> bool {
    locator.user_shard(user).is_some()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_locator_character_connected(
    locator: &mut EntityLocator,
    id: u32,
    shard: u32,
    name: Bytes,
    name_key: Bytes,
    previous: &mut u32,
) -> bool {
    write_value(
        locator.connect_character(id, shard, unsafe { name.as_slice() }, unsafe {
            name_key.as_slice()
        }),
        previous,
    )
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_character_disconnected(
    locator: &mut EntityLocator,
    id: u32,
    shard: u32,
    ignore_stale: bool,
    current: &mut u32,
) -> DisconnectStatus {
    disconnect_status(
        locator.disconnect_character(id, shard, ignore_stale),
        current,
    )
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_character_shard(
    locator: &EntityLocator,
    id: u32,
    shard: &mut u32,
) -> bool {
    write_value(locator.character_shard(id), shard)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_locator_name_shard(
    locator: &EntityLocator,
    name_key: Bytes,
    shard: &mut u32,
) -> bool {
    write_value(locator.name_shard(unsafe { name_key.as_slice() }), shard)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_locator_rename_character(
    locator: &mut EntityLocator,
    id: u32,
    name: Bytes,
    name_key: Bytes,
) {
    locator.rename_character(id, unsafe { name.as_slice() }, unsafe {
        name_key.as_slice()
    });
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_counts(locator: &EntityLocator, counts: &mut Counts) {
    *counts = Counts {
        clients: locator.clients().len(),
        users: locator.users().len(),
        characters: locator.characters().len(),
    };
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_list_clients(
    locator: &EntityLocator,
    context: *mut c_void,
    sink: ShardSink,
) {
    for (client, shard) in locator.clients() {
        sink(context, client, shard);
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_list_users(
    locator: &EntityLocator,
    context: *mut c_void,
    sink: ShardSink,
) {
    for (user, shard) in locator.users() {
        sink(context, user, shard);
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_locator_list_characters(
    locator: &EntityLocator,
    context: *mut c_void,
    sink: CharacterSink,
) {
    for (id, shard, name) in locator.characters() {
        sink(context, id, shard, Bytes::from(name));
    }
}
