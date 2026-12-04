// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on Ryzom's name_manager.cpp, copyright (C) 2010 Winch Gate Property Limited.

#include "name_manager.h"

#include "bytes.h"
#include "database_mapping.h"
#include "game_share/backup_service_interface.h"
#include "game_share/shard_names.h"
#include "nel/misc/file.h"
#include "nel/misc/i_xml.h"
#include "nel/misc/path.h"
#include "nel/net/service.h"
#include "server_share/mail_forum_validator.h"
#include "server_share/mysql_wrapper.h"
#include "shard_unifier_bridge.h"

#include <fstream>
#include <sstream>

using CHARSYNC::TCharacterNameResult;
using namespace NLMISC;
using namespace NLNET;
using nel_bridge::Bytes;
using nel_bridge::TextSink;
using nel_bridge::assign_text;
using nel_bridge::bytes;

enum class Assignment : uint32 { Rejected, Unchanged, Changed };
enum class GuildRegistration : uint32 { Unchanged, Assigned, Renamed, Rejected };

using NameSink = void (*)(void *, uint32, uint32, Bytes, Bytes);
using ReleaseSink = void (*)(void *, uint32);

struct NameCounts
{
    size_t characters;
    size_t accounts;
    size_t guilds;
    size_t reserved;
    size_t forbidden;
};

extern "C"
{
RustNameRegistry *su_names_new();
void su_names_free(RustNameRegistry *);
void su_names_load_account(RustNameRegistry *, uint32, Bytes);
bool su_names_load(RustNameRegistry *, Bytes, uint32, uint32);
bool su_names_load_legacy(RustNameRegistry *, Bytes, uint32, uint32);
bool su_names_character(const RustNameRegistry *, uint32, void *, NameSink);
void su_names_visit_characters(const RustNameRegistry *, bool, void *, NameSink);
void su_names_start_snapshot(RustNameRegistry *, uint32);
void su_names_cancel_snapshot(RustNameRegistry *, uint32);
bool su_names_has_snapshots(const RustNameRegistry *);
bool su_names_snapshot_page(RustNameRegistry *, uint32, bool *, bool *, void *, NameSink);
void su_names_take_changes(RustNameRegistry *, void *, ReleaseSink, NameSink);
uint32 su_names_check(RustNameRegistry *, Bytes, uint32, uint8, uint32, bool);
Assignment su_names_assign(RustNameRegistry *, Bytes, uint32, uint32, bool);
bool su_names_release(RustNameRegistry *, uint32);
uint32 su_names_lookup(const RustNameRegistry *, Bytes, bool, uint32);
void su_names_default(const RustNameRegistry *, uint32, uint32, void *, TextSink);
void su_names_forbid(RustNameRegistry *, Bytes);
void su_names_reserve_for_user(RustNameRegistry *, Bytes, uint32);
uint32 su_names_check_guild(const RustNameRegistry *, Bytes, uint32);
GuildRegistration su_names_register_guild(RustNameRegistry *, Bytes, uint32, uint32);
void su_names_guild(const RustNameRegistry *, uint32, void *, TextSink);
bool su_names_release_guild(RustNameRegistry *, uint32, uint32);
size_t su_names_release_shard(RustNameRegistry *, uint32);
void su_names_guild_file(const RustNameRegistry *, void *, TextSink);
void su_names_counts(const RustNameRegistry *, NameCounts *);
}

namespace
{
constexpr const char *GuildNameFile = "guild_names.txt";
static_assert(TCharacterNameResult::cnr_ok == 0 &&
    TCharacterNameResult::cnr_invalid_name == 1 && TCharacterNameResult::cnr_already_exist == 2);

std::string writeFilePath(const char *file)
{
    return CPath::standardizePath(IService::getInstance()->WriteFilesDirectory.toString()) + file;
}

struct StoredName
{
    uint32 id = 0;
    uint32 home = 0;
    std::string name;
};

void copyStoredName(void *out, uint32 id, uint32 home, Bytes name, Bytes) noexcept
{
    *static_cast<StoredName *>(out) = {id, home, nel_bridge::string(name)};
}

void appendClientName(void *out, uint32 id, uint32 home, Bytes name, Bytes account) noexcept
{
    auto &entry = static_cast<std::vector<CHARSYNC::TNameEntry> *>(out)->emplace_back();
    ucstring fullName;
    fullName.fromUtf8(CShardNames::getInstance().makeFullName(nel_bridge::string(name), TSessionId(home)));
    entry.setName(fullName);
    entry.setUserId(id >> 4);
    entry.setCharIndex(static_cast<uint8>(id & 0xf));
    entry.setUserName(nel_bridge::string(account));
    entry.setShardId(home);
}
}

