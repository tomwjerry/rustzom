// SPDX-License-Identifier: AGPL-3.0-or-later

mod access;
mod chat;
mod entity_locator;
mod entity_locator_ffi;
mod mysql;
mod names;
mod names_ffi;
mod ring_session;
mod ring_session_ffi;

use access::{Mainland, PermissionRow};
use chat::ChatRoutes;
use nel::{Bytes, TextSink, emit_text};
use std::{ffi::c_void, slice};

#[unsafe(no_mangle)]
extern "C" fn su_applies_to_all(shard: i32) -> bool {
    access::applies_to_all(shard)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_required_privilege(level: Bytes) -> u32 {
    access::required_privilege(unsafe { level.as_slice() })
}

// Each incoming array and all borrowed string fields stay live for the call.
// The C++ adapter may pass a null pointer for an empty array.
#[unsafe(no_mangle)]
unsafe extern "C" fn su_shard_privileges(
    rows: *const PermissionRow,
    len: usize,
    shard: u32,
) -> u32 {
    let rows = if len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(rows, len) }
    };
    access::shard_privileges(
        shard,
        rows.iter()
            .map(|row| (row.shard, unsafe { row.privileges.as_slice() })),
    )
}

#[unsafe(no_mangle)]
extern "C" fn su_privilege_names(mask: u32, context: *mut c_void, output: TextSink) {
    for name in access::privilege_names(mask) {
        emit_text(output, context, name);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_choose_mainland(
    candidates: *const Mainland,
    len: usize,
    forced: u32,
    last_played: u32,
    reason: &mut u32,
) -> usize {
    let candidates = if len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(candidates, len) }
    };
    let (index, choice) = access::choose_mainland(candidates, forced, last_played);
    *reason = choice as u32;
    index
}

// C++ owns one Rust handle per module and releases it after its final call.
#[unsafe(no_mangle)]
extern "C" fn su_chat_new() -> *mut ChatRoutes {
    Box::into_raw(Box::new(ChatRoutes::default()))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_chat_free(routes: *mut ChatRoutes) {
    unsafe { drop(Box::from_raw(routes)) };
}

#[unsafe(no_mangle)]
extern "C" fn su_chat_register(
    routes: &mut ChatRoutes,
    shard: u32,
    client: u32,
    existing: &mut u32,
) -> bool {
    match routes.register(shard, client) {
        Ok(()) => true,
        Err(owner) => {
            *existing = owner;
            false
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_chat_disconnect(routes: &mut ChatRoutes, client: u32) {
    routes.disconnect(client);
}

#[unsafe(no_mangle)]
extern "C" fn su_chat_route(
    routes: &ChatRoutes,
    has_locator: bool,
    shard: u32,
    client: &mut u32,
) -> u32 {
    match routes.route(has_locator.then_some(shard)) {
        Ok(destination) => {
            *client = destination;
            0
        }
        Err(error) => error as u32,
    }
}
