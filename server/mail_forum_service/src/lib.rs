// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on mail_forum_service.cpp, Copyright (C) 2010 Winch Gate Property Limited
// and Copyright (C) 2014-2021 Jan BOON (Kaetemi).

mod incoming;
mod mailbox;
mod notification;

use nel::{Bytes, TextSink, emit_text, wire::BinaryWriter};
use notification::MailboxRequest;
use std::{io, path::Path};

fn text(data: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(data).map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn root(data: &[u8]) -> io::Result<&Path> {
    text(data).map(|name| Path::new(if name.is_empty() { "." } else { name }))
}

fn log(sink: TextSink, detail: &str) {
    emit_text(sink, std::ptr::null_mut(), detail.as_bytes());
}

fn failure(sink: TextSink, operation: &str, error: &io::Error) {
    log(sink, &format!("{operation}: {error}"));
}

// Inputs stay borrowed for each synchronous call. The native sinks consume
// text and notification payloads before returning.

type NoticeSink = extern "C" fn(Bytes);

#[unsafe(no_mangle)]
unsafe extern "C" fn mfs_handle_mailbox(
    web_root: Bytes,
    operation: Bytes,
    payload: Bytes,
    text_mode: bool,
    send: NoticeSink,
    warn: TextSink,
) {
    let operation = unsafe { operation.as_slice() };
    let request = match MailboxRequest::decode(operation, unsafe { payload.as_slice() }, text_mode)
    {
        Ok(request) => request,
        Err(error) => {
            failure(
                warn,
                &format!("decode {}", String::from_utf8_lossy(operation)),
                &error,
            );
            return;
        }
    };
    // The decoded fields borrow the native message only until this call returns.
    unsafe {
        match request {
            MailboxRequest::Open(shard, user, cookie) => {
                mfs_open_session(web_root, shard, user.into(), cookie.into(), send, warn)
            }
            MailboxRequest::Close(shard, user) => {
                mfs_close_session(web_root, shard, user.into(), warn)
            }
            MailboxRequest::Remove(shard, name) => {
                mfs_remove_home(web_root, shard, name.into(), warn)
            }
            MailboxRequest::Rename(shard, from, to) => {
                mfs_rename_home(web_root, shard, from.into(), to.into(), warn)
            }
        }
    }
}

fn emit_notice(
    send: NoticeSink,
    shard: u32,
    receiver: &[u8],
    sender: Option<&[u8]>,
) -> io::Result<()> {
    let mut payload = BinaryWriter::default();
    payload.write_u32(shard);
    payload.write_string(receiver)?;
    if let Some(sender) = sender {
        payload.write_string(sender)?;
    }
    send(Bytes::from(payload.as_slice()));
    Ok(())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mfs_open_session(
    web_root: Bytes,
    shard: u32,
    user: Bytes,
    cookie: Bytes,
    send: NoticeSink,
    warn: TextSink,
) {
    let user = unsafe { user.as_slice() };
    let result = root(unsafe { web_root.as_slice() }).and_then(|root| {
        if mailbox::open_session(root, shard, user, unsafe { cookie.as_slice() })? {
            // Login notifications omit the sender field.
            emit_notice(send, shard, user, None)?;
        }
        Ok(())
    });
    if let Err(error) = result {
        failure(warn, "open session", &error);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mfs_close_session(web_root: Bytes, shard: u32, user: Bytes, warn: TextSink) {
    if let Err(error) = root(unsafe { web_root.as_slice() })
        .and_then(|root| mailbox::close_session(root, shard, unsafe { user.as_slice() }))
    {
        failure(warn, "close session", &error);
    }
}

unsafe fn mfs_remove_home(web_root: Bytes, shard: u32, name: Bytes, warn: TextSink) {
    if let Err(error) = root(unsafe { web_root.as_slice() })
        .and_then(|root| mailbox::remove(root, shard, unsafe { name.as_slice() }))
    {
        failure(warn, "archive mailbox", &error);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mfs_rename_home(
    web_root: Bytes,
    shard: u32,
    from: Bytes,
    to: Bytes,
    warn: TextSink,
) {
    match root(unsafe { web_root.as_slice() }).and_then(|root| {
        mailbox::rename(root, shard, unsafe { from.as_slice() }, unsafe {
            to.as_slice()
        })
    }) {
        Ok(Some(aside)) => log(
            warn,
            &format!(
                "files left after mailbox rename archived at '{}'",
                aside.display()
            ),
        ),
        Ok(None) => {}
        Err(error) => failure(warn, "rename mailbox", &error),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mfs_poll(
    web_root: Bytes,
    directory: Bytes,
    now: i64,
    previous: &mut i64,
    send: NoticeSink,
    warn: TextSink,
) {
    let result = root(unsafe { web_root.as_slice() }).and_then(|root| {
        incoming::poll(
            root,
            text(unsafe { directory.as_slice() })?,
            now,
            previous,
            |notice| {
                if let Err(error) =
                    emit_notice(send, notice.shard, notice.receiver, Some(notice.sender))
                {
                    failure(warn, "encode incoming mail notice", &error);
                }
            },
            |detail| log(warn, detail),
        )
    });
    if let Err(error) = result {
        failure(warn, "scan incoming mail", &error);
    }
}
