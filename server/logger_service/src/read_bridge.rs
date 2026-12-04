// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::{
    archive::{DecodedArchive, ParamDesc, Value},
    archive_path, recovery,
};
use nel::{Bytes, TextSink, emit_text};
use std::{ffi::c_void, fs, io};

#[repr(C)]
struct Slice<T> {
    data: *const T,
    len: usize,
}

impl<T> From<&[T]> for Slice<T> {
    fn from(slice: &[T]) -> Self {
        Self {
            data: slice.as_ptr(),
            len: slice.len(),
        }
    }
}

#[repr(C)]
struct ParamView {
    name: Bytes,
    kind: u32,
    list: bool,
}

impl From<&ParamDesc<'_>> for ParamView {
    fn from(param: &ParamDesc<'_>) -> Self {
        Self {
            name: Bytes::from(param.id.name),
            kind: param.id.kind,
            list: param.list,
        }
    }
}

#[repr(C)]
struct DefinitionView {
    name: Bytes,
    text: Bytes,
    context: bool,
    params: Slice<ParamView>,
    lists: Slice<ParamView>,
}

#[repr(C)]
struct EntryView {
    kind: u32,
    date: u32,
    depth: u32,
    shard: u32,
    params: Slice<u32>,
    lists: Slice<Slice<u32>>,
}

#[repr(C)]
struct ValueView {
    bits: u64,
    text: Bytes,
}

impl From<&Value<'_>> for ValueView {
    fn from(value: &Value<'_>) -> Self {
        match value {
            Value::Bits(bits) => Self {
                bits: *bits,
                text: Bytes::from(&[][..]),
            },
            Value::Text(text) => Self {
                bits: 0,
                text: Bytes::from(*text),
            },
        }
    }
}

#[repr(C)]
struct ArchiveSink {
    definition: extern "C" fn(*mut c_void, &DefinitionView) -> bool,
    entry: extern "C" fn(*mut c_void, &EntryView) -> bool,
    table: extern "C" fn(*mut c_void, Bytes, u32, Slice<ValueView>) -> bool,
}

fn accepted(accepted: bool) -> io::Result<()> {
    if accepted {
        Ok(())
    } else {
        Err(io::Error::other(
            "native logger could not materialize the decoded archive",
        ))
    }
}

fn load_archive(
    path: &[u8],
    sink: &ArchiveSink,
    context: *mut c_void,
    wire: Option<TextSink>,
    wire_context: *mut c_void,
) -> io::Result<()> {
    let data = fs::read(archive_path(path)?)?;
    let archive = DecodedArchive::read(&data)?;
    for definition in &archive.definitions {
        let params: Vec<_> = definition.params.iter().map(ParamView::from).collect();
        let lists: Vec<_> = definition.lists.iter().map(ParamView::from).collect();
        accepted((sink.definition)(
            context,
            &DefinitionView {
                name: Bytes::from(definition.name),
                text: Bytes::from(definition.text),
                context: definition.context,
                params: Slice::from(params.as_slice()),
                lists: Slice::from(lists.as_slice()),
            },
        ))?;
    }
    for entry in &archive.entries {
        let lists: Vec<_> = entry
            .lists
            .iter()
            .map(|list| Slice::from(list.as_slice()))
            .collect();
        accepted((sink.entry)(
            context,
            &EntryView {
                kind: entry.kind,
                date: entry.date,
                depth: entry.depth,
                shard: entry.shard,
                params: Slice::from(entry.params.as_slice()),
                lists: Slice::from(lists.as_slice()),
            },
        ))?;
    }
    for (id, values) in &archive.tables {
        let values: Vec<_> = values.iter().map(ValueView::from).collect();
        accepted((sink.table)(
            context,
            Bytes::from(id.name),
            id.kind,
            Slice::from(values.as_slice()),
        ))?;
    }
    if let Some(wire) = wire {
        let mut bytes = Vec::new();
        archive.to_wire(&mut bytes)?;
        emit_text(wire, wire_context, &bytes);
    }
    Ok(())
}

// The sink copies the views during each call and catches native exceptions.
// The entire archive is checked before any view is delivered.
#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_read_archive(
    path: Bytes,
    sink: &ArchiveSink,
    context: *mut c_void,
    wire: Option<TextSink>,
    wire_context: *mut c_void,
    error: TextSink,
    diagnostic: *mut c_void,
) -> bool {
    match load_archive(
        unsafe { path.as_slice() },
        sink,
        context,
        wire,
        wire_context,
    ) {
        Ok(()) => true,
        Err(failure) => {
            emit_text(error, diagnostic, failure.to_string().as_bytes());
            false
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_recover_archives(
    root: Bytes,
    warn: TextSink,
    context: *mut c_void,
) -> usize {
    let result = archive_path(unsafe { root.as_slice() }).and_then(|root| {
        recovery::recover(root, |path, failure| {
            let detail = format!("{}: {failure}", path.display());
            emit_text(warn, context, detail.as_bytes());
        })
    });
    match result {
        Ok(recovered) => recovered,
        Err(failure) => {
            emit_text(warn, context, failure.to_string().as_bytes());
            0
        }
    }
}
