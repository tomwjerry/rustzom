// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::names::{
    Assignment, CharacterSlot, GuildRegistration, NameEntry, NameRegistry, ResultCode,
};
use nel::{Bytes, TextSink, emit_text};
use std::{ffi::c_void, time::Instant};

#[repr(u32)]
enum AssignmentStatus {
    Rejected = 0,
    Unchanged = 1,
    Changed = 2,
}

type NameSink = extern "C" fn(*mut c_void, u32, u32, Bytes, Bytes);
type ReleasedSink = extern "C" fn(*mut c_void, u32);

#[repr(C)]
struct NameCounts {
    characters: usize,
    accounts: usize,
    guilds: usize,
    reserved: usize,
    forbidden: usize,
}

fn emit_name(sink: NameSink, context: *mut c_void, entry: NameEntry<'_>) {
    sink(
        context,
        entry.id,
        entry.home,
        entry.name.into(),
        entry.account.into(),
    );
}

// Each CharacterSynchronisation module owns one handle. NeL serializes calls
// to the module and callbacks copy their borrowed bytes before returning.
#[unsafe(no_mangle)]
extern "C" fn su_names_new() -> *mut NameRegistry {
    Box::into_raw(Box::new(NameRegistry::default()))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_load_account(registry: &mut NameRegistry, id: u32, name: Bytes) {
    registry.load_account(id, unsafe { name.as_slice() });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_load_legacy(
    registry: &mut NameRegistry,
    name: Bytes,
    id: u32,
    home: u32,
) -> bool {
    registry.load_legacy_character(unsafe { name.as_slice() }, id, home, Instant::now())
}

#[unsafe(no_mangle)]
extern "C" fn su_names_character(
    registry: &NameRegistry,
    id: u32,
    context: *mut c_void,
    sink: NameSink,
) -> bool {
    if let Some(entry) = registry.character_entry(id) {
        emit_name(sink, context, entry);
        true
    } else {
        false
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_names_visit_characters(
    registry: &NameRegistry,
    invalid_only: bool,
    context: *mut c_void,
    sink: NameSink,
) {
    if invalid_only {
        for entry in registry.invalid_entries(Instant::now()) {
            emit_name(sink, context, entry);
        }
    } else {
        for entry in registry.character_entries() {
            emit_name(sink, context, entry);
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_names_start_snapshot(registry: &mut NameRegistry, client: u32) {
    registry.start_snapshot(client);
}

#[unsafe(no_mangle)]
extern "C" fn su_names_cancel_snapshot(registry: &mut NameRegistry, client: u32) {
    registry.cancel_snapshot(client);
}

#[unsafe(no_mangle)]
extern "C" fn su_names_has_snapshots(registry: &NameRegistry) -> bool {
    registry.has_pending_snapshots()
}

#[unsafe(no_mangle)]
extern "C" fn su_names_snapshot_page(
    registry: &mut NameRegistry,
    client: u32,
    first: &mut bool,
    last: &mut bool,
    context: *mut c_void,
    sink: NameSink,
) -> bool {
    let Some(page) = registry.next_snapshot_page(client) else {
        return false;
    };
    *first = page.first;
    *last = page.last;
    for entry in page.entries {
        emit_name(sink, context, entry);
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn su_names_take_changes(
    registry: &mut NameRegistry,
    context: *mut c_void,
    release: ReleasedSink,
    change: NameSink,
) {
    let (released, changed) = registry.take_changes();
    for id in released {
        release(context, id);
    }
    for entry in changed {
        emit_name(change, context, entry);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_free(registry: *mut NameRegistry) {
    unsafe { drop(Box::from_raw(registry)) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_load(
    registry: &mut NameRegistry,
    name: Bytes,
    id: u32,
    home: u32,
) -> bool {
    registry.load_character(unsafe { name.as_slice() }, id, home)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_check(
    registry: &mut NameRegistry,
    name: Bytes,
    user: u32,
    index: u8,
    home: u32,
    reserve: bool,
) -> u32 {
    registry.check_character(
        unsafe { name.as_slice() },
        CharacterSlot { user, index },
        home,
        Instant::now(),
        reserve,
    ) as u32
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_assign(
    registry: &mut NameRegistry,
    name: Bytes,
    id: u32,
    home: u32,
    force: bool,
) -> AssignmentStatus {
    let name = unsafe { name.as_slice() };
    if !force
        && registry.check_character(name, id.into(), home, Instant::now(), false) != ResultCode::Ok
    {
        return AssignmentStatus::Rejected;
    }
    match registry.assign(name, id, home) {
        Assignment::Unchanged => AssignmentStatus::Unchanged,
        Assignment::Changed { .. } => AssignmentStatus::Changed,
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_names_release(registry: &mut NameRegistry, id: u32) -> bool {
    registry.release(id)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_lookup(
    registry: &NameRegistry,
    name: Bytes,
    has_home: bool,
    home: u32,
) -> u32 {
    registry
        .lookup(unsafe { name.as_slice() }, has_home.then_some(home))
        .unwrap_or(0)
}

#[unsafe(no_mangle)]
extern "C" fn su_names_default(
    registry: &NameRegistry,
    id: u32,
    home: u32,
    context: *mut c_void,
    output: TextSink,
) {
    if let Some(name) = registry.default_character(id, home, Instant::now()) {
        emit_text(output, context, &name);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_forbid(registry: &mut NameRegistry, pattern: Bytes) {
    registry.forbid(unsafe { pattern.as_slice() });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_reserve_for_user(
    registry: &mut NameRegistry,
    name: Bytes,
    user: u32,
) {
    registry.reserve_for_user(unsafe { name.as_slice() }, user);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_check_guild(registry: &NameRegistry, name: Bytes, id: u32) -> u32 {
    registry.check_guild(unsafe { name.as_slice() }, id, Instant::now()) as u32
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_names_register_guild(
    registry: &mut NameRegistry,
    name: Bytes,
    shard: u32,
    id: u32,
) -> GuildRegistration {
    registry.register_guild(unsafe { name.as_slice() }, shard, id, Instant::now())
}

#[unsafe(no_mangle)]
extern "C" fn su_names_guild(
    registry: &NameRegistry,
    id: u32,
    context: *mut c_void,
    output: TextSink,
) {
    emit_text(output, context, registry.guild_name(id));
}

#[unsafe(no_mangle)]
extern "C" fn su_names_release_guild(registry: &mut NameRegistry, shard: u32, id: u32) -> bool {
    registry.release_guild(shard, id)
}

#[unsafe(no_mangle)]
extern "C" fn su_names_release_shard(registry: &mut NameRegistry, shard: u32) -> usize {
    registry.release_shard(shard)
}

#[unsafe(no_mangle)]
extern "C" fn su_names_guild_file(registry: &NameRegistry, context: *mut c_void, output: TextSink) {
    emit_text(output, context, registry.guild_file().as_bytes());
}

#[unsafe(no_mangle)]
extern "C" fn su_names_counts(registry: &NameRegistry, counts: &mut NameCounts) {
    let [guilds, reserved, forbidden] = registry.counts();
    *counts = NameCounts {
        characters: registry.character_entries().len(),
        accounts: registry.account_count(),
        guilds,
        reserved,
        forbidden,
    };
}
