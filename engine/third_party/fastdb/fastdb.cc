// How it works, in one page.
//
// The database is a set of copy-on-write B+trees in 4 KiB pages. The whole file
// is mapped privately, so a page number is a pointer offset and there is no
// page cache to look things up in. Private means changes stay in memory until a
// checkpoint writes them.
//
// A write transaction copies each page it touches, so a published page never
// changes. Publishing is one atomic store of {txn id, catalog page}. A reader
// pins the published version in its own slot, then reads plain memory.
//
// Commit appends the transaction's operations to a log. Threads that commit
// together share one write and one sync. Readers see a transaction only once it
// is as durable as Options::sync promises.
//
// A checkpoint writes the pages changed since the last one into free space,
// syncs, then writes one of two alternating meta blocks. Until that block is on
// disk, the previous checkpoint and its log are untouched. The log alternates
// between two files, so commits carry on while a checkpoint runs.
//
// A freed page is reused only when (1) no open snapshot can reach it and (2) it
// is not part of the last durable checkpoint.
#include "fastdb.h"

#ifndef FASTDB_EDGES
#define FASTDB_EDGES FASTDB_BATCH
#endif
#ifndef FASTDB_BATCH_LINES
#define FASTDB_BATCH_LINES 4
#endif
#ifndef FASTDB_STREAM
#define FASTDB_STREAM 1
#endif
#ifndef FASTDB_STAGE
#define FASTDB_STAGE 1
#endif
#ifndef FASTDB_WAL_REUSE
#define FASTDB_WAL_REUSE 1
#endif

#include <errno.h>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/random.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <cstddef>
#include <cstdlib>
#include <deque>
#include <mutex>
#include <thread>
#include <utility>
#include <vector>

#ifndef FASTDB_WAL_ADVICE
#define FASTDB_WAL_ADVICE 1
#endif
#if FASTDB_WAL_ADVICE && defined(__APPLE__) && defined(F_RDADVISE)
#define FASTDB_USE_WAL_ADVICE 1
#else
#define FASTDB_USE_WAL_ADVICE 0
#endif

#if defined(__aarch64__) && defined(__ARM_NEON)
#include <arm_neon.h>
#define FASTDB_HAS_NEON 1
#else
#define FASTDB_HAS_NEON 0
#endif

#if defined(__ARM_FEATURE_CRC32)
#include <arm_acle.h>
#endif
#ifndef MAP_NORESERVE
#define MAP_NORESERVE 0
#endif

namespace fastdb {

using u8 = uint8_t;
using u16 = uint16_t;
using u32 = uint32_t;
using u64 = uint64_t;
using std::string_view;

const char* to_string(Status s) {
  static const char* const n[] = {"ok",       "not found", "invalid argument", "database full",
                                  "io error", "corrupt",   "locked",           "already exists", "schema mismatch", "conflict"};
  return n[static_cast<int>(s)];
}

namespace detail {

constexpr u32 kCap = kPage - kHdr;
constexpr u32 kMaxKey = 512, kMaxCell = 1000;  // at least 3 entries fit in a page
constexpr u32 kReaders = 256;

enum : u8 { kLeaf = 1, kInner, kOverflow, kCatalog, kFreemap };

struct Entry {
  char name[32];
  u32 root, generation;  // previously zero padding, unchanged on-disk layout
  u64 count;
};
static_assert(sizeof(Entry) == 48);
constexpr u32 kMaxTables = kCap / sizeof(Entry);
inline Entry* entries(Page* p) { return reinterpret_cast<Entry*>(p->at(kHdr)); }
inline const Entry* entries(const Page* p) { return reinterpret_cast<const Entry*>(p->at(kHdr)); }
inline const Entry* find_entry(const Page* catalog, Table table) {
  if (table.id >= catalog->n) return nullptr;
  const Entry* e = entries(catalog) + table.id;
  return e->generation == table.generation && e->name[0] ? e : nullptr;
}

struct Meta {
  char magic[8];
  u32 page, version;
  u64 epoch, txid, salt, wal_gen;
  u32 cat, npages, fm_pg, fm_n;
  u32 pad, crc;
};
constexpr char kMagic[9] = "FASTDB01";

struct Rec {  // log record header
  u64 gen, txid, len;
  u32 crc, pad;
};
struct Op {
  u8 op, pad;
  u16 klen;
  u32 vlen, table;
};
enum : u8 { kPut = 1, kDel, kCreate, kClear, kDrop };

// ---- CRC32C ----------------------------------------------------------------

[[maybe_unused]] static u32 crc_soft(u32 c, const char* p, size_t n) {
  static const auto table = [] {
    struct T { u32 t[256]; } r;
    for (u32 i = 0; i < 256; i++) {
      u32 x = i;
      for (int k = 0; k < 8; k++) x = (x >> 1) ^ (0x82f63b78u & (0u - (x & 1)));
      r.t[i] = x;
    }
    return r;
  }();
  while (n--) c = (c >> 8) ^ table.t[(c ^ static_cast<u8>(*p++)) & 255];
  return c;
}
#if defined(__x86_64__)
__attribute__((target("sse4.2"))) static u32 crc_hw(u32 c, const char* p, size_t n) {
  u64 x = c;
  for (; n >= 8; n -= 8, p += 8) {
    u64 w;
    memcpy(&w, p, 8);
    x = __builtin_ia32_crc32di(x, w);
  }
  c = static_cast<u32>(x);
  while (n--) c = __builtin_ia32_crc32qi(c, static_cast<u8>(*p++));
  return c;
}
static u32 crc32c(u32 c, const void* p, size_t n) {
  static const bool hw = __builtin_cpu_supports("sse4.2");
  return hw ? crc_hw(c, static_cast<const char*>(p), n) : crc_soft(c, static_cast<const char*>(p), n);
}
#elif defined(__ARM_FEATURE_CRC32)
#ifndef FASTDB_CRC_LANES
#define FASTDB_CRC_LANES 1
#endif
#if FASTDB_CRC_LANES
// Four independent CRC32C chains hide instruction latency. A CRC with
// no final xor is linear. Concatenating a block B advances the preceding
// state through |B| zero bytes, then xors in CRC(0, B).
static constexpr size_t kStripe = 1008;
static u32 advance_stripe(u32 c) {
  static constexpr auto t = [] {
    struct T { u32 byte[4][256]{}; } r;
    auto advance = [](u32 x, size_t n) {
      for (size_t i = 0; i < 8 * n; ++i) x = (x >> 1) ^ (0x82f63b78u & (0u - (x & 1)));
      return x;
    };
    for (int bit = 1; bit < 256; bit *= 2) {
      // The high byte shifts down for three bytes before it feeds back.
      u32 x = advance(bit, kStripe - 3);
      for (int b = 3; b >= 0; --b) {
        for (int i = 0; i < bit; ++i) r.byte[b][i + bit] = x ^ r.byte[b][i];
        x = advance(x, 1);
      }
    }
    return r;
  }();
  return t.byte[0][c & 255] ^ t.byte[1][c >> 8 & 255] ^ t.byte[2][c >> 16 & 255] ^ t.byte[3][c >> 24];
}
#endif
static u32 crc32c(u32 c, const void* v, size_t n) {
  const char* p = static_cast<const char*>(v);
#if FASTDB_CRC_LANES
  for (; n >= 4 * kStripe; n -= 4 * kStripe, p += 4 * kStripe) {
    u32 b = 0, d = 0, e = 0;
    auto step = [](u32 crc, const char* at) {
      u64 x;
      memcpy(&x, at, 8);
      return __crc32cd(crc, x);
    };
    for (size_t i = 0; i < kStripe; i += 8) {
      c = step(c, p + i);
      b = step(b, p + i + kStripe);
      d = step(d, p + i + 2 * kStripe);
      e = step(e, p + i + 3 * kStripe);
    }
    c = advance_stripe(advance_stripe(advance_stripe(c) ^ b) ^ d) ^ e;
  }
#endif
  for (; n >= 8; n -= 8, p += 8) {
    u64 w;
    memcpy(&w, p, 8);
    c = __crc32cd(c, w);
  }
  while (n--) c = __crc32cb(c, static_cast<u8>(*p++));
  return c;
}
#else
static u32 crc32c(u32 c, const void* p, size_t n) { return crc_soft(c, static_cast<const char*>(p), n); }
#endif

static u32 page_crc(const Page* p, size_t bytes) {
  Page h = *p;
  h.crc = 0;
  return crc32c(crc32c(~0u, &h, kHdr), p->at(kHdr), bytes - kHdr);
}

// ---- pages -----------------------------------------------------------------

inline u32 kbytes(u32 klen) { return klen > 8 ? klen : 0; }
inline u32 vbytes(u32 v) { return v & kOv ? 4 : v; }
inline u32 cell_size(const Page* p, const Slot& s) {
  return kbytes(s.klen) + (p->type == kLeaf ? vbytes(s.v) : 0);
}
inline u32 gap(const Page* p) { return p->heap - (kHdr + 16u * p->n); }
inline u32 used(const Page* p) { return kCap - gap(p) - p->frag; }

inline int cmp(const Page* p, const Slot& s, const Key& k) {
  if (s.head != k.head) return s.head < k.head ? -1 : 1;
  if (s.klen > 8 && k.len > 8) {
    u32 m = std::min<u32>(s.klen, k.len) - 8;
    if (int c = memcmp(p->at(s.off) + 8, k.ptr + 8, m)) return c;
  }
  return s.klen < k.len ? -1 : s.klen > k.len;
}

// A long key's first eight bytes live in the slot and the complete bytes
// live in the cell. Derive the common prefix locally, never on a shared page.
#ifndef FASTDB_PREFIX
#define FASTDB_PREFIX 1
#endif
#ifndef FASTDB_PREDICT
#define FASTDB_PREDICT 1
#endif

// 0 = automatic, 1 = portable scalar, 2 = force AArch64 NEON.
#ifndef FASTDB_SEARCH
#define FASTDB_SEARCH 0
#endif
#if FASTDB_SEARCH == 2 && !FASTDB_HAS_NEON
#error "FASTDB_SEARCH=2 needs an AArch64 NEON target"
#endif
static_assert(FASTDB_SEARCH >= 0 && FASTDB_SEARCH <= 2);
#ifndef FASTDB_LEAF_STRIDE
#if defined(__APPLE__) && FASTDB_HAS_NEON && FASTDB_SEARCH == 0
#define FASTDB_LEAF_STRIDE 1
#else
#define FASTDB_LEAF_STRIDE 0
#endif
#endif
// 0 uses the generic search, 1 specializes eight-byte probes and
// 2 also tries a verified stride prediction. Select the latter only
// on the measured architecture. Forced rank tests remain independent.
#ifndef FASTDB_POINT
#if defined(__APPLE__) && FASTDB_HAS_NEON && FASTDB_SEARCH == 0
#define FASTDB_POINT 2
#else
#define FASTDB_POINT 0
#endif
#endif
static_assert(FASTDB_POINT >= 0 && FASTDB_POINT <= 2);

inline u32 scalar_rank(const Slot* s, u32 n, u64 head) {
  if (!n) return 0;
  const Slot* b = s;
  for (u32 len = n; len > 1;) {
    u32 half = len / 2;
    b += b[half - 1].head < head ? half : 0;
    len -= half;
  }
  return static_cast<u32>(b - s) + (b->head < head);
}

#if FASTDB_HAS_NEON && FASTDB_SEARCH != 1
#ifndef FASTDB_NEON_TAIL
#define FASTDB_NEON_TAIL 8
#endif
inline uint64x2_t heads(const Slot* s) {
  // Deinterleave two complete live slots. memcpy permits unaligned loads
  // without aliasing the offset/length/value fields as an array of u64.
  uint64x2_t a, b;
  memcpy(&a, s, sizeof a);
  memcpy(&b, s + 1, sizeof b);
  return vuzp1q_u64(a, b);
}

template<bool equal = false>
inline u32 count_heads(const Slot* s, u32 n, u64 head) {
  uint64x2_t q = vdupq_n_u64(head), total = vdupq_n_u64(0);
  u32 i = 0;
  for (; i + 2 <= n; i += 2) {
    auto v = heads(s+i);
    total = vsubq_u64(total, equal ? vceqq_u64(v, q) : vcltq_u64(v, q));
  }
  u32 count = static_cast<u32>(vaddvq_u64(total));
  if (i < n) count += equal ? s[i].head == head : s[i].head < head;
  return count;
}

template<u32 width>
inline u32 neon_rank(const Slot* s, u32 n, u64 head) {
  static_assert(width >= 2 && width <= 256);
  if (n < width) return count_heads(s,n,head);
  u32 lo = 0;
  for (u32 len = n; len > width;) {
    const u32 half = len / 2;
    lo += s[lo + half - 1].head < head ? half : 0;
    len -= half;
  }
  // The rank is in [lo,lo+len]. Shifting the window back if necessary
  // still contains that rank and keeps every vector inside the live slots.
  lo = std::min(lo,n-width);
  return lo + count_heads(s+lo,width,head);
}
#endif

inline u32 head_lower(const Slot* s, u32 n, u64 head) {
#if FASTDB_HAS_NEON && FASTDB_SEARCH == 2
  return neon_rank<FASTDB_NEON_TAIL>(s,n,head);
#elif FASTDB_HAS_NEON && FASTDB_SEARCH == 0
  if (n >= 8) return neon_rank<8>(s,n,head);
  return scalar_rank(s,n,head);
#else
  return scalar_rank(s,n,head);
#endif
}
inline u64 window(const char* bytes) {
  u64 v;
  memcpy(&v, bytes, sizeof v);
  return Key::to_be(v);
}

#if FASTDB_PREFIX
// All slots in [lo,hi) have the same padded head as k. Equal heads alone
// do not prove that the key has eight bytes. Even a short key can tie.
static u32 suffix_lower(const Page* p, const Key& k, u32 lo, u32 hi, bool* eq) {
  const Slot* s = p->slot();
  u32 skip = 8;
  if (k.len > 16 && hi - lo >= 4) {
    // A prefix shared by two sorted endpoints also belongs to every key
    // between them. Match it against the query before omitting any bytes.
    const Slot& a = s[lo];
    const Slot& b = s[hi - 1];
    u32 limit = std::min<u32>({k.len, a.klen, b.klen});
    if (k.len > 64 && limit == k.len) {
      // For long keys try to prove the entire middle in two block
      // comparisons. On failure, fall back to the known eight-byte head.
      if (!memcmp(p->at(a.off) + 8, k.ptr + 8, limit - 16) &&
          !memcmp(p->at(b.off) + 8, k.ptr + 8, limit - 16)) skip = limit - 8;
    } else {
      while (skip + 8 <= limit) {
        u64 q = window(k.ptr + skip);
        u64 dif = (window(p->at(a.off) + skip) ^ q) | (window(p->at(b.off) + skip) ^ q);
        if (dif) {
          skip += std::countl_zero(dif) / 8;
          break;
        }
        skip += 8;
      }
    }
  }
  if (k.len > 8 && skip >= k.len - 8) {
    // The only distinguishing bytes fit in one word. Shift the window back
    // over verified bytes so no load crosses an end. Even for 9–15 bytes
    // the whole key lives in the cell. A longer tie sorts after k.
    const u32 pos = k.len - 8;
    const u64 target = window(k.ptr + pos);
    if (FASTDB_PREDICT && hi - lo >= 8 && s[lo].klen == k.len) {
      // Dense counters are common in trace and composite keys. The arithmetic
      // is only a prediction. Always check key length and every remaining byte.
      const u64 first = window(p->at(s[lo].off) + pos);
      const u64 delta = target - first;
      const bool inner = p->type == kInner;
      // Prefer a unit step on leaves. A second estimate must still
      // prove an exact match or both bounds of a strict gap.
      if ((!inner || s[lo+1].klen != k.len) && delta < hi - lo) {
        const u32 i = lo + static_cast<u32>(delta);
        if (s[i].klen == k.len && window(p->at(s[i].off) + pos) == target) return *eq = true, i;
      }
      if ((inner || FASTDB_LEAF_STRIDE) && s[lo+1].klen == k.len) {
        const u64 step = window(p->at(s[lo+1].off) + pos) - first;
        const u32 m = (lo + hi) / 2;
        // For uneven spacing the checked midpoint supplies the first
        // binary decision. No search depends on a guessed ordering.
        const bool attempt = inner || (k.len > 16 && std::has_single_bit(step));
        const bool usable = !attempt && s[m].klen == k.len;
        const u64 mid = usable ? window(p->at(s[m].off) + pos) : 0;
        const bool regular = attempt || (usable && mid - first == step * (m - lo));
        if (!regular && usable) {
          if (mid == target) return *eq = true, m;
          if (mid < target) lo = m + 1;
          else hi = m;
        } else if (regular && step && delta / step < hi - lo) {
          const u32 i = lo + static_cast<u32>(delta / step);
          if (s[i].klen == k.len) {
            const u64 v = window(p->at(s[i].off) + pos);
            if (v == target) return *eq = true, i;
            if (v < target && (i+1 == hi || (s[i+1].klen >= k.len &&
                window(p->at(s[i+1].off) + pos) > target))) return i+1;
          }
        }
      }
    }
    while (lo < hi) {
      u32 m = (lo + hi) / 2;
      if (s[m].klen < k.len) {
        if (cmp(p, s[m], k) < 0) lo = m + 1;
        else hi = m;
        continue;
      }
      u64 v = window(p->at(s[m].off) + pos);
      if (v == target && s[m].klen == k.len) return *eq = true, m;
      if (v < target) lo = m + 1;
      else hi = m;
    }
    return lo;
  }
  while (lo < hi) {
    u32 m = (lo + hi) / 2;
    const Slot& a = s[m];
    int c;
    if (a.klen <= 8 || k.len <= 8) c = a.klen < k.len ? -1 : a.klen > k.len;
    else {
      c = memcmp(p->at(a.off) + skip, k.ptr + skip, std::min<u32>(a.klen, k.len) - skip);
      if (!c) c = a.klen < k.len ? -1 : a.klen > k.len;
    }
    if (c == 0) return *eq = true, m;
    if (c < 0) lo = m + 1;
    else hi = m;
  }
  return lo;
}
#endif

// First slot with key >= k.
inline u32 lower(const Page* p, const Key& k, bool* eq) {
  const Slot* s = p->slot();
  u32 n = p->n;
  *eq = false;
  if (n == 0) return 0;
#if FASTDB_PREFIX
  if (k.len > 8 && s[0].head == k.head && s[n - 1].head == k.head)
    return suffix_lower(p, k, 0, n, eq);
#endif
  u32 lo = head_lower(s, n, k.head);
  if (lo == n || s[lo].head != k.head) return lo;
  if (s[lo].klen == k.len && k.len <= 8) return *eq = true, lo;
  u32 hi = n;
#if FASTDB_PREFIX
  if (lo + 1 == n || s[lo + 1].head != k.head) {
    int c = cmp(p, s[lo], k);
    *eq = c == 0;
    return lo + (c < 0);
  }
  // A larger head exists in this case so adding one cannot wrap.
  if (s[n-1].head != k.head) hi = lo + head_lower(s + lo, n - lo, k.head + 1);
  return suffix_lower(p, k, lo, hi, eq);
#else
  while (lo < hi) {
    u32 m = (lo + hi) / 2;
    int c = cmp(p, s[m], k);
    if (c == 0) return *eq = true, m;
    if (c < 0) lo = m + 1;
    else hi = m;
  }
  return lo;
#endif
}

// A hint about the shape of the tree, never an ordering proof.
// The proposed rank is checked against live slots on every page.
inline bool regular_heads(const Page* p) {
  const Slot* s = p->slot();
  return p->n >= 3 && s[0].head < s[1].head &&
         s[1].head - s[0].head == s[2].head - s[1].head;
}

// Only for eight-byte queries. Even padded heads can tie, so
// an exact head may bypass the full comparison only at equal length.
template <bool Predict>
inline u32 point_lower(const Page* p, const Key& k, bool* eq) {
  const Slot* s = p->slot();
  const u32 n = p->n;
  *eq = false;
  if (Predict && n >= 2) {
    const u64 step = s[1].head - s[0].head;
    if (step) {
      if (k.head < s[0].head) return 0;
      const u64 guess = (k.head - s[0].head) / step;
      // A key with the exact bytes is unique. Otherwise prove both
      // sides of a strict gap before accepting the proposed position.
      if (guess < n) {
        const u32 i = static_cast<u32>(guess);
        if (s[i].head == k.head && s[i].klen == 8) return *eq = true, i;
        if (s[i].head < k.head && (i + 1 == n || s[i + 1].head > k.head)) return i + 1;
      }
    }
  }
  const u32 i = head_lower(s, n, k.head);
  if (i == n || s[i].head != k.head) return i;
  // This is the first matching head. A longer slot strictly extends
  // the probe. A shorter one may sort before a later exact match.
  if (s[i].klen >= 8) return *eq = s[i].klen == 8, i;
  return lower(p, k, eq);
}

inline u32 child_index(const Page* p, const Key& k) {
  bool eq;
  u32 i = lower(p, k, &eq);
  return i + eq;
}
inline u32 child(const Page* p, u32 i) { return i ? p->slot()[i - 1].v : p->extra; }
inline u32* child_ref(Page* p, u32 i) { return i ? &p->slot()[i - 1].v : &p->extra; }

static void init_page(Page* p, u8 type, u32 pgno, u64 txid) {
  *p = Page{};
  p->type = type;
  p->pgno = pgno;
  p->txid = txid;
  p->heap = kPage;
}

static void compact(Page* p) {
  if (!p->frag) return;
  char tmp[kPage];
  memcpy(tmp + p->heap, p->at(p->heap), kPage - p->heap);
  u32 h = kPage;
  for (u32 i = 0; i < p->n; i++) {
    Slot& s = p->slot()[i];
    u32 z = cell_size(p, s);
    h -= z;
    memcpy(p->at(h), tmp + s.off, z);
    s.off = static_cast<u16>(h);
  }
  p->heap = static_cast<u16>(h);
  p->frag = 0;
}

// The caller has checked that 16 + kb + vb bytes are free in one piece.
static inline void insert_cell(Page* p, u32 pos, u64 head, u32 klen, u32 v, const char* kp, const char* vp, u32 vb) {
  u32 kb = kbytes(klen);
  p->heap = static_cast<u16>(p->heap - kb - vb);
  if (kb) memcpy(p->at(p->heap), kp, kb);
  if (vb) memcpy(p->at(p->heap + kb), vp, vb);
  Slot* s = p->slot();
  if (pos < p->n) memmove(s + pos + 1, s + pos, 16u * (p->n - pos));
  s[pos] = {head, p->heap, static_cast<u16>(klen), v};
  p->n++;
}

static void remove_cell(Page* p, u32 pos) {
  Slot* s = p->slot();
  u32 z = cell_size(p, s[pos]);
  if (s[pos].off == p->heap) p->heap = static_cast<u16>(p->heap + z);
  else p->frag = static_cast<u16>(p->frag + z);
  memmove(s + pos, s + pos + 1, 16u * (p->n - pos - 1));
  if (--p->n == 0) p->heap = kPage, p->frag = 0;
}

inline bool make_room(Page* p, u32 need) {
  if (gap(p) >= need) return true;
  if (gap(p) + p->frag < need) return false;
  compact(p);
  return true;
}

struct Item {
  u64 head;
  u32 klen, v;
  const char* kp;  // null when the key fits in head
  const char* vp;
  u32 vb;
  u32 size() const { return 16 + kbytes(klen) + vb; }
};

static void build(Page* p, const Item* it, u32 n) {
  p->n = 0;
  p->heap = kPage;
  p->frag = 0;
  for (u32 i = 0; i < n; i++) insert_cell(p, i, it[i].head, it[i].klen, it[i].v, it[i].kp, it[i].vp, it[i].vb);
}

struct Buf {
  char* p = nullptr;
  size_t n = 0, cap = 0;
  Buf() = default;
  Buf(const Buf&) = delete;
  ~Buf() { free(p); }
  char* add(size_t k) {
    if (n + k > cap) {
      cap = std::max(cap * 2, n + k + 4096);
      p = static_cast<char*>(realloc(p, cap));
      if (!p) abort();
    }
    n += k;
    return p + n - k;
  }
  void swap(Buf& o) { std::swap(p, o.p), std::swap(n, o.n), std::swap(cap, o.cap); }
};

struct Bits {
  std::vector<u64> w;
  void grow(u64 bits) {
    if (w.size() * 64 < bits) w.resize(std::max<size_t>(bits / 64 + 1, w.size() * 2));
  }
  bool get(u32 i) const { return i / 64 < w.size() && (w[i / 64] >> (i % 64) & 1); }
  void set(u32 i) { w[i / 64] |= 1ull << (i % 64); }
  void clear(u32 i) { w[i / 64] &= ~(1ull << (i % 64)); }
};

struct Run {
  u64 txid;  // when it was freed; for a page just allocated, unused
  u32 pg, n;
  u64 born;
};

// ---- the database ----------------------------------------------------------

#ifndef FASTDB_POOL
#define FASTDB_POOL 1
#endif
#ifndef FASTDB_READER_HINTS
#define FASTDB_READER_HINTS FASTDB_POOL
#endif
#if FASTDB_READER_HINTS && !FASTDB_POOL
#error "Reader hints require the active block bitmap"
#endif
#ifndef FASTDB_GAPS
#define FASTDB_GAPS 1
#endif
#ifndef FASTDB_RANGES
#define FASTDB_RANGES 1
#endif
#ifndef FASTDB_FIT
#define FASTDB_FIT FASTDB_RANGES
#endif
#ifndef FASTDB_FREE_WORDS
#define FASTDB_FREE_WORDS FASTDB_RANGES
#endif

struct alignas(64) ReaderSlot {
  // A claim could still observe any published version. A completed pin on
  // the original empty catalog (tag 1) only protects version 0. Reserve the
  // high tag for claims and conservatively protect the last two txids too.
  static constexpr u64 claiming = UINT64_MAX;
  std::atomic<u64> v{0};
#if FASTDB_POOL
  // Overflow slots have a stable block and bit, inside the existing padding.
  std::atomic<u64>* active = nullptr;
  u64 bit = 0;
#endif
  bool claim() {
    u64 empty = 0;
    return v.compare_exchange_strong(empty, claiming);
  }
  void bind(u64 txid) {
    v.store(txid == UINT64_MAX ? claiming : txid + 1, std::memory_order_release);
  }
  void release() {
#if FASTDB_POOL
    // Clear the bit after the last read but before allowing a new claimant.
    if (active) active->fetch_and(~bit);
#endif
    v.store(0, std::memory_order_release);
  }
};

struct ReaderBlock {
  ReaderSlot slots[64];
  ReaderBlock* next = nullptr;
#if FASTDB_POOL
  std::atomic<u64> active{1};  // first slot claimed before linking
  // Consecutive successors at distances two through 7, in the padding
  // after the bitmap. All links are immutable once published.
  ReaderBlock* following[6]{};

