// C ABI for the Feather Windows System32 icu.dll bridge.
// All functions are exception-safe, bounds-checked, and return FeatherIcuStatus.
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum FeatherIcuStatus {
  FEATHER_ICU_OK = 0,
  FEATHER_ICU_UNAVAILABLE = 1,
  FEATHER_ICU_INVALID_ARGUMENT = 2,
  FEATHER_ICU_INVALID_LOCALE = 3,
  FEATHER_ICU_INVALID_TIMEZONE = 4,
  FEATHER_ICU_INPUT_TOO_LARGE = 5,
  FEATHER_ICU_OUTPUT_TOO_LARGE = 6,
  FEATHER_ICU_OUT_OF_MEMORY = 7,
  FEATHER_ICU_INTERNAL_ERROR = 8,
  FEATHER_ICU_NOT_FOUND = 9,
} FeatherIcuStatus;

typedef struct FeatherIcuU16Buf {
  uint16_t* data;
  size_t len;
} FeatherIcuU16Buf;

typedef struct FeatherIcuU8Buf {
  uint8_t* data;
  size_t len;
} FeatherIcuU8Buf;

typedef struct FeatherIcuFieldPart {
  int32_t category;
  int32_t field;
  int32_t start;
  int32_t end;
} FeatherIcuFieldPart;

typedef struct FeatherIcuPartsBuf {
  FeatherIcuFieldPart* data;
  size_t len;
} FeatherIcuPartsBuf;

typedef struct FeatherIcuSegment {
  int32_t start;
  int32_t end;
  int32_t rule_status;
} FeatherIcuSegment;

typedef struct FeatherIcuSegmentBuf {
  FeatherIcuSegment* data;
  size_t len;
} FeatherIcuSegmentBuf;

typedef struct FeatherIcuStringList {
  FeatherIcuU16Buf* items;
  size_t len;
} FeatherIcuStringList;

// Display name kind codes.
enum FeatherIcuDisplayKind {
  FEATHER_ICU_DISPLAY_LANGUAGE = 0,
  FEATHER_ICU_DISPLAY_REGION = 1,
  FEATHER_ICU_DISPLAY_SCRIPT = 2,
  FEATHER_ICU_DISPLAY_CURRENCY = 3,
  FEATHER_ICU_DISPLAY_CALENDAR = 4,
  FEATHER_ICU_DISPLAY_LOCALE = 5,
  FEATHER_ICU_DISPLAY_KEY_VALUE = 6,
};

// Display name style codes.
enum FeatherIcuDisplayStyle {
  FEATHER_ICU_DISPLAY_STYLE_LONG = 0,
  FEATHER_ICU_DISPLAY_STYLE_SHORT = 1,
  FEATHER_ICU_DISPLAY_STYLE_NARROW = 2,
};

// Display name fallback codes.
enum FeatherIcuDisplayFallback {
  FEATHER_ICU_DISPLAY_FALLBACK_CODE = 0,
  FEATHER_ICU_DISPLAY_FALLBACK_NONE = 1,
};

// Language display codes.
enum FeatherIcuLanguageDisplay {
  FEATHER_ICU_LANG_DISPLAY_DIALECT = 0,
  FEATHER_ICU_LANG_DISPLAY_STANDARD = 1,
};

// Collator option codes.
enum FeatherIcuCollatorUsage {
  FEATHER_ICU_COLL_USAGE_SORT = 0,
  FEATHER_ICU_COLL_USAGE_SEARCH = 1,
};

enum FeatherIcuCollatorSensitivity {
  FEATHER_ICU_COLL_SENS_BASE = 0,
  FEATHER_ICU_COLL_SENS_ACCENT = 1,
  FEATHER_ICU_COLL_SENS_CASE = 2,
  FEATHER_ICU_COLL_SENS_VARIANT = 3,
};

enum FeatherIcuCollatorCaseFirst {
  FEATHER_ICU_COLL_CASE_FALSE = 0,
  FEATHER_ICU_COLL_CASE_UPPER = 1,
  FEATHER_ICU_COLL_CASE_LOWER = 2,
};

// Plural type codes.
enum FeatherIcuPluralType {
  FEATHER_ICU_PLURAL_CARDINAL = 0,
  FEATHER_ICU_PLURAL_ORDINAL = 1,
};

// List format codes.
enum FeatherIcuListType {
  FEATHER_ICU_LIST_CONJUNCTION = 0,
  FEATHER_ICU_LIST_DISJUNCTION = 1,
  FEATHER_ICU_LIST_UNIT = 2,
};

enum FeatherIcuListWidth {
  FEATHER_ICU_LIST_WIDTH_LONG = 0,
  FEATHER_ICU_LIST_WIDTH_SHORT = 1,
  FEATHER_ICU_LIST_WIDTH_NARROW = 2,
};

