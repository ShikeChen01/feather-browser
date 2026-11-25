// HTTP through WinHTTP. Proxy discovery, certificate checks, TLS, HTTP/2,
// redirects and gzip/deflate are all done by Windows; this file only drives
// one blocking GET and copies the result out.

#include "feather_net.h"

#include <windows.h>
#include <winhttp.h>

#include <cstdlib>
#include <cstring>
#include <new>
#include <string>
#include <vector>

namespace {

// Closes a WinHTTP handle when it goes out of scope.
struct Handle {
  HINTERNET handle = nullptr;
  explicit Handle(HINTERNET h) : handle(h) {}
  Handle(const Handle&) = delete;
  Handle& operator=(const Handle&) = delete;
  ~Handle() {
    if (handle) WinHttpCloseHandle(handle);
  }
  explicit operator bool() const { return handle != nullptr; }
};

int fail(FeatherNetResponse* out, FeatherNetStage stage) {
  out->error = GetLastError();
  out->stage = stage;
  return 0;
}

int fail_with(FeatherNetResponse* out, FeatherNetStage stage, DWORD error) {
  out->error = error;
  out->stage = stage;
  return 0;
}

// The buffers handed to Rust are malloc'd so that one free() releases them.
wchar_t* copy_out(const std::wstring& text) {
  auto* copy = static_cast<wchar_t*>(std::malloc((text.size() + 1) * sizeof(wchar_t)));
  if (copy) std::memcpy(copy, text.c_str(), (text.size() + 1) * sizeof(wchar_t));
  return copy;
}

bool raw_headers(HINTERNET request, std::wstring& headers) {
  DWORD bytes = 0;
  WinHttpQueryHeaders(request, WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_HEADER_NAME_BY_INDEX,
                      WINHTTP_NO_OUTPUT_BUFFER, &bytes, WINHTTP_NO_HEADER_INDEX);
  if (GetLastError() != ERROR_INSUFFICIENT_BUFFER) return false;
  headers.resize(bytes / sizeof(wchar_t));
  if (!WinHttpQueryHeaders(request, WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_HEADER_NAME_BY_INDEX,
                           headers.data(), &bytes, WINHTTP_NO_HEADER_INDEX)) {
    return false;
  }
  headers.resize(bytes / sizeof(wchar_t));
  return true;
}

bool url_after_redirects(HINTERNET request, std::wstring& url) {
  DWORD bytes = 0;
  WinHttpQueryOption(request, WINHTTP_OPTION_URL, nullptr, &bytes);
  if (GetLastError() != ERROR_INSUFFICIENT_BUFFER) return false;
  url.resize(bytes / sizeof(wchar_t));
  if (!WinHttpQueryOption(request, WINHTTP_OPTION_URL, url.data(), &bytes)) return false;
  url.resize(bytes / sizeof(wchar_t));
  while (!url.empty() && url.back() == L'\0') url.pop_back();
  return true;
}

int get(HINTERNET session, const wchar_t* url, size_t max_body, FeatherNetResponse* out) {
  URL_COMPONENTS parts = {};
  parts.dwStructSize = sizeof(parts);
  wchar_t host[256];
  parts.lpszHostName = host;
  parts.dwHostNameLength = ARRAYSIZE(host);
  parts.dwUrlPathLength = static_cast<DWORD>(-1);    // point into `url`
  parts.dwExtraInfoLength = static_cast<DWORD>(-1);  // "?query#fragment"
  if (!WinHttpCrackUrl(url, 0, 0, &parts)) return fail(out, FEATHER_NET_URL);
  const bool secure = parts.nScheme == INTERNET_SCHEME_HTTPS;
  if (!secure && parts.nScheme != INTERNET_SCHEME_HTTP) {
    return fail_with(out, FEATHER_NET_URL, ERROR_WINHTTP_UNRECOGNIZED_SCHEME);
  }

  std::wstring path;
  if (parts.lpszUrlPath) path.assign(parts.lpszUrlPath, parts.dwUrlPathLength);
  if (parts.lpszExtraInfo) path.append(parts.lpszExtraInfo, parts.dwExtraInfoLength);
  if (const auto fragment = path.find(L'#'); fragment != std::wstring::npos) path.erase(fragment);
  if (path.empty()) path = L"/";

  Handle connection(WinHttpConnect(session, host, parts.nPort, 0));
  if (!connection) return fail(out, FEATHER_NET_CONNECT);
  Handle request(WinHttpOpenRequest(connection.handle, L"GET", path.c_str(), nullptr, WINHTTP_NO_REFERER,
                                    WINHTTP_DEFAULT_ACCEPT_TYPES, secure ? WINHTTP_FLAG_SECURE : 0));
  if (!request) return fail(out, FEATHER_NET_CONNECT);

  // Let Windows ask for and undo gzip/deflate. Best effort: without it the
  // body simply arrives uncompressed.
  DWORD decompression = WINHTTP_DECOMPRESSION_FLAG_ALL;
  WinHttpSetOption(request.handle, WINHTTP_OPTION_DECOMPRESSION, &decompression, sizeof(decompression));

  static const wchar_t kHeaders[] = L"Accept: text/html,application/xhtml+xml,*/*;q=0.8\r\n";
  if (!WinHttpSendRequest(request.handle, kHeaders, static_cast<DWORD>(-1), WINHTTP_NO_REQUEST_DATA, 0, 0, 0)) {
    return fail(out, FEATHER_NET_SEND);
  }
  if (!WinHttpReceiveResponse(request.handle, nullptr)) return fail(out, FEATHER_NET_RESPONSE);

  DWORD status = 0;
  DWORD status_size = sizeof(status);
  if (!WinHttpQueryHeaders(request.handle, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                           WINHTTP_HEADER_NAME_BY_INDEX, &status, &status_size, WINHTTP_NO_HEADER_INDEX)) {
    return fail(out, FEATHER_NET_RESPONSE);
  }
  std::wstring headers;
  std::wstring final_url;
  if (!raw_headers(request.handle, headers) || !url_after_redirects(request.handle, final_url)) {
    return fail(out, FEATHER_NET_RESPONSE);
  }

  // Read with a large buffer until the end. This measured about 1.5 times
  // faster than asking WinHTTP how much is available before every read
  // (16 MiB from a local server: 37 ms against 61 ms).
  std::vector<uint8_t> body;
  std::vector<uint8_t> chunk(256 * 1024);
  for (;;) {
    DWORD read = 0;
    if (!WinHttpReadData(request.handle, chunk.data(), static_cast<DWORD>(chunk.size()), &read)) {
      return fail(out, FEATHER_NET_BODY);
    }
    if (read == 0) break;
    if (read > max_body || body.size() > max_body - read) {
      return fail_with(out, FEATHER_NET_TOO_LARGE, ERROR_FILE_TOO_LARGE);
    }
    body.insert(body.end(), chunk.begin(), chunk.begin() + read);
  }

  out->body = static_cast<uint8_t*>(std::malloc(body.empty() ? 1 : body.size()));
  out->headers = copy_out(headers);
  out->final_url = copy_out(final_url);
  if (!out->body || !out->headers || !out->final_url) {
    return fail_with(out, FEATHER_NET_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
  }
  if (!body.empty()) std::memcpy(out->body, body.data(), body.size());
  out->body_len = body.size();
  out->headers_len = headers.size();
  out->final_url_len = final_url.size();
  out->status = status;
  return 1;
}

}  // namespace

extern "C" void* feather_net_session_new(const wchar_t* user_agent) {
  // AUTOMATIC_PROXY: use whatever proxy this user and machine are set up for.
  HINTERNET session = WinHttpOpen(user_agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_NO_PROXY_NAME,
                                  WINHTTP_NO_PROXY_BYPASS, 0);
  if (!session) return nullptr;
  DWORD protocols = WINHTTP_PROTOCOL_FLAG_HTTP2;
  WinHttpSetOption(session, WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, &protocols, sizeof(protocols));
  // Milliseconds: resolve, connect, send, receive.
  WinHttpSetTimeouts(session, 15000, 15000, 30000, 30000);
  return session;
}

extern "C" void feather_net_session_free(void* session) {
  if (session) WinHttpCloseHandle(static_cast<HINTERNET>(session));
}

extern "C" int feather_net_get(void* session, const wchar_t* url, size_t max_body, FeatherNetResponse* out) {
  if (!out) return 0;
  *out = {};
  if (!session || !url) return fail_with(out, FEATHER_NET_URL, ERROR_INVALID_PARAMETER);
  int ok = 0;
  try {
    ok = get(static_cast<HINTERNET>(session), url, max_body, out);
  } catch (const std::bad_alloc&) {
    ok = fail_with(out, FEATHER_NET_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
  } catch (...) {
    ok = fail_with(out, FEATHER_NET_MEMORY, ERROR_UNHANDLED_EXCEPTION);
  }
  if (!ok) {
    const uint32_t stage = out->stage;
    const uint32_t error = out->error;
    feather_net_response_free(out);
    out->stage = stage;
    out->error = error;
  }
  return ok;
}

extern "C" void feather_net_response_free(FeatherNetResponse* response) {
  if (!response) return;
  std::free(response->body);
  std::free(response->headers);
  std::free(response->final_url);
  *response = {};
}