  ReaderBlock() {
    for (u32 i = 0; i < 64; ++i) {
      slots[i].active = &active;
      slots[i].bit = 1ull << i;
    }
  }
  ReaderSlot* pin() {
    for (u64 free = ~active.load(); free; free &= free - 1) {
      ReaderSlot& s = slots[std::countr_zero(free)];
      if (s.claim()) {
        // This announcement is SC, before ReadTxn loads published.
        active.fetch_or(s.bit);
        return &s;
      }
    }
    return nullptr;
  }
#endif
};

struct Impl {
  // Read path.
  char* base = nullptr;
  alignas(64) std::atomic<u64> published{0};  // low half of txid << 32 | catalog page
  ReaderSlot rs[kReaders];
  alignas(64) std::atomic<u32> rs_hi{0};
  std::atomic<ReaderBlock*> overflow{nullptr};
#if FASTDB_READER_HINTS
  std::atomic<ReaderBlock*> recent{nullptr};
#endif
#if FASTDB_POOL
  const ReaderSlot* blocker = nullptr;  // writer only, never authorizes reuse
#endif

  // Writer state, guarded by wm.
  alignas(64) std::mutex wm;
  u64 last_txid = 0, wtx = 0, snap_txid = 0, durable_txid = 0;
  u32 cat = 0, wcat = 0, npages = 0, max_pages = 0, user_pages = 0;
  bool wrote = false, replaying = false;
  Bits reusable, dirty;
  u64 nreusable = 0, priv = 0;
  u32 hint = 0;
#if FASTDB_RANGES
  struct Extent { u32 pg, n; };  // Unpublished allocations only need rollback ranges.
  std::vector<Extent> t_alloc;
#else
  std::vector<Run> t_alloc;
#endif
  std::vector<Run> t_free;
  std::deque<Run> eph, dur;  // freed; waiting for readers / for a checkpoint too
  u64 retired = 0, sweep_at = 256;  // pages since the last interval check
  Buf log;
  u32 chain = 0;  // checksum of the previous log record
  // Each table's rightmost leaf, if this transaction may write to it, so that
  // adding in key order skips the search. `session` tells transactions apart.
  struct App {
    u64 session = 0;
    Page* leaf = nullptr;
  } app[kMaxTables];
  u64 session = 0, nchanges = 0;
  Status poison = Status::Ok;
  u32 fm_pg = 0, fm_n = 0, durable_npages = 0;
  u64 epoch = 0, salt = 0, gen = 0, ckpts = 0;
  std::atomic<u64> backup_seq{0};

  // Log tail: bm guards the unwritten part, fm decides who writes it.
  std::mutex bm;
  Buf pend;
  u64 pend_end = 0, latest = 0;
  std::mutex fm;
  std::condition_variable fcv;
  u64 flushed = 0;
  u32 waiting = 0;
  bool flushing = false;
  std::atomic<bool> err{false};
  Buf fbuf;
  std::atomic<u64> wal_off{0};
  static constexpr u64 kWalChunk = 4ull << 20;
  struct Wal {
    int fd = -1;
    char* map = nullptr;
    u64 cap = 0;
#if FASTDB_USE_WAL_ADVICE
    // Under the existing single flusher. Keep this high-water mark when
    // reusing a log. It has no role in replay, sync or publication.
    u64 covered = 0;
    bool prepare(u64 end, const Buf& group, const Wal& peer) {
      if (end <= covered) return true;
      // In a newly extended sparse file a partial pwrite can stall while
      // fetching a cache page. Hint the last window once, inside [0, cap).
      constexpr u64 span = 64u << 10;
      const u64 start = (end - 1) & ~(span - 1);
      covered = std::min(cap, start + span);
      // Leave short pairs of logs alone. Warm the first MiB on rotation
      // after a sustained run, or windows past the initial reservation.
      const bool head = peer.covered > kWalChunk / 2 && start < kWalChunk / 4;
      if (group.n < kPage / 2 || group.n > span || (!head && start < kWalChunk)) return true;
      // Batched removals benefit without warming ordinary value writes.
      // Rec::len excludes both its header and trailing padding. Inspect
      // only the first operation of the first sealed transaction.
      Rec first;
      Op op;
      static_assert(sizeof first + sizeof op <= kPage / 2);
      memcpy(&first, group.p, sizeof first);
      memcpy(&op, group.p + sizeof first, sizeof op);
      if (op.op != kDel || first.len <= sizeof op + op.klen + op.vlen) return true;
      radvisory range{static_cast<off_t>(start), static_cast<int>(covered - start)};
      while (fcntl(fd, F_RDADVISE, &range) < 0) {
        if (errno == EINTR) continue;
        if (errno == EINVAL || errno == ENOTSUP || errno == EOPNOTSUPP ||
            errno == ENOTTY || errno == ENOSYS) {
          covered = UINT64_MAX;  // unsupported on this file
          return true;
        }
        return false;
      }
      return true;
    }
#endif
  } wal[2];

  // Checkpointer.
  std::mutex ckm, cm;
  std::condition_variable ccv;
  bool want = false, stop = false;
  std::thread bg;

  int fd = -1, lock_fd = -1, parent_fd = -1;
  bool readonly = false;
  u64 os_page = 4096;
  std::string filename;
  Options opt;

  Page* page(u32 pg) const { return reinterpret_cast<Page*>(base + static_cast<u64>(pg) * kPage); }

  // ---- files ----

