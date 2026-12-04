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
struct RustEntityLocator;

using IdSink = void (*)(void *, std::uint32_t);
using ShardSink = void (*)(void *, std::uint32_t, std::uint32_t);
using CharacterSink = void (*)(void *, std::uint32_t, std::uint32_t, Bytes);

struct LocatorCounts
{
	std::size_t clients;
	std::size_t users;
	std::size_t characters;
};

enum class LocatorDisconnect : std::uint32_t
{
	Removed = 0,
	Absent = 1,
	WrongShard = 2,
};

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

RustEntityLocator *su_locator_new();
void su_locator_free(RustEntityLocator *locator);
bool su_locator_register_client(RustEntityLocator *locator, std::uint32_t client, std::uint32_t shard, std::uint32_t *owner);
bool su_locator_client_for_shard(const RustEntityLocator *locator, std::uint32_t shard, std::uint32_t *client);
bool su_locator_client_shard(const RustEntityLocator *locator, std::uint32_t client, std::uint32_t *shard);
bool su_locator_disconnect_client(RustEntityLocator *locator, std::uint32_t client, std::uint32_t *shard,
	void *context, IdSink sink);
bool su_locator_user_connected(RustEntityLocator *locator, std::uint32_t user, std::uint32_t shard, std::uint32_t *previous);
LocatorDisconnect su_locator_user_disconnected(RustEntityLocator *locator, std::uint32_t user, std::uint32_t shard,
	bool ignoreStale, std::uint32_t *current);
bool su_locator_user_online(const RustEntityLocator *locator, std::uint32_t user);
bool su_locator_character_connected(RustEntityLocator *locator, std::uint32_t id, std::uint32_t shard,
	Bytes name, Bytes nameKey, std::uint32_t *previous);
LocatorDisconnect su_locator_character_disconnected(RustEntityLocator *locator, std::uint32_t id, std::uint32_t shard,
	bool ignoreStale, std::uint32_t *current);
bool su_locator_character_shard(const RustEntityLocator *locator, std::uint32_t id, std::uint32_t *shard);
bool su_locator_name_shard(const RustEntityLocator *locator, Bytes nameKey, std::uint32_t *shard);
void su_locator_rename_character(RustEntityLocator *locator, std::uint32_t id, Bytes name, Bytes nameKey);
void su_locator_counts(const RustEntityLocator *locator, LocatorCounts *counts);
void su_locator_list_clients(const RustEntityLocator *locator, void *context, ShardSink sink);
void su_locator_list_users(const RustEntityLocator *locator, void *context, ShardSink sink);
void su_locator_list_characters(const RustEntityLocator *locator, void *context, CharacterSink sink);
}

void renameOnlineCharacter(std::uint32_t id, const std::string &name, std::uint32_t home);
}