// DateTime style codes.
enum FeatherIcuDateTimeStyle {
  FEATHER_ICU_DT_STYLE_NONE = -1,
  FEATHER_ICU_DT_STYLE_FULL = 0,
  FEATHER_ICU_DT_STYLE_LONG = 1,
  FEATHER_ICU_DT_STYLE_MEDIUM = 2,
  FEATHER_ICU_DT_STYLE_SHORT = 3,
};

// Relative time codes.
enum FeatherIcuRelTimeStyle {
  FEATHER_ICU_REL_STYLE_LONG = 0,
  FEATHER_ICU_REL_STYLE_SHORT = 1,
  FEATHER_ICU_REL_STYLE_NARROW = 2,
};

enum FeatherIcuRelTimeUnit {
  FEATHER_ICU_REL_UNIT_YEAR = 0,
  FEATHER_ICU_REL_UNIT_QUARTER = 1,
  FEATHER_ICU_REL_UNIT_MONTH = 2,
  FEATHER_ICU_REL_UNIT_WEEK = 3,
  FEATHER_ICU_REL_UNIT_DAY = 4,
  FEATHER_ICU_REL_UNIT_HOUR = 5,
  FEATHER_ICU_REL_UNIT_MINUTE = 6,
  FEATHER_ICU_REL_UNIT_SECOND = 7,
};

// Segmenter granularity codes.
enum FeatherIcuGranularity {
  FEATHER_ICU_GRAN_GRAPHEME = 0,
  FEATHER_ICU_GRAN_WORD = 1,
  FEATHER_ICU_GRAN_LINE = 2,
  FEATHER_ICU_GRAN_SENTENCE = 3,
};

// Buffer deallocation.
void feather_icu_u16_free(FeatherIcuU16Buf* buf);
void feather_icu_u8_free(FeatherIcuU8Buf* buf);
void feather_icu_parts_free(FeatherIcuPartsBuf* buf);
void feather_icu_segments_free(FeatherIcuSegmentBuf* buf);
void feather_icu_string_list_free(FeatherIcuStringList* list);

// Availability and runtime versions.
int feather_icu_is_available(void);
int32_t feather_icu_version(FeatherIcuU8Buf* out);
int32_t feather_icu_tzdata_version(FeatherIcuU8Buf* out);

// TimeZone APIs (all in-process, zero child processes).
int32_t feather_icu_tz_local_id(FeatherIcuU16Buf* out);
int32_t feather_icu_tz_canonical_id(const uint16_t* id,
                                    size_t len,
                                    int* out_is_system,
                                    FeatherIcuU16Buf* out);
int32_t feather_icu_tz_available(int canonical_only, FeatherIcuStringList* out);
int32_t feather_icu_tz_open(const uint16_t* id,
                            size_t len,
                            void** out_handle,
                            FeatherIcuU16Buf* out_canonical_id);
void feather_icu_tz_close(void* handle);
int32_t feather_icu_tz_offset_for_utc(void* handle,
                                      double utc_ms,
                                      int32_t* out_raw_ms,
                                      int32_t* out_dst_ms);
int32_t feather_icu_tz_offset_for_local(void* handle,
                                        double local_ms,
                                        int32_t* out_raw_ms,
                                        int32_t* out_dst_ms);
int32_t feather_icu_tz_in_daylight(void* handle, double utc_ms, int* out_in_dst);
int32_t feather_icu_tz_display_name(void* handle,
                                    double utc_ms,
                                    const char* locale,
                                    size_t locale_len,
                                    int short_style,
                                    FeatherIcuU16Buf* out);

// Locale & DisplayNames APIs.
int32_t feather_icu_locale_default(FeatherIcuU8Buf* out);
int32_t feather_icu_locale_canonicalize(const char* tag, size_t len, FeatherIcuU8Buf* out);
int32_t feather_icu_locale_maximize(const char* tag, size_t len, FeatherIcuU8Buf* out);
int32_t feather_icu_locale_minimize(const char* tag, size_t len, FeatherIcuU8Buf* out);
int32_t feather_icu_display_name(const char* locale,
                                 size_t locale_len,
                                 int32_t kind,
                                 int32_t style,
                                 int32_t fallback,
                                 int32_t lang_display,
                                 const char* key,
                                 size_t key_len,
                                 const char* code,
                                 size_t code_len,
                                 FeatherIcuU16Buf* out);

// Collator APIs.
int32_t feather_icu_collator_open(const char* locale,
                                  size_t locale_len,
                                  int32_t usage,
                                  int32_t sensitivity,
                                  int32_t ignore_punctuation,
                                  int32_t numeric,
                                  int32_t case_first,
                                  void** out_handle);
