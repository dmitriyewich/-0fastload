#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <intrin.h>

#include <cstddef>
#include <cstdint>

static_assert(sizeof(void*) == 4, "!0fastload.asi must be built for Win32.");
extern "C" int _fltused = 0;
// Explicit string intrinsics keep these CRT shims from calling themselves under /O1.
#pragma function(memcpy, memset)
extern "C" void* __cdecl memcpy(void* dst, const void* src, std::size_t size) {
    __movsb(static_cast<unsigned char*>(dst), static_cast<const unsigned char*>(src), size);
    return dst;
}
extern "C" void* __cdecl memset(void* dst, int value, std::size_t size) {
    __stosb(static_cast<unsigned char*>(dst), static_cast<unsigned char>(value), size);
    return dst;
}

namespace fastload_launch {
namespace detail {

// A DNS name can take 253 characters, plus the flag and terminator.
constexpr std::size_t kArgumentCapacity = 256;

inline bool IsSpace(wchar_t ch) { return ch == L' ' || ch == L'\t'; }
inline bool IsFlagPrefix(wchar_t ch) { return ch == L'-' || ch == L'/'; }
inline wchar_t LowerAscii(wchar_t ch) {
    return ch >= L'A' && ch <= L'Z' ? static_cast<wchar_t>(ch + (L'a' - L'A')) : ch;
}

inline const wchar_t* SkipProgramName(const wchar_t* cursor) {
    bool quoted = false;
    while (*cursor && (quoted || !IsSpace(*cursor))) {
        if (*cursor++ == L'"') quoted = !quoted;
    }
    return cursor;
}

inline const wchar_t* ReadArgument(const wchar_t* cursor, wchar_t (&argument)[kArgumentCapacity]) {
    std::size_t length = 0;
    auto append = [&](wchar_t ch) {
        if (length < kArgumentCapacity - 1) argument[length] = ch;
        if (length < kArgumentCapacity) ++length;
    };

    bool quoted = false;
    while (*cursor && (quoted || !IsSpace(*cursor))) {
        std::size_t slashes = 0;
        while (*cursor == L'\\') {
            ++slashes;
            ++cursor;
        }
        if (*cursor == L'"') {
            for (std::size_t i = 0; i < slashes / 2; ++i) append(L'\\');
            if (slashes % 2) {
                append(L'"');
            } else if (quoted && cursor[1] == L'"') {
                append(L'"');
                ++cursor;
            } else {
                quoted = !quoted;
            }
            ++cursor;
            continue;
        }
        for (std::size_t i = 0; i < slashes; ++i) append(L'\\');
        if (!*cursor || (!quoted && IsSpace(*cursor))) break;
        append(*cursor++);
    }

    argument[length < kArgumentCapacity ? length : 0] = L'\0';
    return cursor;
}

inline bool IsPort(const wchar_t* value) {
    unsigned port = 0;
    for (; *value; ++value) {
        if (*value < L'0' || *value > L'9') return false;
        port = port * 10 + static_cast<unsigned>(*value - L'0');
        if (port > 65535) return false;
    }
    return port != 0;
}

inline bool IsHost(const wchar_t* value, bool attached) {
    constexpr wchar_t kLocalhost[] = L"localhost";
    if (!*value || *value == L'-') return false;

    bool hasNamePart = false;
    bool dotted = false;
    unsigned colons = 0;
    std::size_t length = 0;
    bool localhost = true;
    for (const wchar_t* cursor = value; *cursor; ++cursor, ++length) {
        const wchar_t ch = LowerAscii(*cursor);
        if (localhost && (length >= sizeof(kLocalhost) / sizeof(*kLocalhost) - 1 || ch != kLocalhost[length]))
            localhost = false;
        if ((ch >= L'a' && ch <= L'z') || (ch >= L'0' && ch <= L'9') || ch >= L'\x0080') {
            hasNamePart = true;
        } else if (ch == L'.') {
            dotted = true;
        } else if (ch == L':') {
            ++colons;
        } else if (ch != L'-' && ch != L'_' && !(ch == L'[' && cursor == value) &&
                   !(ch == L']' && !cursor[1])) {
            return false;
        }
    }
    if (!hasNamePart && colons < 2) return false;
    // Bare attached host names are ambiguous with switches like -help.
    return !attached || dotted || colons >= 2 || (localhost && length == sizeof(kLocalhost) / sizeof(*kLocalhost) - 1);
}

}  // namespace detail

inline bool HasSampArguments(const wchar_t* commandLine) {
    if (!commandLine) return false;

    const wchar_t* cursor = detail::SkipProgramName(commandLine);
    wchar_t pendingValue = L'\0';
    while (*cursor) {
        while (detail::IsSpace(*cursor)) ++cursor;
        wchar_t argument[detail::kArgumentCapacity];
        cursor = detail::ReadArgument(cursor, argument);

        if ((pendingValue == L'h' && detail::IsHost(argument, false)) ||
            (pendingValue == L'p' && detail::IsPort(argument))) return true;
        pendingValue = L'\0';

        if (!detail::IsFlagPrefix(argument[0]) || !argument[1]) continue;
        const wchar_t flag = detail::LowerAscii(argument[1]);
        const wchar_t* value = argument + 2;
        if (!*value) {
            if (flag == L'c' || flag == L'd') return true;
            if (flag == L'h' || flag == L'p') pendingValue = flag;
        } else if ((flag == L'h' && detail::IsHost(value, true)) ||
                   (flag == L'p' && detail::IsPort(value))) {
            return true;
        }
    }
    return false;
}

inline bool SampModuleLoaded() { return GetModuleHandleW(L"samp.dll") != nullptr; }
inline bool LooksLikeSamp() { return HasSampArguments(GetCommandLineW()) || SampModuleLoaded(); }

}  // namespace fastload_launch

