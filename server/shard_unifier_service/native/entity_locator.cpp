// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on Ryzom's entity_locator.cpp, copyright (C) 2010 Winch Gate Property Limited
// and (C) 2020 Jan BOON (Kaetemi).

#include "stdpch.h"
#include "nel/net/module.h"
#include "nel/net/module_builder_parts.h"
#include "nel/net/module_manager.h"
#include "nel/net/module_socket.h"

#include "game_share/ryzom_entity_id.h"
#include "game_share/shard_names.h"
#include "game_share/utils.h"
#include "server_share/entity_locator_itf.h"
#include "server_share/mysql_wrapper.h"

#include "character_sync.h"
#include "database_mapping.h"
#include "entity_locator.h"
#include "nel_database_mapping.h"
#include "ring_session_manager.h"
#include "shard_unifier_bridge.h"

#include <map>
#include <memory>

using namespace NLMISC;
using namespace NLNET;
using namespace RSMGR;
using namespace CHARSYNC;

CVariable<uint32> TotalConcurentUser("ls", "TotalConcurentUser",
	"The total number od user connected over the domain", false, 0);
CVariable<bool> LSIgnoreBadDisconnection("ls", "LSIgnoreBadDisconnection",
	"Ignore account and character disconnects from a previous shard", true, 0, true);

