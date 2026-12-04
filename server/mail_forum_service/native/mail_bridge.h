// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace mfs
{
using nel_bridge::Bytes;
using nel_bridge::TextSink;
using NoticeSink = void (*)(Bytes);

extern "C"
{
void mfs_handle_mailbox(Bytes root, Bytes operation, Bytes payload, bool textMode, NoticeSink send, TextSink warn);
void mfs_open_session(Bytes root, std::uint32_t shard, Bytes user, Bytes cookie, NoticeSink send, TextSink warn);
void mfs_close_session(Bytes root, std::uint32_t shard, Bytes user, TextSink warn);
void mfs_rename_home(Bytes root, std::uint32_t shard, Bytes from, Bytes to, TextSink warn);
void mfs_poll(Bytes root, Bytes incoming, std::int64_t now, std::int64_t *previous, NoticeSink send, TextSink warn);
}
}
