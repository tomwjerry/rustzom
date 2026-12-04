// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL's naming_client.cpp, copyright (C) 2010 Winch Gate Property Limited
// and (C) 2023 Jan BOON (Kaetemi).

#include "stdnet.h"
#include <algorithm>
#include <cstring>
#include <utility>
#include <winsock2.h>

#include "nel/net/naming_client.h"
#include "naming_bridge.h"

using namespace NLMISC;
using namespace nel_bridge;

namespace NLNET
{

CCallbackClient *CNamingClient::_Connection = nullptr;

// The upstream header exposes this list inline. Rust owns the registry and
// supplies every change to this view for existing NeL callers.
std::list<CNamingClient::CServiceEntry> CNamingClient::RegisteredServices;
CMutex CNamingClient::RegisteredServicesMutex("CNamingClient::RegisteredServicesMutex");

namespace
{
TBroadcastCallback RegistrationBroadcast = nullptr;
TBroadcastCallback UnregistrationBroadcast = nullptr;
TServiceId *WaitingServiceId = nullptr;

struct PeerChange
{
    NamingPeerAction action;
    CNamingClient::CServiceEntry service;
};

NamingAddress toBridgeAddress(const CInetAddress &address)
{
    NamingAddress result{};
    result.port = address.port();
    sockaddr_in6 socketAddress{};
    result.present = address.getAddress().toSockAddrInet6(&socketAddress);
    if (result.present)
        std::memcpy(result.octets, socketAddress.sin6_addr.s6_addr, sizeof(result.octets));
    return result;
}

CInetAddress fromBridgeAddress(const NamingAddress &address)
{
    if (address.present)
        return CInetAddress(CIPv6Address(address.octets, sizeof(address.octets)), address.port);
    return CInetAddress(CIPv6Address(), address.port);
}

extern "C" void namingAddresses(void *context, const NamingAddress *addresses, std::size_t count) noexcept
{
    auto &result = *static_cast<std::vector<CInetAddress> *>(context);
    result.reserve(result.size() + count);
    for (std::size_t i = 0; i < count; ++i)
        result.push_back(fromBridgeAddress(addresses[i]));
}

extern "C" void namingPeer(void *context, NamingPeerAction action, std::uint16_t id,
                           Bytes name, const NamingAddress *addresses, std::size_t count) noexcept
{
    std::vector<CInetAddress> converted;
    namingAddresses(&converted, addresses, count);
    auto &changes = *static_cast<std::vector<PeerChange> *>(context);
    changes.push_back({action, CNamingClient::CServiceEntry(nel_bridge::string(name), TServiceId(id), std::move(converted))});
}

void appendPayload(CMessage &message, std::string &payload)
{
    if (!payload.empty())
        message.serialBuffer(reinterpret_cast<uint8 *>(payload.data()), static_cast<uint32>(payload.size()));
}

void writeServiceId(CMessage &message, TServiceId id)
{
    std::string payload;
    nel_naming_service_id(id.get(), message.stringMode(), &payload, nel_bridge::assign_text);
    appendPayload(message, payload);
}

bool registrationPayload(CMessage &message, const std::string &name,
                         const std::vector<CInetAddress> &addresses, TServiceId id,
                         bool resend, std::string &payload)
{
    std::vector<NamingAddress> wireAddresses;
    wireAddresses.reserve(addresses.size());
    for (const auto &address : addresses)
        wireAddresses.push_back(toBridgeAddress(address));

    return nel_naming_registration(nel_bridge::bytes(name), wireAddresses.data(), wireAddresses.size(),
                                   id.get(), resend, message.stringMode(), &payload, nel_bridge::assign_text);
}

struct RequestScope
{
    explicit RequestScope(TServiceId *serviceId = nullptr) { WaitingServiceId = serviceId; }
    ~RequestScope()
    {
        WaitingServiceId = nullptr;
        nel_naming_cancel_request();
    }
};

bool waitForReply(CCallbackClient &connection, uint16 &value, std::string &reason)
{
    for (;;)
    {
        switch (nel_naming_take_reply(&value, &reason, nel_bridge::assign_text))
        {
        case NamingReply::Accepted:
            return true;
        case NamingReply::Denied:
            return false;
        case NamingReply::Pending:
            break;
        }
        if (!connection.connected())
        {
            reason = "Naming Service disconnected before replying";
            return false;
        }
        connection.update(-1);
        nlSleep(1);
    }
}

bool registerLocal(CCallbackClient &connection, const std::string &name,
                   const std::vector<CInetAddress> &addresses, TServiceId &id)
{
    CMessage message("RG");
    std::string payload;
    if (!registrationPayload(message, name, addresses, id, false, payload))
    {
        nlwarning("NC: Could not start registration of %s", name.c_str());
        return false;
    }
    RequestScope request(&id);
    appendPayload(message, payload);
    connection.send(message);

    uint16 assignedId = 0;
    std::string reason;
    if (!waitForReply(connection, assignedId, reason))
    {
        nlwarning("NC: Registration of %s failed: %s", name.c_str(), reason.c_str());
        return false;
    }
    id.set(assignedId);
    const std::string address = addresses.empty() ? std::string() : addresses.front().asString();
    nldebug("NC: Registered service %s-%hu at %s", name.c_str(), id.get(), address.c_str());
    return true;
}
}

// This adapter uses the existing friend entry point for all naming messages.
void cbRegisterBroadcast(CMessage &message, TSockId from, CCallbackNetBase &connection)
{
    std::vector<PeerChange> changes;
    uint16 assignedId = 0;
    std::string error;
    const sint32 position = message.getPos();
    const uint32 length = message.length();
    if (position < 0 || static_cast<uint32>(position) > length ||
        !nel_naming_receive(nel_bridge::bytes(message.getName()),
                            {message.buffer() + position, length - position}, message.stringMode(),
                            &assignedId, &changes, namingPeer, &error, nel_bridge::assign_text))
    {
        nlwarning("NC: Invalid Naming Service message %s: %s", message.getName().c_str(), error.c_str());
        connection.disconnect(from);
        return;
    }

    // The Unified Network callback must already know our ID when replaying the
    // registration reply, so that the local entry cannot become a remote peer.
    if (assignedId && WaitingServiceId)
        WaitingServiceId->set(assignedId);

    for (const auto &change : changes)
    {
        const auto &service = change.service;
        const bool removing = change.action == NamingPeerAction::Removed ||
                              change.action == NamingPeerAction::RemovedOwnService;
        {
            CAutoMutex<CMutex> lock(CNamingClient::RegisteredServicesMutex);
            auto &view = CNamingClient::RegisteredServices;
            auto existing = std::find_if(view.begin(), view.end(), [&service](const auto &entry) {
                return entry.SId == service.SId;
            });
            if (removing)
            {
                if (existing != view.end())
                    view.erase(existing);
            }
            else if (existing == view.end())
                view.push_back(service);
            else
                *existing = service;
        }

        if (removing)
        {
            nlinfo("NC: Unregistration Broadcast of the service %s-%hu", service.Name.c_str(), service.SId.get());
            CMessage ack("ACK_UNI");
            writeServiceId(ack, service.SId);
            CNamingClient::_Connection->send(ack);

            if (change.action == NamingPeerAction::RemovedOwnService)
            {
                nlwarning("NC: Naming Service asked me to leave, I leave!");
                IService::getInstance()->exit();
            }
            else if (UnregistrationBroadcast)
                UnregistrationBroadcast(service.Name, service.SId, service.Addr);
        }
        else
        {
            nlinfo("NC: Registration Broadcast of the service %s-%hu '%s'", service.Name.c_str(),
                   service.SId.get(), vectorCInetAddressToString(service.Addr).c_str());
            if (change.action == NamingPeerAction::Added && RegistrationBroadcast)
                RegistrationBroadcast(service.Name, service.SId, service.Addr);
        }
    }
}

void CNamingClient::setRegistrationBroadcastCallback(TBroadcastCallback callback)
{
    RegistrationBroadcast = callback;
}

void CNamingClient::setUnregistrationBroadcastCallback(TBroadcastCallback callback)
{
    UnregistrationBroadcast = callback;
}

void CNamingClient::connect(const CInetHost &address, CCallbackNetBase::TRecordingState recording,
                            const std::vector<CInetAddress> &)
{
    nlassert(!connected());
    if (!_Connection)
    {
        static TCallbackItem callbacks[] = {
            {"RG", cbRegisterBroadcast}, {"QP", cbRegisterBroadcast},
            {"RGB", cbRegisterBroadcast}, {"UNB", cbRegisterBroadcast},
        };
        _Connection = new CCallbackClient(recording, "naming_client.nmr");
        _Connection->addCallbackArray(callbacks, sizeof(callbacks) / sizeof(callbacks[0]));
    }
    _Connection->connect(address);
}

void CNamingClient::disconnect()
{
    if (connected())
        _Connection->disconnect();
    delete _Connection;
    _Connection = nullptr;
    nel_naming_cancel_request();
}

std::string CNamingClient::info()
{
    return connected() ? "connected to " + _Connection->remoteAddress().asString() : "Not connected";
}

bool CNamingClient::registerService(const std::string &name, const std::vector<CInetAddress> &addresses, TServiceId &id)
{
    nlassert(connected());
    id.set(0);
    return registerLocal(*_Connection, name, addresses, id);
}

bool CNamingClient::registerServiceWithSId(const std::string &name, const std::vector<CInetAddress> &addresses, TServiceId id)
{
    nlassert(connected());
    return registerLocal(*_Connection, name, addresses, id);
}

void CNamingClient::resendRegisteration(const std::string &name, const std::vector<CInetAddress> &addresses, TServiceId id)
{
    nlassert(connected());
    CMessage message("RRG");
    std::string payload;
    if (!registrationPayload(message, name, addresses, id, true, payload))
        throw ESocket("Unable to encode Naming Service re-registration", false);
    appendPayload(message, payload);
    _Connection->send(message);
}

void CNamingClient::unregisterService(TServiceId id)
{
    nlassert(connected());
    CMessage message("UNI");
    writeServiceId(message, id);
    _Connection->send(message);
    std::string name;
    nel_naming_forget_local(id.get(), &name, nel_bridge::assign_text);
    nldebug("NC: Unregistering service %s-%hu", name.c_str(), id.get());
}

void CNamingClient::unregisterAllServices()
{
    nlassert(connected());
    uint16 id = 0;
    while (nel_naming_first_local(&id))
        unregisterService(TServiceId(id));
}

uint16 CNamingClient::queryServicePort()
{
    nlassert(connected());
    if (!nel_naming_query_port())
        throw ESocket("A Naming Service request is already in progress", false);
    RequestScope request;
    CMessage message("QP");
    _Connection->send(message);
    std::string reason;
    uint16 port = 0;
    if (!waitForReply(*_Connection, port, reason))
        throw ESocket(reason.c_str(), false);
    nlinfo("NC: Received the answer of the query port (%hu)", port);
    return port;
}

bool CNamingClient::lookup(const std::string &name, CInetAddress &address)
{
    std::vector<CInetAddress> addresses;
    lookupAll(name, addresses);
    if (addresses.empty())
        return false;
    nlassert(addresses.size() == 1);
    address = addresses.front();
    return true;
}

bool CNamingClient::lookup(TServiceId id, CInetAddress &address)
{
    nlassert(connected());
    NamingAddress found{};
    if (!nel_naming_lookup_id(id.get(), &found))
        return false;
    address = fromBridgeAddress(found);
    return true;
}

bool CNamingClient::lookupAlternate(const std::string &name, CInetAddress &address)
{
    nlassert(connected());
    uint16 id = 0;
    if (nel_naming_forget_address(toBridgeAddress(address), &id))
    {
        CAutoMutex<CMutex> lock(RegisteredServicesMutex);
        RegisteredServices.remove_if([id](const auto &entry) { return entry.SId.get() == id; });
    }
    return lookup(name, address);
}

void CNamingClient::lookupAll(const std::string &name, std::vector<CInetAddress> &addresses)
{
    nlassert(connected());
    nel_naming_lookup(nel_bridge::bytes(name), &addresses, namingAddresses);
}

bool CNamingClient::lookupAndConnect(const std::string &name, CCallbackClient &socket)
{
    CInetAddress address;
    if (!lookup(name, address))
        return false;
    do
    {
        try
        {
            socket.connect(address);
            return true;
        }
        catch (const ESocketConnectionFailed &error)
        {
            nldebug("NC: Connection to %s failed: %s, trying another service if available", address.asString().c_str(), error.what());
        }
    } while (lookupAlternate(name, address));
    return false;
}

void CNamingClient::update()
{
    if (connected())
        _Connection->update();
}

NLMISC_CATEGORISED_COMMAND(nel, services, "displays registered services", "")
{
    nlunreferenced(rawCommandString);
    nlunreferenced(quiet);
    nlunreferenced(human);
    if (!args.empty())
        return false;
    CNamingClient::displayRegisteredServices(&log);
    return true;
}

} // namespace NLNET
