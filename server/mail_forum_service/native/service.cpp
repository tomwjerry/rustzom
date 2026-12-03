// Ryzom - MMORPG Framework <http://dev.ryzom.com/projects/ryzom/>
// Copyright (C) 2010  Winch Gate Property Limited
//
// This source file has been modified by the following contributors:
// Copyright (C) 2014-2021  Jan BOON (Kaetemi) <jan.boon@kaetemi.be>
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License as
// published by the Free Software Foundation, either version 3 of the
// License, or (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU Affero General Public License for more details.
//
// You should have received a copy of the GNU Affero General Public License
// along with this program.  If not, see <http://www.gnu.org/licenses/>.

#include "stdpch.h"
#include "shard_stat_db_manager.h"
#include "hof_generator.h"
#include "mail_bridge.h"

using namespace NLNET;
using namespace NLMISC;
using nel_bridge::bytes;

// The native Hall of Fame generator also uses the web root.
CVariable<std::string> WebRootDirectory("web", "WebRootDirectory", "Set Web directory access", "www/", 0, true);

extern void admin_modules_forceLink();
void foo()
{
	admin_modules_forceLink();
}

namespace
{
	CVariable<std::string> IncomingMailDirectory("web", "IncomingMailDirectory",
		"Directory to check for new mail files (in WebRootDirectory)", "incoming", 0, true);

	extern "C" void logMfsWarning(void *, nel_bridge::Bytes message) noexcept
	{
		nlwarning("MFS: %s", nel_bridge::string(message).c_str());
	}

	extern "C" void sendMailNotice(nel_bridge::Bytes payload) noexcept
	{
		CMessage notice("MAIL_NOTIF", false, CMessage::Binary);
		notice.serialBuffer(const_cast<uint8 *>(payload.data), static_cast<uint>(payload.size));
		CUnifiedNetwork::getInstance()->send("EGS", notice);
	}

	void openMailbox(uint32 shard, const std::string &user, const std::string &cookie)
	{
		mfs::mfs_open_session(bytes(WebRootDirectory.get()), shard, bytes(user), bytes(cookie), sendMailNotice, logMfsWarning);
	}

	void closeMailbox(uint32 shard, const std::string &user)
	{
		mfs::mfs_close_session(bytes(WebRootDirectory.get()), shard, bytes(user), logMfsWarning);
	}

	void removeMailbox(uint32 shard, const std::string &name)
	{
		mfs::mfs_remove_home(bytes(WebRootDirectory.get()), shard, bytes(name), logMfsWarning);
	}

	void renameMailbox(uint32 shard, const std::string &from, const std::string &to)
	{
		mfs::mfs_rename_home(bytes(WebRootDirectory.get()), shard, bytes(from), bytes(to), logMfsWarning);
	}

	template <typename Action>
	void decodeMailboxRequest(const char *operation, Action action)
	{
		try
		{
			action();
		}
		catch (const Exception &error)
		{
			nlwarning("MFS: failed to decode %s: %s", operation, error.what());
		}
	}

	void onOpenSession(CMessage &message, const std::string &, TServiceId)
	{
		decodeMailboxRequest("OPEN_SESSION", [&] {
			uint32 shard;
			std::string name, cookie;
			message.serial(shard, name, cookie);
			openMailbox(shard, name, cookie);
		});
	}

	void onCloseSession(CMessage &message, const std::string &, TServiceId)
	{
		decodeMailboxRequest("CLOSE_SESSION", [&] {
			uint32 shard;
			std::string name;
			message.serial(shard, name);
			closeMailbox(shard, name);
		});
	}

	void onRemoveMailbox(CMessage &message, const std::string &, TServiceId)
	{
		decodeMailboxRequest("mailbox removal", [&] {
			uint32 shard;
			std::string name;
			message.serial(shard, name);
			removeMailbox(shard, name);
		});
	}

	void onChangeName(CMessage &message, const std::string &, TServiceId)
	{
		decodeMailboxRequest("CHANGE_UNAME", [&] {
			uint32 shard;
			std::string from, to;
			message.serial(shard, from, to);
			renameMailbox(shard, from, to);
		});
	}

	TUnifiedCallbackItem callbacks[] = {
		{"OPEN_SESSION", onOpenSession},
		{"CLOSE_SESSION", onCloseSession},
		{"REMOVE_USER", onRemoveMailbox},
		{"REMOVE_GUILD", onRemoveMailbox},
		{"CHANGE_UNAME", onChangeName},
	};
}

class CMailForumService final : public IService
{
public:
	void init() override
	{
		last_check = 0;
		CShardStatDBManager::init();
	}

	bool update() override
	{
		mfs::mfs_poll(bytes(WebRootDirectory.get()), bytes(IncomingMailDirectory.get()),
			CTime::getLocalTime(), &last_check, sendMailNotice, logMfsWarning);
		CHoFGenerator::getInstance()->serviceUpdate();
		return true;
	}

	void release() override {}

private:
	std::int64_t last_check = 0;
};

NLNET_SERVICE_MAIN(CMailForumService, "MFS", "mail_forum_service", 43980, callbacks, "", "")

NLMISC_COMMAND(openSession, "open a mail/forum session for a player", "shardid username cookie")
{
	uint32 shard;
	if (args.size() != 3 || !NLMISC::fromString(args[0], shard))
		return false;
	openMailbox(shard, args[1], args[2]);
	return true;
}

NLMISC_COMMAND(closeSession, "close a mail/forum session for a player", "shardid username")
{
	uint32 shard;
	if (args.size() != 2 || !NLMISC::fromString(args[0], shard))
		return false;
	closeMailbox(shard, args[1]);
	return true;
}

NLMISC_COMMAND(changeUserName, "change a user's name (guild or player)", "shardid oldname newname")
{
	uint32 shard;
	if (args.size() != 3 || !NLMISC::fromString(args[0], shard))
		return false;
	renameMailbox(shard, args[1], args[2]);
	return true;
}