CNameManager::CNameManager() : _Registry(su_names_new()) {}
CNameManager::~CNameManager() { su_names_free(_Registry); }

const std::string &CNameManager::getCommandHandlerName() const
{
    static const std::string name = "nameManager";
    return name;
}

TCharacterNameResult CNameManager::isNameUsable(const ucstring &name, uint32 user, uint8 slot, uint32 home)
{
    // Keep the whole-name validation aligned with CEntityIdTranslator.
    return TCharacterNameResult(static_cast<TCharacterNameResult::TValues>(
        su_names_check(_Registry, bytes(name.toUtf8()), user, slot, home, true)));
}

TCharacterNameResult CNameManager::isGuildNameUsable(const ucstring &name, uint32 guild)
{
    return TCharacterNameResult(static_cast<TCharacterNameResult::TValues>(
        su_names_check_guild(_Registry, bytes(name.toUtf8()), guild)));
}

bool CNameManager::assignName(uint32 charId, const ucstring &ucName, uint32 home, bool force)
{
    const std::string original = ucName.toUtf8();
    const std::string name = toLower(original);
    StoredName previous;
    const bool hadName = su_names_character(_Registry, charId, &previous, copyStoredName);
    const auto result = su_names_assign(_Registry, bytes(force ? name : original), charId, home, force);
    if (result == Assignment::Rejected)
        return false;
    if (result == Assignment::Unchanged)
        return true;

    if (hadName)
    {
        // Mail follows a rename within the same home. Moving home leaves the
        // files in the original home directory.
        if (previous.home == home && previous.name != name)
        {
            if (CMailForumValidator::changeUserName(home, previous.name, name))
                nlinfo("NAMEMGR: char %u renamed from '%s' to '%s' in home %u, its mail and forum files go with it",
                    charId, previous.name.c_str(), name.c_str(), home);
            else
                nlwarning("NAMEMGR: char %u renamed from '%s' to '%s' in home %u, but no mail forum service got the rename",
                    charId, previous.name.c_str(), name.c_str(), home);
        }
        else if (previous.home != home)
        {
            nlinfo("NAMEMGR: char %u moved from home %u to %u, its mail and forum files stay in the old home",
                charId, previous.home, home);
        }
    }

    su::renameOnlineCharacter(charId, name, home);
    nlinfo("NAMEMGR: assigned name '%s' to char %u", name.c_str(), charId);
    return true;
}

void CNameManager::liberateName(uint32 charId)
{
    su_names_release(_Registry, charId);
}

void CNameManager::startSnapshot(uint32 client)
{
    su_names_start_snapshot(_Registry, client);
}

void CNameManager::cancelSnapshot(uint32 client)
{
    su_names_cancel_snapshot(_Registry, client);
}

bool CNameManager::hasPendingSnapshots() const
{
    return su_names_has_snapshots(_Registry);
}

bool CNameManager::nextSnapshotPage(uint32 client, bool &first, bool &last, std::vector<CHARSYNC::TNameEntry> &entries)
{
    return su_names_snapshot_page(_Registry, client, &first, &last, &entries, appendClientName);
}

