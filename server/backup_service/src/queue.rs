// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on backup_file_access.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use crate::storage::Status;
use nel::{Bytes, TextSink, emit_text, wire::BinaryWriter};
use std::{collections::VecDeque, ffi::c_void, io, ptr};

struct Queue<T> {
    pending: VecDeque<T>,
    active: Option<T>,
    stalled: bool,
    reason: Vec<u8>,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            pending: VecDeque::new(),
            active: None,
            stalled: false,
            reason: Vec::new(),
        }
    }
}

impl<T> Queue<T> {
    fn ready(&self) -> bool {
        !self.stalled && self.active.is_none() && !self.pending.is_empty()
    }

    fn begin(&mut self) -> Option<&T> {
        if !self.ready() {
            return None;
        }
        self.active = self.pending.pop_front();
        self.active.as_ref()
    }

    fn finish(&mut self, status: Status, reason: &[u8]) -> bool {
        let Some(active) = self.active.take() else {
            return false;
        };
        if matches!(status, Status::Retry | Status::Major) {
            self.pending.push_front(active);
        }
        status == Status::Major && self.set_stalled(true, reason)
    }

    fn set_stalled(&mut self, stalled: bool, reason: &[u8]) -> bool {
        if self.stalled == stalled {
            return false;
        }
        self.stalled = stalled;
        self.reason.clear();
        self.reason.extend_from_slice(reason);
        true
    }

    fn notice(&self, recipient: Option<&[u8]>) -> io::Result<Option<Vec<u8>>> {
        if let Some(name) = recipient
            && (!self.stalled || name != b"EGS")
        {
            return Ok(None);
        }
        let mut payload = BinaryWriter::default();
        payload.write_bool(self.stalled);
        payload.write_string(&self.reason)?;
        Ok(Some(payload.into_vec()))
    }

    fn get(&self, index: usize) -> Option<&T> {
        match (&self.active, index) {
            (Some(active), 0) => Some(active),
            (Some(_), index) => self.pending.get(index - 1),
            (None, index) => self.pending.get(index),
        }
    }
}

type Dispose = extern "C" fn(*mut c_void);

struct NativeAccess {
    handle: *mut c_void,
    sync_peer: *const c_void,
    dispose: Dispose,
}

impl Drop for NativeAccess {
    fn drop(&mut self) {
        (self.dispose)(self.handle);
    }
}

type NativeQueue = Queue<NativeAccess>;

