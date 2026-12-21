// ECMA-402 extensions of the Feather icu.dll bridge: resource data (CLDR
// aliases), available locales and keyword values, pattern generation and
// hour cycles, date-time formatting with a proleptic Gregorian calendar,
// date and number ranges, plural rules over formatted numbers, locale case
// mapping, week data.
//
// Same rules as icu_bridge.cpp: icu.dll from System32 only (loaded once, its
// entry points resolved here), every exception caught at the boundary,
// every output bounded and owned by the caller through the free functions
// of feather_icu.h. Handles that ICU does not make thread-safe carry a mutex.

#include "feather_icu.h"
#include "feather_icu_intl.h"
#include "icu_dl.h"

#include <cmath>
#include <cstdlib>
#include <cstring>
#include <iterator>
#include <limits>
#include <mutex>
#include <new>
#include <string>
#include <vector>

namespace {

constexpr size_t kMaxUnits = 8u * 1024u * 1024u;
constexpr size_t kMaxLocale = 1024u;
constexpr size_t kMaxSkeleton = 4096u;
constexpr size_t kMaxItems = 65536u;
constexpr size_t kMaxParts = 1024u * 1024u;

using UChar = uint16_t;
using UBool = int8_t;
using UDate = double;
using UErrorCode = int32_t;

struct UEnumeration;
struct UResourceBundle;
struct UCalendar;
struct UDateFormat;
struct UDateTimePatternGenerator;
struct UDateIntervalFormat;
struct UFormattedDateInterval;
struct UFormattedValue;
struct UConstrainedFieldPosition;
struct UNumberRangeFormatter;
struct UFormattedNumberRange;
struct UNumberFormatter;
struct UFormattedNumber;
struct UPluralRules;
struct UNumberingSystem;

constexpr UErrorCode U_ZERO_ERROR = 0;
constexpr UErrorCode U_ILLEGAL_ARGUMENT_ERROR = 1;
constexpr UErrorCode U_MISSING_RESOURCE_ERROR = 2;
constexpr UErrorCode U_MEMORY_ALLOCATION_ERROR = 7;
constexpr UErrorCode U_BUFFER_OVERFLOW_ERROR = 15;
constexpr bool ok(UErrorCode ec) { return ec <= U_ZERO_ERROR; }

constexpr int32_t URES_STRING = 0;
constexpr int32_t URES_TABLE = 2;
constexpr int32_t URES_INT = 7;
constexpr int32_t URES_ARRAY = 8;
constexpr int32_t UDAT_PATTERN = -2;

struct Api {
  feather_icu_dl::IcuLibrary lib;
  bool loaded = false;
  UEnumeration* (*ucal_getKeywordValuesForLocale)(const char*, const char*, UBool,
                                                  UErrorCode*) = nullptr;
  UEnumeration* (*ucol_getKeywordValuesForLocale)(const char*, const char*, UBool,
                                                  UErrorCode*) = nullptr;
  UEnumeration* (*ucol_getKeywordValues)(const char*, UErrorCode*) = nullptr;
  UEnumeration* (*ucurr_getKeywordValuesForLocale)(const char*, const char*, UBool,
                                                   UErrorCode*) = nullptr;
  UEnumeration* (*ucurr_openISOCurrencies)(uint32_t, UErrorCode*) = nullptr;
  int32_t (*ucurr_getDefaultFractionDigits)(const UChar*, UErrorCode*) = nullptr;
  UEnumeration* (*unumsys_openAvailableNames)(UErrorCode*) = nullptr;
  UNumberingSystem* (*unumsys_open)(const char*, UErrorCode*) = nullptr;
  const char* (*unumsys_getName)(const UNumberingSystem*) = nullptr;
  UBool (*unumsys_isAlgorithmic)(const UNumberingSystem*) = nullptr;
  void (*unumsys_close)(UNumberingSystem*) = nullptr;
  const char* (*uenum_next)(UEnumeration*, int32_t*, UErrorCode*) = nullptr;
  const UChar* (*uenum_unext)(UEnumeration*, int32_t*, UErrorCode*) = nullptr;
  void (*uenum_close)(UEnumeration*) = nullptr;
  int32_t (*uloc_countAvailable)() = nullptr;
  const char* (*uloc_getAvailable)(int32_t) = nullptr;
  int32_t (*uloc_forLanguageTag)(const char*, char*, int32_t, int32_t*, UErrorCode*) = nullptr;
  int32_t (*uloc_toLanguageTag)(const char*, char*, int32_t, UBool, UErrorCode*) = nullptr;
  int32_t (*uloc_getCharacterOrientation)(const char*, UErrorCode*) = nullptr;
  UResourceBundle* (*ures_openDirect)(const char*, const char*, UErrorCode*) = nullptr;
  UResourceBundle* (*ures_getByKey)(const UResourceBundle*, const char*, UResourceBundle*,
                                    UErrorCode*) = nullptr;
  UResourceBundle* (*ures_getByIndex)(const UResourceBundle*, int32_t, UResourceBundle*,
                                      UErrorCode*) = nullptr;
  int32_t (*ures_getSize)(const UResourceBundle*) = nullptr;
  const char* (*ures_getKey)(const UResourceBundle*) = nullptr;
  int32_t (*ures_getType)(const UResourceBundle*) = nullptr;
  const UChar* (*ures_getString)(const UResourceBundle*, int32_t*, UErrorCode*) = nullptr;
  const UChar* (*ures_getStringByKey)(const UResourceBundle*, const char*, int32_t*,
                                      UErrorCode*) = nullptr;
  int32_t (*ures_getInt)(const UResourceBundle*, UErrorCode*) = nullptr;
  void (*ures_close)(UResourceBundle*) = nullptr;
  UDateTimePatternGenerator* (*udatpg_open)(const char*, UErrorCode*) = nullptr;
  void (*udatpg_close)(UDateTimePatternGenerator*) = nullptr;
  int32_t (*udatpg_getBestPatternWithOptions)(UDateTimePatternGenerator*, const UChar*, int32_t,
                                              int32_t, UChar*, int32_t, UErrorCode*) = nullptr;
  int32_t (*udatpg_getDefaultHourCycle)(const UDateTimePatternGenerator*, UErrorCode*) = nullptr;
  int32_t (*udatpg_getFieldDisplayName)(const UDateTimePatternGenerator*, int32_t, int32_t, UChar*,
                                        int32_t, UErrorCode*) = nullptr;
  UDateFormat* (*udat_open)(int32_t, int32_t, const char*, const UChar*, int32_t, const UChar*,
                            int32_t, UErrorCode*) = nullptr;
  void (*udat_close)(UDateFormat*) = nullptr;
  int32_t (*udat_toPattern)(const UDateFormat*, UBool, UChar*, int32_t, UErrorCode*) = nullptr;
  const UCalendar* (*udat_getCalendar)(const UDateFormat*) = nullptr;
  void (*udat_setCalendar)(UDateFormat*, const UCalendar*) = nullptr;
  int32_t (*udat_formatForFields)(const UDateFormat*, UDate, UChar*, int32_t, void*,
                                  UErrorCode*) = nullptr;
  void* (*ufieldpositer_open)(UErrorCode*) = nullptr;
  void (*ufieldpositer_close)(void*) = nullptr;
  int32_t (*ufieldpositer_next)(void*, int32_t*, int32_t*) = nullptr;
  UCalendar* (*ucal_open)(const UChar*, int32_t, const char*, int32_t, UErrorCode*) = nullptr;
  UCalendar* (*ucal_clone)(const UCalendar*, UErrorCode*) = nullptr;
  void (*ucal_close)(UCalendar*) = nullptr;
  void (*ucal_setMillis)(UCalendar*, UDate, UErrorCode*) = nullptr;
  int32_t (*ucal_get)(const UCalendar*, int32_t, UErrorCode*) = nullptr;
  void (*ucal_setGregorianChange)(UCalendar*, UDate, UErrorCode*) = nullptr;
  const char* (*ucal_getType)(const UCalendar*, UErrorCode*) = nullptr;
  int32_t (*ucal_getAttribute)(const UCalendar*, int32_t) = nullptr;
  int32_t (*ucal_getDayOfWeekType)(const UCalendar*, int32_t, UErrorCode*) = nullptr;
  UEnumeration* (*ucal_openCountryTimeZones)(const char*, UErrorCode*) = nullptr;
  UDateIntervalFormat* (*udtitvfmt_open)(const char*, const UChar*, int32_t, const UChar*, int32_t,
                                         UErrorCode*) = nullptr;
  void (*udtitvfmt_close)(UDateIntervalFormat*) = nullptr;
  UFormattedDateInterval* (*udtitvfmt_openResult)(UErrorCode*) = nullptr;
  void (*udtitvfmt_closeResult)(UFormattedDateInterval*) = nullptr;
  void (*udtitvfmt_formatToResult)(const UDateIntervalFormat*, UDate, UDate,
                                   UFormattedDateInterval*, UErrorCode*) = nullptr;
  const UFormattedValue* (*udtitvfmt_resultAsValue)(const UFormattedDateInterval*,
                                                    UErrorCode*) = nullptr;
  UNumberRangeFormatter* (*unumrf_openForSkeletonWithCollapseAndIdentityFallback)(
      const UChar*, int32_t, int32_t, int32_t, const char*, void*, UErrorCode*) = nullptr;
  void (*unumrf_close)(UNumberRangeFormatter*) = nullptr;
  UFormattedNumberRange* (*unumrf_openResult)(UErrorCode*) = nullptr;
  void (*unumrf_closeResult)(UFormattedNumberRange*) = nullptr;
  void (*unumrf_formatDecimalRange)(const UNumberRangeFormatter*, const char*, int32_t,
                                    const char*, int32_t, UFormattedNumberRange*,
                                    UErrorCode*) = nullptr;
  const UFormattedValue* (*unumrf_resultAsValue)(const UFormattedNumberRange*,
                                                 UErrorCode*) = nullptr;
  int32_t (*unumrf_resultGetIdentityResult)(const UFormattedNumberRange*, UErrorCode*) = nullptr;
  UNumberFormatter* (*unumf_openForSkeletonAndLocale)(const UChar*, int32_t, const char*,
                                                      UErrorCode*) = nullptr;
  void (*unumf_close)(UNumberFormatter*) = nullptr;
  UFormattedNumber* (*unumf_openResult)(UErrorCode*) = nullptr;
  void (*unumf_closeResult)(UFormattedNumber*) = nullptr;
  void (*unumf_formatDecimal)(const UNumberFormatter*, const char*, int32_t, UFormattedNumber*,
                              UErrorCode*) = nullptr;
  const UFormattedValue* (*unumf_resultAsValue)(const UFormattedNumber*, UErrorCode*) = nullptr;
  UPluralRules* (*uplrules_openForType)(const char*, int32_t, UErrorCode*) = nullptr;
  void (*uplrules_close)(UPluralRules*) = nullptr;
  int32_t (*uplrules_selectFormatted)(const UPluralRules*, const UFormattedNumber*, UChar*,
                                      int32_t, UErrorCode*) = nullptr;
  UEnumeration* (*uplrules_getKeywords)(const UPluralRules*, UErrorCode*) = nullptr;
  const UChar* (*ufmtval_getString)(const UFormattedValue*, int32_t*, UErrorCode*) = nullptr;
  UBool (*ufmtval_nextPosition)(const UFormattedValue*, UConstrainedFieldPosition*,
                                UErrorCode*) = nullptr;
  UConstrainedFieldPosition* (*ucfpos_open)(UErrorCode*) = nullptr;
  void (*ucfpos_close)(UConstrainedFieldPosition*) = nullptr;
  int32_t (*ucfpos_getCategory)(const UConstrainedFieldPosition*, UErrorCode*) = nullptr;
  int32_t (*ucfpos_getField)(const UConstrainedFieldPosition*, UErrorCode*) = nullptr;
  void (*ucfpos_getIndexes)(const UConstrainedFieldPosition*, int32_t*, int32_t*,
                            UErrorCode*) = nullptr;
  int32_t (*u_strToUpper)(UChar*, int32_t, const UChar*, int32_t, const char*,
                          UErrorCode*) = nullptr;
  int32_t (*u_strToLower)(UChar*, int32_t, const UChar*, int32_t, const char*,
                          UErrorCode*) = nullptr;
};

Api g_api;
std::once_flag g_once;

const Api* api() {
  std::call_once(g_once, []() {
    feather_icu_dl::IcuLibrary lib;
    if (!lib.open()) return;
    bool all = true;
#define S(name) all = lib.load_sym(#name, g_api.name) && all
    S(ucal_getKeywordValuesForLocale);
    S(ucol_getKeywordValuesForLocale);
    S(ucol_getKeywordValues);
    S(ucurr_getKeywordValuesForLocale);
    S(ucurr_openISOCurrencies);
    S(ucurr_getDefaultFractionDigits);
    S(unumsys_openAvailableNames);
    S(unumsys_open);
    S(unumsys_getName);
    S(unumsys_isAlgorithmic);
    S(unumsys_close);
    S(uenum_next);
    S(uenum_unext);
    S(uenum_close);
    S(uloc_countAvailable);
    S(uloc_getAvailable);
    S(uloc_forLanguageTag);
    S(uloc_toLanguageTag);
    S(uloc_getCharacterOrientation);
    S(ures_openDirect);
    S(ures_getByKey);
    S(ures_getByIndex);
    S(ures_getSize);
    S(ures_getKey);
    S(ures_getType);
    S(ures_getString);
    S(ures_getStringByKey);
    S(ures_getInt);
    S(ures_close);
    S(udatpg_open);
    S(udatpg_close);
    S(udatpg_getBestPatternWithOptions);
    S(udatpg_getDefaultHourCycle);
#ifdef _WIN32
    S(udatpg_getFieldDisplayName);
#else
    // Optional on older Unix ICU versions (< 71).
    lib.load_sym("udatpg_getFieldDisplayName", g_api.udatpg_getFieldDisplayName);
#endif
    S(udat_open);
    S(udat_close);
    S(udat_toPattern);
    S(udat_getCalendar);
    S(udat_setCalendar);
    S(udat_formatForFields);
    S(ufieldpositer_open);
    S(ufieldpositer_close);
    S(ufieldpositer_next);
    S(ucal_open);
    S(ucal_clone);
    S(ucal_close);
    S(ucal_setMillis);
    S(ucal_get);
    S(ucal_setGregorianChange);
    S(ucal_getType);
    S(ucal_getAttribute);
    S(ucal_getDayOfWeekType);
    S(ucal_openCountryTimeZones);
    S(udtitvfmt_open);
    S(udtitvfmt_close);
    S(udtitvfmt_openResult);
    S(udtitvfmt_closeResult);
    S(udtitvfmt_formatToResult);
    S(udtitvfmt_resultAsValue);
    S(unumrf_openForSkeletonWithCollapseAndIdentityFallback);
    S(unumrf_close);
    S(unumrf_openResult);
    S(unumrf_closeResult);
    S(unumrf_formatDecimalRange);
    S(unumrf_resultAsValue);
    S(unumrf_resultGetIdentityResult);
    S(unumf_openForSkeletonAndLocale);
    S(unumf_close);
    S(unumf_openResult);
    S(unumf_closeResult);
    S(unumf_formatDecimal);
    S(unumf_resultAsValue);
    S(uplrules_openForType);
    S(uplrules_close);
    S(uplrules_selectFormatted);
    S(uplrules_getKeywords);
    S(ufmtval_getString);
    S(ufmtval_nextPosition);
    S(ucfpos_open);
    S(ucfpos_close);
    S(ucfpos_getCategory);
    S(ucfpos_getField);
    S(ucfpos_getIndexes);
    S(u_strToUpper);
    S(u_strToLower);
#undef S
    if (!all) {
      lib.close();
      return;
    }
    g_api.lib = std::move(lib);
    g_api.loaded = true;
  });
  return g_api.loaded ? &g_api : nullptr;
}

template <typename T, typename C>
struct Scoped {
  T* p;
  C close;
  Scoped(T* ptr, C c) : p(ptr), close(c) {}
  Scoped(const Scoped&) = delete;
  Scoped& operator=(const Scoped&) = delete;
  ~Scoped() {
    if (p) close(p);
  }
  T* release() {
    T* t = p;
    p = nullptr;
    return t;
  }
};

int32_t map_error(UErrorCode ec) {
  switch (ec) {
    case U_ILLEGAL_ARGUMENT_ERROR:
      return FEATHER_ICU_INVALID_ARGUMENT;
    case U_MEMORY_ALLOCATION_ERROR:
      return FEATHER_ICU_OUT_OF_MEMORY;
    case U_BUFFER_OVERFLOW_ERROR:
      return FEATHER_ICU_OUTPUT_TOO_LARGE;
    case U_MISSING_RESOURCE_ERROR:
      return FEATHER_ICU_NOT_FOUND;
    default:
      return FEATHER_ICU_INTERNAL_ERROR;
  }
}

template <typename Fn>
int32_t guard(Fn&& fn) {
  try {
    return fn();
  } catch (const std::bad_alloc&) {
    return FEATHER_ICU_OUT_OF_MEMORY;
  } catch (...) {
    return FEATHER_ICU_INTERNAL_ERROR;
  }
}

int32_t copy_u16(const UChar* src, size_t len, FeatherIcuU16Buf* out) {
  *out = {};
  if (len == 0) return FEATHER_ICU_OK;
  if (!src) return FEATHER_ICU_INVALID_ARGUMENT;
  if (len > kMaxUnits) return FEATHER_ICU_OUTPUT_TOO_LARGE;
  auto* mem = static_cast<uint16_t*>(std::malloc(len * sizeof(uint16_t)));
  if (!mem) return FEATHER_ICU_OUT_OF_MEMORY;
  std::memcpy(mem, src, len * sizeof(uint16_t));
  out->data = mem;
  out->len = len;
  return FEATHER_ICU_OK;
}

int32_t copy_u8(const char* src, size_t len, FeatherIcuU8Buf* out) {
  *out = {};
  if (len == 0) return FEATHER_ICU_OK;
  if (!src) return FEATHER_ICU_INVALID_ARGUMENT;
  if (len > kMaxUnits) return FEATHER_ICU_OUTPUT_TOO_LARGE;
  auto* mem = static_cast<uint8_t*>(std::malloc(len));
  if (!mem) return FEATHER_ICU_OUT_OF_MEMORY;
  std::memcpy(mem, src, len);
  out->data = mem;
  out->len = len;
  return FEATHER_ICU_OK;
}

// Two-pass call of an ICU function that writes UTF-16.
template <typename Fn>
int32_t u16_call(Fn&& fn, std::vector<UChar>& dest) {
  dest.clear();
  UChar stack[256];
  UErrorCode ec = U_ZERO_ERROR;
  int32_t n = fn(stack, static_cast<int32_t>(std::size(stack)), &ec);
  if (ok(ec) && n >= 0 && static_cast<size_t>(n) <= std::size(stack)) {
    dest.assign(stack, stack + n);
    return FEATHER_ICU_OK;
  }
  if (ec != U_BUFFER_OVERFLOW_ERROR) return map_error(ec);
  if (n < 0 || static_cast<size_t>(n) > kMaxUnits) return FEATHER_ICU_OUTPUT_TOO_LARGE;
  dest.resize(static_cast<size_t>(n) + 1);
  ec = U_ZERO_ERROR;
  int32_t w = fn(dest.data(), static_cast<int32_t>(dest.size()), &ec);
  if (!ok(ec) || w < 0 || static_cast<size_t>(w) > dest.size()) {
    dest.clear();
    return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
  }
  dest.resize(static_cast<size_t>(w));
  return FEATHER_ICU_OK;
}

template <typename Fn>
int32_t cstr_call(Fn&& fn, std::string& dest) {
  dest.clear();
  char stack[256];
  UErrorCode ec = U_ZERO_ERROR;
  int32_t n = fn(stack, static_cast<int32_t>(std::size(stack)), &ec);
  if (ok(ec) && n >= 0 && static_cast<size_t>(n) <= std::size(stack)) {
    dest.assign(stack, static_cast<size_t>(n));
    return FEATHER_ICU_OK;
  }
  if (ec != U_BUFFER_OVERFLOW_ERROR) return map_error(ec);
  if (n < 0 || static_cast<size_t>(n) > kMaxUnits) return FEATHER_ICU_OUTPUT_TOO_LARGE;
  dest.resize(static_cast<size_t>(n) + 1);
  ec = U_ZERO_ERROR;
  int32_t w = fn(dest.data(), static_cast<int32_t>(dest.size()), &ec);
  if (!ok(ec) || w < 0 || static_cast<size_t>(w) > dest.size()) {
    dest.clear();
    return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
  }
  dest.resize(static_cast<size_t>(w));
  return FEATHER_ICU_OK;
}

// A BCP 47 tag (ASCII, whole) as an ICU locale id.
int32_t to_icu_locale(const Api* a, const char* tag, size_t len, std::string& out) {
  out.clear();
  if (!tag || len > kMaxLocale) return FEATHER_ICU_INVALID_LOCALE;
  if (len == 0) return FEATHER_ICU_OK;  // the root locale
  for (size_t i = 0; i < len; ++i) {
    auto b = static_cast<unsigned char>(tag[i]);
    if (b == 0 || b >= 0x80) return FEATHER_ICU_INVALID_LOCALE;
  }
  std::string t(tag, len);
  int32_t parsed = 0;
  int32_t st = cstr_call(
      [&](char* buf, int32_t cap, UErrorCode* ec) {
        parsed = 0;
        return a->uloc_forLanguageTag(t.c_str(), buf, cap, &parsed, ec);
      },
      out);
  if (st != FEATHER_ICU_OK || parsed < 0 || static_cast<size_t>(parsed) != len) {
    out.clear();
    return FEATHER_ICU_INVALID_LOCALE;
  }
  return FEATHER_ICU_OK;
}

// A growing list of UTF-16 strings, handed over as a FeatherIcuStringList.
struct List {
  std::vector<FeatherIcuU16Buf> items;
  ~List() {
    for (auto& i : items) std::free(i.data);
  }
  int32_t push(const UChar* s, size_t len) {
    if (items.size() >= kMaxItems) return FEATHER_ICU_OUTPUT_TOO_LARGE;
    FeatherIcuU16Buf b = {};
    int32_t st = copy_u16(s, len, &b);
    if (st != FEATHER_ICU_OK) return st;
    items.push_back(b);
    return FEATHER_ICU_OK;
  }
  int32_t push_ascii(const char* s) {
    if (!s) return push(nullptr, 0);
    std::vector<UChar> u;
    for (const char* p = s; *p; ++p) u.push_back(static_cast<UChar>(static_cast<unsigned char>(*p)));
    return push(u.data(), u.size());
  }
  int32_t hand_over(FeatherIcuStringList* out) {
    *out = {};
    if (items.empty()) return FEATHER_ICU_OK;
    auto* arr =
        static_cast<FeatherIcuU16Buf*>(std::malloc(items.size() * sizeof(FeatherIcuU16Buf)));
    if (!arr) return FEATHER_ICU_OUT_OF_MEMORY;
    std::memcpy(arr, items.data(), items.size() * sizeof(FeatherIcuU16Buf));
    out->items = arr;
    out->len = items.size();
    items.clear();
    return FEATHER_ICU_OK;
  }
};

int32_t list_from_enum(const Api* a, UEnumeration* en, bool unicode, FeatherIcuStringList* out) {
  Scoped<UEnumeration, void (*)(UEnumeration*)> guard_en(en, a->uenum_close);
  List list;
  while (true) {
    UErrorCode ec = U_ZERO_ERROR;
    int32_t len = 0;
    if (unicode) {
      const UChar* s = a->uenum_unext(en, &len, &ec);
      if (!ok(ec)) return map_error(ec);
      if (!s) break;
      int32_t st = list.push(s, len < 0 ? 0 : static_cast<size_t>(len));
      if (st != FEATHER_ICU_OK) return st;
    } else {
      const char* s = a->uenum_next(en, &len, &ec);
      if (!ok(ec)) return map_error(ec);
      if (!s) break;
      int32_t st = list.push_ascii(s);
      if (st != FEATHER_ICU_OK) return st;
    }
  }
  return list.hand_over(out);
}

// Text and every field position of a formatted value.
int32_t formatted_value(const Api* a, const UFormattedValue* fv, FeatherIcuU16Buf* out_text,
                        FeatherIcuPartsBuf* out_parts) {
  UErrorCode ec = U_ZERO_ERROR;
  int32_t len = 0;
  const UChar* text = a->ufmtval_getString(fv, &len, &ec);
  if (!ok(ec) || len < 0) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
  std::vector<FeatherIcuFieldPart> parts;
  if (out_parts) {
    Scoped<UConstrainedFieldPosition, void (*)(UConstrainedFieldPosition*)> pos(
        a->ucfpos_open(&ec), a->ucfpos_close);
    if (!pos.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_OUT_OF_MEMORY : map_error(ec);
    while (true) {
      ec = U_ZERO_ERROR;
      UBool more = a->ufmtval_nextPosition(fv, pos.p, &ec);
      if (!ok(ec)) return map_error(ec);
      if (!more) break;
      if (parts.size() >= kMaxParts) return FEATHER_ICU_OUTPUT_TOO_LARGE;
      int32_t s = 0, e = 0;
      int32_t cat = a->ucfpos_getCategory(pos.p, &ec);
      int32_t fld = a->ucfpos_getField(pos.p, &ec);
      a->ucfpos_getIndexes(pos.p, &s, &e, &ec);
      if (!ok(ec)) return map_error(ec);
      parts.push_back(FeatherIcuFieldPart{cat, fld, s, e});
    }
  }
  int32_t st = copy_u16(text, static_cast<size_t>(len), out_text);
  if (st != FEATHER_ICU_OK) return st;
  if (out_parts) {
    *out_parts = {};
    if (!parts.empty()) {
      auto* mem = static_cast<FeatherIcuFieldPart*>(
          std::malloc(parts.size() * sizeof(FeatherIcuFieldPart)));
      if (!mem) {
        feather_icu_u16_free(out_text);
        return FEATHER_ICU_OUT_OF_MEMORY;
      }
      std::memcpy(mem, parts.data(), parts.size() * sizeof(FeatherIcuFieldPart));
      out_parts->data = mem;
      out_parts->len = parts.size();
    }
  }
  return FEATHER_ICU_OK;
}

void ures_close_fn(UResourceBundle* r) {
  if (const Api* a = api()) a->ures_close(r);
}

// The string a resource item stands for: the string itself, an integer in
// decimal, or the "replacement" of an alias table.
int32_t res_item_value(const Api* a, const UResourceBundle* r, std::vector<UChar>& out) {
  out.clear();
  UErrorCode ec = U_ZERO_ERROR;
  int32_t type = a->ures_getType(r);
  if (type == URES_STRING) {
    int32_t len = 0;
    const UChar* s = a->ures_getString(r, &len, &ec);
    if (ok(ec) && s && len > 0) out.assign(s, s + len);
  } else if (type == URES_INT) {
    int32_t v = a->ures_getInt(r, &ec);
    std::string d = std::to_string(v);
    for (char c : d) out.push_back(static_cast<UChar>(c));
  } else if (type == URES_TABLE) {
    int32_t len = 0;
    const UChar* s = a->ures_getStringByKey(r, "replacement", &len, &ec);
    if (ok(ec) && s && len > 0) out.assign(s, s + len);
  } else if (type == URES_ARRAY) {
    // Strings of the array joined with spaces.
    int32_t n = a->ures_getSize(r);
    for (int32_t i = 0; i < n; ++i) {
      ec = U_ZERO_ERROR;
      Scoped<UResourceBundle, void (*)(UResourceBundle*)> item(a->ures_getByIndex(r, i, nullptr, &ec),
                                                               ures_close_fn);
      if (!item.p || !ok(ec)) continue;
      if (a->ures_getType(item.p) != URES_STRING) continue;
      int32_t len = 0;
      const UChar* s = a->ures_getString(item.p, &len, &ec);
      if (!ok(ec) || !s) continue;
      if (!out.empty()) out.push_back(' ');
      out.insert(out.end(), s, s + len);
    }
  }
  return FEATHER_ICU_OK;
}

struct DtFmt {
  std::mutex mu;
  UDateFormat* fmt = nullptr;
};

struct DtItv {
  std::mutex mu;
  UDateIntervalFormat* fmt = nullptr;
};

struct NumRange {
  UNumberRangeFormatter* fmt = nullptr;
};

struct Plural {
  UPluralRules* rules = nullptr;
  UNumberFormatter* fmt = nullptr;
};

// The proleptic Gregorian calendar ECMA-402 asks for: no Julian dates
// before 1582 (nothing for calendars that are not Gregorian).
void make_proleptic(const Api* a, UDateFormat* fmt) {
  const UCalendar* cal = a->udat_getCalendar(fmt);
  if (!cal) return;
  UErrorCode ec = U_ZERO_ERROR;
  const char* type = a->ucal_getType(cal, &ec);
  if (!ok(ec) || !type || std::strcmp(type, "gregorian") != 0) return;
  UCalendar* copy = a->ucal_clone(cal, &ec);
  if (!copy || !ok(ec)) return;
  a->ucal_setGregorianChange(copy, -std::numeric_limits<double>::infinity(), &ec);
  if (ok(ec)) a->udat_setCalendar(fmt, copy);
  a->ucal_close(copy);
}

}  // namespace

extern "C" int32_t feather_icu_res_pairs(const char* bundle, size_t bundle_len, const char* path,
                                         size_t path_len, FeatherIcuStringList* out) {
  return guard([&]() -> int32_t {
    if (!out || !bundle || !path || bundle_len > 64 || path_len > 256) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string b(bundle, bundle_len);
    std::string p(path, path_len);
    UErrorCode ec = U_ZERO_ERROR;
    UResourceBundle* cur = a->ures_openDirect(nullptr, b.c_str(), &ec);
    if (!cur || !ok(ec)) {
      if (cur) a->ures_close(cur);
      return FEATHER_ICU_NOT_FOUND;
    }
    Scoped<UResourceBundle, void (*)(UResourceBundle*)> root(cur, ures_close_fn);
    std::vector<UResourceBundle*> chain;
    struct ChainGuard {
      std::vector<UResourceBundle*>& c;
      ~ChainGuard() {
        for (auto* r : c) ures_close_fn(r);
      }
    } chain_guard{chain};
    size_t start = 0;
    const UResourceBundle* at = cur;
    while (start < p.size()) {
      size_t slash = p.find('/', start);
      std::string key = p.substr(start, slash == std::string::npos ? std::string::npos : slash - start);
      start = slash == std::string::npos ? p.size() : slash + 1;
      if (key.empty()) continue;
      ec = U_ZERO_ERROR;
      UResourceBundle* next = a->ures_getByKey(at, key.c_str(), nullptr, &ec);
      if (!next || !ok(ec)) {
        if (next) a->ures_close(next);
        return FEATHER_ICU_NOT_FOUND;
      }
      chain.push_back(next);
      at = next;
    }
    List list;
    int32_t type = a->ures_getType(at);
    std::vector<UChar> value;
    if (type == URES_TABLE || type == URES_ARRAY) {
      int32_t n = a->ures_getSize(at);
      for (int32_t i = 0; i < n; ++i) {
        ec = U_ZERO_ERROR;
        Scoped<UResourceBundle, void (*)(UResourceBundle*)> item(
            a->ures_getByIndex(at, i, nullptr, &ec), ures_close_fn);
        if (!item.p || !ok(ec)) continue;
        const char* key = a->ures_getKey(item.p);
        int32_t st;
        if (key) {
          st = list.push_ascii(key);
        } else {
          st = list.push_ascii(std::to_string(i).c_str());
        }
        if (st != FEATHER_ICU_OK) return st;
        res_item_value(a, item.p, value);
        st = list.push(value.data(), value.size());
        if (st != FEATHER_ICU_OK) return st;
      }
    } else {
      res_item_value(a, at, value);
      int32_t st = list.push(value.data(), value.size());
      if (st != FEATHER_ICU_OK) return st;
    }
    return list.hand_over(out);
  });
}

extern "C" int32_t feather_icu_locale_available(FeatherIcuStringList* out) {
  return guard([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    List list;
    int32_t n = a->uloc_countAvailable();
    for (int32_t i = 0; i < n; ++i) {
      const char* id = a->uloc_getAvailable(i);
      if (!id) continue;
      std::string tag;
      int32_t st = cstr_call(
          [&](char* buf, int32_t cap, UErrorCode* ec) {
            return a->uloc_toLanguageTag(id, buf, cap, 1, ec);
          },
          tag);
      if (st != FEATHER_ICU_OK || tag.empty()) continue;
      st = list.push_ascii(tag.c_str());
      if (st != FEATHER_ICU_OK) return st;
    }
    return list.hand_over(out);
  });
}

extern "C" int32_t feather_icu_keyword_values(int32_t kind, const char* locale, size_t locale_len,
                                              int32_t commonly_used, FeatherIcuStringList* out) {
  return guard([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    UEnumeration* en = nullptr;
    bool unicode = false;
    UBool common = commonly_used ? 1 : 0;
    switch (kind) {
      case FEATHER_ICU_KW_CALENDAR:
        en = a->ucal_getKeywordValuesForLocale("calendar", loc.c_str(), common, &ec);
        break;
      case FEATHER_ICU_KW_COLLATION:
        en = a->ucol_getKeywordValuesForLocale("collation", loc.c_str(), common, &ec);
        break;
      case FEATHER_ICU_KW_CURRENCY:
        en = a->ucurr_getKeywordValuesForLocale("currency", loc.c_str(), common, &ec);
        break;
      case FEATHER_ICU_KW_ALL_NUMBERING_SYSTEMS:
        en = a->unumsys_openAvailableNames(&ec);
        break;
      case FEATHER_ICU_KW_ALL_CURRENCIES:
        // UCURR_ALL: historic codes too (DisplayNames knows them).
        en = a->ucurr_openISOCurrencies(0x7fffffffu, &ec);
        break;
      case FEATHER_ICU_KW_ALL_COLLATIONS:
        en = a->ucol_getKeywordValues("collation", &ec);
        break;
      case FEATHER_ICU_KW_COUNTRY_TIME_ZONES: {
        // `locale` is a region code here.
        std::string region(locale ? locale : "", locale ? locale_len : 0);
        en = a->ucal_openCountryTimeZones(region.c_str(), &ec);
        unicode = true;
        break;
      }
      default:
        return FEATHER_ICU_INVALID_ARGUMENT;
    }
    if (!en || !ok(ec)) {
      if (en) a->uenum_close(en);
      return ok(ec) ? FEATHER_ICU_NOT_FOUND : map_error(ec);
    }
    return list_from_enum(a, en, unicode, out);
  });
}

extern "C" int32_t feather_icu_numsys_default(const char* locale, size_t locale_len,
                                              FeatherIcuU8Buf* out_name, int32_t* out_algorithmic) {
  return guard([&]() -> int32_t {
    if (!out_name || !out_algorithmic) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_name = {};
    *out_algorithmic = 0;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UNumberingSystem, void (*)(UNumberingSystem*)> ns(a->unumsys_open(loc.c_str(), &ec),
                                                             a->unumsys_close);
    if (!ns.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_NOT_FOUND : map_error(ec);
    const char* name = a->unumsys_getName(ns.p);
    if (!name) return FEATHER_ICU_NOT_FOUND;
    *out_algorithmic = a->unumsys_isAlgorithmic(ns.p) ? 1 : 0;
    return copy_u8(name, std::strlen(name), out_name);
  });
}

extern "C" int32_t feather_icu_dtpg_best_pattern(const char* locale, size_t locale_len,
                                                 const uint16_t* skeleton, size_t skeleton_len,
                                                 int32_t options, FeatherIcuU16Buf* out) {
  return guard([&]() -> int32_t {
    if (!out || !skeleton || skeleton_len == 0 || skeleton_len > kMaxSkeleton) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UDateTimePatternGenerator, void (*)(UDateTimePatternGenerator*)> pg(
        a->udatpg_open(loc.c_str(), &ec), a->udatpg_close);
    if (!pg.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    std::vector<UChar> pattern;
    st = u16_call(
        [&](UChar* buf, int32_t cap, UErrorCode* e) {
          return a->udatpg_getBestPatternWithOptions(
              pg.p, skeleton, static_cast<int32_t>(skeleton_len), options, buf, cap, e);
        },
        pattern);
    if (st != FEATHER_ICU_OK) return st;
    return copy_u16(pattern.data(), pattern.size(), out);
  });
}

extern "C" int32_t feather_icu_dtpg_default_hour_cycle(const char* locale, size_t locale_len,
                                                       int32_t* out) {
  return guard([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = -1;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UDateTimePatternGenerator, void (*)(UDateTimePatternGenerator*)> pg(
        a->udatpg_open(loc.c_str(), &ec), a->udatpg_close);
    if (!pg.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    int32_t hc = a->udatpg_getDefaultHourCycle(pg.p, &ec);
    if (!ok(ec)) return map_error(ec);
    *out = hc;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_dtpg_field_display_name(const char* locale, size_t locale_len,
                                                       int32_t field, int32_t width,
                                                       FeatherIcuU16Buf* out) {
  return guard([&]() -> int32_t {
    if (!out || field < 0 || field > 15 || width < 0 || width > 2) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out = {};
    const Api* a = api();
    if (!a || !a->udatpg_getFieldDisplayName) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UDateTimePatternGenerator, void (*)(UDateTimePatternGenerator*)> pg(
        a->udatpg_open(loc.c_str(), &ec), a->udatpg_close);
    if (!pg.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    std::vector<UChar> name;
    st = u16_call(
        [&](UChar* buf, int32_t cap, UErrorCode* e) {
          return a->udatpg_getFieldDisplayName(pg.p, field, width, buf, cap, e);
        },
        name);
    if (st != FEATHER_ICU_OK) return st;
    return copy_u16(name.data(), name.size(), out);
  });
}

extern "C" int32_t feather_icu_styles_pattern(const char* locale, size_t locale_len,
                                              int32_t date_style, int32_t time_style,
                                              FeatherIcuU16Buf* out) {
  return guard([&]() -> int32_t {
    if (!out || date_style < -1 || date_style > 3 || time_style < -1 || time_style > 3 ||
        (date_style == -1 && time_style == -1)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    static const UChar kUtc[] = {'U', 'T', 'C'};
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UDateFormat, void (*)(UDateFormat*)> fmt(
        a->udat_open(time_style, date_style, loc.c_str(), kUtc, 3, nullptr, 0, &ec), a->udat_close);
    if (!fmt.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    std::vector<UChar> pattern;
    st = u16_call(
        [&](UChar* buf, int32_t cap, UErrorCode* e) {
          return a->udat_toPattern(fmt.p, 0, buf, cap, e);
        },
        pattern);
    if (st != FEATHER_ICU_OK) return st;
    return copy_u16(pattern.data(), pattern.size(), out);
  });
}

extern "C" int32_t feather_icu_dtfmt2_open(const char* locale, size_t locale_len,
                                           const uint16_t* tz, size_t tz_len,
                                           const uint16_t* pattern, size_t pattern_len,
                                           void** out_handle) {
  return guard([&]() -> int32_t {
    if (!out_handle || !pattern || pattern_len == 0 || pattern_len > kMaxSkeleton || !tz ||
        tz_len == 0 || tz_len > 256) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_handle = nullptr;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UDateFormat, void (*)(UDateFormat*)> fmt(
        a->udat_open(UDAT_PATTERN, UDAT_PATTERN, loc.c_str(), tz, static_cast<int32_t>(tz_len),
                     pattern, static_cast<int32_t>(pattern_len), &ec),
        a->udat_close);
    if (!fmt.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INVALID_ARGUMENT : map_error(ec);
    make_proleptic(a, fmt.p);
    auto* h = new (std::nothrow) DtFmt();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_dtfmt2_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<DtFmt*>(handle);
  if (h->fmt) {
    if (const Api* a = api()) a->udat_close(h->fmt);
  }
  delete h;
}

extern "C" int32_t feather_icu_dtfmt2_calendar(void* handle, FeatherIcuU8Buf* out) {
  return guard([&]() -> int32_t {
    if (!handle || !out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    auto* h = static_cast<DtFmt*>(handle);
    std::lock_guard<std::mutex> lock(h->mu);
    const UCalendar* cal = a->udat_getCalendar(h->fmt);
    if (!cal) return FEATHER_ICU_INTERNAL_ERROR;
    UErrorCode ec = U_ZERO_ERROR;
    const char* type = a->ucal_getType(cal, &ec);
    if (!ok(ec) || !type) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    return copy_u8(type, std::strlen(type), out);
  });
}

extern "C" int32_t feather_icu_dtfmt2_format(void* handle, double utc_ms,
                                             FeatherIcuU16Buf* out_text,
                                             FeatherIcuPartsBuf* out_parts) {
  return guard([&]() -> int32_t {
    if (!handle || !out_text || !out_parts || !std::isfinite(utc_ms)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_text = {};
    *out_parts = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    auto* h = static_cast<DtFmt*>(handle);
    std::lock_guard<std::mutex> lock(h->mu);
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<void, void (*)(void*)> iter(a->ufieldpositer_open(&ec), a->ufieldpositer_close);
    if (!iter.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_OUT_OF_MEMORY : map_error(ec);
    std::vector<UChar> text;
    int32_t st = u16_call(
        [&](UChar* buf, int32_t cap, UErrorCode* e) {
          return a->udat_formatForFields(h->fmt, utc_ms, buf, cap, iter.p, e);
        },
        text);
    if (st != FEATHER_ICU_OK) return st;
    std::vector<FeatherIcuFieldPart> parts;
    while (true) {
      int32_t s = 0, e = 0;
      int32_t field = a->ufieldpositer_next(iter.p, &s, &e);
      if (field < 0) break;
      if (parts.size() >= kMaxParts) return FEATHER_ICU_OUTPUT_TOO_LARGE;
      parts.push_back(FeatherIcuFieldPart{1, field, s, e});
    }
    st = copy_u16(text.data(), text.size(), out_text);
    if (st != FEATHER_ICU_OK) return st;
    if (!parts.empty()) {
      auto* mem = static_cast<FeatherIcuFieldPart*>(
          std::malloc(parts.size() * sizeof(FeatherIcuFieldPart)));
      if (!mem) {
        feather_icu_u16_free(out_text);
        return FEATHER_ICU_OUT_OF_MEMORY;
      }
      std::memcpy(mem, parts.data(), parts.size() * sizeof(FeatherIcuFieldPart));
      out_parts->data = mem;
      out_parts->len = parts.size();
    }
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_dtitv_open(const char* locale, size_t locale_len,
                                          const uint16_t* tz, size_t tz_len,
                                          const uint16_t* skeleton, size_t skeleton_len,
                                          void** out_handle) {
  return guard([&]() -> int32_t {
    if (!out_handle || !skeleton || skeleton_len == 0 || skeleton_len > kMaxSkeleton || !tz ||
        tz_len == 0 || tz_len > 256) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_handle = nullptr;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UDateIntervalFormat, void (*)(UDateIntervalFormat*)> fmt(
        a->udtitvfmt_open(loc.c_str(), skeleton, static_cast<int32_t>(skeleton_len), tz,
                          static_cast<int32_t>(tz_len), &ec),
        a->udtitvfmt_close);
    if (!fmt.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INVALID_ARGUMENT : map_error(ec);
    auto* h = new (std::nothrow) DtItv();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_dtitv_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<DtItv*>(handle);
  if (h->fmt) {
    if (const Api* a = api()) a->udtitvfmt_close(h->fmt);
  }
  delete h;
}

extern "C" int32_t feather_icu_dtitv_format(void* handle, double from_ms, double to_ms,
                                            FeatherIcuU16Buf* out_text,
                                            FeatherIcuPartsBuf* out_parts) {
  return guard([&]() -> int32_t {
    if (!handle || !out_text || !out_parts || !std::isfinite(from_ms) || !std::isfinite(to_ms)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_text = {};
    *out_parts = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    auto* h = static_cast<DtItv*>(handle);
    std::lock_guard<std::mutex> lock(h->mu);
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UFormattedDateInterval, void (*)(UFormattedDateInterval*)> res(
        a->udtitvfmt_openResult(&ec), a->udtitvfmt_closeResult);
    if (!res.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_OUT_OF_MEMORY : map_error(ec);
    a->udtitvfmt_formatToResult(h->fmt, from_ms, to_ms, res.p, &ec);
    if (!ok(ec)) return map_error(ec);
    const UFormattedValue* fv = a->udtitvfmt_resultAsValue(res.p, &ec);
    if (!fv || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    return formatted_value(a, fv, out_text, out_parts);
  });
}

extern "C" int32_t feather_icu_numrange_open(const char* locale, size_t locale_len,
                                             const uint16_t* skeleton, size_t skeleton_len,
                                             void** out_handle) {
  return guard([&]() -> int32_t {
    if (!out_handle || skeleton_len > kMaxSkeleton || (skeleton_len > 0 && !skeleton)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_handle = nullptr;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    static const UChar kEmpty = 0;
    UErrorCode ec = U_ZERO_ERROR;
    // UNUM_RANGE_COLLAPSE_AUTO, UNUM_IDENTITY_FALLBACK_APPROXIMATELY
    Scoped<UNumberRangeFormatter, void (*)(UNumberRangeFormatter*)> fmt(
        a->unumrf_openForSkeletonWithCollapseAndIdentityFallback(
            skeleton_len ? skeleton : &kEmpty, static_cast<int32_t>(skeleton_len), 0, 2,
            loc.c_str(), nullptr, &ec),
        a->unumrf_close);
    if (!fmt.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INVALID_ARGUMENT : map_error(ec);
    auto* h = new (std::nothrow) NumRange();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_numrange_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<NumRange*>(handle);
  if (h->fmt) {
    if (const Api* a = api()) a->unumrf_close(h->fmt);
  }
  delete h;
}

extern "C" int32_t feather_icu_numrange_format(void* handle, const char* first, size_t first_len,
                                               const char* second, size_t second_len,
                                               FeatherIcuU16Buf* out_text,
                                               FeatherIcuPartsBuf* out_parts) {
  return guard([&]() -> int32_t {
    if (!handle || !first || !second || !out_text || !out_parts || first_len > 4096 ||
        second_len > 4096) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_text = {};
    *out_parts = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    auto* h = static_cast<NumRange*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UFormattedNumberRange, void (*)(UFormattedNumberRange*)> res(a->unumrf_openResult(&ec),
                                                                        a->unumrf_closeResult);
    if (!res.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_OUT_OF_MEMORY : map_error(ec);
    a->unumrf_formatDecimalRange(h->fmt, first, static_cast<int32_t>(first_len), second,
                                 static_cast<int32_t>(second_len), res.p, &ec);
    if (!ok(ec)) return map_error(ec);
    const UFormattedValue* fv = a->unumrf_resultAsValue(res.p, &ec);
    if (!fv || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    return formatted_value(a, fv, out_text, out_parts);
  });
}

extern "C" int32_t feather_icu_plural2_open(const char* locale, size_t locale_len, int32_t type,
                                            const uint16_t* skeleton, size_t skeleton_len,
                                            void** out_handle) {
  return guard([&]() -> int32_t {
    if (!out_handle || skeleton_len > kMaxSkeleton || (skeleton_len > 0 && !skeleton) ||
        (type != 0 && type != 1)) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_handle = nullptr;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UPluralRules, void (*)(UPluralRules*)> rules(
        a->uplrules_openForType(loc.c_str(), type, &ec), a->uplrules_close);
    if (!rules.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    static const UChar kEmpty = 0;
    Scoped<UNumberFormatter, void (*)(UNumberFormatter*)> fmt(
        a->unumf_openForSkeletonAndLocale(skeleton_len ? skeleton : &kEmpty,
                                          static_cast<int32_t>(skeleton_len), loc.c_str(), &ec),
        a->unumf_close);
    if (!fmt.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INVALID_ARGUMENT : map_error(ec);
    auto* h = new (std::nothrow) Plural();
    if (!h) return FEATHER_ICU_OUT_OF_MEMORY;
    h->rules = rules.release();
    h->fmt = fmt.release();
    *out_handle = h;
    return FEATHER_ICU_OK;
  });
}

extern "C" void feather_icu_plural2_close(void* handle) {
  if (!handle) return;
  auto* h = static_cast<Plural*>(handle);
  if (const Api* a = api()) {
    if (h->rules) a->uplrules_close(h->rules);
    if (h->fmt) a->unumf_close(h->fmt);
  }
  delete h;
}

extern "C" int32_t feather_icu_plural2_select(void* handle, const char* decimal,
                                              size_t decimal_len, FeatherIcuU16Buf* out) {
  return guard([&]() -> int32_t {
    if (!handle || !decimal || decimal_len == 0 || decimal_len > 4096 || !out) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    auto* h = static_cast<Plural*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UFormattedNumber, void (*)(UFormattedNumber*)> res(a->unumf_openResult(&ec),
                                                              a->unumf_closeResult);
    if (!res.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_OUT_OF_MEMORY : map_error(ec);
    a->unumf_formatDecimal(h->fmt, decimal, static_cast<int32_t>(decimal_len), res.p, &ec);
    if (!ok(ec)) return map_error(ec);
    std::vector<UChar> keyword;
    int32_t st = u16_call(
        [&](UChar* buf, int32_t cap, UErrorCode* e) {
          return a->uplrules_selectFormatted(h->rules, res.p, buf, cap, e);
        },
        keyword);
    if (st != FEATHER_ICU_OK) return st;
    return copy_u16(keyword.data(), keyword.size(), out);
  });
}

extern "C" int32_t feather_icu_plural2_select_formatted(void* handle, const char* decimal,
                                                        size_t decimal_len,
                                                        FeatherIcuU16Buf* out_keyword,
                                                        FeatherIcuU16Buf* out_formatted) {
  return guard([&]() -> int32_t {
    if (!handle || !decimal || decimal_len == 0 || decimal_len > 4096 || !out_keyword ||
        !out_formatted) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out_keyword = {};
    *out_formatted = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    auto* h = static_cast<Plural*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UFormattedNumber, void (*)(UFormattedNumber*)> res(a->unumf_openResult(&ec),
                                                              a->unumf_closeResult);
    if (!res.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_OUT_OF_MEMORY : map_error(ec);
    a->unumf_formatDecimal(h->fmt, decimal, static_cast<int32_t>(decimal_len), res.p, &ec);
    if (!ok(ec)) return map_error(ec);
    std::vector<UChar> keyword;
    int32_t st = u16_call(
        [&](UChar* buf, int32_t cap, UErrorCode* e) {
          return a->uplrules_selectFormatted(h->rules, res.p, buf, cap, e);
        },
        keyword);
    if (st != FEATHER_ICU_OK) return st;
    const UFormattedValue* fv = a->unumf_resultAsValue(res.p, &ec);
    if (!fv || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    int32_t fmt_len = 0;
    const UChar* fmt_str = a->ufmtval_getString(fv, &fmt_len, &ec);
    if (!ok(ec) || fmt_len < 0) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    st = copy_u16(keyword.data(), keyword.size(), out_keyword);
    if (st != FEATHER_ICU_OK) return st;
    st = copy_u16(fmt_str, static_cast<size_t>(fmt_len), out_formatted);
    if (st != FEATHER_ICU_OK) {
      feather_icu_u16_free(out_keyword);
      return st;
    }
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_plural2_keywords(void* handle, FeatherIcuStringList* out) {
  return guard([&]() -> int32_t {
    if (!handle || !out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = {};
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    auto* h = static_cast<Plural*>(handle);
    UErrorCode ec = U_ZERO_ERROR;
    UEnumeration* en = a->uplrules_getKeywords(h->rules, &ec);
    if (!en || !ok(ec)) {
      if (en) a->uenum_close(en);
      return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    }
    return list_from_enum(a, en, false, out);
  });
}

extern "C" int32_t feather_icu_case_map(const char* locale, size_t locale_len,
                                        const uint16_t* text, size_t text_len, int32_t upper,
                                        FeatherIcuU16Buf* out) {
  return guard([&]() -> int32_t {
    if (!out || (text_len > 0 && !text) || text_len > kMaxUnits || locale_len > kMaxLocale) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    *out = {};
    if (text_len == 0) return FEATHER_ICU_OK;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    std::vector<UChar> mapped;
    st = u16_call(
        [&](UChar* buf, int32_t cap, UErrorCode* e) {
          return upper ? a->u_strToUpper(buf, cap, text, static_cast<int32_t>(text_len),
                                         loc.c_str(), e)
                       : a->u_strToLower(buf, cap, text, static_cast<int32_t>(text_len),
                                         loc.c_str(), e);
        },
        mapped);
    if (st != FEATHER_ICU_OK) return st;
    return copy_u16(mapped.data(), mapped.size(), out);
  });
}

extern "C" int32_t feather_icu_currency_digits(const uint16_t* code, size_t code_len,
                                               int32_t* out) {
  return guard([&]() -> int32_t {
    if (!code || code_len != 3 || !out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = 2;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    UChar c[4] = {code[0], code[1], code[2], 0};
    UErrorCode ec = U_ZERO_ERROR;
    int32_t d = a->ucurr_getDefaultFractionDigits(c, &ec);
    if (!ok(ec)) return map_error(ec);
    *out = d;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_week_info(const char* locale, size_t locale_len,
                                         int32_t* out_first_day, int32_t* out_minimal_days,
                                         int32_t* out_weekend_mask) {
  return guard([&]() -> int32_t {
    if (!out_first_day || !out_minimal_days || !out_weekend_mask) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    static const UChar kUtc[] = {'U', 'T', 'C'};
    UErrorCode ec = U_ZERO_ERROR;
    Scoped<UCalendar, void (*)(UCalendar*)> cal(a->ucal_open(kUtc, 3, loc.c_str(), 1, &ec),
                                                a->ucal_close);
    if (!cal.p || !ok(ec)) return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
    *out_first_day = a->ucal_getAttribute(cal.p, 1);
    *out_minimal_days = a->ucal_getAttribute(cal.p, 2);
    int32_t mask = 0;
    for (int32_t day = 1; day <= 7; ++day) {
      ec = U_ZERO_ERROR;
      int32_t t = a->ucal_getDayOfWeekType(cal.p, day, &ec);
      // UCAL_WEEKEND, UCAL_WEEKEND_ONSET, UCAL_WEEKEND_CEASE
      if (ok(ec) && (t == 1 || t == 2 || t == 3)) mask |= 1 << day;
    }
    *out_weekend_mask = mask;
    return FEATHER_ICU_OK;
  });
}

extern "C" int32_t feather_icu_character_orientation(const char* locale, size_t locale_len,
                                                     int32_t* out) {
  return guard([&]() -> int32_t {
    if (!out) return FEATHER_ICU_INVALID_ARGUMENT;
    *out = 0;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;
    std::string loc;
    int32_t st = to_icu_locale(a, locale, locale_len, loc);
    if (st != FEATHER_ICU_OK) return st;
    UErrorCode ec = U_ZERO_ERROR;
    int32_t o = a->uloc_getCharacterOrientation(loc.c_str(), &ec);
    if (!ok(ec)) return map_error(ec);
    *out = o;
    return FEATHER_ICU_OK;
  });
}

namespace {

int64_t floor_div64(int64_t a, int64_t b) {
  int64_t q = a / b;
  int64_t r = a % b;
  if (r != 0 && (r < 0) != (b < 0)) --q;
  return q;
}

int64_t iso_epoch_days(int64_t y, int64_t m, int64_t d) {
  int64_t yy = (m <= 2) ? (y - 1) : y;
  int64_t era = floor_div64(yy, 400);
  int64_t yoe = yy - era * 400;
  int64_t mp = (m + 9) % 12;
  int64_t doy = (153 * mp + 2) / 5;
  int64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
  return era * 146097 + doe - 719468 + (d - 1);
}

struct CachedCal {
  std::mutex mu;
  UCalendar* cal = nullptr;
};

CachedCal g_cals[3];

}  // namespace

extern "C" int32_t feather_icu_cal_year_info(int32_t kind, int32_t year, int64_t* out_start_day,
                                             uint8_t* out_month_count, uint8_t* out_leap_month,
                                             uint16_t* out_lengths_mask) {
  return guard([&]() -> int32_t {
    if (kind < 0 || kind > 2 || !out_start_day || !out_month_count || !out_leap_month ||
        !out_lengths_mask) {
      return FEATHER_ICU_INVALID_ARGUMENT;
    }
    if (year < -300000 || year > 300000) return FEATHER_ICU_INVALID_ARGUMENT;
    *out_start_day = 0;
    *out_month_count = 0;
    *out_leap_month = 0;
    *out_lengths_mask = 0;
    const Api* a = api();
    if (!a) return FEATHER_ICU_UNAVAILABLE;

    constexpr int32_t UCAL_MONTH = 2;
    constexpr int32_t UCAL_DATE = 5;
    constexpr int32_t UCAL_EXTENDED_YEAR = 19;
    constexpr int32_t UCAL_IS_LEAP_MONTH = 22;
    static const UChar kUtc[] = {'U', 'T', 'C'};
    static const char* const kLocs[3] = {
        "en_US@calendar=chinese",
        "en_US@calendar=dangi",
        "en_US@calendar=islamic-umalqura",
    };

    CachedCal& slot = g_cals[kind];
    std::lock_guard<std::mutex> lock(slot.mu);
    UErrorCode ec = U_ZERO_ERROR;
    if (!slot.cal) {
      // UCAL_DEFAULT (0) honors the @calendar= keyword.
      slot.cal = a->ucal_open(kUtc, 3, kLocs[kind], 0, &ec);
      if (!slot.cal || !ok(ec)) {
        if (slot.cal) {
          a->ucal_close(slot.cal);
          slot.cal = nullptr;
        }
        return ok(ec) ? FEATHER_ICU_INTERNAL_ERROR : map_error(ec);
      }
    }

    auto set_day = [&](int64_t day) -> bool {
      ec = U_ZERO_ERROR;
      a->ucal_setMillis(slot.cal, static_cast<double>(day) * 86400000.0 + 43200000.0, &ec);
      return ok(ec);
    };
    auto get_f = [&](int32_t field, int32_t& val) -> bool {
      ec = U_ZERO_ERROR;
      val = a->ucal_get(slot.cal, field, &ec);
      return ok(ec);
    };

    int32_t target_ey = year;
    int64_t ed = 0;
    if (kind == FEATHER_ICU_CAL_CHINESE || kind == FEATHER_ICU_CAL_DANGI) {
      // ICU <= 73 reports extended year as ISO year + epoch offset (2637/2333),
      // while ICU 74+ reports the ISO related year directly. Sampling mid-year
      // (June 15, always inside the lunar year for `year`) yields the exact
      // UCAL_EXTENDED_YEAR representation for any ICU version.
      if (!set_day(iso_epoch_days(year, 6, 15))) return map_error(ec);
      if (!get_f(UCAL_EXTENDED_YEAR, target_ey)) return map_error(ec);
      ed = iso_epoch_days(year, 2, 1);
    } else {
      constexpr int64_t kIslamicCivilEpoch = -492148;  // 622-07-19
      ed = kIslamicCivilEpoch + static_cast<int64_t>(year - 1) * 354 +
           floor_div64(3 + 11 * static_cast<int64_t>(year), 30);
    }

    if (!set_day(ed)) return map_error(ec);
    int32_t da = 1;
    if (!get_f(UCAL_DATE, da)) return map_error(ec);
    ed -= static_cast<int64_t>(da - 1);

    bool found = false;
    for (int iter = 0; iter < 48; ++iter) {
      if (!set_day(ed)) return map_error(ec);
      int32_t ey = 0, mo = 0, lm = 0;
      if (!get_f(UCAL_EXTENDED_YEAR, ey) || !get_f(UCAL_MONTH, mo)) return map_error(ec);
      if (kind != FEATHER_ICU_CAL_ISLAMIC_UMALQURA) {
        if (!get_f(UCAL_IS_LEAP_MONTH, lm)) return map_error(ec);
      }
      if (ey < target_ey) {
        ed += 29;
        if (!set_day(ed)) return map_error(ec);
        if (!get_f(UCAL_DATE, da)) return map_error(ec);
        if (da == 30) ed += 1;
      } else if (ey > target_ey || mo > 0 || lm > 0) {
        ed -= 1;
        if (!set_day(ed)) return map_error(ec);
        if (!get_f(UCAL_DATE, da)) return map_error(ec);
        ed -= static_cast<int64_t>(da - 1);
      } else {
        found = true;
        break;
      }
    }
    if (!found) return FEATHER_ICU_INTERNAL_ERROR;

    int64_t cur = ed;
    uint8_t mc = 0;
    uint8_t leap_month = 0;
    uint16_t mask = 0;
    for (int step = 0; step < 14; ++step) {
      if (!set_day(cur)) return map_error(ec);
      int32_t ey = 0, mo = 0, lm = 0;
      if (!get_f(UCAL_EXTENDED_YEAR, ey) || !get_f(UCAL_MONTH, mo)) return map_error(ec);
      if (ey != target_ey) break;
      if (kind != FEATHER_ICU_CAL_ISLAMIC_UMALQURA) {
        if (!get_f(UCAL_IS_LEAP_MONTH, lm)) return map_error(ec);
        if (lm != 0) leap_month = static_cast<uint8_t>(mo + 1);
      }
      if (!set_day(cur + 29)) return map_error(ec);
      if (!get_f(UCAL_DATE, da)) return map_error(ec);
      int64_t len = (da == 30) ? 30 : 29;
      if (len == 30) mask |= static_cast<uint16_t>(1u << mc);
      cur += len;
      ++mc;
    }
    if (mc != 12 && mc != 13) return FEATHER_ICU_INTERNAL_ERROR;

    *out_start_day = ed;
    *out_month_count = mc;
    *out_leap_month = leap_month;
    *out_lengths_mask = mask;
    return FEATHER_ICU_OK;
  });
}
