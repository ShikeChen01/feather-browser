// Dynamic bridge to Windows' preinstalled System32\icu.dll (ICU 72.1+ on Win11).
//
// Design choices:
// - Dynamically loads `icu.dll` via `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)`
//   once under `std::call_once`, avoiding Windows SDK header/import-lib coupling and
//   allowing graceful `FEATHER_ICU_UNAVAILABLE` fallback when `icu.dll` is absent.
// - Zero child processes are ever spawned; local timezone lookup runs fully in-process.
// - Every ICU output buffer is capped at 16 MiB (`kMaxOutputUnits` UTF-16 units) with
//   two-pass sizing and explicit integer overflow checks.
// - Non-thread-safe ICU handles (`UCalendar`, `UDateFormat`, `UBreakIterator`) are
//   guarded by per-handle `std::mutex`, and `ucal_getHostTimeZone`/`ucal_getDefaultTimeZone`
//   are guarded by a global mutex.

#include "feather_icu.h"
#include "icu_dl.h"

#ifndef _WIN32
#include <unistd.h>
#endif

#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iterator>
#include <limits>
#include <mutex>
#include <new>
#include <string>
#include <vector>

namespace {

// Strict bounds to prevent hostile inputs from exhausting memory or overflowing int32_t.
constexpr size_t kMaxOutputUnits = 8u * 1024u * 1024u;   // 16 MiB UTF-16
constexpr size_t kMaxOutputBytes = 16u * 1024u * 1024u;  // 16 MiB UTF-8
constexpr size_t kMaxInputUnits = 8u * 1024u * 1024u;    // 16 MiB UTF-16
constexpr size_t kMaxInputBytes = 16u * 1024u * 1024u;   // 16 MiB UTF-8
constexpr size_t kMaxLocaleBytes = 1024u;
constexpr size_t kMaxTzIdUnits = 256u;
constexpr size_t kMaxSkeletonUnits = 4096u;
constexpr size_t kMaxCodeBytes = 256u;
constexpr size_t kMaxParts = 1024u * 1024u;
constexpr size_t kMaxSegments = 8u * 1024u * 1024u;
constexpr size_t kMaxListItems = 65536u;
constexpr size_t kMaxTzListItems = 8192u;

// ---------------------------------------------------------------------------
// Minimal ICU C ABI definitions (verified against Windows SDK 10.0.26100 icu.h
// and System32\icu.dll 72.1.0.4 exports).
// ---------------------------------------------------------------------------
using UChar = uint16_t;
using UBool = int8_t;
using UDate = double;
using UErrorCode = int32_t;
using UVersionInfo = uint8_t[4];

struct UCalendar;
struct UEnumeration;
struct ULocaleDisplayNames;
struct UCollator;
struct UNumberFormatter;
struct UFormattedNumber;
struct UFormattedValue;
struct UConstrainedFieldPosition;
struct UFieldPositionIterator;
struct UPluralRules;
struct UListFormatter;
struct UFormattedList;
struct UDateTimePatternGenerator;
struct UDateFormat;
struct URelativeDateTimeFormatter;
struct UFormattedRelativeDateTime;
struct UNumberFormat;
struct UBreakIterator;

struct UFieldPosition {
  int32_t field;
  int32_t beginIndex;
  int32_t endIndex;
};

constexpr UErrorCode U_USING_DEFAULT_WARNING = -127;
[[maybe_unused]] constexpr UErrorCode U_STRING_NOT_TERMINATED_WARNING = -124;
constexpr UErrorCode U_ZERO_ERROR = 0;
constexpr UErrorCode U_ILLEGAL_ARGUMENT_ERROR = 1;
constexpr UErrorCode U_MISSING_RESOURCE_ERROR = 2;
constexpr UErrorCode U_MEMORY_ALLOCATION_ERROR = 7;
constexpr UErrorCode U_BUFFER_OVERFLOW_ERROR = 15;
constexpr UErrorCode U_UNSUPPORTED_ERROR = 16;

constexpr bool u_success(UErrorCode ec) { return ec <= U_ZERO_ERROR; }
constexpr bool u_failure(UErrorCode ec) { return ec > U_ZERO_ERROR; }

// UCalendar constants
constexpr int32_t UCAL_GREGORIAN = 1;
constexpr int32_t UCAL_ZONE_OFFSET = 15;
constexpr int32_t UCAL_DST_OFFSET = 16;

constexpr int32_t UCAL_STANDARD = 0;
constexpr int32_t UCAL_SHORT_STANDARD = 1;
constexpr int32_t UCAL_DST = 2;
constexpr int32_t UCAL_SHORT_DST = 3;

constexpr int32_t UCAL_TZ_LOCAL_FORMER = 0x04;

constexpr int32_t UCAL_ZONE_TYPE_ANY = 0;
constexpr int32_t UCAL_ZONE_TYPE_CANONICAL = 1;

// UDisplayContext constants
constexpr int32_t UDISPCTX_STANDARD_NAMES = (0 << 8) + 0;
constexpr int32_t UDISPCTX_DIALECT_NAMES = (0 << 8) + 1;
constexpr int32_t UDISPCTX_CAPITALIZATION_NONE = (1 << 8) + 0;
constexpr int32_t UDISPCTX_LENGTH_FULL = (2 << 8) + 0;
constexpr int32_t UDISPCTX_LENGTH_SHORT = (2 << 8) + 1;
constexpr int32_t UDISPCTX_SUBSTITUTE = (3 << 8) + 0;
constexpr int32_t UDISPCTX_NO_SUBSTITUTE = (3 << 8) + 1;

// UCurrNameStyle constants
constexpr int32_t UCURR_SYMBOL_NAME = 0;
constexpr int32_t UCURR_LONG_NAME = 1;
constexpr int32_t UCURR_NARROW_SYMBOL_NAME = 2;

// UColAttribute & UColAttributeValue constants
constexpr int32_t UCOL_ALTERNATE_HANDLING = 1;
constexpr int32_t UCOL_CASE_FIRST = 2;
constexpr int32_t UCOL_CASE_LEVEL = 3;
constexpr int32_t UCOL_NORMALIZATION_MODE = 4;
constexpr int32_t UCOL_STRENGTH = 5;
constexpr int32_t UCOL_NUMERIC_COLLATION = 7;  // UCOL_STRENGTH + 2

constexpr int32_t UCOL_PRIMARY = 0;
constexpr int32_t UCOL_SECONDARY = 1;
constexpr int32_t UCOL_TERTIARY = 2;
constexpr int32_t UCOL_OFF = 16;
constexpr int32_t UCOL_ON = 17;
constexpr int32_t UCOL_SHIFTED = 20;
constexpr int32_t UCOL_NON_IGNORABLE = 21;
constexpr int32_t UCOL_LOWER_FIRST = 24;
constexpr int32_t UCOL_UPPER_FIRST = 25;

// UFieldCategory constants
constexpr int32_t UFIELD_CATEGORY_DATE = 1;
constexpr int32_t UFIELD_CATEGORY_NUMBER = 2;
constexpr int32_t UFIELD_CATEGORY_LIST = 3;
[[maybe_unused]] constexpr int32_t UFIELD_CATEGORY_RELATIVE_DATETIME = 4;

// UDateFormatStyle constants
[[maybe_unused]] constexpr int32_t UDAT_NONE = -1;
constexpr int32_t UDAT_PATTERN = -2;

// UBreakIterator constants
constexpr int32_t UBRK_DONE = -1;

// ---------------------------------------------------------------------------
// Dynamic icu.dll function table
// ---------------------------------------------------------------------------
struct IcuApi {
  feather_icu_dl::IcuLibrary lib;
  bool loaded = false;

  // Version
  void (*u_getVersion)(UVersionInfo) = nullptr;

  // Calendar / TimeZone
  UCalendar* (*ucal_open)(const UChar*, int32_t, const char*, int32_t, UErrorCode*) = nullptr;
  void (*ucal_close)(UCalendar*) = nullptr;
  void (*ucal_setMillis)(UCalendar*, UDate, UErrorCode*) = nullptr;
  int32_t (*ucal_get)(const UCalendar*, int32_t, UErrorCode*) = nullptr;
  UBool (*ucal_inDaylightTime)(const UCalendar*, UErrorCode*) = nullptr;
  int32_t (*ucal_getTimeZoneDisplayName)(const UCalendar*, int32_t, const char*, UChar*, int32_t,
                                         UErrorCode*) = nullptr;
  int32_t (*ucal_getCanonicalTimeZoneID)(const UChar*, int32_t, UChar*, int32_t, UBool*,
                                         UErrorCode*) = nullptr;
  int32_t (*ucal_getDefaultTimeZone)(UChar*, int32_t, UErrorCode*) = nullptr;
  int32_t (*ucal_getHostTimeZone)(UChar*, int32_t, UErrorCode*) = nullptr;
  int32_t (*ucal_getTimeZoneIDForWindowsID)(const UChar*, int32_t, const char*, UChar*, int32_t,
                                            UErrorCode*) = nullptr;
  void (*ucal_getTimeZoneOffsetFromLocal)(const UCalendar*, int32_t, int32_t, int32_t*, int32_t*,
                                          UErrorCode*) = nullptr;
  UEnumeration* (*ucal_openTimeZoneIDEnumeration)(int32_t, const char*, const int32_t*,
                                                  UErrorCode*) = nullptr;
  const char* (*ucal_getTZDataVersion)(UErrorCode*) = nullptr;

  // Enumeration
  void (*uenum_close)(UEnumeration*) = nullptr;
  const UChar* (*uenum_unext)(UEnumeration*, int32_t*, UErrorCode*) = nullptr;

  // Locale
  const char* (*uloc_getDefault)(void) = nullptr;
  int32_t (*uloc_forLanguageTag)(const char*, char*, int32_t, int32_t*, UErrorCode*) = nullptr;
  int32_t (*uloc_toLanguageTag)(const char*, char*, int32_t, UBool, UErrorCode*) = nullptr;
  int32_t (*uloc_addLikelySubtags)(const char*, char*, int32_t, UErrorCode*) = nullptr;
  int32_t (*uloc_minimizeSubtags)(const char*, char*, int32_t, UErrorCode*) = nullptr;

  // DisplayNames & Currency
  ULocaleDisplayNames* (*uldn_openForContext)(const char*, int32_t*, int32_t,
                                              UErrorCode*) = nullptr;
  void (*uldn_close)(ULocaleDisplayNames*) = nullptr;
  int32_t (*uldn_languageDisplayName)(const ULocaleDisplayNames*, const char*, UChar*, int32_t,
                                      UErrorCode*) = nullptr;
  int32_t (*uldn_regionDisplayName)(const ULocaleDisplayNames*, const char*, UChar*, int32_t,
                                    UErrorCode*) = nullptr;
  int32_t (*uldn_scriptDisplayName)(const ULocaleDisplayNames*, const char*, UChar*, int32_t,
                                    UErrorCode*) = nullptr;
  int32_t (*uldn_keyValueDisplayName)(const ULocaleDisplayNames*, const char*, const char*, UChar*,
                                      int32_t, UErrorCode*) = nullptr;
  int32_t (*uldn_localeDisplayName)(const ULocaleDisplayNames*, const char*, UChar*, int32_t,
                                    UErrorCode*) = nullptr;
  const UChar* (*ucurr_getName)(const UChar*, const char*, int32_t, UBool*, int32_t*,
                                UErrorCode*) = nullptr;

  // Collator
  UCollator* (*ucol_open)(const char*, UErrorCode*) = nullptr;
  void (*ucol_close)(UCollator*) = nullptr;
  void (*ucol_setAttribute)(UCollator*, int32_t, int32_t, UErrorCode*) = nullptr;
  int32_t (*ucol_strcoll)(const UCollator*, const UChar*, int32_t, const UChar*,
                          int32_t) = nullptr;
  int32_t (*ucol_strcollUTF8)(const UCollator*, const char*, int32_t, const char*, int32_t,
                              UErrorCode*) = nullptr;