namespace fastload_patch {

constexpr std::uintptr_t kImageBase = 0x00400000;
constexpr std::size_t kPageSize = 0x1000;
constexpr std::size_t kMaxPatches = 8;

struct Patch {
    std::uintptr_t address;
    std::size_t size;
    unsigned char original[10];
    unsigned char replacement[10];
};

template <std::size_t Size>
constexpr Patch Bytes(std::uintptr_t address, const unsigned char (&original)[Size],
                      const unsigned char (&replacement)[Size]) {
    static_assert(Size <= sizeof(Patch::original));
    Patch patch{address, Size, {}, {}};
    for (std::size_t i = 0; i < Size; ++i) {
        patch.original[i] = original[i];
        patch.replacement[i] = replacement[i];
    }
    return patch;
}

enum class Access { Read, Write, Code };

inline bool ImageMemory(std::uintptr_t address, std::size_t size, std::uintptr_t base, Access access) {
    MEMORY_BASIC_INFORMATION region{};
    if (!VirtualQuery(reinterpret_cast<const void*>(address), &region, sizeof(region))
        || region.State != MEM_COMMIT || region.Type != MEM_IMAGE
        || reinterpret_cast<std::uintptr_t>(region.AllocationBase) != base
        || (region.Protect & PAGE_GUARD)) return false;

    const DWORD protection = region.Protect & 0xFF;
    const bool code = protection == PAGE_EXECUTE_READ || protection == PAGE_EXECUTE_READWRITE
                   || protection == PAGE_EXECUTE_WRITECOPY;
    const bool data = protection == PAGE_READONLY || protection == PAGE_READWRITE
                   || protection == PAGE_WRITECOPY;
    const bool write = protection == PAGE_READWRITE || protection == PAGE_WRITECOPY
                    || protection == PAGE_EXECUTE_READWRITE || protection == PAGE_EXECUTE_WRITECOPY;
    const bool allowed = access == Access::Code ? code : access == Access::Write ? write : (code || data);
    const auto offset = address - reinterpret_cast<std::uintptr_t>(region.BaseAddress);
    return allowed && offset < region.RegionSize && size <= region.RegionSize - offset;
}

inline bool Equal(std::uintptr_t address, const unsigned char* bytes, std::size_t size) {
    const auto* actual = reinterpret_cast<const volatile unsigned char*>(address);
    for (std::size_t i = 0; i < size; ++i) {
        if (actual[i] != bytes[i]) return false;
    }
    return true;
}

inline bool Matches(const Patch& patch, bool reverse = false) {
    return ImageMemory(patch.address, patch.size, kImageBase, Access::Code)
        && Equal(patch.address, reverse ? patch.replacement : patch.original, patch.size);
}

#pragma pack(push, 1)
struct RelativeCall {
    unsigned char opcode;
    std::uint32_t displacement;
};
#pragma pack(pop)

static_assert(sizeof(RelativeCall) == 5);

inline std::uintptr_t Target(std::uintptr_t site, RelativeCall instruction) {
    return site + sizeof(instruction) + instruction.displacement;
}

inline bool ReadBranch(std::uintptr_t site, unsigned char opcode, RelativeCall& branch) {
    if (!ImageMemory(site, sizeof(branch), kImageBase, Access::Code)) return false;
    memcpy(&branch, reinterpret_cast<const void*>(site), sizeof(branch));
    return branch.opcode == opcode;
}

inline bool BranchTo(std::uintptr_t site, unsigned char opcode, std::uintptr_t target) {
    RelativeCall branch{};
    return ReadBranch(site, opcode, branch) && Target(site, branch) == target;
}

template <typename Function>
bool Call(Patch& patch, std::uintptr_t site, std::uintptr_t vanilla, std::uintptr_t hook,
          Function& original, HMODULE compatibleModule = nullptr) {
    RelativeCall prior{};
    if (!ReadBranch(site, 0xE8, prior)) return false;
    const auto target = Target(site, prior);
    const auto module = target == vanilla ? kImageBase : reinterpret_cast<std::uintptr_t>(compatibleModule);
    if (!module || !ImageMemory(target, 1, module, Access::Code)) return false;
    const RelativeCall replacement{0xE8, static_cast<std::uint32_t>(hook - site - sizeof(RelativeCall))};
    patch.address = site;
    patch.size = sizeof(prior);
    memcpy(patch.original, &prior, sizeof(prior));
    memcpy(patch.replacement, &replacement, sizeof(replacement));
    original = reinterpret_cast<Function>(target);
    return true;
}

struct Page {
    std::uintptr_t address;
    DWORD protection;
    bool open;
};

inline bool Open(Page& page, bool saveProtection) {
    if (page.open) return true;
    DWORD previous = 0;
    if (!VirtualProtect(reinterpret_cast<void*>(page.address), kPageSize, PAGE_EXECUTE_READWRITE, &previous))
        return false;
    if (saveProtection) page.protection = previous;
    page.open = true;
    return true;
}

inline bool Close(Page* pages, std::size_t count) {
    bool restored = true;
    for (std::size_t i = 0; i < count; ++i) {
        auto& page = pages[i];
        if (!page.open) continue;
        DWORD previous = 0;
        if (VirtualProtect(reinterpret_cast<void*>(page.address), kPageSize, page.protection, &previous))
            page.open = false;
        else
            restored = false;
    }
    return restored;
}

inline bool Flush(const Page* pages, std::size_t count) {
    bool flushed = true;
    const HANDLE process = GetCurrentProcess();
    for (std::size_t i = 0; i < count; ++i) {
        if (!FlushInstructionCache(process, reinterpret_cast<const void*>(pages[i].address), kPageSize))
            flushed = false;
    }
    return flushed;
}

// All callers apply at startup, or restore from the owning WinMain thread.
inline bool Apply(const Patch* patches, std::size_t count, bool reverse = false) {
    if (!count || count > kMaxPatches) return false;
    Page pages[kMaxPatches]{};
    std::size_t pageForPatch[kMaxPatches]{};
    std::size_t pageCount = 0;
    for (std::size_t i = 0; i < count; ++i) {
        const auto& patch = patches[i];
        const auto page = patch.address & ~(kPageSize - 1);
        if (!patch.size || patch.size > sizeof(patch.original)
            || patch.address - page + patch.size > kPageSize || !Matches(patch, reverse)) return false;
        std::size_t index = 0;
        while (index < pageCount && pages[index].address != page) ++index;
        if (index == pageCount) pages[pageCount++].address = page;
        pageForPatch[i] = index;
    }

    for (std::size_t i = 0; i < pageCount; ++i) {
        if (!Open(pages[i], true)) {
            if (!Close(pages, pageCount)) (void)Close(pages, pageCount);
            return false;
        }
    }
    for (std::size_t i = 0; i < count; ++i) {
        const auto& patch = patches[i];
        if (!Equal(patch.address, reverse ? patch.replacement : patch.original, patch.size)) {
            if (!Close(pages, pageCount)) (void)Close(pages, pageCount);
            return false;
        }
    }
    for (std::size_t i = 0; i < count; ++i) {
        const auto& patch = patches[i];
        memcpy(reinterpret_cast<void*>(patch.address), reverse ? patch.original : patch.replacement, patch.size);
    }

    if (Flush(pages, pageCount) && Close(pages, pageCount)) return true;

    for (std::size_t i = 0; i < pageCount; ++i) (void)Open(pages[i], false);
    for (std::size_t i = 0; i < count; ++i) {
        const auto& patch = patches[i];
        const auto* written = reverse ? patch.original : patch.replacement;
        if (pages[pageForPatch[i]].open && Equal(patch.address, written, patch.size))
            memcpy(reinterpret_cast<void*>(patch.address), reverse ? patch.replacement : patch.original, patch.size);
    }
    if (!Flush(pages, pageCount)) (void)Flush(pages, pageCount);
    if (!Close(pages, pageCount)) (void)Close(pages, pageCount);
    return false;
}

}  // namespace fastload_patch

