// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"
#include <memory>

namespace aes_bridge
{
using nel_bridge::Bytes;
using nel_bridge::TextSink;

struct Supervisor;
struct ExecutorState;

struct Observation
{
    std::uint32_t now, start_requested, stop_requested, stable_run;
    std::uint32_t backoff_base, backoff_max, runner_starts;
    bool stopped, online, runner_running, service_active, service_inactive;
    bool shard_autostart, ignores_shard_orders, patch_shutdown;
};

enum class Action : std::uint8_t { None, Start, Stop };
enum class State : std::uint8_t { Unchanged, Stopped, Running };
enum class Order : std::uint8_t { Missing, Off, On };
enum class RunnerCommand : std::uint8_t { Launch, Stop };

struct RunnerStatus
{
    std::uint32_t starts;
    bool running;
};

struct Decision
{
    std::uint32_t quick_exits, backoff_delay;
    Action action;
    State state;
    bool slow_to_start, slow_to_stop, chain_crashing;
};

struct Counters { std::uint32_t one, three, total; };

using OrderSink = void (*)(void *, Bytes, bool);
using ShutdownSink = void (*)(void *, Bytes, std::uint32_t);

extern "C"
{
Supervisor *aes_supervisor_new();
void aes_supervisor_free(Supervisor *);
void aes_observe(Supervisor *, const Observation *, Decision *);
void aes_counters(const Supervisor *, Counters *);
void aes_roll_counter(Supervisor *);
void aes_reset_counter(Supervisor *);
void aes_reset_backoff(Supervisor *);
void aes_runner_status(Bytes launcher_prefix, Bytes alias, RunnerStatus *);
bool aes_runner_control(Bytes launcher_prefix, Bytes alias, bool launch, bool deferred, TextSink warn);
ExecutorState *aes_state_open(Bytes save_dir, TextSink warn);
void aes_state_free(ExecutorState *);
void aes_state_save(ExecutorState *, TextSink warn);
std::uint8_t aes_order(const ExecutorState *, bool shard, Bytes name);
void aes_set_order(ExecutorState *, bool shard, Bytes name, bool enabled);
void aes_remove_service_order(ExecutorState *, Bytes name);
void aes_orders(const ExecutorState *, bool shard, OrderSink, void *);
void aes_schedule_shutdown(ExecutorState *, Bytes shard, std::uint32_t now, std::uint32_t delay);
void aes_shutdown_actions(ExecutorState *, std::uint32_t now, ShutdownSink, void *);
}

using SupervisorHandle = std::unique_ptr<Supervisor, decltype(&aes_supervisor_free)>;
using ExecutorStateHandle = std::unique_ptr<ExecutorState, decltype(&aes_state_free)>;
}