  // NumberFormatter
  UNumberFormatter* (*unumf_openForSkeletonAndLocale)(const UChar*, int32_t, const char*,
                                                      UErrorCode*) = nullptr;
  void (*unumf_close)(UNumberFormatter*) = nullptr;
  UFormattedNumber* (*unumf_openResult)(UErrorCode*) = nullptr;
  void (*unumf_closeResult)(UFormattedNumber*) = nullptr;
  void (*unumf_formatDouble)(const UNumberFormatter*, double, UFormattedNumber*,
                             UErrorCode*) = nullptr;
  void (*unumf_formatInt)(const UNumberFormatter*, int64_t, UFormattedNumber*,
                          UErrorCode*) = nullptr;
  void (*unumf_formatDecimal)(const UNumberFormatter*, const char*, int32_t, UFormattedNumber*,
                              UErrorCode*) = nullptr;
  const UFormattedValue* (*unumf_resultAsValue)(const UFormattedNumber*, UErrorCode*) = nullptr;

  // FormattedValue & FieldPosition
  const UChar* (*ufmtval_getString)(const UFormattedValue*, int32_t*, UErrorCode*) = nullptr;
  UBool (*ufmtval_nextPosition)(const UFormattedValue*, UConstrainedFieldPosition*,
                                UErrorCode*) = nullptr;
  UConstrainedFieldPosition* (*ucfpos_open)(UErrorCode*) = nullptr;
  void (*ucfpos_close)(UConstrainedFieldPosition*) = nullptr;
  void (*ucfpos_constrainCategory)(UConstrainedFieldPosition*, int32_t, UErrorCode*) = nullptr;
  int32_t (*ucfpos_getCategory)(const UConstrainedFieldPosition*, UErrorCode*) = nullptr;
  int32_t (*ucfpos_getField)(const UConstrainedFieldPosition*, UErrorCode*) = nullptr;
  void (*ucfpos_getIndexes)(const UConstrainedFieldPosition*, int32_t*, int32_t*,
                            UErrorCode*) = nullptr;
  UFieldPositionIterator* (*ufieldpositer_open)(UErrorCode*) = nullptr;
  void (*ufieldpositer_close)(UFieldPositionIterator*) = nullptr;
  int32_t (*ufieldpositer_next)(UFieldPositionIterator*, int32_t*, int32_t*) = nullptr;

  // PluralRules
  UPluralRules* (*uplrules_openForType)(const char*, int32_t, UErrorCode*) = nullptr;
  void (*uplrules_close)(UPluralRules*) = nullptr;
  int32_t (*uplrules_select)(const UPluralRules*, double, UChar*, int32_t, UErrorCode*) = nullptr;

  // ListFormatter
  UListFormatter* (*ulistfmt_openForType)(const char*, int32_t, int32_t, UErrorCode*) = nullptr;
  void (*ulistfmt_close)(UListFormatter*) = nullptr;
  int32_t (*ulistfmt_format)(const UListFormatter*, const UChar* const*, const int32_t*, int32_t,
                             UChar*, int32_t, UErrorCode*) = nullptr;
  UFormattedList* (*ulistfmt_openResult)(UErrorCode*) = nullptr;
  void (*ulistfmt_closeResult)(UFormattedList*) = nullptr;
  void (*ulistfmt_formatStringsToResult)(const UListFormatter*, const UChar* const*, const int32_t*,
                                         int32_t, UFormattedList*, UErrorCode*) = nullptr;
  const UFormattedValue* (*ulistfmt_resultAsValue)(const UFormattedList*, UErrorCode*) = nullptr;

  // DateTimeFormatter
  UDateTimePatternGenerator* (*udatpg_open)(const char*, UErrorCode*) = nullptr;
  void (*udatpg_close)(UDateTimePatternGenerator*) = nullptr;
  int32_t (*udatpg_getBestPattern)(UDateTimePatternGenerator*, const UChar*, int32_t, UChar*,
                                   int32_t, UErrorCode*) = nullptr;
  UDateFormat* (*udat_open)(int32_t, int32_t, const char*, const UChar*, int32_t, const UChar*,
                            int32_t, UErrorCode*) = nullptr;
  void (*udat_close)(UDateFormat*) = nullptr;
  int32_t (*udat_format)(const UDateFormat*, UDate, UChar*, int32_t, UFieldPosition*,
                         UErrorCode*) = nullptr;
  int32_t (*udat_formatForFields)(const UDateFormat*, UDate, UChar*, int32_t,
                                  UFieldPositionIterator*, UErrorCode*) = nullptr;

  // RelativeDateTimeFormatter
  URelativeDateTimeFormatter* (*ureldatefmt_open)(const char*, UNumberFormat*, int32_t, int32_t,
                                                  UErrorCode*) = nullptr;
  void (*ureldatefmt_close)(URelativeDateTimeFormatter*) = nullptr;
  UFormattedRelativeDateTime* (*ureldatefmt_openResult)(UErrorCode*) = nullptr;
  void (*ureldatefmt_closeResult)(UFormattedRelativeDateTime*) = nullptr;
  void (*ureldatefmt_formatToResult)(const URelativeDateTimeFormatter*, double, int32_t,
                                     UFormattedRelativeDateTime*, UErrorCode*) = nullptr;
  void (*ureldatefmt_formatNumericToResult)(const URelativeDateTimeFormatter*, double, int32_t,
                                            UFormattedRelativeDateTime*, UErrorCode*) = nullptr;
  const UFormattedValue* (*ureldatefmt_resultAsValue)(const UFormattedRelativeDateTime*,
                                                      UErrorCode*) = nullptr;