namespace fastload_sp {

using FrontendFn = void (__cdecl*)();
using CameraFn = void* (__cdecl*)(void*);
using CheckSlotFn = bool (__cdecl*)(int);
using LoadErrorFn = void* (__thiscall*)(void*, int, const char*, const char*);

inline FrontendFn g_originalFrontend{};
inline CameraFn g_originalCamera{};
inline CheckSlotFn g_originalCheckSlot{};
inline LoadErrorFn g_originalLoadError{};

constexpr int kNoSlot = -1;
constexpr int kSlotCount = 8;
constexpr char kSlotFile[] = "!0fastload_lastslot.bin";

struct SlotFilePath {
    char path[MAX_PATH];
    std::size_t prefixLength;
};

inline bool MakeSlotPath(const char* base, SlotFilePath& result) {
    if (!base) return false;
    constexpr std::size_t maxBase = MAX_PATH - sizeof(kSlotFile);
    std::size_t length = 0;
    while (length < maxBase && base[length]) ++length;
    if (length == 0 || base[length]) return false;
    const bool needsSlash = base[length - 1] != '\\' && base[length - 1] != '/';
    if (needsSlash && length == maxBase) return false;

    for (std::size_t i = 0; i < length; ++i) result.path[i] = base[i];
    if (needsSlash) result.path[length++] = '\\';
    result.prefixLength = length;
    for (char c : kSlotFile) result.path[length++] = c;
    return true;
}

inline bool ValidSlot(int slot) {
    return slot >= 0 && slot < kSlotCount;
}

using SlotOpenFn = decltype(&CreateFileA);
inline SlotOpenFn g_openSlotFile{};

inline void InitializeSlotFiles(bool modLoader) {
    if (!modLoader) {
        g_openSlotFile = &CreateFileA;
        return;
    }
    // Mod Loader can redirect even absolute paths through the ASI import table.
    const HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    g_openSlotFile = kernel ? reinterpret_cast<SlotOpenFn>(GetProcAddress(kernel, "CreateFileA")) : nullptr;
}

inline HANDLE OpenSlotFile(const char* path, DWORD access, DWORD share, DWORD creation) {
    return g_openSlotFile
        ? g_openSlotFile(path, access, share, nullptr, creation, FILE_ATTRIBUTE_NORMAL, nullptr)
        : INVALID_HANDLE_VALUE;
}

inline int ReadSlot(const SlotFilePath& path) {
    HANDLE file = OpenSlotFile(path.path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE, OPEN_EXISTING);
    if (file == INVALID_HANDLE_VALUE) return kNoSlot;
    unsigned char bytes[2];
    DWORD size = 0;
    const BOOL ok = ReadFile(file, bytes, sizeof(bytes), &size, nullptr);
    CloseHandle(file);
    return ok && size == 1 && ValidSlot(bytes[0]) ? bytes[0] : kNoSlot;
}

inline void FormatHex(char* output, DWORD value) {
    constexpr char digits[] = "0123456789abcdef";
    for (int i = 7; i >= 0; --i) {
        output[i] = digits[value & 15];
        value >>= 4;
    }
}

inline bool WriteSlot(const SlotFilePath& path, int slot) {
    if (!ValidSlot(slot)) return false;
    constexpr char tempName[] = "!0fl.00000000.00000000";
    static_assert(sizeof(tempName) <= sizeof(kSlotFile));
    static LONG sequence;
    char temporary[MAX_PATH];
    for (std::size_t i = 0; i < path.prefixLength; ++i) temporary[i] = path.path[i];
    char* name = temporary + path.prefixLength;
    for (std::size_t i = 0; i < sizeof(tempName); ++i) name[i] = tempName[i];
    FormatHex(name + 5, GetCurrentProcessId());

    HANDLE file = INVALID_HANDLE_VALUE;
    for (int attempt = 0; attempt < 3; ++attempt) {
        FormatHex(name + 14, static_cast<DWORD>(InterlockedIncrement(&sequence)));
        file = OpenSlotFile(temporary, GENERIC_WRITE, 0, CREATE_NEW);
        if (file != INVALID_HANDLE_VALUE) break;
        if (GetLastError() != ERROR_FILE_EXISTS) return false;
    }
    if (file == INVALID_HANDLE_VALUE) return false;

    const auto value = static_cast<unsigned char>(slot);
    DWORD written = 0;
    const BOOL ok = WriteFile(file, &value, sizeof(value), &written, nullptr);
    const BOOL closed = CloseHandle(file);
    if (ok && closed && written == sizeof(value)) {
        for (int attempt = 0; attempt < 3; ++attempt) {
            if (MoveFileExA(temporary, path.path, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) return true;
            const DWORD error = GetLastError();
            // Windows can report ACCESS_DENIED during a concurrent replacement.
            if (attempt == 2 || (error != ERROR_SHARING_VIOLATION && error != ERROR_LOCK_VIOLATION
                && error != ERROR_ACCESS_DENIED)) break;
            Sleep(1);
        }
    }
    DeleteFileA(temporary);
    return false;
}

constexpr std::uintptr_t kGetUserFiles = 0x00744FB0;
constexpr std::uintptr_t kMenuManager = 0x00BA6748;
constexpr std::uintptr_t kMissionPack = 0x00B72910;
constexpr std::uintptr_t kUserPause = 0x00B7CB49;
constexpr std::uintptr_t kSaveStatus = 0x00C17034;
constexpr std::uintptr_t kGameState = 0x00C8D4C0;

constexpr DWORD kFrontendState = 7;
constexpr DWORD kPlayingState = 9;
constexpr unsigned char kLoadPage = 13;
constexpr int kStartupTicks = 2;
constexpr int kMaxHiddenTicks = 16;

enum MenuOffset : std::size_t {
    kDeactivate = 0x32,
    kActive = 0x5C,
    kLoading = 0x60,
    kPage = 0x15D,
    kSlot = 0x15F,
    kLoadRequest = 0x1B3C,
};

enum class LoadResult : unsigned char { Pending, Accepted, Rejected, Restored, Superseded };

struct AutoLoadAttempt {
    int slot;
    unsigned char previousPage;
    unsigned char previousSlot;
    unsigned char previousMissionPack;
    unsigned char previousUserPause;
    DWORD previousSaveStatus;
    LoadResult result;
};

inline AutoLoadAttempt* g_autoLoad{};
inline bool g_enabled{};
inline bool g_hideCamera{};
inline bool g_sampDetected{};
inline int g_startupTicks{};
inline int g_autoloadHideTicks{};

inline bool IsSampNow() {
    if (!g_sampDetected) g_sampDetected = fastload_launch::SampModuleLoaded();
    return g_sampDetected;
}

inline volatile unsigned char* Menu() {
    return reinterpret_cast<volatile unsigned char*>(kMenuManager);
}

inline volatile unsigned char& MissionPack() {
    return *reinterpret_cast<volatile unsigned char*>(kMissionPack);
}

inline volatile unsigned char& UserPause() {
    return *reinterpret_cast<volatile unsigned char*>(kUserPause);
}

inline volatile DWORD& SaveStatus() {
    return *reinterpret_cast<volatile DWORD*>(kSaveStatus);
}

inline bool CurrentSlotPath(SlotFilePath& path) {
    using GetUserFilesFn = char* (__cdecl*)();
    if (IsSampNow()) return false;
    const char* base = reinterpret_cast<GetUserFilesFn>(kGetUserFiles)();
    return !IsSampNow() && MakeSlotPath(base, path);
}

inline void RestoreAutoLoad(AutoLoadAttempt& attempt) {
    auto* menu = Menu();
    if (menu[kPage] == kLoadPage) menu[kPage] = attempt.previousPage;
    if (menu[kSlot] == attempt.slot) menu[kSlot] = attempt.previousSlot;
    // Only the stock load page owns this flag and its validator consumes it.
    menu[kLoadRequest] = 0;
    if (MissionPack() == 0) MissionPack() = attempt.previousMissionPack;
    if (UserPause() == 0) UserPause() = attempt.previousUserPause;
    if (attempt.result == LoadResult::Rejected) SaveStatus() = attempt.previousSaveStatus;
    attempt.result = LoadResult::Restored;
}

inline void* __cdecl CameraBeginSP(void* camera) {
    if (g_enabled && g_hideCamera && !IsSampNow()) return nullptr;
    return g_originalCamera(camera);
}

inline bool __cdecl CheckSlotSP(int slot) {
    if (!g_enabled) return g_originalCheckSlot(slot);
    if (g_autoLoad && g_autoLoad->result == LoadResult::Pending) {
        if (g_autoLoad->slot != slot) {
            const bool accepted = g_originalCheckSlot(slot);
            if (accepted) g_autoLoad->result = LoadResult::Superseded;
            return accepted;
        }
        const bool accepted = !IsSampNow() && g_originalCheckSlot(slot) && !IsSampNow();
        g_autoLoad->result = accepted ? LoadResult::Accepted : LoadResult::Rejected;
        return accepted;
    }

    const bool accepted = g_originalCheckSlot(slot);
    if (accepted && !g_autoLoad && ValidSlot(slot)) {
        SlotFilePath path;
        if (CurrentSlotPath(path)) (void)WriteSlot(path, slot);
    }
    return accepted;
}

inline void* __fastcall LoadErrorSP(void* menu, void*, int page, const char* title, const char* text) {
    // This call is reached immediately after the stock validator rejects page 13.
    if (g_enabled && g_autoLoad && g_autoLoad->result == LoadResult::Rejected && menu == Menu()) {
        RestoreAutoLoad(*g_autoLoad);
        return nullptr;
    }
    return g_originalLoadError(menu, page, title, text);
}

inline bool CanAutoLoad() {
    auto* menu = Menu();
    return menu[kActive] && !menu[kDeactivate] && !menu[kLoading] && !menu[kLoadRequest] && menu[kPage] != kLoadPage;
}

inline void __cdecl FrontendIdleSP() {
    if (!g_enabled || (g_startupTicks == kStartupTicks && g_autoloadHideTicks == 0) || g_hideCamera || IsSampNow()) {
        g_originalFrontend();
        return;
    }

    const DWORD state = *reinterpret_cast<volatile const DWORD*>(kGameState);
    if (state != kFrontendState) {
        if (state >= kPlayingState) {
            g_startupTicks = kStartupTicks;
            g_autoloadHideTicks = 0;
        }
        g_originalFrontend();
        return;
    }

    const bool tryAutoload = g_startupTicks == kStartupTicks - 1;
    if (g_startupTicks == kStartupTicks) {
        --g_autoloadHideTicks;
    } else {
        ++g_startupTicks;
    }

    AutoLoadAttempt attempt{};
    SlotFilePath path;
    if (tryAutoload && CanAutoLoad() && CurrentSlotPath(path)) {
        const int slot = ReadSlot(path);
        if (slot != kNoSlot && !IsSampNow() && CanAutoLoad()) {
            auto* menu = Menu();
            attempt = {slot, menu[kPage], menu[kSlot], MissionPack(), UserPause(), SaveStatus(), LoadResult::Pending};
            menu[kSlot] = static_cast<unsigned char>(slot);
            menu[kPage] = kLoadPage;
            menu[kLoadRequest] = 1;
            MissionPack() = 0;
            UserPause() = 0;
            g_autoLoad = &attempt;
        }
    }

    g_hideCamera = true;
    g_originalFrontend();
    g_hideCamera = false;
    if (g_autoLoad) {
        if (attempt.result == LoadResult::Accepted) {
            g_autoloadHideTicks = kMaxHiddenTicks - kStartupTicks;
        } else if (attempt.result != LoadResult::Restored && attempt.result != LoadResult::Superseded) {
            RestoreAutoLoad(attempt);
        }
        g_autoLoad = nullptr;
    }
}

} // namespace fastload_sp

namespace {

using fastload_patch::Access;
using fastload_patch::Apply;
using fastload_patch::BranchTo;
using fastload_patch::Bytes;
using fastload_patch::Call;
using fastload_patch::Equal;
using fastload_patch::ImageMemory;
using fastload_patch::kImageBase;
using fastload_patch::Patch;

constexpr std::uintptr_t kGameState = 0x00C8D4C0;
constexpr std::uintptr_t kGameWindow = 0x00C8CF88;
constexpr std::uintptr_t kLoadingScreenActive = 0x00BAB318;
constexpr std::uintptr_t kGetUserFiles = 0x00744FB0;
constexpr std::uintptr_t kSetDirMyDocuments = 0x00538860;
constexpr std::uintptr_t kCallPostLoading = 0x00748D15;
constexpr std::uintptr_t kFadeOutSite = 0x748C9A;

using StartupFn = int (__cdecl*)();
using InitScreenFn = void (__cdecl*)(int, int);
using FadeFn = void (__cdecl*)();
using CameraFadeFn = void (__thiscall*)(void*, float, short);
using AudioFn = void (__thiscall*)(void*);

StartupFn g_originalStartup;
InitScreenFn g_originalInitScreen;
FadeFn g_originalFadeIn;
FadeFn g_originalFadeOut;
AudioFn g_originalStartTune;
AudioFn g_originalPostLoading;
FadeFn g_originalRestartFromSave;
CameraFadeFn g_originalScriptFade;

bool g_commonInstalled;
bool g_sampLaunch;
bool g_coldStartup;
bool g_skippedClientScreen;
bool g_portableCalled;
bool g_sampStartupFadePending;

template <typename T>
volatile T& GameValue(std::uintptr_t address) {
    return *reinterpret_cast<volatile T*>(address);
}

bool SupportedHost() {
    if (reinterpret_cast<std::uintptr_t>(GetModuleHandleW(nullptr)) != kImageBase
        || !ImageMemory(kImageBase, sizeof(IMAGE_DOS_HEADER), kImageBase, Access::Read)) return false;

    const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(kImageBase);
    const auto peOffset = static_cast<DWORD>(dos->e_lfanew);
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || peOffset < sizeof(IMAGE_DOS_HEADER)
        || peOffset > fastload_patch::kPageSize - sizeof(IMAGE_NT_HEADERS32)) return false;

