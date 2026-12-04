// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace su
{
struct RingSessions;

enum class SessionTransition : std::uint32_t
{
    Lock,
    Recover,
    Created,
    Close,
    ReplanEdit,
};

enum class StartReply : std::uint32_t
{
    Expected,
    Missing,
    WrongServer,
};

struct HostCandidate
{
    std::uint32_t server;
    std::uint32_t playing;
};

struct StartRequest
{
    std::uint32_t session;
    std::uint32_t character;
    std::uint32_t server;
    std::uint32_t kind;
    std::uintptr_t webSocket;
};

using StartSink = void (*)(void *, const StartRequest *);
using SessionSink = void (*)(void *, std::uint32_t);

extern "C"
{
RingSessions *su_rsm_new();
void su_rsm_free(RingSessions *);
std::uint32_t su_rsm_transition(std::uint32_t state, SessionTransition event);
bool su_rsm_hosted_type(std::uint32_t kind);
bool su_rsm_valid_language(nel_bridge::Bytes language);
std::uint32_t su_rsm_final_duration(std::uint32_t start, std::uint32_t now);
bool su_rsm_choose_host(const HostCandidate *hosts, std::size_t count, std::uint32_t *server);
bool su_rsm_start(RingSessions *, const StartRequest *);
bool su_rsm_is_starting(const RingSessions *, std::uint32_t session);
bool su_rsm_owner_starting(const RingSessions *, std::uint32_t character, std::uint32_t kind);
StartReply su_rsm_acknowledge(RingSessions *, std::uint32_t session, std::uint32_t server, StartRequest *);
void su_rsm_detach_web(RingSessions *, std::uintptr_t socket);
void su_rsm_server_down(RingSessions *, std::uint32_t server, void *, StartSink);
void su_rsm_expire(RingSessions *, void *, StartSink);
void su_rsm_record_lock(RingSessions *, std::uint32_t session, std::uint32_t shard);
bool su_rsm_needs_recovery(const RingSessions *, std::uint32_t session);
void su_rsm_forget_lock(RingSessions *, std::uint32_t session);
void su_rsm_locked_on_shard(const RingSessions *, std::uint32_t shard, void *, SessionSink);
}
}