  // BreakIterator / Segmenter
  UBreakIterator* (*ubrk_open)(int32_t, const char*, const UChar*, int32_t, UErrorCode*) = nullptr;
  void (*ubrk_close)(UBreakIterator*) = nullptr;
  void (*ubrk_setText)(UBreakIterator*, const UChar*, int32_t, UErrorCode*) = nullptr;
  int32_t (*ubrk_first)(UBreakIterator*) = nullptr;
  int32_t (*ubrk_next)(UBreakIterator*) = nullptr;
  int32_t (*ubrk_getRuleStatus)(UBreakIterator*) = nullptr;

#ifdef _WIN32
  // Optional kernel32 helper for ISO-3166 region lookup (Win10 1709+).
  int(WINAPI* get_user_default_geo_name)(LPWSTR, int) = nullptr;
#endif
};

#ifdef _WIN32
template <typename Fn>
bool load_win_sym(HMODULE mod, const char* name, Fn& out) {
  FARPROC proc = GetProcAddress(mod, name);
  if (!proc) return false;
  static_assert(sizeof(out) == sizeof(proc), "function pointer size mismatch");
  std::memcpy(&out, &proc, sizeof(out));
  return true;
}
#endif

IcuApi g_api;
std::once_flag g_api_once;
std::mutex g_host_tz_mutex;

const IcuApi* get_api() {
  std::call_once(g_api_once, []() {
    feather_icu_dl::IcuLibrary lib;
    if (!lib.open()) return;

    bool ok = true;
    ok = ok && lib.load_sym("u_getVersion", g_api.u_getVersion);
    ok = ok && lib.load_sym("ucal_open", g_api.ucal_open);
    ok = ok && lib.load_sym("ucal_close", g_api.ucal_close);
    ok = ok && lib.load_sym("ucal_setMillis", g_api.ucal_setMillis);
    ok = ok && lib.load_sym("ucal_get", g_api.ucal_get);
    ok = ok && lib.load_sym("ucal_inDaylightTime", g_api.ucal_inDaylightTime);
    ok = ok && lib.load_sym("ucal_getTimeZoneDisplayName", g_api.ucal_getTimeZoneDisplayName);
    ok = ok && lib.load_sym("ucal_getCanonicalTimeZoneID", g_api.ucal_getCanonicalTimeZoneID);
    ok = ok && lib.load_sym("ucal_getDefaultTimeZone", g_api.ucal_getDefaultTimeZone);
#ifdef _WIN32
    ok = ok && lib.load_sym("ucal_getTimeZoneIDForWindowsID", g_api.ucal_getTimeZoneIDForWindowsID);
#else
    lib.load_sym("ucal_getTimeZoneIDForWindowsID", g_api.ucal_getTimeZoneIDForWindowsID);
#endif
    ok = ok && lib.load_sym("ucal_openTimeZoneIDEnumeration", g_api.ucal_openTimeZoneIDEnumeration);
    ok = ok && lib.load_sym("ucal_getTZDataVersion", g_api.ucal_getTZDataVersion);
    ok = ok && lib.load_sym("uenum_close", g_api.uenum_close);
    ok = ok && lib.load_sym("uenum_unext", g_api.uenum_unext);
    ok = ok && lib.load_sym("uloc_getDefault", g_api.uloc_getDefault);
    ok = ok && lib.load_sym("uloc_forLanguageTag", g_api.uloc_forLanguageTag);
    ok = ok && lib.load_sym("uloc_toLanguageTag", g_api.uloc_toLanguageTag);
    ok = ok && lib.load_sym("uloc_addLikelySubtags", g_api.uloc_addLikelySubtags);
    ok = ok && lib.load_sym("uloc_minimizeSubtags", g_api.uloc_minimizeSubtags);
    ok = ok && lib.load_sym("uldn_openForContext", g_api.uldn_openForContext);
    ok = ok && lib.load_sym("uldn_close", g_api.uldn_close);
    ok = ok && lib.load_sym("uldn_languageDisplayName", g_api.uldn_languageDisplayName);
    ok = ok && lib.load_sym("uldn_regionDisplayName", g_api.uldn_regionDisplayName);
    ok = ok && lib.load_sym("uldn_scriptDisplayName", g_api.uldn_scriptDisplayName);
    ok = ok && lib.load_sym("uldn_keyValueDisplayName", g_api.uldn_keyValueDisplayName);
    ok = ok && lib.load_sym("uldn_localeDisplayName", g_api.uldn_localeDisplayName);
    ok = ok && lib.load_sym("ucurr_getName", g_api.ucurr_getName);
    ok = ok && lib.load_sym("ucol_open", g_api.ucol_open);
    ok = ok && lib.load_sym("ucol_close", g_api.ucol_close);
    ok = ok && lib.load_sym("ucol_setAttribute", g_api.ucol_setAttribute);
    ok = ok && lib.load_sym("ucol_strcoll", g_api.ucol_strcoll);
    ok = ok && lib.load_sym("ucol_strcollUTF8", g_api.ucol_strcollUTF8);
    ok = ok && lib.load_sym("unumf_openForSkeletonAndLocale", g_api.unumf_openForSkeletonAndLocale);
    ok = ok && lib.load_sym("unumf_close", g_api.unumf_close);
    ok = ok && lib.load_sym("unumf_openResult", g_api.unumf_openResult);
    ok = ok && lib.load_sym("unumf_closeResult", g_api.unumf_closeResult);
    ok = ok && lib.load_sym("unumf_formatDouble", g_api.unumf_formatDouble);
    ok = ok && lib.load_sym("unumf_formatInt", g_api.unumf_formatInt);
    ok = ok && lib.load_sym("unumf_formatDecimal", g_api.unumf_formatDecimal);
    ok = ok && lib.load_sym("unumf_resultAsValue", g_api.unumf_resultAsValue);
    ok = ok && lib.load_sym("ufmtval_getString", g_api.ufmtval_getString);
    ok = ok && lib.load_sym("ufmtval_nextPosition", g_api.ufmtval_nextPosition);
    ok = ok && lib.load_sym("ucfpos_open", g_api.ucfpos_open);
    ok = ok && lib.load_sym("ucfpos_close", g_api.ucfpos_close);
    ok = ok && lib.load_sym("ucfpos_constrainCategory", g_api.ucfpos_constrainCategory);
    ok = ok && lib.load_sym("ucfpos_getCategory", g_api.ucfpos_getCategory);
    ok = ok && lib.load_sym("ucfpos_getField", g_api.ucfpos_getField);
    ok = ok && lib.load_sym("ucfpos_getIndexes", g_api.ucfpos_getIndexes);
    ok = ok && lib.load_sym("ufieldpositer_open", g_api.ufieldpositer_open);
    ok = ok && lib.load_sym("ufieldpositer_close", g_api.ufieldpositer_close);
    ok = ok && lib.load_sym("ufieldpositer_next", g_api.ufieldpositer_next);
    ok = ok && lib.load_sym("uplrules_openForType", g_api.uplrules_openForType);
    ok = ok && lib.load_sym("uplrules_close", g_api.uplrules_close);
    ok = ok && lib.load_sym("uplrules_select", g_api.uplrules_select);
    ok = ok && lib.load_sym("ulistfmt_openForType", g_api.ulistfmt_openForType);
    ok = ok && lib.load_sym("ulistfmt_close", g_api.ulistfmt_close);
    ok = ok && lib.load_sym("ulistfmt_format", g_api.ulistfmt_format);
    ok = ok && lib.load_sym("ulistfmt_openResult", g_api.ulistfmt_openResult);
    ok = ok && lib.load_sym("ulistfmt_closeResult", g_api.ulistfmt_closeResult);
    ok = ok && lib.load_sym("ulistfmt_formatStringsToResult", g_api.ulistfmt_formatStringsToResult);
    ok = ok && lib.load_sym("ulistfmt_resultAsValue", g_api.ulistfmt_resultAsValue);
    ok = ok && lib.load_sym("udatpg_open", g_api.udatpg_open);
    ok = ok && lib.load_sym("udatpg_close", g_api.udatpg_close);
    ok = ok && lib.load_sym("udatpg_getBestPattern", g_api.udatpg_getBestPattern);
    ok = ok && lib.load_sym("udat_open", g_api.udat_open);
    ok = ok && lib.load_sym("udat_close", g_api.udat_close);
    ok = ok && lib.load_sym("udat_format", g_api.udat_format);
    ok = ok && lib.load_sym("udat_formatForFields", g_api.udat_formatForFields);
    ok = ok && lib.load_sym("ureldatefmt_open", g_api.ureldatefmt_open);
    ok = ok && lib.load_sym("ureldatefmt_close", g_api.ureldatefmt_close);
    ok = ok && lib.load_sym("ureldatefmt_openResult", g_api.ureldatefmt_openResult);
    ok = ok && lib.load_sym("ureldatefmt_closeResult", g_api.ureldatefmt_closeResult);
    ok = ok && lib.load_sym("ureldatefmt_formatToResult", g_api.ureldatefmt_formatToResult);
    ok = ok &&
         lib.load_sym("ureldatefmt_formatNumericToResult", g_api.ureldatefmt_formatNumericToResult);
    ok = ok && lib.load_sym("ureldatefmt_resultAsValue", g_api.ureldatefmt_resultAsValue);
    ok = ok && lib.load_sym("ubrk_open", g_api.ubrk_open);
    ok = ok && lib.load_sym("ubrk_close", g_api.ubrk_close);
    ok = ok && lib.load_sym("ubrk_setText", g_api.ubrk_setText);
    ok = ok && lib.load_sym("ubrk_first", g_api.ubrk_first);
    ok = ok && lib.load_sym("ubrk_next", g_api.ubrk_next);
    ok = ok && lib.load_sym("ubrk_getRuleStatus", g_api.ubrk_getRuleStatus);

    // Optional newer ICU exports (present on Win11 ICU 72.1 / modern libicu).
    lib.load_sym("ucal_getHostTimeZone", g_api.ucal_getHostTimeZone);
    lib.load_sym("ucal_getTimeZoneOffsetFromLocal", g_api.ucal_getTimeZoneOffsetFromLocal);

#ifdef _WIN32
    if (HMODULE k32 = GetModuleHandleW(L"kernel32.dll")) {
      load_win_sym(k32, "GetUserDefaultGeoName", g_api.get_user_default_geo_name);
    }
#endif

    if (!ok) {
      lib.close();
      return;
    }

    g_api.lib = std::move(lib);
    g_api.loaded = true;
  });
  return g_api.loaded ? &g_api : nullptr;
}

// ---------------------------------------------------------------------------
// Generic RAII wrapper for ICU handles
// ---------------------------------------------------------------------------
template <typename T, typename CloseFn>
struct ScopedHandle {
  T* ptr = nullptr;
  CloseFn closer;
  ScopedHandle(T* p, CloseFn c) : ptr(p), closer(c) {}
  ScopedHandle(const ScopedHandle&) = delete;
  ScopedHandle& operator=(const ScopedHandle&) = delete;
  ~ScopedHandle() {
    if (ptr && closer) closer(ptr);
  }
  T* release() {
    T* tmp = ptr;
    ptr = nullptr;
    return tmp;
  }
};

// ---------------------------------------------------------------------------
// Helper utilities: error mapping, buffer allocation, two-pass ICU calls
// ---------------------------------------------------------------------------
int32_t map_icu_error(UErrorCode ec) {
  switch (ec) {
    case U_ILLEGAL_ARGUMENT_ERROR:
      return FEATHER_ICU_INVALID_ARGUMENT;
    case U_MEMORY_ALLOCATION_ERROR:
      return FEATHER_ICU_OUT_OF_MEMORY;
    case U_BUFFER_OVERFLOW_ERROR:
      return FEATHER_ICU_OUTPUT_TOO_LARGE;
    case U_MISSING_RESOURCE_ERROR:
      return FEATHER_ICU_NOT_FOUND;
    case U_UNSUPPORTED_ERROR:
      return FEATHER_ICU_UNAVAILABLE;
    default:
      return FEATHER_ICU_INTERNAL_ERROR;
  }
}

int32_t alloc_u16_copy(const uint16_t* src, size_t len, FeatherIcuU16Buf* out) {
  if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
  *out = {};
  if (len == 0) return FEATHER_ICU_OK;
  if (!src) return FEATHER_ICU_INVALID_ARGUMENT;
  if (len > kMaxOutputUnits) return FEATHER_ICU_OUTPUT_TOO_LARGE;
  if (len > std::numeric_limits<size_t>::max() / sizeof(uint16_t)) {
    return FEATHER_ICU_OUTPUT_TOO_LARGE;
  }
  auto* mem = static_cast<uint16_t*>(std::malloc(len * sizeof(uint16_t)));
  if (!mem) return FEATHER_ICU_OUT_OF_MEMORY;
  std::memcpy(mem, src, len * sizeof(uint16_t));
  out->data = mem;
  out->len = len;
  return FEATHER_ICU_OK;
}

int32_t alloc_u8_copy(const char* src, size_t len, FeatherIcuU8Buf* out) {
  if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
  *out = {};
  if (len == 0) return FEATHER_ICU_OK;
  if (!src) return FEATHER_ICU_INVALID_ARGUMENT;
  if (len > kMaxOutputBytes) return FEATHER_ICU_OUTPUT_TOO_LARGE;
  auto* mem = static_cast<uint8_t*>(std::malloc(len));
  if (!mem) return FEATHER_ICU_OUT_OF_MEMORY;
  std::memcpy(mem, src, len);
  out->data = mem;
  out->len = len;
  return FEATHER_ICU_OK;
}

template <typename Fn>
int32_t call_icu_u16_vec(Fn&& fn, std::vector<uint16_t>& dest) {
  dest.clear();
  uint16_t stack_buf[256];
  UErrorCode ec = U_ZERO_ERROR;
  int32_t needed = fn(stack_buf, static_cast<int32_t>(std::size(stack_buf)), &ec);
  if (u_success(ec) && needed >= 0 &&
      static_cast<size_t>(needed) <= std::size(stack_buf)) {
    dest.assign(stack_buf, stack_buf + needed);
    return FEATHER_ICU_OK;
  }
  if (ec != U_BUFFER_OVERFLOW_ERROR) {
    return map_icu_error(ec);
  }
  if (needed < 0 || static_cast<size_t>(needed) > kMaxOutputUnits) {
    return FEATHER_ICU_OUTPUT_TOO_LARGE;
  }
  const size_t cap = static_cast<size_t>(needed) + 1;
  dest.resize(cap);
  ec = U_ZERO_ERROR;
  int32_t written = fn(dest.data(), static_cast<int32_t>(cap), &ec);
  if (u_failure(ec) || written < 0 || static_cast<size_t>(written) > cap) {
    dest.clear();
    return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
  }
  dest.resize(static_cast<size_t>(written));
  return FEATHER_ICU_OK;
}

template <typename Fn>
int32_t call_icu_u16(Fn&& fn, FeatherIcuU16Buf* out) {
  if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
  *out = {};
  std::vector<uint16_t> tmp;
  int32_t st = call_icu_u16_vec(std::forward<Fn>(fn), tmp);
  if (st != FEATHER_ICU_OK) return st;
  return alloc_u16_copy(tmp.data(), tmp.size(), out);
}

template <typename Fn>
int32_t call_icu_cstr(Fn&& fn, std::string& dest) {
  dest.clear();
  char stack_buf[256];
  UErrorCode ec = U_ZERO_ERROR;
  int32_t needed = fn(stack_buf, static_cast<int32_t>(std::size(stack_buf)), &ec);
  if (u_success(ec) && needed >= 0 &&
      static_cast<size_t>(needed) <= std::size(stack_buf)) {
    dest.assign(stack_buf, static_cast<size_t>(needed));
    return FEATHER_ICU_OK;
  }
  if (ec != U_BUFFER_OVERFLOW_ERROR) {
    return map_icu_error(ec);
  }
  if (needed < 0 || static_cast<size_t>(needed) > kMaxOutputBytes) {
    return FEATHER_ICU_OUTPUT_TOO_LARGE;
  }
  const size_t cap = static_cast<size_t>(needed) + 1;
  dest.resize(cap);
  ec = U_ZERO_ERROR;
  int32_t written = fn(dest.data(), static_cast<int32_t>(cap), &ec);
  if (u_failure(ec) || written < 0 || static_cast<size_t>(written) > cap) {
    dest.clear();
    return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
  }
  dest.resize(static_cast<size_t>(written));
  return FEATHER_ICU_OK;
}

bool has_nul_u8(const char* s, size_t len) {
  return len > 0 && std::memchr(s, '\0', len) != nullptr;
}

bool has_nul_u16(const uint16_t* s, size_t len) {
  for (size_t i = 0; i < len; ++i) {
    if (s[i] == 0) return true;
  }
  return false;
}

bool is_ascii_str(const char* s, size_t len) {
  for (size_t i = 0; i < len; ++i) {
    const auto b = static_cast<unsigned char>(s[i]);
    if (b == 0 || b >= 0x80) return false;
  }
  return true;
}

// Validates a BCP-47 language tag and converts it into an ICU locale ID.
int32_t bcp47_to_icu_locale(const IcuApi* api,
                            const char* tag,
                            size_t len,
                            std::string& out_icu_id) {
  out_icu_id.clear();
  if (!tag || len == 0 || len > kMaxLocaleBytes) return FEATHER_ICU_INVALID_LOCALE;
  if (!is_ascii_str(tag, len)) return FEATHER_ICU_INVALID_LOCALE;

  std::string tag_nul(tag, len);
  int32_t parsed = 0;
  std::string icu_id;
  int32_t st = call_icu_cstr(
      [&](char* buf, int32_t cap, UErrorCode* ec) {
        parsed = 0;
        return api->uloc_forLanguageTag(tag_nul.c_str(), buf, cap, &parsed, ec);
      },
      icu_id);
  if (st != FEATHER_ICU_OK) return FEATHER_ICU_INVALID_LOCALE;
  if (parsed < 0 || static_cast<size_t>(parsed) != len) return FEATHER_ICU_INVALID_LOCALE;

  // Verify strict BCP-47 round-trip validity.
  std::string roundtrip;
  st = call_icu_cstr(
      [&](char* buf, int32_t cap, UErrorCode* ec) {
        return api->uloc_toLanguageTag(icu_id.c_str(), buf, cap, 1 /* strict */, ec);
      },
      roundtrip);
  if (st != FEATHER_ICU_OK || roundtrip.empty()) return FEATHER_ICU_INVALID_LOCALE;

  out_icu_id = std::move(icu_id);
  return FEATHER_ICU_OK;
}

int32_t icu_locale_to_bcp47(const IcuApi* api, const char* icu_id, FeatherIcuU8Buf* out) {
  std::string bcp47;
  int32_t st = call_icu_cstr(
      [&](char* buf, int32_t cap, UErrorCode* ec) {
        return api->uloc_toLanguageTag(icu_id, buf, cap, 1 /* strict */, ec);
      },
      bcp47);
  if (st != FEATHER_ICU_OK) return st;
  return alloc_u8_copy(bcp47.data(), bcp47.size(), out);
}

// Extracts UTF-16 string and optional field parts from a UFormattedValue.
int32_t extract_formatted_value(const IcuApi* api,
                                const UFormattedValue* fv,
                                int32_t constrain_category,
                                FeatherIcuU16Buf* out_text,
                                FeatherIcuPartsBuf* out_parts) {
  if (!fv || !out_text) return FEATHER_ICU_INVALID_ARGUMENT;
  UErrorCode ec = U_ZERO_ERROR;
  int32_t len = 0;
  const UChar* text = api->ufmtval_getString(fv, &len, &ec);
  if (u_failure(ec) || len < 0) {
    return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
  }
  if (static_cast<size_t>(len) > kMaxOutputUnits) return FEATHER_ICU_OUTPUT_TOO_LARGE;

  FeatherIcuU16Buf text_buf = {};
  int32_t st = alloc_u16_copy(text, static_cast<size_t>(len), &text_buf);
  if (st != FEATHER_ICU_OK) return st;

  if (!out_parts) {
    *out_text = text_buf;
    return FEATHER_ICU_OK;
  }

  UErrorCode pos_ec = U_ZERO_ERROR;
  ScopedHandle cfpos(api->ucfpos_open(&pos_ec), api->ucfpos_close);
  if (!cfpos.ptr || u_failure(pos_ec)) {
    feather_icu_u16_free(&text_buf);
    return u_failure(pos_ec) ? map_icu_error(pos_ec) : FEATHER_ICU_OUT_OF_MEMORY;
  }
  if (constrain_category != 0) {
    api->ucfpos_constrainCategory(cfpos.ptr, constrain_category, &pos_ec);
    if (u_failure(pos_ec)) {
      feather_icu_u16_free(&text_buf);
      return map_icu_error(pos_ec);
    }
  }

  std::vector<FeatherIcuFieldPart> parts;
  while (true) {
    pos_ec = U_ZERO_ERROR;
    UBool has_more = api->ufmtval_nextPosition(fv, cfpos.ptr, &pos_ec);
    if (u_failure(pos_ec)) {
      feather_icu_u16_free(&text_buf);
      return map_icu_error(pos_ec);
    }
    if (!has_more) break;
    if (parts.size() >= kMaxParts) {
      feather_icu_u16_free(&text_buf);
      return FEATHER_ICU_OUTPUT_TOO_LARGE;
    }
    int32_t start = 0;
    int32_t end = 0;
    int32_t cat = api->ucfpos_getCategory(cfpos.ptr, &pos_ec);
    int32_t fld = api->ucfpos_getField(cfpos.ptr, &pos_ec);
    api->ucfpos_getIndexes(cfpos.ptr, &start, &end, &pos_ec);
    if (u_failure(pos_ec)) {
      feather_icu_u16_free(&text_buf);
      return map_icu_error(pos_ec);
    }
    parts.push_back(FeatherIcuFieldPart{cat, fld, start, end});
  }

  FeatherIcuPartsBuf parts_buf = {};
  if (!parts.empty()) {
    const size_t bytes = parts.size() * sizeof(FeatherIcuFieldPart);
    auto* mem = static_cast<FeatherIcuFieldPart*>(std::malloc(bytes));
    if (!mem) {
      feather_icu_u16_free(&text_buf);
      return FEATHER_ICU_OUT_OF_MEMORY;
    }
    std::memcpy(mem, parts.data(), bytes);
    parts_buf.data = mem;
    parts_buf.len = parts.size();
  }

  *out_text = text_buf;
  *out_parts = parts_buf;
  return FEATHER_ICU_OK;
}

// ---------------------------------------------------------------------------
// Handle structs
// ---------------------------------------------------------------------------
struct TimeZoneHandle {
  std::mutex mu;
  UCalendar* cal = nullptr;
};

struct CollatorHandle {
  UCollator* coll = nullptr;
};

struct NumFmtHandle {
  UNumberFormatter* fmt = nullptr;
};

struct PluralHandle {
  UPluralRules* rules = nullptr;
};

struct ListFmtHandle {
  UListFormatter* fmt = nullptr;
};

struct DateTimeFmtHandle {
  std::mutex mu;
  UDateFormat* fmt = nullptr;
};

struct RelTimeHandle {
  URelativeDateTimeFormatter* fmt = nullptr;
};

struct SegmenterHandle {
  std::mutex mu;
  UBreakIterator* bi = nullptr;
};

#ifdef _WIN32
// Helper to query user region (ISO-3166-1 alpha-2 ASCII) without spawning any process.
bool get_windows_region_ascii(const IcuApi* api, char out_region[16]) {
  out_region[0] = '\0';
  if (!api->get_user_default_geo_name) return false;
  wchar_t wgeo[16] = {};
  int n = api->get_user_default_geo_name(wgeo, static_cast<int>(std::size(wgeo)));
  if (n <= 1 || n >= 16) return false;
  // `n` includes trailing NUL.
  int out_len = 0;
  for (int i = 0; i < n - 1 && wgeo[i] != L'\0'; ++i) {
    if (wgeo[i] < 0x20 || wgeo[i] >= 0x7F) return false;
    out_region[out_len++] = static_cast<char>(wgeo[i]);
  }
  out_region[out_len] = '\0';
  return out_len >= 2;
}
#endif

bool is_etc_unknown(const std::vector<uint16_t>& id) {
  static constexpr char kUnknown[] = "Etc/Unknown";
  if (id.size() != sizeof(kUnknown) - 1) return false;
  for (size_t i = 0; i < id.size(); ++i) {
    if (id[i] != static_cast<uint16_t>(kUnknown[i])) return false;
  }
  return true;
}

int32_t canonicalize_tz_vec(const IcuApi* api,
                            const uint16_t* id,
                            size_t len,
                            bool require_system,
                            std::vector<uint16_t>& out_canon,
                            bool* out_is_system) {
  out_canon.clear();
  if (out_is_system) *out_is_system = false;
  if (!id || len == 0 || len > kMaxTzIdUnits || has_nul_u16(id, len)) {
    return FEATHER_ICU_INVALID_TIMEZONE;
  }

  UBool is_sys = 0;
  int32_t st = call_icu_u16_vec(
      [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
        is_sys = 0;
        return api->ucal_getCanonicalTimeZoneID(id, static_cast<int32_t>(len), buf, cap, &is_sys,
                                                ec);
      },
      out_canon);
  if (st != FEATHER_ICU_OK || out_canon.empty() || is_etc_unknown(out_canon)) {
    out_canon.clear();
    return FEATHER_ICU_INVALID_TIMEZONE;
  }
  if (out_is_system) *out_is_system = (is_sys != 0);
  if (require_system && !is_sys) {
    out_canon.clear();
    return FEATHER_ICU_INVALID_TIMEZONE;
  }
  return FEATHER_ICU_OK;
}

#ifndef _WIN32
bool ascii_to_u16_tz(const char* s, size_t len, std::vector<uint16_t>& out) {
  out.clear();
  if (!s || len == 0 || len > kMaxTzIdUnits) return false;
  out.reserve(len);
  for (size_t i = 0; i < len; ++i) {
    const auto b = static_cast<unsigned char>(s[i]);
    if (b < 0x21 || b >= 0x7F) return false;
    out.push_back(static_cast<uint16_t>(b));
  }
  return true;
}

bool try_unix_tz_candidate(const IcuApi* api,
                           const char* raw,
                           size_t len,
                           std::vector<uint16_t>& out_canon) {
  while (len > 0 && (*raw == ' ' || *raw == '\t' || *raw == '\r' || *raw == '\n')) {
    ++raw;
    --len;
  }
  while (len > 0 && (raw[len - 1] == ' ' || raw[len - 1] == '\t' || raw[len - 1] == '\r' ||
                     raw[len - 1] == '\n')) {
    --len;
  }
  if (len == 0) return false;
  if (raw[0] == ':') {
    ++raw;
    --len;
  }
  std::string sv(raw, len);
  constexpr char kZoneinfo[] = "zoneinfo/";
  const size_t pos = sv.rfind(kZoneinfo);
  if (pos != std::string::npos) {
    sv = sv.substr(pos + sizeof(kZoneinfo) - 1);
  }
  if (sv.rfind("posix/", 0) == 0 || sv.rfind("right/", 0) == 0) {
    sv = sv.substr(6);
  }
  while (!sv.empty() && sv.front() == '/') {
    sv.erase(sv.begin());
  }
  std::vector<uint16_t> u16;
  if (!ascii_to_u16_tz(sv.data(), sv.size(), u16)) return false;
  return canonicalize_tz_vec(api, u16.data(), u16.size(), true /* require_system */, out_canon,
                             nullptr) == FEATHER_ICU_OK &&
         !out_canon.empty();
}
#endif

// Wrap top-level C entry points so C++ exceptions never cross FFI boundaries.
template <typename Fn>
int32_t guard_ffi(Fn&& fn) {
  try {
    return fn();
  } catch (const std::bad_alloc&) {
    return FEATHER_ICU_OUT_OF_MEMORY;
  } catch (...) {
    return FEATHER_ICU_INTERNAL_ERROR;
  }
}

}  // namespace