    const auto* pe = reinterpret_cast<const IMAGE_NT_HEADERS32*>(kImageBase + peOffset);
    if (!ImageMemory(reinterpret_cast<std::uintptr_t>(pe), sizeof(*pe), kImageBase, Access::Read)
        || pe->Signature != IMAGE_NT_SIGNATURE || pe->FileHeader.Machine != IMAGE_FILE_MACHINE_I386
        || pe->FileHeader.SizeOfOptionalHeader < sizeof(pe->OptionalHeader)
        || pe->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR32_MAGIC
        || pe->OptionalHeader.ImageBase != kImageBase
        || pe->OptionalHeader.SizeOfImage <= kGameState - kImageBase + sizeof(LONG) - 1) return false;

    constexpr unsigned char dispatch[] = {
        0xA1, 0xC0, 0xD4, 0xC8, 0x00, 0x83, 0xF8, 0x09,
        0x0F, 0x87, 0x02, 0x03, 0, 0, 0xFF, 0x24, 0x85, 0xF8, 0x8E, 0x74, 0,
    };
    return ImageMemory(0x748A93, sizeof(dispatch), kImageBase, Access::Code)
        && Equal(0x748A93, dispatch, sizeof(dispatch))
        && ImageMemory(kGameState, sizeof(LONG), kImageBase, Access::Write)
        && ImageMemory(kGameWindow, sizeof(HWND), kImageBase, Access::Read)
        && ImageMemory(kLoadingScreenActive, 1, kImageBase, Access::Read);
}

template <typename Function>
Function ResolveProc(HMODULE module, const char* name) {
    return module ? reinterpret_cast<Function>(reinterpret_cast<std::uintptr_t>(GetProcAddress(module, name))) : nullptr;
}

bool PortableGetterReady() {
    const auto module = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"portablegta.asi"));
    fastload_patch::RelativeCall jump{};
    return module && fastload_patch::ReadBranch(kGetUserFiles, 0xE9, jump)
        && ImageMemory(fastload_patch::Target(kGetUserFiles, jump), 1, module, Access::Code);
}

