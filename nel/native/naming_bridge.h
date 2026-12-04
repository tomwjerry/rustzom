// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace nel_bridge
{
struct NamingAddress
{
    std::uint8_t octets[16];
    std::uint16_t port;
    bool present;
};

enum class NamingReply : std::uint8_t { Pending, Accepted, Denied };
enum class NamingPeerAction : std::uint8_t { Added, Updated, Removed, RemovedOwnService };

using NamingPeerSink = void (*)(void *, NamingPeerAction, std::uint16_t, Bytes, const NamingAddress *, std::size_t);
using NamingAddressSink = void (*)(void *, const NamingAddress *, std::size_t);

extern "C"
{
bool nel_naming_registration(Bytes name, const NamingAddress *addresses, std::size_t count,
                             std::uint16_t id, bool resend, bool textMode, void *context, TextSink sink);
void nel_naming_service_id(std::uint16_t id, bool textMode, void *context, TextSink sink);
bool nel_naming_query_port();
void nel_naming_cancel_request();
NamingReply nel_naming_take_reply(std::uint16_t *value, void *context, TextSink reasonSink);
bool nel_naming_receive(Bytes operation, Bytes payload, bool textMode, std::uint16_t *assignedId,
                        void *context, NamingPeerSink peerSink, void *errorContext, TextSink errorSink);
void nel_naming_lookup(Bytes name, void *context, NamingAddressSink sink);
bool nel_naming_lookup_id(std::uint16_t id, NamingAddress *address);
bool nel_naming_forget_address(NamingAddress address, std::uint16_t *id);
void nel_naming_forget_local(std::uint16_t id, void *context, TextSink sink);
bool nel_naming_first_local(std::uint16_t *id);
}
}