// ---------------------------------------------------------------------------
// Deallocation functions
// ---------------------------------------------------------------------------
extern "C" void feather_icu_u16_free(FeatherIcuU16Buf* buf) {
  if (!buf) return;
  std::free(buf->data);
  *buf = {};
}

extern "C" void feather_icu_u8_free(FeatherIcuU8Buf* buf) {
  if (!buf) return;
  std::free(buf->data);
  *buf = {};
}

extern "C" void feather_icu_parts_free(FeatherIcuPartsBuf* buf) {
  if (!buf) return;
  std::free(buf->data);
  *buf = {};
}

extern "C" void feather_icu_segments_free(FeatherIcuSegmentBuf* buf) {
  if (!buf) return;
  std::free(buf->data);
  *buf = {};
}

extern "C" void feather_icu_string_list_free(FeatherIcuStringList* list) {
  if (!list) return;
  if (list->items) {
    for (size_t i = 0; i < list->len; ++i) {
      std::free(list->items[i].data);
    }
    std::free(list->items);
  }
  *list = {};
}

// ---------------------------------------------------------------------------
// Availability & Version
// ---------------------------------------------------------------------------
extern "C" int feather_icu_is_available(void) { return get_api() != nullptr ? 1 : 0; }

extern "C" int32_t feather_icu_version(FeatherIcuU8Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    UVersionInfo ver = {};
    api->u_getVersion(ver);

    // Match u_versionToString formatting: always at least major.minor, plus
    // milli/micro when non-zero.
    char buf[32] = {};
    int n = 0;
    if (ver[3] != 0) {
      n = std::snprintf(buf, sizeof(buf), "%u.%u.%u.%u", ver[0], ver[1], ver[2], ver[3]);
    } else if (ver[2] != 0) {
      n = std::snprintf(buf, sizeof(buf), "%u.%u.%u", ver[0], ver[1], ver[2]);
    } else {
      n = std::snprintf(buf, sizeof(buf), "%u.%u", ver[0], ver[1]);
    }
    if (n <= 0 || static_cast<size_t>(n) >= sizeof(buf)) return FEATHER_ICU_INTERNAL_ERROR;
    return alloc_u8_copy(buf, static_cast<size_t>(n), out);
  });
}

extern "C" int32_t feather_icu_tzdata_version(FeatherIcuU8Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    UErrorCode ec = U_ZERO_ERROR;
    const char* ver = api->ucal_getTZDataVersion(&ec);
    if (u_failure(ec) || !ver) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }
    return alloc_u8_copy(ver, std::strlen(ver), out);
  });
}

// ---------------------------------------------------------------------------
// TimeZone APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_tz_local_id(FeatherIcuU16Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::vector<uint16_t> candidate;