void PortableOnce(bool nativeCall = false) {
    if (g_portableCalled) return;
    if (!nativeCall && !PortableGetterReady()) return;
    g_portableCalled = true;
    if (!nativeCall) reinterpret_cast<char* (__cdecl*)()>(kGetUserFiles)();
}

void __fastcall PostLoading(void* audio, void*);

bool OwnsPostLoading() {
    return BranchTo(kCallPostLoading, 0xE8, reinterpret_cast<std::uintptr_t>(&PostLoading));
}

int __cdecl BeforeStartup() {
    // The native directory setup already calls the getter when PortableGTA is ready.
    const bool ready = g_commonInstalled && PortableGetterReady();
    const bool nativeGetter = ready && BranchTo(kSetDirMyDocuments, 0xE8, kGetUserFiles);
    const int result = g_originalStartup();
    if (!g_commonInstalled) return result;

    if (ready) PortableOnce(nativeGetter);
    auto& state = GameValue<LONG>(kGameState);
    if (state != 0 && state != 5) return result;

    g_coldStartup = OwnsPostLoading();
    g_sampLaunch = g_sampLaunch || fastload_launch::SampModuleLoaded();
    if (!g_sampLaunch) {
        // The executable has already performed its own reset. SA:MP still owns its signature.
        InterlockedCompareExchange(&state, 5, 0);
    }
    return result;
}

