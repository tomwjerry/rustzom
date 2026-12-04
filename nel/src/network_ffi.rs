// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::{
    Bytes, TextSink, emit_text,
    wire::{PeerIdentification, StreamFormat, decode_length, encode_length},
};
use std::ffi::c_void;

#[unsafe(no_mangle)]
extern "C" fn nel_encode_frame_length(len: u32) -> u32 {
    u32::from_ne_bytes(encode_length(len))
}

#[unsafe(no_mangle)]
extern "C" fn nel_decode_frame_length(prefix: u32, limit: u32, decoded: &mut u32) -> bool {
    match decode_length(prefix.to_ne_bytes(), limit) {
        Ok(len) => {
            *decoded = len;
            true
        }
        Err(len) => {
            *decoded = len;
            false
        }
    }
}

#[repr(C)]
struct PeerId {
    name: Bytes,
    service_id: u16,
    connection_index: u8,
    external: bool,
}

fn format(text_mode: bool) -> StreamFormat {
    if text_mode {
        StreamFormat::Text
    } else {
        StreamFormat::Binary
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_decode_peer_id(payload: Bytes, text_mode: bool, out: *mut PeerId) -> bool {
    let Ok(peer) = PeerIdentification::decode(unsafe { payload.as_slice() }, format(text_mode))
    else {
        return false;
    };
    // The returned name borrows the payload until the native caller copies it.
    unsafe {
        out.write(PeerId {
            name: peer.service_name.into(),
            service_id: peer.service_id,
            connection_index: peer.connection_index,
            external: peer.external,
        })
    };
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nel_encode_peer_id(
    peer: PeerId,
    text_mode: bool,
    context: *mut c_void,
    sink: TextSink,
) -> bool {
    let peer = PeerIdentification {
        service_name: unsafe { peer.name.as_slice() },
        service_id: peer.service_id,
        connection_index: peer.connection_index,
        external: peer.external,
    };
    let Ok(bytes) = peer.encode(format(text_mode)) else {
        return false;
    };
    emit_text(sink, context, &bytes);
    true
}

const RETRY_INTERVAL_MS: i64 = 5_000;

#[unsafe(no_mangle)]
extern "C" fn nel_retry_due(now: i64, last_retry: &mut i64) -> bool {
    if now < *last_retry {
        // Rebase after the NeL timer wraps or moves backwards.
        *last_retry = now;
    }
    if now.saturating_sub(*last_retry) <= RETRY_INTERVAL_MS {
        return false;
    }
    *last_retry = now;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_follow_the_shared_five_second_interval() {
        let mut last = 0;
        assert!(nel_retry_due(6_000, &mut last));
        assert!(!nel_retry_due(11_000, &mut last));
        assert!(nel_retry_due(11_001, &mut last));
        assert!(!nel_retry_due(11_001, &mut last));
        assert!(!nel_retry_due(1_000, &mut last));
        assert!(nel_retry_due(6_001, &mut last));
    }
}
