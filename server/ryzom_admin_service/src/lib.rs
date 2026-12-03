// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on ryzom_admin_service.cpp and as_module.cpp.
// Copyright (C) 2010 Winch Gate Property Limited.
// Copyright (C) 2014 Jan BOON (Kaetemi) <jan.boon@kaetemi.be>

mod graph;
mod state;

// Expose the executor ABI in the same static library used by the NeL launcher.
pub use admin_executor_service as executor;

use graph::{GraphPoint, Graphs};
use nel::{Bytes, TextSink, emit_text};
use state::{Autostart, Coordinator, ServiceStatus};
use std::{ffi::c_void, fs, io, path::PathBuf, slice};

struct Admin {
    coordinator: Coordinator,
    orders_file: PathBuf,
    graphs: Graphs,
}

#[repr(C)]
struct NameArg {
    value: Bytes,
    present: bool,
}

#[repr(C)]
struct StatusRow {
    shard: Bytes,
    alias: Bytes,
    row: Bytes,
}

#[repr(C)]
struct Route {
    peer: usize,
    id: u32,
}

type OrderSink = extern "C" fn(*mut c_void, Bytes, bool);
type IdSink = extern "C" fn(*mut c_void, u32);

fn service_names<'a>(
    suffix: Option<&[u8]>,
    full: Option<&[u8]>,
    short: Option<&'a [u8]>,
) -> (Vec<u8>, &'a [u8]) {
    let long = match (full, suffix) {
        (Some(name), _) => name.to_vec(),
        (None, Some(suffix)) => [b"ryzom_admin_service_", suffix].concat(),
        (None, None) => b"ryzom_admin_service".to_vec(),
    };
    (long, short.unwrap_or(b"RAS"))
}

