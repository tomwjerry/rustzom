// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::{
    Bytes,
    transport::{self, Transfer},
};
use std::ffi::c_void;

// NeL owns the sockets and buffers. All operations complete synchronously.

fn socket_result(result: Result<usize, i32>, error: &mut i32) -> usize {
    match result {
        Ok(handle) => handle,
        Err(code) => {
            *error = code;
            usize::MAX
        }
    }
}

fn error_code(result: Result<(), i32>) -> i32 {
    result.err().unwrap_or_default()
}

#[unsafe(no_mangle)]
extern "C" fn nel_socket_open(family: i32, kind: i32, protocol: i32, error: &mut i32) -> usize {
    socket_result(transport::open(family, kind, protocol), error)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_socket_close(handle: usize) {
    unsafe { transport::close(handle) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_socket_connect(handle: usize, address: *const c_void, len: i32) -> i32 {
    error_code(unsafe { transport::connect_address(handle, address.cast(), len) })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_socket_bind(handle: usize, address: *const c_void, len: i32) -> i32 {
    error_code(unsafe { transport::bind_address(handle, address.cast(), len) })
}

#[unsafe(no_mangle)]
extern "C" fn nel_socket_listen(handle: usize, backlog: i32) -> i32 {
    error_code(transport::listen_on(handle, backlog))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_socket_accept(
    handle: usize,
    address: *mut c_void,
    len: &mut i32,
    error: &mut i32,
) -> usize {
    socket_result(
        unsafe { transport::accept_peer(handle, address.cast(), len) },
        error,
    )
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_socket_read(
    handle: usize,
    data: *mut u8,
    len: u32,
    nonblocking: bool,
    result: &mut Transfer,
) {
    *result = unsafe { transport::read(handle, data, len, nonblocking) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_socket_write(handle: usize, data: Bytes, result: &mut Transfer) {
    *result = transport::write(handle, unsafe { data.as_slice() });
}
