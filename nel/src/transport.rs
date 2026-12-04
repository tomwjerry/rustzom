// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's sock.cpp and listen_sock.cpp, copyright (C) 2010 Winch Gate Property Limited.

//! Windows socket operations used by the NeL callback adapters.

use windows_sys::Win32::Networking::WinSock::{
    INVALID_SOCKET, SOCKADDR, SOCKET, SOCKET_ERROR, WSAEINVAL, WSAEWOULDBLOCK, WSAGetLastError,
    accept, bind, closesocket, connect, listen, recv, send, socket,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Status {
    Ok,
    WouldBlock,
    Closed,
    Error,
}

#[derive(Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Transfer {
    pub status: Status,
    pub bytes: u32,
    pub error: i32,
}

impl Transfer {
    fn new(status: Status, bytes: u32, error: i32) -> Self {
        Self {
            status,
            bytes,
            error,
        }
    }

    fn failed(bytes: u32) -> Self {
        let error = last_error();
        let status = if error == WSAEWOULDBLOCK {
            Status::WouldBlock
        } else {
            Status::Error
        };
        Self::new(status, bytes, error)
    }
}

fn last_error() -> i32 {
    // WinSock errors are thread-local. Read them immediately after failure.
    unsafe { WSAGetLastError() }
}

fn check(result: i32) -> Result<(), i32> {
    if result == SOCKET_ERROR {
        Err(last_error())
    } else {
        Ok(())
    }
}

/// Open a socket. The caller owns the returned descriptor.
pub fn open(family: i32, kind: i32, protocol: i32) -> Result<SOCKET, i32> {
    let handle = unsafe { socket(family, kind, protocol) };
    if handle == INVALID_SOCKET {
        Err(last_error())
    } else {
        Ok(handle)
    }
}

/// Close the descriptor. NeL can use this to unblock an accept on its listener thread.
///
/// # Safety
/// The caller owns the descriptor and must relinquish it before calling.
pub unsafe fn close(handle: SOCKET) {
    unsafe { closesocket(handle) };
}

/// # Safety
/// The caller supplies a readable platform socket address of the indicated size.
pub unsafe fn bind_address(handle: SOCKET, address: *const SOCKADDR, len: i32) -> Result<(), i32> {
    check(unsafe { bind(handle, address, len) })
}

/// # Safety
/// The caller supplies a readable platform socket address of the indicated size.
pub unsafe fn connect_address(
    handle: SOCKET,
    address: *const SOCKADDR,
    len: i32,
) -> Result<(), i32> {
    check(unsafe { connect(handle, address, len) })
}

pub fn listen_on(handle: SOCKET, backlog: i32) -> Result<(), i32> {
    check(unsafe { listen(handle, backlog) })
}

/// Accept one peer. The caller owns the returned descriptor.
///
/// # Safety
/// The address buffer must be valid for writes of at least the input size in len.
pub unsafe fn accept_peer(
    handle: SOCKET,
    address: *mut SOCKADDR,
    len: &mut i32,
) -> Result<SOCKET, i32> {
    let peer = unsafe { accept(handle, address, len) };
    if peer == INVALID_SOCKET {
        Err(last_error())
    } else {
        Ok(peer)
    }
}

/// Write once, reporting partial writes and backpressure to the caller.
pub fn write(handle: SOCKET, data: &[u8]) -> Transfer {
    let Ok(len) = i32::try_from(data.len()) else {
        return Transfer::new(Status::Error, 0, WSAEINVAL);
    };
    let sent = unsafe { send(handle, data.as_ptr(), len, 0) };
    if sent == SOCKET_ERROR {
        Transfer::failed(0)
    } else {
        Transfer::new(Status::Ok, sent as u32, 0)
    }
}

/// Read a chunk in nonblocking mode or fill the buffer in blocking mode.
/// EOF and errors include any bytes already read.
///
/// # Safety
/// The caller supplies a writable, exclusive buffer of the indicated size.
pub unsafe fn read(handle: SOCKET, data: *mut u8, len: u32, nonblocking: bool) -> Transfer {
    if len > i32::MAX as u32 {
        return Transfer::new(Status::Error, 0, WSAEINVAL);
    }
    if len == 0 && !nonblocking {
        return Transfer::new(Status::Ok, 0, 0);
    }
    let mut total = 0;
    loop {
        let count = unsafe { recv(handle, data.add(total as usize), (len - total) as i32, 0) };
        match count {
            SOCKET_ERROR => return Transfer::failed(total),
            0 => return Transfer::new(Status::Closed, total, 0),
            _ => total += count as u32,
        }
        if nonblocking || total == len {
            return Transfer::new(Status::Ok, total, 0);
        }
    }
}