  static bool full_sync(int f) {
#if defined(__APPLE__)
    if (fcntl(f, F_FULLFSYNC) == 0) return true;
    // Some filesystems do not implement F_FULLFSYNC. A weaker retry after
    // an actual I/O failure can hide lost data from the committing writer.
    if (errno != EINVAL && errno != ENOTSUP && errno != EOPNOTSUPP) return false;
    return fsync(f) == 0;
#else
    return fdatasync(f) == 0;
#endif
  }
  static bool sync_dir(int f, bool full) {
#if defined(__APPLE__)
    if (full) {
      if (fcntl(f, F_FULLFSYNC) == 0) return true;
      if (errno != EINVAL && errno != ENOTSUP && errno != EOPNOTSUPP) return false;
    }
#else
    (void)full;
#endif
    return fsync(f) == 0;
  }
  bool sync_file(int id) {
    if (opt.observer && opt.observer->fail(id, true)) return false;
    if (!full_sync(id ? wal[id - 1].fd : fd)) return false;
    if (opt.observer) opt.observer->on_sync(id);
    return true;
  }
  bool write_file(int id, u64 off, const void* data, size_t n) {
    if (opt.observer) opt.observer->on_write(id, off, data, n);
    int f = id ? wal[id - 1].fd : fd;
    const char* p = static_cast<const char*>(data);
    const bool bad = opt.observer && opt.observer->fail(id, false);
    if (bad) n /= 2;
    while (n) {
      ssize_t r = pwrite(f, p, n, static_cast<off_t>(off));
      if (r < 0 && errno == EINTR) continue;
      if (r <= 0) return false;
      p += r, off += static_cast<u64>(r), n -= static_cast<size_t>(r);
    }
    return !bad;
  }
  // ---- log ----

  bool wal_reserve(int i, u64 need) {
    Wal& w = wal[i];
    if (need > w.cap) {
      u64 cap = (std::max(need, w.cap * 2) + kWalChunk - 1) & ~(kWalChunk - 1);
#if defined(__linux__)
      if (posix_fallocate(w.fd, 0, static_cast<off_t>(cap)) != 0) return false;
#else
      if (ftruncate(w.fd, static_cast<off_t>(cap)) != 0) return false;
#endif
      if (opt.observer) opt.observer->on_resize(i + 1, cap);
      if (w.map) munmap(w.map, w.cap), w.map = nullptr;
      w.cap = cap;
    }
#if defined(__linux__)
    // A shared mapping survives a process crash just as write() does, and costs
    // a memcpy instead of a system call.
    if (opt.sync == Sync::Normal && !w.map) {
      void* m = mmap(nullptr, w.cap, PROT_READ | PROT_WRITE, MAP_SHARED, w.fd, 0);
      if (m == MAP_FAILED) return false;
      w.map = static_cast<char*>(m);
    }
#endif
    return true;
  }

  bool wal_write(const Buf& b) {
    int i = static_cast<int>(gen & 1);
    u64 off = wal_off.load(std::memory_order_relaxed);
    if (!wal_reserve(i, off + b.n)) return false;
#if FASTDB_USE_WAL_ADVICE
    if (opt.sync == Sync::Normal && off + b.n > wal[i].covered) [[unlikely]] {
      if (!wal[i].prepare(off + b.n, b, wal[1 - i])) return false;
    }
#endif
    if (wal[i].map && b.n < 16384) {
      if (opt.observer) opt.observer->on_write(i + 1, off, b.p, b.n);
      memcpy(wal[i].map + off, b.p, b.n);
    } else if (!write_file(i + 1, off, b.p, b.n)) {
      return take_back(i + 1, off);
    }
    if (opt.sync == Sync::Full && !sync_file(i + 1)) return take_back(i + 1, off);
    wal_off.store(off + b.n, std::memory_order_relaxed);
    return true;
  }

  // These commits are about to be reported as failed, but some or all of their
  // records may have reached the file, and reopening would apply them. Blank the
  // first header: recovery stops there. If this fails too, the disk is gone and
  // nobody can say what it holds.
  bool take_back(int file, u64 off) {
    const Rec none{};
    if (write_file(file, off, &none, sizeof none)) sync_file(file);
    return false;
  }

  // Returns once everything up to lsn is written (and synced, if asked). One
  // thread writes for all who are waiting.
  Status flush_to(u64 lsn) {
    std::unique_lock<std::mutex> l(fm);
    for (;;) {
      if (flushed >= lsn) return Status::Ok;  // first: it is saved, whatever failed since
      if (flushing) {  // second: another thread may be saving it right now
        waiting++;
        fcv.wait(l);
        waiting--;
        continue;
      }
      if (err.load(std::memory_order_relaxed)) return Status::Io;
      flushing = true;
      l.unlock();
      u64 end, pub;
      {
        std::lock_guard<std::mutex> g(bm);
        fbuf.n = 0;
        pend.swap(fbuf);
        end = pend_end;
        pub = latest;
      }
      bool ok = wal_write(fbuf);
      if (ok) published.store(pub, std::memory_order_seq_cst);
      l.lock();
      flushing = false;
      if (ok) flushed = end;
      else err.store(true);  // never retry a failed sync: the kernel may have dropped the data
      if (waiting) fcv.notify_all();
    }
  }

  u32 chain_seed(u64 g) const {
    u64 x[2] = {salt, g};
    return crc32c(~0u, x, 16);
  }

  // ---- page allocation ----

  static u64 pack(u64 txid, u32 pg) { return txid << 32 | pg; }
  u64 unpack_txid(u64 v) const { return last_txid - static_cast<u32>(static_cast<u32>(last_txid) - static_cast<u32>(v >> 32)); }

  // Slot addresses must stay stable across pool growth. Blocks are linked once
  // and retained until the database closes. No writer lock on the read path.
  ReaderSlot* probe_inline(u32 home, u32 from, u32 to) {
    for (u32 n = from; n < to; n++) {
#if FASTDB_READER_HINTS
      // XOR permutes the slots. Repeated nested pairs stay in their
      // own pair instead of advancing the high-water mark on each call.
      static_assert(std::has_single_bit(kReaders));
      u32 i = (home ^ n) % kReaders;
      if (n && rs[i].v.load()) continue;
#else
      u32 i = (home + n) % kReaders;
#endif
      u32 hi = rs_hi.load();
      while (hi <= i && !rs_hi.compare_exchange_weak(hi, i + 1)) {}
      if (rs[i].claim()) return &rs[i];
    }
    return nullptr;
  }
  // Inline the non-growing path so try_read needn't save registers for
  // an out-of-line allocation that is unreachable in that specialization.
#if FASTDB_READER_HINTS
  [[gnu::always_inline]]
#endif
  ReaderSlot* pin(bool grow) {
    static std::atomic<u32> ids{0};
#if FASTDB_READER_HINTS
    // Remember a slot number, never the address of a slot or a database.
    // A collision usually means the caller kept another snapshot open.
    constexpr u32 first = 24;
    thread_local u32 home = 2 * ids.fetch_add(1, std::memory_order_relaxed);
    if (auto* slot = probe_inline(home, 0, 1)) return slot;
    if (auto* slot = probe_inline(home, 1, first)) {
      home = static_cast<u32>(slot - rs);
      return slot;
    }
    if (auto* b = recent.load())
      if (auto* slot = b->pin()) return slot;
    if (auto* slot = probe_inline(home, first, kReaders)) {
      home = static_cast<u32>(slot - rs);
      return slot;
    }
#else
    thread_local u32 home = ids.fetch_add(1, std::memory_order_relaxed);
    if (auto* slot = probe_inline(home, 0, kReaders)) return slot;
#endif
    ReaderBlock* head = overflow.load();
    for (auto* b = head; b; b = b->next) {
#if FASTDB_POOL
      if (auto* slot = b->pin()) {
#if FASTDB_READER_HINTS
        recent.store(b);
#endif
        return slot;
      }
#else
      for (auto& slot : b->slots)
        if (slot.claim()) return &slot;
#endif
    }
    return grow ? grow_readers(head) : nullptr;
  }

  [[gnu::noinline]] ReaderSlot* grow_readers(ReaderBlock* head) {
    auto* b = new ReaderBlock;
    b->slots[0].v.store(ReaderSlot::claiming, std::memory_order_relaxed);
    do {
      b->next = head;
#if FASTDB_POOL
      // A concurrent insertion changes head. Rebuild every link before
      // trying to publish this private block again.
      auto* p = head;
      for (auto& next : b->following) {
        if (p) p = p->next;
        next = p;
      }
#endif
    } while (!overflow.compare_exchange_weak(head, b));
#if FASTDB_READER_HINTS
    recent.store(b);
#endif
    return &b->slots[0];
  }

  // Readers announce their slot before loading published. We load published
  // before scanning, so we see their pin or they see at least our version.
  struct Gap { u64 last = 0, published = 0; };
  u64 oldest_snapshot(Gap* gap = nullptr) {
    u64 m = unpack_txid(published.load(std::memory_order_seq_cst));
    if (gap) gap->published = m;
    u32 hi = rs_hi.load(std::memory_order_seq_cst);
#if FASTDB_POOL
    blocker = nullptr;
#endif
    // A claim after this SC scan sees at least the captured publication.
    // Leave empty slots out of the slower version and gap computation.
    u32 first = 0;
    while (first < hi && !rs[first].v.load()) ++first;
    if (first == hi && !overflow.load()) return m;
    return scan_pins(m, gap, first, hi);
  }

  [[gnu::noinline]] u64 scan_pins(u64 m, Gap* gap, u32 first, u32 hi) {
    auto visit = [&]([[maybe_unused]] const ReaderSlot& slot, u64 v) {
      if (v == ReaderSlot::claiming) {
        // A claiming reader may have loaded any prior publication. There
        // is no proven gap until it records its version or leaves.
        if (gap) gap->last = gap->published;
        v = 1;
      } else if (gap && v && v - 1 < gap->published) {
        gap->last = std::max(gap->last, v - 1);
      }
      if (v && v - 1 < m) {
        m = v - 1;
#if FASTDB_POOL
        blocker = &slot;
#endif
      }
    };
    for (u32 i = first; i < hi; i++) visit(rs[i], rs[i].v.load());
    for (auto* b = overflow.load(); b;) {
#if FASTDB_POOL
      // Missing a new bit means its owner will acquire this publication
      // or a later one. A cleared bit means that reader has finished.
      u64 bits = b->active.load();
      if (bits == UINT64_MAX) {
        // Read every announcement. Consecutive equal tags contribute
        // the same extrema, and a single blocker can only defer reuse.
        u64 previous = 0;
        for (const auto& slot : b->slots) {
          const u64 v = slot.v.load();
          if (v != previous) visit(slot, v);
          previous = v;
        }
      } else if (!bits && b->following[5]) {
        // Stop at the first occupied block. The last link points at
        // the next group so advancing needs no serial load through it.
        auto* next = b->next;
        for (auto* after : b->following) {
          if (next->active.load()) break;
          next = after;
        }
        b = next;
        continue;
      } else {
        for (; bits; bits &= bits - 1) {
          const auto& slot = b->slots[std::countr_zero(bits)];
          visit(slot, slot.v.load());
        }
      }
#else
      for (auto& slot : b->slots) visit(slot, slot.v.load());
#endif
      b = b->next;
    }
    return m;
  }

  void make_reusable(u32 pg, u32 n) {
    hint = std::min(hint, pg / 64);
#if FASTDB_FREE_WORDS
    // Rollback may revisit private pages already released. Count only
    // transitions to free. Each nonempty chunk stays within one word.
    while (n) {
      const u32 offset = pg % 64;
      const u32 take = std::min(n, 64 - offset);
      const u64 mask = (UINT64_MAX >> (64 - take)) << offset;
      auto& bits = reusable.w[pg / 64];
      const u64 already = bits & mask;
      nreusable += take;
      if (already) nreusable -= std::popcount(already);
      bits |= mask;
      dirty.w[pg / 64] &= ~mask;
      n -= take;
      pg += take;
    }
#else
    for (u32 i = pg; i < pg + n; i++) {
      if (!reusable.get(i)) reusable.set(i), nreusable++;
      dirty.clear(i);
    }
#endif
  }

  void reclaim(bool pressure = false) {
    if (eph.empty() && dur.empty()) return;
    const bool sweep = FASTDB_GAPS && (pressure || retired >= sweep_at);
#if FASTDB_POOL
    // This hint can only defer a scan. No page becomes reusable without
    // the full pin and durability checks below. v stores version + 1.
    if (!sweep && blocker) {
      const u64 v = blocker->v.load();
      if (v && (eph.empty() || v <= eph.front().txid) &&
               (dur.empty() || v <= dur.front().txid)) return;
    }
#endif
    Gap gap;
    const u64 m = oldest_snapshot(sweep ? &gap : nullptr);
    while (!eph.empty() && eph.front().txid <= m) make_reusable(eph.front().pg, eph.front().n), eph.pop_front();
    const u64 safe = std::min(m, durable_txid);
    while (!dur.empty() && dur.front().txid <= safe) make_reusable(dur.front().pg, dur.front().n), dur.pop_front();
    if (!sweep) return;
    // Only versions [born, txid) can reference a retired run. Readers
    // observed before the SC fence have no version in (last, published).
    // A reader registering after the scan sees published or newer. The
    // in-flight and durable checkpoint fences still apply independently.
    if (m < gap.published && gap.last < gap.published) {
      auto sweep_queue = [&](std::deque<Run>& q, u64 through) {
        std::erase_if(q, [&](const Run& r) {
          if (r.born <= gap.last || r.txid > through) return false;
          make_reusable(r.pg, r.n);
          return true;
        });
      };
      sweep_queue(eph, gap.published);
      sweep_queue(dur, std::min(gap.published, durable_txid));
    }
    retired = 0;
    sweep_at = std::max<size_t>(256, (eph.size() + dur.size()) / 2);
  }

  u32 find_run(u32 n) {
    if (nreusable < n) return 0;
    u32 words = (npages + 63) / 64;
    while (hint < words && !reusable.w[hint]) hint++;
    if (n == 1) return hint * 64 + static_cast<u32>(__builtin_ctzll(reusable.w[hint]));
    u32 run = 0;
    for (u32 w = hint, end = std::min(words, hint + 4096); w < end; w++) {
      u64 x = reusable.w[w];
      if (!x) {
        run = 0;
        continue;
      }
#if FASTDB_FIT
      // Check the suffix of the preceding words plus this word's prefix.
      if (run + static_cast<u32>(std::countr_one(x)) >= n) return w * 64 - run;
      if (x == UINT64_MAX) {
        run += 64;
        continue;
      }
      if (n < 64) {
        // Before each iteration a set bit starts at least len free pages.
        // Intersect two stretches, overlapping them on the last round
        // to test exactly n bits. No shift exceeds 32.
        u64 starts = x & (x >> 1);
        for (u32 len = 2; starts && len < n; len *= 2)
          starts &= starts >> std::min(len, n - len);
        if (starts) return w * 64 + static_cast<u32>(std::countr_zero(starts));
      }
      run = static_cast<u32>(std::countl_one(x));
#else
      for (u32 b = 0; b < 64; b++) {
        run = x >> b & 1 ? run + 1 : 0;
        if (run == n) return w * 64 + b - n + 1;
      }
#endif
    }
    return 0;
  }

  u32 alloc(u32 n, u32 limit) {
    u32 pg = find_run(n);
    if (pg) {
      for (u32 i = pg; i < pg + n; i++) reusable.clear(i);
      nreusable -= n;
    } else {
      if (npages + static_cast<u64>(n) > limit) return 0;
      pg = npages;
      npages += n;
      reusable.grow(npages);
      dirty.grow(npages);
    }
    for (u32 i = pg; i < pg + n; i++) dirty.set(i);
#if FASTDB_RANGES
    // Preserve the exact allocation sequence, including a private page
    // freed and reused within one transaction. Join only forward neighbors.
    if (!t_alloc.empty() && u64(t_alloc.back().pg) + t_alloc.back().n == pg)
      t_alloc.back().n += n;
    else t_alloc.push_back({pg, n});
#else
    t_alloc.push_back({0, pg, n, 0});
#endif
    priv += n;
    return pg;
  }
  u32 alloc_page(u8 type) {
    u32 pg = alloc(1, max_pages);  // has_room() made sure this cannot fail
    init_page(page(pg), type, pg, wtx);
    return pg;
  }
  bool has_room(u32 extra) {
    u64 need = 2 * kMaxDepth + 4 + static_cast<u64>(extra);
    if (npages + need <= user_pages || nreusable >= need) return true;
    // A small mapping can run out before the next amortized sweep.
    // Look for proven gaps once before reporting a capacity failure.
    if (FASTDB_GAPS) reclaim(true);
    return nreusable >= need;
  }