void CNameManager::takeNameChanges(std::vector<uint32> &released, std::vector<CHARSYNC::TNameEntry> &changed)
{
    struct Outputs
    {
        std::vector<uint32> &released;
        std::vector<CHARSYNC::TNameEntry> &changed;
    };
    Outputs outputs{released, changed};
    const auto onRelease = [](void *out, uint32 id) noexcept {
        static_cast<Outputs *>(out)->released.push_back(id);
    };
    const auto onChange = [](void *out, uint32 id, uint32 home, Bytes name, Bytes account) noexcept {
        appendClientName(&static_cast<Outputs *>(out)->changed, id, home, name, account);
    };
    su_names_take_changes(_Registry, &outputs, onRelease, onChange);
}

uint32 CNameManager::findCharId(const std::string &name, uint32 home)
{
    return su_names_lookup(_Registry, bytes(name), true, home);
}

uint32 CNameManager::findCharId(const std::string &name)
{
    return su_names_lookup(_Registry, bytes(name), false, 0);
}

ucstring CNameManager::generateDefaultName(uint32 charId, uint32 home)
{
    std::string name;
    su_names_default(_Registry, charId, home, &name, assign_text);
    return name;
}

ucstring CNameManager::renameCharacter(uint32 charId, uint32 home)
{
    auto name = generateDefaultName(charId, home);
    if (name.empty())
    {
        nlwarning("NAMEMGR: no default name available for char %u in home %u", charId, home);
        StoredName previous;
        if (su_names_character(_Registry, charId, &previous, copyStoredName))
            return previous.name;
        return name;
    }
    nlverify(assignName(charId, name, home, true));
    return name;
}

void CNameManager::registerLoadedGuildNames(uint32 shard, const std::map<uint32, ucstring> &guilds,
    std::vector<uint32> &renamedGuildIds)
{
    bool changed = false;
    for (const auto &[id, name] : guilds)
    {
        const auto result = su_names_register_guild(_Registry, bytes(name.toUtf8()), shard, id);
        if (result == GuildRegistration::Rejected)
        {
            nlwarning("NAMEMGR: could not register guild %u for shard %u", id, shard);
            continue;
        }
        if (result == GuildRegistration::Renamed)
        {
            nlinfo("NAMEMGR: guild %u renamed from '%s' to '%s'", id, name.toUtf8().c_str(), getGuildName(id).c_str());
            renamedGuildIds.push_back(id);
        }
        changed |= result != GuildRegistration::Unchanged;
    }
    if (changed)
        saveGuildNames();
}

bool CNameManager::assignGuildName(uint32 shard, uint32 guild, const ucstring &name)
{
    const auto result = su_names_register_guild(_Registry, bytes(name.toUtf8()), shard, guild);
    if (result == GuildRegistration::Rejected)
    {
        nlwarning("NAMEMGR: could not register guild %u for shard %u", guild, shard);
        return false;
    }
    if (result != GuildRegistration::Unchanged)
        saveGuildNames();
    return result != GuildRegistration::Renamed;
}

std::string CNameManager::getGuildName(uint32 guild) const
{
    std::string name;
    su_names_guild(_Registry, guild, &name, assign_text);
    return name;
}

void CNameManager::releaseGuildName(uint32 shard, uint32 guild)
{
    if (su_names_release_guild(_Registry, shard, guild))
        saveGuildNames();
    else
        nlwarning("NAMEMGR: guild %u is not registered for shard %u", guild, shard);
}

void CNameManager::saveGuildNames()
{
    std::string content;
    su_names_guild_file(_Registry, &content, assign_text);
    if (content.empty())
    {
        Bsi.deleteFile(GuildNameFile);
        return;
    }
    CBackupMsgSaveFile message(GuildNameFile, CBackupMsgSaveFile::SaveFile, Bsi);
    message.DataMsg.serialBuffer(reinterpret_cast<uint8 *>(content.data()), static_cast<uint>(content.size()));
    Bsi.sendFile(message);
}