#ifdef _WIN32
    // 1. In-process Windows Dynamic Time Zone + CLDR Windows->IANA mapping.
    DYNAMIC_TIME_ZONE_INFORMATION dtzi = {};
    DWORD dtzi_res = GetDynamicTimeZoneInformation(&dtzi);
    if (dtzi_res != TIME_ZONE_ID_INVALID && !dtzi.DynamicDaylightTimeDisabled &&
        dtzi.TimeZoneKeyName[0] != L'\0' && api->ucal_getTimeZoneIDForWindowsID) {
      size_t key_len = 0;
      while (key_len < std::size(dtzi.TimeZoneKeyName) && dtzi.TimeZoneKeyName[key_len] != L'\0') {
        ++key_len;
      }
      char region_buf[16] = {};
      const char* region = get_windows_region_ascii(api, region_buf) ? region_buf : nullptr;

      std::vector<uint16_t> mapped;
      int32_t st = call_icu_u16_vec(
          [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
            return api->ucal_getTimeZoneIDForWindowsID(
                reinterpret_cast<const UChar*>(dtzi.TimeZoneKeyName),
                static_cast<int32_t>(key_len), region, buf, cap, ec);
          },
          mapped);
      if (st == FEATHER_ICU_OK && !mapped.empty() && !is_etc_unknown(mapped)) {
        candidate = std::move(mapped);
      } else if (region != nullptr) {
        // Retry without region (uses CLDR "001" golden zone).
        st = call_icu_u16_vec(
            [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
              return api->ucal_getTimeZoneIDForWindowsID(
                  reinterpret_cast<const UChar*>(dtzi.TimeZoneKeyName),
                  static_cast<int32_t>(key_len), nullptr, buf, cap, ec);
            },
            mapped);
        if (st == FEATHER_ICU_OK && !mapped.empty() && !is_etc_unknown(mapped)) {
          candidate = std::move(mapped);
        }
      }
    }
#else
    // 1a. TZ environment variable.
    if (const char* tz_env = std::getenv("TZ")) {
      if (tz_env[0] != '\0') {
        try_unix_tz_candidate(api, tz_env, std::strlen(tz_env), candidate);
      }
    }

    // 1b. Symlink target of /etc/localtime (extract IANA ID after "zoneinfo/").
    if (candidate.empty()) {
      char link_buf[512] = {};
      const ssize_t n = readlink("/etc/localtime", link_buf, sizeof(link_buf) - 1);
      if (n > 0) {
        link_buf[n] = '\0';
        try_unix_tz_candidate(api, link_buf, static_cast<size_t>(n), candidate);
      }
    }

    // 1c. /etc/timezone (Debian/Ubuntu).
    if (candidate.empty()) {
      if (FILE* f = std::fopen("/etc/timezone", "r")) {
        char line[256] = {};
        if (std::fgets(line, static_cast<int>(sizeof(line)), f)) {
          try_unix_tz_candidate(api, line, std::strlen(line), candidate);
        }
        std::fclose(f);
      }
    }
#endif

    // 2. Fallback: ucal_getHostTimeZone (handles DynamicDaylightTimeDisabled / custom zones).
    if (candidate.empty() && api->ucal_getHostTimeZone) {
      std::lock_guard<std::mutex> lock(g_host_tz_mutex);
      std::vector<uint16_t> host_tz;
      int32_t st = call_icu_u16_vec(
          [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
            return api->ucal_getHostTimeZone(buf, cap, ec);
          },
          host_tz);
      if (st == FEATHER_ICU_OK && !host_tz.empty() && !is_etc_unknown(host_tz)) {
        candidate = std::move(host_tz);
      }
    }

    // 3. Fallback: ucal_getDefaultTimeZone.
    if (candidate.empty()) {
      std::lock_guard<std::mutex> lock(g_host_tz_mutex);
      std::vector<uint16_t> def_tz;
      int32_t st = call_icu_u16_vec(
          [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
            return api->ucal_getDefaultTimeZone(buf, cap, ec);
          },
          def_tz);
      if (st == FEATHER_ICU_OK && !def_tz.empty() && !is_etc_unknown(def_tz)) {
        candidate = std::move(def_tz);
      }
    }

    // 4. Final fallback: UTC.
    if (candidate.empty()) {
      static constexpr uint16_t kUtc[] = {'U', 'T', 'C'};
      return alloc_u16_copy(kUtc, std::size(kUtc), out);
    }

    // Canonicalize candidate if it's a known system ID.
    std::vector<uint16_t> canon;
    bool is_sys = false;
    if (canonicalize_tz_vec(api, candidate.data(), candidate.size(), false, canon, &is_sys) ==
            FEATHER_ICU_OK &&
        !canon.empty()) {
      return alloc_u16_copy(canon.data(), canon.size(), out);
    }
    return alloc_u16_copy(candidate.data(), candidate.size(), out);
  });
}

extern "C" int32_t feather_icu_tz_canonical_id(const uint16_t* id,
                                               size_t len,
                                               int* out_is_system,
                                               FeatherIcuU16Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    if (out_is_system) *out_is_system = 0;
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::vector<uint16_t> canon;
    bool is_sys = false;
    int32_t st = canonicalize_tz_vec(api, id, len, false, canon, &is_sys);
    if (st != FEATHER_ICU_OK) return st;
    if (out_is_system) *out_is_system = is_sys ? 1 : 0;
    return alloc_u16_copy(canon.data(), canon.size(), out);
  });
}

extern "C" int32_t feather_icu_tz_available(int canonical_only, FeatherIcuStringList* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    UErrorCode ec = U_ZERO_ERROR;
    const int32_t zone_type = canonical_only ? UCAL_ZONE_TYPE_CANONICAL : UCAL_ZONE_TYPE_ANY;
    ScopedHandle en(api->ucal_openTimeZoneIDEnumeration(zone_type, nullptr, nullptr, &ec),
                    api->uenum_close);
    if (!en.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    std::vector<FeatherIcuU16Buf> items;
    auto free_items = [&]() {
      for (auto& item : items) {
        std::free(item.data);
      }
      items.clear();
    };

    while (true) {
      int32_t len = 0;
      ec = U_ZERO_ERROR;
      const UChar* next = api->uenum_unext(en.ptr, &len, &ec);
      if (u_failure(ec)) {
        free_items();
        return map_icu_error(ec);
      }
      if (!next) break;
      if (items.size() >= kMaxTzListItems) {
        free_items();
        return FEATHER_ICU_OUTPUT_TOO_LARGE;
      }
      if (len < 0) continue;
      FeatherIcuU16Buf buf = {};
      int32_t st = alloc_u16_copy(next, static_cast<size_t>(len), &buf);
      if (st != FEATHER_ICU_OK) {
        free_items();
        return st;
      }
      items.push_back(buf);
    }

    if (items.empty()) return FEATHER_ICU_OK;
    const size_t bytes = items.size() * sizeof(FeatherIcuU16Buf);
    auto* arr = static_cast<FeatherIcuU16Buf*>(std::malloc(bytes));
    if (!arr) {
      free_items();
      return FEATHER_ICU_OUT_OF_MEMORY;
    }
    std::memcpy(arr, items.data(), bytes);
    out->items = arr;
    out->len = items.size();
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_tz_open(const uint16_t* id,
                                       size_t len,
                                       void** out_handle,
                                       FeatherIcuU16Buf* out_canonical_id) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle || !out_canonical_id) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    *out_canonical_id = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::vector<uint16_t> canon;
    int32_t st = canonicalize_tz_vec(api, id, len, true /* require_system */, canon, nullptr);
    if (st != FEATHER_ICU_OK) return st;

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle cal(
        api->ucal_open(canon.data(), static_cast<int32_t>(canon.size()), "en_US", UCAL_GREGORIAN,
                       &ec),
        api->ucal_close);
    if (!cal.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INVALID_TIMEZONE;
    }

    FeatherIcuU16Buf id_buf = {};
    st = alloc_u16_copy(canon.data(), canon.size(), &id_buf);
    if (st != FEATHER_ICU_OK) return st;

    auto* handle = new (std::nothrow) TimeZoneHandle();
    if (!handle) {
      feather_icu_u16_free(&id_buf);
      return FEATHER_ICU_OUT_OF_MEMORY;
    }
    handle->cal = cal.release();
    *out_handle = handle;
    *out_canonical_id = id_buf;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_tz_close(void* handle) {
  if (!handle) return;
  auto* tz = static_cast<TimeZoneHandle*>(handle);
  if (tz->cal) {
    if (const IcuApi* api = get_api()) {
      api->ucal_close(tz->cal);
    }
  }
  delete tz;
}

extern "C" int32_t feather_icu_tz_offset_for_utc(void* handle,
                                                 double utc_ms,
                                                 int32_t* out_raw_ms,
                                                 int32_t* out_dst_ms) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_raw_ms || !out_dst_ms || !std::isfinite(utc_ms)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* tz = static_cast<TimeZoneHandle*>(handle);
    std::lock_guard<std::mutex> lock(tz->mu);

    UErrorCode ec = U_ZERO_ERROR;
    api->ucal_setMillis(tz->cal, utc_ms, &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    int32_t raw = api->ucal_get(tz->cal, UCAL_ZONE_OFFSET, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    int32_t dst = api->ucal_get(tz->cal, UCAL_DST_OFFSET, &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    *out_raw_ms = raw;
    *out_dst_ms = dst;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_tz_offset_for_local(void* handle,
                                                   double local_ms,
                                                   int32_t* out_raw_ms,
                                                   int32_t* out_dst_ms) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_raw_ms || !out_dst_ms || !std::isfinite(local_ms)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api || !api->ucal_getTimeZoneOffsetFromLocal) return FEATHER_ICU_UNAVAILABLE;

    auto* tz = static_cast<TimeZoneHandle*>(handle);
    std::lock_guard<std::mutex> lock(tz->mu);

    UErrorCode ec = U_ZERO_ERROR;
    api->ucal_setMillis(tz->cal, local_ms, &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    int32_t raw = 0;
    int32_t dst = 0;
    // ECMA-262 "compatible" disambiguation uses the pre-transition offset
    // (UCAL_TZ_LOCAL_FORMER) for both skipped (spring-forward) and repeated
    // (fall-back) local wall-clock times.
    api->ucal_getTimeZoneOffsetFromLocal(tz->cal, UCAL_TZ_LOCAL_FORMER, UCAL_TZ_LOCAL_FORMER, &raw,
                                         &dst, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    *out_raw_ms = raw;
    *out_dst_ms = dst;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_tz_in_daylight(void* handle, double utc_ms, int* out_in_dst) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_in_dst || !std::isfinite(utc_ms)) return FEATHER_ICU_INVALID_ARGUMENT;
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* tz = static_cast<TimeZoneHandle*>(handle);
    std::lock_guard<std::mutex> lock(tz->mu);

    UErrorCode ec = U_ZERO_ERROR;
    api->ucal_setMillis(tz->cal, utc_ms, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    UBool dst = api->ucal_inDaylightTime(tz->cal, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    *out_in_dst = dst ? 1 : 0;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_tz_display_name(void* handle,
                                             double utc_ms,
                                             const char* locale,
                                             size_t locale_len,
                                             int short_style,
                                             FeatherIcuU16Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out || !std::isfinite(utc_ms)) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    auto* tz = static_cast<TimeZoneHandle*>(handle);
    std::lock_guard<std::mutex> lock(tz->mu);

    UErrorCode ec = U_ZERO_ERROR;
    api->ucal_setMillis(tz->cal, utc_ms, &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    UBool in_dst = api->ucal_inDaylightTime(tz->cal, &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    int32_t name_type = 0;
    if (short_style) {
      name_type = in_dst ? UCAL_SHORT_DST : UCAL_SHORT_STANDARD;
    } else {
      name_type = in_dst ? UCAL_DST : UCAL_STANDARD;
    }

    return call_icu_u16(
        [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
          return api->ucal_getTimeZoneDisplayName(tz->cal, name_type, icu_loc.c_str(), buf, cap,
                                                  call_ec);
        },
        out);
  });
}

// ---------------------------------------------------------------------------
// Locale & DisplayNames APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_locale_default(FeatherIcuU8Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    const char* def = api->uloc_getDefault();
    if (!def || def[0] == '\0') {
      return alloc_u8_copy("en-US", 5, out);
    }
    return icu_locale_to_bcp47(api, def, out);
  });
}

extern "C" int32_t feather_icu_locale_canonicalize(const char* tag,
                                                   size_t len,
                                                   FeatherIcuU8Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_id;
    int32_t st = bcp47_to_icu_locale(api, tag, len, icu_id);
    if (st != FEATHER_ICU_OK) return st;
    return icu_locale_to_bcp47(api, icu_id.c_str(), out);
  });
}