  void free_run(u32 pg, u32 n, u64 born) {
    if (born == wtx) make_reusable(pg, n);  // nobody else has ever seen it
    else if (FASTDB_RANGES && !t_free.empty() && t_free.back().born == born &&
             u64(t_free.back().pg) + t_free.back().n == pg) {
      // These adjacent pages have the same lifetime and are retired by
      // this transaction. The checkpoint fence treats them identically.
      t_free.back().n += n;
    } else t_free.push_back({wtx, pg, n, born});
  }

  Page* cow(u32* ref) {
    Page* p = page(*ref);
    if (p->txid == wtx) return p;
    u32 pg = alloc(1, max_pages);
    Page* q = page(pg);
    if (p->type == kCatalog) {
      memcpy(static_cast<void*>(q), p, kHdr + p->n * sizeof(Entry));
    } else {
      memcpy(static_cast<void*>(q), p, kHdr + 16u * p->n);
      memcpy(q->at(p->heap), p->at(p->heap), kPage - p->heap);
    }
    q->txid = wtx;
    q->pgno = pg;
    free_run(p->pgno, 1, p->txid);
    *ref = pg;
    return q;
  }

  // ---- transactions ----

  void begin() {
    wtx = last_txid + 1;
    wcat = cat;
    wrote = false;
    t_alloc.clear();
    t_free.clear();
    log.n = 0;
    log.add(sizeof(Rec));
    session++;
    poison = Status::Ok;
    reclaim();
  }

  void rollback() {
    for (const auto& r : t_alloc) make_reusable(r.pg, r.n);
    t_alloc.clear();
    t_free.clear();
  }

  // Everything except making it durable.
  u64 seal() {
    for (const Run& r : t_free) {
      if (FASTDB_GAPS) retired += r.n;
      if (r.born > snap_txid) {
        for (u32 i = r.pg; i < r.pg + r.n; i++) dirty.clear(i);
        eph.push_back(r);
      } else {
        dur.push_back(r);
      }
    }
    cat = wcat;
    last_txid = wtx;
    if (replaying) return 0;
    size_t len = log.n - sizeof(Rec);
    log.add((8 - log.n % 8) % 8);
    memset(log.p + sizeof(Rec) + len, 0, log.n - sizeof(Rec) - len);
    Rec r{gen, wtx, len, 0, 0};
    r.crc = chain = crc32c(crc32c(chain, &r, 24), log.p + sizeof(Rec), len);
    memcpy(log.p, &r, sizeof r);
    std::lock_guard<std::mutex> g(bm);
    if (pend.n == 0) pend.swap(log);
    else memcpy(pend.add(log.n), log.p, log.n);
    pend_end += log.n ? log.n : pend.n;
    latest = pack(last_txid, cat);
    return pend_end;
  }

  // A large append can reuse the most recently flushed storage. Transfer
  // ownership under the corresponding lock, then copy the existing prefix
  // outside both locks. Neither path waits for I/O or takes a pending record.
  void reuse_scratch(size_t need) {
    Buf spare;
    const size_t used = log.n;
    auto take = [&](Buf& idle) {
      spare.swap(idle);
      // A fresh transaction has no encoded operations. Leave its small
      // allocation available for the next group instead of freeing it.
      if (used == sizeof(Rec) && log.cap <= 2 * kPage) {
        log.n = 0;
        idle.swap(log);
      }
    };
    {
      std::unique_lock<std::mutex> f(fm, std::try_to_lock);
      if (f && !flushing && fbuf.cap >= need) take(fbuf);
    }
    if (!spare.p) {
      std::unique_lock<std::mutex> b(bm, std::try_to_lock);
      if (b && pend.n == 0 && pend.cap >= need) take(pend);
    }
    if (!spare.p) return;
    // The record header is filled by seal(), after the final operation.
    if (used > sizeof(Rec))
      memcpy(spare.p + sizeof(Rec), log.p + sizeof(Rec), used - sizeof(Rec));
    spare.n = used;
    spare.swap(log);
  }

  // Appends an operation and points k and v at the logged copies, so arguments
  // that point into pages we are about to modify stay valid.
  void log_op(u8 op, u32 table, Key* k, string_view* v) {
    wrote = true;
    nchanges++;
    if (replaying) return;
    Op o{op, 0, static_cast<u16>(k->len), static_cast<u32>(v->size()), table};
    const size_t bytes = sizeof o + k->len + v->size();
    if (FASTDB_WAL_REUSE && log.n + bytes > log.cap && log.n + bytes >= (1u << 20)) reuse_scratch(log.n + bytes);
    char* d = log.add(bytes);
    memcpy(d, &o, sizeof o);
    d += sizeof o;
    if (k->ptr) {
      memcpy(d, k->ptr, k->len);
      k->ptr = d;
    } else if (k->len) {
      u64 be = Key::to_be(k->head);
      memcpy(d, &be, 8);
    }
    d += k->len;
    if (!v->empty()) memcpy(d, v->data(), v->size());
    *v = {d, v->size()};
  }

  Entry* entry(u32 id) { return entries(cow(&wcat)) + id; }
  u32 slot(Table t) const { return find_entry(page(wcat), t) ? t.id : UINT32_MAX; }

  struct Step {
    Page* p;
    u32 i;
  };

  struct ReplayValue {
    int fd;
    u64 offset;
    u32 size;
    u32& crc;
  };

  Status put(u32 id, Key k, string_view v, ReplayValue* src = nullptr) {
    size_t len = src ? src->size : v.size();
    if (id >= page(wcat)->n || k.len > kMaxKey || len > kMaxValue) return Status::Invalid;
    u32 kb = kbytes(k.len);
    u32 ov_pages = kb + len > kMaxCell ? static_cast<u32>((len + kHdr + kPage - 1) / kPage) : 0;
    if (src && (!replaying || !ov_pages)) return Status::Corrupt;
    if (!has_room(ov_pages)) return Status::Full;
    u32 ov = 0;
    if (ov_pages && !(ov = alloc(ov_pages, user_pages))) {
      // Enough free pages may still be too fragmented for the value.
      // Retry only the allocation, before writing the log or reading src.
      if (!FASTDB_GAPS) return Status::Full;
      reclaim(true);
      if (!(ov = alloc(ov_pages, user_pages))) return Status::Full;
    }
    log_op(kPut, id, &k, &v);

    u32 vfield = static_cast<u32>(len), vb = vfield;
    const char* vp = v.data();
    if (ov) {
      Page* o = page(ov);
      init_page(o, kOverflow, ov, wtx);
      o->extra = ov_pages;
      if (src) {
        if (!read_file(src->fd, src->offset, o->at(kHdr), len)) return Status::Io;
        src->crc = crc32c(src->crc, o->at(kHdr), len);
      } else {
        memcpy(o->at(kHdr), v.data(), len);
      }
      size_t end = kHdr + len;
      memset(o->at(static_cast<u32>(end)), 0, ov_pages * static_cast<size_t>(kPage) - end);
      vfield |= kOv;
      vb = 4;
      vp = reinterpret_cast<const char*>(&ov);
    }
    u32 need = 16 + kb + vb;

    // Appending in key order: skip the descent.
    App& a = app[id];
    if (a.session == session) {
      Page* p = a.leaf;
      if (p->n && gap(p) >= need && cmp(p, p->slot()[p->n - 1], k) < 0) {
        insert_cell(p, p->n, k.head, k.len, vfield, k.ptr, vp, vb);
        entries(page(wcat))[id].count++;
        return Status::Ok;
      }
    }
    a.session = 0;

    Entry* t = entry(id);
    if (!t->root) t->root = alloc_page(kLeaf);
    Step path[kMaxDepth];
    int d = 0;
    bool right = true;
    u32* ref = &t->root;
    Page* p;
    while ((p = cow(ref))->type == kInner) {
      u32 i = child_index(p, k);
      right &= i == p->n;
      path[d++] = {p, i};
      ref = child_ref(p, i);
    }
    bool eq;
    u32 pos = lower(p, k, &eq);
    if (eq) {
      Slot& s = p->slot()[pos];
      if (s.v & kOv) free_value(p, s);
      u32 old = vbytes(s.v);
      if (old >= vb) {
        if (vb) memcpy(p->at(s.off + kb), vp, vb);
        s.v = vfield;
        p->frag = static_cast<u16>(p->frag + old - vb);
        return Status::Ok;
      }
      remove_cell(p, pos);
    } else {
      t->count++;
    }
    if (make_room(p, need)) {
      insert_cell(p, pos, k.head, k.len, vfield, k.ptr, vp, vb);
      if (right) a = {session, p};
      return Status::Ok;
    }
    split(t, path, d, p, pos, Item{k.head, k.len, vfield, k.ptr, vp, vb}, right, a);
    return Status::Ok;
  }

  void free_value(const Page* p, const Slot& s) {
    u32 pg;
    memcpy(&pg, p->at(s.off + kbytes(s.klen)), 4);
    const Page* o = page(pg);
    free_run(pg, o->extra, o->txid);
  }

  static u32 collect(const Page* p, u32 pos, const Item& add, Item* it) {
    u32 n = 0;
    for (u32 i = 0; i <= p->n; i++) {
      if (i == pos) it[n++] = add;
      if (i == p->n) break;
      const Slot& s = p->slot()[i];
      u32 kb = kbytes(s.klen);
      it[n++] = {s.head, s.klen, s.v, kb ? p->at(s.off) : nullptr, p->at(s.off + kb), p->type == kLeaf ? vbytes(s.v) : 0};
    }
    return n;
  }

  static u32 middle(const Item* it, u32 n) {
    u32 total = 0, left = 0, m = 0;
    for (u32 i = 0; i < n; i++) total += it[i].size();
    while (m < n - 1 && left < total / 2) left += it[m++].size();
    return std::max(m, 1u);
  }

  void split(Entry* t, Step* path, int d, Page* p, u32 pos, Item add, bool right, App& cache) {
    alignas(8) char tmp[kPage];
    Item it[kCap / 16 + 2];
    char sep[2][kMaxKey];
    int which = 0;
    bool append = right && pos == p->n;  // in-order load: leave full pages behind

    memcpy(tmp, p, kPage);
    u32 n = collect(reinterpret_cast<Page*>(tmp), pos, add, it);
    u32 m = append ? n - 1 : middle(it, n);
    u32 rp = alloc_page(kLeaf);
    build(p, it, m);
    build(page(rp), it + m, n - m);
    // The right half is already writable. Keep ordered inserts on the fast
    // path instead of descending the tree twice just after every leaf split.
    if (right) cache = {session, page(rp)};

    // Shortest key that separates the halves. Short ones fit in the slot.
    Item up{it[m].head, it[m].klen, rp, nullptr, nullptr, 0};
    if (up.klen > 8) {
      const Item& a = it[m - 1];
      u64 be = Key::to_be(a.head);
      const char* ap = a.kp ? a.kp : reinterpret_cast<const char*>(&be);
      const char* bp = it[m].kp;
      u32 c = 0, lim = std::min(a.klen, up.klen);
      while (c < lim && ap[c] == bp[c]) c++;
      up.klen = c + 1;
      if (up.klen <= 8) {
        up.head &= ~0ull << (64 - 8 * up.klen);
      } else {
        memcpy(sep[which], bp, up.klen);
        up.kp = sep[which];
      }
    }

    for (;;) {
      if (d == 0) {
        u32 root = alloc_page(kInner);
        page(root)->extra = t->root;
        insert_cell(page(root), 0, up.head, up.klen, up.v, up.kp, nullptr, 0);
        t->root = root;
        return;
      }
      Page* q = path[--d].p;
      u32 at = path[d].i;
      if (make_room(q, up.size())) {
        insert_cell(q, at, up.head, up.klen, up.v, up.kp, nullptr, 0);
        return;
      }
      append = right && at == q->n;
      memcpy(tmp, q, kPage);
      n = collect(reinterpret_cast<Page*>(tmp), at, up, it);
      m = append ? n - 2 : std::min(middle(it, n), n - 2);
      rp = alloc_page(kInner);
      page(rp)->extra = it[m].v;
      build(q, it, m);
      build(page(rp), it + m + 1, n - m - 1);
      up = it[m];
      up.v = rp;
      if (up.kp) {
        which ^= 1;
        memcpy(sep[which], up.kp, up.klen);
        up.kp = sep[which];
      }
    }
  }

  static string_view value_at(const char* base, const Page* p, const Slot& s) {
    const char* c = p->at(s.off + kbytes(s.klen));
    if (!(s.v & kOv)) return {c, s.v};
    u32 pg;
    memcpy(&pg, c, 4);
    return {base + static_cast<u64>(pg) * kPage + kHdr, s.v & ~kOv};
  }

  template <bool Eight, bool Predict = false>
  bool point(const Page* p, const Key& k, string_view* out) const {
    auto locate = [&](bool* eq) {
      if constexpr (Eight) return point_lower<Predict>(p, k, eq);
      else return lower(p, k, eq);
    };
    bool eq;
    while (p->type == kInner) {
      u32 i = locate(&eq);
      p = page(child(p, i + eq));
      if constexpr (Predict) {
        // A clustered tree can have evenly spaced root separators.
        // A different span below the root switches off division for
        // the remaining descent. Unsigned wrap here affects only cost.
        if (p->type == kInner && p->n >= 3) {
          const Slot* s = p->slot();
          if (s[p->n - 1].head - s[0].head != (s[1].head - s[0].head) * (p->n - 1))
            return point<true>(p, k, out);
        }
      }
      // The general descent can use several slot lines. An eight-byte
      // probe often needs just one or two heads. On the specialized
      // path the extra requests cost more than the overlap they provide.
      if constexpr (FASTDB_PREFETCH && !Eight)
        for (u32 j = 0; j < 8; j++) __builtin_prefetch(p->at(64 * j));
    }
    u32 i = locate(&eq);
    if (eq && out) *out = value_at(base, p, p->slot()[i]);
    return eq;
  }

  bool get(const Page* c, u32 id, const Key& k, string_view* out) const {
    if (id >= c->n) return false;
    const auto root = entries(c)[id].root;
    if (!root) return false;
    const Page* p = page(root);
    if (!FASTDB_POINT || k.len != 8) return point<false>(p, k, out);
    if (FASTDB_POINT == 2 && regular_heads(p)) return point<true, true>(p, k, out);
    return point<true>(p, k, out);
  }

  Status del(u32 id, Key k) {
    if (id >= page(wcat)->n || k.len > kMaxKey) return Status::Invalid;
    const u32 root = entries(page(wcat))[id].root;
    if (!root) return Status::NotFound;
    u32 idx[kMaxDepth];
    int d = 0;
    const Page* cp = page(root);
    bool eq = false;
    u32 pos = 0;
    if (FASTDB_POINT && k.len == 8) {
      bool pred = FASTDB_POINT == 2 && regular_heads(cp);
      while (cp->type == kInner) {
        u32 i = (pred ? point_lower<true>(cp, k, &eq) : point_lower<false>(cp, k, &eq)) + eq;
        idx[d++] = i;
        cp = page(child(cp, i));
        if (pred && cp->type == kInner && cp->n >= 3) {
          const Slot* s = cp->slot();
          if (s[cp->n - 1].head - s[0].head != (s[1].head - s[0].head) * (cp->n - 1)) pred = false;
        }
      }
      pos = pred ? point_lower<true>(cp, k, &eq) : point_lower<false>(cp, k, &eq);
    } else {
      while (cp->type == kInner) {
        u32 i = child_index(cp, k);
        idx[d++] = i;
        cp = page(child(cp, i));
        if constexpr (FASTDB_PREFETCH)
          for (u32 j = 0; j < 8; j++) __builtin_prefetch(cp->at(64 * j));
      }
      pos = lower(cp, k, &eq);
    }
    if (!eq) return Status::NotFound;
    if (!has_room(0)) return Status::Full;
    string_view none;
    log_op(kDel, id, &k, &none);
    app[id].session = 0;

    Entry* t = entry(id);
    Step path[kMaxDepth];
    u32* ref = &t->root;
    for (int lv = 0; lv < d; lv++) {
      Page* q = cow(ref);
      path[lv] = {q, idx[lv]};
      ref = child_ref(q, idx[lv]);
    }
    Page* p = cow(ref);
    if (p->slot()[pos].v & kOv) free_value(p, p->slot()[pos]);
    remove_cell(p, pos);
    t->count--;

    // Merge pages that have become mostly empty, from the leaf upwards.
    for (; d > 0; p = path[--d].p) {
      if (used(p) >= kCap / 4) return Status::Ok;
      Page* q = path[d - 1].p;
      u32 i = path[d - 1].i;
      if (q->n == 0) continue;  // no neighbour under this parent; try to merge the parent
      u32 li = i < q->n ? i : i - 1;
      const Page* l = page(child(q, li));
      const Page* r = page(child(q, li + 1));
      const Slot sep = q->slot()[li];
      u32 total = used(l) + used(r) + (p->type == kInner ? 16 + kbytes(sep.klen) : 0);
      if (total > (p->n == 0 ? kCap : kCap * 3 / 4)) return Status::Ok;
      Page* lw = cow(child_ref(q, li));
      compact(lw);
      if (lw->type == kInner)
        insert_cell(lw, lw->n, sep.head, sep.klen, r->extra, kbytes(sep.klen) ? q->at(sep.off) : nullptr, nullptr, 0);
      for (u32 j = 0; j < r->n; j++) {
        const Slot& s = r->slot()[j];
        u32 kb = kbytes(s.klen);
        insert_cell(lw, lw->n, s.head, s.klen, s.v, r->at(s.off), r->at(s.off + kb), lw->type == kLeaf ? vbytes(s.v) : 0);
      }
      free_run(r->pgno, 1, r->txid);
      remove_cell(q, li);
    }
    while (t->root) {
      Page* r = page(t->root);
      if (r->n) break;
      u32 next = r->type == kInner ? r->extra : 0;
      free_run(r->pgno, 1, r->txid);
      t->root = next;
    }
    return Status::Ok;
  }