// The C++ adapter owns each Admin handle exclusively on NeL's service thread.
// Inputs stay alive for each call. Output callbacks only copy values, so they
// cannot re-enter these functions while Rust holds a borrow of the state.

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_service_names(
    suffix: NameArg,
    full: NameArg,
    short: NameArg,
    sink: TextSink,
    long_out: *mut c_void,
    short_out: *mut c_void,
) {
    let (long, short_name) = service_names(
        suffix.present.then(|| unsafe { suffix.value.as_slice() }),
        full.present.then(|| unsafe { full.value.as_slice() }),
        short.present.then(|| unsafe { short.value.as_slice() }),
    );
    emit_text(sink, long_out, &long);
    emit_text(sink, short_out, short_name);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_new(save_dir: Bytes, graphs_dir: Bytes, log: TextSink) -> *mut Admin {
    let orders_file =
        PathBuf::from(String::from_utf8_lossy(unsafe { save_dir.as_slice() }).as_ref())
            .join("as_state.txt");
    let graphs_dir =
        PathBuf::from(String::from_utf8_lossy(unsafe { graphs_dir.as_slice() }).as_ref());
    let mut coordinator = Coordinator::default();
    match fs::read(&orders_file) {
        Ok(data) => coordinator.load_orders(&data),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => warn(log, "read shard orders", &error),
    }
    Box::into_raw(Box::new(Admin {
        coordinator,
        orders_file,
        graphs: Graphs::new(graphs_dir),
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_free(admin: *mut Admin) {
    if !admin.is_null() {
        drop(unsafe { Box::from_raw(admin) });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_save(admin: &mut Admin, log: TextSink) {
    if let Err(error) = admin.coordinator.save_orders(&admin.orders_file) {
        warn(log, "save shard orders", &error);
    }
    if let Err(error) = admin.graphs.save_one() {
        warn(log, "save graph", &error);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_orders(admin: &Admin, sink: OrderSink, context: *mut c_void) {
    for (shard, order) in admin.coordinator.orders() {
        sink(context, Bytes::from(shard), order == Autostart::On);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_web_orders(admin: &Admin, sink: TextSink, context: *mut c_void) {
    for (shard, mode) in admin.coordinator.orders() {
        let line = [
            b"ShardName=",
            shard,
            b"\tOrders=",
            mode.persisted().as_bytes(),
        ]
        .concat();
        emit_text(sink, context, &line);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_knows_shard(admin: &Admin, shard: Bytes) -> bool {
    admin.coordinator.knows_shard(unsafe { shard.as_slice() })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_set_order(admin: &mut Admin, shard: Bytes, enabled: bool) -> bool {
    let mode = if enabled {
        Autostart::On
    } else {
        Autostart::Off
    };
    admin
        .coordinator
        .set_order(unsafe { shard.as_slice() }, mode)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_report(
    admin: &mut Admin,
    peer: usize,
    now: u32,
    rows: *const StatusRow,
    count: usize,
) {
    let owned = unsafe { ffi_slice(rows, count) }
        .iter()
        .map(|row| ServiceStatus {
            shard: unsafe { row.shard.as_slice() }.to_vec(),
            alias: unsafe { row.alias.as_slice() }.to_vec(),
            row: unsafe { row.row.as_slice() }.to_vec(),
        })
        .collect();
    admin.coordinator.report(peer, now, owned);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_status(
    admin: &Admin,
    peer: usize,
    now: u32,
    sink: TextSink,
    context: *mut c_void,
) {
    for row in admin.coordinator.status_rows(peer, now) {
        emit_text(sink, context, &row);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_route(admin: &mut Admin, alias: Bytes, now: u32) -> Route {
    match admin.coordinator.route(unsafe { alias.as_slice() }, now) {
        Some((id, peer)) => Route { peer, id },
        None => Route { peer: 0, id: 0 },
    }
}

#[unsafe(no_mangle)]
extern "C" fn ras_complete(admin: &mut Admin, id: u32, peer: usize) -> bool {
    admin.coordinator.complete(id, peer)
}

#[unsafe(no_mangle)]
extern "C" fn ras_cancel(admin: &mut Admin, id: u32) {
    admin.coordinator.cancel(id);
}

#[unsafe(no_mangle)]
extern "C" fn ras_expire(admin: &mut Admin, now: u32, id: &mut u32) -> bool {
    if let Some(expired) = admin.coordinator.expire_one(now) {
        *id = expired;
        true
    } else {
        false
    }
}

#[unsafe(no_mangle)]
extern "C" fn ras_disconnect(admin: &mut Admin, peer: usize, sink: IdSink, context: *mut c_void) {
    for id in admin.coordinator.disconnect(peer) {
        sink(context, id);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_graph_key_valid(key: Bytes) -> bool {
    std::str::from_utf8(unsafe { key.as_slice() }).is_ok_and(graph::valid_file_key)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_graph_update(
    admin: &mut Admin,
    key: Bytes,
    date: u32,
    data: *const GraphPoint,
    count: usize,
    log: TextSink,
) {
    if let Ok(key) = std::str::from_utf8(unsafe { key.as_slice() })
        && let Err(error) = admin
            .graphs
            .update(key, date, unsafe { ffi_slice(data, count) })
    {
        warn(log, "update graph", &error);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_graph_info(admin: &Admin, key: Bytes, sink: TextSink, ctx: *mut c_void) {
    if let Ok(key) = std::str::from_utf8(unsafe { key.as_slice() }) {
        for row in admin.graphs.info(key) {
            emit_text(sink, ctx, row.as_bytes());
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ras_graph_query(
    admin: &Admin,
    key: Bytes,
    start: u32,
    end: u32,
    step: u32,
    sink: TextSink,
    ctx: *mut c_void,
) {
    if let Ok(key) = std::str::from_utf8(unsafe { key.as_slice() }) {
        for row in admin.graphs.query(key, start, end, step) {
            emit_text(sink, ctx, row.as_bytes());
        }
    }
}

unsafe fn ffi_slice<'a, T>(ptr: *const T, count: usize) -> &'a [T] {
    if count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ptr, count) }
    }
}

fn warn(log: TextSink, operation: &str, error: &io::Error) {
    emit_text(
        log,
        std::ptr::null_mut(),
        format!("{operation}: {error}").as_bytes(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_name_precedence_matches_the_original() {
        assert_eq!(
            service_names(None, None, None),
            (b"ryzom_admin_service".to_vec(), b"RAS".as_slice())
        );
        assert_eq!(
            service_names(Some(b"west"), None, None).0,
            b"ryzom_admin_service_west"
        );
        assert_eq!(
            service_names(Some(b"west"), Some(b"override"), Some(b"AES")),
            (b"override".to_vec(), b"AES".as_slice())
        );
        assert!(service_names(None, Some(b""), Some(b"")).0.is_empty());
    }
}