extern "C" int32_t feather_icu_locale_maximize(const char* tag, size_t len, FeatherIcuU8Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_id;
    int32_t st = bcp47_to_icu_locale(api, tag, len, icu_id);
    if (st != FEATHER_ICU_OK) return st;

    std::string max_id;
    st = call_icu_cstr(
        [&](char* buf, int32_t cap, UErrorCode* ec) {
          return api->uloc_addLikelySubtags(icu_id.c_str(), buf, cap, ec);
        },
        max_id);
    if (st != FEATHER_ICU_OK) return st;
    return icu_locale_to_bcp47(api, max_id.c_str(), out);
  });
}

extern "C" int32_t feather_icu_locale_minimize(const char* tag, size_t len, FeatherIcuU8Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_id;
    int32_t st = bcp47_to_icu_locale(api, tag, len, icu_id);
    if (st != FEATHER_ICU_OK) return st;

    std::string min_id;
    st = call_icu_cstr(
        [&](char* buf, int32_t cap, UErrorCode* ec) {
          return api->uloc_minimizeSubtags(icu_id.c_str(), buf, cap, ec);
        },
        min_id);
    if (st != FEATHER_ICU_OK) return st;
    return icu_locale_to_bcp47(api, min_id.c_str(), out);
  });
}

extern "C" int32_t feather_icu_display_name(const char* locale,
                                            size_t locale_len,
                                            int32_t kind,
                                            int32_t style,
                                            int32_t fallback,
                                            int32_t lang_display,
                                            const char* key,
                                            size_t key_len,
                                            const char* code,
                                            size_t code_len,
                                            FeatherIcuU16Buf* out) {
  return guard_ffi([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    if (!code || code_len == 0 || code_len > kMaxCodeBytes || !is_ascii_str(code, code_len)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    std::string code_str(code, code_len);

    if (kind == FEATHER_ICU_DISPLAY_CURRENCY) {
      if (code_len != 3) return FEATHER_ICU_INVALID_ARGUMENT;
      UChar cur_u16[4] = {};
      for (size_t i = 0; i < 3; ++i) {
        char c = code_str[i];
        if (!((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z'))) {
          return FEATHER_ICU_INVALID_ARGUMENT;
        }
        if (c >= 'a' && c <= 'z') c = static_cast<char>(c - 'a' + 'A');
        cur_u16[i] = static_cast<UChar>(c);
      }
      int32_t curr_style = UCURR_LONG_NAME;
      if (style == FEATHER_ICU_DISPLAY_STYLE_SHORT) {
        curr_style = UCURR_SYMBOL_NAME;
      } else if (style == FEATHER_ICU_DISPLAY_STYLE_NARROW) {
        curr_style = UCURR_NARROW_SYMBOL_NAME;
      }
      UBool is_choice = 0;
      int32_t len = 0;
      UErrorCode ec = U_ZERO_ERROR;
      const UChar* name =
          api->ucurr_getName(cur_u16, icu_loc.c_str(), curr_style, &is_choice, &len, &ec);
      if (u_failure(ec) || !name || len < 0) {
        return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_NOT_FOUND;
      }
      // ICU sets U_USING_DEFAULT_WARNING and echoes the 3-letter code when unknown.
      if (fallback == FEATHER_ICU_DISPLAY_FALLBACK_NONE && ec == U_USING_DEFAULT_WARNING &&
          len == 3 && name[0] == cur_u16[0] && name[1] == cur_u16[1] && name[2] == cur_u16[2]) {
        return FEATHER_ICU_NOT_FOUND;
      }
      return alloc_u16_copy(name, static_cast<size_t>(len), out);
    }

    int32_t contexts[4] = {
        (lang_display == FEATHER_ICU_LANG_DISPLAY_STANDARD) ? UDISPCTX_STANDARD_NAMES
                                                            : UDISPCTX_DIALECT_NAMES,
        UDISPCTX_CAPITALIZATION_NONE,
        (style == FEATHER_ICU_DISPLAY_STYLE_LONG) ? UDISPCTX_LENGTH_FULL : UDISPCTX_LENGTH_SHORT,
        (fallback == FEATHER_ICU_DISPLAY_FALLBACK_NONE) ? UDISPCTX_NO_SUBSTITUTE
                                                        : UDISPCTX_SUBSTITUTE,
    };

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle ldn(
        api->uldn_openForContext(icu_loc.c_str(), contexts, static_cast<int32_t>(std::size(contexts)),
                                 &ec),
        api->uldn_close);
    if (!ldn.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    std::vector<uint16_t> result;
    switch (kind) {
      case FEATHER_ICU_DISPLAY_LANGUAGE: {
        if (code_str.find('-') != std::string::npos || code_str.find('_') != std::string::npos) {
          std::string target_icu;
          st = bcp47_to_icu_locale(api, code_str.data(), code_str.size(), target_icu);
          if (st != FEATHER_ICU_OK) return FEATHER_ICU_INVALID_ARGUMENT;
          st = call_icu_u16_vec(
              [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
                return api->uldn_localeDisplayName(ldn.ptr, target_icu.c_str(), buf, cap, call_ec);
              },
              result);
        } else {
          st = call_icu_u16_vec(
              [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
                return api->uldn_languageDisplayName(ldn.ptr, code_str.c_str(), buf, cap, call_ec);
              },
              result);
        }
        break;
      }
      case FEATHER_ICU_DISPLAY_REGION: {
        const bool is_alpha2 = code_str.size() == 2 &&
                               ((code_str[0] >= 'A' && code_str[0] <= 'Z') ||
                                (code_str[0] >= 'a' && code_str[0] <= 'z')) &&
                               ((code_str[1] >= 'A' && code_str[1] <= 'Z') ||
                                (code_str[1] >= 'a' && code_str[1] <= 'z'));
        const bool is_digit3 = code_str.size() == 3 &&
                               (code_str[0] >= '0' && code_str[0] <= '9') &&
                               (code_str[1] >= '0' && code_str[1] <= '9') &&
                               (code_str[2] >= '0' && code_str[2] <= '9');
        if (!is_alpha2 && !is_digit3) return FEATHER_ICU_INVALID_ARGUMENT;
        st = call_icu_u16_vec(
            [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
              return api->uldn_regionDisplayName(ldn.ptr, code_str.c_str(), buf, cap, call_ec);
            },
            result);
        break;
      }
      case FEATHER_ICU_DISPLAY_SCRIPT: {
        if (code_str.size() != 4) return FEATHER_ICU_INVALID_ARGUMENT;
        for (char c : code_str) {
          if (!((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z'))) {
            return FEATHER_ICU_INVALID_ARGUMENT;
          }
        }
        st = call_icu_u16_vec(
            [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
              return api->uldn_scriptDisplayName(ldn.ptr, code_str.c_str(), buf, cap, call_ec);
            },
            result);
        break;
      }
      case FEATHER_ICU_DISPLAY_CALENDAR: {
        // Map BCP-47 calendar aliases to ICU's legacy calendar keywords where needed.
        const char* val = code_str.c_str();
        if (code_str == "gregory") {
          val = "gregorian";
        } else if (code_str == "ethioaa") {
          val = "ethiopic-amete-alem";
        } else if (code_str == "islamicc") {
          val = "islamic-civil";
        }
        st = call_icu_u16_vec(
            [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
              return api->uldn_keyValueDisplayName(ldn.ptr, "calendar", val, buf, cap, call_ec);
            },
            result);
        break;
      }
      case FEATHER_ICU_DISPLAY_LOCALE: {
        std::string target_icu;
        st = bcp47_to_icu_locale(api, code_str.data(), code_str.size(), target_icu);
        if (st != FEATHER_ICU_OK) return FEATHER_ICU_INVALID_ARGUMENT;
        st = call_icu_u16_vec(
            [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
              return api->uldn_localeDisplayName(ldn.ptr, target_icu.c_str(), buf, cap, call_ec);
            },
            result);
        break;
      }
      case FEATHER_ICU_DISPLAY_KEY_VALUE: {
        if (!key || key_len == 0 || key_len > kMaxCodeBytes || !is_ascii_str(key, key_len)) {
          return FEATHER_ICU_INVALID_ARGUMENT;
        }
        std::string key_str(key, key_len);
        st = call_icu_u16_vec(
            [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
              return api->uldn_keyValueDisplayName(ldn.ptr, key_str.c_str(), code_str.c_str(), buf,
                                                   cap, call_ec);
            },
            result);
        break;
      }
      default:
        return FEATHER_ICU_INVALID_ARGUMENT;
    }

    // Under UDISPCTX_NO_SUBSTITUTE, ICU signals missing display names via
    // U_ILLEGAL_ARGUMENT_ERROR (mapped to INVALID_ARGUMENT) or empty output.
    if (st == FEATHER_ICU_INVALID_ARGUMENT && fallback == FEATHER_ICU_DISPLAY_FALLBACK_NONE) {
      return FEATHER_ICU_NOT_FOUND;
    }
    if (st != FEATHER_ICU_OK) return st;
    if (result.empty()) return FEATHER_ICU_NOT_FOUND;
    return alloc_u16_copy(result.data(), result.size(), out);
  });
}

// ---------------------------------------------------------------------------
// Collator APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_collator_open(const char* locale,
                                             size_t locale_len,
                                             int32_t usage,
                                             int32_t sensitivity,
                                             int32_t ignore_punctuation,
                                             int32_t numeric,
                                             int32_t case_first,
                                             void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    if (usage == FEATHER_ICU_COLL_USAGE_SEARCH) {
      if (icu_loc.find("@") == std::string::npos) {
        icu_loc += "@collation=search";
      } else if (icu_loc.find("collation=") == std::string::npos) {
        icu_loc += ";collation=search";
      }
    }

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle coll(api->ucol_open(icu_loc.c_str(), &ec), api->ucol_close);
    if (!coll.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    // ECMA-402 requires canonical equivalence normalization.
    api->ucol_setAttribute(coll.ptr, UCOL_NORMALIZATION_MODE, UCOL_ON, &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    int32_t strength = UCOL_TERTIARY;
    int32_t case_level = UCOL_OFF;
    switch (sensitivity) {
      case FEATHER_ICU_COLL_SENS_BASE:
        strength = UCOL_PRIMARY;
        case_level = UCOL_OFF;
        break;
      case FEATHER_ICU_COLL_SENS_ACCENT:
        strength = UCOL_SECONDARY;
        case_level = UCOL_OFF;
        break;
      case FEATHER_ICU_COLL_SENS_CASE:
        strength = UCOL_PRIMARY;
        case_level = UCOL_ON;
        break;
      case FEATHER_ICU_COLL_SENS_VARIANT:
        strength = UCOL_TERTIARY;
        case_level = UCOL_OFF;
        break;
      default:
        return FEATHER_ICU_INVALID_ARGUMENT;
    }

    api->ucol_setAttribute(coll.ptr, UCOL_STRENGTH, strength, &ec);
    api->ucol_setAttribute(coll.ptr, UCOL_CASE_LEVEL, case_level, &ec);
    api->ucol_setAttribute(coll.ptr, UCOL_ALTERNATE_HANDLING,
                           ignore_punctuation ? UCOL_SHIFTED : UCOL_NON_IGNORABLE, &ec);
    api->ucol_setAttribute(coll.ptr, UCOL_NUMERIC_COLLATION, numeric ? UCOL_ON : UCOL_OFF, &ec);

    int32_t cf_val = UCOL_OFF;
    if (case_first == FEATHER_ICU_COLL_CASE_UPPER) {
      cf_val = UCOL_UPPER_FIRST;
    } else if (case_first == FEATHER_ICU_COLL_CASE_LOWER) {
      cf_val = UCOL_LOWER_FIRST;
    }
    api->ucol_setAttribute(coll.ptr, UCOL_CASE_FIRST, cf_val, &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    auto* h = new (std::nothrow) CollatorHandle();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->coll = coll.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_collator_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<CollatorHandle*>(handle);
  if (h->coll) {
    if (const IcuApi* api = get_api()) {
      api->ucol_close(h->coll);
    }
  }
  delete h;
}

extern "C" int32_t feather_icu_collator_compare_utf8(void* handle,
                                                     const char* a,
                                                     size_t a_len,
                                                     const char* b,
                                                     size_t b_len,
                                                     int32_t* out_cmp) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_cmp) return FEATHER_ICU_INVALID_ARGUMENT;
    if ((a_len > 0 && !a) || (b_len > 0 && !b)) return FEATHER_ICU_INVALID_ARGUMENT;
    if (a_len > kMaxInputBytes || b_len > kMaxInputBytes) return FEATHER_ICU_INPUT_TOO_LARGE;

    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<CollatorHandle*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    const char* a_ptr = (a_len > 0) ? a : "";
    const char* b_ptr = (b_len > 0) ? b : "";
    int32_t res = api->ucol_strcollUTF8(h->coll, a_ptr, static_cast<int32_t>(a_len), b_ptr,
                                        static_cast<int32_t>(b_len), &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    *out_cmp = res;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_collator_compare_utf16(void* handle,
                                                      const uint16_t* a,
                                                      size_t a_len,
                                                      const uint16_t* b,
                                                      size_t b_len,
                                                      int32_t* out_cmp) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_cmp) return FEATHER_ICU_INVALID_ARGUMENT;
    if ((a_len > 0 && !a) || (b_len > 0 && !b)) return FEATHER_ICU_INVALID_ARGUMENT;
    if (a_len > kMaxInputUnits || b_len > kMaxInputUnits) return FEATHER_ICU_INPUT_TOO_LARGE;

    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<CollatorHandle*>(handle);
    static constexpr UChar kEmpty = 0;
    const UChar* a_ptr = (a_len > 0) ? a : &kEmpty;
    const UChar* b_ptr = (b_len > 0) ? b : &kEmpty;
    *out_cmp = api->ucol_strcoll(h->coll, a_ptr, static_cast<int32_t>(a_len), b_ptr,
                                 static_cast<int32_t>(b_len));
    return FEATHER_ICU_OK;
  });
}

// ---------------------------------------------------------------------------
// NumberFormatter APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_numfmt_open(const char* locale,
                                           size_t locale_len,
                                           const uint16_t* skeleton,
                                           size_t skeleton_len,
                                           void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if ((skeleton_len > 0 && !skeleton) || skeleton_len > kMaxSkeletonUnits ||
        (skeleton_len > 0 && has_nul_u16(skeleton, skeleton_len))) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    static constexpr UChar kEmpty = 0;
    const UChar* skel_ptr = (skeleton_len > 0) ? skeleton : &kEmpty;
    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle fmt(
        api->unumf_openForSkeletonAndLocale(skel_ptr, static_cast<int32_t>(skeleton_len),
                                            icu_loc.c_str(), &ec),
        api->unumf_close);
    if (!fmt.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INVALID_ARGUMENT;
    }

    auto* h = new (std::nothrow) NumFmtHandle();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_numfmt_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<NumFmtHandle*>(handle);
  if (h->fmt) {
    if (const IcuApi* api = get_api()) {
      api->unumf_close(h->fmt);
    }
  }
  delete h;
}

extern "C" int32_t feather_icu_numfmt_format_double(void* handle,
                                                    double value,
                                                    FeatherIcuU16Buf* out_text,
                                                    FeatherIcuPartsBuf* out_parts) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_text) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_text = {};
    if (out_parts) *out_parts = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<NumFmtHandle*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle res(api->unumf_openResult(&ec), api->unumf_closeResult);
    if (!res.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_OUT_OF_MEMORY;
    }
    api->unumf_formatDouble(h->fmt, value, res.ptr, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    const UFormattedValue* fv = api->unumf_resultAsValue(res.ptr, &ec);
    if (u_failure(ec) || !fv) return map_icu_error(ec);
    return extract_formatted_value(api, fv, UFIELD_CATEGORY_NUMBER, out_text, out_parts);
  });
}

