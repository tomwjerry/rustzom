// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::ring_session::{
    self, HostCandidate, RingSessions, StartReply, StartRequest, State, Transition,
};
use nel::Bytes;
use std::{ffi::c_void, slice, time::Instant};

type StartSink = extern "C" fn(*mut c_void, &StartRequest);
type SessionSink = extern "C" fn(*mut c_void, u32);

#[repr(u32)]
enum ReplyStatus {
    Expected,
    Missing,
    WrongServer,
}

// The module thread owns the handle. Callbacks collect data synchronously;
// they must not call into the session manager during a borrow.
#[unsafe(no_mangle)]
extern "C" fn su_rsm_new() -> *mut RingSessions {
    Box::into_raw(Box::new(RingSessions::default()))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_rsm_free(runtime: *mut RingSessions) {
    unsafe { drop(Box::from_raw(runtime)) };
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_transition(state: u32, event: u32) -> u32 {
    State::from_wire(state)
        .zip(Transition::from_wire(event))
        .and_then(|(state, event)| state.transition(event))
        .map_or(0, |next| next as u32)
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_hosted_type(kind: u32) -> bool {
    ring_session::supports_session_type(kind)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_rsm_valid_language(language: Bytes) -> bool {
    ring_session::valid_language(unsafe { language.as_slice() })
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_final_duration(start: u32, now: u32) -> u32 {
    ring_session::final_duration(start, now)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn su_rsm_choose_host(
    hosts: *const HostCandidate,
    len: usize,
    server: &mut u32,
) -> bool {
    if len == 0 {
        return false;
    }
    let hosts = unsafe { slice::from_raw_parts(hosts, len) };
    if let Some(selected) = ring_session::choose_host(hosts) {
        *server = selected;
        true
    } else {
        false
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_start(runtime: &mut RingSessions, request: &StartRequest) -> bool {
    runtime.start(*request, Instant::now())
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_is_starting(runtime: &RingSessions, session: u32) -> bool {
    runtime.is_starting(session)
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_owner_starting(runtime: &RingSessions, character: u32, kind: u32) -> bool {
    runtime.owner_starting(character, kind)
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_acknowledge(
    runtime: &mut RingSessions,
    session: u32,
    server: u32,
    request: &mut StartRequest,
) -> ReplyStatus {
    match runtime.acknowledge(session, server) {
        StartReply::Expected(original) => {
            *request = original;
            ReplyStatus::Expected
        }
        StartReply::Missing => ReplyStatus::Missing,
        StartReply::WrongServer => ReplyStatus::WrongServer,
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_detach_web(runtime: &mut RingSessions, socket: usize) {
    runtime.detach_web(socket);
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_server_down(
    runtime: &mut RingSessions,
    server: u32,
    out: *mut c_void,
    sink: StartSink,
) {
    for request in runtime.server_down(server) {
        sink(out, &request);
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_expire(runtime: &mut RingSessions, out: *mut c_void, sink: StartSink) {
    for request in runtime.expire(Instant::now()) {
        sink(out, &request);
    }
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_record_lock(runtime: &mut RingSessions, session: u32, shard: u32) {
    runtime.record_lock(session, shard);
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_needs_recovery(runtime: &RingSessions, session: u32) -> bool {
    runtime.needs_recovery(session)
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_forget_lock(runtime: &mut RingSessions, session: u32) {
    runtime.forget_lock(session);
}

#[unsafe(no_mangle)]
extern "C" fn su_rsm_locked_on_shard(
    runtime: &RingSessions,
    shard: u32,
    out: *mut c_void,
    sink: SessionSink,
) {
    for session in runtime.locked_on_shard(shard) {
        sink(out, session);
    }
}
