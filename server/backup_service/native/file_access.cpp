// Ryzom - MMORPG Framework <http://dev.ryzom.com/projects/ryzom/>
// Copyright (C) 2010  Winch Gate Property Limited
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

#include "backup_file_access.h"

#include "nel/misc/path.h"
#include "nel/misc/mem_stream.h"
#include "nel/misc/file.h"
#include "nel/net/service.h"

#include "game_share/backup_service_messages.h"
#include "server_share/backup_service_itf.h"

#include "backup_service.h"
#include "storage_bridge.h"
#include <cstring>

using namespace NLNET;


NLMISC::CVariable<bool> VerboseLog("backup", "VerboseLog", "Activate verbose logging of BS activity", false);
NLMISC::CVariable<bool> UseTempFile("backup", "UseTempFile", "Flag the use of temporary file for safe write or append operation", true, true);
extern NLMISC::CVariable<std::string> SaveShardRootGameShare;

std::string getBackupFileName(const std::string &filename)
{
	return NLMISC::CPath::standardizePath(SaveShardRootGameShare.get()) + NLMISC::CFile::normalizeRelativePath(filename);
}

namespace
{
	using nel_bridge::bytes;

	extern "C" void acceptBackupBytes(void *ctx, nel_bridge::Bytes data, std::uint32_t timestamp) noexcept
	{
		auto &reply = *static_cast<CBackupMsgReceiveFile *>(ctx);
		const auto size = static_cast<uint32>(data.size);
		reply.FileDescription.FileSize = size;
		reply.FileDescription.FileTimeStamp = timestamp;
		reply.Data.invert();
		std::memcpy(reply.Data.bufferToFill(size), data.data, size);
		reply.Data.invert();
	}

	IFileAccess::TReturnCode result(IFileAccess &access, bs_store::Status status, const char *operation, const std::string &detail)
	{
		using bs_store::Status;
		switch (status)
		{
		case Status::Success:
			access.FailureReason.clear();
			return IFileAccess::Success;
		case Status::Retry:
			if (!detail.empty())
			{
				access.FailureReason = NLMISC::toString("RETRY:%s: file '%s': %s", operation, access.Filename.c_str(), detail.c_str());
				nlwarning("%s", access.FailureReason.c_str());
			}
			return IFileAccess::RetryLater;
		case Status::Minor:
		case Status::Major:
			const bool major = status == Status::Major;
			access.FailureReason = NLMISC::toString("%s_FAILURE:%s: file '%s': %s",
				major ? "MAJOR" : "MINOR", operation, access.Filename.c_str(), detail.c_str());
			nlwarning("%s", access.FailureReason.c_str());
			return major ? IFileAccess::MajorFailure : IFileAccess::MinorFailure;
		}
		return IFileAccess::MajorFailure;
	}
}

// Init File manager
void	CFileAccessManager::init()
{
	_Mode = Normal;
	_StallAllowed = true;
	_Accesses.clear();
}

// Add an access to perform to stack of accesses
void	CFileAccessManager::stackFileAccess(IFileAccess* access)
{
	_Accesses.push_back(access);
}

// Flushes file accesses
void	CFileAccessManager::update()
{
	// while we are in normal mode, and there are still accesses to perform
	while (_Mode == Normal && !_Accesses.empty())
	{
		// get next access
		IFileAccess*				access = _Accesses.front();
		IFileAccess::TReturnCode	rc = access->execute(*this);

		if (rc == IFileAccess::RetryLater)
		{
			// the access is not done and has not failed yet: it stays first, and is executed again by a later update
			break;
		}
		else if (rc == IFileAccess::MajorFailure)
		{
			nlwarning("Failed to execute access to file '%s', setting to STALLED mode", access->Filename.c_str());
			setMode(Stalled, access->FailureReason);
		}
		else
		{
			if (rc == IFileAccess::MinorFailure)
			{
				nlwarning("Minor failure in access to file '%s', access is discarded yet.", access->Filename.c_str());
			}

			_Accesses.pop_front();
			delete access;
		}
	}
}

// Release File manager
void	CFileAccessManager::release()
{
	// An access that waits to be tried again is waited for here: it ends within seconds, done, discarded or as
	// the failure that stalls the manager
	while (_Mode == Normal && !_Accesses.empty())
	{
		update();
		if (_Mode == Normal && !_Accesses.empty())
			NLMISC::nlSleep(50);
	}

	if (!_Accesses.empty())
	{
		nlwarning("WARNING: release asked as file manager still contains pending accesses!");
		nlwarning("DATA WILL BE LOST!!");
	}
}



// Force manager mode
void	CFileAccessManager::setMode(TMode mode, const std::string& reason)
{
	if (mode == _Mode)
		return;

	_Mode = mode;
	_Reason = reason;

	NLNET::CMessage	msgout("STALL_MODE");
	bool			stalled = (_Mode != Normal);
	std::string		reasonstr = _Reason;

	msgout.serial(stalled, reasonstr);
	NLNET::CUnifiedNetwork::getInstance()->send("EGS", msgout);

	if (_Mode == Stalled)
		IService::getInstance()->setCurrentStatus("Stalled");
	else
		IService::getInstance()->clearCurrentStatus("Stalled");

}



// Notify service connection
void	CFileAccessManager::notifyServiceConnection(NLNET::TServiceId serviceId, const std::string& serviceName)
{
	if (serviceName == "EGS" && _Mode == Stalled)
	{
		NLNET::CMessage	msgout("STALL_MODE");
		bool			stalled = true;
		std::string		reason = _Reason;

		msgout.serial(stalled, reason);
		NLNET::CUnifiedNetwork::getInstance()->send(serviceId, msgout);
	}
}