extern "C" int32_t feather_icu_numfmt_format_i64(void* handle,
                                                 int64_t value,
                                                 FeatherIcuU16Buf* out_text,
                                                 FeatherIcuPartsBuf* out_parts) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_text) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_text = {};
    if (out_parts) *out_parts = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<NumFmtHandle*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle res(api->unumf_openResult(&ec), api->unumf_closeResult);
    if (!res.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_OUT_OF_MEMORY;
    }
    api->unumf_formatInt(h->fmt, value, res.ptr, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    const UFormattedValue* fv = api->unumf_resultAsValue(res.ptr, &ec);
    if (u_failure(ec) || !fv) return map_icu_error(ec);
    return extract_formatted_value(api, fv, UFIELD_CATEGORY_NUMBER, out_text, out_parts);
  });
}

extern "C" int32_t feather_icu_numfmt_format_decimal(void* handle,
                                                     const char* decimal_str,
                                                     size_t decimal_len,
                                                     FeatherIcuU16Buf* out_text,
                                                     FeatherIcuPartsBuf* out_parts) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_text || !decimal_str || decimal_len == 0) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    if (decimal_len > kMaxSkeletonUnits || has_nul_u8(decimal_str, decimal_len)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_text = {};
    if (out_parts) *out_parts = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<NumFmtHandle*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle res(api->unumf_openResult(&ec), api->unumf_closeResult);
    if (!res.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_OUT_OF_MEMORY;
    }
    api->unumf_formatDecimal(h->fmt, decimal_str, static_cast<int32_t>(decimal_len), res.ptr, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    const UFormattedValue* fv = api->unumf_resultAsValue(res.ptr, &ec);
    if (u_failure(ec) || !fv) return map_icu_error(ec);
    return extract_formatted_value(api, fv, UFIELD_CATEGORY_NUMBER, out_text, out_parts);
  });
}

// ---------------------------------------------------------------------------
// PluralRules APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_plural_open(const char* locale,
                                           size_t locale_len,
                                           int32_t plural_type,
                                           void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if (plural_type != FEATHER_ICU_PLURAL_CARDINAL && plural_type != FEATHER_ICU_PLURAL_ORDINAL) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle rules(api->uplrules_openForType(icu_loc.c_str(), plural_type, &ec),
                       api->uplrules_close);
    if (!rules.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    auto* h = new (std::nothrow) PluralHandle();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->rules = rules.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_plural_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<PluralHandle*>(handle);
  if (h->rules) {
    if (const IcuApi* api = get_api()) {
      api->uplrules_close(h->rules);
    }
  }
  delete h;
}

extern "C" int32_t feather_icu_plural_select(void* handle,
                                             double value,
                                             FeatherIcuU16Buf* out_keyword) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_keyword) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_keyword = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<PluralHandle*>(handle);
    return call_icu_u16(
        [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
          return api->uplrules_select(h->rules, value, buf, cap, ec);
        },
        out_keyword);
  });
}

// ---------------------------------------------------------------------------
// ListFormatter APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_listfmt_open(const char* locale,
                                            size_t locale_len,
                                            int32_t list_type,
                                            int32_t width,
                                            void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if (list_type < FEATHER_ICU_LIST_CONJUNCTION || list_type > FEATHER_ICU_LIST_UNIT) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    if (width < FEATHER_ICU_LIST_WIDTH_LONG || width > FEATHER_ICU_LIST_WIDTH_NARROW) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle fmt(api->ulistfmt_openForType(icu_loc.c_str(), list_type, width, &ec),
                     api->ulistfmt_close);
    if (!fmt.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    auto* h = new (std::nothrow) ListFmtHandle();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_listfmt_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<ListFmtHandle*>(handle);
  if (h->fmt) {
    if (const IcuApi* api = get_api()) {
      api->ulistfmt_close(h->fmt);
    }
  }
  delete h;
}

extern "C" int32_t feather_icu_listfmt_format(void* handle,
                                              const uint16_t* const* items,
                                              const size_t* item_lens,
                                              size_t count,
                                              FeatherIcuU16Buf* out_text,
                                              FeatherIcuPartsBuf* out_parts) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_text) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_text = {};
    if (out_parts) *out_parts = {};
    if (count == 0) return FEATHER_ICU_OK;
    if (!items || !item_lens) return FEATHER_ICU_INVALID_ARGUMENT;
    if (count > kMaxListItems) return FEATHER_ICU_INPUT_TOO_LARGE;

    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    static constexpr UChar kEmpty = 0;
    std::vector<const UChar*> ptrs;
    std::vector<int32_t> lens;
    ptrs.reserve(count);
    lens.reserve(count);
    size_t total_units = 0;
    for (size_t i = 0; i < count; ++i) {
      if (item_lens[i] > kMaxInputUnits || total_units > kMaxInputUnits - item_lens[i]) {
        return FEATHER_ICU_INPUT_TOO_LARGE;
      }
      if (item_lens[i] > 0 && !items[i]) return FEATHER_ICU_INVALID_ARGUMENT;
      total_units += item_lens[i];
      ptrs.push_back(item_lens[i] > 0 ? items[i] : &kEmpty);
      lens.push_back(static_cast<int32_t>(item_lens[i]));
    }

    auto* h = static_cast<ListFmtHandle*>(handle);
    if (!out_parts) {
      return call_icu_u16(
          [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
            return api->ulistfmt_format(h->fmt, ptrs.data(), lens.data(),
                                        static_cast<int32_t>(count), buf, cap, ec);
          },
          out_text);
    }

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle res(api->ulistfmt_openResult(&ec), api->ulistfmt_closeResult);
    if (!res.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_OUT_OF_MEMORY;
    }
    api->ulistfmt_formatStringsToResult(h->fmt, ptrs.data(), lens.data(),
                                        static_cast<int32_t>(count), res.ptr, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    const UFormattedValue* fv = api->ulistfmt_resultAsValue(res.ptr, &ec);
    if (u_failure(ec) || !fv) return map_icu_error(ec);
    return extract_formatted_value(api, fv, UFIELD_CATEGORY_LIST, out_text, out_parts);
  });
}

// ---------------------------------------------------------------------------
// DateTimeFormatter APIs
// ---------------------------------------------------------------------------
namespace {

int32_t open_dtfmt_with_pattern(const IcuApi* api,
                                const std::string& icu_loc,
                                const std::vector<uint16_t>& canon_tz,
                                const uint16_t* pattern,
                                size_t pattern_len,
                                void** out_handle) {
  UErrorCode ec = U_ZERO_ERROR;
  ScopedHandle fmt(
      api->udat_open(UDAT_PATTERN, UDAT_PATTERN, icu_loc.c_str(), canon_tz.data(),
                     static_cast<int32_t>(canon_tz.size()), pattern,
                     static_cast<int32_t>(pattern_len), &ec),
      api->udat_close);
  if (!fmt.ptr || u_failure(ec)) {
    return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INVALID_ARGUMENT;
  }
  auto* h = new (std::nothrow) DateTimeFmtHandle();
  if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
  h->fmt = fmt.release();
  *out_handle = h;
  return FEATHER_ICU_OK;
}

}  // namespace

extern "C" int32_t feather_icu_dtfmt_open_skeleton(const char* locale,
                                                   size_t locale_len,
                                                   const uint16_t* tz_id,
                                                   size_t tz_id_len,
                                                   const uint16_t* skeleton,
                                                   size_t skeleton_len,
                                                   void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if (!skeleton || skeleton_len == 0 || skeleton_len > kMaxSkeletonUnits ||
        has_nul_u16(skeleton, skeleton_len)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    std::vector<uint16_t> canon_tz;
    st = canonicalize_tz_vec(api, tz_id, tz_id_len, true, canon_tz, nullptr);
    if (st != FEATHER_ICU_OK) return st;

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle dtpg(api->udatpg_open(icu_loc.c_str(), &ec), api->udatpg_close);
    if (!dtpg.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    std::vector<uint16_t> best_pattern;
    st = call_icu_u16_vec(
        [&](uint16_t* buf, int32_t cap, UErrorCode* call_ec) {
          return api->udatpg_getBestPattern(dtpg.ptr, skeleton, static_cast<int32_t>(skeleton_len),
                                            buf, cap, call_ec);
        },
        best_pattern);
    if (st != FEATHER_ICU_OK || best_pattern.empty()) {
      return st != FEATHER_ICU_OK ? st : FEATHER_ICU_INVALID_ARGUMENT;
    }

    return open_dtfmt_with_pattern(api, icu_loc, canon_tz, best_pattern.data(), best_pattern.size(),
                                   out_handle);
  });
}

