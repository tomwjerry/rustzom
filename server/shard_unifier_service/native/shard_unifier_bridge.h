// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace su
{
using nel_bridge::Bytes;
using nel_bridge::TextSink;

struct PermissionRow
{
	std::int32_t shard;
	Bytes privileges;
};

struct Mainland
{
	std::uint32_t session;
	std::uint32_t load;
};

struct ChatRoutes;

enum class TellRoute : std::uint32_t
{
	Deliver = 0,
	NoLocator = 1,
	Offline = 2,
	NoClient = 3,
};

extern "C"
{
bool su_applies_to_all(std::int32_t shard);
std::uint32_t su_required_privilege(Bytes level);
std::uint32_t su_shard_privileges(const PermissionRow *rows, std::size_t count, std::uint32_t shard);
void su_privilege_names(std::uint32_t mask, void *context, TextSink output);
std::size_t su_choose_mainland(const Mainland *candidates, std::size_t count, std::uint32_t forced,
	std::uint32_t lastPlayed, std::uint32_t *reason);

ChatRoutes *su_chat_new();
void su_chat_free(ChatRoutes *routes);
bool su_chat_register(ChatRoutes *routes, std::uint32_t shard, std::uint32_t client, std::uint32_t *existing);
void su_chat_disconnect(ChatRoutes *routes, std::uint32_t client);
std::uint32_t su_chat_route(const ChatRoutes *routes, bool hasLocator, std::uint32_t shard, std::uint32_t *client);
}
}
