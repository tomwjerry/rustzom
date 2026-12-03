// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace bms
{
struct Mode;
struct PatternClass
{
    const nel_bridge::Bytes *patterns;
    std::size_t count;
};

using FileSink = void (*)(void *, nel_bridge::Bytes, std::uint32_t, std::uint32_t);

extern "C"
{
Mode *bms_mode_new(bool follows_master, bool reads_enabled);
void bms_mode_free(Mode *);
bool bms_mode_can_read(const Mode *);
bool bms_mode_set_read(Mode *, bool enabled);
bool bms_mode_master_up(Mode *);
bool bms_mode_master_down(Mode *);
bool bms_mode_ping_due(Mode *, std::int64_t now);
void bms_file_class(nel_bridge::Bytes root, nel_bridge::Bytes directory, nel_bridge::Bytes prefix,
    const PatternClass *classes, std::size_t count, FileSink sink, void *context);
}
}
