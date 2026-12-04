// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::{
    Bytes, TextSink, emit_text,
    naming::{Change, Client},
    wire::{
        StreamFormat,
        naming::{self, Address},
    },
};
use std::{
    ffi::c_void,
    slice,
    sync::{LazyLock, Mutex, MutexGuard},
};

static CLIENT: LazyLock<Mutex<Client>> = LazyLock::new(|| Mutex::new(Client::default()));

fn client() -> MutexGuard<'static, Client> {
    CLIENT.lock().expect("Naming Service client mutex")
}

fn format(text_mode: bool) -> StreamFormat {
    if text_mode {
        StreamFormat::Text
    } else {
        StreamFormat::Binary
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_naming_registration(
    name: Bytes,
    addresses: *const Address,
    count: usize,
    id: u16,
    resend: bool,
    text_mode: bool,
    context: *mut c_void,
    sink: TextSink,
) -> bool {
    let name = unsafe { name.as_slice() };
    let addresses = if count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(addresses, count) }
    };
    let Ok(payload) = naming::registration_payload(name, addresses, id, format(text_mode)) else {
        return false;
    };
    if !resend && !client().register(name, id) {
        return false;
    }
    emit_text(sink, context, &payload);
    true
}

#[unsafe(no_mangle)]
extern "C" fn nel_naming_service_id(
    id: u16,
    text_mode: bool,
    context: *mut c_void,
    sink: TextSink,
) {
    emit_text(
        sink,
        context,
        &naming::service_id_payload(id, format(text_mode)),
    );
}

#[unsafe(no_mangle)]
extern "C" fn nel_naming_query_port() -> bool {
    client().query_port()
}

#[unsafe(no_mangle)]
extern "C" fn nel_naming_cancel_request() {
    client().cancel_request();
}

#[repr(u8)]
enum ReplyStatus {
    Pending,
    Accepted,
    Denied,
}

#[unsafe(no_mangle)]
extern "C" fn nel_naming_take_reply(
    result: &mut u16,
    context: *mut c_void,
    reason_sink: TextSink,
) -> ReplyStatus {
    let reply = client().take_reply();
    match reply {
        None => ReplyStatus::Pending,
        Some(Ok(value)) => {
            *result = value;
            ReplyStatus::Accepted
        }
        Some(Err(reason)) => {
            emit_text(reason_sink, context, &reason);
            ReplyStatus::Denied
        }
    }
}

#[repr(u8)]
enum PeerAction {
    Added,
    Updated,
    Removed,
    RemovedOwnService,
}

type PeerSink = extern "C" fn(*mut c_void, PeerAction, u16, Bytes, *const Address, usize);
type AddressSink = extern "C" fn(*mut c_void, *const Address, usize);

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_naming_receive(
    operation: Bytes,
    payload: Bytes,
    text_mode: bool,
    assigned_id: &mut u16,
    context: *mut c_void,
    peer_sink: PeerSink,
    error_context: *mut c_void,
    error_sink: TextSink,
) -> bool {
    let operation = unsafe { operation.as_slice() };
    let payload = unsafe { payload.as_slice() };
    let result = naming::decode(operation, payload, format(text_mode))
        .and_then(|message| client().receive(message));
    let received = match result {
        Ok(received) => received,
        Err(error) => {
            emit_text(error_sink, error_context, error.to_string().as_bytes());
            return false;
        }
    };
    *assigned_id = received.assigned_id;
    // Rust finishes the registry update before calling back into NeL.
    for change in received.changes {
        let (action, service) = match change {
            Change::Added(service) => (PeerAction::Added, service),
            Change::Updated(service) => (PeerAction::Updated, service),
            Change::Removed {
                service,
                own_service: false,
            } => (PeerAction::Removed, service),
            Change::Removed {
                service,
                own_service: true,
            } => (PeerAction::RemovedOwnService, service),
        };
        peer_sink(
            context,
            action,
            service.id,
            service.name.as_slice().into(),
            service.addresses.as_ptr(),
            service.addresses.len(),
        );
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_naming_lookup(name: Bytes, context: *mut c_void, sink: AddressSink) {
    let addresses = client().lookup(unsafe { name.as_slice() });
    sink(context, addresses.as_ptr(), addresses.len());
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_naming_lookup_id(id: u16, address: *mut Address) -> bool {
    let Some(found) = client().lookup_id(id) else {
        return false;
    };
    unsafe { address.write(found) };
    true
}

#[unsafe(no_mangle)]
extern "C" fn nel_naming_forget_address(address: Address, id: &mut u16) -> bool {
    let Some(found) = client().forget_address(address) else {
        return false;
    };
    *id = found;
    true
}

#[unsafe(no_mangle)]
extern "C" fn nel_naming_forget_local(id: u16, context: *mut c_void, sink: TextSink) {
    let name = client().forget_local(id);
    if let Some(name) = name {
        emit_text(sink, context, &name);
    }
}

#[unsafe(no_mangle)]
extern "C" fn nel_naming_first_local(id: &mut u16) -> bool {
    let Some(found) = client().first_local() else {
        return false;
    };
    *id = found;
    true
}
