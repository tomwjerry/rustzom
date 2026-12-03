// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on Ryzom's name_manager.h, copyright (C) 2010 Winch Gate Property Limited.

// The build preincludes this header for the upstream CharacterSynchronisation module.
#ifndef RYZOM_NAME_MANAGER_H
#define RYZOM_NAME_MANAGER_H

#include "nel/misc/types_nl.h"
#include "nel/misc/command.h"
#include "nel/misc/ucstring.h"
#include "game_share/character_sync_itf.h"

#include <map>
#include <set>
#include <string>
#include <vector>

namespace CHARSYNC { class CCharacterSync; }
namespace MSW { class CConnection; }
struct RustNameRegistry;

class CNameManager : public NLMISC::ICommandsHandler
{
    friend class CHARSYNC::CCharacterSync;

public:
    using TCharId = uint32;

    struct TCharSlot
    {
        uint32 UserId;
        uint8 CharIndex;

        TCharSlot() : TCharSlot(0xffff, 0xff) {}
        TCharSlot(uint32 userId, uint8 charIndex) : UserId(userId), CharIndex(charIndex) {}
        TCharSlot(uint32 charId) : TCharSlot(charId >> 4, uint8(charId & 0xf)) {}
        uint32 getCharId() const { return (UserId << 4) + CharIndex; }
        bool operator<(const TCharSlot &other) const
        {
            return UserId < other.UserId || (UserId == other.UserId && CharIndex < other.CharIndex);
        }
        bool operator==(const TCharSlot &other) const
        {
            return UserId == other.UserId && CharIndex == other.CharIndex;
        }
    };

    CNameManager();
    ~CNameManager();
    CNameManager(const CNameManager &) = delete;
    CNameManager &operator=(const CNameManager &) = delete;

    void loadAllNames();
    CHARSYNC::TCharacterNameResult isNameUsable(const ucstring &name, uint32 user, uint8 slot, uint32 home);
    CHARSYNC::TCharacterNameResult isGuildNameUsable(const ucstring &name, uint32 guild);
    bool assignName(uint32 charId, const ucstring &name, uint32 home, bool force = false);
    void liberateName(uint32 charId);
    uint32 findCharId(const std::string &name, uint32 home);
    uint32 findCharId(const std::string &name);
    ucstring renameCharacter(uint32 charId, uint32 home);
    void registerLoadedGuildNames(uint32 shard, const std::map<uint32, ucstring> &guilds,
        std::vector<uint32> &renamedGuildIds);
    bool assignGuildName(uint32 shard, uint32 guild, const ucstring &name);
    std::string getGuildName(uint32 guild) const;
    void releaseGuildName(uint32 shard, uint32 guild);

private:
    struct TFullName
    {
        std::string Name;
        TSessionId HomeSessionId;
    };

    // CharacterSynchronisation reads this slot-ordered view to send the
    // existing paginated entity translator snapshot and incremental messages.
    struct TNamesIndex
    {
        using TBToAMap = std::map<TCharSlot, TFullName>;
        TBToAMap Slots;
        const TBToAMap &getBToAMap() const { return Slots; }
        const TFullName *getA(TCharSlot slot) const
        {
            const auto it = Slots.find(slot);
            return it == Slots.end() ? nullptr : &it->second;
        }
    };

    RustNameRegistry *_Registry;
    TNamesIndex _Names;
    std::map<uint32, std::string> _AccountNames;
    std::set<TCharId> _ChangedNames;
    std::set<TCharId> _ReleasedNames;
    MSW::CConnection *_Database = nullptr;

    bool loadAccountNamesFromTxt();
    bool loadAccountNamesFromDatabase();
    bool loadCharacterNamesFromTxt();
    bool loadCharacterNamesFromDatabase();
    bool loadGuildsNamesFromTxt();
    bool loadForbiddenNames();
    bool loadReservedNames(const char *fileName);
    void saveGuildNames();
    ucstring generateDefaultName(uint32 charId, uint32 home);
    const std::string &getCommandHandlerName() const override;

    NLMISC_COMMAND_HANDLER_TABLE_BEGIN(CNameManager)
        NLMISC_COMMAND_HANDLER_ADD(CNameManager, dump, "display internal data about the name manager", "[all]")
        NLMISC_COMMAND_HANDLER_ADD(CNameManager, releaseGuildNamesForShard, "Release all the guild names that belong to the specified shard", "<shardId>")
    NLMISC_COMMAND_HANDLER_TABLE_END

    NLMISC_CLASS_COMMAND_DECL(dump);
    NLMISC_CLASS_COMMAND_DECL(releaseGuildNamesForShard);
};

#endif
