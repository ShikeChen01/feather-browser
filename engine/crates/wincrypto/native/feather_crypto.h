// C interface over Windows CNG (bcrypt.dll): SHA digests and the system
// random number generator. Feather never implements cryptography itself.
//
// Every function returning int32_t returns an NTSTATUS: 0 on success, a
// negative value (STATUS_* or a CNG error) on failure. Functions are safe to
// call from any thread; one hash object must not be used by two threads at
// the same time.
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Hash algorithm ids accepted below.
enum FeatherCryptoAlgorithm {
  FEATHER_CRYPTO_SHA1 = 1,    // 20-byte digest
  FEATHER_CRYPTO_SHA256 = 2,  // 32-byte digest
  FEATHER_CRYPTO_SHA384 = 3,  // 48-byte digest
  FEATHER_CRYPTO_SHA512 = 4,  // 64-byte digest
};

// Digest of `len` bytes at `data` (which may be NULL when len == 0), written
// to `out`. `out_len` must equal the algorithm's digest length.
int32_t feather_crypto_digest(uint32_t alg, const uint8_t* data, size_t len,
                              uint8_t* out, size_t out_len);

// Creates a streaming hash object in `*out`. Release it with
// feather_crypto_hash_free, also after feather_crypto_hash_finish.
int32_t feather_crypto_hash_new(uint32_t alg, void** out);

// Feeds `len` bytes at `data` (NULL allowed when len == 0) into `hash`.
int32_t feather_crypto_hash_update(void* hash, const uint8_t* data, size_t len);

// Writes the digest to `out` (`out_len` must equal the digest length). The
// object can only be freed afterwards.
int32_t feather_crypto_hash_finish(void* hash, uint8_t* out, size_t out_len);

// Creates in `*out` an independent copy of `hash` with the same state.
// `hash` is only read.
int32_t feather_crypto_hash_duplicate(void* hash, void** out);

// Releases a hash object from feather_crypto_hash_new or _duplicate. NULL is ignored.
void feather_crypto_hash_free(void* hash);

// Fills `len` bytes at `out` from the system-preferred RNG.
int32_t feather_crypto_random(uint8_t* out, size_t len);

#ifdef __cplusplus
}
#endif
