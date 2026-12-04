// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace nel_bridge
{
struct PeerId
{
    Bytes name;
    std::uint16_t serviceId;
    std::uint8_t connectionIndex;
    bool external;
};

extern "C"
{
std::uint32_t nel_encode_frame_length(std::uint32_t length);
bool nel_decode_frame_length(std::uint32_t prefix, std::uint32_t limit, std::uint32_t *decoded);
bool nel_decode_peer_id(Bytes payload, bool textMode, PeerId *peer);
bool nel_encode_peer_id(PeerId peer, bool textMode, void *context, TextSink sink);
bool nel_retry_due(std::int64_t now, std::int64_t *lastRetry);
}
}