// display stacked accesses
void	CFileAccessManager::displayFileAccesses(NLMISC::CLog& log)
{
	uint	i;
	for (i=0; i<_Accesses.size(); ++i)
	{
		log.displayRawNL("%2d %08p %s %s %s", i, _Accesses[i], _Accesses[i]->Requester.toString().c_str(), _Accesses[i]->Filename.c_str(), _Accesses[i]->FailureReason.c_str());
	}

}

// Remove a file access
void	CFileAccessManager::removeFileAccess(IFileAccess* access)
{
	std::deque<IFileAccess*>::iterator	it;
	for (it=_Accesses.begin(); it!=_Accesses.end(); ++it)
	{
		if ((*it) == access)
		{
			delete (*it);
			_Accesses.erase(it);
			return;
		}
	}
}



IFileAccess::TReturnCode CLoadFile::execute(CFileAccessManager &)
{
	CBackupMsgReceiveFile reply;
	reply.RequestId = RequestId;
	std::string detail;
	const auto root = NLMISC::CPath::standardizePath(SaveShardRootGameShare.get());
	const auto status = bs_store::bs_load(bytes(root), bytes(Filename), FailureMode,
		acceptBackupBytes, &reply, nel_bridge::assign_text, &detail);
	if (status == bs_store::Status::Major)
		return result(*this, status, "LOAD", detail);

	if (reply.FileDescription.FileSize != 0)
	{
		reply.FileDescription.FileName = Filename;
		if (VerboseLog.get())
			nlinfo("Loaded file '%s'", Filename.c_str());
	}

	if (Requester.RequesterType == TRequester::rt_module)
	{
		BS::CBackupServiceClientProxy proxy(Requester.ModuleProxy);
		proxy.loadFileResult(CBackupService::getInstance()->getBackupModule(), RequestId,
			reply.FileDescription.FileName, reply.FileDescription.FileTimeStamp,
			NLNET::TBinBuffer(reply.Data.buffer(), reply.Data.length()));
	}
	else
	{
		NLNET::CMessage message("bs_file");
		reply.serial(message);
		if (Requester.RequesterType == TRequester::rt_service)
			NLNET::CUnifiedNetwork::getInstance()->send(Requester.ServiceId, message);
		else
			Requester.Netbase->send(message, Requester.From);
	}
	return result(*this, status, "LOAD", detail);
}


CWriteFile::CWriteFile(const std::string& filename, const TRequester &requester, uint32 requestid, NLMISC::CMemStream& data)
	: IFileAccess(filename, requester, requestid)
{
	BackupFile = false;
	Append = false;
	CreateDir = true;
	FailureMode = MajorFailureMode;
	m_ReplaceFailures = 0;
	m_NextTryTime = 0;
	uint32 startPos = (uint32)data.getPos();
	uint32 actualLen = data.length()-startPos;
	Data.resize(actualLen);
	// a message can end after the file name: there is then no first byte to take the address of
	if (actualLen != 0)
		memcpy(&(Data[0]), data.buffer() + startPos, actualLen);
}

CWriteFile::CWriteFile(const std::string& filename, const TRequester &requester, uint32 requestid, uint8* data, uint dataSize)
	: IFileAccess(filename, requester, requestid)
{
	BackupFile = false;
	Append = false;
	CreateDir = true;
	FailureMode = MajorFailureMode;
	m_ReplaceFailures = 0;
	m_NextTryTime = 0;
	Data.resize(dataSize);
	if (dataSize != 0)
		memcpy(&(Data[0]), data, dataSize);
}

IFileAccess::TReturnCode CWriteFile::execute(CFileAccessManager &)
{
	std::string detail;
	const auto root = NLMISC::CPath::standardizePath(SaveShardRootGameShare.get());
	const bs_store::WriteOptions options{FailureMode, Append, BackupFile, CreateDir, UseTempFile.get()};
	bs_store::Retry retry{m_ReplaceFailures, m_NextTryTime};
	const auto status = bs_store::bs_write(bytes(root), bytes(Filename), {Data.data(), Data.size()},
		&options, NLMISC::CTime::getLocalTime(), &retry, nel_bridge::assign_text, &detail);
	m_ReplaceFailures = retry.failures;
	m_NextTryTime = retry.next_try;
	if (status == bs_store::Status::Success)
	{
		if (!detail.empty())
			nlwarning("WRITE: can't add file '%s' to the list of new saves: %s", Filename.c_str(), detail.c_str());
		if (VerboseLog.get() && !Data.empty())
			nlinfo("%s %u octets to file '%s'", Append ? "Append" : "Save", uint(Data.size()), Filename.c_str());
	}
	return result(*this, status, "WRITE", detail);
}

IFileAccess::TReturnCode CDeleteFile::execute(CFileAccessManager &)
{
	std::string detail;
	const auto root = NLMISC::CPath::standardizePath(SaveShardRootGameShare.get());
	const auto status = bs_store::bs_delete(bytes(root), bytes(Filename), FailureMode, BackupFile,
		nel_bridge::assign_text, &detail);
	if (status == bs_store::Status::Success && VerboseLog.get())
		nlinfo("Deleted file '%s'", Filename.c_str());
	return result(*this, status, "DELETE", detail);
}


