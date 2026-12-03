// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on aes_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

mod state;
mod supervision;

use nel::{Bytes, TextSink, emit_text};
use state::{ExecutorState, Order};
use std::{ffi::c_void, path::PathBuf};
use supervision::{Counters, Decision, Observation, Supervisor};

type OrderSink = extern "C" fn(*mut c_void, Bytes, bool);
type ShutdownSink = extern "C" fn(*mut c_void, Bytes, u32);

// Each handle is owned by a single NeL module or service entry. Inputs are
// borrowed during the call, and output sinks only copy data into native storage.

#[unsafe(no_mangle)]
extern "C" fn aes_supervisor_new() -> *mut Supervisor {
    Box::into_raw(Box::new(Supervisor::default()))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn aes_supervisor_free(supervisor: *mut Supervisor) {
    if !supervisor.is_null() {
        drop(unsafe { Box::from_raw(supervisor) });
    }
}

#[unsafe(no_mangle)]
extern "C" fn aes_observe(supervisor: &mut Supervisor, input: &Observation, output: &mut Decision) {
    *output = supervisor.observe(*input);
}

#[unsafe(no_mangle)]
extern "C" fn aes_counters(supervisor: &Supervisor, output: &mut Counters) {
    *output = supervisor.counters();
}

#[unsafe(no_mangle)]
extern "C" fn aes_roll_counter(supervisor: &mut Supervisor) {
    supervisor.roll_counter();
}

#[unsafe(no_mangle)]
extern "C" fn aes_reset_counter(supervisor: &mut Supervisor) {
    supervisor.reset_counter();
}

#[unsafe(no_mangle)]
extern "C" fn aes_reset_backoff(supervisor: &mut Supervisor) {
    supervisor.reset_backoff();
}

#[unsafe(no_mangle)]
unsafe extern "C" fn aes_state_open(save_dir: Bytes, warn: TextSink) -> *mut ExecutorState {
    let path = PathBuf::from(String::from_utf8_lossy(unsafe { save_dir.as_slice() }).as_ref())
        .join("aes_state.txt");
    let mut state = ExecutorState::new(path);
    if let Err(error) = state.load() {
        emit_text(
            warn,
            std::ptr::null_mut(),
            format!("read aes_state.txt: {error}").as_bytes(),
        );
    }
    Box::into_raw(Box::new(state))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn aes_state_free(state: *mut ExecutorState) {
    if !state.is_null() {
        drop(unsafe { Box::from_raw(state) });
    }
}

#[unsafe(no_mangle)]
extern "C" fn aes_state_save(state: &mut ExecutorState, warn: TextSink) {
    if let Err(error) = state.save() {
        emit_text(
            warn,
            std::ptr::null_mut(),
            format!("save aes_state.txt: {error}").as_bytes(),
        );
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn aes_order(state: &ExecutorState, shard: bool, name: Bytes) -> u8 {
    match state.get(shard, unsafe { name.as_slice() }) {
        None => 0,
        Some(Order::Off) => 1,
        Some(Order::On) => 2,
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn aes_set_order(
    state: &mut ExecutorState,
    shard: bool,
    name: Bytes,
    enabled: bool,
) {
    state.set(
        shard,
        unsafe { name.as_slice() },
        Order::from_enabled(enabled),
    );
}

#[unsafe(no_mangle)]
unsafe extern "C" fn aes_remove_service_order(state: &mut ExecutorState, name: Bytes) {
    state.remove_service(unsafe { name.as_slice() });
}

#[unsafe(no_mangle)]
extern "C" fn aes_orders(state: &ExecutorState, shard: bool, sink: OrderSink, ctx: *mut c_void) {
    for (name, order) in state.orders(shard) {
        sink(ctx, Bytes::from(name), order == Order::On);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn aes_schedule_shutdown(
    state: &mut ExecutorState,
    shard: Bytes,
    now: u32,
    delay: u32,
) {
    state.shutdown(unsafe { shard.as_slice() }, now, delay);
}

#[unsafe(no_mangle)]
extern "C" fn aes_shutdown_actions(
    state: &mut ExecutorState,
    now: u32,
    sink: ShutdownSink,
    ctx: *mut c_void,
) {
    for action in state.shutdown_actions(now) {
        sink(ctx, Bytes::from(action.shard.as_slice()), action.time_left);
    }
}
