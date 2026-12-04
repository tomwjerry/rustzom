// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

extern "C" bool lgs_write_archive(
    nel_bridge::Bytes root, nel_bridge::Bytes stamp, bool minutely, nel_bridge::Bytes wire,
    nel_bridge::TextSink sink, void *output, void *diagnostic);

namespace lgs_archive
{
template<typename T>
struct Slice
{
    const T *data;
    std::size_t len;
};

struct Param
{
    nel_bridge::Bytes name;
    std::uint32_t kind;
    bool list;
};

struct Definition
{
    nel_bridge::Bytes name;
    nel_bridge::Bytes text;
    bool context;
    Slice<Param> params;
    Slice<Param> lists;
};

struct Entry
{
    std::uint32_t kind;
    std::uint32_t date;
    std::uint32_t depth;
    std::uint32_t shard;
    Slice<std::uint32_t> params;
    Slice<Slice<std::uint32_t>> lists;
};

struct Value
{
    std::uint64_t bits;
    nel_bridge::Bytes text;
};

struct Sink
{
    bool (*definition)(void *, const Definition *);
    bool (*entry)(void *, const Entry *);
    bool (*table)(void *, nel_bridge::Bytes, std::uint32_t, Slice<Value>);
};

extern "C" bool lgs_read_archive(nel_bridge::Bytes path, const Sink *sink, void *context,
    nel_bridge::TextSink wire, void *wire_context, nel_bridge::TextSink error, void *diagnostic);
extern "C" std::size_t lgs_recover_archives(nel_bridge::Bytes root, nel_bridge::TextSink warn, void *context);
}