void CNameManager::loadAllNames()
{
    if (!loadAccountNamesFromDatabase() && !loadAccountNamesFromTxt())
        nlinfo("NAMEMGR::load: Failed to load account names from txt file");
    if (!loadCharacterNamesFromDatabase() && !loadCharacterNamesFromTxt())
        nlinfo("NAMEMGR::load: Failed to load character names from txt file");
    if (!loadGuildsNamesFromTxt())
        nlinfo("NAMEMGR::load: Failed to load guilds names from txt file");
    if (!loadForbiddenNames())
        nlwarning("NAMEMGR::load: Failed to load forbidden name file");
    if (!loadReservedNames("reserved_names.xml"))
        nlwarning("NAMEMGR::load: Failed to load reserved player name file");
    if (!loadReservedNames("dev_gm_names.xml"))
        nlwarning("NAMEMGR::load: Failed to load reserved dev and gm name file");

    NameCounts counts{};
    su_names_counts(_Registry, &counts);
    nlinfo("NameManager : checking %u loaded names...", static_cast<uint>(counts.characters));
    std::vector<StoredName> invalid;
    const auto append = [](void *out, uint32 id, uint32 home, Bytes name, Bytes) noexcept {
        static_cast<std::vector<StoredName> *>(out)->push_back({id, home, nel_bridge::string(name)});
    };
    su_names_visit_characters(_Registry, true, &invalid, append);
    for (const auto &[charId, home, previous] : invalid)
    {
        nlinfo("NameManager : renaming invalid character name '%s' for char %u", previous.c_str(), charId);
        const auto name = renameCharacter(charId, home);
        if (_Database && !name.empty())
        {
            auto character = RSMGR::CCharacter::load(*_Database, charId, __FILE__, __LINE__);
            if (character != nullptr)
            {
                character->setCharName(name.toUtf8());
                character->update(*_Database);
            }
        }
    }
}

bool CNameManager::loadAccountNamesFromDatabase()
{
    if (!_Database || !_Database->query("SELECT user_id, user_name FROM ring_users"))
        return false;
    CUniquePtr<MSW::CUseResult> result(_Database->useResult());
    while (result->fetchRow())
    {
        uint32 id = 0;
        std::string name;
        result->getField(0, id);
        result->getField(1, name);
        su_names_load_account(_Registry, id, bytes(name));
    }
    return true;
}

bool CNameManager::loadCharacterNamesFromDatabase()
{
    if (!_Database || !_Database->query("SELECT char_id, char_name, home_mainland_session_id FROM characters"))
        return false;
    CUniquePtr<MSW::CUseResult> result(_Database->useResult());
    while (result->fetchRow())
    {
        uint32 id = 0, home = 0;
        std::string name;
        result->getField(0, id);
        result->getField(1, name);
        result->getField(2, home);
        if (!su_names_load(_Registry, bytes(name), id, home))
            nlwarning("NAMEMGR: duplicate character name row for char %u, name '%s' in home %u", id, name.c_str(), home);
    }
    return true;
}

bool CNameManager::loadAccountNamesFromTxt()
{
    std::ifstream input(BsiGlobal.getLocalPath() + "account_names.txt");
    if (!input)
        return false;
    for (std::string line; std::getline(input, line);)
    {
        std::istringstream row(line);
        uint32 id = 0;
        std::string name, extra;
        if (row >> name >> id && id && !(row >> extra))
            su_names_load_account(_Registry, id, bytes(name));
        else if (!line.empty())
            nlwarning("NAMEMGR: invalid account name row '%s'", line.c_str());
    }
    return !input.bad();
}

bool CNameManager::loadCharacterNamesFromTxt()
{
    std::ifstream input(BsiGlobal.getLocalPath() + "character_names.txt");
    if (!input)
        return false;
    for (std::string line; std::getline(input, line);)
    {
        std::istringstream row(line);
        uint32 user = 0, slot = 0, home = 0;
        std::string name, extra;
        if (!(row >> name))
            continue;
        if (!(row >> user >> slot) || user == 0 || user > 0x0fffffffu || slot > 15 ||
            (!(row >> std::ws).eof() && (!(row >> home) || row >> extra)))
        {
            nlwarning("NAMEMGR: invalid character name row '%s'", line.c_str());
            continue;
        }
        const uint32 id = (user << 4) | slot;
        if (!su_names_load_legacy(_Registry, bytes(name), id, home))
            nlwarning("NAMEMGR: invalid character name '%s' for char %u", name.c_str(), id);
    }
    return !input.bad();
}

