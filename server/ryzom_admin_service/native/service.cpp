// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on ryzom_admin_service.cpp.
// Copyright (C) 2010 Winch Gate Property Limited.
// Copyright (C) 2014 Jan BOON (Kaetemi) <jan.boon@kaetemi.be>

#include "nel/net/service.h"
#include "bridge.h"

using namespace NLMISC;
using namespace NLNET;

extern void aes_forceLink();
extern void aesclient_forceLink();

class RustAdminService final : public IService
{
public:
    RustAdminService()
    {
        // The AS factory is defined in admin.cpp. Pull in the legacy AES roles.
        aes_forceLink();
        aesclient_forceLink();
    }

    void init() override {}
    bool update() override { return true; }
    void release() override {}

    const char *longName() { loadNames(); return long_name.c_str(); }
    const char *shortName() { loadNames(); return short_name.c_str(); }

private:
    void loadNames()
    {
        if (names_loaded)
            return;
        const auto suffix = getLongArg("adminname");
        const auto full = getLongArg("fulladminname");
        const auto short_arg = getLongArg("shortadminname");
        ras::ras_service_names(
            {nel_bridge::bytes(suffix), haveLongArg("adminname")},
            {nel_bridge::bytes(full), haveLongArg("fulladminname")},
            {nel_bridge::bytes(short_arg), haveLongArg("shortadminname")},
            nel_bridge::assign_text, &long_name, &short_name);
        names_loaded = true;
    }

    std::string long_name;
    std::string short_name;
    bool names_loaded = false;
};

NLNET_SERVICE_MAIN(RustAdminService, scn->shortName(), scn->longName(), 0, EmptyCallbackArray, "", "");
