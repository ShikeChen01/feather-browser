// WebSockets (RFC 6455) through WinHTTP's WebSocket API: the opening
// handshake (an HTTP/1.1 upgrade request), then whole frames sent and
// received by Windows. One receiving thread and one sending thread may use
// a socket at once; feather_ws_abort unblocks a receive from any thread.

#include "feather_net.h"

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <winhttp.h>

#include <atomic>
#include <cstring>
#include <mutex>
#include <new>
#include <string>

namespace {

struct Socket {
  HINTERNET session = nullptr;
  HINTERNET connection = nullptr;
  HINTERNET socket = nullptr;
  std::mutex lock;
  std::atomic<bool> aborted{false};
};

void close_all(Socket* s) {
  std::lock_guard<std::mutex> guard(s->lock);
  if (s->socket) {
    WinHttpCloseHandle(s->socket);
    s->socket = nullptr;
  }
  if (s->connection) {
    WinHttpCloseHandle(s->connection);
    s->connection = nullptr;
  }
  if (s->session) {
    WinHttpCloseHandle(s->session);
    s->session = nullptr;
  }
}

// The socket handle, or null once aborted.
HINTERNET handle_of(Socket* s) {
  std::lock_guard<std::mutex> guard(s->lock);
  return s->aborted.load() ? nullptr : s->socket;
}

}  // namespace