bool ClientDisabledFadeOut() {
    constexpr unsigned char disabled[] = {0x90, 0x90, 0x90, 0x90, 0x90};
    return ImageMemory(kFadeOutSite, sizeof(disabled), kImageBase, Access::Code)
        && Equal(kFadeOutSite, disabled, sizeof(disabled));
}

constexpr std::uintptr_t kSplashDrawEntry = 0x58FFCB;
const std::uintptr_t kSplashDrawContinue = kSplashDrawEntry + sizeof(fastload_patch::RelativeCall);

__declspec(naked) void GuardSplashDraw() {
    __asm {
        cmp byte ptr [g_skippedClientScreen], 0
        je draw
        cmp byte ptr ds:[0BAB318h], 0
        jne activated
        // RenderSplash has 0x18 bytes of locals and two pending cdecl arguments here.
        add esp, 20h
        ret
    activated:
        mov byte ptr [g_skippedClientScreen], 0
    draw:
        mov al, byte ptr ds:[0BAB31Ch]
        jmp dword ptr [kSplashDrawContinue]
    }
}

bool InstallSplashDrawGuard() {
    const auto guard = reinterpret_cast<std::uintptr_t>(&GuardSplashDraw);
    if (BranchTo(kSplashDrawEntry, 0xE9, guard)) return true;

    // This point follows the client's fade callback and precedes every sprite access.
    // Arizona can restore all three Draw calls while the skipped screen has no textures.
    constexpr unsigned char epilogueContext[] = {0x83, 0xC4, 0x08, 0x84, 0xC0};
    if (!ImageMemory(kSplashDrawContinue, sizeof(epilogueContext), kImageBase, Access::Code)
        || !Equal(kSplashDrawContinue, epilogueContext, sizeof(epilogueContext))) return false;

    auto patch = Bytes(kSplashDrawEntry, {0xA0, 0x1C, 0xB3, 0xBA, 0}, {0xE9, 0, 0, 0, 0});
    const fastload_patch::RelativeCall jump{0xE9, guard - kSplashDrawContinue};
    memcpy(patch.replacement, &jump, sizeof(jump));
    return Apply(&patch, 1);
}

