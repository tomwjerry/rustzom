// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <winsock2.h>
#include "bytes.h"

namespace nel_bridge
{
enum class SocketStatus : std::uint32_t { Ok, WouldBlock, Closed, Error };

struct SocketTransfer
{
    SocketStatus status;
    std::uint32_t bytes;
    std::int32_t error;
};

extern "C"
{
SOCKET nel_socket_open(int family, int kind, int protocol, int *error);
void nel_socket_close(SOCKET handle);
int nel_socket_connect(SOCKET handle, const void *address, int size);
int nel_socket_bind(SOCKET handle, const void *address, int size);
int nel_socket_listen(SOCKET handle, int backlog);
SOCKET nel_socket_accept(SOCKET handle, void *address, int *size, int *error);
void nel_socket_read(SOCKET handle, std::uint8_t *data, std::uint32_t size,
                     bool nonblocking, SocketTransfer *result);
void nel_socket_write(SOCKET handle, Bytes data, SocketTransfer *result);
}

inline int socketResult(int error)
{
    if (!error)
        return 0;
    WSASetLastError(error);
    return SOCKET_ERROR;
}

inline SOCKET openSocket(int family, int kind, int protocol)
{
    int error = 0;
    SOCKET handle = nel_socket_open(family, kind, protocol, &error);
    if (handle == INVALID_SOCKET)
        WSASetLastError(error);
    return handle;
}

inline SOCKET acceptSocket(SOCKET listener, void *address, int *size)
{
    int error = 0;
    SOCKET handle = nel_socket_accept(listener, address, size, &error);
    if (handle == INVALID_SOCKET)
        WSASetLastError(error);
    return handle;
}
}
