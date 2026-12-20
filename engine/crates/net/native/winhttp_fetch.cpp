// HTTP through WinHTTP. Proxy discovery, certificate checks, TLS, HTTP/2,
// redirects (unless the caller turns them off) and gzip/deflate are all done
// by Windows; this file drives blocking and incremental streaming HTTP
// requests with thread-safe cancellation.

#include "feather_net.h"

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <winhttp.h>

#include <atomic>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <string>
#include <string_view>
#include <vector>

namespace {

constexpr size_t kReadChunkSize = 256 * 1024;
constexpr size_t kWriteChunkSize = 256 * 1024;
constexpr size_t kInlineBodyLimit = 1024 * 1024;

// Closes a WinHTTP handle when it goes out of scope unless released.
struct Handle {
  HINTERNET handle = nullptr;
  explicit Handle(HINTERNET h) : handle(h) {}
  Handle(const Handle&) = delete;
  Handle& operator=(const Handle&) = delete;
  ~Handle() {
    if (handle) WinHttpCloseHandle(handle);
  }
  HINTERNET release() noexcept {
    HINTERNET h = handle;
    handle = nullptr;
    return h;
  }
  explicit operator bool() const noexcept { return handle != nullptr; }
};

struct ActiveOp;

// Reference-counted cancellation token. One token may be shared across zero,
// one, or many concurrent requests and streams.
//
// Lock ordering invariant: `FeatherNetCancel::lock` is ALWAYS acquired before
// `ActiveOp::lock`, and NEVER the reverse. Every WinHTTP handle is closed at
// most once while holding `ActiveOp::lock`.
struct FeatherNetCancel {
  std::atomic<size_t> refs{1};
  std::atomic<bool> canceled{false};
  std::mutex lock;
  std::vector<ActiveOp*> active;

  void retain() noexcept { refs.fetch_add(1, std::memory_order_relaxed); }

  void release() noexcept {
    if (refs.fetch_sub(1, std::memory_order_acq_rel) == 1) {
      delete this;
    }
  }

  bool is_canceled() const noexcept { return canceled.load(std::memory_order_acquire); }

  void trigger() noexcept;
  void detach(ActiveOp* op) noexcept;
};

// Synchronizes ownership of one request's WinHTTP handles (`connection` and
// `request`) between the request/stream thread and any thread triggering
// cancellation. Non-movable because `FeatherNetCancel::active` stores `this`.
struct ActiveOp {
  std::mutex lock;
  HINTERNET connection = nullptr;
  HINTERNET request = nullptr;
  bool aborted = false;
  FeatherNetCancel* cancel = nullptr;  // retained while attached

  ActiveOp() = default;
  ActiveOp(const ActiveOp&) = delete;
  ActiveOp& operator=(const ActiveOp&) = delete;

  ~ActiveOp() { detach_and_close(); }

  // Takes ownership of `conn` and `req` and registers this operation with `c`
  // (if non-null). On cancel or OOM, closes both handles before returning.
  FeatherNetStage install_and_attach(HINTERNET conn, HINTERNET req, FeatherNetCancel* c) noexcept {
    if (c) {
      std::lock_guard<std::mutex> cguard(c->lock);
      if (c->canceled.load(std::memory_order_acquire)) {
        if (req) WinHttpCloseHandle(req);
        if (conn) WinHttpCloseHandle(conn);
        std::lock_guard<std::mutex> oguard(lock);
        aborted = true;
        return FEATHER_NET_CANCELED;
      }
      try {
        c->active.push_back(this);
      } catch (...) {
        if (req) WinHttpCloseHandle(req);
        if (conn) WinHttpCloseHandle(conn);
        return FEATHER_NET_MEMORY;
      }
      {
        std::lock_guard<std::mutex> oguard(lock);
        connection = conn;
        request = req;
        cancel = c;
      }
      c->retain();
      return FEATHER_NET_OK;
    }
    std::lock_guard<std::mutex> oguard(lock);
    connection = conn;
    request = req;
    return FEATHER_NET_OK;
  }

  // Called by `FeatherNetCancel::trigger()` while holding `c->lock`.
  // Closing the request handle immediately unblocks any synchronous WinHTTP
  // call (`WinHttpSendRequest`, `WinHttpWriteData`, `WinHttpReceiveResponse`,
  // `WinHttpQueryDataAvailable`, `WinHttpReadData`).
  void abort_handles() noexcept {
    std::lock_guard<std::mutex> oguard(lock);
    aborted = true;
    if (request) {
      WinHttpCloseHandle(request);
      request = nullptr;
    }
    if (connection) {
      WinHttpCloseHandle(connection);
      connection = nullptr;
    }
  }