void __cdecl InitScreen(int start, int dontFade) {
    g_skippedClientScreen = false;
    if (!g_coldStartup) {
        g_originalInitScreen(start, dontFade);
        return;
    }
    if (!g_sampLaunch || GameValue<unsigned char>(kLoadingScreenActive)) return;

    const auto hide = ResolveProc<FadeFn>(GetModuleHandleW(L"vorbisFile.dll"), "HideSplash");
    if (!hide && !ClientDisabledFadeOut()) return;
    if (!InstallSplashDrawGuard()) {
        g_originalInitScreen(start, dontFade);
        return;
    }

    g_skippedClientScreen = true;
    if (hide) hide();
}

void __cdecl FadeIn() {
    if (!g_coldStartup || GameValue<unsigned char>(kLoadingScreenActive)) g_originalFadeIn();
}

void __cdecl FadeOut() {
    if (g_coldStartup) PortableOnce();
    if (!g_coldStartup || GameValue<unsigned char>(kLoadingScreenActive)) g_originalFadeOut();
}

void __fastcall StartTune(void* audio, void*) {
    if (!g_coldStartup) {
        g_originalStartTune(audio);
        return;
    }

    PortableOnce();
    g_coldStartup = false;
}

constexpr std::uintptr_t kSaveFadeClockPending = 0xC16EDC;
constexpr std::uintptr_t kSaveFadePending = 0xC16EDD;
constexpr std::uintptr_t kCamera = 0xB6F028;
constexpr std::uintptr_t kCameraFadeDuration = kCamera + 0xC04;
constexpr std::uintptr_t kCameraFadeDirection = kCamera + 0xC30;
constexpr std::uintptr_t kCameraFade = 0x50AC20;

constexpr std::uintptr_t kSampStartupWait = 0xA55FE2;
constexpr std::uintptr_t kSampStartupWaitOperand = kSampStartupWait + 3;
constexpr std::uintptr_t kSampStartupFade = 0xA55FE7;
constexpr std::uintptr_t kSampStartupFadeNextOpcode = 0xA55FEE;
// SA-MP MAIN: WAIT 500, DO_FADE 1000 1, GOTO 0xC6A2.
constexpr unsigned char kSampStartupWaitCommand[] = {0x01, 0x00, 0x05, 0xF4, 0x01};
constexpr unsigned char kSampStartupFadeSequence[] = {
    0x6A, 0x01, 0x05, 0xE8, 0x03, 0x04, 0x01, 0x02, 0x00, 0x01, 0xA2, 0xC6, 0x00, 0x00,
};

void __fastcall FadeFromScript(void* camera, std::uintptr_t nextOpcode, float seconds, short direction) {
    g_originalScriptFade(camera, seconds, direction);
    if (!g_sampStartupFadePending || nextOpcode != kSampStartupFadeNextOpcode || seconds != 1.0f || direction != 1)
        return;

    g_sampStartupFadePending = false;
    auto& duration = GameValue<float>(kCameraFadeDuration);
    if (duration == seconds && GameValue<std::uint16_t>(kCameraFadeDirection) == 1
        && Equal(kSampStartupFade, kSampStartupFadeSequence, sizeof(kSampStartupFadeSequence)))
        duration = 0.0f;
}

__declspec(naked) void ScriptFadeWithOpcode() {
    // The stock DO_FADE handler keeps CRunningScript in ESI. +0x14 is its advanced instruction pointer.
    __asm {
        mov edx, [esi+14h]
        jmp FadeFromScript
    }
}

void InstallSampStartupFade() {
    constexpr unsigned char cameraArgument[] = {0xB9, 0x28, 0xF0, 0xB6, 0x00, 0xD9, 0x1C, 0x24};
    constexpr auto scriptLength = sizeof(kSampStartupWaitCommand) + sizeof(kSampStartupFadeSequence);
    if (!ImageMemory(kSampStartupWait, scriptLength, kImageBase, Access::Read)
        || !Equal(kSampStartupWait, kSampStartupWaitCommand, sizeof(kSampStartupWaitCommand))
        || !Equal(kSampStartupFade, kSampStartupFadeSequence, sizeof(kSampStartupFadeSequence))
        || !ImageMemory(0x47C7E3, sizeof(cameraArgument), kImageBase, Access::Code)
        || !Equal(0x47C7E3, cameraArgument, sizeof(cameraArgument))
        || !ImageMemory(kCameraFadeDuration, sizeof(float), kImageBase, Access::Write)
        || !ImageMemory(kCameraFadeDirection, sizeof(std::uint16_t), kImageBase, Access::Read)) return;

    Patch patch{};
    if (!Call(patch, 0x47C7EB, kCameraFade, reinterpret_cast<std::uintptr_t>(&ScriptFadeWithOpcode), g_originalScriptFade)
        || !Apply(&patch, 1)) return;

    g_sampStartupFadePending = true;
    // WAIT 0 still yields to the game loop after the startup camera is set.
    if (ImageMemory(kSampStartupWaitOperand, 2, kImageBase, Access::Write))
        memset(reinterpret_cast<void*>(kSampStartupWaitOperand), 0, 2);
}