namespace ENTITYLOC
{
namespace
{
bool isLocalCharacterSync(IModuleProxy *proxy)
{
	return proxy->getModuleDistance() == 0 && proxy->getModuleClassName() == "CharacterSynchronisation";
}

TCharConnectionEvent connectionEvent(uint32 id, bool connected)
{
	TCharConnectionEvent event;
	event.setCharId(id);
	event.setConnection(connected);
	return event;
}

bool parseCharacterId(const std::string &text, uint32 &id)
{
	if (text.empty())
		return false;
	if (text.front() != '(')
		return fromString(text, id);

	const CEntityId entity(text);
	if (entity == CEntityId::Unknown)
		return false;
	id = static_cast<uint32>(entity.getShortId());
	return true;
}
}

class CEntityLocator final :
	public CEmptyModuleCommBehav<CEmptyModuleServiceBehav<CEmptySocketBehav<CModuleBase>>>,
	public CEntityLocatorSkel,
	public IEntityLocator,
	public ICharacterSyncCb,
	public IModuleTrackerCb
{
	MSW::CConnection _RingDB;
	MSW::CConnection _NelDb;

	// NeL owns proxy lifetimes. Rust tracks the shard and presence associated
	// with each proxy ID.
	std::map<TModuleId, TModuleProxyPtr> _ClientProxies;
	std::unique_ptr<su::RustEntityLocator, decltype(&su::su_locator_free)> _Locator{
		su::su_locator_new(), su::su_locator_free};
	CModuleTracker<TModuleClassPred> _ClientTracker{TModuleClassPred("ShardUnifierClient")};

public:
	CEntityLocator()
	{
		CEntityLocatorSkel::init(this);
		_ClientTracker.init(this, this);
	}

	bool initModule(const TParsedCommandLine &params) override
	{
		if (!CModuleBase::initModule(params))
			return false;

		const auto *ringDb = params.getParam("ring_db");
		if (!ringDb || !_RingDB.connect(*ringDb))
		{
			nlwarning("ENTLOC: failed to initialize the Ring database connection");
			return false;
		}
		const auto *nelDb = params.getParam("nel_db");
		if (!nelDb || !_NelDb.connect(*nelDb))
		{
			nlwarning("ENTLOC: failed to initialize the NeL database connection");
			return false;
		}
		return true;
	}

	void onModuleUp(IModuleProxy *proxy) override
	{
		if (isLocalCharacterSync(proxy))
		{
			if (ICharacterSync::isInitialized())
				ICharacterSync::getInstance()->registerListener(this);
		}

		TParsedCommandLine manifest;
		if (!manifest.parseParamList(proxy->getModuleManifest()))
			return;

		const auto *shardParam = manifest.getParam("locatorClient.shardId");
		uint32 shard = 0;
		if (!shardParam || !fromString(shardParam->ParamValue, shard))
			return;

		const auto id = proxy->getModuleProxyId();
		const auto inserted = _ClientProxies.emplace(id, proxy);
		if (!inserted.second)
			return;

		TModuleId owner = 0;
		if (!su::su_locator_register_client(_Locator.get(), id, shard, &owner))
		{
			_ClientProxies.erase(inserted.first);
			nlwarning("ENTLOC: module '%s' claims shard %u, already served by '%s'",
				proxy->getModuleName().c_str(), shard, _ClientProxies.at(owner)->getModuleName().c_str());
			return;
		}
		nldebug("ENTLOC: added module '%s' as locator client for shard %u", proxy->getModuleName().c_str(), shard);
	}

	void onModuleDown(IModuleProxy *proxy) override
	{
		if (isLocalCharacterSync(proxy))
		{
			if (ICharacterSync::isInitialized())
				ICharacterSync::getInstance()->unregisterListener(this);
			return;
		}

		const auto id = proxy->getModuleProxyId();
		uint32 shard = 0;
		std::vector<TCharConnectionEvent> disconnected;
		const auto append = [](void *out, uint32 character) {
			static_cast<std::vector<TCharConnectionEvent> *>(out)->push_back(connectionEvent(character, false));
		};
		if (!su::su_locator_disconnect_client(_Locator.get(), id, &shard, &disconnected, append))
			return;

		nldebug("ENTLOC: removing module '%s' as locator client for shard %u", proxy->getModuleName().c_str(), shard);
		_ClientProxies.erase(id);
		broadcastConnections(disconnected);
	}

	void onModuleUpdate() override
	{
		TotalConcurentUser.set(static_cast<uint32>(counts().users));
	}

	void onTrackedModuleUp(IModuleProxy *proxy) override
	{
		std::vector<TCharConnectionEvent> connections;
		connections.reserve(counts().characters);
		const auto append = [](void *out, uint32 id, uint32, su::Bytes) {
			static_cast<std::vector<TCharConnectionEvent> *>(out)->push_back(connectionEvent(id, true));
		};
		su::su_locator_list_characters(_Locator.get(), &connections, append);
		nldebug("ENTLOC: connection of tracked module %s, sending %u connected chars",
			proxy->getModuleName().c_str(), static_cast<uint>(connections.size()));
		CEntityLocatorClientProxy(proxy).connectionEvents(this, connections);
	}

	void onTrackedModuleDown(IModuleProxy *) override {}

	bool isUserOnline(uint32 userId) override
	{
		return su::su_locator_user_online(_Locator.get(), userId);
	}

	IModuleProxy *getLocatorModuleForChar(uint32 charId) override
	{
		uint32 shard = 0;
		return su::su_locator_character_shard(_Locator.get(), charId, &shard)
			? getLocatorModuleForShard(shard) : nullptr;
	}

	IModuleProxy *getLocatorModuleForChar(const ucstring &charName) override
	{
		uint32 shard = 0;
		return su::su_locator_name_shard(_Locator.get(), nel_bridge::bytes(toCaseInsensitive(charName.toUtf8())), &shard)
			? getLocatorModuleForShard(shard) : nullptr;
	}

	uint32 getShardIdForChar(const ucstring &charName) override
	{
		uint32 shard = 0;
		su::su_locator_name_shard(_Locator.get(), nel_bridge::bytes(toCaseInsensitive(charName.toUtf8())), &shard);
		return shard;
	}

	IModuleProxy *getLocatorModuleForShard(uint32 shard) override
	{
		TModuleId client = 0;
		if (!su::su_locator_client_for_shard(_Locator.get(), shard, &client))
			return nullptr;
		const auto proxy = _ClientProxies.find(client);
		return proxy == _ClientProxies.end() ? nullptr : proxy->second.getPtr();
	}

	void onCharacterNameUpdated(uint32 id, const std::string &, const std::string &newName) override
	{
		uint32 shard = 0;
		if (!su::su_locator_character_shard(_Locator.get(), id, &shard))
			return;
		auto character = CCharacter::load(_RingDB, id, __FILE__, __LINE__);
		if (character != nullptr)
			renameOnlineCharacter(id, newName, character->getHomeMainlandSessionId());
	}

	void onBeforeCharacterDelete(uint32) override {}

	void renameOnlineCharacter(uint32 id, const std::string &name, uint32 home)
	{
		const auto fullName = toLower(CShardNames::getInstance().makeFullName(name, TSessionId(home)));
		su::su_locator_rename_character(_Locator.get(), id, nel_bridge::bytes(fullName),
			nel_bridge::bytes(toCaseInsensitive(fullName)));
	}

	void initState(IModuleProxy *sender, const std::vector<uint32> &users,
		const std::vector<TConnectedCharInfo> &characters) override
	{
		nldebug("ENTLOC: initial state from '%s' with %u accounts and %u characters",
			sender->getModuleName().c_str(), static_cast<uint>(users.size()), static_cast<uint>(characters.size()));
		for (uint32 user : users)
			playerConnected(sender, user);
		for (const auto &character : characters)
			charConnected(sender, character.getCharEId(), character.getLastDisconnectionDate());

		CEntityLocatorClientProxy(sender).setFastDisconnectionSecret(this, RSMGR::getFastDisconnectionSecret());
	}

	void playerConnected(IModuleProxy *sender, uint32 user) override
	{
		uint32 shard = 0;
		if (!senderShard(sender, "playerConnected", shard))
			return;

		uint32 previous = 0;
		if (su::su_locator_user_connected(_Locator.get(), user, shard, &previous))
			nlwarning("ENTLOC: playerConnected: user %u was connected to shard %u", user, previous);

		NLMISC_BROADCAST_TO_LISTENER(ICharacterEventCb, onUserConnection(sender, user));
	}

	void playerDisconnected(IModuleProxy *sender, uint32 user) override
	{
		uint32 shard = 0;
		if (!senderShard(sender, "playerDisconnected", shard))
			return;

		uint32 current = 0;
		switch (su::su_locator_user_disconnected(_Locator.get(), user, shard, LSIgnoreBadDisconnection, &current))
		{
		case su::LocatorDisconnect::Removed:
		{
			NLMISC_BROADCAST_TO_LISTENER(ICharacterEventCb, onUserDisconnection(sender, user));
			break;
		}
		case su::LocatorDisconnect::Absent:
			nlwarning("ENTLOC: playerDisconnected: user %u is not connected to shard %u", user, shard);
			break;
		case su::LocatorDisconnect::WrongShard:
			nlwarning("ENTLOC: playerDisconnected: user %u is connected to shard %u, ignoring disconnect from shard %u",
				user, current, shard);
			break;
		}
	}

	void charConnected(IModuleProxy *sender, const CEntityId &entity, uint32 lastDisconnection) override
	{
		uint32 shard = 0;
		if (senderShard(sender, "charConnected", shard))
			connectCharacter(sender, static_cast<uint32>(entity.getShortId()), lastDisconnection, shard,
				entity.getDynamicId());
	}

	void charDisconnected(IModuleProxy *sender, const CEntityId &entity) override
	{
		uint32 shard = 0;
		if (senderShard(sender, "charDisconnected", shard))
			disconnectCharacter(sender, static_cast<uint32>(entity.getShortId()), shard, true);
	}

private:
	su::LocatorCounts counts() const
	{
		su::LocatorCounts result{};
		su::su_locator_counts(_Locator.get(), &result);
		return result;
	}

	bool senderShard(IModuleProxy *sender, const char *event, uint32 &shard) const
	{
		if (su::su_locator_client_shard(_Locator.get(), sender->getModuleProxyId(), &shard))
			return true;
		nlwarning("ENTLOC: %s: ignoring message from unregistered module '%s'", event, sender->getModuleName().c_str());
		return false;
	}

	void broadcastConnections(const std::vector<TCharConnectionEvent> &connections)
	{
		const auto &modules = _ClientTracker.getTrackedModules();
		CEntityLocatorClientProxy::broadcast_connectionEvents(modules.begin(), modules.end(), this, connections);
	}

	void connectCharacter(IModuleProxy *sender, uint32 id, uint32 lastDisconnection, uint32 shard, uint32 dynamicId)
	{
		const uint32 connectedAt = CTime::getSecondsSince1970();
		uint32 previous = 0;
		std::string name;
		if (!su::su_locator_character_shard(_Locator.get(), id, &previous))
		{
			auto character = CCharacter::load(_RingDB, id, __FILE__, __LINE__);
			if (character != nullptr)
			{
				name = toLower(CShardNames::getInstance().makeFullName(character->getCharName(),
					TSessionId(character->getHomeMainlandSessionId())));
				character->setLastPlayedDate(connectedAt);
				character->setRRPAM(dynamicId);
				character->update(_RingDB);
			}
		}

		if (su::su_locator_character_connected(_Locator.get(), id, shard, nel_bridge::bytes(name),
			nel_bridge::bytes(toCaseInsensitive(name)), &previous))
		{
			nlwarning("ENTLOC: charConnected: character %u was connected to shard %u", id, previous);
		}

		auto nelUser = CNelUser::load(_NelDb, id >> 4, __FILE__, __LINE__);
		STOP_IF(nelUser == NULL, "Failed to load nel user " << (id >> 4) << " from database");
		auto event = connectionEvent(id, true);
		if (nelUser != nullptr)
			event.setPrivilege(nelUser->getPrivilege());
		event.setlastConnectionDate(connectedAt);

		NLMISC_BROADCAST_TO_LISTENER(ICharacterEventCb, onCharacterConnection(sender, id, lastDisconnection));
		broadcastConnections({event});
	}

	void disconnectCharacter(IModuleProxy *sender, uint32 id, uint32 shard, bool saveLastPlayed)
	{
		uint32 current = 0;
		const auto outcome = su::su_locator_character_disconnected(_Locator.get(), id, shard,
			LSIgnoreBadDisconnection, &current);
		if (outcome == su::LocatorDisconnect::WrongShard)
		{
			nlwarning("ENTLOC: charDisconnected: character %u is connected to shard %u, ignoring disconnect from shard %u",
				id, current, shard);
			return;
		}
		if (outcome == su::LocatorDisconnect::Absent)
			nlwarning("ENTLOC: charDisconnected: character %u is not connected to shard %u", id, shard);

		if (saveLastPlayed)
		{
			auto character = CCharacter::load(_RingDB, id, __FILE__, __LINE__);
			if (character != nullptr)
			{
				// Mainland selection uses the last played character.
				character->setLastPlayedDate(CTime::getSecondsSince1970());
				character->update(_RingDB);
			}
		}
		NLMISC_BROADCAST_TO_LISTENER(ICharacterEventCb, onCharacterDisconnection(sender, id));
		broadcastConnections({connectionEvent(id, false)});
	}

	IModuleProxy *getLocalProxyForMe()
	{
		std::vector<IModuleSocket *> sockets;
		getPluggedSocketList(sockets);
		if (sockets.empty())
			return nullptr;
		auto *gateway = IModuleManager::getInstance().getModuleGateway(sockets.front()->getSocketName());
		return gateway ? gateway->getPluggedModuleProxy(this) : nullptr;
	}

	NLMISC_COMMAND_HANDLER_TABLE_EXTEND_BEGIN(CEntityLocator, CModuleBase)
		NLMISC_COMMAND_HANDLER_ADD(CEntityLocator, dump, "Dump the internal module state", "no param");
		NLMISC_COMMAND_HANDLER_ADD(CEntityLocator, listUsers, "List the connected user and their respective shard", "no param");
		NLMISC_COMMAND_HANDLER_ADD(CEntityLocator, listCharacters, "List the connected characters and their respective shard", "no param");
		NLMISC_COMMAND_HANDLER_ADD(CEntityLocator, simUserConn, "Simulate a user connection", "<uid>");
		NLMISC_COMMAND_HANDLER_ADD(CEntityLocator, simUserDisconn, "Simulate a user disconnection", "<uid>");
		NLMISC_COMMAND_HANDLER_ADD(CEntityLocator, simCharConn, "Simulate a character connection", "<charId>|<eid> <shardId>");
		NLMISC_COMMAND_HANDLER_ADD(CEntityLocator, simCharDisconn, "Simulate a character disconnection", "<charId>|<eid> <shardId>");
	NLMISC_COMMAND_HANDLER_TABLE_END

	NLMISC_CLASS_COMMAND_DECL(simCharConn)
	{
		uint32 id = 0, shard = 0;
		if (args.size() != 2 || !parseCharacterId(args[0], id) || !fromString(args[1], shard))
			return false;
		log.displayNL("Simulate character %u / %s connection from shard %u", id,
			CEntityId(RYZOMID::player, id).toString().c_str(), shard);
		connectCharacter(nullptr, id, CTime::getSecondsSince1970() - 10, shard, 0);
		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(simCharDisconn)
	{
		uint32 id = 0, shard = 0;
		if (args.size() != 2 || !parseCharacterId(args[0], id) || !fromString(args[1], shard))
			return false;
		log.displayNL("Simulate character %u / %s disconnection from shard %u", id,
			CEntityId(RYZOMID::player, id).toString().c_str(), shard);
		disconnectCharacter(nullptr, id, shard, false);
		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(simUserConn)
	{
		uint32 user = 0;
		if (args.size() != 1 || !fromString(args[0], user))
			return false;
		log.displayNL("Simulate user %u connection", user);
		if (auto *proxy = getLocalProxyForMe())
			playerConnected(proxy, user);
		else
			log.displayNL("Can't find local proxy for entity locator %s, can't execute command",
				getModuleFullyQualifiedName().c_str());
		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(simUserDisconn)
	{
		uint32 user = 0;
		if (args.size() != 1 || !fromString(args[0], user))
			return false;
		log.displayNL("Simulate user %u disconnection", user);
		if (auto *proxy = getLocalProxyForMe())
			playerDisconnected(proxy, user);
		else
			log.displayNL("Can't find local proxy for entity locator %s, can't execute command",
				getModuleFullyQualifiedName().c_str());
		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(dump)
	{
		NLMISC_CLASS_COMMAND_CALL_BASE(CModuleBase, dump);

		const auto totals = counts();
		log.displayNL("-----------------------------");
		log.displayNL("Dumping EntityLocator state :");
		log.displayNL("-----------------------------");
		log.displayNL(" There are currently %u locator clients :", static_cast<uint>(totals.clients));

		struct ClientLog
		{
			const std::map<TModuleId, TModuleProxyPtr> &proxies;
			CLog &log;
		};
		ClientLog display{_ClientProxies, log};
		const auto show = [](void *out, uint32 id, uint32 shard) {
			const auto &display = *static_cast<ClientLog *>(out);
			const auto proxy = display.proxies.find(id);
			if (proxy != display.proxies.end())
				display.log.displayNL("  + Module '%s' client for shard %u", proxy->second->getModuleName().c_str(), shard);
		};
		su::su_locator_list_clients(_Locator.get(), &display, show);
		log.displayNL(" There are %u connected users and %u connected characters",
			static_cast<uint>(totals.users), static_cast<uint>(totals.characters));
		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(listUsers)
	{
		log.displayNL("Listing %u connected users :", static_cast<uint>(counts().users));
		const auto show = [](void *out, uint32 id, uint32 shard) {
			const auto name = ICharacterSync::isInitialized()
				? ICharacterSync::getInstance()->getUserName(id) : std::string();
			static_cast<CLog *>(out)->displayNL("  User %u '%s' connected on shard %u", id, name.c_str(), shard);
		};
		su::su_locator_list_users(_Locator.get(), &log, show);
		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(listCharacters)
	{
		log.displayNL("Listing %u connected characters :", static_cast<uint>(counts().characters));
		const auto show = [](void *out, uint32 id, uint32 shard, su::Bytes name) {
			static_cast<CLog *>(out)->displayNL("  Character %u '%s' [%u:%u] connected on shard %u",
				id, nel_bridge::string(name).c_str(), id >> 4, id & 0xf, shard);
		};
		su::su_locator_list_characters(_Locator.get(), &log, show);
		return true;
	}
};

NLNET_REGISTER_MODULE_FACTORY(CEntityLocator, "EntityLocator");
}

void su::renameOnlineCharacter(uint32 id, const std::string &name, uint32 home)
{
	if (!ENTITYLOC::IEntityLocator::isInitialized())
		return;
	auto *locator = dynamic_cast<ENTITYLOC::CEntityLocator *>(ENTITYLOC::IEntityLocator::getInstance());
	if (locator)
		locator->renameOnlineCharacter(id, name, home);
}

// Force module linking.
void forceMailForumFwdLink()
{
}