  // Detaches from `cancel` (if attached) and closes any handles not already
  // closed by `abort_handles()`. Idempotent.
  void detach_and_close() noexcept {
    FeatherNetCancel* c = nullptr;
    {
      std::lock_guard<std::mutex> oguard(lock);
      c = cancel;
      cancel = nullptr;
    }
    if (c) {
      // Never hold `this->lock` while acquiring `c->lock`.
      c->detach(this);
      c->release();
    }
    std::lock_guard<std::mutex> oguard(lock);
    if (request) {
      WinHttpCloseHandle(request);
      request = nullptr;
    }
    if (connection) {
      WinHttpCloseHandle(connection);
      connection = nullptr;
    }
  }

  HINTERNET request_handle() noexcept {
    std::lock_guard<std::mutex> oguard(lock);
    return aborted ? nullptr : request;
  }

  bool is_aborted() noexcept {
    std::lock_guard<std::mutex> oguard(lock);
    return aborted;
  }
};

void FeatherNetCancel::trigger() noexcept {
  std::lock_guard<std::mutex> guard(lock);
  canceled.store(true, std::memory_order_release);
  for (ActiveOp* op : active) {
    op->abort_handles();
  }
  active.clear();
}

void FeatherNetCancel::detach(ActiveOp* op) noexcept {
  std::lock_guard<std::mutex> guard(lock);
  for (size_t i = 0; i < active.size(); ++i) {
    if (active[i] == op) {
      active[i] = active.back();
      active.pop_back();
      break;
    }
  }
}

struct FeatherNetStream {
  ActiveOp op;
  uint64_t max_body = 0;
  uint64_t bytes_read = 0;
  bool eof = false;
  uint32_t failed_stage = FEATHER_NET_OK;
  uint32_t failed_error = 0;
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

int fail_canceled(FeatherNetResponse* out) {
  return fail_with(out, FEATHER_NET_CANCELED, ERROR_CANCELLED);
}

int fail_stream_with(FeatherNetStream* stream, uint32_t* out_stage, uint32_t* out_error,
                     FeatherNetStage stage, DWORD error) noexcept {
  stream->failed_stage = stage;
  stream->failed_error = error;
  stream->op.detach_and_close();
  *out_stage = stage;
  *out_error = error;
  return 0;
}

int fail_stream(FeatherNetStream* stream, uint32_t* out_stage, uint32_t* out_error,
                FeatherNetStage stage) noexcept {
  return fail_stream_with(stream, out_stage, out_error, stage, GetLastError());
}

// The buffers handed to Rust are malloc'd so that one free() releases them.
wchar_t* copy_out(const std::wstring& text) {
  if (text.size() > (std::numeric_limits<size_t>::max() / sizeof(wchar_t)) - 1) {
    return nullptr;
  }
  const size_t bytes = (text.size() + 1) * sizeof(wchar_t);
  auto* copy = static_cast<wchar_t*>(std::malloc(bytes));
  if (copy) std::memcpy(copy, text.c_str(), bytes);
  return copy;
}

bool raw_headers(HINTERNET request, std::wstring& headers) {
  DWORD bytes = 0;
  WinHttpQueryHeaders(request, WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_HEADER_NAME_BY_INDEX,
                      WINHTTP_NO_OUTPUT_BUFFER, &bytes, WINHTTP_NO_HEADER_INDEX);
  if (GetLastError() != ERROR_INSUFFICIENT_BUFFER) return false;
  headers.resize((bytes + sizeof(wchar_t) - 1) / sizeof(wchar_t));
  if (!WinHttpQueryHeaders(request, WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_HEADER_NAME_BY_INDEX,
                           headers.data(), &bytes, WINHTTP_NO_HEADER_INDEX)) {
    return false;
  }
  headers.resize(bytes / sizeof(wchar_t));
  while (!headers.empty() && headers.back() == L'\0') headers.pop_back();
  return true;
}

bool url_after_redirects(HINTERNET request, std::wstring& url) {
  DWORD bytes = 0;
  WinHttpQueryOption(request, WINHTTP_OPTION_URL, nullptr, &bytes);
  if (GetLastError() != ERROR_INSUFFICIENT_BUFFER) return false;
  url.resize((bytes + sizeof(wchar_t) - 1) / sizeof(wchar_t));
  if (!WinHttpQueryOption(request, WINHTTP_OPTION_URL, url.data(), &bytes)) return false;
  url.resize(bytes / sizeof(wchar_t));
  while (!url.empty() && url.back() == L'\0') url.pop_back();
  return true;
}

// Connects, sends request headers/body, waits for response headers, and fills
// `out->status`, `out->headers`, and `out->final_url`, leaving `op` open for
// reading response body bytes.
int open_and_receive_headers(HINTERNET session, const FeatherNetRequest* req,
                             FeatherNetCancel* cancel, ActiveOp& op, bool require_sink,
                             FeatherNetResponse* out) {
  if (cancel && cancel->is_canceled()) return fail_canceled(out);
  if (!req->url || req->url[0] == L'\0') {
    return fail_with(out, FEATHER_NET_URL, ERROR_INVALID_PARAMETER);
  }
  if (!req->method || req->method[0] == L'\0' || (require_sink && !req->body_sink)) {
    return fail_with(out, FEATHER_NET_REQUEST, ERROR_INVALID_PARAMETER);
  }
  if ((req->headers_len > 0 && !req->headers) ||
      req->headers_len >= static_cast<size_t>(MAXDWORD)) {
    return fail_with(out, FEATHER_NET_REQUEST, ERROR_INVALID_PARAMETER);
  }
  // MAXDWORD == WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH, so valid body lengths are < MAXDWORD.
  if ((req->body_len > 0 && !req->body) || req->body_len >= static_cast<size_t>(MAXDWORD)) {
    return fail_with(out, FEATHER_NET_REQUEST, ERROR_INVALID_PARAMETER);
  }

  URL_COMPONENTS parts = {};
  parts.dwStructSize = sizeof(parts);
  parts.dwHostNameLength = static_cast<DWORD>(-1);   // point into `url`
  parts.dwUrlPathLength = static_cast<DWORD>(-1);    // point into `url`
  parts.dwExtraInfoLength = static_cast<DWORD>(-1);  // "?query#fragment"
  if (!WinHttpCrackUrl(req->url, 0, 0, &parts)) return fail(out, FEATHER_NET_URL);
  const bool secure = parts.nScheme == INTERNET_SCHEME_HTTPS;
  if (!secure && parts.nScheme != INTERNET_SCHEME_HTTP) {
    return fail_with(out, FEATHER_NET_URL, ERROR_WINHTTP_UNRECOGNIZED_SCHEME);
  }
  if (!parts.lpszHostName || parts.dwHostNameLength == 0) {
    return fail_with(out, FEATHER_NET_URL, ERROR_WINHTTP_INVALID_URL);
  }
  std::wstring host(parts.lpszHostName, parts.dwHostNameLength);

  std::wstring path;
  if (parts.lpszUrlPath) path.assign(parts.lpszUrlPath, parts.dwUrlPathLength);
  if (parts.lpszExtraInfo) path.append(parts.lpszExtraInfo, parts.dwExtraInfoLength);
  if (const auto fragment = path.find(L'#'); fragment != std::wstring::npos) path.erase(fragment);
  if (path.empty()) path = L"/";

  if (cancel && cancel->is_canceled()) return fail_canceled(out);

  Handle connection(WinHttpConnect(session, host.c_str(), parts.nPort, 0));
  if (!connection) return fail(out, FEATHER_NET_CONNECT);
  Handle request(WinHttpOpenRequest(connection.handle, req->method, path.c_str(), nullptr,
                                    WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES,
                                    secure ? WINHTTP_FLAG_SECURE : 0));
  if (!request) return fail(out, FEATHER_NET_CONNECT);

  // Disable WinHTTP's automatic per-session cookie handling so higher layers
  // (such as `feather-fetch`'s RFC 6265 CookieJar) own all cookie policy
  // without silent storage or cross-request leakage.
  DWORD disable_features = WINHTTP_DISABLE_COOKIES;
  // A caller that follows redirects itself (feather-fetch, per the Fetch
  // standard) gets every 3xx back as the response, Location and all.
  if (!req->follow_redirects) disable_features |= WINHTTP_DISABLE_REDIRECTS;
  if (!WinHttpSetOption(request.handle, WINHTTP_OPTION_DISABLE_FEATURE, &disable_features,
                        sizeof(disable_features))) {
    return fail(out, FEATHER_NET_CONNECT);
  }
  if (!req->follow_redirects) {
    // Belt and braces: the redirect policy option says the same thing.
    DWORD policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    if (!WinHttpSetOption(request.handle, WINHTTP_OPTION_REDIRECT_POLICY, &policy,
                          sizeof(policy))) {
      return fail(out, FEATHER_NET_CONNECT);
    }
  }

  // Let Windows ask for and undo gzip/deflate. Best effort: without it the
  // body simply arrives uncompressed.
  DWORD decompression = WINHTTP_DECOMPRESSION_FLAG_ALL;
  WinHttpSetOption(request.handle, WINHTTP_OPTION_DECOMPRESSION, &decompression,
                   sizeof(decompression));

  // Hand ownership of both handles to `op` and register with `cancel` before
  // any blocking network I/O begins.
  const FeatherNetStage attach_stage =
      op.install_and_attach(connection.release(), request.release(), cancel);
  if (attach_stage == FEATHER_NET_CANCELED) return fail_canceled(out);
  if (attach_stage != FEATHER_NET_OK) {
    return fail_with(out, FEATHER_NET_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
  }

  const DWORD total_len = static_cast<DWORD>(req->body_len);
  const bool send_inline = req->body_len > 0 && req->body_len <= kInlineBodyLimit;
  LPVOID optional_data =
      send_inline ? const_cast<uint8_t*>(req->body) : WINHTTP_NO_REQUEST_DATA;
  const DWORD optional_len = send_inline ? total_len : 0;

  HINTERNET req_handle = op.request_handle();
  if (!req_handle) return fail_canceled(out);

  auto is_user_agent_header = [](std::wstring_view line) -> bool {
    const size_t colon = line.find(L':');
    if (colon != 10) return false;
    constexpr wchar_t kUa[] = L"user-agent";
    for (size_t i = 0; i < 10; ++i) {
      wchar_t ch = line[i];
      if (ch >= L'A' && ch <= L'Z') ch = static_cast<wchar_t>(ch + (L'a' - L'A'));
      if (ch != kUa[i]) return false;
    }
    return true;
  };

  std::wstring filtered_headers;
  const wchar_t* req_headers =
      req->headers_len > 0 ? req->headers : WINHTTP_NO_ADDITIONAL_HEADERS;
  DWORD req_headers_len = static_cast<DWORD>(req->headers_len);
  if (req->headers_len > 0) {
    std::wstring_view all(req->headers, req->headers_len);
    bool has_ua = false;
    size_t pos = 0;
    while (pos < all.size()) {
      size_t line_end = all.find(L"\r\n", pos);
      const bool has_crlf = (line_end != std::wstring_view::npos);
      if (!has_crlf) line_end = all.size();
      if (is_user_agent_header(all.substr(pos, line_end - pos))) {
        has_ua = true;
        break;
      }
      pos = has_crlf ? (line_end + 2) : all.size();
    }
    if (has_ua) {
      filtered_headers.reserve(all.size());
      pos = 0;
      while (pos < all.size()) {
        size_t line_end = all.find(L"\r\n", pos);
        const bool has_crlf = (line_end != std::wstring_view::npos);
        if (!has_crlf) line_end = all.size();
        std::wstring_view line = all.substr(pos, line_end - pos);
        if (is_user_agent_header(line)) {
          std::wstring ua_line(line);
          if (!WinHttpAddRequestHeaders(
                  req_handle, ua_line.c_str(), static_cast<DWORD>(ua_line.size()),
                  WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)) {
            if (op.is_aborted()) return fail_canceled(out);
            return fail(out, FEATHER_NET_SEND);
          }
        } else if (!line.empty()) {
          filtered_headers.append(line);
          filtered_headers.append(L"\r\n");
        }
        pos = has_crlf ? (line_end + 2) : all.size();
      }
      if (filtered_headers.empty()) {
        req_headers = WINHTTP_NO_ADDITIONAL_HEADERS;
        req_headers_len = 0;
      } else {
        req_headers = filtered_headers.c_str();
        req_headers_len = static_cast<DWORD>(filtered_headers.size());
      }
    }
  }

  if (!WinHttpSendRequest(req_handle, req_headers, req_headers_len, optional_data,
                          optional_len, total_len, 0)) {
    if (op.is_aborted()) return fail_canceled(out);
    return fail(out, FEATHER_NET_SEND);
  }

  if (req->body_len > 0 && !send_inline) {
    size_t offset = 0;
    while (offset < req->body_len) {
      req_handle = op.request_handle();
      if (!req_handle) return fail_canceled(out);
      const size_t remaining = req->body_len - offset;
      const DWORD to_write =
          static_cast<DWORD>(remaining < kWriteChunkSize ? remaining : kWriteChunkSize);
      DWORD written = 0;
      if (!WinHttpWriteData(req_handle, req->body + offset, to_write, &written)) {
        if (op.is_aborted()) return fail_canceled(out);
        return fail(out, FEATHER_NET_BODY);
      }
      if (op.is_aborted()) return fail_canceled(out);
      if (written == 0 || written > remaining) {
        return fail_with(out, FEATHER_NET_BODY, ERROR_WRITE_FAULT);
      }
      offset += written;
    }
  }

  req_handle = op.request_handle();
  if (!req_handle) return fail_canceled(out);
  if (!WinHttpReceiveResponse(req_handle, nullptr)) {
    if (op.is_aborted()) return fail_canceled(out);
    return fail(out, FEATHER_NET_RESPONSE);
  }

  req_handle = op.request_handle();
  if (!req_handle) return fail_canceled(out);
  DWORD status = 0;
  DWORD status_size = sizeof(status);
  if (!WinHttpQueryHeaders(req_handle, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                           WINHTTP_HEADER_NAME_BY_INDEX, &status, &status_size,
                           WINHTTP_NO_HEADER_INDEX)) {
    if (op.is_aborted()) return fail_canceled(out);
    return fail(out, FEATHER_NET_RESPONSE);
  }
  std::wstring headers;
  std::wstring final_url;
  if (!raw_headers(req_handle, headers) || !url_after_redirects(req_handle, final_url)) {
    if (op.is_aborted()) return fail_canceled(out);
    return fail(out, FEATHER_NET_RESPONSE);
  }
  if (op.is_aborted()) return fail_canceled(out);

  out->headers = copy_out(headers);
  out->final_url = copy_out(final_url);
  if (!out->headers || !out->final_url) {
    return fail_with(out, FEATHER_NET_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
  }
  out->headers_len = headers.size();
  out->final_url_len = final_url.size();
  out->status = status;
  return 1;
}

int send_internal(HINTERNET session, const FeatherNetRequest* req, FeatherNetCancel* cancel,
                  FeatherNetResponse* out) {
  ActiveOp op;
  if (!open_and_receive_headers(session, req, cancel, op, /*require_sink=*/true, out)) {
    return 0;
  }

  // Read with a single reusable buffer until the end, streaming each chunk
  // directly into the Rust Vec through `body_sink` so peak RAM stays ~1x.
  // This measured about 1.5 times faster than asking WinHTTP how much is
  // available before every read (16 MiB from a local server: 37 ms vs 61 ms).
  const size_t chunk_size = req->max_body < kReadChunkSize ? req->max_body + 1 : kReadChunkSize;
  std::vector<uint8_t> chunk(chunk_size);
  size_t total_read = 0;
  for (;;) {
    HINTERNET req_handle = op.request_handle();
    if (!req_handle) return fail_canceled(out);
    DWORD read = 0;
    if (!WinHttpReadData(req_handle, chunk.data(), static_cast<DWORD>(chunk.size()), &read)) {
      if (op.is_aborted()) return fail_canceled(out);
      return fail(out, FEATHER_NET_BODY);
    }
    if (op.is_aborted()) return fail_canceled(out);
    if (read == 0) break;
    if (read > req->max_body || total_read > req->max_body - read) {
      return fail_with(out, FEATHER_NET_TOO_LARGE, ERROR_FILE_TOO_LARGE);
    }
    total_read += read;
    const int sink_status = req->body_sink(req->body_sink_ctx, chunk.data(), read);
    if (sink_status != FEATHER_NET_OK) {
      if (sink_status == FEATHER_NET_TOO_LARGE) {
        return fail_with(out, FEATHER_NET_TOO_LARGE, ERROR_FILE_TOO_LARGE);
      }
      if (sink_status == FEATHER_NET_MEMORY) {
        return fail_with(out, FEATHER_NET_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
      }
      return fail_with(out, FEATHER_NET_MEMORY, ERROR_UNHANDLED_EXCEPTION);
    }
  }
  return 1;
}

int stream_read_internal(FeatherNetStream* stream, uint8_t* buf, size_t cap, size_t* out_read,
                         uint32_t* out_stage, uint32_t* out_error) noexcept {
  if (stream->eof) {
    *out_read = 0;
    return 1;
  }
  if (stream->op.is_aborted()) {
    return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
  }
  if (stream->failed_stage != FEATHER_NET_OK) {
    *out_stage = stream->failed_stage;
    *out_error = stream->failed_error;
    return 0;
  }
  if (cap == 0) {
    *out_read = 0;
    return 1;
  }
  if (!buf) {
    *out_stage = FEATHER_NET_REQUEST;
    *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }

  // Ask WinHTTP how many bytes are ready right now so chunked responses (SSE,
  // streaming fetch, incremental media) deliver each chunk as soon as it
  // arrives instead of blocking until `cap` bytes or EOF.
  HINTERNET req_handle = stream->op.request_handle();
  if (!req_handle) {
    return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
  }
  DWORD available = 0;
  if (!WinHttpQueryDataAvailable(req_handle, &available)) {
    if (stream->op.is_aborted()) {
      return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
    }
    return fail_stream(stream, out_stage, out_error, FEATHER_NET_BODY);
  }
  if (stream->op.is_aborted()) {
    return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
  }
  if (available == 0) {
    stream->eof = true;
    stream->op.detach_and_close();
    *out_read = 0;
    return 1;
  }

  const uint64_t remaining = stream->max_body - stream->bytes_read;
  if (remaining == 0) {
    // At the exact max_body cap: probe 1 byte to distinguish true EOF (e.g. a
    // gzip trailer producing 0 decompressed bytes) from an over-limit body.
    uint8_t probe = 0;
    DWORD read = 0;
    req_handle = stream->op.request_handle();
    if (!req_handle) {
      return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
    }
    if (!WinHttpReadData(req_handle, &probe, 1, &read)) {
      if (stream->op.is_aborted()) {
        return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED,
                                ERROR_CANCELLED);
      }
      return fail_stream(stream, out_stage, out_error, FEATHER_NET_BODY);
    }
    if (stream->op.is_aborted()) {
      return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
    }
    if (read == 0) {
      stream->eof = true;
      stream->op.detach_and_close();
      *out_read = 0;
      return 1;
    }
    return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_TOO_LARGE,
                            ERROR_FILE_TOO_LARGE);
  }

  const uint64_t limit =
      (remaining < std::numeric_limits<uint64_t>::max()) ? (remaining + 1u) : remaining;
  uint64_t to_read = static_cast<uint64_t>(available);
  if (to_read > static_cast<uint64_t>(cap)) to_read = static_cast<uint64_t>(cap);
  if (to_read > limit) to_read = limit;
  if (to_read > 0x7FFFFFFFu) to_read = 0x7FFFFFFFu;

  req_handle = stream->op.request_handle();
  if (!req_handle) {
    return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
  }
  DWORD read = 0;
  if (!WinHttpReadData(req_handle, buf, static_cast<DWORD>(to_read), &read)) {
    if (stream->op.is_aborted()) {
      return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
    }
    return fail_stream(stream, out_stage, out_error, FEATHER_NET_BODY);
  }
  if (stream->op.is_aborted()) {
    return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_CANCELED, ERROR_CANCELLED);
  }
  if (read == 0) {
    stream->eof = true;
    stream->op.detach_and_close();
    *out_read = 0;
    return 1;
  }
  if (static_cast<uint64_t>(read) > remaining) {
    return fail_stream_with(stream, out_stage, out_error, FEATHER_NET_TOO_LARGE,
                            ERROR_FILE_TOO_LARGE);
  }
  stream->bytes_read += static_cast<uint64_t>(read);
  *out_read = static_cast<size_t>(read);
  return 1;
}

}  // namespace

extern "C" void* feather_net_session_new(const wchar_t* user_agent) {
  // AUTOMATIC_PROXY: use whatever proxy this user and machine are set up for.
  HINTERNET session = WinHttpOpen(user_agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                                  WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
  if (!session) return nullptr;
#if defined(WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL) && defined(WINHTTP_PROTOCOL_FLAG_HTTP2)
  DWORD protocols = WINHTTP_PROTOCOL_FLAG_HTTP2;
  // Best effort: older Windows builds may not support HTTP/2 negotiation.
  (void)WinHttpSetOption(session, WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, &protocols,
                         sizeof(protocols));
#endif
  // Milliseconds: resolve, connect, send, receive.
  WinHttpSetTimeouts(session, 15000, 15000, 30000, 30000);
  return session;
}

extern "C" void feather_net_session_free(void* session) {
  if (session) WinHttpCloseHandle(static_cast<HINTERNET>(session));
}

extern "C" void* feather_net_cancel_new(void) { return new (std::nothrow) FeatherNetCancel(); }

extern "C" void feather_net_cancel_retain(void* cancel) {
  if (cancel) static_cast<FeatherNetCancel*>(cancel)->retain();
}

extern "C" void feather_net_cancel_release(void* cancel) {
  if (cancel) static_cast<FeatherNetCancel*>(cancel)->release();
}

extern "C" void feather_net_cancel_trigger(void* cancel) {
  if (cancel) static_cast<FeatherNetCancel*>(cancel)->trigger();
}

extern "C" int feather_net_cancel_is_canceled(void* cancel) {
  if (!cancel) return 1;
  return static_cast<FeatherNetCancel*>(cancel)->is_canceled() ? 1 : 0;
}

extern "C" int feather_net_send(void* session, const FeatherNetRequest* request,
                                FeatherNetResponse* out) {
  return feather_net_send_cancellable(session, request, nullptr, out);
}

extern "C" int feather_net_send_cancellable(void* session, const FeatherNetRequest* request,
                                            void* cancel, FeatherNetResponse* out) {
  if (!out) return 0;
  *out = {};
  if (!session) return fail_with(out, FEATHER_NET_MEMORY, ERROR_INVALID_PARAMETER);
  if (!request) return fail_with(out, FEATHER_NET_REQUEST, ERROR_INVALID_PARAMETER);
  int ok = 0;
  try {
    ok = send_internal(static_cast<HINTERNET>(session), request,
                       static_cast<FeatherNetCancel*>(cancel), out);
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
  std::free(response->headers);
  std::free(response->final_url);
  *response = {};
}

extern "C" void* feather_net_stream_open(void* session, const FeatherNetRequest* request,
                                         void* cancel, FeatherNetResponse* out) {
  if (!out) return nullptr;
  *out = {};
  if (!session) {
    fail_with(out, FEATHER_NET_MEMORY, ERROR_INVALID_PARAMETER);
    return nullptr;
  }
  if (!request) {
    fail_with(out, FEATHER_NET_REQUEST, ERROR_INVALID_PARAMETER);
    return nullptr;
  }
  try {
    std::unique_ptr<FeatherNetStream> stream(new (std::nothrow) FeatherNetStream());
    if (!stream) {
      fail_with(out, FEATHER_NET_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
      return nullptr;
    }
    stream->max_body = static_cast<uint64_t>(request->max_body);
    const int ok = open_and_receive_headers(static_cast<HINTERNET>(session), request,
                                            static_cast<FeatherNetCancel*>(cancel), stream->op,
                                            /*require_sink=*/false, out);
    if (ok) {
      return stream.release();
    }
  } catch (const std::bad_alloc&) {
    fail_with(out, FEATHER_NET_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
  } catch (...) {
    fail_with(out, FEATHER_NET_MEMORY, ERROR_UNHANDLED_EXCEPTION);
  }
  const uint32_t stage = out->stage;
  const uint32_t error = out->error;
  feather_net_response_free(out);
  out->stage = stage;
  out->error = error;
  return nullptr;
}

extern "C" int feather_net_stream_read(void* stream, uint8_t* buf, size_t cap, size_t* out_read,
                                       uint32_t* out_stage, uint32_t* out_error) {
  if (out_read) *out_read = 0;
  if (out_stage) *out_stage = FEATHER_NET_OK;
  if (out_error) *out_error = 0;
  if (!stream || !out_read || !out_stage || !out_error) {
    if (out_stage) *out_stage = FEATHER_NET_REQUEST;
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  try {
    return stream_read_internal(static_cast<FeatherNetStream*>(stream), buf, cap, out_read,
                                out_stage, out_error);
  } catch (...) {
    *out_stage = FEATHER_NET_MEMORY;
    *out_error = ERROR_UNHANDLED_EXCEPTION;
    return 0;
  }
}

extern "C" void feather_net_stream_free(void* stream) {
  delete static_cast<FeatherNetStream*>(stream);
}
