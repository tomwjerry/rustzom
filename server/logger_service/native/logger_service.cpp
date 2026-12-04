// Ryzom - MMORPG Framework <http://dev.ryzom.com/projects/ryzom/>
// Copyright (C) 2010  Winch Gate Property Limited
//
// This source file has been modified by the following contributors:
// Copyright (C) 2014  Jan BOON (Kaetemi) <jan.boon@kaetemi.be>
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

#include "nel/misc/types_nl.h"
#include <algorithm>
#include <cstring>
#include <deque>
#include <list>
#include <memory>
#include <time.h>
#include "nel/misc/time_nl.h"
#include "nel/misc/thread.h"
#include "nel/misc/common.h"
#include "nel/misc/random.h"
#include "nel/misc/singleton.h"
#include "nel/net/service.h"
#include "nel/net/module.h"
#include "nel/net/module_builder_parts.h"

#include "server_share/logger_service_itf.h"
#include "game_share/inventories.h"
#include "game_share/backup_service_interface.h"
#include "game_share/singleton_registry.h"
#include "game_share/shard_names.h"

#include "logger_service.h"
#include "log_storage.h"
#include "archive_bridge.h"
#include "query_bridge.h"

#ifdef NL_OS_WINDOWS
#	ifndef NL_COMP_MINGW
#		define NOMINMAX
#	endif
#	include <windows.h>
#endif // NL_OS_WINDOWS

using namespace std;
using namespace NLMISC;
using namespace NLNET;
using namespace INVENTORIES;
using namespace LGS;


CVariable<string> LQLState("lgs", "LQLState", "The current Query state", "");
CVariable<uint32> LastFinishedQuery("lgs", "LastFinishedQuery", "The number of the last finished request", 0);
CVariable<string> LogQueryResultFile("lgs", "LogQueryResultFile", "The file used to output the query result", "log_query_result.txt");


extern void admin_modules_forceLink();
void foo()
{
	admin_modules_forceLink();
}

namespace
{
	template <typename Action>
	bool materializeArchive(Action action) noexcept
	{
		try
		{
			action();
			return true;
		}
		catch (...)
		{
			return false;
		}
	}

	TSupportedParamType parameterType(std::uint32_t kind)
	{
		return TSupportedParamType(static_cast<TSupportedParamType::TValues>(kind));
	}

	void loadParamDescs(vector<TParamDesc> &out, lgs_archive::Slice<lgs_archive::Param> params)
	{
		out.resize(params.len);
		for (std::size_t i = 0; i < params.len; ++i)
		{
			const auto &source = params.data[i];
			out[i].setName(nel_bridge::string(source.name));
			out[i].setType(parameterType(source.kind));
			out[i].setList(source.list);
		}
	}

	extern "C" bool loadDefinition(void *context, const lgs_archive::Definition *source) noexcept
	{
		return materializeArchive([&] {
			auto &storage = *static_cast<CLogStorage *>(context);
			auto name = nel_bridge::string(source->name);
			storage._LogDefIndex.emplace(name, storage._LogDefs.size());
			auto &definition = storage._LogDefs.emplace_back();
			definition.setLogName(std::move(name));
			definition.setLogText(nel_bridge::string(source->text));
			definition.setContext(source->context);
			loadParamDescs(definition.getParams(), source->params);
			loadParamDescs(definition.getListParams(), source->lists);
		});
	}

	void loadIndexes(vector<uint32> &out, lgs_archive::Slice<std::uint32_t> indexes)
	{
		if (indexes.len)
			out.assign(indexes.data, indexes.data + indexes.len);
	}

	extern "C" bool loadEntry(void *context, const lgs_archive::Entry *source) noexcept
	{
		return materializeArchive([&] {
			auto &entry = static_cast<CLogStorage *>(context)->_DiskLogEntries.emplace_back();
			entry.LogType = source->kind;
			entry.LogDate = source->date;
			entry.ContextStack = source->depth;
			entry.ShardId = source->shard;
			loadIndexes(entry.ParamIndex, source->params);
			entry.ListParamIndex.resize(source->lists.len);
			for (std::size_t i = 0; i < source->lists.len; ++i)
				loadIndexes(entry.ListParamIndex[i], source->lists.data[i]);
		});
	}

	TParamValue loadValue(TSupportedParamType type, const lgs_archive::Value &value)
	{
		const auto low = static_cast<uint32>(value.bits);
		switch (type.getValue())
		{
		case TSupportedParamType::spt_uint32: return TParamValue(low);
		case TSupportedParamType::spt_uint64: return TParamValue(static_cast<uint64>(value.bits));
		case TSupportedParamType::spt_sint32:
		{
			sint32 decoded;
			std::memcpy(&decoded, &low, sizeof(decoded));
			return TParamValue(decoded);
		}
		case TSupportedParamType::spt_float:
		{
			float decoded;
			std::memcpy(&decoded, &low, sizeof(decoded));
			return TParamValue(decoded);
		}
		case TSupportedParamType::spt_string: return TParamValue(nel_bridge::string(value.text));
		case TSupportedParamType::spt_entityId: return TParamValue(CEntityId(value.bits));
		case TSupportedParamType::spt_sheetId: return TParamValue(CSheetId(low));
		case TSupportedParamType::spt_itemId: return TParamValue(TItemId(value.bits));
		default: throw NLMISC::Exception("Unknown decoded logger parameter type");
		}
	}

	extern "C" bool loadTable(void *context, nel_bridge::Bytes name, std::uint32_t kind,
		lgs_archive::Slice<lgs_archive::Value> values) noexcept
	{
		return materializeArchive([&] {
			const CLogStorage::TLogParamId id{nel_bridge::string(name), parameterType(kind)};
			auto &table = static_cast<CLogStorage *>(context)->_ParamTables[id];
			table.reserve(values.len);
			for (std::size_t i = 0; i < values.len; ++i)
				table.push_back(loadValue(id.ParamType, values.data[i]));
		});
	}

	// Resolvers receive a context pointer but do not need any state today.
	struct CQueryResolverContext
	{
	};

	bool querySheetId(void *, nel_bridge::Bytes name, uint32 *value) noexcept
	{
		*value = CSheetId(nel_bridge::string(name)).asInt();
		return true;
	}

	bool querySheetName(void *, uint32 id, nel_bridge::TextSink sink, void *output) noexcept
	{
		const std::string name = CSheetId(id).toString();
		sink(output, nel_bridge::bytes(name));
		return true;
	}

	bool querySheetText(void *, uint32 id, nel_bridge::TextSink sink, void *output) noexcept
	{
		const std::string name = CSheetId(id).toString(true);
		sink(output, nel_bridge::bytes(name));
		return true;
	}

	bool queryDate(void *, nel_bridge::Bytes text, uint32 *value) noexcept
	{
		struct tm date;
		memset(&date, 0, sizeof(date));
		sscanf(nel_bridge::string(text).c_str(), "%i-%i-%i %i:%i:%i",
			&date.tm_year,
			&date.tm_mon,
			&date.tm_mday,
			&date.tm_hour,
			&date.tm_min,
			&date.tm_sec);
		date.tm_year -= 1900;
		date.tm_mon -= 1;
		date.tm_isdst = -1;
		*value = static_cast<uint32>(mktime(&date));
		return true;
	}

	bool queryShardId(void *, nel_bridge::Bytes name, uint32 *value) noexcept
	{
		*value = CShardNames::getInstance().getShardId(nel_bridge::string(name));
		return true;
	}

	extern "C" void queryWarning(void *, nel_bridge::Bytes text) noexcept
	{
		nlwarning("%s", nel_bridge::string(text).c_str());
	}

	lgs_query::Resolvers queryResolvers()
	{
		return { querySheetId, querySheetName, querySheetText, queryDate, queryShardId };
	}

	struct CQueryDefinitions
	{
		std::deque<std::string> Strings;
		std::vector<lgs_query::Definition> Definitions;
		std::vector<std::vector<lgs_query::Param>> Params;
		std::vector<std::vector<lgs_query::Param>> Lists;

		nel_bridge::Bytes keep(const std::string &text)
		{
			Strings.push_back(text);
			return nel_bridge::bytes(Strings.back());
		}

		lgs_query::Slice<lgs_query::Definition> view() const
		{
			return { Definitions.data(), Definitions.size() };
		}
	};

