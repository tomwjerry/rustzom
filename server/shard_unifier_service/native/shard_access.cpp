// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on shard_access.cpp, Copyright (C) 2026 Jan BOON (Kaetemi).

#include "shard_access.h"
#include "shard_unifier_bridge.h"

namespace RSMGR
{
namespace
{
	std::uint32_t privilegeMask(const TPermissionRows &rows, uint32 shardId)
	{
		std::vector<su::PermissionRow> encoded;
		encoded.reserve(rows.size());
		for (const auto &row : rows)
			encoded.push_back({row.ShardId, nel_bridge::bytes(row.AccessPrivilege)});
		return su::su_shard_privileges(encoded.data(), encoded.size(), shardId);
	}
}

bool isAllShardsPermission(sint32 shardId)
{
	return su::su_applies_to_all(shardId);
}

std::string accessPrivilegeOfLevel(const std::string &accessLevel)
{
	std::string name;
	su::su_privilege_names(su::su_required_privilege(nel_bridge::bytes(accessLevel)), &name, nel_bridge::assign_text);
	return name;
}

void getShardAccess(const TPermissionRows &rows, uint32 shardId, std::vector<std::string> &access)
{
	access.clear();
	su::su_privilege_names(privilegeMask(rows, shardId), &access, nel_bridge::append_text);
}

std::string describeShardAccess(const TPermissionRows &rows, uint32 shardId)
{
	std::vector<std::string> access;
	getShardAccess(rows, shardId, access);
	if (access.empty())
		return "no access";

	std::string text = access.front();
	for (std::size_t i = 1; i < access.size(); ++i)
	{
		text += ',';
		text += access[i];
	}
	return text;
}

bool hasShardAccess(const TPermissionRows &rows, uint32 shardId, const std::string &accessLevel)
{
	const auto required = su::su_required_privilege(nel_bridge::bytes(accessLevel));
	return required != 0 && (privilegeMask(rows, shardId) & required) != 0;
}

const char *mainlandChoiceName(TMainlandChoice choice)
{
	switch (choice)
	{
	case mc_forced:
		return "ForceWelcomerShard";
	case mc_last_played:
		return "home mainland of the last played character";
	case mc_lowest_load:
		return "lowest load";
	default:
		return "none";
	}
}

uint chooseMainland(const std::vector<CMainlandCandidate> &candidates, uint32 forcedSessionId,
	uint32 lastPlayedSessionId, TMainlandChoice &choice)
{
	static_assert(mc_none == 0 && mc_forced == 1 && mc_last_played == 2 && mc_lowest_load == 3,
		"Mainland choice values must match the Rust bridge");
	std::vector<su::Mainland> encoded;
	encoded.reserve(candidates.size());
	for (const auto &candidate : candidates)
		encoded.push_back({candidate.SessionId, candidate.Load});

	std::uint32_t reason = 0;
	const auto index = su::su_choose_mainland(encoded.data(), encoded.size(), forcedSessionId, lastPlayedSessionId, &reason);
	choice = static_cast<TMainlandChoice>(reason);
	return static_cast<uint>(index);
}
}