void feather_icu_collator_close(void* handle);
int32_t feather_icu_collator_compare_utf8(void* handle,
                                          const char* a,
                                          size_t a_len,
                                          const char* b,
                                          size_t b_len,
                                          int32_t* out_cmp);
int32_t feather_icu_collator_compare_utf16(void* handle,
                                           const uint16_t* a,
                                           size_t a_len,
                                           const uint16_t* b,
                                           size_t b_len,
                                           int32_t* out_cmp);

// NumberFormatter APIs.
int32_t feather_icu_numfmt_open(const char* locale,
                                size_t locale_len,
                                const uint16_t* skeleton,
                                size_t skeleton_len,
                                void** out_handle);
void feather_icu_numfmt_close(void* handle);
int32_t feather_icu_numfmt_format_double(void* handle,
                                         double value,
                                         FeatherIcuU16Buf* out_text,
                                         FeatherIcuPartsBuf* out_parts);
int32_t feather_icu_numfmt_format_i64(void* handle,
                                      int64_t value,
                                      FeatherIcuU16Buf* out_text,
                                      FeatherIcuPartsBuf* out_parts);
int32_t feather_icu_numfmt_format_decimal(void* handle,
                                          const char* decimal_str,
                                          size_t decimal_len,
                                          FeatherIcuU16Buf* out_text,
                                          FeatherIcuPartsBuf* out_parts);

// PluralRules APIs.
int32_t feather_icu_plural_open(const char* locale,
                                size_t locale_len,
                                int32_t plural_type,
                                void** out_handle);
void feather_icu_plural_close(void* handle);
int32_t feather_icu_plural_select(void* handle, double value, FeatherIcuU16Buf* out_keyword);

// ListFormatter APIs.
int32_t feather_icu_listfmt_open(const char* locale,
                                 size_t locale_len,
                                 int32_t list_type,
                                 int32_t width,
                                 void** out_handle);
void feather_icu_listfmt_close(void* handle);
int32_t feather_icu_listfmt_format(void* handle,
                                   const uint16_t* const* items,
                                   const size_t* item_lens,
                                   size_t count,
                                   FeatherIcuU16Buf* out_text,
                                   FeatherIcuPartsBuf* out_parts);

// DateTimeFormatter APIs.
int32_t feather_icu_dtfmt_open_skeleton(const char* locale,
                                        size_t locale_len,
                                        const uint16_t* tz_id,
                                        size_t tz_id_len,
                                        const uint16_t* skeleton,
                                        size_t skeleton_len,
                                        void** out_handle);
int32_t feather_icu_dtfmt_open_styles(const char* locale,
                                      size_t locale_len,
                                      const uint16_t* tz_id,
                                      size_t tz_id_len,
                                      int32_t date_style,
                                      int32_t time_style,
                                      void** out_handle);
int32_t feather_icu_dtfmt_open_pattern(const char* locale,
                                       size_t locale_len,
                                       const uint16_t* tz_id,
                                       size_t tz_id_len,
                                       const uint16_t* pattern,
                                       size_t pattern_len,
                                       void** out_handle);
void feather_icu_dtfmt_close(void* handle);
int32_t feather_icu_dtfmt_format(void* handle,
                                 double utc_ms,
                                 FeatherIcuU16Buf* out_text,
                                 FeatherIcuPartsBuf* out_parts);

// RelativeTimeFormatter APIs.
int32_t feather_icu_reltime_open(const char* locale,
                                 size_t locale_len,
                                 int32_t style,
                                 void** out_handle);
void feather_icu_reltime_close(void* handle);
int32_t feather_icu_reltime_format(void* handle,
                                   double value,
                                   int32_t unit,
                                   int32_t numeric_always,
                                   FeatherIcuU16Buf* out_text,
                                   FeatherIcuPartsBuf* out_parts);

// Segmenter APIs.
int32_t feather_icu_segmenter_open(const char* locale,
                                   size_t locale_len,
                                   int32_t granularity,
                                   void** out_handle);
void feather_icu_segmenter_close(void* handle);
int32_t feather_icu_segmenter_segment(void* handle,
                                      const uint16_t* text,
                                      size_t text_len,
                                      FeatherIcuSegmentBuf* out_segments);

// ---- Temporal / time-zone transitions ----
// The first UTC offset transition strictly after (direction 0) or strictly
// before (direction 1) `utc_ms`. `*out_found` is 0 when there is none.
int32_t feather_icu_tz_transition(void* handle,
                                  double utc_ms,
                                  int32_t direction,
                                  int* out_found,
                                  double* out_ms);

#ifdef __cplusplus
}
#endif
