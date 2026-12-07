// C ABI of the ECMA-402 extensions (intl_ext.cpp). Types and free
// functions are those of feather_icu.h.
#pragma once

#include <stddef.h>
#include <stdint.h>

#include "feather_icu.h"

#ifdef __cplusplus
extern "C" {
#endif

enum FeatherIcuKeywordKind {
  FEATHER_ICU_KW_CALENDAR = 0,
  FEATHER_ICU_KW_COLLATION = 1,
  FEATHER_ICU_KW_CURRENCY = 2,
  FEATHER_ICU_KW_ALL_NUMBERING_SYSTEMS = 3,
  FEATHER_ICU_KW_ALL_CURRENCIES = 4,
  FEATHER_ICU_KW_ALL_COLLATIONS = 5,
  FEATHER_ICU_KW_COUNTRY_TIME_ZONES = 6,
};

int32_t feather_icu_res_pairs(const char* bundle, size_t bundle_len, const char* path,
                              size_t path_len, FeatherIcuStringList* out);
int32_t feather_icu_locale_available(FeatherIcuStringList* out);
int32_t feather_icu_keyword_values(int32_t kind, const char* locale, size_t locale_len,
                                   int32_t commonly_used, FeatherIcuStringList* out);
int32_t feather_icu_numsys_default(const char* locale, size_t locale_len, FeatherIcuU8Buf* out_name,
                                   int32_t* out_algorithmic);
int32_t feather_icu_dtpg_best_pattern(const char* locale, size_t locale_len,
                                      const uint16_t* skeleton, size_t skeleton_len,
                                      int32_t options, FeatherIcuU16Buf* out);
int32_t feather_icu_dtpg_default_hour_cycle(const char* locale, size_t locale_len, int32_t* out);
int32_t feather_icu_dtpg_field_display_name(const char* locale, size_t locale_len, int32_t field,
                                            int32_t width, FeatherIcuU16Buf* out);
int32_t feather_icu_styles_pattern(const char* locale, size_t locale_len, int32_t date_style,
                                   int32_t time_style, FeatherIcuU16Buf* out);
int32_t feather_icu_dtfmt2_open(const char* locale, size_t locale_len, const uint16_t* tz,
                                size_t tz_len, const uint16_t* pattern, size_t pattern_len,
                                void** out_handle);
void feather_icu_dtfmt2_close(void* handle);
int32_t feather_icu_dtfmt2_calendar(void* handle, FeatherIcuU8Buf* out);
int32_t feather_icu_dtfmt2_format(void* handle, double utc_ms, FeatherIcuU16Buf* out_text,
                                  FeatherIcuPartsBuf* out_parts);
int32_t feather_icu_dtitv_open(const char* locale, size_t locale_len, const uint16_t* tz,
                               size_t tz_len, const uint16_t* skeleton, size_t skeleton_len,
                               void** out_handle);
void feather_icu_dtitv_close(void* handle);
int32_t feather_icu_dtitv_format(void* handle, double from_ms, double to_ms,
                                 FeatherIcuU16Buf* out_text, FeatherIcuPartsBuf* out_parts);
int32_t feather_icu_numrange_open(const char* locale, size_t locale_len, const uint16_t* skeleton,
                                  size_t skeleton_len, void** out_handle);
void feather_icu_numrange_close(void* handle);
int32_t feather_icu_numrange_format(void* handle, const char* first, size_t first_len,
                                    const char* second, size_t second_len,
                                    FeatherIcuU16Buf* out_text, FeatherIcuPartsBuf* out_parts);
int32_t feather_icu_plural2_open(const char* locale, size_t locale_len, int32_t type,
                                 const uint16_t* skeleton, size_t skeleton_len, void** out_handle);
void feather_icu_plural2_close(void* handle);
int32_t feather_icu_plural2_select(void* handle, const char* decimal, size_t decimal_len,
                                   FeatherIcuU16Buf* out);
int32_t feather_icu_plural2_select_formatted(void* handle, const char* decimal, size_t decimal_len,
                                             FeatherIcuU16Buf* out_keyword,
                                             FeatherIcuU16Buf* out_formatted);
int32_t feather_icu_plural2_keywords(void* handle, FeatherIcuStringList* out);
int32_t feather_icu_case_map(const char* locale, size_t locale_len, const uint16_t* text,
                             size_t text_len, int32_t upper, FeatherIcuU16Buf* out);
int32_t feather_icu_currency_digits(const uint16_t* code, size_t code_len, int32_t* out);
int32_t feather_icu_week_info(const char* locale, size_t locale_len, int32_t* out_first_day,
                              int32_t* out_minimal_days, int32_t* out_weekend_mask);
int32_t feather_icu_character_orientation(const char* locale, size_t locale_len, int32_t* out);

enum FeatherIcuCalendarKind {
  FEATHER_ICU_CAL_CHINESE = 0,
  FEATHER_ICU_CAL_DANGI = 1,
  FEATHER_ICU_CAL_ISLAMIC_UMALQURA = 2,
};

// Queries ICU's UCalendar for all months of one arithmetic year:
// `start_day` is epoch days since 1970-01-01 of month 1 day 1,
// `month_count` is 12 or 13, `leap_month` is 0 or 1..=12 (the month number
// repeated as MxxL, placed immediately after regular month `leap_month`),
// and bit `i` of `lengths_mask` is 1 iff ordinal month `i` (0-based) has 30 days
// (0 iff 29 days).
int32_t feather_icu_cal_year_info(int32_t kind, int32_t year, int64_t* out_start_day,
                                  uint8_t* out_month_count, uint8_t* out_leap_month,
                                  uint16_t* out_lengths_mask);

#ifdef __cplusplus
}
#endif
