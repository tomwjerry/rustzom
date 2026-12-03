// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::names::{Assignment, CharacterSlot, GuildRegistration, NameRegistry, ResultCode};
use nel::{Bytes, TextSink, emit_text};
use std::{ffi::c_void, time::Instant};

#[repr(u32)]
enum AssignmentStatus {
    Rejected = 0,
    Unchanged = 1,
    Changed = 2,
    Displaced = 3,
}

// Each CharacterSynchronisation module owns one handle. NeL serializes calls
// to the module and callbacks copy their borrowed bytes before returning.
#[unsafe(no_mangle)]
extern "C" fn su_names_new() -> *mut NameRegistry {
    Box::into_raw(Box::new(NameRegistry::default()))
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
    displaced: &mut u32,
) -> AssignmentStatus {
    let name = unsafe { name.as_slice() };
    if !force
        && registry.check_character(name, id.into(), home, Instant::now(), false) != ResultCode::Ok
    {
        return AssignmentStatus::Rejected;
    }
    match registry.assign(name, id, home) {
        Assignment::Unchanged => AssignmentStatus::Unchanged,
        Assignment::Changed { displaced: None } => AssignmentStatus::Changed,
        Assignment::Changed {
            displaced: Some(id),
        } => {
            *displaced = id;
            AssignmentStatus::Displaced
        }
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
extern "C" fn su_names_counts(
    registry: &NameRegistry,
    guilds: &mut usize,
    reserved: &mut usize,
    forbidden: &mut usize,
) {
    [*guilds, *reserved, *forbidden] = registry.counts();
}