  Status insert(u32 id, const Key& k, string_view v) {
    if (id >= page(wcat)->n) return Status::Invalid;
    const App& a = app[id];
    bool after_all = a.session == session && a.leaf->n && cmp(a.leaf, a.leaf->slot()[a.leaf->n - 1], k) < 0;
    if (!after_all && get(page(wcat), id, k, nullptr)) return Status::Exists;
    return put(id, k, v);
  }

  void free_tree(u32 pg) {
    const Page* p = page(pg);
    if (p->type == kInner) {
      for (u32 i = 0; i <= p->n; i++) free_tree(child(p, i));
    } else {
      for (u32 i = 0; i < p->n; i++)
        if (p->slot()[i].v & kOv) free_value(p, p->slot()[i]);
    }
    free_run(pg, 1, p->txid);
  }

  Status clear(u32 id, bool drop = false) {
    if (id >= page(wcat)->n) return Status::Invalid;
    const Entry& old = entries(page(wcat))[id];
    if (!old.name[0]) return Status::Invalid;
    if (drop && old.generation == UINT32_MAX) return Status::Full;
    if (!has_room(0)) return Status::Full;
    Key k(string_view("", 0));
    string_view none;
    log_op(drop ? kDrop : kClear, id, &k, &none);
    app[id].session = 0;
    Entry* t = entry(id);
    if (t->root) free_tree(t->root);
    t->root = 0;
    t->count = 0;
    if (drop) {
      memset(t->name, 0, sizeof t->name);
      t->generation++;
    }
    return Status::Ok;
  }

  Status create_table(string_view name, Table* out) {
    if (name.empty() || name.size() >= sizeof(Entry::name) || name.find('\0') != name.npos) return Status::Invalid;
    const Page* c = page(wcat);
    // Replay visits operations in order and must make the same choice.
    u32 id = c->n;
    for (u32 i = 0; i < c->n; i++) {
      const Entry& e = entries(c)[i];
      if (name == e.name) return *out = {i, e.generation}, Status::Ok;
      if (!e.name[0] && id == c->n) id = i;
    }
    if (id == kMaxTables) return Status::Invalid;
    if (!has_room(0)) return Status::Full;
    Key k(name);
    string_view none;
    log_op(kCreate, 0, &k, &none);
    Page* w = cow(&wcat);
    Entry e{};
    if (id == w->n) w->n++;
    else e.generation = entries(w)[id].generation;
    memcpy(e.name, k.ptr, k.len);
    entries(w)[id] = e;
    *out = {id, e.generation};
    return Status::Ok;
  }

  // ---- checkpoint ----

  // Writes pages in sorted order, joining neighbours into large writes.
  struct Stage {
    Impl* d;
    char* buf;
    u32 first = 0, n = 0;
    static constexpr u32 kMax = 256;
    bool ok = true;
    void flush() {
      if (n) ok = ok && d->write_file(0, static_cast<u64>(first) * kPage, buf, static_cast<size_t>(n) * kPage);
      n = 0;
    }
    char* add(u32 pg, const void* src) {
      if (n == kMax || (n && pg != first + n)) flush();
      if (!n) first = pg;
      char* at = buf + static_cast<size_t>(n++) * kPage;
      memcpy(at, src, kPage);
      return at;
    }
  };

  Status checkpoint(bool force) {
    std::lock_guard<std::mutex> only_one(ckm);
    return checkpoint_locked(force);
  }

  Status checkpoint_locked(bool force) {
    u64 lsn;
    {
      std::lock_guard<std::mutex> g(bm);
      lsn = pend_end;
    }
    if (Status s = flush_to(lsn); s != Status::Ok) return s;  // the slow part, without wm

    std::unique_lock<std::mutex> w(wm);
    if (Status s = flush_to(pend_end); s != Status::Ok) return s;
    // A failed checkpoint may have left pages unwritten that are no longer marked
    // dirty. Another one would point at them. The last good one and the log hold
    // everything, so leave the files as they are for the next open to recover.
    if (err.load(std::memory_order_relaxed)) return Status::Io;
    if (last_txid == durable_txid && !force) return Status::Ok;
    reclaim();

    // Take the snapshot. From here until durable_txid moves, nothing in it is reused.
    const u64 S = last_txid;
    u32 fn = static_cast<u32>((kHdr + (npages + 4096ull) / 8 + 8 + kPage - 1) / kPage);
    u32 fp = alloc(fn, max_pages);
    t_alloc.clear();
    if (!fp) return Status::Full;
    for (u32 i = fp; i < fp + fn; i++) dirty.clear(i);
    if (fm_n) dur.push_back({S, fm_pg, fm_n, 0});
    fm_pg = fp;
    fm_n = fn;

    std::vector<char> fm_buf(static_cast<size_t>(fn) * kPage);
    Page* fh = reinterpret_cast<Page*>(fm_buf.data());
    init_page(fh, kFreemap, fp, S);
    fh->extra = fn;
    {
      Bits f;
      f.w.assign(reusable.w.begin(), reusable.w.begin() + (npages + 63) / 64);
      for (const auto* q : {&eph, &dur})
        for (const Run& r : *q)
          for (u32 i = r.pg; i < r.pg + r.n; i++) f.set(i);
      memcpy(fm_buf.data() + kHdr, f.w.data(), f.w.size() * 8);
    }
    fh->crc = page_crc(fh, fm_buf.size());

    std::vector<u32> list;
    for (u32 i = 0; i < (npages + 63) / 64; i++)
      for (u64 x = std::exchange(dirty.w[i], 0); x; x &= x - 1) list.push_back(i * 64 + static_cast<u32>(__builtin_ctzll(x)));

    snap_txid = S;
    Meta m{};
    memcpy(m.magic, kMagic, 8);
    m.page = kPage;
    m.version = 1;
    m.epoch = ++epoch;
    m.txid = S;
    m.salt = salt;
    m.wal_gen = ++gen;
    m.cat = cat;
    m.npages = npages;
    m.fm_pg = fp;
    m.fm_n = fn;
    m.crc = crc32c(~0u, &m, offsetof(Meta, crc));
    wal_off.store(0, std::memory_order_relaxed);
    chain = chain_seed(gen);
    w.unlock();

    bool ok = true;
    struct stat st;
    u64 size = static_cast<u64>(m.npages) * kPage;
    if (fstat(fd, &st) != 0) ok = false;
    if (ok && static_cast<u64>(st.st_size) < size) {
      ok = ftruncate(fd, static_cast<off_t>(size)) == 0;
      if (opt.observer) opt.observer->on_resize(0, size);
    }
    // Each overflow page has its own list entry. This is an upper bound
    // on the number of pages that Stage::add can accumulate before a flush.
    size_t batch = FASTDB_STAGE ? std::min<size_t>(list.size(), Stage::kMax) : Stage::kMax;
    std::vector<char> buf(batch * kPage);
    Stage out{this, buf.data()};
    for (size_t i = 0; i < list.size() && out.ok;) {
      const Page* p = page(list[i]);
      u32 run = p->type == kOverflow ? p->extra : 1;
      u32 crc = page_crc(p, static_cast<size_t>(run) * kPage);
      memcpy(out.add(list[i], p) + offsetof(Page, crc), &crc, 4);
      for (u32 j = 1; j < run; j++) out.add(list[i] + j, p->at(0) + static_cast<size_t>(j) * kPage);
      i += run;
    }
    out.flush();
    ok = ok && out.ok && write_file(0, static_cast<u64>(fp) * kPage, fm_buf.data(), fm_buf.size()) && sync_file(0);
    char block[kPage] = {};
    memcpy(block, &m, sizeof m);
    ok = ok && write_file(0, (m.epoch & 1) * kPage, block, kPage) && sync_file(0);

    w.lock();
    if (!ok) return err.store(true), Status::Io;
    durable_txid = S;
    durable_npages = m.npages;
    ckpts++;
    if (priv * kPage > opt.memory_limit) trim();
    return Status::Ok;
  }

