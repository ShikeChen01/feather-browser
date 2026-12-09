// Internal C++ helpers shared between `native/wmf.cpp` and `native/wasapi.cpp`.
#pragma once

#include <windows.h>

namespace fm_detail {

// Records the thread-local HRESULT surfaced via `fm_last_hresult()`.
void set_last_hresult(HRESULT hr) noexcept;

}  // namespace fm_detail
