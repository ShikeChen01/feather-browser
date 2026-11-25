// C interface of the network layer. Everything here is blocking.
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Which step of a request failed; `error` then holds the Windows error code.
enum FeatherNetStage {
  FEATHER_NET_OK = 0,
  FEATHER_NET_URL = 1,
  FEATHER_NET_CONNECT = 2,
  FEATHER_NET_SEND = 3,
  FEATHER_NET_RESPONSE = 4,
  FEATHER_NET_BODY = 5,
  FEATHER_NET_TOO_LARGE = 6,
  FEATHER_NET_MEMORY = 7,
};

// Filled by feather_net_get. The three buffers belong to the response and
// are released by feather_net_response_free.
typedef struct FeatherNetResponse {
  uint32_t stage;   // FeatherNetStage
  uint32_t error;   // GetLastError() of the failing call, or 0
  uint32_t status;  // HTTP status code
  uint8_t* body;    // decompressed bytes
  size_t body_len;
  wchar_t* headers;  // status line and header lines separated by CRLF
  size_t headers_len;
  wchar_t* final_url;  // after redirects
  size_t final_url_len;
} FeatherNetResponse;

// One session holds the connection pool; make one and keep it.
void* feather_net_session_new(const wchar_t* user_agent);
void feather_net_session_free(void* session);

// GET `url` (http or https). Returns 1 when a response was read in full
// (whatever its status code) and 0 on failure, with `out->stage` set.
int feather_net_get(void* session, const wchar_t* url, size_t max_body, FeatherNetResponse* out);
void feather_net_response_free(FeatherNetResponse* response);

#ifdef __cplusplus
}
#endif