extern "C" int32_t feather_icu_dtfmt_open_styles(const char* locale,
                                                 size_t locale_len,
                                                 const uint16_t* tz_id,
                                                 size_t tz_id_len,
                                                 int32_t date_style,
                                                 int32_t time_style,
                                                 void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if (date_style < FEATHER_ICU_DT_STYLE_NONE || date_style > FEATHER_ICU_DT_STYLE_SHORT ||
        time_style < FEATHER_ICU_DT_STYLE_NONE || time_style > FEATHER_ICU_DT_STYLE_SHORT ||
        (date_style == FEATHER_ICU_DT_STYLE_NONE && time_style == FEATHER_ICU_DT_STYLE_NONE)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    std::vector<uint16_t> canon_tz;
    st = canonicalize_tz_vec(api, tz_id, tz_id_len, true, canon_tz, nullptr);
    if (st != FEATHER_ICU_OK) return st;

    UErrorCode ec = U_ZERO_ERROR;
    // Note: udat_open takes (timeStyle, dateStyle) in that exact order!
    ScopedHandle fmt(
        api->udat_open(time_style, date_style, icu_loc.c_str(), canon_tz.data(),
                       static_cast<int32_t>(canon_tz.size()), nullptr, 0, &ec),
        api->udat_close);
    if (!fmt.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }
    auto* h = new (std::nothrow) DateTimeFmtHandle();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_dtfmt_open_pattern(const char* locale,
                                                  size_t locale_len,
                                                  const uint16_t* tz_id,
                                                  size_t tz_id_len,
                                                  const uint16_t* pattern,
                                                  size_t pattern_len,
                                                  void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if (!pattern || pattern_len == 0 || pattern_len > kMaxSkeletonUnits ||
        has_nul_u16(pattern, pattern_len)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    std::vector<uint16_t> canon_tz;
    st = canonicalize_tz_vec(api, tz_id, tz_id_len, true, canon_tz, nullptr);
    if (st != FEATHER_ICU_OK) return st;

    return open_dtfmt_with_pattern(api, icu_loc, canon_tz, pattern, pattern_len, out_handle);
  });
}

extern "C" void feather_icu_dtfmt_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<DateTimeFmtHandle*>(handle);
  if (h->fmt) {
    if (const IcuApi* api = get_api()) {
      api->udat_close(h->fmt);
    }
  }
  delete h;
}

extern "C" int32_t feather_icu_dtfmt_format(void* handle,
                                            double utc_ms,
                                            FeatherIcuU16Buf* out_text,
                                            FeatherIcuPartsBuf* out_parts) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_text || !std::isfinite(utc_ms)) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_text = {};
    if (out_parts) *out_parts = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<DateTimeFmtHandle*>(handle);
    std::lock_guard<std::mutex> lock(h->mu);

    if (!out_parts) {
      return call_icu_u16(
          [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
            return api->udat_format(h->fmt, utc_ms, buf, cap, nullptr, ec);
          },
          out_text);
    }

    UErrorCode iter_ec = U_ZERO_ERROR;
    ScopedHandle fpositer(api->ufieldpositer_open(&iter_ec), api->ufieldpositer_close);
    if (!fpositer.ptr || u_failure(iter_ec)) {
      return u_failure(iter_ec) ? map_icu_error(iter_ec) : FEATHER_ICU_OUT_OF_MEMORY;
    }

    FeatherIcuU16Buf text_buf = {};
    int32_t st = call_icu_u16(
        [&](uint16_t* buf, int32_t cap, UErrorCode* ec) {
          return api->udat_formatForFields(h->fmt, utc_ms, buf, cap, fpositer.ptr, ec);
        },
        &text_buf);
    if (st != FEATHER_ICU_OK) return st;

    std::vector<FeatherIcuFieldPart> parts;
    while (true) {
      int32_t start = 0;
      int32_t end = 0;
      int32_t field = api->ufieldpositer_next(fpositer.ptr, &start, &end);
      if (field < 0) break;
      if (parts.size() >= kMaxParts) {
        feather_icu_u16_free(&text_buf);
        return FEATHER_ICU_OUTPUT_TOO_LARGE;
      }
      parts.push_back(FeatherIcuFieldPart{UFIELD_CATEGORY_DATE, field, start, end});
    }

    FeatherIcuPartsBuf parts_buf = {};
    if (!parts.empty()) {
      const size_t bytes = parts.size() * sizeof(FeatherIcuFieldPart);
      auto* mem = static_cast<FeatherIcuFieldPart*>(std::malloc(bytes));
      if (!mem) {
        feather_icu_u16_free(&text_buf);
        return FEATHER_ICU_OUT_OF_MEMORY;
      }
      std::memcpy(mem, parts.data(), bytes);
      parts_buf.data = mem;
      parts_buf.len = parts.size();
    }

    *out_text = text_buf;
    *out_parts = parts_buf;
    return FEATHER_ICU_OK;
  });
}

// ---------------------------------------------------------------------------
// RelativeTimeFormatter APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_reltime_open(const char* locale,
                                            size_t locale_len,
                                            int32_t style,
                                            void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if (style < FEATHER_ICU_REL_STYLE_LONG || style > FEATHER_ICU_REL_STYLE_NARROW) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle fmt(
        api->ureldatefmt_open(icu_loc.c_str(), nullptr, style, UDISPCTX_CAPITALIZATION_NONE, &ec),
        api->ureldatefmt_close);
    if (!fmt.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    auto* h = new (std::nothrow) RelTimeHandle();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_reltime_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<RelTimeHandle*>(handle);
  if (h->fmt) {
    if (const IcuApi* api = get_api()) {
      api->ureldatefmt_close(h->fmt);
    }
  }
  delete h;
}

extern "C" int32_t feather_icu_reltime_format(void* handle,
                                              double value,
                                              int32_t unit,
                                              int32_t numeric_always,
                                              FeatherIcuU16Buf* out_text,
                                              FeatherIcuPartsBuf* out_parts) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_text || !std::isfinite(value)) return FEATHER_ICU_INVALID_ARGUMENT;
    if (unit < FEATHER_ICU_REL_UNIT_YEAR || unit > FEATHER_ICU_REL_UNIT_SECOND) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_text = {};
    if (out_parts) *out_parts = {};
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<RelTimeHandle*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle res(api->ureldatefmt_openResult(&ec), api->ureldatefmt_closeResult);
    if (!res.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_OUT_OF_MEMORY;
    }
    if (numeric_always) {
      api->ureldatefmt_formatNumericToResult(h->fmt, value, unit, res.ptr, &ec);
    } else {
      api->ureldatefmt_formatToResult(h->fmt, value, unit, res.ptr, &ec);
    }
    if (u_failure(ec)) return map_icu_error(ec);
    const UFormattedValue* fv = api->ureldatefmt_resultAsValue(res.ptr, &ec);
    if (u_failure(ec) || !fv) return map_icu_error(ec);
    // Do not constrain category so both RELATIVE_DATETIME and NUMBER sub-fields are visible.
    return extract_formatted_value(api, fv, 0, out_text, out_parts);
  });
}

// ---------------------------------------------------------------------------
// Segmenter (BreakIterator) APIs
// ---------------------------------------------------------------------------
extern "C" int32_t feather_icu_segmenter_open(const char* locale,
                                              size_t locale_len,
                                              int32_t granularity,
                                              void** out_handle) {
  return guard_ffi([&]() -> int32_t {
    if (!out_handle) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_handle = nullptr;
    if (granularity < FEATHER_ICU_GRAN_GRAPHEME || granularity > FEATHER_ICU_GRAN_SENTENCE) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    std::string icu_loc;
    int32_t st = bcp47_to_icu_locale(api, locale, locale_len, icu_loc);
    if (st != FEATHER_ICU_OK) return st;

    UErrorCode ec = U_ZERO_ERROR;
    ScopedHandle bi(api->ubrk_open(granularity, icu_loc.c_str(), nullptr, 0, &ec), api->ubrk_close);
    if (!bi.ptr || u_failure(ec)) {
      return u_failure(ec) ? map_icu_error(ec) : FEATHER_ICU_INTERNAL_ERROR;
    }

    auto* h = new (std::nothrow) SegmenterHandle();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->bi = bi.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_segmenter_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<SegmenterHandle*>(handle);
  if (h->bi) {
    if (const IcuApi* api = get_api()) {
      api->ubrk_close(h->bi);
    }
  }
  delete h;
}

extern "C" int32_t feather_icu_segmenter_segment(void* handle,
                                                 const uint16_t* text,
                                                 size_t text_len,
                                                 FeatherIcuSegmentBuf* out_segments) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_segments) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_segments = {};
    if (text_len == 0) return FEATHER_ICU_OK;
    if (!text) return FEATHER_ICU_INVALID_ARGUMENT;
    if (text_len > kMaxInputUnits) return FEATHER_ICU_INPUT_TOO_LARGE;

    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;

    auto* h = static_cast<SegmenterHandle*>(handle);
    std::lock_guard<std::mutex> lock(h->mu);

    UErrorCode ec = U_ZERO_ERROR;
    api->ubrk_setText(h->bi, text, static_cast<int32_t>(text_len), &ec);
    if (u_failure(ec)) return map_icu_error(ec);

    std::vector<FeatherIcuSegment> segs;
    int32_t prev = api->ubrk_first(h->bi);
    while (prev != UBRK_DONE) {
      int32_t next = api->ubrk_next(h->bi);
      if (next == UBRK_DONE) break;
      if (next > prev) {
        if (segs.size() >= kMaxSegments) {
          static constexpr UChar kEmpty = 0;
          UErrorCode clear_ec = U_ZERO_ERROR;
          api->ubrk_setText(h->bi, &kEmpty, 0, &clear_ec);
          return FEATHER_ICU_OUTPUT_TOO_LARGE;
        }
        int32_t status = api->ubrk_getRuleStatus(h->bi);
        segs.push_back(FeatherIcuSegment{prev, next, status});
      }
      prev = next;
    }

    // Detach borrowed text buffer before returning so the handle holds no dangling pointer.
    static constexpr UChar kEmpty = 0;
    UErrorCode clear_ec = U_ZERO_ERROR;
    api->ubrk_setText(h->bi, &kEmpty, 0, &clear_ec);

    if (segs.empty()) return FEATHER_ICU_OK;
    const size_t bytes = segs.size() * sizeof(FeatherIcuSegment);
    auto* mem = static_cast<FeatherIcuSegment*>(std::malloc(bytes));
    if (!mem) return FEATHER_ICU_OUT_OF_MEMORY;
    std::memcpy(mem, segs.data(), bytes);
    out_segments->data = mem;
    out_segments->len = segs.size();
    return FEATHER_ICU_OK;
  });
}

// ---- Temporal / time-zone transitions ----
namespace {

using TzTransitionFn = UBool (*)(const UCalendar*, int32_t, UDate*, UErrorCode*);
TzTransitionFn g_tz_transition = nullptr;
std::once_flag g_tz_transition_once;

TzTransitionFn get_tz_transition() {
  std::call_once(g_tz_transition_once, []() {
    const IcuApi* api = get_api();
    if (!api || !api->lib.is_open()) return;
    api->lib.load_sym("ucal_getTimeZoneTransitionDate", g_tz_transition);
  });
  return g_tz_transition;
}

constexpr int32_t UCAL_TZ_TRANSITION_NEXT = 0;
constexpr int32_t UCAL_TZ_TRANSITION_PREVIOUS = 2;

}  // namespace

extern "C" int32_t feather_icu_tz_transition(void* handle,
                                             double utc_ms,
                                             int32_t direction,
                                             int* out_found,
                                             double* out_ms) {
  return guard_ffi([&]() -> int32_t {
    if (!handle || !out_found || !out_ms || !std::isfinite(utc_ms)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_found = 0;
    *out_ms = 0.0;
    const IcuApi* api = get_api();
    if (!api) return FEATHER_ICU_UNAVAILABLE;
    TzTransitionFn transition = get_tz_transition();
    if (!transition) return FEATHER_ICU_UNAVAILABLE;

    auto* tz = static_cast<TimeZoneHandle*>(handle);
    std::lock_guard<std::mutex> lock(tz->mu);

    UErrorCode ec = U_ZERO_ERROR;
    api->ucal_setMillis(tz->cal, utc_ms, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    UDate when = 0.0;
    const int32_t type = direction == 0 ? UCAL_TZ_TRANSITION_NEXT : UCAL_TZ_TRANSITION_PREVIOUS;
    UBool found = transition(tz->cal, type, &when, &ec);
    if (u_failure(ec)) return map_icu_error(ec);
    if (found && std::isfinite(when)) {
      *out_found = 1;
      *out_ms = when;
    }
    return FEATHER_ICU_OK;
  });
}
