// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

namespace ras
{
using nel_bridge::Bytes;
using nel_bridge::TextSink;

struct Admin;
struct NameArg { Bytes value; bool present; };
struct StatusRow { Bytes shard; Bytes alias; Bytes row; };
struct Route { std::uintptr_t peer; std::uint32_t id; };
struct GraphPoint { std::int64_t tick; double value; };

using OrderSink = void (*)(void *, Bytes, bool);
using IdSink = void (*)(void *, std::uint32_t);

extern "C"
{
void ras_service_names(NameArg suffix, NameArg full, NameArg short_name, TextSink sink, void *long_out, void *short_out);
Admin *ras_new(Bytes save_dir, Bytes graphs_dir, TextSink log);
void ras_free(Admin *admin);
void ras_save(Admin *admin, TextSink log);
void ras_orders(const Admin *admin, OrderSink sink, void *out);
void ras_web_orders(const Admin *admin, TextSink sink, void *out);
bool ras_knows_shard(const Admin *admin, Bytes shard);
bool ras_set_order(Admin *admin, Bytes shard, bool enabled);
void ras_report(Admin *admin, std::uintptr_t peer, std::uint32_t now, const StatusRow *rows, std::size_t count);
void ras_status(const Admin *admin, std::uintptr_t peer, std::uint32_t now, TextSink sink, void *out);
Route ras_route(Admin *admin, Bytes alias, std::uint32_t now);
bool ras_complete(Admin *admin, std::uint32_t id, std::uintptr_t peer);
void ras_cancel(Admin *admin, std::uint32_t id);
bool ras_expire(Admin *admin, std::uint32_t now, std::uint32_t *id);
void ras_disconnect(Admin *admin, std::uintptr_t peer, IdSink sink, void *out);
bool ras_graph_key_valid(Bytes key);
void ras_graph_update(Admin *admin, Bytes key, std::uint32_t date, const GraphPoint *points, std::size_t count, TextSink log);
void ras_graph_info(const Admin *admin, Bytes key, TextSink sink, void *out);
void ras_graph_query(const Admin *admin, Bytes key, std::uint32_t start, std::uint32_t end, std::uint32_t step, TextSink sink, void *out);
}
}
