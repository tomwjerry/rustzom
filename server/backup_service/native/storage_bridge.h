// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace bs_store
{
using nel_bridge::Bytes;
using nel_bridge::TextSink;
using LoadSink = void (*)(void *, Bytes, std::uint32_t);

enum class Status : std::uint8_t { Success, Minor, Major, Retry };

struct WriteOptions
{
    std::uint32_t flags;
    bool append;
    bool backup;
    bool create_dir;
    bool use_temp_file;
};

struct Retry
{
    std::uint32_t failures;
    std::int64_t next_try;
};

extern "C"
{
Status bs_load(Bytes root, Bytes name, std::uint32_t flags, LoadSink accept, void *reply, TextSink report, void *error);
Status bs_write(Bytes root, Bytes name, Bytes data, const WriteOptions *, std::int64_t now, Retry *, TextSink report, void *context);
Status bs_delete(Bytes root, Bytes name, std::uint32_t flags, bool backup, TextSink report, void *error);
}
}
