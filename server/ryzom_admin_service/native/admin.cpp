// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on as_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

#include "nel/misc/file.h"
#include "nel/misc/path.h"
#include "nel/net/module.h"
#include "nel/net/module_builder_parts.h"
#include "nel/net/service.h"
#include "admin_modules_itf.h"

#include "bridge.h"
#include <map>
#include <memory>

using namespace NLMISC;
using namespace NLNET;
using nel_bridge::bytes;

namespace ADMIN
{
namespace
{
using WebRows = std::vector<std::string>;
using Orders = std::vector<std::pair<std::string, TShardOrders>>;

std::uintptr_t peerId(IModuleProxy *peer)
{
    return reinterpret_cast<std::uintptr_t>(peer);
}

TShardOrders shardMode(bool enabled)
{
    return enabled ? TShardOrders::so_autostart_on : TShardOrders::so_autostart_off;
}

extern "C" void collectOrder(void *out, ras::Bytes shard, bool enabled) noexcept
{
    static_cast<Orders *>(out)->emplace_back(nel_bridge::string(shard), shardMode(enabled));
}

extern "C" void collectId(void *out, std::uint32_t id) noexcept
{
    static_cast<std::vector<std::uint32_t> *>(out)->push_back(id);
}

extern "C" void logWarning(void *, ras::Bytes text) noexcept
{
    nlwarning("AdminService: %s", nel_bridge::string(text).c_str());
}

std::string statusLine(const TServiceStatus &service)
{
    std::string row = "ShardName=" + service.getShardName() +
        "\tLongName=" + service.getServiceLongName() +
        "\tShortName=" + service.getServiceShortName() +
        "\tAliasName=" + service.getServiceAliasName();
    if (service.getRunningOrders() != TRunningOrders::invalid_val)
        row += "\tRunningOrders=" + service.getRunningOrders().toString();
    row += "\tRunningState=" + service.getRunningState().toString() + "\tRunningTags=";
    for (const auto &tag : service.getRunningTags())
        row += tag.toString() + " ";
    return row + "\t" + service.getStatus();
}

class CommandOutput final : public IDisplayer
{
public:
    explicit CommandOutput(CLog &log) : log(log) { log.addDisplayer(this); }
    ~CommandOutput() override { log.removeDisplayer(this); }
    void doDisplay(const CLog::TDisplayInfo &, const char *message) override { text += message; }
    std::string text;
private:
    CLog &log;
};
}

class CRustAdminCoordinator final :
    public CEmptyModuleServiceBehav<CEmptyModuleCommBehav<CEmptySocketBehav<CModuleBase>>>,
    public CAdminServiceSkel,
    public CAdminServiceWebItf,
    public IModuleTrackerCb
{
public:
    CRustAdminCoordinator() : executors(TModuleClassPred("AdminExecutorService")), state(nullptr, ras::ras_free)
    {
        CAdminServiceSkel::init(this);
        executors.init(this, this);
    }

    bool initModule(const TParsedCommandLine &pcl) override
    {
        if (!CModuleBase::initModule(pcl))
            return false;
        const auto *web_port = pcl.getParam("webPort");
        uint16 port = 0;
        if (!web_port || !NLMISC::fromString(web_port->ParamValue, port))
        {
            nlwarning("AdminService: expected a valid webPort");
            return false;
        }

        auto *service = IService::getInstance();
        const auto save_dir = CPath::standardizePath(service->SaveFilesDirectory.toString(), true);
        const auto graphs_dir = CPath::standardizePath(service->ConfigFile.getVar("RRDVarPath").asString(), true);
        if (!CFile::isExists(graphs_dir))
        {
            CFile::createDirectory(graphs_dir);
            CFile::setRWAccess(graphs_dir);
        }
        state.reset(ras::ras_new(bytes(save_dir), bytes(graphs_dir), logWarning));
        openItf(port);
        return true;
    }

    void onModuleUpdate() override
    {
        CAdminServiceWebItf::update();
        ras::ras_save(state.get(), logWarning);
        std::uint32_t id;
        if (ras::ras_expire(state.get(), CTime::getSecondsSince1970(), &id))
            finish(id, "ERROR : no response from service or AES");
    }

    void onTrackedModuleUp(IModuleProxy *peer) override
    {
        nldebug("AES module '%s' UP", peer->getModuleName().c_str());
        CAdminExecutorServiceProxy executor(peer);
        for (const auto &entry : orders())
            executor.setShardOrders(this, entry.first, entry.second);
    }

    void onTrackedModuleDown(IModuleProxy *peer) override
    {
        nldebug("AES module '%s' DOWN", peer->getModuleName().c_str());
        std::vector<std::uint32_t> ids;
        ras::ras_disconnect(state.get(), peerId(peer), collectId, &ids);
        for (auto id : ids)
            finish(id, "ERROR : connection lost with AES during command");
    }

    void upServiceUpdate(IModuleProxy *peer, const std::vector<TServiceStatus> &services) override
    {
        const auto &tracked = executors.getTrackedModules();
        if (tracked.find(peer) == tracked.end())
        {
            nlwarning("'%s' sent upServiceUpdate from an untracked AES", peer->getModuleName().c_str());
            return;
        }
        WebRows formatted;
        std::vector<ras::StatusRow> rows;
        formatted.reserve(services.size());
        rows.reserve(services.size());
        for (const auto &service : services)
        {
            formatted.push_back(statusLine(service));
            rows.push_back({bytes(service.getShardName()), bytes(service.getServiceAliasName()), bytes(formatted.back())});
        }
        ras::ras_report(state.get(), peerId(peer), CTime::getSecondsSince1970(), rows.data(), rows.size());
    }

    void graphUpdate(IModuleProxy *, const TGraphDatas &update) override
    {
        auto &config = IService::getInstance()->ConfigFile;
        for (const auto &point : update.getDatas())
        {
            const auto key = point.getServiceAlias() + "." + point.getVarName();
            if (!ras::ras_graph_key_valid(bytes(key)))
                continue;
            const auto filename = CPath::standardizePath(config.getVar("RRDVarPath").asString(), true) + key + ".rrd";
            const auto file_arg = "\"" + filename + "\"";
            const auto tool = config.getVar("RRDToolPath").asString();
            if (!CFile::fileExists(filename))
            {
                const auto period = point.getSamplePeriod();
                launchProgram(tool, "create " + file_arg + " --step " + toString(period) +
                    " DS:var:GAUGE:" + toString(period * 2) +
                    ":U:U RRA:AVERAGE:0.5:1:1000 RRA:AVERAGE:0.5:10:1000 RRA:AVERAGE:0.5:100:1000");
            }
            launchProgram(tool, "update " + file_arg + " " + toString(update.getCurrentTime()) + ":" + toString(point.getValue()));
        }
    }

    void highRezGraphUpdate(IModuleProxy *, const THighRezDatas &update) override
    {
        const auto key = update.getServiceAlias() + "." + update.getVarName();
        std::vector<ras::GraphPoint> points;
        points.reserve(update.getDatas().size());
        for (const auto &point : update.getDatas())
            points.push_back({point.getSampleTick(), point.getValue()});
        ras::ras_graph_update(state.get(), bytes(key), update.getCurrentTime(), points.data(), points.size(), logWarning);
    }

    void commandResult(IModuleProxy *peer, uint32 id, const std::string &alias, const std::string &result) override
    {
        if (ras::ras_complete(state.get(), id, peerId(peer)))
            finish(id, result);
        else
            nlwarning("AdminService: unexpected command result %u for '%s' from '%s'",
                id, alias.c_str(), peer->getModuleName().c_str());
    }

    void on_CAdminServiceWeb_Connection(TSockId) override {}

    void on_CAdminServiceWeb_Disconnection(TSockId socket) override
    {
        for (auto it = requesters.begin(); it != requesters.end(); )
        {
            if (it->second.socket == socket)
            {
                ras::ras_cancel(state.get(), it->first);
                it = requesters.erase(it);
            }
            else
                ++it;
        }
    }

    void on_globalCmd(TSockId socket, const std::string &command) override
    {
        auto &log = IService::getInstance()->CommandLog;
        CommandOutput output(log);
        const auto line = getCommandHandlerName() + "." + command;
        nlinfo("ADMIN: Executing global command : '%s'", line.c_str());
        ICommand::execute(line, log);
        CAdminServiceWebItf::commandResult(socket, "", output.text);
    }

    void on_controlCmd(TSockId socket, const std::string &alias, const std::string &command) override
    {
        dispatch(socket, alias, command, true);
    }

    void on_serviceCmd(TSockId socket, const std::string &alias, const std::string &command) override
    {
        dispatch(socket, alias, command, false);
    }

    WebRows on_getShardOrders(TSockId) override
    {
        WebRows rows;
        ras::ras_web_orders(state.get(), nel_bridge::append_text, &rows);
        return rows;
    }

    WebRows on_getStates(TSockId) override
    {
        WebRows rows;
        const auto now = CTime::getSecondsSince1970();
        for (const auto &peer : executors.getTrackedModules())
            ras::ras_status(state.get(), peerId(peer), now, nel_bridge::append_text, &rows);
        return rows;
    }

    WebRows on_getHighRezGraphInfo(TSockId, const std::string &key) override
    {
        WebRows rows;
        ras::ras_graph_info(state.get(), bytes(key), nel_bridge::append_text, &rows);
        return rows;
    }

    WebRows on_getHighRezGraph(TSockId, const std::string &key, uint32 start, uint32 end, uint32 step) override
    {
        WebRows rows;
        ras::ras_graph_query(state.get(), bytes(key), start, end, step, nel_bridge::append_text, &rows);
        return rows;
    }

    NLMISC_COMMAND_HANDLER_TABLE_EXTEND_BEGIN(CRustAdminCoordinator, CModuleBase)
        NLMISC_COMMAND_HANDLER_ADD(CRustAdminCoordinator, dump, "Dump a status report to appropriate output logger", "no args")
        NLMISC_COMMAND_HANDLER_ADD(CRustAdminCoordinator, setShardStartMode, "set the autostart mode of a shard", "<shardName> on|off")
        NLMISC_COMMAND_HANDLER_ADD(CRustAdminCoordinator, stopShard, "stop all service of a shard with a programmable timer (can be 0 for immediate shutdown)", "<shardName> <delay (s)>")
    NLMISC_COMMAND_HANDLER_TABLE_END

    NLMISC_CLASS_COMMAND_DECL(setShardStartMode)
    {
        if (args.size() != 2)
            return false;
        if (!ras::ras_knows_shard(state.get(), bytes(args[0])))
            log.displayNL("Unknown shard '%s'", args[0].c_str());
        else if (args[1] != "on" && args[1] != "off")
            log.displayNL("Invalid option '%s', must be 'on' or 'off'", args[1].c_str());
        else
        {
            const bool enabled = args[1] == "on";
            ras::ras_set_order(state.get(), bytes(args[0]), enabled);
            const auto &peers = executors.getTrackedModules();
            CAdminExecutorServiceProxy::broadcast_setShardOrders(peers.begin(), peers.end(),
                this, args[0], shardMode(enabled));
        }
        return true;
    }

    NLMISC_CLASS_COMMAND_DECL(stopShard)
    {
        uint32 delay = 0;
        if (args.size() != 2 || !NLMISC::fromString(args[1], delay))
            return false;
        if (!ras::ras_knows_shard(state.get(), bytes(args[0])))
            log.displayNL("Unknown shard '%s'", args[0].c_str());
        else
        {
            const auto &peers = executors.getTrackedModules();
            CAdminExecutorServiceProxy::broadcast_shutdownShard(peers.begin(), peers.end(),
                this, args[0], delay);
        }
        return true;
    }

    NLMISC_CLASS_COMMAND_DECL(dump)
    {
        NLMISC_CLASS_COMMAND_CALL_BASE(CModuleBase, dump);
        const auto current = orders();
        log.displayNL("===============================");
        log.displayNL(" Dumping Admin states");
        log.displayNL("===============================");
        log.displayNL("  There are %u known shards :", uint(current.size()));
        for (const auto &entry : current)
            log.displayNL("  + Shard '%s' is '%s'", entry.first.c_str(), entry.second.toString().c_str());
        const auto &peers = executors.getTrackedModules();
        log.displayNL("  There are %u AES services :", uint(peers.size()));
        for (const auto &peer : peers)
        {
            WebRows rows;
            ras::ras_status(state.get(), peerId(peer), CTime::getSecondsSince1970(), nel_bridge::append_text, &rows);
            log.displayNL("  + AES '%s', with %u connected services",
                peer->getModuleName().c_str(), uint(rows.size()));
            for (const auto &row : rows)
                log.displayNL("  |  + %s", row.c_str());
        }
        return true;
    }

private:
    Orders orders() const
    {
        Orders result;
        ras::ras_orders(state.get(), collectOrder, &result);
        return result;
    }

    void dispatch(TSockId socket, const std::string &alias, const std::string &command, bool control)
    {
        const auto route = ras::ras_route(state.get(), bytes(alias), CTime::getSecondsSince1970());
        if (!route.peer)
        {
            CAdminServiceWebItf::commandResult(socket, alias, "ERROR : AS : unknown service alias");
            return;
        }
        requesters.emplace(route.id, Requester{socket, alias});
        try
        {
            CAdminExecutorServiceProxy executor(reinterpret_cast<IModuleProxy *>(route.peer));
            if (control)
                executor.controlCmd(this, route.id, alias, command);
            else
                executor.serviceCmd(this, route.id, alias, command);
        }
        catch (...)
        {
            ras::ras_cancel(state.get(), route.id);
            requesters.erase(route.id);
            throw;
        }
    }

    void finish(uint32 id, const std::string &result)
    {
        auto request = requesters.find(id);
        if (request == requesters.end())
            return;
        auto destination = std::move(request->second);
        requesters.erase(request);
        CAdminServiceWebItf::commandResult(destination.socket, destination.alias, result);
    }

    struct Requester { TSockId socket; std::string alias; };
    CModuleTracker<TModuleClassPred> executors;
    std::unique_ptr<ras::Admin, decltype(&ras::ras_free)> state;
    std::map<uint32, Requester> requesters;
};

NLNET_REGISTER_MODULE_FACTORY(CRustAdminCoordinator, "AdminService");
}
