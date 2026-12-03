// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "bytes.h"

extern "C" bool lgs_write_archive(
    nel_bridge::Bytes root, nel_bridge::Bytes stamp, bool minutely, nel_bridge::Bytes wire,
    nel_bridge::TextSink sink, void *output, void *diagnostic);
