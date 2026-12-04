// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace lgs_query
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
};

struct Definition
{
    nel_bridge::Bytes name;
    Slice<Param> params;
    Slice<Param> lists;
};

struct Resolvers
{
    bool (*sheet_id)(void *, nel_bridge::Bytes, std::uint32_t *) noexcept;
    bool (*sheet_name)(void *, std::uint32_t, nel_bridge::TextSink, void *) noexcept;
    bool (*sheet_text)(void *, std::uint32_t, nel_bridge::TextSink, void *) noexcept;
    bool (*date)(void *, nel_bridge::Bytes, std::uint32_t *) noexcept;
    bool (*shard_id)(void *, nel_bridge::Bytes, std::uint32_t *) noexcept;
};

struct TimeSlice
{
    std::uint32_t start;
    std::uint32_t end;
};

struct Counts
{
    std::uint32_t parsed;
    std::uint32_t selected;
    std::uint32_t output;
};

struct Output
{
    bool (*id)(void *, std::uint32_t) noexcept;
};

struct Query;

extern "C"
{
    Query *lgs_query_compile(nel_bridge::Bytes query, std::uint32_t now,
        const Slice<Definition> *definitions, const Resolvers *resolvers, void *context,
        nel_bridge::TextSink warning, void *warning_context, nel_bridge::TextSink error,
        void *diagnostic, std::uint32_t *error_position);
    std::size_t lgs_query_timeline(const Query *query, TimeSlice *slices, std::size_t capacity);
    void lgs_query_output_prefix(const Query *query, nel_bridge::TextSink sink, void *output);
    void lgs_query_free(Query *query);
    bool lgs_query_run_wire(nel_bridge::Bytes query, std::uint32_t now, nel_bridge::Bytes wire,
        const Resolvers *resolvers, void *context, const Output *output, void *output_context,
        Counts *counts, nel_bridge::TextSink warning, void *warning_context,
        nel_bridge::TextSink error, void *diagnostic, std::uint32_t *error_position);
}
}
