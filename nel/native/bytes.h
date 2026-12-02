// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace nel_bridge
{
struct Bytes
{
    const std::uint8_t *data;
    std::size_t size;
};

using TextSink = void (*)(void *, Bytes);

inline Bytes bytes(const std::string &text)
{
    return {reinterpret_cast<const std::uint8_t *>(text.data()), text.size()};
}

inline std::string string(Bytes text)
{
    return text.size ? std::string(reinterpret_cast<const char *>(text.data), text.size) : std::string();
}

extern "C" inline void assign_text(void *out, Bytes text) noexcept
{
    *static_cast<std::string *>(out) = string(text);
}

extern "C" inline void append_text(void *out, Bytes text) noexcept
{
    static_cast<std::vector<std::string> *>(out)->push_back(string(text));
}
}
