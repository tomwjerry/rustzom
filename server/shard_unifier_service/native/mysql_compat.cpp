// SPDX-License-Identifier: AGPL-3.0-or-later

#include "server_share/mysql_wrapper.h"
#include "bytes.h"
#include "nel/misc/variable.h"

#include <cstring>

namespace
{
using nel_bridge::Bytes;
struct Database;
struct ResultRows;

struct Options
{
	Bytes host;
	Bytes user;
	Bytes password;
	Bytes database;
	std::uint32_t port;
	bool requireLocalTls;
	bool foundRows;
};

NLMISC::CVariable<bool> MSWRequireLocalTLS("msw", "MSWRequireLocalTLS",
	"Require TLS for the Rust MySQL backend on loopback too", false, 0, true);

extern "C"
{
Database *rz_sql_new();
void rz_sql_close(Database *);
bool rz_sql_connect(Database *, Options);
bool rz_sql_charset(Database *, Bytes);
bool rz_sql_query(Database *, Bytes);
const char *rz_sql_error(const Database *);
std::uint32_t rz_sql_errno(const Database *);
std::uint64_t rz_sql_affected(const Database *);
std::uint64_t rz_sql_insert_id(const Database *);
ResultRows *rz_sql_result(Database *, bool buffered);
void rz_sql_free_result(ResultRows *);
std::uint32_t rz_sql_num_fields(const ResultRows *);
std::uint64_t rz_sql_num_rows(const ResultRows *);
std::int32_t rz_sql_field_type(const ResultRows *, std::uint32_t);
char **rz_sql_fetch_row(ResultRows *);
const char *rz_sql_fetch_error(const ResultRows *);
unsigned long *rz_sql_fetch_lengths(ResultRows *);
}

Bytes bytes(const char *text, std::size_t length)
{
	return {reinterpret_cast<const std::uint8_t *>(text), length};
}

Bytes bytes(const char *text)
{
	return bytes(text, text ? std::strlen(text) : 0);
}

Database *database(MYSQL *handle)
{
	return reinterpret_cast<Database *>(handle);
}

ResultRows *rows(MYSQL_RES *handle)
{
	return reinterpret_cast<ResultRows *>(handle);
}
}

// Keep the C API subset used by the upstream wrapper and its inline result
// methods. MYSQL and MYSQL_RES handles here refer to Rust-owned state.
MYSQL *STDCALL mysql_init(MYSQL *storage)
{
	return storage ? nullptr : reinterpret_cast<MYSQL *>(rz_sql_new());
}

void STDCALL mysql_close(MYSQL *handle)
{
	if (handle)
		rz_sql_close(database(handle));
}

int STDCALL mysql_options(MYSQL *, mysql_option option, const void *)
{
	// CConnection already reconnects, and sets utf8mb4 after connecting.
	return option == MYSQL_OPT_RECONNECT || option == MYSQL_SET_CHARSET_NAME ? 0 : 1;
}

MYSQL *STDCALL mysql_real_connect(MYSQL *handle, const char *host, const char *user, const char *password,
	const char *schema, unsigned int port, const char *, unsigned long flags)
{
	const Options options{bytes(host), bytes(user), bytes(password), bytes(schema), port,
		MSWRequireLocalTLS.get(), (flags & CLIENT_FOUND_ROWS) != 0};
	if (!rz_sql_connect(database(handle), options))
		return nullptr;
	nlinfo("Rust MySQL connected to database '%s' at %s:%u", schema ? schema : "", host ? host : "localhost",
		port ? port : 3306);
	return handle;
}

int STDCALL mysql_set_character_set(MYSQL *handle, const char *name)
{
	return rz_sql_charset(database(handle), bytes(name)) ? 0 : 1;
}

const char *STDCALL mysql_character_set_name(MYSQL *)
{
	return "utf8mb4";
}

int STDCALL mysql_real_query(MYSQL *handle, const char *sql, unsigned long size)
{
	return rz_sql_query(database(handle), bytes(sql, size)) ? 0 : 1;
}

const char *STDCALL mysql_error(MYSQL *handle)
{
	return handle ? rz_sql_error(database(handle)) : "the database is not connected";
}

unsigned int STDCALL mysql_errno(MYSQL *handle)
{
	return handle ? rz_sql_errno(database(handle)) : 2006;
}

my_ulonglong STDCALL mysql_affected_rows(MYSQL *handle)
{
	return handle ? rz_sql_affected(database(handle)) : 0;
}

my_ulonglong STDCALL mysql_insert_id(MYSQL *handle)
{
	return handle ? rz_sql_insert_id(database(handle)) : 0;
}

MYSQL_RES *STDCALL mysql_store_result(MYSQL *handle)
{
	auto *result = rz_sql_result(database(handle), true);
	if (!result && mysql_errno(handle))
		nlwarning("Rust MySQL could not buffer a query result: %s", mysql_error(handle));
	return reinterpret_cast<MYSQL_RES *>(result);
}

MYSQL_RES *STDCALL mysql_use_result(MYSQL *handle)
{
	return reinterpret_cast<MYSQL_RES *>(rz_sql_result(database(handle), false));
}

void STDCALL mysql_free_result(MYSQL_RES *handle)
{
	if (handle)
		rz_sql_free_result(rows(handle));
}

unsigned int STDCALL mysql_num_fields(MYSQL_RES *handle)
{
	return handle ? rz_sql_num_fields(rows(handle)) : 0;
}

my_ulonglong STDCALL mysql_num_rows(MYSQL_RES *handle)
{
	return handle ? rz_sql_num_rows(rows(handle)) : 0;
}

MYSQL_ROW STDCALL mysql_fetch_row(MYSQL_RES *handle)
{
	if (!handle)
		return nullptr;
	auto row = rz_sql_fetch_row(rows(handle));
	if (!row)
	{
		if (const auto *error = rz_sql_fetch_error(rows(handle)))
			nlwarning("Rust MySQL could not read a query row: %s", error);
	}
	return row;
}

unsigned long *STDCALL mysql_fetch_lengths(MYSQL_RES *handle)
{
	return handle ? rz_sql_fetch_lengths(rows(handle)) : nullptr;
}

MYSQL_FIELD *STDCALL mysql_fetch_field_direct(MYSQL_RES *handle, unsigned int index)
{
	const auto type = handle ? rz_sql_field_type(rows(handle), index) : -1;
	if (type < 0)
		return nullptr;
	// CResultBase::getDateField only reads the type, during this call.
	thread_local MYSQL_FIELD field{};
	field.type = static_cast<enum_field_types>(type);
	return &field;
}

unsigned long STDCALL mysql_escape_string(char *out, const char *input, unsigned long size)
{
	char *next = out;
	for (unsigned long i = 0; i < size; ++i)
	{
		char escaped;
		switch (input[i])
		{
		case '\0': escaped = '0'; break;
		case '\n': escaped = 'n'; break;
		case '\r': escaped = 'r'; break;
		case '\x1a': escaped = 'Z'; break;
		case '\\': case '\'': case '"': escaped = input[i]; break;
		default: *next++ = input[i]; continue;
		}
		*next++ = '\\';
		*next++ = escaped;
	}
	*next = '\0';
	return static_cast<unsigned long>(next - out);
}
