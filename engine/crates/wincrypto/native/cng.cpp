// Windows CNG implementation of feather_crypto.h.

#include "feather_crypto.h"

#include <windows.h>
#include <bcrypt.h>

#include <climits>

namespace {

constexpr NTSTATUS kInvalidParameter = static_cast<NTSTATUS>(0xC000000DL);
constexpr NTSTATUS kNotFound = static_cast<NTSTATUS>(0xC0000225L);

// Largest chunk passed to one CNG call (their lengths are ULONG).
constexpr size_t kMaxChunk = ULONG_MAX;

struct Provider {
  BCRYPT_ALG_HANDLE handle = nullptr;
  NTSTATUS status = kNotFound;
};

Provider open_provider(LPCWSTR name) {
  Provider p;
  p.status = BCryptOpenAlgorithmProvider(&p.handle, name, nullptr, 0);
  if (p.status != 0) p.handle = nullptr;
  return p;
}

// Providers are opened once, on first use, and kept for the process's life.
// Function-local statics are initialised thread-safely (C++11).
const Provider* provider_for(uint32_t alg, size_t* digest_len) {
  switch (alg) {
    case FEATHER_CRYPTO_SHA1: {
      static const Provider p = open_provider(BCRYPT_SHA1_ALGORITHM);
      *digest_len = 20;
      return &p;
    }
    case FEATHER_CRYPTO_SHA256: {
      static const Provider p = open_provider(BCRYPT_SHA256_ALGORITHM);
      *digest_len = 32;
      return &p;
    }
    case FEATHER_CRYPTO_SHA384: {
      static const Provider p = open_provider(BCRYPT_SHA384_ALGORITHM);
      *digest_len = 48;
      return &p;
    }
    case FEATHER_CRYPTO_SHA512: {
      static const Provider p = open_provider(BCRYPT_SHA512_ALGORITHM);
      *digest_len = 64;
      return &p;
    }
    default:
      return nullptr;
  }
}

NTSTATUS hash_data(BCRYPT_HASH_HANDLE hash, const uint8_t* data, size_t len) {
  while (len > 0) {
    const size_t chunk = len < kMaxChunk ? len : kMaxChunk;
    // CNG takes a non-const pointer but does not write to the input.
    const NTSTATUS status = BCryptHashData(
        hash, const_cast<PUCHAR>(data), static_cast<ULONG>(chunk), 0);
    if (status != 0) return status;
    data += chunk;
    len -= chunk;
  }
  return 0;
}

}  // namespace

extern "C" int32_t feather_crypto_digest(uint32_t alg, const uint8_t* data, size_t len,
                                         uint8_t* out, size_t out_len) {
  size_t digest_len = 0;
  const Provider* p = provider_for(alg, &digest_len);
  if (p == nullptr || out == nullptr || out_len != digest_len ||
      (data == nullptr && len != 0)) {
    return kInvalidParameter;
  }
  if (p->handle == nullptr) return p->status;

  static const uint8_t kEmpty[1] = {0};
  const uint8_t* input = data != nullptr ? data : kEmpty;

  if (len <= kMaxChunk) {
    return BCryptHash(p->handle, nullptr, 0, const_cast<PUCHAR>(input),
                      static_cast<ULONG>(len), out, static_cast<ULONG>(out_len));
  }

  BCRYPT_HASH_HANDLE hash = nullptr;
  NTSTATUS status = BCryptCreateHash(p->handle, &hash, nullptr, 0, nullptr, 0, 0);
  if (status != 0) return status;
  status = hash_data(hash, input, len);
  if (status == 0) {
    status = BCryptFinishHash(hash, out, static_cast<ULONG>(out_len), 0);
  }
  BCryptDestroyHash(hash);
  return status;
}

extern "C" int32_t feather_crypto_hash_new(uint32_t alg, void** out) {
  size_t digest_len = 0;
  const Provider* p = provider_for(alg, &digest_len);
  if (p == nullptr || out == nullptr) return kInvalidParameter;
  *out = nullptr;
  if (p->handle == nullptr) return p->status;
  BCRYPT_HASH_HANDLE hash = nullptr;
  // A NULL hash-object buffer makes CNG allocate and own it (Windows 7+).
  const NTSTATUS status = BCryptCreateHash(p->handle, &hash, nullptr, 0, nullptr, 0, 0);
  if (status != 0) return status;
  *out = hash;
  return 0;
}

extern "C" int32_t feather_crypto_hash_update(void* hash, const uint8_t* data, size_t len) {
  if (hash == nullptr || (data == nullptr && len != 0)) return kInvalidParameter;
  return hash_data(static_cast<BCRYPT_HASH_HANDLE>(hash), data, len);
}

extern "C" int32_t feather_crypto_hash_finish(void* hash, uint8_t* out, size_t out_len) {
  if (hash == nullptr || out == nullptr || out_len == 0 || out_len > 64) {
    return kInvalidParameter;
  }
  // CNG checks out_len against the object's digest length itself.
  return BCryptFinishHash(static_cast<BCRYPT_HASH_HANDLE>(hash), out,
                          static_cast<ULONG>(out_len), 0);
}

extern "C" int32_t feather_crypto_hash_duplicate(void* hash, void** out) {
  if (hash == nullptr || out == nullptr) return kInvalidParameter;
  *out = nullptr;
  BCRYPT_HASH_HANDLE copy = nullptr;
  const NTSTATUS status = BCryptDuplicateHash(static_cast<BCRYPT_HASH_HANDLE>(hash),
                                              &copy, nullptr, 0, 0);
  if (status != 0) return status;
  *out = copy;
  return 0;
}

extern "C" void feather_crypto_hash_free(void* hash) {
  if (hash != nullptr) BCryptDestroyHash(static_cast<BCRYPT_HASH_HANDLE>(hash));
}

extern "C" int32_t feather_crypto_random(uint8_t* out, size_t len) {
  if (out == nullptr && len != 0) return kInvalidParameter;
  while (len > 0) {
    const size_t chunk = len < kMaxChunk ? len : kMaxChunk;
    const NTSTATUS status = BCryptGenRandom(nullptr, out, static_cast<ULONG>(chunk),
                                            BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    if (status != 0) return status;
    out += chunk;
    len -= chunk;
  }
  return 0;
}
