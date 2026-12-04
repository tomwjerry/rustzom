// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::{
    archive::DecodedArchive,
    query::{Definition, Kind, ParamDesc, ParseError, Query, Resolvers, TimeSlice, compile, run},
};
use nel::{Bytes, TextSink, emit_text};
use std::{ffi::c_void, io, ptr, slice};

#[repr(C)]
struct Slice<T> {
    data: *const T,
    len: usize,
}

impl<T> Slice<T> {
    unsafe fn as_slice(&self) -> &[T] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(self.data, self.len) }
        }
    }
}

#[repr(C)]
struct ParamView {
    name: Bytes,
    kind: u32,
}

#[repr(C)]
struct DefinitionView {
    name: Bytes,
    params: Slice<ParamView>,
    lists: Slice<ParamView>,
}

type SheetIdCallback = unsafe extern "C" fn(*mut c_void, Bytes, *mut u32) -> bool;
type SheetNameCallback = unsafe extern "C" fn(*mut c_void, u32, TextSink, *mut c_void) -> bool;
type Callback = unsafe extern "C" fn(*mut c_void, Bytes, *mut u32) -> bool;

#[repr(C)]
struct ResolverTable {
    sheet_id: Option<SheetIdCallback>,
    sheet_name: Option<SheetNameCallback>,
    sheet_text: Option<SheetNameCallback>,
    date: Option<Callback>,
    shard_id: Option<Callback>,
}

#[repr(C)]
struct Output {
    id: Option<unsafe extern "C" fn(*mut c_void, u32) -> bool>,
}

#[repr(C)]
struct Counts {
    parsed: u32,
    selected: u32,
    output: u32,
}

struct Failure {
    position: u32,
    message: String,
}

impl Failure {
    fn new(message: &str) -> Self {
        Self {
            position: 0,
            message: message.to_string(),
        }
    }

    fn from_io(error: io::Error) -> Self {
        Self::new(&error.to_string())
    }
}

fn parse_failure(error: ParseError) -> Failure {
    Failure {
        position: error.position as u32,
        message: error.message.to_string(),
    }
}

struct FfiResolvers<'a> {
    table: &'a ResolverTable,
    context: *mut c_void,
}

impl Resolvers for FfiResolvers<'_> {
    fn sheet_id(&mut self, name: &[u8]) -> u32 {
        let mut value = 0;
        if let Some(callback) = self.table.sheet_id {
            unsafe { callback(self.context, Bytes::from(name), &mut value) };
        }
        value
    }

    fn sheet_name(&mut self, id: u32) -> Vec<u8> {
        let mut name = Vec::new();
        if let Some(callback) = self.table.sheet_name {
            unsafe {
                callback(
                    self.context,
                    id,
                    append_text,
                    (&mut name as *mut Vec<u8>).cast(),
                );
            }
        }
        name
    }

    fn sheet_text(&mut self, id: u32) -> Vec<u8> {
        let mut name = Vec::new();
        if let Some(callback) = self.table.sheet_text {
            unsafe {
                callback(
                    self.context,
                    id,
                    append_text,
                    (&mut name as *mut Vec<u8>).cast(),
                );
            }
        }
        name
    }

    fn date(&mut self, text: &[u8]) -> u32 {
        let mut value = 0;
        if let Some(callback) = self.table.date {
            unsafe { callback(self.context, Bytes::from(text), &mut value) };
        }
        value
    }

    fn shard_id(&mut self, name: &[u8]) -> u32 {
        let mut value = 0;
        if let Some(callback) = self.table.shard_id {
            unsafe { callback(self.context, Bytes::from(name), &mut value) };
        }
        value
    }
}

extern "C" fn append_text(output: *mut c_void, text: Bytes) {
    let output = unsafe { &mut *output.cast::<Vec<u8>>() };
    output.extend_from_slice(unsafe { text.as_slice() });
}

fn definitions_from(definitions: &Slice<DefinitionView>) -> Vec<Definition> {
    unsafe { definitions.as_slice() }
        .iter()
        .map(|definition| Definition {
            name: unsafe { definition.name.as_slice() }.to_vec(),
            params: params_from(&definition.params),
            lists: params_from(&definition.lists),
        })
        .collect()
}

fn archive_definitions(archive: &DecodedArchive<'_>) -> Vec<Definition> {
    archive
        .definitions
        .iter()
        .map(|definition| Definition {
            name: definition.name.to_vec(),
            params: archive_params(&definition.params),
            lists: archive_params(&definition.lists),
        })
        .collect()
}