	void queryDefinitions(const TLogDefinitions &definitions, CQueryDefinitions &set)
	{
		set.Params.resize(definitions.size());
		set.Lists.resize(definitions.size());
		set.Definitions.resize(definitions.size());
		for (std::size_t i = 0; i < definitions.size(); ++i)
		{
			const LGS::TLogDefinition &definition = definitions[i];
			set.Params[i].reserve(definition.getParams().size());
			for (std::size_t j = 0; j < definition.getParams().size(); ++j)
			{
				const LGS::TParamDesc &param = definition.getParams()[j];
				set.Params[i].push_back({ set.keep(param.getName()), param.getType().asIndex() });
			}
			set.Lists[i].reserve(definition.getListParams().size());
			for (std::size_t j = 0; j < definition.getListParams().size(); ++j)
			{
				const LGS::TParamDesc &param = definition.getListParams()[j];
				set.Lists[i].push_back({ set.keep(param.getName()), param.getType().asIndex() });
			}
			set.Definitions[i] = {
				set.keep(definition.getLogName()),
				{ set.Params[i].data(), set.Params[i].size() },
				{ set.Lists[i].data(), set.Lists[i].size() },
			};
		}
	}

	extern "C" void collectArchiveWire(void *context, nel_bridge::Bytes bytes) noexcept
	{
		auto *wire = static_cast<std::vector<uint8> *>(context);
		wire->assign(bytes.data, bytes.data + bytes.size);
	}

	// The optional wire is the archive in TLogInfos form, built from the same
	// decode, so a query does not have to read and decode the file again.
	bool readArchive(const string &filename, CLogStorage &storage, std::vector<uint8> *wire = nullptr)
	{
		CLogStorage decoded;
		const lgs_archive::Sink sink{loadDefinition, loadEntry, loadTable};
		string error;
		if (!lgs_archive::lgs_read_archive(nel_bridge::bytes(filename), &sink, &decoded,
			wire ? collectArchiveWire : nullptr, wire, nel_bridge::assign_text, &error))
		{
			nlwarning("Logger archive '%s': %s", filename.c_str(), error.c_str());
			return false;
		}
		storage = std::move(decoded);
		nldebug("Loaded %u logs from file %s", static_cast<uint>(storage._DiskLogEntries.size()), filename.c_str());
		return true;
	}

	extern "C" void logRecoveryWarning(void *, nel_bridge::Bytes detail) noexcept
	{
		nlwarning("Logger recovery: %s", nel_bridge::string(detail).c_str());
	}
}



uint32 randu32(CRandom &rand, uint32 mod)
{
	uint32 ret = (((uint32)rand.rand(0xffff))<<16)+rand.rand(0xffff);

	return ret % mod;
}

sint32 rands32(CRandom &rand, sint32 mod)
{
	sint32 ret = (((sint32)rand.rand(0xffff))<<16)+rand.rand(0xffff);

	return ret % mod;
}


uint64 randu64(CRandom &rand, uint64 mod)
{
	uint64 ret = (((uint64)randu32(rand, 0xffffffff))<<32)+randu32(rand, 0xffffffff);

	return ret % mod;
}


/** An safe inter-thread communication channel.
 *  Allow safe transmission of object of type T 
 *	from one thread to another (need 2 channel
 *	for a bi-di operation).
 */
template <class T>
class CThreadChannel
{
	/// the object ready to be transfered to the receiver thread
	list<T>		_Datas;

	/// The mutex that protect the object.
	NLMISC::CMutex	_Mutex;

	/// Wait until a data is available or channel empty, 
	/// NB : The is Aquired on exit to be sure that the wait will lock the
	/// available data.
	/// NB : the mutex MUST be aquired before calling wait
	void wait(bool empty)
	{
		// NB : this is a very dirty implementation using a waiting loop.
		// A correct one should use win32 event or unix semaphore for
		// efficiency.

		/// Loop until there is some data to read or no more date
		do 
		{
			_Mutex.leave();
			// begin by a sleep
			nlSleep(100);

			_Mutex.enter();
		} while(_Datas.empty() != empty);

		// exit with mutex acquired
	}

public:

	/// Write data to the channel
	void write(const T &t)
	{
		CAutoMutex<CMutex> mutex(_Mutex);

		_Datas.push_back(t);
	}

	/// Write data to the channel and wait until the value
	/// is read
	void syncWrite(const T &t)
	{
		_Mutex.enter();

		_Datas.push_back(t);

		// loop and wait until the lost is empty, i.e the data just
		// pushed back has been read by another thread.
		wait(true);

		_Mutex.leave();
	}

	/// Read a data. Block if no data available
	T read()
	{
		_Mutex.enter();
		if (_Datas.empty())
		{
			// wait for an object to be available
			wait(false);

			// NB : the mutex is entered by the wait method

		}

		T t = _Datas.front();
		_Datas.pop_front();

		_Mutex.leave();

		return t;
	}

	/// Return true if the channel is empty, i.e there is no data to read
	bool empty()
	{
		CAutoMutex<CMutex> lock(_Mutex);

		return _Datas.empty();
	}

	/// Peek a reference on a data. Block if no data available
	const T &peek()
	{
		_Mutex.enter();
		if (_Datas.empty())
		{
			// wait for an object to be available
			wait(false);

			// NB : the mutex is entered by the wait method

		}

		const T &t = _Datas.front();

		_Mutex.leave();

		return t;
	}

	/// Try to read a data. 
	/// Return true if a data have been read, false otherwise
	bool read(T &result)
	{
		CAutoMutex<CMutex> lock(_Mutex);
		if (_Datas.empty())
		{
			// no data available
			return false;
		}

		result = _Datas.front();
		_Datas.pop_front();

		return true;
	}

	/// Try to read a data if a data is available AND if the predicate is valid.
	/// Return true if a data have been read, false otherwise
	template <class predicate>
	bool read(T &result, const predicate &pred)
	{
		CAutoMutex<CMutex> lock(_Mutex);
		if (_Datas.empty())
		{
			// no data available
			return false;
		}

		if (!pred(_Datas.front()))
		{
			// the predicate is not ok
			return false;
		}

		result = _Datas.front();
		_Datas.pop_front();

		return true;
	}

};