// The NeL service thread owns the handle. Native execution and message
// dispatch happen outside of these calls, so they may enqueue more work.
// The supplied deleter and notice sink must not re-enter the queue.
#[unsafe(no_mangle)]
extern "C" fn bs_queue_new() -> *mut NativeQueue {
    Box::into_raw(Box::new(NativeQueue::default()))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bs_queue_free(queue: *mut NativeQueue) {
    if !queue.is_null() {
        unsafe { drop(Box::from_raw(queue)) };
    }
}

#[unsafe(no_mangle)]
extern "C" fn bs_queue_push(
    queue: &mut NativeQueue,
    handle: *mut c_void,
    sync_peer: *const c_void,
    dispose: Dispose,
) {
    queue.pending.push_back(NativeAccess {
        handle,
        sync_peer,
        dispose,
    });
}

#[unsafe(no_mangle)]
extern "C" fn bs_queue_begin(queue: &mut NativeQueue) -> *mut c_void {
    queue
        .begin()
        .map_or_else(ptr::null_mut, |access| access.handle)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bs_queue_finish(
    queue: &mut NativeQueue,
    status: Status,
    reason: Bytes,
) -> bool {
    let reason = if status == Status::Major {
        unsafe { reason.as_slice() }
    } else {
        &[]
    };
    queue.finish(status, reason)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bs_queue_set_stalled(
    queue: &mut NativeQueue,
    stalled: bool,
    reason: Bytes,
) -> bool {
    queue.set_stalled(stalled, unsafe { reason.as_slice() })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bs_queue_notice(
    queue: &NativeQueue,
    new_peer: bool,
    name: Bytes,
    sink: TextSink,
    context: *mut c_void,
) -> bool {
    let recipient = if new_peer {
        Some(unsafe { name.as_slice() })
    } else {
        None
    };
    let Ok(Some(payload)) = queue.notice(recipient) else {
        return false;
    };
    emit_text(sink, context, &payload);
    true
}

#[unsafe(no_mangle)]
extern "C" fn bs_queue_ready(queue: &NativeQueue) -> bool {
    queue.ready()
}

#[unsafe(no_mangle)]
extern "C" fn bs_queue_at(queue: &NativeQueue, index: usize) -> *mut c_void {
    queue
        .get(index)
        .map_or_else(ptr::null_mut, |access| access.handle)
}

#[unsafe(no_mangle)]
extern "C" fn bs_queue_remove(queue: &mut NativeQueue, handle: *const c_void) {
    if let Some(index) = queue
        .pending
        .iter()
        .position(|access| ptr::eq(access.handle, handle))
    {
        queue.pending.remove(index);
    }
}

#[unsafe(no_mangle)]
extern "C" fn bs_queue_disconnect(queue: &mut NativeQueue, peer: *const c_void) {
    if !peer.is_null() {
        queue.pending.retain(|access| access.sync_peer != peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nel::wire::BinaryReader;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn retry_and_major_failure_retain_the_front_and_resume_in_order() {
        let mut queue = Queue::default();
        queue.pending.extend([1, 2]);
        assert_eq!(queue.begin(), Some(&1));
        queue.pending.push_back(3);
        assert_eq!(queue.get(0), Some(&1));
        assert_eq!(queue.get(1), Some(&2));
        assert_eq!(queue.begin(), None);
        assert!(!queue.finish(Status::Retry, b"temporary failure"));
        assert_eq!(queue.begin(), Some(&1));
        assert!(queue.finish(Status::Major, b"disk failure"));
        assert_eq!(queue.begin(), None);
        assert!(!queue.set_stalled(true, b"already stalled"));
        assert_eq!(queue.reason, b"disk failure");
        assert!(queue.set_stalled(false, b"manual resume"));
        assert_eq!(queue.begin(), Some(&1));
        assert!(!queue.finish(Status::Minor, b"discard"));
        assert_eq!(queue.begin(), Some(&2));
        assert!(!queue.finish(Status::Success, b""));
        assert_eq!(queue.begin(), Some(&3));
        assert!(!queue.finish(Status::Success, b""));
        assert!(!queue.ready());
    }

    #[test]
    fn stalls_are_replayed_only_to_egs_and_resume_keeps_the_operator_reason() {
        let mut queue = Queue::<()>::default();
        assert!(queue.notice(Some(b"EGS")).unwrap().is_none());
        assert!(queue.set_stalled(true, b"MANUAL BS STALL"));
        assert!(queue.notice(Some(b"BS")).unwrap().is_none());
        let notice = queue.notice(Some(b"EGS")).unwrap().unwrap();
        let mut payload = BinaryReader::new(&notice);
        assert!(payload.read_bool().unwrap());
        assert_eq!(payload.read_string().unwrap(), b"MANUAL BS STALL");
        assert!(payload.remaining().is_empty());
        assert!(queue.set_stalled(false, b"MANUAL BS RESUME"));
        let notice = queue.notice(None).unwrap().unwrap();
        let mut payload = BinaryReader::new(&notice);
        assert!(!payload.read_bool().unwrap());
        assert_eq!(payload.read_string().unwrap(), b"MANUAL BS RESUME");
    }

    #[test]
    fn disconnect_discards_only_pending_reads_for_that_socket() {
        struct Access(Rc<Cell<usize>>);
        impl Drop for Access {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        extern "C" fn dispose(handle: *mut c_void) {
            unsafe { drop(Box::from_raw(handle.cast::<Access>())) };
        }

        let disposed = Rc::new(Cell::new(0));
        let mut queue = NativeQueue::default();
        let peer = 1u8;
        let peer = ptr::from_ref(&peer).cast();
        let requests: Vec<_> = (0..3)
            .map(|_| Box::into_raw(Box::new(Access(disposed.clone()))).cast())
            .collect();
        bs_queue_push(&mut queue, requests[0], ptr::null(), dispose);
        bs_queue_push(&mut queue, requests[1], peer, dispose);
        bs_queue_push(&mut queue, requests[2], ptr::null(), dispose);
        assert_eq!(bs_queue_begin(&mut queue), requests[0]);
        bs_queue_remove(&mut queue, requests[0]);
        assert_eq!(disposed.get(), 0);
        bs_queue_disconnect(&mut queue, peer);
        assert_eq!(disposed.get(), 1);
        assert_eq!(bs_queue_at(&queue, 0), requests[0]);
        assert_eq!(bs_queue_at(&queue, 1), requests[2]);
        queue.finish(Status::Success, b"");
        bs_queue_remove(&mut queue, requests[2]);
        assert_eq!(disposed.get(), 3);
        assert!(bs_queue_at(&queue, 0).is_null());
    }
}