void __cdecl RestartFromSaveSP() {
    auto& clockPending = GameValue<unsigned char>(kSaveFadeClockPending);
    const bool hadPendingClock = clockPending != 0;
    g_originalRestartFromSave();
    if (hadPendingClock || g_sampLaunch || fastload_sp::IsSampNow()) return;

    auto& fadePending = GameValue<unsigned char>(kSaveFadePending);
    auto& duration = GameValue<float>(kCameraFadeDuration);
    // A successful load arms the hold and requests immediate black. A script may change that request.
    if (clockPending != 1 || fadePending != 1 || duration != 0.0f
        || GameValue<std::uint16_t>(kCameraFadeDirection) != 0) return;

    constexpr std::uintptr_t processFade = 0x50B5D0;
    constexpr std::uintptr_t processMusicFade = 0x50B6D0;
    if (!BranchTo(0x53E664, 0xE8, kCameraFade) || !BranchTo(0x53E66E, 0xE8, processFade)
        || !BranchTo(0x53E678, 0xE8, processMusicFade)) return;

    clockPending = 0;
    fadePending = 0;
    auto* camera = reinterpret_cast<void*>(kCamera);
    // Keep the stock music envelope and reveal the loaded world on the next frame.
    reinterpret_cast<CameraFadeFn>(kCameraFade)(camera, 3.0f, 1);
    duration = 0.0f;
    reinterpret_cast<void (__thiscall*)(void*)>(processFade)(camera);
    reinterpret_cast<void (__thiscall*)(void*)>(processMusicFade)(camera);
}

void InstallSaveFadeSP() {
    if (!ImageMemory(kSaveFadeClockPending, 2, kImageBase, Access::Write)
        || !ImageMemory(kCameraFadeDuration, sizeof(float), kImageBase, Access::Write)
        || !ImageMemory(kCameraFadeDirection, sizeof(std::uint16_t), kImageBase, Access::Read)) return;

    Patch patch{};
    if (Call(patch, 0x748E09, 0x53C680, reinterpret_cast<std::uintptr_t>(&RestartFromSaveSP), g_originalRestartFromSave))
        (void)Apply(&patch, 1);
}

void __fastcall PostLoading(void* audio, void*) {
    g_originalPostLoading(audio);
    if (g_commonInstalled) PortableOnce();
    g_coldStartup = false;

    // A launcher without SA:MP arguments can load its client after BeforeStartup.
    g_sampLaunch = g_sampLaunch || fastload_launch::SampModuleLoaded();
    if (g_sampLaunch) InstallSampStartupFade();
}

bool InstallCommonPatches() {
    Patch patches[6]{};
    if (!Call(patches[0], 0x748995, kSetDirMyDocuments, reinterpret_cast<std::uintptr_t>(&BeforeStartup), g_originalStartup)
        || !Call(patches[1], 0x748C23, 0x5902B0, reinterpret_cast<std::uintptr_t>(&InitScreen), g_originalInitScreen)
        || !Call(patches[2], 0x748C2B, 0x590860, reinterpret_cast<std::uintptr_t>(&FadeIn), g_originalFadeIn)
        || !Call(patches[3], 0x748CF6, 0x507410, reinterpret_cast<std::uintptr_t>(&StartTune), g_originalStartTune)
        || !Call(patches[4], kCallPostLoading, 0x5078F0, reinterpret_cast<std::uintptr_t>(&PostLoading), g_originalPostLoading))
        return false;

    if (Call(patches[5], kFadeOutSite, 0x590990, reinterpret_cast<std::uintptr_t>(&FadeOut), g_originalFadeOut))
        return Apply(patches, 6);

    // Arizona can remove this CALL before ASI loading. Leave the client's bytes in place.
    return g_sampLaunch && ClientDisabledFadeOut() && Apply(patches, 5);
}

void InstallSinglePlayerPatches() {
    using namespace fastload_sp;
    if (!ImageMemory(kMenuManager + kDeactivate, kSlot - kDeactivate + 1, kImageBase, Access::Write)
        || !ImageMemory(kMenuManager + kLoadRequest, 1, kImageBase, Access::Write)
        || !ImageMemory(kMissionPack, 1, kImageBase, Access::Write)
        || !ImageMemory(kUserPause, 1, kImageBase, Access::Write)
        || !ImageMemory(kSaveStatus, sizeof(DWORD), kImageBase, Access::Write)
        || !ImageMemory(fastload_sp::kGetUserFiles, 5, kImageBase, Access::Code)) return;

    const HMODULE modloader = GetModuleHandleW(L"modloader.asi");
    InitializeSlotFiles(modloader != nullptr);

    Patch patches[4]{};
    g_enabled =
        Call(patches[0], 0x53ECCB, 0x53E770, reinterpret_cast<std::uintptr_t>(&FrontendIdleSP),
             g_originalFrontend, modloader)
        && Call(patches[1], 0x53E80E, 0x619450, reinterpret_cast<std::uintptr_t>(&CameraBeginSP), g_originalCamera)
        && Call(patches[2], 0x578EF2, 0x5D1380, reinterpret_cast<std::uintptr_t>(&CheckSlotSP), g_originalCheckSlot)
        && Call(patches[3], 0x578F37, 0x576AE0, reinterpret_cast<std::uintptr_t>(&LoadErrorSP), g_originalLoadError)
        && Apply(patches, 4);
}

void Init(HMODULE self) {
    if (!SupportedHost() || GameValue<HWND>(kGameWindow)) return;
    const LONG state = GameValue<LONG>(kGameState);
    if (state != 0 && state != 5) return;

    // GTA callsites retain our targets for the duration of the process.
    HMODULE pinned{};
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                            reinterpret_cast<LPCWSTR>(self), &pinned)) return;

    g_sampLaunch = fastload_launch::LooksLikeSamp();
    g_commonInstalled = InstallCommonPatches();
    if (!g_sampLaunch) {
        InstallSinglePlayerPatches();
        if (g_commonInstalled) InstallSaveFadeSP();
    }
}

}  // namespace

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(module);
        Init(module);
    }
    return TRUE;
}