// the logger module
class CLoggerServiceMod 
	:	public CEmptyModuleServiceBehav<CEmptyModuleCommBehav<CEmptySocketBehav<CModuleBase> > >,
		public LGS::CLoggerServiceSkel
{

	typedef map<TModuleProxyPtr, TShardId>	TLogClients;
	// A list of logger client
	TLogClients		_Clients;

	// The log definitions
	TLogDefinitions				_LogDefs;

	typedef map<std::string, size_t>	TLogDefLindex;
	// the log def index
	TLogDefLindex				_LogDefIndex;

	/// the log serial number
	uint32						_LogId;

	/// storage for the log entries
	TLogInfos					_LogInfos;
	std::set<std::string> _MinuteArchives;
	/// 'manual' count of log entry (because list<>.size() id not constant time)
	size_t						_LogInfosSize;

	/// A mutex to protect the access to the log info when the query thread read
	/// the log in memory
	CMutex						_LogMutex;

	/// date of last 'minute' log output
	uint32						_LastMinuteOutput;
	/// date of last 'hourly' consolidation
	uint32						_LastHourlyProcess;

	/// Line counter of current request being written to backup service
	uint32						_WriteLineCounter;
	/// Query number, used to number each query sent to the worker thread.
	uint32						_LastQueryNumber;


	enum
	{
		MinuteDelay = 60,
		HourlyDelay = 60*60,
	};

	enum TQueryCommand
	{
		/// execute a query
		qc_query,
		/// interrupt the current query
		qc_interupt,
		/// Terminate the query thread
		qc_terminate
	};
	struct TThreadCommand
	{
		TQueryCommand	QueryCommand;
		uint32			QueryNumber;
		string			QueryString;
	};

	struct TQueryInterupPred
	{
		bool operator () (const TThreadCommand &command) const
		{
			return command.QueryCommand == qc_interupt;
		}
	};


	friend struct TQueryInterupPred;

	enum TQueryStatus
	{
		/// Normal status report, put in the log output
		qs_log,
		/// push a service state string
		qs_push_state,
		/// pop a service state string
		qs_pop_state,
		/// Set the LQL state variable
		qs_lql_state,

		invalid
	};

	struct TThreadStatus
	{
		NLMISC::CAtomicEnum<TQueryStatus> ThreadStatus;
		string			StatusString;

		TThreadStatus(TQueryStatus	threadStatus, const string &statusString)
			:	ThreadStatus(threadStatus),
				StatusString(statusString)
		{}
	};

	struct TThreadResult
	{
		uint32				QueryNumber;
		string				OutputFilename;
		std::list<string>	*Lines;
	};

	/// A thread channel used by the service to control the query thread
	CThreadChannel<TThreadCommand>	_QueryCommands;
	/// A thread channel used by the query thread to report status string
	CThreadChannel<TThreadStatus>	_QueryStatus;
	/// A thread channel used by the query thread to report query result to be 
	/// stored on disk by the main thread using the backup service interface.
	CThreadChannel<TThreadResult>	_QueryResult;


	/// the thread used to execute the query
	class CQueryThread : public NLMISC::IRunnable
	{
	public:
		CLoggerServiceMod *_LoggerService;

		CQueryThread(CLoggerServiceMod *loggerService)
			:	_LoggerService(loggerService)
		{
		}

		virtual void getName (std::string &result) const NL_OVERRIDE
		{
			result = "QueryThread";
		}

		virtual void run() NL_OVERRIDE
		{
			while (true)
			{
				TThreadCommand tc = _LoggerService->_QueryCommands.read();

				if (tc.QueryCommand == qc_terminate)
					// terminate the thread
					return;

				if (tc.QueryCommand == qc_query)
				{
					// execute a query
					_LoggerService->executeQuery(tc.QueryString, tc.QueryNumber);
				}
			}
		}
	};

	friend class CLoggerServiceMod::CQueryThread;
	/// the query thread
	IThread				*_QueryThread;



public:
	CLoggerServiceMod()
		:	_LogInfosSize(0),
			_LogId(0),
			_LastMinuteOutput(0),
			_LastHourlyProcess(0),
			_LastQueryNumber(0),
			_WriteLineCounter(0),
			_QueryThread(NULL)
	{
		CLoggerServiceSkel::init(this);
	}

	~CLoggerServiceMod() NL_OVERRIDE
	{
		// stop the query thread
		TThreadCommand tc;
		tc.QueryCommand = qc_interupt;
		_QueryCommands.write(tc);

		tc.QueryCommand = qc_terminate;
		_QueryCommands.write(tc);

		// wait thread termination
		_QueryThread->wait();
		// consolidate the last logs
		doHourlyProcess();
	}

	bool initModule(const TParsedCommandLine &initInfo) NL_OVERRIDE
	{
		CModuleBase::initModule(initInfo);
		// Check and eventually process the hourly output of the preceding minute run
		consolidatePreviousFiles();

		// start the query thread
		_QueryThread = IThread::create(new CQueryThread(this));
		_QueryThread->start();

		return true;
	}
	
	void onModuleDown(IModuleProxy *moduleProxy) NL_OVERRIDE
	{
		// check if this is one of our client
		TLogClients::iterator it(_Clients.find(moduleProxy));

		if (it != _Clients.end())
		{
			nlinfo("Logger client '%s' disconnected'", moduleProxy->getModuleName().c_str());

			_Clients.erase(it);
		}
	}

	void onModuleUpdate() NL_OVERRIDE
	{
		uint32 now = CTime::getSecondsSince1970();

		if (now > _LastHourlyProcess+HourlyDelay)
		{
			// do the hourly process

			_LogMutex.enter();
			doHourlyProcess();
			_LogMutex.leave();
			
			// update working time
			_LastHourlyProcess = now;
			_LastMinuteOutput = now;
		}
		if (now > _LastMinuteOutput+MinuteDelay)
		{
			// do the minute output

			_LogMutex.enter();
			writeMinuteCheckpoint(now);
			_LogMutex.leave();

			_LastMinuteOutput = now;
		}

		// check status from query thread
		TThreadStatus status(invalid, string());
		while (_QueryStatus.read(status))
		{
			switch (status.ThreadStatus)
			{
			case qs_log:
				nlinfo("Request Status : %s", status.StatusString.c_str());
				break;
			case qs_push_state:
				IService::getInstance()->setCurrentStatus(status.StatusString);
				break;
			case qs_pop_state:
				IService::getInstance()->clearCurrentStatus(status.StatusString);
				break;
			case qs_lql_state:
				LQLState = status.StatusString;
				break;
			}
		}

		// check the thread result
		if (!_QueryResult.empty())
		{

			// NB : the query result is stored in chunk of 10K lines at a time
			// to reduce packet size to the backup service.
			// counter is used to track the state of the current result writing
			// between module update.

			// the query thread has posted a result, send it to the BS
			const TThreadResult &threadResult = _QueryResult.peek();

			uint32 nbLog = (uint32)threadResult.Lines->size();

			if( _WriteLineCounter != nbLog)
			{
				bool firstBlock = _WriteLineCounter == 0;

				CBackupMsgSaveFile saveFile(BsiGlobal.getRemotePath()+"/"+threadResult.OutputFilename, 
											firstBlock ? CBackupMsgSaveFile::SaveFile : CBackupMsgSaveFile::AppendFile ,
											BsiGlobal);
				saveFile.FileName = threadResult.OutputFilename;

				const char *newLine="\n";

				list<string>::const_iterator first(threadResult.Lines->begin()), last(threadResult.Lines->end());
				for (uint32 localCounter = 0; first != last; ++first, ++localCounter)
				{
					if (localCounter < _WriteLineCounter)
					{
						// skip the first line until we reach the last already saved line
						continue;
					}

					saveFile.DataMsg.serialBuffer((uint8*)&(*first->begin()), (uint)first->size());
					saveFile.DataMsg.serialBuffer((uint8*)newLine, 1);

					++_WriteLineCounter;

					if (saveFile.DataMsg.length() > CBufNetBase::DefaultMaxSentBlockSize/2)
					{
						// segment the output soo that it never exceed the maximum message size allowed
						break;
					}
				}

				LQLState = toString("Writing result logs %u/%u...", _WriteLineCounter+1, nbLog);


				// send the file to the backup service
				if (firstBlock)
				{
					// this is the first part of the file
					BsiGlobal.sendFile(saveFile);
				}
				else
				{
					BsiGlobal.append(saveFile);
				}
			}
			else
			{
				// The last write has been completed during the previous update,
				/// mark the request as terminated.
				// we have finished to write the result
				_WriteLineCounter = 0;

				LastFinishedQuery = threadResult.QueryNumber;

				// consume the data in the channel to unlock the query thread
				_QueryResult.read();
			}
		}
	}

	void serializeLogInfos(TLogInfos::const_iterator begin, CMemStream &wire) const
	{
		nlWrite(wire, serialCont, _LogDefs);
		for (auto it = begin; it != _LogInfos.cend(); ++it)
		{
			nlWrite(wire, serial, it->ShardId);
			nlWrite(wire, serial, it->LogInfo);
		}
	}

	bool writeArchive(TLogInfos::const_iterator begin, bool minutely, std::string &filename) const
	{
		filename.clear();
		if (begin == _LogInfos.cend())
			return true;

		const time_t now = time(nullptr);
		tm local{};
		char stamp[20]{};
		if (localtime_s(&local, &now) != 0 || strftime(stamp, sizeof(stamp), "%Y-%m-%d_%H-%M-%S", &local) != 19)
		{
			nlwarning("Logger archive: cannot format the current time");
			return false;
		}

		try
		{
			CMemStream wire;
			serializeLogInfos(begin, wire);
			const auto root = CLogStorage::getLogRoot();
			std::string error;
			if (!lgs_write_archive(nel_bridge::bytes(root), nel_bridge::bytes(stamp), minutely,
				{wire.buffer(), wire.length()}, nel_bridge::assign_text, &filename, &error))
			{
				nlwarning("Logger archive: %s", error.c_str());
				return false;
			}
		}
		catch (const NLMISC::Exception &error)
		{
			nlwarning("Logger archive serialization failed: %s", error.what());
			return false;
		}
		return true;
	}

	void writeMinuteCheckpoint(uint32 now)
	{
		const auto cutoff = now > MinuteDelay ? now - MinuteDelay : 0;
		bool hasDatedEntry = false;
		auto it = _LogInfos.crbegin();
		for (; it != _LogInfos.crend(); ++it)
		{
			const auto date = it->LogInfo.getTimeStamp();
			if (date == 0 || date == ~uint32(0))
				continue;
			if (date <= cutoff)
				break;
			hasDatedEntry = true;
		}
		std::string filename;
		if (hasDatedEntry && writeArchive(it.base(), true, filename) && !filename.empty())
			_MinuteArchives.insert(filename);
	}

	void doHourlyProcess()
	{
		std::string filename;
		if (!writeArchive(_LogInfos.cbegin(), false, filename) || filename.empty())
			return;

		// Checkpoints are redundant only after the hourly archive has committed.
		for (auto it = _MinuteArchives.begin(); it != _MinuteArchives.end(); )
		{
			if (CFile::deleteFile(*it))
				it = _MinuteArchives.erase(it);
			else
				++it;
		}
		_LogInfos.clear();
		_LogInfosSize = 0;
	}


	/// Recover complete minute checkpoints left by a previous run.
	void consolidatePreviousFiles()
	{
		const auto root = CLogStorage::getLogRoot();
		const auto count = lgs_archive::lgs_recover_archives(nel_bridge::bytes(root), logRecoveryWarning, nullptr);
		if (count)
			nlinfo("Logger recovered %u minute checkpoints", static_cast<uint>(count));
	}


	///////////////////////////////////////////////////////////////////////////
	/////    CLoggetServiceSkel implementation    /////////////////////////////
	///////////////////////////////////////////////////////////////////////////


	// A logger client register itself wy providing it's definition of 
	// the log content. It is mandatory that ALL client share
	// Exactly the same definition of log.
	virtual void registerClient(NLNET::IModuleProxy *sender, uint32 shardId, const std::vector < TLogDefinition > &logDef) NL_OVERRIDE
	{
		CAutoMutex<CMutex> lock(_LogMutex);
		// check that the client use the correct log format
		if (_LogDefs.empty() || _Clients.empty())
		{
			// clear any log still in memory
			// TODO : finish close the current log file
			_LogInfos.clear();
			_LogInfosSize = 0;


			// this is the first client, or no other client connected, it define the format
			_LogDefs = logDef;

			// init the index
			_LogDefIndex.clear();
			for (uint i=0; i<_LogDefs.size(); ++i)
			{
				_LogDefIndex.insert(make_pair(_LogDefs[i].getLogName(), i));
			}
		}
		else
		{
			if (_LogDefs != logDef)
			{

				// this client use a different format, reject him
				nlwarning("Client %s from shard %u connect with a different log format!",
					sender->getModuleName().c_str(),
					shardId);

				// make the information visible to admins
				IService::getInstance()->addStatusTag("INVALID_CLIENT");

				return;
			}
		}

		// ok, store it in the client base
		_Clients.insert(make_pair(sender, shardId));
	}

	// A client send a log
	virtual void reportLog(NLNET::IModuleProxy *sender, const std::vector < TLogInfo > &logInfos) NL_OVERRIDE
	{
		CAutoMutex<CMutex> lock(_LogMutex);
		// 1st check that the client is allowed
		TLogClients::iterator it = _Clients.find(sender);
		if (it == _Clients.end())
		{
			// ignoring log of unidentified or rejected client
			nlinfo("Ignoring log from 's'", sender->getModuleName().c_str());
			return;
		}

		// for each log received 
		for (uint l=0; l<logInfos.size(); ++l)
		{
			const TLogInfo &logInfo = logInfos[l];
			// 2nd find the log desc
			TLogDefLindex::iterator logDefIt = _LogDefIndex.find(logInfo.getLogName());
			if (logDefIt == _LogDefIndex.end())
			{
				nlwarning("Service '%s' send unknown log named '%s'", 
					sender ? sender->getModuleName().c_str() : "NULL", 
					logInfo.getLogName().c_str());
				return;
			}
			
			// 3rd validate the parameter list
			nlassert(logDefIt->second < _LogDefs.size());
			const TLogDefinition &ld = _LogDefs[logDefIt->second];
			
			if (logInfo.getParams().size() != ld.getParams().size())
			{
				nlwarning("Service '%s' send log '%s' with %u param instead of %u", 
					sender ? sender->getModuleName().c_str() : "NULL", 
					logInfo.getLogName().c_str(),
					logInfo.getParams().size(),
					ld.getParams().size());
				return;
			}
			if (logInfo.getListParams().size() != ld.getListParams().size())
			{
				nlwarning("Service '%s' send log '%s' with %u listParam instead of %u", 
					sender ? sender->getModuleName().c_str() : "NULL", 
					logInfo.getLogName().c_str(),
					logInfo.getListParams().size(),
					ld.getListParams().size());
				return;
			}
			for (uint i=0; i<ld.getParams().size(); ++i)
			{
				if (ld.getParams()[i].getType() != logInfo.getParams()[i].getType())
				{
					nlwarning("Service '%s' send log '%s' with %uth param (%s) of type %s instead of %s", 
						sender ? sender->getModuleName().c_str() : "NULL", 
						logInfo.getLogName().c_str(),
						i+1,
						ld.getParams()[i].getName().c_str(),
						logInfo.getParams()[i].getType().toString().c_str(),
						ld.getParams()[i].getType().toString().c_str());
					return;
				}
			}
			for (uint i=0; i<ld.getListParams().size(); ++i)
			{
				const LGS::TListParamValues &values = logInfo.getListParams()[i];
				std::list < LGS::TParamValue >::const_iterator first(values.getParams().begin()), last(values.getParams().end());
				for (uint j=0; first != last; ++first, ++j)
				{
					if (ld.getListParams()[i].getType() != first->getType())
					{
						nlwarning("Service '%s' send log '%s' with %uth listParam (%s) of type %s instead of %s", 
							sender ? sender->getModuleName().c_str() : "NULL", 
							logInfo.getLogName().c_str(),
							i+1,
							ld.getParams()[i].getName().c_str(),
							first->getType().toString().c_str(),
							ld.getParams()[i].getType().toString().c_str());
						return;
					}
				}
			}
			
			
			// 4st store the log
			_LogInfos.push_back(TLogEntry());
			++_LogInfosSize;
			_LogInfos.back().LogId = _LogId++;
			_LogInfos.back().ShardId = it->second;
			_LogInfos.back().LogInfo = logInfo;
		}
	}

	struct CQueryRenderContext
	{
		const CLogStorage *Storage;
		uint32 Now;
		list<string> *Result;
	};

	static bool queryRenderEntry(void *context, uint32 id) noexcept
	{
		CQueryRenderContext &render = *static_cast<CQueryRenderContext *>(context);
		const CLogStorage &ls = *render.Storage;
		if (id >= ls._DiskLogEntries.size())
			return false;

		const CLogStorage::TDiskLogEntry &dle = ls._DiskLogEntries[id];
		const LGS::TLogDefinition &logDef = ls._LogDefs[dle.LogType];

		CSString logLine;
		logLine.reserve(256);

		string shardName = CShardNames::getInstance().getShardName(dle.ShardId);
		if (shardName.empty())
			logLine << "ShardId="<<dle.ShardId<<":";
		else
			logLine << "ShardId="<<shardName<<":";

		for (uint i=0; i<dle.ContextStack; ++i)
			logLine << "\t";


		if (dle.LogDate == 0)
			logLine << "OpenContext "<<logDef.getLogName()<<":"<<logDef.getLogText()<<":";
		else if (dle.LogDate == ~0)
			logLine << "CloseContext "<<logDef.getLogName()<<":";
		else
			logLine << formatDate(dle.LogDate)<< "("<<CTime::getHumanRelativeTime(render.Now-dle.LogDate)<< "):"<<logDef.getLogName()<<":"<<logDef.getLogText()<<":";

		for (uint j=0; j<dle.ParamIndex.size(); ++j)
		{
			const LGS::TParamDesc &paramDesc = logDef.getParams()[j];
			CLogStorage::TLogParamId lpi;
			lpi.ParamName = paramDesc.getName();
			lpi.ParamType = paramDesc.getType();
			nlassert(ls._ParamTables.find(lpi) != ls._ParamTables.end());
			if (lpi.ParamType == LGS::TSupportedParamType::spt_string)
				logLine << " "<<paramDesc.getName()<<"=\""<<ls._ParamTables.find(lpi)->second[dle.ParamIndex[j]].toString()<<"\"";
			else
				logLine << " "<<paramDesc.getName()<<"="<<ls._ParamTables.find(lpi)->second[dle.ParamIndex[j]].toString();
		}
		for (uint j=0; j<dle.ListParamIndex.size(); ++j)
		{
			const LGS::TParamDesc &paramDesc = logDef.getListParams()[j];
			CLogStorage::TLogParamId lpi;
			lpi.ParamName = paramDesc.getName();
			lpi.ParamType = paramDesc.getType();
			nlassert(ls._ParamTables.find(lpi) != ls._ParamTables.end());
			logLine << " "<<paramDesc.getName()<<"=";

			for (uint k=0; k<dle.ListParamIndex[j].size(); ++k)
			{
				if (lpi.ParamType == LGS::TSupportedParamType::spt_string)
					logLine << "\""<<ls._ParamTables.find(lpi)->second[dle.ListParamIndex[j][k]].toString()<<"\"";
				else
					logLine << ls._ParamTables.find(lpi)->second[dle.ListParamIndex[j][k]].toString();
				if (k < dle.ListParamIndex[j].size()-1)
					logLine << ", ";
			}
		}
		render.Result->push_back(string());
		render.Result->back().swap(logLine);
		return true;
	}

	void reportQueryError(const std::string &query, uint32 position, const std::string &error)
	{
		_QueryStatus.write(TThreadStatus(qs_log, toString("Error will parsing query near char %u : %s", position+1, error.c_str())));
		_QueryStatus.write(TThreadStatus(qs_log, query));
		CSString caret;
		for (uint i=0; i<position; ++i)
			caret << " ";
		caret << "^";
		_QueryStatus.write(TThreadStatus(qs_log, caret));
	}

	bool queryLogsWire(const std::string &queryString, nel_bridge::Bytes wire, const CLogStorage &ls,
		list<string> &result, uint32 &totalLogParsed, uint32 &totalLogSelected, uint32 &totalLogOutput)
	{
		const uint32 now = CTime::getSecondsSince1970();
		CQueryRenderContext render{ &ls, now, &result };
		const lgs_query::Output output{ queryRenderEntry };
		lgs_query::Counts counts{};
		CQueryResolverContext resolverContext{};
		const lgs_query::Resolvers resolvers = queryResolvers();
		std::string error;
		uint32 errorPosition = 0;
		if (!lgs_query::lgs_query_run_wire(nel_bridge::bytes(queryString), now, wire,
			&resolvers, &resolverContext, &output, &render, &counts, queryWarning, nullptr,
			nel_bridge::assign_text, &error, &errorPosition))
		{
			// Report it like the legacy parser errors, and drop the query so a
			// partial result is never written as if it were complete.
			reportQueryError(queryString, errorPosition, error);
			return false;
		}
		totalLogParsed += counts.parsed;
		totalLogSelected += counts.selected;
		totalLogOutput += counts.output;
		return true;
	}

	void executeQuery(std::string query, uint32 queryNumber)
	{
		_QueryStatus.write(TThreadStatus(qs_pop_state, "ErrorWritingQueryResult"));
		_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Starting executing query %u", queryNumber)));

		// Compile once against the live definitions for the options and the time
		// line; every archive is compiled again against its own definitions.
		CQueryDefinitions definitions;
		queryDefinitions(_LogDefs, definitions);
		lgs_query::Slice<lgs_query::Definition> definitionView = definitions.view();
		CQueryResolverContext resolverContext{};
		const lgs_query::Resolvers resolvers = queryResolvers();
		std::string queryError;
		uint32 queryErrorPosition = 0;
		lgs_query::Query *queryHandle = lgs_query::lgs_query_compile(
			nel_bridge::bytes(query), CTime::getSecondsSince1970(), &definitionView,
			&resolvers, &resolverContext, queryWarning, nullptr,
			nel_bridge::assign_text, &queryError, &queryErrorPosition);
		if (queryHandle == nullptr)
		{
			reportQueryError(query, queryErrorPosition, queryError);
			return;
		}
		std::unique_ptr<lgs_query::Query, void (*)(lgs_query::Query *)> queryGuard(queryHandle, lgs_query::lgs_query_free);

		// prepare the output file
		std::string outputPrefix;
		lgs_query::lgs_query_output_prefix(queryHandle, nel_bridge::assign_text, &outputPrefix);
		string outputFile = outputPrefix+LogQueryResultFile.get();
		FILE *fp = nlfopen(outputFile, "wt");;
		if (fp == NULL)
		{
			_QueryStatus.write(TThreadStatus(qs_push_state, "ErrorWritingQueryResult"));
			_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Failed to open output file '%s'", outputFile.c_str())));
			return;
		}
		fclose(fp);

		list<string> result;
		{
			uint32 totalLogParsed =0;
			uint32 totalLogSelected =0;
			uint32 totalLogOutput =0;
			uint32 totalFileSelected =0;
			uint32 totalFileFound =0;

			// write the query at the start of the result set
			result.push_back(query);
			result.push_back(string("================================================================================"));

			std::vector<lgs_query::TimeSlice> timeLine(lgs_query::lgs_query_timeline(queryHandle, nullptr, 0));
			if (!timeLine.empty())
				lgs_query::lgs_query_timeline(queryHandle, timeLine.data(), timeLine.size());

			if (timeLine.empty())
			{
				_QueryStatus.write(TThreadStatus(qs_log, toString("No valid time line defined")));
				return;
			}

			if (timeLine.size() == 1 && timeLine[0].start == 0 && timeLine[0].end == ~0u)
			{
				_QueryStatus.write(TThreadStatus(qs_log, toString("No LogDate specified, request will be limited to the last 24 hours files")));
				// no time range defined, force a 24 hours time line

				result.push_back(string("WARNING : last 24 hours only : no time predicate found, result is automaticaly limited to last day"));
				result.push_back(string("================================================================================"));

				// set start date to yesterday
				timeLine[0].start = CTime::getSecondsSince1970()-60*60*24;
			}

			_QueryStatus.write(TThreadStatus(qs_push_state, "Querying"));
			/// dump the time line
			for (uint i=0; i<timeLine.size(); ++i)
			{
				nlinfo("TimeLine item %2u : [%s - %s)", i, formatDate(timeLine[i].start).c_str(), formatDate(timeLine[i].end).c_str());
			}

			time_t now = CTime::getSecondsSince1970();

			vector<string>	files;
			CPath::getPathContent(CLogStorage::getLogRoot(), false, false, true, files, NULL, true);

			vector<pair<uint32, uint32>> datedFiles;

			for (uint i=0; i<files.size(); ++i)
			{
				if (files[i].size() >= 7 && files[i].substr(files[i].size()-7) == ".binlog"
					&& files[i].find("hourly_") != string::npos)
				{
					// extract the date from the file name
					string fileName = CFile::getFilenameWithoutExtension(files[i]);

					struct tm fileDate;
					memset(&fileDate, 0, sizeof(fileDate));
					int nbField = sscanf(fileName.c_str(), "hourly_%u-%u-%u_%u-%u-%u", 
						&fileDate.tm_year,
						&fileDate.tm_mon,
						&fileDate.tm_mday,
						&fileDate.tm_hour,
						&fileDate.tm_min,
						&fileDate.tm_sec
						);

					if (nbField != 6)
					{
						nlwarning("Invalid log file '%s' found in log directory", fileName.c_str());
						continue;
					}

					++totalFileFound;

					// adjust the year offset
					fileDate.tm_year -= 1900;
					// adjust month
					fileDate.tm_mon -= 1;
					// let the CRunt time compute the daylight saving offset
					fileDate.tm_isdst  = -1;

					datedFiles.emplace_back(static_cast<uint32>(mktime(&fileDate)), i);
				}
			}
			sort(datedFiles.begin(), datedFiles.end());
			vector<uint32> selectedFiles;
			uint32 previousDate = 0;
			uint32 currentDate = 0;
			for (const auto &[date, i] : datedFiles)
			{
				if (date != currentDate)
				{
					previousDate = currentDate;
					currentDate = date;
				}
				const auto fileName = CFile::getFilenameWithoutExtension(files[i]);
				for (const auto &range : timeLine)
				{
					const bool overlaps = date >= range.start && previousDate <= range.end;
					nlinfo("File %s from (%s to %s] is %s in the range [%s - %s)",
						fileName.c_str(),
						formatDate(previousDate).c_str(),
						formatDate(date).c_str(),
						overlaps ? "accepted" : "REJECTED",
						formatDate(range.start).c_str(),
						formatDate(range.end).c_str());
					if (overlaps)
					{
						selectedFiles.push_back(i);
						break;
					}
				}
			}

			totalFileSelected = static_cast<uint32>(selectedFiles.size());
			// now, do the real job, query inside each selected file in ascending date order
			for (uint counter = 0; counter < selectedFiles.size(); ++counter)
			{
				_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Reading log file %u/%u", counter + 1, totalFileSelected)));

				CLogStorage ls;
				std::vector<uint8> wire;
				if (!readArchive(files[selectedFiles[counter]], ls, &wire))
					continue;

				// check the timeline limits
				if (!ls._DiskLogEntries.empty() 
					&& 
						(ls._DiskLogEntries.begin()->LogDate >  timeLine.rbegin()->end
						|| ls._DiskLogEntries.rbegin()->LogDate <  timeLine.begin()->start)
						)
				{
					// no log can match inside this file
					continue;
				}

				_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Processing log file %u/%u", counter + 1, totalFileSelected)));
				if (!queryLogsWire(query, {wire.data(), wire.size()}, ls, result, totalLogParsed, totalLogSelected, totalLogOutput))
					goto endQuery;

				// check the command channel for interrupt request
				TThreadCommand qs;
				if (_QueryCommands.read(qs, TQueryInterupPred()))
				{
					_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Query %u interrupted", queryNumber)));
					goto endQuery;
				}
			}

			// process the log not saved (i.e the logs only in memory)
			{
				CLogStorage ls(_LogDefs);
				CMemStream wire;
				{
					CAutoMutex<CMutex> lock(_LogMutex);
					_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Processing %u logs still in memory...", _LogInfosSize)));
					
					TLogInfos::const_iterator first(_LogInfos.begin()), last(_LogInfos.end());
					for (; first != last; ++first)
					{
						ls.storeLog(*first);
					}
					serializeLogInfos(_LogInfos.cbegin(), wire);
				}

				if (!queryLogsWire(query, {wire.buffer(), wire.length()}, ls, result, totalLogParsed, totalLogSelected, totalLogOutput))
					goto endQuery;

				// check the command channel for interrupt request
				TThreadCommand qs;
				if (_QueryCommands.read(qs, TQueryInterupPred()))
				{
					_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Query %u interrupted", queryNumber)));
					goto endQuery;
				}
			}

			uint32 afterSelect = CTime::getSecondsSince1970();
	
			_QueryStatus.write(TThreadStatus(qs_pop_state, "Querying"));
			_QueryStatus.write(TThreadStatus(qs_push_state, "WritingResult"));


			result.push_back("===============================================================================");
			result.push_back("Query stats :");
			result.push_back(toString("%u log files found, %u log file read", totalFileFound, totalFileSelected));
			result.push_back(toString("%u log parsed, %u log selected, %u log written to output", totalLogParsed, totalLogSelected, totalLogOutput));


			/// output the result
			{

				TThreadResult threadResult;
				threadResult.OutputFilename = outputFile;
				threadResult.QueryNumber = queryNumber;
				threadResult.Lines = &result;

				// write the result in the channel and block until the main thread
				// has read it.
				_QueryResult.syncWrite(threadResult);

			}

			_QueryStatus.write(TThreadStatus(qs_log, toString("Selected %u logs in %u seconds, %u seconds to output result", totalLogSelected, afterSelect-now, CTime::getSecondsSince1970()-afterSelect)));

			_QueryStatus.write(TThreadStatus(qs_lql_state, toString("Finished query %u", queryNumber)));

		}

endQuery:
		_QueryStatus.write(TThreadStatus(qs_pop_state, "Querying"));
		_QueryStatus.write(TThreadStatus(qs_pop_state, "WritingResult"));

	}


	/*************************************************************************/
	/* Commands handler														 */
	/*************************************************************************/
	NLMISC_COMMAND_HANDLER_TABLE_EXTEND_BEGIN(CLoggerServiceMod, CModuleBase)
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, dump, "Dump the module internal state", "");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, displayLog, "Display the last log entries", "[duration(s)=10]");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, fillTestLog, "Fill the logger with some test log. Logger must be just started with no clients", "");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, queryLogs, "Test the query parser", "<a full query>");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, interruptQuery, "Stop the current running query", "");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, saveLogs, "Save the logs", "");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, loadLogs, "Load a log file", "<filename>");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, displayLogFormat, "Display the format of log", "");
		NLMISC_COMMAND_HANDLER_ADD(CLoggerServiceMod, generateManyLogs, "Generate a big number of random logs", "<nbLogsToGenerate> <nbOutputFile>");
	NLMISC_COMMAND_HANDLER_TABLE_END

	NLMISC_CLASS_COMMAND_DECL(generateManyLogs)
	{
		CRandom rand;
		rand.srand(CTime::getSecondsSince1970());


		if (args.size() != 2)
			return false;

		if (_LogDefs.size() == 0)
		{
			log.displayNL("Can't generate log because no log definition found");
			return true;
		}
		
		uint32 nbLogs, nbFiles;
		NLMISC::fromString(args[0], nbLogs);
		NLMISC::fromString(args[1], nbFiles);

		if (nbLogs == 0 || nbFiles == 0)
		{
			log.displayNL("Invalid parameters");
			return false;
		}

		uint32 nbLogsPerFile = nbLogs / nbFiles;

		/// Build the table of 'random' value
		vector<CEntityId> entityIds;
		for (uint i=0; i<25000; ++i)
		{
			entityIds.push_back(CEntityId(0, randu64(rand, UINT64_CONSTANT(0xffffffffffffffff)), 0, 0));
		}
		vector<INVENTORIES::TItemId> itemIds;
		for (uint i=0; i<60000; ++i)
		{
			itemIds.push_back(INVENTORIES::TItemId(randu64(rand, UINT64_CONSTANT(0xffffffffffffffff))));
		}

		std::vector <CSheetId> allSheets;
		CSheetId::buildIdVector(allSheets);

		vector<CSheetId> sheetIds;
		for (uint i=0; i<3000; ++i)
		{
			sheetIds.push_back(allSheets[randu32(rand, (uint32)allSheets.size())]);
		}


		for (uint i=0; i<nbFiles; ++i)
		{
			vector<uint32>	contextStack;
			log.displayNL("Generating log file %u/%u", i+1, nbFiles);
			for (uint j=0; j<nbLogsPerFile; ++j)
			{
				if (j%1000 == 0)
					log.displayNL("Generating log entry %u/%u", j+1, nbLogsPerFile);

				if (!contextStack.empty()
					&& randu32(rand, 5) < contextStack.size())
				{
					LGS::TLogDefinition &ld = _LogDefs[contextStack.back()];
					// unstack a level of context
					TLogEntry le;
					le.LogInfo.setLogName(ld.getLogName());
					le.LogInfo.setTimeStamp(~0);
					le.ShardId = 666;
					le.LogId = _LogId++;
					_LogInfos.push_back(le);

					contextStack.pop_back();
				}
				else
				{
					// select a random log type
					uint32 logType = randu32(rand, (uint32)_LogDefs.size());

					LGS::TLogDefinition &ld = _LogDefs[logType];

					if (ld.getContext())
					{
						// this is a context log, stack a context
						TLogEntry le;
						le.LogInfo.setLogName(ld.getLogName());
						le.LogInfo.setTimeStamp(0);
						le.ShardId = 666;
						le.LogId = _LogId++;
						_LogInfos.push_back(le);
						contextStack.push_back(logType);
					}
					else
					{
						// this is a normal log, build a random list of parameter
						TLogEntry le;
						le.LogInfo.setLogName(ld.getLogName());
						le.LogInfo.setTimeStamp(CTime::getSecondsSince1970());;
						le.ShardId = 666;
						le.LogId = _LogId++;

						le.LogInfo.getParams().reserve(ld.getParams().size());
						for (uint k=0; k<ld.getParams().size(); ++k)
						{
							LGS::TParamDesc &pd = ld.getParams()[k];

							switch (pd.getType().getValue())
							{
							case LGS::TSupportedParamType::spt_uint32:
								le.LogInfo.getParams().push_back(TParamValue(randu32(rand, 0xffffffff)));
								break;
							case LGS::TSupportedParamType::spt_uint64:
								le.LogInfo.getParams().push_back(TParamValue(randu64(rand, UINT64_CONSTANT(0xffffffffffffffff))));
								break;
							case LGS::TSupportedParamType::spt_sint32:
								le.LogInfo.getParams().push_back(TParamValue(rands32(rand, 0xffffffff)));
								break;
							case LGS::TSupportedParamType::spt_float:
								le.LogInfo.getParams().push_back(TParamValue(rand.frand()*1000.0f));
								break;
							case LGS::TSupportedParamType::spt_string:
								{
									char buffer[2];
									buffer[1] =0;
									buffer[0] = 32+(char)rand.rand(96);
									le.LogInfo.getParams().push_back(TParamValue(string(buffer)));
								}
								break;
							case LGS::TSupportedParamType::spt_entityId:
								le.LogInfo.getParams().push_back(TParamValue(entityIds[randu32(rand, (uint32)entityIds.size())]));
								break;
							case LGS::TSupportedParamType::spt_sheetId:
								le.LogInfo.getParams().push_back(TParamValue(sheetIds[randu32(rand, (uint32)sheetIds.size())]));
								break;
							case LGS::TSupportedParamType::spt_itemId:
								le.LogInfo.getParams().push_back(TParamValue(itemIds[randu32(rand, (uint32)itemIds.size())]));
								break;
							}
						}

						le.LogInfo.getListParams().resize(ld.getListParams().size());
						for (uint k=0; k<ld.getListParams().size(); ++k)
						{
							LGS::TParamDesc &pd = ld.getListParams()[k];
							uint32 listSize = randu32(rand, 20);

							TListParamValues &lpv = le.LogInfo.getListParams()[k];

							for (uint l=0; l<listSize; ++l)
							{
								switch (pd.getType().getValue())
								{
								case LGS::TSupportedParamType::spt_uint32:
									lpv.getParams().push_back(TParamValue(randu32(rand, 0xffffffff)));
									break;
								case LGS::TSupportedParamType::spt_uint64:
									lpv.getParams().push_back(TParamValue(randu64(rand, UINT64_CONSTANT(0xffffffffffffffff))));
									break;
								case LGS::TSupportedParamType::spt_sint32:
									lpv.getParams().push_back(TParamValue(rands32(rand, 0xffffffff)));
									break;
								case LGS::TSupportedParamType::spt_float:
									lpv.getParams().push_back(TParamValue(rand.frand()*1000.0f));
									break;
								case LGS::TSupportedParamType::spt_string:
									{
										char buffer[2];
										buffer[1] =0;
										buffer[0] = 32+(char)rand.rand(96);
										lpv.getParams().push_back(TParamValue(string(buffer)));
									}
									break;
								case LGS::TSupportedParamType::spt_entityId:
									lpv.getParams().push_back(TParamValue(entityIds[randu32(rand, (uint32)entityIds.size())]));
									break;
								case LGS::TSupportedParamType::spt_sheetId:
									lpv.getParams().push_back(TParamValue(sheetIds[randu32(rand, (uint32)sheetIds.size())]));
									break;
								case LGS::TSupportedParamType::spt_itemId:
									lpv.getParams().push_back(TParamValue(itemIds[randu32(rand, (uint32)itemIds.size())]));
									break;
								}
							}
						}

						_LogInfos.push_back(le);
					}
				}

			}

			// empty the context stack
			while (!contextStack.empty())
			{
				LGS::TLogDefinition &ld = _LogDefs[contextStack.back()];
				// unstack a level of context
				TLogEntry le;
				le.LogInfo.setLogName(ld.getLogName());
				le.LogInfo.setTimeStamp(~0);
				le.ShardId = 666;
				le.LogId = _LogId++;
				_LogInfos.push_back(le);

				contextStack.pop_back();
			}

			log.displayNL("Writing log file %u/%u", i+1, nbFiles);
			doHourlyProcess();

			// wait at least one second before continuing
			nlSleep(1000);
		}

		return true;
	}


	NLMISC_CLASS_COMMAND_DECL(interruptQuery)
	{
		TThreadCommand tc;
		tc.QueryCommand = qc_interupt;
		_QueryCommands.write(tc);

		log.displayNL("Query interruption sent.");

		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(displayLogFormat)
	{
		set<string> allParamNames;
		log.displayNL("Definition of %5u logs :", _LogDefs.size());
		log.displayNL("--------------------------", _LogDefs.size());
		for (uint i=0; i<_LogDefs.size(); ++i)
		{
			const TLogDefinition &ld = _LogDefs[i];

			log.displayNL("LogName=%s, Text=%s, %u parameters, %u list parameters", 
				ld.getLogName().c_str(), 
				ld.getLogText().c_str(), 
				ld.getParams().size(),
				ld.getListParams().size());

			if (!ld.getParams().empty())
			{
				for (uint j=0; j<ld.getParams().size(); ++j)
				{
					const TParamDesc&pd = ld.getParams()[j];
					log.display("  ParamName=%s, Type=%s", pd.getName().c_str(), pd.getType().toString().c_str());

					allParamNames.insert(pd.getName());
				}
				log.displayNL("");
			}
			if (!ld.getListParams().empty())
			{
				log.displayNL("  List params :");
				for (uint j=0; j<ld.getListParams().size(); ++j)
				{
					const TParamDesc&pd = ld.getListParams()[j];
					log.display("  ParamName=%s, Type=%s", pd.getName().c_str(), pd.getType().toString().c_str());

					allParamNames.insert(pd.getName());
				}
				log.displayNL("");
			}
		}
		log.displayNL("");
		log.displayNL("List of all param name :", _LogDefs.size());
		log.displayNL("------------------------", _LogDefs.size());

		set<string>::iterator first(allParamNames.begin()), last(allParamNames.end());
		CSString line;
		for (; first != last; ++first)
		{
			line << *first << "  ";
			if (line.size() > 80)
			{
				log.displayNL("%s", line.c_str());
				line = "";
			}
		}
		if (!line.empty())
			log.displayNL("%s", line.c_str());


		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(loadLogs)
	{
		if (args.size() != 1)
			return false;

		CLogStorage ls;
		if (!readArchive(args[0], ls))
			return false;

		ls.dumpLogs(log);

		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(saveLogs)
	{
		CAutoMutex<CMutex> lock(_LogMutex);
		std::string filename;
		if (!writeArchive(_LogInfos.cbegin(), false, filename))
		{
			log.displayNL("Logger archive could not be saved");
			return false;
		}
		if (!filename.empty())
		{
			CLogStorage reader;
			if (!readArchive(filename, reader))
				return false;
			reader.dumpLogs(log);
		}
		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(queryLogs)
	{
		if (args.size() == 1 && args[0] == "help")
		{
			// output the LQL documentation
			CConfigFile::CVar *var = IService::getInstance()->ConfigFile.getVarPtr("LogQueryLanguageHelp");
			if (var == NULL)
			{
				log.displayNL("Can't find documentation !");
				return true;
			}

			for (uint i=0; i<var->size(); ++i)
			{
				log.displayNL("%s", var->asString(i).c_str());
			}

			return true;
		}
		string query = rawCommandString.substr(rawCommandString.find(" "));

		TThreadCommand tc;
		tc.QueryCommand = qc_query;
		tc.QueryNumber = ++_LastQueryNumber;
		tc.QueryString = query;

		_QueryCommands.write(tc);

		log.displayNL("Started query %u", _LastQueryNumber);

		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(dump)
	{
		NLMISC_CLASS_COMMAND_CALL_BASE(CModuleBase, dump);

		log.displayNL("-----------------------------");
		log.displayNL("Dumping logger service :");
		log.displayNL("-----------------------------");


		log.displayNL("There is %u connected and accepted clients :", _Clients.size());
		TLogClients::iterator first(_Clients.begin()), last(_Clients.end());
		for (; first != last; ++first)
		{
			IModuleProxy *proxy = first->first;
			TShardId shardId = first->second;
			log.displayNL("  Client : '%s' for shard %u", 
				proxy? proxy->getModuleName().c_str() : "NULL", 
				shardId);
		}

		log.displayNL("There are %u log entry in memory.", _LogInfosSize);

		return true;
	}

	
	NLMISC_CLASS_COMMAND_DECL(displayLog)
	{
		CAutoMutex<CMutex> lock(_LogMutex);

		uint32 now = CTime::getSecondsSince1970();
		uint32 nbSec = 10;
		if (args.size() > 0)
			NLMISC::fromString(args[0], nbSec);

		std::string tabs;

		TLogInfos::reverse_iterator rit = _LogInfos.rbegin();
		// advance cursor up to the requested time
		while (rit != _LogInfos.rend() 
			&& (rit->LogInfo.getTimeStamp() == 0 
				|| rit->LogInfo.getTimeStamp() == ~0 
				|| rit->LogInfo.getTimeStamp()+nbSec > now))
			++rit;

		// now convert to forward iterator
		TLogInfos::iterator it = rit.base();


		while (it != _LogInfos.end() 
			&& (it->LogInfo.getTimeStamp() == 0 
				|| it->LogInfo.getTimeStamp() == ~0 
				|| it->LogInfo.getTimeStamp()+nbSec > now))
		{
			const TLogInfo &li = it->LogInfo;

			// retrieve the log definition
			size_t index = _LogDefIndex[li.getLogName()];
			nlassert(index < _LogDefs.size());
			const TLogDefinition &ld = _LogDefs[index];

			if (li.getTimeStamp() == 0)
			{
				log.displayNL("%sOpening log context %s", tabs.c_str(), ld.getLogName().c_str());
				tabs += '\t';
			}
			else if (li.getTimeStamp() == ~0)
			{
				tabs.erase(tabs.size()-1);
				log.displayNL("%sClosing log context %s", tabs.c_str(), ld.getLogName().c_str());
			}
			else
			{
				log.display("%s%s(%ds ago), LOG : %s", tabs.c_str(), formatDate(li.getTimeStamp()).c_str(), now-li.getTimeStamp(), ld.getLogText().c_str());

				for (uint i=0; i<ld.getParams().size(); ++i)
				{
					log.display(", %s = '%s'", ld.getParams()[i].getName().c_str(), li.getParams()[i].toString().c_str());
				}
				log.displayNL("");
			}

			// advance to next log
			++it;
		}

		return true;
	}

	NLMISC_CLASS_COMMAND_DECL(fillTestLog)
	{	
		vector<TLogDefinition>	logDefs;

		logDefs.resize(4);
		// define log 1
		{
			TLogDefinition &ld = logDefs[0];

			ld.setContext(false);
			ld.setLogName("L1");
			ld.setLogText("Two character are in a boat");
			ld.getParams().resize(3);
			ld.getParams()[0].setName("Char1");
			ld.getParams()[0].setType(TSupportedParamType::spt_entityId);
			ld.getParams()[1].setName("Char2");
			ld.getParams()[1].setType(TSupportedParamType::spt_entityId);
			ld.getParams()[2].setName("BoatName");
			ld.getParams()[2].setType(TSupportedParamType::spt_string);
		}
		// define log 
		{
			TLogDefinition &ld = logDefs[1];

			ld.setContext(false);
			ld.setLogName("L2");
			ld.setLogText("A Character win a stack of item at national lottery");
			ld.getParams().resize(5);
			ld.getParams()[0].setName("Character");
			ld.getParams()[0].setType(TSupportedParamType::spt_entityId);
			ld.getParams()[1].setName("ItemId");
			ld.getParams()[1].setType(TSupportedParamType::spt_itemId);
			ld.getParams()[2].setName("ItemSheet");
			ld.getParams()[2].setType(TSupportedParamType::spt_sheetId);
			ld.getParams()[3].setName("Quality");
			ld.getParams()[3].setType(TSupportedParamType::spt_uint32);
			ld.getParams()[4].setName("Quantity");
			ld.getParams()[4].setType(TSupportedParamType::spt_uint32);
		}
		// define log 
		{
			TLogDefinition &ld = logDefs[2];

			ld.setContext(false);
			ld.setLogName("L3");
			ld.setLogText("A variable size parameter following two normal parameters");
			ld.getParams().resize(2);
			ld.getParams()[0].setName("Character");
			ld.getParams()[0].setType(TSupportedParamType::spt_entityId);
			ld.getParams()[1].setName("ChatText");
			ld.getParams()[1].setType(TSupportedParamType::spt_string);
			ld.getListParams().resize(1);
			ld.getListParams()[0].setName("Listeners");
			ld.getListParams()[0].setType(TSupportedParamType::spt_entityId);
			ld.getListParams()[0].setList(true);
		}
		// define log 
		{
			TLogDefinition &ld = logDefs[3];

			ld.setContext(false);
			ld.setLogName("L4");
			ld.setLogText("Two variables size parameter following two normal parameters");
			ld.getParams().resize(2);
			ld.getParams()[0].setName("Character");
			ld.getParams()[0].setType(TSupportedParamType::spt_entityId);
			ld.getParams()[1].setName("ChatText");
			ld.getParams()[1].setType(TSupportedParamType::spt_string);
			ld.getListParams().resize(2);
			ld.getListParams()[0].setName("Listeners");
			ld.getListParams()[0].setType(TSupportedParamType::spt_entityId);
			ld.getListParams()[0].setList(true);
			ld.getListParams()[1].setName("ListOfInt");
			ld.getListParams()[1].setType(TSupportedParamType::spt_uint32);
			ld.getListParams()[1].setList(true);
		}
		
		// register the client
		registerClient( NULL, 101, logDefs);

		// now, send some logs
		{
			TLogInfo li;
			li.setLogName("L1");
			li.setTimeStamp(CTime::getSecondsSince1970()-20);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x1234)));
			li.getParams().push_back(TParamValue(CEntityId(0, 0x5678)));
			li.getParams().push_back(TParamValue(string("Ho mon bateau")));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			TLogInfo li;
			li.setLogName("L1");
			li.setTimeStamp(CTime::getSecondsSince1970()-15);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x1111)));
			li.getParams().push_back(TParamValue(CEntityId(0, 0x2222)));
			li.getParams().push_back(TParamValue(string("Titanic")));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			TLogInfo li;
			li.setLogName("L2");
			li.setTimeStamp(CTime::getSecondsSince1970()-10);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x1111)));
			li.getParams().push_back(TParamValue(TItemId(UINT64_CONSTANT(123456789012345678))));
			li.getParams().push_back(TParamValue(CSheetId(1)));
			li.getParams().push_back(TParamValue(uint32(10)));
			li.getParams().push_back(TParamValue(uint32(1)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			TLogInfo li;
			li.setLogName("L2");
			li.setTimeStamp(CTime::getSecondsSince1970()-5);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x2222)));
			li.getParams().push_back(TParamValue(TItemId()));
			li.getParams().push_back(TParamValue(CSheetId(2)));
			li.getParams().push_back(TParamValue(uint32(100)));
			li.getParams().push_back(TParamValue(uint32(10)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}

		// send log with variable params
		{
			TLogInfo li;
			li.setLogName("L3");
			li.setTimeStamp(CTime::getSecondsSince1970()-4);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x3333)));
			li.getParams().push_back(TParamValue(string("Hello, this is a cool chat entry!")));
			li.getListParams().resize(1);
			for (uint i=0; i<10; ++i)
				li.getListParams()[0].getParams().push_back(TParamValue(CEntityId(0, 0x4444+i)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			TLogInfo li;
			li.setLogName("L4");
			li.setTimeStamp(CTime::getSecondsSince1970()-4);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x4444)));
			li.getParams().push_back(TParamValue(string("Hello, this is another also cool chat entry!")));
			li.getListParams().resize(2);
			for (uint i=0; i<10; ++i)
				li.getListParams()[0].getParams().push_back(TParamValue(CEntityId(0, 0x5555+i)));
			for (uint i=0; i<5; ++i)
				li.getListParams()[1].getParams().push_back(TParamValue(uint32(i)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}

		// send some missformed logs
		{
			// not enought param
			TLogInfo li;
			li.setLogName("L2");
			li.setTimeStamp(CTime::getSecondsSince1970()-5);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x2222)));
			li.getParams().push_back(TParamValue(TItemId(UINT64_CONSTANT(765432109876543210))));
			li.getParams().push_back(TParamValue(CSheetId(3)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			// not enought list param
			TLogInfo li;
			li.setLogName("L3");
			li.setTimeStamp(CTime::getSecondsSince1970()-4);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x3333)));
			li.getParams().push_back(TParamValue(string("Hello, this is a cool chat entry!")));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			// too many param
			TLogInfo li;
			li.setLogName("L2");
			li.setTimeStamp(CTime::getSecondsSince1970()-5);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x2222)));
			li.getParams().push_back(TParamValue(TItemId(UINT64_CONSTANT(765432109876543210))));
			li.getParams().push_back(TParamValue(uint32(100)));
			li.getParams().push_back(TParamValue(uint32(10)));
			li.getParams().push_back(TParamValue(CSheetId(4)));
			li.getParams().push_back(TParamValue(uint32(100)));
			li.getParams().push_back(TParamValue(uint32(10)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			// too many list param
			TLogInfo li;
			li.setLogName("L3");
			li.setTimeStamp(CTime::getSecondsSince1970()-4);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x3333)));
			li.getParams().push_back(TParamValue(string("Hello, this is a cool chat entry!")));
			li.getListParams().resize(2);
			for (uint i=0; i<10; ++i)
				li.getListParams()[0].getParams().push_back(TParamValue(CEntityId(0, 0x4444+i)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			// unknow log
			TLogInfo li;
			li.setLogName("L500");
			li.setTimeStamp(CTime::getSecondsSince1970()-5);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x2222)));
			li.getParams().push_back(TParamValue(TItemId(UINT64_CONSTANT(765432109876543210))));
			li.getParams().push_back(TParamValue(CSheetId(5)));
			li.getParams().push_back(TParamValue(uint32(100)));
			li.getParams().push_back(TParamValue(uint32(10)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			// invalid param
			TLogInfo li;
			li.setLogName("L2");
			li.setTimeStamp(CTime::getSecondsSince1970()-5);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x2222)));
			li.getParams().push_back(TParamValue(TItemId(UINT64_CONSTANT(765432109876543210))));
			li.getParams().push_back(TParamValue(CSheetId(6)));
			li.getParams().push_back(TParamValue(CSheetId(7)));
			li.getParams().push_back(TParamValue(uint32(10)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}
		{
			// invalid list param
			TLogInfo li;
			li.setLogName("L3");
			li.setTimeStamp(CTime::getSecondsSince1970()-4);
			li.getParams().push_back(TParamValue(CEntityId(0, 0x3333)));
			li.getParams().push_back(TParamValue(string("Hello, this is a cool chat entry!")));
			li.getListParams().resize(1);
			for (uint i=0; i<10; ++i)
				li.getListParams()[0].getParams().push_back(TParamValue(uint32(i)));

			reportLog(NULL, vector<TLogInfo>(&li, &li+1));
		}

		if (args.size() == 1 && args[0] == "many")
		{
			// fill a very big deal of logs
			for (uint i=0; i<50000; ++i)
			{
				TLogInfo li;
				li.setLogName("L2");
				li.setTimeStamp(CTime::getSecondsSince1970()-50000+i);
				li.getParams().push_back(TParamValue(CEntityId(0, 0x2222)));
				li.getParams().push_back(TParamValue(TItemId()));
				li.getParams().push_back(TParamValue(CSheetId(2)));
				li.getParams().push_back(TParamValue(uint32(100+i)));
				li.getParams().push_back(TParamValue(uint32(10)));

				reportLog(NULL, vector<TLogInfo>(&li, &li+1));
			}
		}


		return true;
	}

};

NLNET_REGISTER_MODULE_FACTORY(CLoggerServiceMod, "LoggerService");




// the logger service
class CLoggerService : public IService
{
public:

	/**
	 * Init
	 */
	void init() NL_OVERRIDE
	{
		// init the sheet manager without worying about aving the sheet_id.bin file
//		CSheetId::initWithoutSheet();
		CSheetId::init(false);

		CSingletonRegistry::getInstance()->init();

		CShardNames::getInstance().init(ConfigFile);
	}

	/**
	 * Update
	 */
	bool update () NL_OVERRIDE
	{
		CSingletonRegistry::getInstance()->tickUpdate();

		return true;
	}

	void release() NL_OVERRIDE
	{
		CSingletonRegistry::getInstance()->release();

	}

	virtual std::string					getServiceStatusString() const NL_OVERRIDE
	{
		return toString("LQLState=%s LastFinishedQuery=%u", LQLState.c_str(), LastFinishedQuery.get());
	}

};










/// Logger servive
//
NLNET_SERVICE_MAIN (CLoggerService, "LGS", "logger_service", 0, EmptyCallbackArray, "", "");
