/* SHA-256 (FIPS 180-4), HMAC-SHA256 (RFC 2104) and lowercase hex. No dependency beyond libc. */
#include "sha256.h"

#include "recode_native.h"

#include <string.h>

/* FIPS 180-4 section 4.2.2: the first 32 bits of the fractional parts of the cube roots of the
 * first 64 primes. */
static const uint32_t ROUND_K[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
    0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
    0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
    0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
    0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
    0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u};

/* Section 5.3.3: the first 32 bits of the fractional parts of the square roots of the first 8 primes. */
static const uint32_t INITIAL_STATE[8] = {0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au,
                                          0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u};

static void store_be32(uint8_t *p, uint32_t v) {
  p[0] = (uint8_t)(v >> 24);
  p[1] = (uint8_t)(v >> 16);
  p[2] = (uint8_t)(v >> 8);
  p[3] = (uint8_t)v;
}

/* A plain memset before a buffer goes out of scope is a dead store the compiler may drop; writes
 * through a volatile pointer are kept. Used for key material and hash state. */
static void wipe(void *memory, size_t len) {
  volatile uint8_t *p = (volatile uint8_t *)memory;
  while (len-- > 0) *p++ = 0;
}

#if defined(__ARM_FEATURE_SHA2) || (defined(__aarch64__) && defined(__ARM_FEATURE_CRYPTO))
/* ARMv8's SHA-256 instructions, which every Apple Silicon Mac has and Apple's compiler assumes.
 * They do four rounds at a time and leave nothing of the message in memory. */
#include <arm_neon.h>