  Status backup(const std::string& dest) {
    if (readonly) return Status::Invalid;
    if (dest.empty() || dest.find('\0') != dest.npos) return Status::Invalid;
    const auto slash = dest.rfind('/');
    const std::string dir = slash == dest.npos ? "." : dest.substr(0, slash + 1);
    const std::string name = slash == dest.npos ? dest : dest.substr(slash + 1);
    if (name.empty() || name == "." || name == "..") return Status::Invalid;

    int dst_dir = ::open(dir.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    if (dst_dir < 0) return Status::Io;
    struct DirGuard {
      int fd;
      ~DirGuard() {
        if (fd >= 0) ::close(fd);
      }
    } dg{dst_dir};

    // Refuse to overwrite an existing destination or land next to orphan WALs.
    struct stat st;
    if (::fstatat(dst_dir, name.c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0) return Status::Exists;
    if (errno != ENOENT) return Status::Io;
    for (const char* s : {"-log0", "-log1"}) {
      std::string log = name + s;
      if (::fstatat(dst_dir, log.c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0) return Status::Exists;
      if (errno != ENOENT) return Status::Io;
    }

    // Hold ckm across checkpoint and file copy so fd stays immutable while
    // concurrent readers and writers continue against memory and the WAL.
    std::lock_guard<std::mutex> only_one(ckm);
    if (Status s = checkpoint_locked(false); s != Status::Ok) return s;
    u64 bytes = 0;
    {
      std::lock_guard<std::mutex> w(wm);
      if (err.load(std::memory_order_relaxed)) return Status::Io;
      bytes = static_cast<u64>(durable_npages) * kPage;
    }
    if (bytes < 3 * kPage) return Status::Corrupt;

    std::string tmp_name;
    int out = -1;
    for (int tries = 0; tries < 64 && out < 0; tries++) {
      u64 seq = backup_seq.fetch_add(1, std::memory_order_relaxed);
      tmp_name = "." + name + ".backup." + std::to_string(getpid()) + "." + std::to_string(seq);
      out = ::openat(dst_dir, tmp_name.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
      if (out < 0 && errno != EEXIST) return Status::Io;
    }
    if (out < 0) return Status::Io;

    auto cleanup_tmp = [&] {
      if (out >= 0) ::close(out), out = -1;
      ::unlinkat(dst_dir, tmp_name.c_str(), 0);
    };

    constexpr size_t kChunk = 256 * 1024;
    std::vector<char> buf(std::min<u64>(bytes, kChunk));
    u64 off = 0;
    while (off < bytes) {
      size_t n = static_cast<size_t>(std::min<u64>(bytes - off, buf.size()));
      if (!read_file(fd, off, buf.data(), n)) return cleanup_tmp(), Status::Io;
      const char* p = buf.data();
      size_t rem = n;
      while (rem) {
        ssize_t r = ::write(out, p, rem);
        if (r < 0 && errno == EINTR) continue;
        if (r <= 0) return cleanup_tmp(), Status::Io;
        p += r;
        rem -= static_cast<size_t>(r);
      }
      off += n;
    }
    if (!full_sync(out)) return cleanup_tmp(), Status::Io;
    if (::close(out) != 0) {
      out = -1;
      ::unlinkat(dst_dir, tmp_name.c_str(), 0);
      return Status::Io;
    }
    out = -1;

    if (::linkat(dst_dir, tmp_name.c_str(), dst_dir, name.c_str(), 0) != 0) {
      int e = errno;
      ::unlinkat(dst_dir, tmp_name.c_str(), 0);
      return e == EEXIST ? Status::Exists : Status::Io;
    }
    ::unlinkat(dst_dir, tmp_name.c_str(), 0);
    if (!sync_dir(dst_dir, true)) return Status::Io;
    return Status::Ok;
  }

  // Swaps written pages in memory for the identical ones in the file, so the OS
  // can evict them. Readers may be using them: the kernel replaces a mapping
  // atomically, and both copies hold the same bytes. ThreadSanitizer cannot see
  // that, so tests/threads.cc turns trimming off under it. Skips pages the file does not hold: those changed since the
  // snapshot, and freed ones that an open snapshot may still be reading.
  void trim() {
    std::vector<u64> skip(dirty.w.begin(), dirty.w.begin() + (npages + 63) / 64);
    for (const Run& r : eph)
      for (u32 i = r.pg; i < r.pg + r.n; i++) skip[i / 64] |= 1ull << (i % 64);
    u32 g = static_cast<u32>(os_page / kPage), end = npages / g * g, kept = 0;
    struct stat st;
    if (fstat(fd, &st) != 0) return;
    end = std::min<u32>(end, static_cast<u32>(static_cast<u64>(st.st_size) / kPage / g * g));
    auto blocked = [&](u32 pg) {
      for (u32 i = pg; i < pg + g; i++)
        if (skip[i / 64] >> (i % 64) & 1) return true;
      return false;
    };
    for (u32 a = 0; a < end;) {
      u32 b = a;
      while (b < end && !blocked(b)) b += g;
      if (b - a >= 64) {
        void* at = base + static_cast<u64>(a) * kPage;
        if (mmap(at, static_cast<size_t>(b - a) * kPage, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_FIXED | MAP_NORESERVE, fd,
                 static_cast<off_t>(a) * kPage) == MAP_FAILED)
          abort();  // the old mapping is already gone; nothing safe is left to do
      } else {
        kept += b - a;
      }
      a = b;
      while (a < end && blocked(a)) a += g, kept += g;
    }
    priv = kept;
  }

  void background() {
    std::unique_lock<std::mutex> l(cm);
    for (;;) {
      ccv.wait(l, [&] { return want || stop; });
      if (stop) return;
      want = false;
      l.unlock();
      if (wal_off.load(std::memory_order_relaxed) > opt.checkpoint_bytes) (void)checkpoint(false);  // a failure is remembered in err
      l.lock();
    }
  }

  // ---- checking ----

  struct Walk {
    Impl* d;
    Bits seen;
    u64 pages = 0, count = 0;
    int leaf_depth = -1;
    bool crc;
  };

  bool claim(Walk& w, u32 pg, u32 n) {
    if (pg < 2 || static_cast<u64>(pg) + n > npages) return false;
    for (u32 i = pg; i < pg + n; i++) {
      if (w.seen.get(i)) return false;
      w.seen.set(i);
    }
    w.pages += n;
    return true;
  }

  bool walk(Walk& w, u32 pg, const Key* lo, const Key* hi, int depth) {
    if (depth >= kMaxDepth || !claim(w, pg, 1)) return false;
    const Page* p = page(pg);
    if ((p->type != kLeaf && p->type != kInner) || p->pgno != pg) return false;
    if (w.crc && page_crc(p, kPage) != p->crc) return false;
    if (p->heap > kPage || kHdr + 16u * p->n > p->heap) return false;
    u32 cells = 0;
    auto key_of = [&](u32 i) {
      const Slot& s = p->slot()[i];
      Key k(0);
      k.head = s.head;
      k.len = s.klen;
      k.ptr = s.klen > 8 ? p->at(s.off) : nullptr;
      return k;
    };
    for (u32 i = 0; i < p->n; i++) {
      const Slot& s = p->slot()[i];
      u32 z = cell_size(p, s);
      cells += z;
      if (z && (s.off < p->heap || s.off + z > kPage)) return false;
      if (s.klen > 8) {
        u64 h;
        memcpy(&h, p->at(s.off), 8);
        if (Key::to_be(h) != s.head) return false;
      }
      Key k = key_of(i);
      if (i && cmp(p, p->slot()[i - 1], k) >= 0) return false;
      if (lo && cmp(p, s, *lo) < 0) return false;
      if (hi && cmp(p, s, *hi) >= 0) return false;
      if (p->type == kLeaf && (s.v & kOv)) {
        u32 o;
        memcpy(&o, p->at(s.off + kbytes(s.klen)), 4);
        u32 len = s.v & ~kOv, run = (len + kHdr + kPage - 1) / kPage;
        if (!claim(w, o, run)) return false;
        const Page* q = page(o);
        if (q->type != kOverflow || q->extra != run || q->pgno != o) return false;
        if (w.crc && page_crc(q, static_cast<size_t>(run) * kPage) != q->crc) return false;
      }
    }
    if (cells + p->frag != kPage - p->heap) return false;
    if (p->type == kLeaf) {
      if (w.leaf_depth < 0) w.leaf_depth = depth;
      w.count += p->n;
      return w.leaf_depth == depth;
    }
    for (u32 i = 0; i <= p->n; i++) {
      Key a(0), b(0);
      if (i) a = key_of(i - 1);
      if (i < p->n) b = key_of(i);
      if (!walk(w, child(p, i), i ? &a : lo, i < p->n ? &b : hi, depth + 1)) return false;
    }
    return true;
  }

  // Every page must be in exactly one place: a tree, a free list, or metadata.
  Status verify(bool crc) {
    Walk w{this, {}, 0, 0, -1, crc};
    w.seen.grow(npages);
    const Page* c = page(cat);
    if (!claim(w, cat, 1) || c->type != kCatalog || c->pgno != cat || c->n > kMaxTables) return Status::Corrupt;
    if (crc && page_crc(c, kPage) != c->crc) return Status::Corrupt;
    for (u32 i = 0; i < c->n; i++) {
      const Entry& e = entries(c)[i];
      if (!memchr(e.name, 0, sizeof e.name)) return Status::Corrupt;
      if (!e.name[0] && (e.root || e.count || !e.generation)) return Status::Corrupt;
      w.count = 0;
      w.leaf_depth = -1;
      if (e.root && !walk(w, e.root, nullptr, nullptr, 0)) return Status::Corrupt;
      if (w.count != e.count) return Status::Corrupt;
    }
    if (fm_n && !claim(w, fm_pg, fm_n)) return Status::Corrupt;
    for (const auto* q : {&eph, &dur})
      for (const Run& r : *q)
        if (!claim(w, r.pg, r.n)) return Status::Corrupt;
    u64 free = 0;
    for (u32 i = 0; i < npages; i++)
      if (reusable.get(i)) {
        free++;
        if (w.seen.get(i)) return Status::Corrupt;
      }
    return free == nreusable && w.pages + free + 2 == npages ? Status::Ok : Status::Corrupt;
  }

  // ---- open and close ----

  static bool read_file(int f, u64 off, void* data, size_t n) {
    char* p = static_cast<char*>(data);
    while (n) {
      ssize_t r = pread(f, p, n, static_cast<off_t>(off));
      if (r < 0 && errno == EINTR) continue;
      if (r <= 0) return false;
      p += r, off += static_cast<u64>(r), n -= static_cast<size_t>(r);
    }
    return true;
  }

  Status load(u64 size, bool* fresh) {
    char blocks[2 * kPage] = {};
    if (size && !read_file(fd, 0, blocks, std::min<u64>(size, sizeof blocks))) return Status::Io;
    Meta best{};
    bool found = false;
    for (int i = 0; i < 2; i++) {
      Meta m;
      memcpy(&m, blocks + i * kPage, sizeof m);
      if (memcmp(m.magic, kMagic, 8) || m.crc != crc32c(~0u, &m, offsetof(Meta, crc))) continue;
      if (m.page != kPage || m.version != 1) continue;
      if (!found || m.epoch > best.epoch) best = m, found = true;
    }
    if (!found) {
      // All zeros: a crash before the first checkpoint, so nothing was ever committed.
      for (char c : blocks)
        if (c) return Status::Corrupt;
      *fresh = true;
      return Status::Ok;
    }
    const Meta& m = best;
    if (static_cast<u64>(m.npages) * kPage > size || m.npages > max_pages) return m.npages > max_pages ? Status::Full : Status::Corrupt;
    if (m.cat < 2 || m.cat >= m.npages || m.fm_pg < 2 || static_cast<u64>(m.fm_pg) + m.fm_n > m.npages) return Status::Corrupt;
    u64 len = (static_cast<u64>(m.npages) * kPage + os_page - 1) & ~(os_page - 1);
    if (mmap(base, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_FIXED | MAP_NORESERVE, fd, 0) == MAP_FAILED) return Status::Io;

    std::vector<char> fb(static_cast<size_t>(m.fm_n) * kPage);
    if (!read_file(fd, static_cast<u64>(m.fm_pg) * kPage, fb.data(), fb.size())) return Status::Io;
    const Page* fh = reinterpret_cast<const Page*>(fb.data());
    if (fb.size() < kHdr + (m.npages + 63) / 64 * 8 || fh->type != kFreemap || page_crc(fh, fb.size()) != fh->crc) return Status::Corrupt;
    npages = m.npages;
    durable_npages = m.npages;
    reusable.grow(npages);
    dirty.grow(npages);
    memcpy(reusable.w.data(), fb.data() + kHdr, (npages + 63) / 64 * 8);
    for (u64 x : reusable.w) nreusable += static_cast<u64>(__builtin_popcountll(x));
    cat = m.cat;
    fm_pg = m.fm_pg;
    fm_n = m.fm_n;
    epoch = m.epoch;
    salt = m.salt;
    gen = m.wal_gen;
    last_txid = snap_txid = durable_txid = m.txid;
    if (page(cat)->type != kCatalog || page(cat)->pgno != cat) return Status::Corrupt;
    return opt.check_on_open ? verify(true) : Status::Ok;
  }

  Status replay_record(string_view record) {
    while (!record.empty()) {
      Op op;
      if (record.size() < sizeof op) return Status::Corrupt;
      memcpy(&op, record.data(), sizeof op);
      record.remove_prefix(sizeof op);
      if (record.size() < static_cast<u64>(op.klen) + op.vlen) return Status::Corrupt;
      string_view k = record.substr(0, op.klen);
      string_view v = record.substr(op.klen, op.vlen);
      record.remove_prefix(static_cast<size_t>(op.klen) + op.vlen);
      Table created;
      Status s;
      if (op.op == kPut) s = put(op.table, k, v);
      else if (op.op == kDel) s = del(op.table, k);
      else if (op.op == kCreate) s = create_table(k, &created);
      else if (op.op == kClear) s = clear(op.table);
      else if (op.op == kDrop) s = clear(op.table, true);
      else return Status::Corrupt;
      if (s != Status::Ok) return s;
    }
    return Status::Ok;
  }

  static constexpr size_t kWindow = 256 * 1024;

  // The whole record already passed its chained CRC. Parse it again in
  // bounded windows, reading very large values into private overflow pages.
  // Check this second read too. A short read or any discrepancy aborts open
  // and rolls back the entire private recovery transaction.
  Status replay_large(int f, u64 off, u64 len, char* buf, u32 crc, u32 expected) {
    string_view bytes;
    size_t window = kWindow;
    while (len) {
      auto ensure = [&](size_t n) {
        if (bytes.size() >= n) return true;
        size_t keep = bytes.size();
        if (keep) memmove(buf, bytes.data(), keep);
        bytes = {buf, std::min<u64>(std::max(n, window), len)};
        window = kWindow;
        return read_file(f, off + keep, buf + keep, bytes.size() - keep);
      };
      Op op;
      if (len < sizeof op) return Status::Corrupt;
      if (!ensure(sizeof op)) return Status::Io;
      memcpy(&op, bytes.data(), sizeof op);
      const size_t prefix = sizeof op + op.klen;
      const size_t size = prefix + static_cast<size_t>(op.vlen);
      if (size > len || op.klen > kMaxKey || op.vlen > kMaxValue) return Status::Corrupt;
      const bool direct = size > kWindow;
      const size_t take = direct ? prefix : size;
      if (!ensure(take)) return Status::Io;
      crc = crc32c(crc, bytes.data(), take);
      if (direct) {
        if (op.op != kPut) return Status::Corrupt;
        ReplayValue src{f, off + prefix, op.vlen, crc};
        Status s = put(op.table, bytes.substr(sizeof op, op.klen), {}, &src);
        if (s != Status::Ok) return s;
        bytes = {};
        window = sizeof op + kMaxKey;  // avoid duplicating a window of the next large value
      } else {
        Status s = replay_record(bytes.substr(0, size));
        if (s != Status::Ok) return s;
        bytes.remove_prefix(size);
      }
      off += size;
      len -= size;
    }
    return crc == expected ? Status::Ok : Status::Corrupt;
  }

  // Only a complete, checksummed prefix may affect the private pages.
  // Nothing reaches disk until checkpoint. Keep small records single-pass.
  Status replay_log(u64 g, Buf& scratch, u64& next) {
    int f = wal[g & 1].fd;
    struct stat st;
    if (fstat(f, &st) != 0) return Status::Io;
    u64 size = static_cast<u64>(st.st_size);
    u32 c = chain_seed(g);
    for (u64 off = 0; off + sizeof(Rec) <= size;) {
      Rec r;
      if (!read_file(f, off, &r, sizeof r)) return Status::Io;
      if (r.gen != g || r.txid != next || !r.len || r.len > size - off - sizeof r) break;
      scratch.n = 0;
      const u32 header = crc32c(c, &r, 24);
      // A second read is worthwhile under memory pressure. Otherwise keep
      // the one-pass path even for moderately large transactions.
      if (FASTDB_STREAM && r.len > 4 * kWindow && r.len > opt.memory_limit / 4) {
        char* data = scratch.add(kWindow);
        c = header;
        for (u64 i = 0; i < r.len; i += kWindow) {
          const size_t n = std::min<u64>(kWindow, r.len - i);
          if (!read_file(f, off + sizeof r + i, data, n)) return Status::Io;
          c = crc32c(c, data, n);
        }
        if (c != r.crc) break;
        Status s = replay_large(f, off + sizeof r, r.len, data, header, c);
        if (s != Status::Ok) return s;
      } else {
        char* data = scratch.add(r.len);
        if (!read_file(f, off + sizeof r, data, r.len)) return Status::Io;
        c = crc32c(header, data, r.len);
        if (c != r.crc) break;
        if (Status s = replay_record({data, r.len}); s != Status::Ok) return s;
      }
      off += (sizeof r + r.len + 7) & ~7ull;
      ++next;
    }
    return Status::Ok;
  }

  Status replay() {
    Buf scratch;
    u64 next = last_txid + 1;
    replaying = true;
    begin();
    Status s = replay_log(gen, scratch, next);
    if (s == Status::Ok) s = replay_log(gen + 1, scratch, next);
    if (s == Status::Ok && wrote) {
      // Recovery is one private transaction. Its new pages all postdate
      // the checkpoint. Only the catalog exposes the final version to readers.
      wtx = next - 1;
      page(wcat)->txid = wtx;
      seal();
    } else {
      rollback();
    }
    replaying = false;
    ++gen;  // the next checkpoint moves past both files we just read
    return s;
  }

  Status open_all(const std::string& path) {
    os_page = std::max<u64>(static_cast<u64>(sysconf(_SC_PAGESIZE)), kPage);
    opt.map_size = std::min<u64>(opt.map_size, (1ull << 32) * kPage - (1ull << 30)) & ~(os_page - 1);
    if (opt.map_size < (1 << 20)) return Status::Invalid;
    max_pages = static_cast<u32>(opt.map_size / kPage);
    user_pages = max_pages - max_pages / 8192 - 64;  // space for the free map itself

    if (path.empty() || path.find('\0') != path.npos) return Status::Invalid;
    // Resolve the parent once (and canonicalize an existing symlink target) so
    // a later chdir or symlink alias cannot split or misdirect WAL files.
    auto split_open_dir = [&](const std::string& p) -> Status {
      const auto slash = p.rfind('/');
      const std::string dir = slash == p.npos ? "." : p.substr(0, slash + 1);
      filename = slash == p.npos ? p : p.substr(slash + 1);
      if (filename.empty() || filename == "." || filename == "..") return Status::Invalid;
      int dfd = ::open(dir.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
      if (dfd < 0) return Status::Io;
      if (parent_fd >= 0) ::close(parent_fd);
      parent_fd = dfd;
      return Status::Ok;
    };
    if (Status s = split_open_dir(path); s != Status::Ok) return s;
    fd = ::openat(parent_fd, filename.c_str(), O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600);
    if (fd < 0 && errno == ELOOP) {
      // path itself is a symlink. Follow only an existing target so WAL files
      // live beside the real database; refuse dangling links and symlink loops.
      char* resolved = realpath(path.c_str(), nullptr);
      if (!resolved) return Status::Invalid;
      std::string canonical(resolved);
      free(resolved);
      if (Status s = split_open_dir(canonical); s != Status::Ok) return s;
      fd = ::openat(parent_fd, filename.c_str(), O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600);
      if (fd < 0 && errno == ELOOP) return Status::Invalid;
    }
    if (fd < 0) return Status::Io;
    struct stat st;
    if (fstat(fd, &st) != 0) return Status::Io;
    if (!S_ISREG(st.st_mode)) return Status::Invalid;
    // Hold flock on a separate unmapped fd on the same inode. On Linux, an
    // mmapped fd can stay referenced briefly in async VMA teardown after SIGKILL,
    // keeping FL_FLOCK alive past waitpid().
    lock_fd = ::openat(parent_fd, filename.c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (lock_fd < 0) return Status::Io;
    struct stat lst;
    if (fstat(lock_fd, &lst) != 0) return Status::Io;
    if (lst.st_dev != st.st_dev || lst.st_ino != st.st_ino) return Status::Io;
    while (flock(lock_fd, LOCK_EX | LOCK_NB) != 0) {
      if (errno == EINTR) continue;
      return (errno == EWOULDBLOCK || errno == EAGAIN) ? Status::Locked : Status::Io;
    }
    void* m = mmap(nullptr, opt.map_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (m == MAP_FAILED) return Status::Io;
    base = static_cast<char*>(m);
#if defined(__linux__)
    madvise(base, opt.map_size, MADV_HUGEPAGE);
#endif
    bool fresh = st.st_size == 0;
    if (!fresh)
      if (Status s = load(static_cast<u64>(st.st_size), &fresh); s != Status::Ok) return s;

    bool had_wal = false;
    for (int i = 0; i < 2; i++) {
      std::string p = filename + (i ? "-log1" : "-log0");
      struct stat wst;
      had_wal |= ::fstatat(parent_fd, p.c_str(), &wst, AT_SYMLINK_NOFOLLOW) == 0;
      wal[i].fd = ::openat(parent_fd, p.c_str(), O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600);
      if (wal[i].fd < 0) return errno == ELOOP ? Status::Invalid : Status::Io;
      if (fstat(wal[i].fd, &st) != 0) return Status::Io;
      if (!S_ISREG(st.st_mode)) return Status::Invalid;
      // A new database cannot have written a log before its first durable
      // checkpoint. Preserve orphaned logs rather than overwriting them.
      if (fresh && st.st_size != 0) return Status::Corrupt;
      wal[i].cap = static_cast<u64>(st.st_size);
#if FASTDB_USE_WAL_ADVICE
      wal[i].covered = wal[i].cap;  // avoid scheduling reads of recovered data
#endif
    }
    if (!sync_dir(parent_fd, opt.sync == Sync::Full)) return Status::Io;

    if (fresh) {
      if (getentropy(&salt, sizeof salt) != 0) return Status::Io;
      npages = 3;
      reusable.grow(npages);
      dirty.grow(npages);
      cat = 2;
      init_page(page(2), kCatalog, 2, 0);
      dirty.set(2);
    } else if (had_wal) {
      if (Status s = replay(); s != Status::Ok) return s;
    }
    latest = pack(last_txid, cat);
    published.store(latest);
    chain = chain_seed(gen);
    // After an unclean stop, start a new log generation so that leftovers from
    // the old one can never be mistaken for new records.
    if (fresh || had_wal)
      if (Status s = checkpoint(true); s != Status::Ok) return s;
    bg = std::thread([this] { background(); });
    return Status::Ok;
  }

  Status open_readonly(const std::string& path) {
    readonly = true;
    os_page = std::max<u64>(static_cast<u64>(sysconf(_SC_PAGESIZE)), kPage);
    opt.map_size = std::min<u64>(opt.map_size, (1ull << 32) * kPage - (1ull << 30)) & ~(os_page - 1);
    if (opt.map_size < (1 << 20)) return Status::Invalid;
    max_pages = static_cast<u32>(opt.map_size / kPage);
    user_pages = max_pages - max_pages / 8192 - 64;

    if (path.empty() || path.find('\0') != path.npos) return Status::Invalid;
    auto split_open_dir = [&](const std::string& p) -> Status {
      const auto slash = p.rfind('/');
      const std::string dir = slash == p.npos ? "." : p.substr(0, slash + 1);
      filename = slash == p.npos ? p : p.substr(slash + 1);
      if (filename.empty() || filename == "." || filename == "..") return Status::Invalid;
      int dfd = ::open(dir.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
      if (dfd < 0) return Status::Io;
      if (parent_fd >= 0) ::close(parent_fd);
      parent_fd = dfd;
      return Status::Ok;
    };
    if (Status s = split_open_dir(path); s != Status::Ok) return s;
    fd = ::openat(parent_fd, filename.c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0 && errno == ELOOP) {
      char* resolved = realpath(path.c_str(), nullptr);
      if (!resolved) return Status::Invalid;
      std::string canonical(resolved);
      free(resolved);
      if (Status s = split_open_dir(canonical); s != Status::Ok) return s;
      fd = ::openat(parent_fd, filename.c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
      if (fd < 0 && errno == ELOOP) return Status::Invalid;
    }
    if (fd < 0) return errno == ENOENT ? Status::NotFound : Status::Io;
    struct stat st;
    if (fstat(fd, &st) != 0) return Status::Io;
    if (!S_ISREG(st.st_mode)) return Status::Invalid;

    void* mem = mmap(nullptr, opt.map_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (mem == MAP_FAILED) return Status::Io;
    base = static_cast<char*>(mem);

    // Copy the last durable checkpoint into private anonymous RAM and check
    // every reachable page's CRC32C. Retry if a live writer rotates meta mid-read.
    for (int attempt = 0; attempt < 5; attempt++) {
      if (fstat(fd, &st) != 0) return Status::Io;
      const u64 size = static_cast<u64>(st.st_size);
      if (size < 2 * kPage) return Status::Corrupt;
      char blocks[2 * kPage] = {};
      if (!read_file(fd, 0, blocks, sizeof blocks)) return Status::Io;
      Meta best{};
      bool found = false;
      for (int i = 0; i < 2; i++) {
        Meta m;
        memcpy(&m, blocks + i * kPage, sizeof m);
        if (memcmp(m.magic, kMagic, 8) || m.crc != crc32c(~0u, &m, offsetof(Meta, crc))) continue;
        if (m.page != kPage || m.version != 1) continue;
        if (!found || m.epoch > best.epoch) best = m, found = true;
      }
      auto meta_changed = [&] {
        char after[2 * kPage] = {};
        if (!read_file(fd, 0, after, sizeof after)) return true;
        return memcmp(blocks, after, sizeof blocks) != 0;
      };
      if (!found) {
        if (attempt < 4 && meta_changed()) { usleep(2000); continue; }
        return Status::Corrupt;
      }
      const Meta& m = best;
      if (m.npages > max_pages) return Status::Full;
      if (m.npages < 3 || static_cast<u64>(m.npages) * kPage > size ||
          m.cat < 2 || m.cat >= m.npages || m.fm_pg < 2 || static_cast<u64>(m.fm_pg) + m.fm_n > m.npages) {
        if (attempt < 4 && meta_changed()) { usleep(2000); continue; }
        return Status::Corrupt;
      }
      const u64 bytes = static_cast<u64>(m.npages) * kPage;
      if (!read_file(fd, 0, base, bytes)) {
        if (attempt < 4 && meta_changed()) { usleep(2000); continue; }
        return Status::Io;
      }
      const char* fb = base + static_cast<u64>(m.fm_pg) * kPage;
      const size_t flen = static_cast<size_t>(m.fm_n) * kPage;
      const Page* fh = reinterpret_cast<const Page*>(fb);
      bool ok = flen >= kHdr + (m.npages + 63) / 64 * 8 && fh->type == kFreemap && page_crc(fh, flen) == fh->crc;
      if (ok) {
        npages = durable_npages = m.npages;
        reusable.w.clear();
        reusable.grow(npages);
        nreusable = 0;
        memcpy(reusable.w.data(), fb + kHdr, (npages + 63) / 64 * 8);
        for (u64 x : reusable.w) nreusable += static_cast<u64>(__builtin_popcountll(x));
        cat = m.cat;
        fm_pg = m.fm_pg;
        fm_n = m.fm_n;
        epoch = m.epoch;
        salt = m.salt;
        gen = m.wal_gen;
        last_txid = snap_txid = durable_txid = m.txid;
        ok = page(cat)->type == kCatalog && page(cat)->pgno == cat && verify(true) == Status::Ok;
      }
      char after[2 * kPage] = {};
      if (!read_file(fd, 0, after, sizeof after)) return Status::Io;
      const bool slot_intact = memcmp(blocks + (m.epoch & 1) * kPage, after + (m.epoch & 1) * kPage, kPage) == 0;
      if (ok && slot_intact) {
        latest = pack(last_txid, cat);
        published.store(latest);
        ::close(fd);
        fd = -1;
        ::close(parent_fd);
        parent_fd = -1;
        return Status::Ok;
      }
      if (memcmp(blocks, after, sizeof blocks) == 0) return Status::Corrupt;
      usleep(2000);
    }
    return Status::Conflict;
  }

  void close_all() {
    if (bg.joinable()) {
      {
        std::lock_guard<std::mutex> g(cm);
        stop = true;
      }
      ccv.notify_all();
      bg.join();
      if (checkpoint(false) == Status::Ok)  // the file now holds everything
        for (const char* s : {"-log0", "-log1"}) ::unlinkat(parent_fd, (filename + s).c_str(), 0);
    }
    for (Wal& w : wal) {
      if (w.map) munmap(w.map, w.cap);
      if (w.fd >= 0) ::close(w.fd);
    }
    if (base) munmap(base, opt.map_size);
    if (fd >= 0) ::close(fd);
    if (lock_fd >= 0) ::close(lock_fd);
    if (parent_fd >= 0) ::close(parent_fd);
    for (ReaderBlock* b = overflow.load(); b;) {
      ReaderBlock* next = b->next;
      delete b;
      b = next;
    }
  }
};

}  // namespace detail

using namespace detail;

// ---- Cursor ----------------------------------------------------------------

static inline const Page* at(const char* base, u32 pg) {
  return reinterpret_cast<const Page*>(base + static_cast<u64>(pg) * kPage);
}

static int cmp_keys(const Key& a, const Key& b) {
  if (a.head != b.head) return a.head < b.head ? -1 : 1;
  if (a.len > 8 && b.len > 8)
    if (int c = memcmp(a.ptr + 8, b.ptr + 8, std::min(a.len, b.len) - 8)) return c;
  return a.len < b.len ? -1 : a.len > b.len;
}

Cursor::Cursor(const char* base, u32 root, const Key* lo, const Key* hi)
    : base_(base), root_(root), has_lo_(lo), has_hi_(hi), lo_(lo ? *lo : Key(0)), hi_(hi ? *hi : Key(0)) {
  if (lo && hi && cmp_keys(*lo, *hi) >= 0) root_ = 0;
}

static inline u32 bound_lower(const Page* p, const Key& k, bool* eq) {
  if (!FASTDB_POINT || k.len != 8) return lower(p, k, eq);
  const Slot* s = p->slot();
  // On a secondary index the query can be the entire group prefix.
  // The first slot has no predecessor that could also match it.
  if (p->n && s[0].head == k.head && s[0].klen >= 8)
    return *eq = s[0].klen == 8, 0;
  if (FASTDB_POINT == 2 && regular_heads(p)) return point_lower<true>(p, k, eq);
  return point_lower<false>(p, k, eq);
}

static inline u32 bound_child(const Page* p, const Key& k) {
  bool eq;
  const u32 i = bound_lower(p, k, &eq);
  return i + eq;
}

// Clips the leaf to the range once, so that stepping within it needs no checks.
void Cursor::enter(const Page* p) {
  const Slot* s = p->slot();
  page_ = p;
  beg_ = s;
  end_ = s + p->n;
  more_left_ = more_right_ = true;
  if (!p->n) return;
  bool eq;
  if (has_hi_ && cmp(p, end_[-1], hi_) >= 0) end_ = s + bound_lower(p, hi_, &eq), more_right_ = false;
  if (has_lo_ && cmp(p, s[0], lo_) < 0) beg_ = s + bound_lower(p, lo_, &eq), more_left_ = false;
}
void Cursor::descend_left(u32 pg) {
  for (;;) {
    const Page* p = at(base_, pg);
    if (p->type == kLeaf) return enter(p);
    lv_[depth_++] = {p, 0};
    pg = p->extra;
  }
}
void Cursor::descend_right(u32 pg) {
  for (;;) {
    const Page* p = at(base_, pg);
    if (p->type == kLeaf) return enter(p);
    lv_[depth_++] = {p, p->n};
    pg = child(p, p->n);
  }
}
const Page* Cursor::descend_to(const Key& k) {
  const Page* p = at(base_, root_);
  while (p->type == kInner) {
    u32 i = bound_child(p, k);
    lv_[depth_++] = {p, i};
    p = at(base_, child(p, i));
  }
  enter(p);
  return p;
}
bool Cursor::forward() {
  while (more_right_) {
    while (depth_ > 0 && lv_[depth_ - 1].i == lv_[depth_ - 1].p->n) depth_--;
    if (depth_ == 0) break;
    Level& l = lv_[depth_ - 1];
    l.i++;
    if (l.i < l.p->n) {
      const Page* next = at(base_, child(l.p, l.i + 1));
      if constexpr (FASTDB_PREFETCH)
        for (u32 i = 0; i < 4; i++) __builtin_prefetch(next->at(64 * i));
    }
    descend_left(child(l.p, l.i));
    if (beg_ != end_) return cur_ = beg_, true;
  }
  return cur_ = nullptr, false;
}
bool Cursor::backward() {
  while (more_left_) {
    while (depth_ > 0 && lv_[depth_ - 1].i == 0) depth_--;
    if (depth_ == 0) break;
    Level& l = lv_[depth_ - 1];
    l.i--;
    descend_right(child(l.p, l.i));
    if (beg_ != end_) return cur_ = end_ - 1, true;
  }
  return cur_ = nullptr, false;
}
bool Cursor::first() {
#if !FASTDB_CURSOR
  if (has_lo_) return seek(lo_);
#endif
  depth_ = 0;
  cur_ = nullptr;
  if (!root_) return false;
  // descend_to calls enter, which already clips both bounds.
  if (has_lo_) descend_to(lo_);
  else descend_left(root_);
  return beg_ != end_ ? (cur_ = beg_, true) : forward();
}
bool Cursor::last() {
#if !FASTDB_CURSOR
  if (has_hi_) return seek_before(hi_);
#endif
  depth_ = 0;
  cur_ = nullptr;
  if (!root_) return false;
  if (has_hi_) descend_to(hi_);
  else descend_right(root_);
  return beg_ != end_ ? (cur_ = end_ - 1, true) : backward();
}
bool Cursor::seek(Key k) {
  depth_ = 0;
  cur_ = nullptr;
  if (!root_) return false;
  if (has_lo_ && cmp_keys(k, lo_) < 0) k = lo_;
  const Page* p = descend_to(k);
  bool eq;
  cur_ = std::max(beg_, p->slot() + bound_lower(p, k, &eq));
  return cur_ < end_ || forward();
}
bool Cursor::seek_before(Key k) {
  depth_ = 0;
  cur_ = nullptr;
  if (!root_) return false;
  if (has_hi_ && cmp_keys(k, hi_) > 0) k = hi_;
  const Page* p = descend_to(k);
  bool eq;
  cur_ = std::min(end_, p->slot() + bound_lower(p, k, &eq));
  return cur_ > beg_ ? (--cur_, true) : backward();
}
uint64_t Cursor::remaining() {
  u64 n = 0;
#if FASTDB_CURSOR
  if (!cur_) return 0;
  do {
    n += static_cast<u64>(end_ - cur_);
    if (!more_right_ || depth_ == 0) break;
    // The lowest parent has only leaf children. The current slot was
    // in range, so every later leaf satisfies lo. Child j is strictly
    // below separator j. Only count a whole sibling when that separator
    // is <= hi, or there is no hi. Let forward() clip uncertain leaves.
    Level& l = lv_[depth_ - 1];
    while (l.i < l.p->n && (!has_hi_ || (l.i + 1 < l.p->n &&
           cmp(l.p, l.p->slot()[l.i + 1], hi_) <= 0)))
      n += at(base_, child(l.p, ++l.i))->n;
  } while (forward());
  cur_ = nullptr;
#else
  for (bool more = cur_; more; more = forward()) n += static_cast<u64>(end_ - cur_);
#endif
  return n;
}

// Interior cache hits need only the parent. At a boundary, consult the
// cached leaf only if the available parent separator leaves a possible hit.
const Page* Lookup::leaf(const Key& k) {
  if (!root_) return nullptr;
  if (inner_ < 0) {  // the first time, find out how deep the tree is on the way down
    const Page* p = at(base_, root_);
    for (inner_ = 0; p->type == kInner; inner_++) {
      parent_ = p;
      at_ = bound_child(p, k);
      p = at(base_, child(p, at_));
    }
    return p;
  }
  if (inner_ == 0) return at(base_, root_);
  const bool same = at_ && at_ < parent_->n &&
                    cmp(parent_, parent_->slot()[at_ - 1], k) <= 0 &&
                    cmp(parent_, parent_->slot()[at_], k) > 0;
  const Page* p;
  if (same) {
    p = at(base_, child(parent_, at_));
    if constexpr (FASTDB_EDGES) return p;  // avoid repeating prefetches on a cache hit
  } else {
    if constexpr (FASTDB_EDGES) {
      // At either edge, one parent fence is missing. Check the other
      // fence first, then use the leaf's own first or last key as a
      // sufficient bound. Gaps outside it still descend from the root.
      if (!at_ && parent_->n && cmp(parent_, parent_->slot()[0], k) > 0) {
        const Page* leaf = at(base_, parent_->extra);
        if (leaf->n && cmp(leaf, leaf->slot()[0], k) <= 0) return leaf;
      } else if (at_ && at_ == parent_->n && cmp(parent_, parent_->slot()[at_ - 1], k) <= 0) {
        const Page* leaf = at(base_, child(parent_, at_));
        if (leaf->n && cmp(leaf, leaf->slot()[leaf->n - 1], k) >= 0) return leaf;
      }
    }
    p = at(base_, root_);
    const bool predict = FASTDB_POINT == 2 && k.len == 8 && regular_heads(p);
    for (int d = 0; d < inner_; d++) {
      parent_ = p;
      // Strict inequalities only. Equal padded heads need full routing.
      if (FASTDB_EDGES && p->n && k.head < p->slot()[0].head) at_ = 0;
      else if (FASTDB_EDGES && p->n && k.head > p->slot()[p->n - 1].head) at_ = p->n;
      else if (FASTDB_POINT && k.len == 8) {
        bool eq;
        const u32 i = predict ? point_lower<true>(p, k, &eq) : point_lower<false>(p, k, &eq);
        at_ = i + eq;
      } else at_ = child_index(p, k);
      p = at(base_, child(p, at_));
    }
  }
  if constexpr (FASTDB_PREFETCH)
    for (u32 l = 0; l < 8; l++) __builtin_prefetch(p->at(64 * l));
  return p;
}
bool Lookup::find(const Page* p, const Key& k, string_view* out) const {
  if (!p) return false;
  bool eq;
  u32 i = bound_lower(p, k, &eq);
  if (eq && out) *out = Impl::value_at(base_, p, p->slot()[i]);
  return eq;
}

// A locality hint only. Each key is still routed through the checked parent
// interval in leaf(), even for mixed lengths, duplicates or shuffled input.
static inline bool nearby(const Key& a, const Key& b) {
  u64 x = a.head, y = b.head;
  if (x == y && a.len == b.len && a.len > 8) {
    x = window(a.ptr+a.len-8);
    y = window(b.ptr+b.len-8);
  }
  return std::max(x,y)-std::min(x,y) <= 128;
}

[[gnu::noinline]] static Status lookup_one(Lookup& lookup, const Key& key,
    std::optional<string_view>& value) {
  string_view v;
  if (lookup.get(key, &v)) value = v;
  else value.reset();
  return Status::Ok;
}

// Keep the one-key path independent of the scratch array and traversal.
template <bool Predict>
[[gnu::noinline]] static Status lookup_batch(Lookup& lookup, const char* base, const Page* root,
    std::span<const Key> keys, std::span<std::optional<string_view>> values) {
  auto locate = [](const Page* p, const Key& k, bool* eq) {
    if (FASTDB_POINT && k.len == 8) return point_lower<Predict>(p, k, eq);
    return lower(p, k, eq);
  };
  constexpr size_t width = 32;
  const Page* pages[width];
  while (!keys.empty()) {
    const size_t n = std::min(width, keys.size());
    if (!FASTDB_BATCH || n < 4 || nearby(keys[0],keys[n-1])) {
      for (size_t i = 0; i < n; ++i) pages[i] = lookup.leaf(keys[i]);
    } else {
      // All leaves have equal depth. Issue the chosen loads for one level
      // across the entire group before following the first pointer again.
      std::fill_n(pages,n,root);
      while (pages[0]->type == kInner) {
        const Page* previous = nullptr;
        for (size_t i = 0; i < n; ++i) {
          const Page* p = pages[i];
          bool eq;
          const u32 pos = locate(p, keys[i], &eq);
          pages[i] = at(base, child(p, pos + eq));
          if (FASTDB_PREFETCH && keys[i].len > 8 && pages[i] != previous) {
            static_assert(FASTDB_BATCH_LINES >= 0 && FASTDB_BATCH_LINES <= 32);
            for (int j = 0; j < FASTDB_BATCH_LINES; ++j) __builtin_prefetch(pages[i]->at(128*j));
            previous = pages[i];
          }
        }
      }
    }
    for (size_t i = 0; i < n; ++i) {
      bool eq;
      const auto* p = pages[i];
      const u32 j = locate(p, keys[i], &eq);
      if (eq) values[i] = Impl::value_at(base, p, p->slot()[j]);
      else values[i].reset();
    }
    keys = keys.subspan(n);
    values = values.subspan(n);
  }
  return Status::Ok;
}

Status Lookup::get_many(std::span<const Key> keys, std::span<std::optional<string_view>> values) {
  if (values.size() != keys.size()) return Status::Invalid;
  if (keys.empty()) return Status::Ok;
  if (!root_) {
    std::fill(values.begin(), values.end(), std::nullopt);
    return Status::Ok;
  }
  if (FASTDB_POINT && keys.size() == 1) return lookup_one(*this, keys.front(), values.front());
  // Select once. Check individual lengths and ranks even in mixed batches.
  const Page* root = at(base_, root_);
  if (FASTDB_POINT == 2 && keys.front().len == 8 && regular_heads(root))
    return lookup_batch<true>(*this, base_, root, keys, values);
  return lookup_batch<false>(*this, base_, root, keys, values);
}

// ---- transactions ----------------------------------------------------------

ReadTxn::ReadTxn(Impl* d, ReaderSlot* slot)
    : d_(d), cat_(d->page(static_cast<u32>(d->published.load()))), slot_(slot) {
  slot_->bind(cat_->txid);
}
void ReadTxn::end() {
  if (d_) slot_->release();
  d_ = nullptr;
}
bool ReadTxn::get(Table t, Key k, string_view* out) const { return find_entry(cat_, t) && d_->get(cat_, t.id, k, out); }
static u64 count_of(const Page* c, Table t) {
  const Entry* e = find_entry(c, t);
  return e ? e->count : 0;
}
uint64_t ReadTxn::count(Table t) const { return count_of(cat_, t); }
static u32 root_of(const Page* c, Table t) {
  const Entry* e = find_entry(c, t);
  return e ? e->root : 0;
}
static bool find_table(const Page* c, string_view name, Table* out) {
  if (name.empty()) return false;
  for (u32 i = 0; i < c->n; i++)
    if (name == entries(c)[i].name) return *out = {i, entries(c)[i].generation}, true;
  return false;
}
Cursor ReadTxn::cursor(Table t, const Key* lo, const Key* hi) const { return Cursor(d_->base, root_of(cat_, t), lo, hi); }
Lookup ReadTxn::lookup(Table t) const { return Lookup(d_->base, root_of(cat_, t)); }
bool ReadTxn::table(string_view name, Table* out) const { return find_table(cat_, name, out); }
bool ReadTxn::table_at(uint32_t index, string_view* name, Table* out) const {
  if (!d_ || !cat_) return false;
  uint32_t seen = 0;
  for (u32 i = 0; i < cat_->n; i++) {
    const Entry& e = entries(cat_)[i];
    if (!e.name[0]) continue;
    if (seen++ == index) {
      if (name) *name = e.name;
      if (out) *out = {i, e.generation};
      return true;
    }
  }
  return false;
}
bool WriteTxn::find_table(string_view name, Table* out) const {
  return d_ && fastdb::find_table(d_->page(d_->wcat), name, out);
}
uint64_t ReadTxn::version() const { return cat_->txid; }

Status WriteTxn::put(Table t, Key k, string_view v) {
  return d_ && !d_->readonly ? d_->put(d_->slot(t), k, v) : Status::Invalid;
}
Status WriteTxn::del(Table t, Key k) {
  return d_ && !d_->readonly ? d_->del(d_->slot(t), k) : Status::Invalid;
}
bool WriteTxn::get(Table t, Key k, string_view* out) const { return d_ && d_->get(d_->page(d_->wcat), d_->slot(t), k, out); }
bool WriteTxn::mapped(string_view bytes) const {
  return d_ && !bytes.empty() &&
         reinterpret_cast<uintptr_t>(bytes.data()) - reinterpret_cast<uintptr_t>(d_->base) < d_->opt.map_size;
}
uint64_t WriteTxn::count(Table t) const { return d_ ? count_of(d_->page(d_->wcat), t) : 0; }
Cursor WriteTxn::cursor(Table t, const Key* lo, const Key* hi) const {
  return Cursor(d_->base, root_of(d_->page(d_->wcat), t), lo, hi);
}
Lookup WriteTxn::lookup(Table t) const { return Lookup(d_->base, root_of(d_->page(d_->wcat), t)); }
Status WriteTxn::insert(Table t, Key k, string_view v) {
  return d_ && !d_->readonly ? d_->insert(d_->slot(t), k, v) : Status::Invalid;
}
Status WriteTxn::clear(Table t) { return d_ && !d_->readonly ? d_->clear(d_->slot(t)) : Status::Invalid; }
Status WriteTxn::drop(Table t) { return d_ && !d_->readonly ? d_->clear(d_->slot(t), true) : Status::Invalid; }
Status WriteTxn::table(string_view name, Table* out) {
  return d_ && !d_->readonly ? d_->create_table(name, out) : Status::Invalid;
}
uint64_t WriteTxn::changes() const { return d_->nchanges; }
void WriteTxn::fail(Status s) {
  if (d_ && d_->poison == Status::Ok) d_->poison = s;
}
Status WriteTxn::commit() {
  if (!d_) return Status::Invalid;
  Impl* d = std::exchange(d_, nullptr);
  if (d->readonly) {
    d->wm.unlock();
    return Status::Invalid;
  }
  if (d->poison != Status::Ok || d->err.load(std::memory_order_relaxed)) {
    Status s = d->poison != Status::Ok ? d->poison : Status::Io;
    d->rollback();
    d->wm.unlock();
    return s;
  }
  // A writer sees earlier sealed changes while their group sync is in flight.
  // Even a no-op (such as an exact retry) must wait for that log position.
  u64 lsn = d->wrote ? d->seal() : d->pend_end;
  d->wm.unlock();
  Status s = d->flush_to(lsn);
  if (d->wal_off.load(std::memory_order_relaxed) > d->opt.checkpoint_bytes) {
    std::lock_guard<std::mutex> g(d->cm);
    if (!d->want) d->want = true, d->ccv.notify_one();
  }
  return s;
}
void WriteTxn::abort() {
  if (!d_) return;
  if (!d_->readonly) d_->rollback();
  d_->wm.unlock();
  d_ = nullptr;
}

// ---- Db --------------------------------------------------------------------

Status Db::open(const std::string& path, const Options& opt, std::unique_ptr<Db>* out) {
  Impl* d = new Impl;
  d->opt = opt;
  Status s = d->open_all(path);
  if (s != Status::Ok) {
    d->close_all();
    delete d;
    return s;
  }
  out->reset(new Db(d));
  return Status::Ok;
}
Status Db::open_readonly_checkpoint(const std::string& path, const Options& opt, std::unique_ptr<Db>* out) {
  Impl* d = new Impl;
  d->opt = opt;
  Status s = d->open_readonly(path);
  if (s != Status::Ok) {
    d->close_all();
    delete d;
    return s;
  }
  out->reset(new Db(d));
  return Status::Ok;
}
Db::~Db() {
  d_->close_all();
  delete d_;
}

ReadTxn Db::read() { return ReadTxn(d_, d_->pin(true)); }
Sync Db::sync_mode() const { return d_->opt.sync; }
bool Db::read_only() const { return d_->readonly; }
std::optional<ReadTxn> Db::try_read() {
  if (auto* slot = d_->pin(false)) return ReadTxn(d_, slot);
  return std::nullopt;
}

WriteTxn Db::write() {
  if (d_->readonly) {
    d_->wm.lock();
    d_->wcat = d_->cat;
    d_->wrote = false;
    d_->nchanges = 0;
    d_->poison = Status::Invalid;
    return WriteTxn(d_);
  }
  // If the log is far past its limit, wait for a checkpoint instead of letting it grow.
  if (d_->wal_off.load(std::memory_order_relaxed) > 4 * d_->opt.checkpoint_bytes) (void)d_->checkpoint(false);
  d_->wm.lock();
  d_->begin();
  return WriteTxn(d_);
}

Status Db::table(string_view name, Table* out) {
  if (read().table(name, out)) return Status::Ok;
  if (d_->readonly) return Status::Invalid;
  WriteTxn w = write();
  Status s = w.table(name, out);
  return s == Status::Ok ? w.commit() : s;
}

Status Db::checkpoint() { return d_->readonly ? Status::Invalid : d_->checkpoint(false); }
Status Db::backup(const std::string& path) { return d_->backup(path); }

Status Db::compact_to(const std::string& dest) {
  if (dest.empty() || dest.find('\0') != dest.npos) return Status::Invalid;
  const auto slash = dest.rfind('/');
  const std::string dir = slash == dest.npos ? "." : dest.substr(0, slash + 1);
  const std::string name = slash == dest.npos ? dest : dest.substr(slash + 1);
  if (name.empty() || name == "." || name == "..") return Status::Invalid;

  char* resolved_dir = realpath(dir.c_str(), nullptr);
  if (!resolved_dir) return Status::Io;
  std::string abs_dir(resolved_dir);
  free(resolved_dir);

  int dst_dir = ::open(abs_dir.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
  if (dst_dir < 0) return Status::Io;
  struct DirGuard {
    int fd;
    ~DirGuard() {
      if (fd >= 0) ::close(fd);
    }
  } dg{dst_dir};

  struct stat st;
  if (::fstatat(dst_dir, name.c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0) return Status::Exists;
  if (errno != ENOENT) return Status::Io;
  for (const char* s : {"-log0", "-log1"}) {
    std::string log = name + s;
    if (::fstatat(dst_dir, log.c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0) return Status::Exists;
    if (errno != ENOENT) return Status::Io;
  }

  std::string stage_name;
  for (int tries = 0; tries < 64; tries++) {
    u64 seq = d_->backup_seq.fetch_add(1, std::memory_order_relaxed);
    std::string cand = "." + name + ".compact." + std::to_string(getpid()) + "." + std::to_string(seq);
    if (::mkdirat(dst_dir, cand.c_str(), 0700) == 0) {
      stage_name = std::move(cand);
      break;
    }
    if (errno != EEXIST) return Status::Io;
  }
  if (stage_name.empty()) return Status::Io;

  int stage_dir = ::openat(dst_dir, stage_name.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
  if (stage_dir < 0) {
    ::unlinkat(dst_dir, stage_name.c_str(), AT_REMOVEDIR);
    return Status::Io;
  }
  const std::string stage_db = abs_dir + "/" + stage_name + "/compacted.db";
  auto cleanup_stage = [&] {
    for (const char* f : {"compacted.db", "compacted.db-log0", "compacted.db-log1"})
      ::unlinkat(stage_dir, f, 0);
    ::close(stage_dir);
    stage_dir = -1;
    ::unlinkat(dst_dir, stage_name.c_str(), AT_REMOVEDIR);
  };

  // Pin a snapshot so concurrent readers and writers continue unblocked.
  ReadTxn r = read();
  std::unique_ptr<Db> dst;
  Options opt = d_->opt;
  opt.sync = Sync::Normal;
  opt.check_on_open = false;
  opt.observer = nullptr;
  Status s = Db::open(stage_db, opt, &dst);
  if (s != Status::Ok) return r.end(), cleanup_stage(), s;

  constexpr size_t kBatchRows = 4096;
  constexpr size_t kBatchBytes = 16u << 20;
  std::string_view tname;
  Table src_t;
  for (uint32_t ti = 0; r.table_at(ti, &tname, &src_t); ti++) {
    Table dst_t;
    std::optional<WriteTxn> w;
    w.emplace(dst->write());
    s = w->table(tname, &dst_t);
    if (s != Status::Ok) return w.reset(), dst.reset(), r.end(), cleanup_stage(), s;
    Cursor cur = r.cursor(src_t);
    size_t rows = 0, bytes = 0;
    for (bool ok = cur.first(); ok; ok = cur.next()) {
      string_view k = cur.key();
      string_view v = cur.value();
      s = w->put(dst_t, Key(k), v);
      if (s != Status::Ok) return w.reset(), dst.reset(), r.end(), cleanup_stage(), s;
      rows++;
      bytes += k.size() + v.size();
      if (rows >= kBatchRows || bytes >= kBatchBytes) {
        s = w->commit();
        w.reset();
        if (s != Status::Ok) return dst.reset(), r.end(), cleanup_stage(), s;
        w.emplace(dst->write());
        rows = bytes = 0;
      }
    }
    s = w->commit();
    w.reset();
    if (s != Status::Ok) return dst.reset(), r.end(), cleanup_stage(), s;
  }
  r.end();

  if ((s = dst->verify()) != Status::Ok) return dst.reset(), cleanup_stage(), s;
  if ((s = dst->checkpoint()) != Status::Ok) return dst.reset(), cleanup_stage(), s;
  dst.reset();  // runs final durable checkpoint + F_FULLFSYNC and removes WALs

  if (::linkat(stage_dir, "compacted.db", dst_dir, name.c_str(), 0) != 0) {
    int e = errno;
    cleanup_stage();
    return e == EEXIST ? Status::Exists : Status::Io;
  }
  cleanup_stage();
  if (!Impl::sync_dir(dst_dir, true)) return Status::Io;
  return Status::Ok;
}
Status Db::verify() {
  std::lock_guard<std::mutex> l(d_->wm);
  return d_->verify(false);
}
Stats Db::stats() {
  std::lock_guard<std::mutex> l(d_->wm);
  u64 visible = d_->page(static_cast<u32>(d_->published.load()))->txid;
  return {visible, d_->npages, d_->nreusable, d_->wal_off.load(), d_->ckpts};
}

}  // namespace fastdb