fn archive_params(params: &[crate::archive::ParamDesc<'_>]) -> Vec<ParamDesc> {
    params
        .iter()
        .map(|param| ParamDesc {
            name: param.id.name.to_vec(),
            kind: Kind::from_index(param.id.kind).unwrap_or(Kind::UInt32),
        })
        .collect()
}

fn params_from(params: &Slice<ParamView>) -> Vec<ParamDesc> {
    unsafe { params.as_slice() }
        .iter()
        .map(|param| ParamDesc {
            name: unsafe { param.name.as_slice() }.to_vec(),
            kind: Kind::from_index(param.kind).unwrap_or(Kind::UInt32),
        })
        .collect()
}

fn finish(
    result: Result<(), Failure>,
    error: TextSink,
    diagnostic: *mut c_void,
    error_position: *mut u32,
) -> bool {
    match result {
        Ok(()) => true,
        Err(failure) => {
            if !error_position.is_null() {
                unsafe { *error_position = failure.position };
            }
            emit_text(error, diagnostic, failure.message.as_bytes());
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_archive(
    query: &[u8],
    now: u32,
    archive: &DecodedArchive<'_>,
    resolvers: &ResolverTable,
    context: *mut c_void,
    output: &Output,
    output_context: *mut c_void,
    counts: *mut Counts,
    warning: TextSink,
    warning_context: *mut c_void,
) -> Result<(), Failure> {
    let definitions = archive_definitions(archive);
    let mut adapter = FfiResolvers {
        table: resolvers,
        context,
    };
    let mut warn = |text: &[u8]| emit_text(warning, warning_context, text);
    let compiled =
        compile(query, now, &definitions, &mut adapter, &mut warn).map_err(parse_failure)?;
    let result = run(&compiled, archive, &mut adapter).map_err(|error| Failure {
        position: 0,
        message: error.message,
    })?;
    if let Some(callback) = output.id {
        for &id in &result.ids {
            if !unsafe { callback(output_context, id) } {
                return Err(Failure::new(
                    "the native log renderer rejected a selected entry",
                ));
            }
        }
    }
    if !counts.is_null() {
        unsafe {
            *counts = Counts {
                parsed: result.parsed,
                selected: result.selected,
                output: result.output,
            };
        }
    }
    Ok(())
}

// The query and definition views stay borrowed for this call; the resolver
// callbacks are synchronous and the compiled query copies what it keeps.
#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_query_compile(
    query: Bytes,
    now: u32,
    definitions: &Slice<DefinitionView>,
    resolvers: *const ResolverTable,
    context: *mut c_void,
    warning: TextSink,
    warning_context: *mut c_void,
    error: TextSink,
    diagnostic: *mut c_void,
    error_position: *mut u32,
) -> *mut Query {
    let result: Result<Query, Failure> = (|| {
        let resolvers =
            unsafe { resolvers.as_ref() }.ok_or_else(|| Failure::new("missing query resolvers"))?;
        let definitions = definitions_from(definitions);
        let mut adapter = FfiResolvers {
            table: resolvers,
            context,
        };
        let mut warn = |text: &[u8]| emit_text(warning, warning_context, text);
        compile(
            unsafe { query.as_slice() },
            now,
            &definitions,
            &mut adapter,
            &mut warn,
        )
        .map_err(parse_failure)
    })();
    match result {
        Ok(query) => Box::into_raw(Box::new(query)),
        Err(failure) => {
            if !error_position.is_null() {
                unsafe { *error_position = failure.position };
            }
            emit_text(error, diagnostic, failure.message.as_bytes());
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_query_run_wire(
    query: Bytes,
    now: u32,
    wire: Bytes,
    resolvers: *const ResolverTable,
    context: *mut c_void,
    output: *const Output,
    output_context: *mut c_void,
    counts: *mut Counts,
    warning: TextSink,
    warning_context: *mut c_void,
    error: TextSink,
    diagnostic: *mut c_void,
    error_position: *mut u32,
) -> bool {
    let result: Result<(), Failure> = (|| {
        let resolvers =
            unsafe { resolvers.as_ref() }.ok_or_else(|| Failure::new("missing query resolvers"))?;
        let output =
            unsafe { output.as_ref() }.ok_or_else(|| Failure::new("missing query output"))?;
        let archive =
            DecodedArchive::from_wire(unsafe { wire.as_slice() }).map_err(Failure::from_io)?;
        run_archive(
            unsafe { query.as_slice() },
            now,
            &archive,
            resolvers,
            context,
            output,
            output_context,
            counts,
            warning,
            warning_context,
        )
    })();
    finish(result, error, diagnostic, error_position)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_query_timeline(
    query: *const Query,
    out: *mut TimeSlice,
    capacity: usize,
) -> usize {
    let Some(query) = (unsafe { query.as_ref() }) else {
        return 0;
    };
    let slices = query.timeline();
    if capacity > 0 && !out.is_null() {
        for (index, slice) in slices.iter().take(capacity).enumerate() {
            unsafe { out.add(index).write(*slice) };
        }
    }
    slices.len()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_query_output_prefix(
    query: *const Query,
    sink: TextSink,
    output: *mut c_void,
) {
    if let Some(query) = unsafe { query.as_ref() } {
        emit_text(sink, output, query.output_prefix());
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lgs_query_free(query: *mut Query) {
    if !query.is_null() {
        drop(unsafe { Box::from_raw(query) });
    }
}
