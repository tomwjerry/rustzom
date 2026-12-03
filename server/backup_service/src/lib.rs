// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on backup_file_access.cpp, Copyright (C) 2010 Winch Gate Property Limited.

mod file_class;
mod mode;
mod path;
mod queue;
mod storage;

use nel::{Bytes, TextSink, emit_text};
use std::{ffi::c_void, path::Path};
use storage::{Failure, Retry, Status, WriteOptions};

type LoadSink = extern "C" fn(*mut c_void, Bytes, u32);

fn root_path(root: &[u8]) -> Result<&Path, Failure> {
    std::str::from_utf8(root)
        .map(Path::new)
        .map_err(|_| Failure {
            status: Status::Minor,
            detail: "SaveShardRoot is not valid UTF-8".into(),
        })
}

fn finish(result: Result<(), Failure>, sink: TextSink, context: *mut c_void) -> Status {
    match result {
        Ok(()) => Status::Success,
        Err(failure) => {
            if !failure.detail.is_empty() {
                emit_text(sink, context, failure.detail.as_bytes());
            }
            failure.status
        }
    }
}

// Inputs stay borrowed for each synchronous call. The native sinks copy all
// bytes before returning and never throw or re-enter the storage engine.

#[unsafe(no_mangle)]
unsafe extern "C" fn bs_load(
    root: Bytes,
    name: Bytes,
    flags: u32,
    accept: LoadSink,
    reply: *mut c_void,
    report: TextSink,
    error: *mut c_void,
) -> Status {
    let result = root_path(unsafe { root.as_slice() })
        .and_then(|root| storage::load(root, unsafe { name.as_slice() }, flags))
        .map(|loaded| {
            if let Some(loaded) = loaded {
                accept(reply, Bytes::from(loaded.data.as_slice()), loaded.timestamp);
            }
        });
    finish(result, report, error)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bs_write(
    root: Bytes,
    name: Bytes,
    data: Bytes,
    options: &WriteOptions,
    now: i64,
    retry: &mut Retry,
    report: TextSink,
    context: *mut c_void,
) -> Status {
    let result = root_path(unsafe { root.as_slice() })
        .and_then(|root| {
            storage::write(
                root,
                unsafe { name.as_slice() },
                unsafe { data.as_slice() },
                options,
                now,
                retry,
            )
        })
        .map(|warning| {
            if let Some(warning) = warning {
                emit_text(report, context, warning.as_bytes());
            }
        });
    finish(result, report, context)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bs_delete(
    root: Bytes,
    name: Bytes,
    flags: u32,
    backup: bool,
    report: TextSink,
    error: *mut c_void,
) -> Status {
    let result = root_path(unsafe { root.as_slice() })
        .and_then(|root| storage::delete(root, unsafe { name.as_slice() }, flags, backup));
    finish(result, report, error)
}