bool CNameManager::loadGuildsNamesFromTxt()
{
    std::ifstream input(Bsi.getLocalPath() + GuildNameFile);
    if (!input)
        return false;
    for (std::string line; std::getline(input, line);)
    {
        // Read the two legacy signed numeric fields from the end of the row.
        if (!line.empty() && line.back() == '\r')
            line.pop_back();
        if (line.empty())
            continue;
        const auto guildSeparator = line.rfind(' ');
        const auto shardSeparator = guildSeparator == std::string::npos || guildSeparator == 0 ?
            std::string::npos : line.rfind(' ', guildSeparator - 1);
        if (shardSeparator == std::string::npos)
        {
            nlwarning("NAMEMGR: invalid guild name row '%s'", line.c_str());
            continue;
        }
        std::istringstream ids(line.substr(shardSeparator + 1));
        sint32 shard = 0, guild = 0;
        std::string extra;
        if (!(ids >> shard >> guild) || !shard || !guild || ids >> extra)
        {
            nlwarning("NAMEMGR: invalid guild IDs in row '%s'", line.c_str());
            continue;
        }
        const auto result = su_names_register_guild(_Registry, bytes(line.substr(0, shardSeparator)),
            static_cast<uint32>(shard), static_cast<uint32>(guild));
        if (result == GuildRegistration::Renamed || result == GuildRegistration::Rejected)
            nlwarning("NAMEMGR: guild %u could not keep its stored name '%s'", static_cast<uint32>(guild), line.c_str());
    }
    return !input.bad();
}

bool CNameManager::loadForbiddenNames()
{
    std::ifstream input(writeFilePath("invalid_entity_names.txt"));
    if (!input)
        return false;
    for (std::string line; std::getline(input, line);)
    {
        if (!line.empty() && line.back() == '\r')
            line.pop_back();
        if (!line.empty())
            su_names_forbid(_Registry, bytes(line));
    }
    return !input.bad();
}

bool CNameManager::loadReservedNames(const char *fileName)
{
    CIFile file;
    if (!file.open(writeFilePath(fileName)))
        return false;
    CIXml xml;
    if (!xml.init(file))
        return false;
    std::map<std::string, uint32> reserved;
    xml.serialCont(reserved);
    for (const auto &[name, user] : reserved)
        su_names_reserve_for_user(_Registry, bytes(name), user);
    return true;
}

NLMISC_CLASS_COMMAND_IMPL(CNameManager, dump)
{
    NameCounts counts{};
    su_names_counts(_Registry, &counts);
    if (args.size() == 1 && args[0] == "all")
    {
        log.displayNL("Dumping %u character names :", static_cast<uint>(counts.characters));
        const auto display = [](void *out, uint32 id, uint32 home, Bytes name, Bytes) noexcept {
            static_cast<CLog *>(out)->displayNL("  User %u, Slot %u (char_id %u) : Name '%s' on session %u",
                id >> 4, id & 0xf, id, nel_bridge::string(name).c_str(), home);
        };
        su_names_visit_characters(_Registry, false, &log, display);
        return true;
    }
    if (!args.empty())
        return false;

    log.displayNL("Dumping NameManager internal state :");
    log.displayNL(" - %u character names", static_cast<uint>(counts.characters));
    log.displayNL(" - %u account names", static_cast<uint>(counts.accounts));
    log.displayNL(" - %u guild names", static_cast<uint>(counts.guilds));
    log.displayNL(" - %u reserved names", static_cast<uint>(counts.reserved));
    log.displayNL(" - %u forbidden names", static_cast<uint>(counts.forbidden));
    log.displayNL("End of dump");
    return true;
}

NLMISC_CLASS_COMMAND_IMPL(CNameManager, releaseGuildNamesForShard)
{
    if (args.size() != 1)
        return false;
    const uint32 shard = atoui(args[0].c_str());
    const auto count = su_names_release_shard(_Registry, shard);
    log.displayNL("Released %u guild names for shard %u", static_cast<uint>(count), shard);
    if (count)
        saveGuildNames();
    return true;
}
