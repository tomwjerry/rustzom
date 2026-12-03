// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "storage_bridge.h"

namespace bs_queue
{
struct Queue;
using Dispose = void (*)(void *);

extern "C"
{
Queue *bs_queue_new();
void bs_queue_free(Queue *);
void bs_queue_push(Queue *, void *access, const void *sync_peer, Dispose);
void *bs_queue_begin(Queue *);
bool bs_queue_finish(Queue *, bs_store::Status, nel_bridge::Bytes reason);
bool bs_queue_set_stalled(Queue *, bool stalled, nel_bridge::Bytes reason);
bool bs_queue_notice(const Queue *, bool new_peer, nel_bridge::Bytes name, nel_bridge::TextSink, void *);
bool bs_queue_ready(const Queue *);
void *bs_queue_at(const Queue *, std::size_t index);
void bs_queue_remove(Queue *, const void *access);
void bs_queue_disconnect(Queue *, const void *sync_peer);
}

void cancelSyncReads(const void *peer);
}
