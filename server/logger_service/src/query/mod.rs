// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_query.h and log_query.cpp, Copyright (C) 2010 Winch Gate Property Limited.

//! LQL engine ported from `code/ryzom/server/src/logger_service/log_query.{h,cpp}`.
//!
//! The legacy quirks are preserved on purpose: integer constants parse as base
//! 10 (`0x10` becomes 0), `LONG` constants are clamped like a 32-bit `atol`,
//! float to `uint32` conversion yields a `uint64`, `LogDate like` produces an
//! empty time line, type predicates never convert their reference, entity
//! comparisons ignore the low 8 dynamic bits, and sheet ids converted to
//! strings use `CSheetId::toString(true)` (the name, or `#<id>`).
//!
//! Three cases that are undefined or fatal in the legacy engine are errors
//! here: a `LogDate` constant read by an operator other than `like` that is not
//! an integer (the legacy code read the raw value union; `like` only passes the
//! conversion check and never reads the value), a `ShardId` constant with no
//! defined numeric value (a string is a valid shard name), and an unterminated
//! string constant.

mod engine;
mod parser;
mod timeline;
mod value;

pub(crate) use engine::{Query, compile, run};
pub(crate) use parser::{Definition, ParamDesc, ParseError};
pub(crate) use timeline::TimeSlice;
pub(crate) use value::{Kind, Resolvers};