static void compress(uint32_t state[8], const uint8_t block[RCN_SHA256_BLOCK]) {
  uint32x4_t abcd = vld1q_u32(state), efgh = vld1q_u32(state + 4);
  const uint32x4_t abcd_before = abcd, efgh_before = efgh;
  uint32x4_t w[4];
  for (int i = 0; i < 4; i++) w[i] = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(block + 16 * i)));
  for (int t = 0; t < 16; t++) {
    uint32x4_t words = vaddq_u32(w[t & 3], vld1q_u32(ROUND_K + 4 * t));
    if (t < 12) w[t & 3] = vsha256su1q_u32(vsha256su0q_u32(w[t & 3], w[(t + 1) & 3]), w[(t + 2) & 3], w[(t + 3) & 3]);
    uint32x4_t abcd_now = abcd;
    abcd = vsha256hq_u32(abcd, efgh, words);
    efgh = vsha256h2q_u32(efgh, abcd_now, words);
  }
  vst1q_u32(state, vaddq_u32(abcd, abcd_before));
  vst1q_u32(state + 4, vaddq_u32(efgh, efgh_before));
}
#else
static uint32_t load_be32(const uint8_t *p) {
  return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static uint32_t rotr(uint32_t x, unsigned n) { return (x >> n) | (x << (32u - n)); }

static void expand_schedule(const uint8_t block[RCN_SHA256_BLOCK], uint32_t w[64]) {
  for (int t = 0; t < 16; t++) w[t] = load_be32(block + 4 * t);
  for (int t = 16; t < 64; t++) {
    uint32_t s0 = rotr(w[t - 15], 7) ^ rotr(w[t - 15], 18) ^ (w[t - 15] >> 3);
    uint32_t s1 = rotr(w[t - 2], 17) ^ rotr(w[t - 2], 19) ^ (w[t - 2] >> 10);
    w[t] = w[t - 16] + s0 + w[t - 7] + s1;
  }
}

static void compress(uint32_t state[8], const uint8_t block[RCN_SHA256_BLOCK]) {
  uint32_t w[64];
  expand_schedule(block, w);
  uint32_t a = state[0], b = state[1], c = state[2], d = state[3];
  uint32_t e = state[4], f = state[5], g = state[6], h = state[7];
  for (int t = 0; t < 64; t++) {
    uint32_t big_s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
    uint32_t choose = (e & f) ^ (~e & g);
    uint32_t t1 = h + big_s1 + choose + ROUND_K[t] + w[t];
    uint32_t big_s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
    uint32_t majority = (a & b) ^ (a & c) ^ (b & c);
    uint32_t t2 = big_s0 + majority;
    h = g;
    g = f;
    f = e;
    e = d + t1;
    d = c;
    c = b;
    b = a;
    a = t1 + t2;
  }
  state[0] += a;
  state[1] += b;
  state[2] += c;
  state[3] += d;
  state[4] += e;
  state[5] += f;
  state[6] += g;
  state[7] += h;
  wipe(w, sizeof w);
}
#endif

void rcn_sha256_init(rcn_sha256_ctx *ctx) {
  memcpy(ctx->state, INITIAL_STATE, sizeof ctx->state);
  ctx->bytes = 0;
  ctx->fill = 0;
}

void rcn_sha256_update(rcn_sha256_ctx *ctx, const uint8_t *data, size_t len) {
  if (data == NULL || len == 0) return;
  ctx->bytes += len;
  if (ctx->fill > 0) {
    size_t take = RCN_SHA256_BLOCK - ctx->fill;
    if (take > len) take = len;
    memcpy(ctx->block + ctx->fill, data, take);
    ctx->fill += take;
    data += take;
    len -= take;
    if (ctx->fill < RCN_SHA256_BLOCK) return;
    compress(ctx->state, ctx->block);
    ctx->fill = 0;
  }
  for (; len >= RCN_SHA256_BLOCK; data += RCN_SHA256_BLOCK, len -= RCN_SHA256_BLOCK) compress(ctx->state, data);
  if (len > 0) {
    memcpy(ctx->block, data, len);
    ctx->fill = len;
  }
}

void rcn_sha256_final(rcn_sha256_ctx *ctx, uint8_t out[RCN_SHA256_DIGEST]) {
  uint64_t bits = ctx->bytes * 8u; /* the length field is modulo 2^64 by definition */
  ctx->block[ctx->fill++] = 0x80;
  /* The 8-byte length must end a block; when it no longer fits, pad this block out and start another. */
  if (ctx->fill > RCN_SHA256_BLOCK - 8) {
    memset(ctx->block + ctx->fill, 0, RCN_SHA256_BLOCK - ctx->fill);
    compress(ctx->state, ctx->block);
    ctx->fill = 0;
  }
  memset(ctx->block + ctx->fill, 0, RCN_SHA256_BLOCK - 8 - ctx->fill);
  store_be32(ctx->block + RCN_SHA256_BLOCK - 8, (uint32_t)(bits >> 32));
  store_be32(ctx->block + RCN_SHA256_BLOCK - 4, (uint32_t)bits);
  compress(ctx->state, ctx->block);
  for (int i = 0; i < 8; i++) store_be32(out + 4 * i, ctx->state[i]);
  wipe(ctx, sizeof *ctx);
}

void rcn_sha256(const uint8_t *data, size_t len, uint8_t out[32]) {
  if (out == NULL) return;
  rcn_sha256_ctx ctx;
  rcn_sha256_init(&ctx);
  rcn_sha256_update(&ctx, data, len);
  rcn_sha256_final(&ctx, out);
}

/* SHA-256 of (key block XOR pad byte) followed by the message: one half of the HMAC construction. */
static void hash_padded(const uint8_t key_block[RCN_SHA256_BLOCK], uint8_t pad_byte, const uint8_t *message,
                        size_t len, uint8_t out[RCN_SHA256_DIGEST]) {
  uint8_t pad[RCN_SHA256_BLOCK];
  for (size_t i = 0; i < RCN_SHA256_BLOCK; i++) pad[i] = key_block[i] ^ pad_byte;
  rcn_sha256_ctx ctx;
  rcn_sha256_init(&ctx);
  rcn_sha256_update(&ctx, pad, sizeof pad);
  rcn_sha256_update(&ctx, message, len);
  rcn_sha256_final(&ctx, out);
  wipe(pad, sizeof pad);
}

void rcn_hmac_sha256(const uint8_t *key, size_t key_len, const uint8_t *data, size_t len, uint8_t out[32]) {
  if (out == NULL) return;
  if (key == NULL) key_len = 0;
  /* RFC 2104 section 2: a key longer than the block is replaced by its hash; any key is then
   * zero-padded to a full block. */
  uint8_t key_block[RCN_SHA256_BLOCK] = {0};
  if (key_len > RCN_SHA256_BLOCK) {
    rcn_sha256(key, key_len, key_block);
  } else if (key_len > 0) {
    memcpy(key_block, key, key_len);
  }
  uint8_t inner[RCN_SHA256_DIGEST];
  hash_padded(key_block, 0x36, data, len, inner);
  hash_padded(key_block, 0x5c, inner, sizeof inner, out);
  wipe(key_block, sizeof key_block);
  wipe(inner, sizeof inner);
}

void rcn_hex(const uint8_t *bytes, size_t n, char *out) {
  static const char digits[] = "0123456789abcdef";
  if (out == NULL) return;
  if (bytes == NULL) n = 0;
  for (size_t i = 0; i < n; i++) {
    out[2 * i] = digits[bytes[i] >> 4];
    out[2 * i + 1] = digits[bytes[i] & 0x0f];
  }
  out[2 * n] = '\0';
}
