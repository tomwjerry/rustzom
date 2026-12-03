// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on chat_unifier.cpp, Copyright (C) 2010 Winch Gate Property Limited.

#include "stdpch.h"
#include "nel/net/module_builder_parts.h"
#include "server_share/chat_unifier_itf.h"
#include "server_share/mysql_wrapper.h"
#include "character_sync.h"
#include "entity_locator.h"
#include "shard_unifier_bridge.h"

#include <map>
#include <memory>

namespace CHATUNI
{
using namespace NLMISC;
using namespace NLNET;

class CChatUnifierServer final :
	public CEmptyModuleServiceBehav<CEmptyModuleCommBehav<CEmptySocketBehav<CModuleBase>>>,
	public CChatUnifierSkel
{
	struct Client
	{
		uint32 shard;
		TModuleProxyPtr proxy;
	};

	MSW::CConnection _RingDb;
	// Proxy ownership stays with NeL. Rust selects a destination by proxy ID.
	std::map<TModuleId, Client> _Clients;
	std::unique_ptr<su::ChatRoutes, decltype(&su::su_chat_free)> _Routes{su::su_chat_new(), su::su_chat_free};

public:
	CChatUnifierServer()
	{
		CChatUnifierSkel::init(this);
	}

	static const std::string &getInitStringHelp()
	{
		static const std::string help("ring_db(host=<mysql_hostname> user=<user> password=<password> base=<database_name>)");
		return help;
	}

	bool initModule(const TParsedCommandLine &initInfo) override
	{
		bool ret = CModuleBase::initModule(initInfo);
		const auto *ringDb = initInfo.getParam("ring_db");
		if (!ringDb)
		{
			nlwarning("CHATUNI: missing ring db connection information");
			return false;
		}
		if (!_RingDb.connect(*ringDb))
		{
			nlwarning("CHATUNI: failed to connect to the ring database");
			return false;
		}
		return ret;
	}

	void onModuleUp(IModuleProxy *proxy) override
	{
		TParsedCommandLine manifest;
		if (!manifest.parseParamList(proxy->getModuleManifest()))
			return;

		const auto *shardId = manifest.getParam("chatUnifierClient.shardId");
		uint32 shard;
		if (!shardId || !NLMISC::fromString(shardId->ParamValue, shard))
			return;

		const auto id = proxy->getModuleProxyId();
		const auto client = _Clients.emplace(id, Client{shard, proxy});
		if (!client.second)
			return;

		TModuleId owner = 0;
		if (!su::su_chat_register(_Routes.get(), shard, id, &owner))
		{
			_Clients.erase(client.first);
			nlwarning("CHATUNI: module '%s' claims shard %u, already served by '%s'",
				proxy->getModuleName().c_str(), shard, _Clients.at(owner).proxy->getModuleName().c_str());
			return;
		}
		nldebug("CHATUNI: added module '%s' as chat client for shard %u", proxy->getModuleName().c_str(), shard);
	}

	void onModuleDown(IModuleProxy *proxy) override
	{
		const auto client = _Clients.find(proxy->getModuleProxyId());
		if (client == _Clients.end())
			return;

		su::su_chat_disconnect(_Routes.get(), client->first);
		nldebug("CHATUNI: removing chat client '%s' for shard %u", proxy->getModuleName().c_str(), client->second.shard);
		_Clients.erase(client);
	}

	void sendFarTell(IModuleProxy *sender, const CEntityId &senderCharId, bool havePrivilege,
		const ucstring &destName, const ucstring &text) override
	{
		CChatUnifierClientProxy source(sender);
		auto *locator = ENTITYLOC::IEntityLocator::getInstance();
		const uint32 shard = locator ? locator->getShardIdForChar(destName) : 0;
		TModuleId client = 0;
		switch (static_cast<su::TellRoute>(su::su_chat_route(_Routes.get(), locator != nullptr, shard, &client)))
		{
		case su::TellRoute::NoLocator:
			return source.recvFarTellFail(this, senderCharId, destName, TFailInfo::fi_no_entity_locator);
		case su::TellRoute::Offline:
			return source.recvFarTellFail(this, senderCharId, destName, TFailInfo::fi_char_offline);
		case su::TellRoute::NoClient:
			return source.recvFarTellFail(this, senderCharId, destName, TFailInfo::fi_no_ios_module);
		case su::TellRoute::Deliver:
			break;
		}

		auto *charSync = CHARSYNC::ICharacterSync::getInstance();
		if (!charSync)
			return source.recvFarTellFail(this, senderCharId, destName, TFailInfo::fi_no_char_sync);

		const auto senderName = charSync->getCharacterName(uint32(senderCharId.getShortId()));
		if (senderName.empty())
			return source.recvFarTellFail(this, senderCharId, destName, TFailInfo::fi_sender_char_unknown);

		CChatUnifierClientProxy destination(_Clients.at(client).proxy);
		destination.recvFarTell(this, senderCharId, senderName, havePrivilege, destName, text);
	}

	NLMISC_COMMAND_HANDLER_TABLE_EXTEND_BEGIN(CChatUnifierServer, CModuleBase)
		NLMISC_COMMAND_HANDLER_ADD(CChatUnifierServer, dump, "dump the module internal state", "no param");
	NLMISC_COMMAND_HANDLER_TABLE_END

	NLMISC_CLASS_COMMAND_DECL(dump)
	{
		NLMISC_CLASS_COMMAND_CALL_BASE(CModuleBase, dump);
		log.displayNL("-----------------------------------");
		log.displayNL("Dumping chat unifier server state :");
		log.displayNL("-----------------------------------");
		log.displayNL("List of %u chat unifier client :", static_cast<uint>(_Clients.size()));
		for (const auto &entry : _Clients)
			log.displayNL("  Module '%s' for shard %u", entry.second.proxy->getModuleName().c_str(), entry.second.shard);
		log.displayNL("-----------------------------------");
		return true;
	}
};

NLNET_REGISTER_MODULE_FACTORY(CChatUnifierServer, "ChatUnifierServer");
}

void forceChatUnifierLink()
{
}