extern "C" {

void* feather_ws_connect(const FeatherWsConnect* request, FeatherWsResult* out) {
  out->error = 0;
  out->status = 0;
  out->protocol_len = 0;
  Socket* s = new (std::nothrow) Socket();
  if (!s) {
    out->error = ERROR_NOT_ENOUGH_MEMORY;
    return nullptr;
  }
  URL_COMPONENTS parts{};
  parts.dwStructSize = sizeof(parts);
  wchar_t host[256] = {};
  std::wstring path;
  path.resize(request->url_len + 1);
  parts.lpszHostName = host;
  parts.dwHostNameLength = 255;
  parts.lpszUrlPath = path.data();
  parts.dwUrlPathLength = static_cast<DWORD>(path.size());
  std::wstring extra;
  extra.resize(request->url_len + 1);
  parts.lpszExtraInfo = extra.data();
  parts.dwExtraInfoLength = static_cast<DWORD>(extra.size());
  if (!WinHttpCrackUrl(request->url, static_cast<DWORD>(request->url_len), 0, &parts)) {
    out->error = GetLastError();
    delete s;
    return nullptr;
  }
  std::wstring target(parts.lpszUrlPath, parts.dwUrlPathLength);
  target.append(parts.lpszExtraInfo, parts.dwExtraInfoLength);
  if (target.empty()) target = L"/";
  const bool secure = request->secure != 0;

  s->session = WinHttpOpen(request->user_agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                           WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
  if (!s->session) {
    out->error = GetLastError();
    close_all(s);
    delete s;
    return nullptr;
  }
  WinHttpSetTimeouts(s->session, 10000, 10000, 10000, 0);
  s->connection = WinHttpConnect(s->session, host, parts.nPort, 0);
  HINTERNET req = s->connection
                      ? WinHttpOpenRequest(s->connection, L"GET", target.c_str(), nullptr,
                                           WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES,
                                           secure ? WINHTTP_FLAG_SECURE : 0)
                      : nullptr;
  if (!req) {
    out->error = GetLastError();
    close_all(s);
    delete s;
    return nullptr;
  }
  bool ok = WinHttpSetOption(req, WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, nullptr, 0) &&
            WinHttpSendRequest(req, request->headers_len ? request->headers : WINHTTP_NO_ADDITIONAL_HEADERS,
                               static_cast<DWORD>(request->headers_len), WINHTTP_NO_REQUEST_DATA, 0, 0, 0) &&
            WinHttpReceiveResponse(req, nullptr);
  if (!ok) {
    out->error = GetLastError();
    WinHttpCloseHandle(req);
    close_all(s);
    delete s;
    return nullptr;
  }
  DWORD status = 0;
  DWORD size = sizeof(status);
  WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_HEADER_NAME_BY_INDEX,
                      &status, &size, WINHTTP_NO_HEADER_INDEX);
  out->status = status;
  if (status != 101) {
    WinHttpCloseHandle(req);
    close_all(s);
    delete s;
    return nullptr;
  }
  DWORD plen = sizeof(out->protocol) - sizeof(wchar_t);
  if (WinHttpQueryHeaders(req, WINHTTP_QUERY_CUSTOM, L"Sec-WebSocket-Protocol", out->protocol, &plen,
                          WINHTTP_NO_HEADER_INDEX)) {
    out->protocol_len = plen / sizeof(wchar_t);
  }
  s->socket = WinHttpWebSocketCompleteUpgrade(req, 0);
  WinHttpCloseHandle(req);
  if (!s->socket) {
    out->error = GetLastError();
    close_all(s);
    delete s;
    return nullptr;
  }
  return s;
}

int feather_ws_send(void* ws, uint32_t binary, const uint8_t* data, size_t len) {
  Socket* s = static_cast<Socket*>(ws);
  HINTERNET h = handle_of(s);
  if (!h || len > 0xFFFFFFFFu) return 0;
  auto type = binary ? WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE : WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE;
  DWORD r = WinHttpWebSocketSend(h, type, const_cast<uint8_t*>(data), static_cast<DWORD>(len));
  return r == NO_ERROR ? 1 : 0;
}

int feather_ws_receive(void* ws, uint8_t* buffer, size_t cap, size_t* read, uint32_t* error) {
  Socket* s = static_cast<Socket*>(ws);
  *read = 0;
  *error = 0;
  HINTERNET h = handle_of(s);
  if (!h) {
    *error = ERROR_CANCELLED;
    return FEATHER_WS_FAILED;
  }
  DWORD got = 0;
  WINHTTP_WEB_SOCKET_BUFFER_TYPE type{};
  DWORD r = WinHttpWebSocketReceive(h, buffer, static_cast<DWORD>(cap > 0x7FFFFFFF ? 0x7FFFFFFF : cap), &got, &type);
  if (r != NO_ERROR) {
    *error = r;
    return FEATHER_WS_FAILED;
  }
  *read = got;
  switch (type) {
    case WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE: return FEATHER_WS_BINARY;
    case WINHTTP_WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE: return FEATHER_WS_BINARY_PART;
    case WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE: return FEATHER_WS_TEXT;
    case WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE: return FEATHER_WS_TEXT_PART;
    default: return FEATHER_WS_CLOSE;
  }
}

int feather_ws_close_status(void* ws, uint16_t* code, uint8_t* reason, size_t cap, size_t* len) {
  Socket* s = static_cast<Socket*>(ws);
  *code = 1005;
  *len = 0;
  HINTERNET h = handle_of(s);
  if (!h) return 0;
  USHORT status = 0;
  DWORD got = 0;
  DWORD r = WinHttpWebSocketQueryCloseStatus(h, &status, reason, static_cast<DWORD>(cap), &got);
  if (r != NO_ERROR) return 0;
  *code = status;
  *len = got;
  return 1;
}

int feather_ws_shutdown(void* ws, uint16_t code, const uint8_t* reason, size_t len) {
  Socket* s = static_cast<Socket*>(ws);
  HINTERNET h = handle_of(s);
  if (!h || len > 123) return 0;
  DWORD r = code == 0 ? WinHttpWebSocketShutdown(h, WINHTTP_WEB_SOCKET_SUCCESS_CLOSE_STATUS, nullptr, 0)
                      : WinHttpWebSocketShutdown(h, code, const_cast<uint8_t*>(reason), static_cast<DWORD>(len));
  return r == NO_ERROR ? 1 : 0;
}

void feather_ws_abort(void* ws) {
  Socket* s = static_cast<Socket*>(ws);
  bool expected = false;
  if (s->aborted.compare_exchange_strong(expected, true)) {
    // Closing the handles cancels a receive in progress.
    close_all(s);
  }
}

void feather_ws_free(void* ws) {
  Socket* s = static_cast<Socket*>(ws);
  close_all(s);
  delete s;
}

}  // extern "C"
