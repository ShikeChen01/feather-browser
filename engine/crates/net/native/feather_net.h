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
  FEATHER_NET_REQUEST = 8,
  FEATHER_NET_CANCELED = 9,
};

// Callback invoked for each chunk of decompressed response body bytes.
// Return FEATHER_NET_OK (0) to continue, or a non-zero FeatherNetStage
// (such as FEATHER_NET_TOO_LARGE or FEATHER_NET_MEMORY) to abort reading.
typedef int (*FeatherNetBodySink)(void* ctx, const uint8_t* data, size_t len);

// Input to feather_net_send. All pointers are borrowed for the duration of the call.
typedef struct FeatherNetRequest {
  const wchar_t* method;         // NUL-terminated HTTP method token (e.g. L"GET", L"POST")
  const wchar_t* url;            // NUL-terminated http:// or https:// URL
  const wchar_t* headers;        // optional CRLF-delimited header lines (may be NULL)
  size_t headers_len;            // length of `headers` in wchar_t units (excluding NUL)
  const uint8_t* body;           // optional request body bytes (may be NULL when body_len == 0)
  size_t body_len;               // length of `body` in bytes
  size_t max_body;               // maximum response body bytes accepted
  FeatherNetBodySink body_sink;  // callback receiving response body chunks
  void* body_sink_ctx;           // opaque context pointer passed to `body_sink`
  uint32_t follow_redirects;     // 1: WinHTTP follows 3xx itself; 0: a 3xx is the response
} FeatherNetRequest;

// Filled by feather_net_send. The header and URL buffers belong to the response
// and are released by feather_net_response_free. The response body is streamed
// directly into `FeatherNetRequest::body_sink`.
typedef struct FeatherNetResponse {
  uint32_t stage;      // FeatherNetStage
  uint32_t error;      // GetLastError() of the failing call, or 0
  uint32_t status;     // HTTP status code
  wchar_t* headers;    // status line and header lines separated by CRLF
  size_t headers_len;
  wchar_t* final_url;  // after any redirects WinHTTP followed
  size_t final_url_len;
} FeatherNetResponse;

// One session holds the connection pool; make one and keep it.
void* feather_net_session_new(const wchar_t* user_agent);
void feather_net_session_free(void* session);

// Reference-counted thread-safe cancellation token shared across one or more
// in-flight requests or streams. All functions tolerate NULL safely.
void* feather_net_cancel_new(void);
void feather_net_cancel_retain(void* cancel);
void feather_net_cancel_release(void* cancel);
void feather_net_cancel_trigger(void* cancel);
int feather_net_cancel_is_canceled(void* cancel);

// Sends `request` over http or https. Returns 1 when a response was read in full
// (whatever its status code) and 0 on failure, with `out->stage` set.
int feather_net_send(void* session, const FeatherNetRequest* request, FeatherNetResponse* out);
// Same as `feather_net_send`, aborted cleanly if `cancel` (may be NULL) triggers.
int feather_net_send_cancellable(void* session, const FeatherNetRequest* request, void* cancel,
                                 FeatherNetResponse* out);
void feather_net_response_free(FeatherNetResponse* response);

// Opens a streaming HTTP response and returns as soon as status and headers
// arrive (before reading the response body). `request->body_sink` is ignored.
// On success returns an opaque stream handle and populates `out` (caller must
// release `out` with `feather_net_response_free` and the stream with
// `feather_net_stream_free`). On failure returns NULL with `out->stage` and
// `out->error` populated.
void* feather_net_stream_open(void* session, const FeatherNetRequest* request, void* cancel,
                              FeatherNetResponse* out);
// Reads the next available chunk of up to `cap` decompressed bytes into `buf`.
// Returns 1 on success (`*out_read == 0` at EOF or when `cap == 0`) and 0 on
// error (`*out_stage` and `*out_error` set).
int feather_net_stream_read(void* stream, uint8_t* buf, size_t cap, size_t* out_read,
                            uint32_t* out_stage, uint32_t* out_error);
void feather_net_stream_free(void* stream);

// ----- WebSockets (winhttp_websocket.cpp) -----

// What feather_ws_receive read.
enum FeatherWsKind {
  FEATHER_WS_FAILED = -1,
  FEATHER_WS_BINARY = 0,       // the last part of a binary message
  FEATHER_WS_BINARY_PART = 1,  // a part, more follows
  FEATHER_WS_TEXT = 2,         // the last part of a UTF-8 message
  FEATHER_WS_TEXT_PART = 3,
  FEATHER_WS_CLOSE = 4,        // the server's close frame (feather_ws_close_status)
};

typedef struct FeatherWsConnect {
  const wchar_t* url;         // http:// or https:// form of the ws(s) URL
  size_t url_len;
  uint32_t secure;            // 1 for wss
  const wchar_t* user_agent;  // NUL-terminated
  const wchar_t* headers;     // CRLF-delimited extra headers (Origin, Sec-WebSocket-Protocol)
  size_t headers_len;
} FeatherWsConnect;

typedef struct FeatherWsResult {
  uint32_t error;            // Windows error code, or 0
  uint32_t status;           // the handshake's HTTP status
  wchar_t protocol[128];     // the Sec-WebSocket-Protocol the server chose
  size_t protocol_len;
} FeatherWsResult;

// Blocking opening handshake. Returns the socket or NULL.
void* feather_ws_connect(const FeatherWsConnect* request, FeatherWsResult* out);
// Sends one whole message. Returns 1 on success.
int feather_ws_send(void* ws, uint32_t binary, const uint8_t* data, size_t len);
// Blocks for the next message part; returns a FeatherWsKind.
int feather_ws_receive(void* ws, uint8_t* buffer, size_t cap, size_t* read, uint32_t* error);
// The close frame the server sent: its code (1005: none) and reason bytes.
int feather_ws_close_status(void* ws, uint16_t* code, uint8_t* reason, size_t cap, size_t* len);
// Sends a close frame (code 0: none); receiving goes on until the server's.
int feather_ws_shutdown(void* ws, uint16_t code, const uint8_t* reason, size_t len);
// Drops the connection; a receive in progress returns FEATHER_WS_FAILED.
void feather_ws_abort(void* ws);
void feather_ws_free(void* ws);

#ifdef __cplusplus
}
#endif
