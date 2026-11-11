/* SHA-256 (FIPS 180-4) in streaming form. Private to the native layer; the one-shot functions
 * (rcn_sha256, rcn_hmac_sha256, rcn_hex) are in the public header. */
#ifndef RCN_SHA256_H
#define RCN_SHA256_H

#include <stddef.h>
#include <stdint.h>

#define RCN_SHA256_BLOCK 64
#define RCN_SHA256_DIGEST 32

/* The streaming form exists so HMAC can hash (pad || message) without copying the message. */
typedef struct rcn_sha256_ctx {
  uint32_t state[8];
  uint64_t bytes; /* total message length so far */
  uint8_t block[RCN_SHA256_BLOCK];
  size_t fill; /* bytes waiting in block, always < RCN_SHA256_BLOCK between calls */
} rcn_sha256_ctx;

void rcn_sha256_init(rcn_sha256_ctx *ctx);

/* Absorb len bytes. data may be NULL when len is 0. */
void rcn_sha256_update(rcn_sha256_ctx *ctx, const uint8_t *data, size_t len);

/* Write the digest and wipe the context. The context must be initialised again before reuse. */
void rcn_sha256_final(rcn_sha256_ctx *ctx, uint8_t out[RCN_SHA256_DIGEST]);

#endif /* RCN_SHA256_H */
