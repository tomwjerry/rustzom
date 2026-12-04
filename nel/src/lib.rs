// SPDX-License-Identifier: AGPL-3.0-or-later

mod naming;
pub mod naming_client;
mod naming_ffi;
mod network_ffi;
#[cfg(windows)]
pub mod transport;
#[cfg(windows)]
mod transport_ffi;
pub mod wildcard;
pub mod wire;

use std::{ffi::c_void, slice};

/// A borrowed NeL string, including strings containing non-UTF-8 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    ptr: *const u8,
    len: usize,
}

impl Bytes {
    /// # Safety
    /// The caller must provide a live, initialized, immutable region for the
    /// duration of the borrow. A zero-length region may have a null pointer.
    pub unsafe fn as_slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(self.ptr, self.len) }
        }
    }
}

impl From<&[u8]> for Bytes {
    fn from(text: &[u8]) -> Self {
        Self {
            ptr: text.as_ptr(),
            len: text.len(),
        }
    }
}

pub type TextSink = extern "C" fn(*mut c_void, Bytes);

/// The sink must synchronously copy the bytes if it needs to keep them.
pub fn emit_text(sink: TextSink, context: *mut c_void, text: &[u8]) {
    sink(context, Bytes::from(text));
}
