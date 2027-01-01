// fastdb: an embedded, transactional, ordered storage engine in C++20.
//
//   Reads   do not wait for a writer. A ReadTxn is a frozen snapshot, and
//           values are returned as views straight into the database's memory.
//   Writes  one at a time, serialized. Concurrent commits share one disk sync.
//   Crash   every commit goes to a checksummed log first. Pages are never
//           overwritten while anything, on disk or in memory, still needs them.
//
// Limits in this version: one process at a time, no SQL, 84 tables,
// keys up to 512 bytes, values up to 1 GiB.
//
// Builds with -fno-exceptions -fno-rtti. Errors are returned as Status.
#pragma once

#include <bit>
#include <concepts>
#include <cstdint>
#include <cstring>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <type_traits>

#ifndef FASTDB_CURSOR
#define FASTDB_CURSOR 1
#endif
#ifndef FASTDB_BATCH
#define FASTDB_BATCH 1
#endif
#ifndef FASTDB_PREFETCH
#define FASTDB_PREFETCH 1
#endif

namespace fastdb {

enum class [[nodiscard]] Status : uint8_t {
  Ok,
  NotFound,
  Invalid,  // bad argument: key or value too long, unknown table, too many tables
  Full,     // Options::map_size reached; the transaction is still usable
  Io,       // a write or sync failed; the database accepts no more commits
  Corrupt,  // the file is not a fastdb database or fails its checks
  Locked,   // another process has it open
  Exists,   // the key, or a value that must be unique, is already there
  Schema,   // the table on disk does not match the one in the program
  Conflict, // an expected revision or event sequence did not match
};
const char* to_string(Status);

enum class Sync : uint8_t {
  Full,    // commit returns once it would survive a power cut
  Normal,  // survives a process crash; a power cut may lose the latest commits,
           // but never corrupts (same promise as SQLite's WAL + NORMAL)
};

// Sees every write and sync, in order, and can make them fail. Used by the tests.
struct IoObserver {
  virtual void on_write(int file, uint64_t off, const void* data, size_t len) = 0;
  virtual void on_resize(int file, uint64_t size) = 0;
  virtual void on_sync(int file) = 0;
  // Return true to act like a bad disk: a sync fails, or a write stops halfway.
  virtual bool fail(int /*file*/, bool /*sync*/) { return false; }

 protected:
  ~IoObserver() = default;
};

struct Options {
  Sync sync = Sync::Full;
  uint64_t map_size = 64ull << 30;          // largest the database can grow
  uint64_t checkpoint_bytes = 64ull << 20;  // log size that starts a checkpoint
  uint64_t memory_limit = 1ull << 30;       // written pages kept in RAM afterwards
  bool check_on_open = false;               // verify every page's checksum first
  IoObserver* observer = nullptr;
};

// A key is a byte string ordered by memcmp. Integers are stored so that they
// sort numerically. Signed values: use Key::i64 so negatives sort first.
class Key {
 public:
  template <std::integral T>
  Key(T v) : head(static_cast<uint64_t>(v)), ptr(nullptr), len(8) {}
  Key(std::string_view s) : ptr(s.data()), len(s.size() > UINT32_MAX ? UINT32_MAX : static_cast<uint32_t>(s.size())) {
    if (s.size() >= 8) {
      uint64_t x;
      std::memcpy(&x, s.data(), 8);
      head = to_be(x);
    } else {
      char b[8] = {};
      if (!s.empty()) std::memcpy(b, s.data(), s.size());
      uint64_t x;
      std::memcpy(&x, b, 8);
      head = to_be(x);
    }
  }
  Key(const char* s) : Key(std::string_view(s)) {}
  Key(const std::string& s) : Key(std::string_view(s)) {}
  static Key i64(int64_t v) { return Key(static_cast<uint64_t>(v) ^ (1ull << 63)); }

  static uint64_t to_be(uint64_t x) {
    if constexpr (std::endian::native == std::endian::little) return __builtin_bswap64(x);
    return x;
  }

  uint64_t head;    // first 8 bytes as a big-endian number, zero padded
  const char* ptr;  // null when built from an integer
  uint32_t len;
};

// Builds multi-column keys that sort column by column, as an SQL index does.
class KeyBuf {
 public:
  KeyBuf& u64(uint64_t v) {
    v = Key::to_be(v);
    b_.append(reinterpret_cast<const char*>(&v), 8);
    return *this;
  }
  KeyBuf& i64(int64_t v) { return u64(static_cast<uint64_t>(v) ^ (1ull << 63)); }
  KeyBuf& str(std::string_view s) {
    for (char c : s) {
      b_.push_back(c);
      if (c == 0) b_.push_back(static_cast<char>(0xff));
    }
    b_.append(2, '\0');
    return *this;
  }
  KeyBuf& clear() { return b_.clear(), *this; }
  operator Key() const { return Key(std::string_view(b_)); }
  std::string_view view() const { return b_; }

 private:
  std::string b_;
};

// Store and load plain structs as values.
template <class T>
  requires std::is_trivially_copyable_v<T>
std::string_view bytes_of(const T& v) {
  return {reinterpret_cast<const char*>(&v), sizeof(T)};
}
template <class T>
  requires std::is_trivially_copyable_v<T>
T load(std::string_view s) {
  T v{};
  std::memcpy(&v, s.data(), s.size() < sizeof(T) ? s.size() : sizeof(T));
  return v;
}

struct Table {
  uint32_t id = UINT32_MAX;
  uint32_t generation = 0;  // a dropped slot may later belong to a different table
};

// The page layout, here so that stepping through a table can be inlined.
namespace detail {
struct PageHint;
struct Impl;
struct ReaderSlot;
inline constexpr int kMaxDepth = 16;
inline constexpr uint32_t kPage = 4096, kHdr = 32;
inline constexpr uint32_t kMaxValue = 1u << 30;
inline constexpr uint32_t kOv = 1u << 31;  // the value lives in its own run of pages

// The first 8 key bytes sit in the slot, so a search over integer keys never
// leaves the slot array. Keys of 8 bytes or fewer are stored nowhere else.
struct Slot {
  uint64_t head;
  uint16_t off, klen;
  uint32_t v;  // leaf: value length, perhaps with kOv. inner: child page
};

struct Page {
  uint64_t txid;  // transaction that created this page
  uint32_t crc;   // filled in when written to the file
  uint32_t pgno;
  uint8_t type, pad0;
  uint16_t n;      // slots
  uint16_t heap;   // cells occupy [heap, kPage)
  uint16_t frag;   // dead bytes among them
  uint32_t extra;  // inner: leftmost child. overflow and freemap: pages in the run
  uint32_t pad1;
  Slot* slot() { return reinterpret_cast<Slot*>(reinterpret_cast<char*>(this) + kHdr); }
  const Slot* slot() const { return reinterpret_cast<const Slot*>(reinterpret_cast<const char*>(this) + kHdr); }
  char* at(uint32_t o) { return reinterpret_cast<char*>(this) + o; }
  const char* at(uint32_t o) const { return reinterpret_cast<const char*>(this) + o; }
};
static_assert(sizeof(Page) == kHdr && sizeof(Slot) == 16);
}  // namespace detail

// Walks a table in key order, or the part of it in [lo, hi). Valid while its
// transaction is open. A cursor from a WriteTxn is invalidated by any change.
class Cursor {
 public:
  bool first();
  bool last();
  bool seek(Key k);         // first entry with key >= k
  bool seek_before(Key k);  // last entry with key < k
  bool next() {
    if (!cur_) return false;
    return ++cur_ != end_ || forward();
  }
  bool prev() {
    if (!cur_) return false;
    if (cur_ == beg_) return backward();
    return --cur_, true;
  }
  bool valid() const { return cur_ != nullptr; }
  uint64_t remaining();  // counts from here to the end, and moves there

  uint64_t id() const { return cur_->head; }  // integer key
  std::string_view key() const {              // valid until the cursor moves
    if (cur_->klen > 8) return {page_->at(cur_->off), cur_->klen};
    uint64_t be = Key::to_be(cur_->head);
    std::memcpy(kb_, &be, 8);
    return {kb_, cur_->klen};
  }
  std::string_view value() const {  // valid until the transaction ends
    const char* c = page_->at(cur_->off + (cur_->klen > 8 ? cur_->klen : 0u));
    if (!(cur_->v & detail::kOv)) return {c, cur_->v};
    uint32_t pg;
    std::memcpy(&pg, c, 4);
    return {base_ + static_cast<uint64_t>(pg) * detail::kPage + detail::kHdr, cur_->v & ~detail::kOv};
  }

 private:
  friend class ReadTxn;
  friend class WriteTxn;
  friend struct detail::PageHint;
  Cursor(const char* base, uint32_t root, const Key* lo, const Key* hi);
  void enter(const detail::Page* leaf);
  void descend_left(uint32_t pg);
  void descend_right(uint32_t pg);
  const detail::Page* descend_to(const Key& k);
  bool forward();
  bool backward();
  struct Level {
    const detail::Page* p;
    uint32_t i;
  };
  const detail::Slot* cur_ = nullptr;
  const detail::Slot *beg_ = nullptr, *end_ = nullptr;  // this leaf's entries in range
  const detail::Page* page_ = nullptr;
  const char* base_;
  uint32_t root_;
  int depth_ = 0;
  bool has_lo_, has_hi_, more_left_ = false, more_right_ = false;
  mutable char kb_[8];
  Key lo_, hi_;
  Level lv_[detail::kMaxDepth];  // inner pages only
};

// Repeated gets from one table. Keys near the previous one skip the search from
// the root. Invalidated like a cursor.
//
// To read many scattered rows, call leaf() for a batch of keys, then find() for
// each: the pages are fetched side by side instead of one after another.
class Lookup {
 public:
  bool get(Key k, std::string_view* out) { return find(leaf(k), k, out); }
  const detail::Page* leaf(const Key& k);  // the page k belongs in, not yet looked at
  bool find(const detail::Page* leaf, const Key& k, std::string_view* out) const;
  // Results follow input order. A disengaged optional is a miss, distinct
  // from a present empty value. Both spans must have the same size.
  Status get_many(std::span<const Key> keys, std::span<std::optional<std::string_view>> values);

 private:
  friend class ReadTxn;
  friend class WriteTxn;
  friend struct detail::PageHint;
  Lookup(const char* base, uint32_t root) : base_(base), root_(root) {}
  const char* base_;
  uint32_t root_;
  uint32_t at_ = 0;                        // which child of parent_ was used last
  int inner_ = -1;                         // levels above the leaves, once known
  const detail::Page* parent_ = nullptr;
};

class ReadTxn {
 public:
  ReadTxn(ReadTxn&& o) noexcept : d_(o.d_), cat_(o.cat_), slot_(o.slot_) { o.d_ = nullptr; }
  ReadTxn& operator=(ReadTxn&&) = delete;
  ~ReadTxn() { end(); }
  void end();
  bool get(Table t, Key k, std::string_view* out) const;
  uint64_t count(Table t) const;
  // The bytes behind lo and hi must outlive the cursor.
  Cursor cursor(Table t, const Key* lo = nullptr, const Key* hi = nullptr) const;
  Lookup lookup(Table t) const;
  bool table(std::string_view name, Table* out) const;  // false if it does not exist
  bool table_at(uint32_t index, std::string_view* name, Table* out = nullptr) const;
  uint64_t version() const;  // id of the last transaction this snapshot includes

 private:
  friend class Db;
  ReadTxn(detail::Impl* d, detail::ReaderSlot* slot);
  detail::Impl* d_;
  const detail::Page* cat_;
  detail::ReaderSlot* slot_;
};

// Holds the writer lock until commit() or abort(). Use it on one thread.
// Destroying it without commit() discards every change.
class WriteTxn {
 public:
  WriteTxn(WriteTxn&& o) noexcept : d_(o.d_) { o.d_ = nullptr; }
  WriteTxn& operator=(WriteTxn&&) = delete;
  ~WriteTxn() { abort(); }
  Status put(Table t, Key k, std::string_view v);     // insert or replace
  Status insert(Table t, Key k, std::string_view v);  // Exists if the key is taken
  Status del(Table t, Key k);
  Status clear(Table t);  // removes every entry
  Status drop(Table t);   // also releases the name and catalog slot
  bool get(Table t, Key k, std::string_view* out) const;  // valid until the next change
  // Batch writers must copy mapped inputs they will use after another change.
  bool mapped(std::string_view bytes) const;
  uint64_t count(Table t) const;
  Cursor cursor(Table t, const Key* lo = nullptr, const Key* hi = nullptr) const;
  Lookup lookup(Table t) const;
  Status table(std::string_view name, Table* out);  // opens it, creating if needed
  bool find_table(std::string_view name, Table* out) const;  // never creates
  uint64_t changes() const;  // goes up with every change; tells when a cursor is stale
  // For code that makes several changes which belong together: after this the
  // transaction cannot be committed, and commit() returns s.
  void fail(Status s);
  // Io means the commit did not happen, and it is removed from the log so that it
  // cannot return on reopening. If the disk refuses even that, it may: reopen and
  // look before retrying.
  Status commit();
  void abort();

 private:
  friend class Db;
  explicit WriteTxn(detail::Impl* d) : d_(d) {}
  detail::Impl* d_;
};

struct Stats {
  // version refers to the snapshot visible to readers, excluding pending syncs.
  uint64_t version, pages, free_pages, log_bytes, checkpoints;
};

class Db {
 public:
  static Status open(const std::string& path, const Options& opt, std::unique_ptr<Db>* out);
  // Open an isolated, CRC-verified in-RAM snapshot of the last durable checkpoint
  // without acquiring the writer lock or touching WAL files.
  static Status open_readonly_checkpoint(const std::string& path, const Options& opt, std::unique_ptr<Db>* out);
  ~Db();  // checkpoints and leaves a single file; end every transaction first
  Db(const Db&) = delete;

  Status table(std::string_view name, Table* out);  // opens it, creating if needed
  ReadTxn read();  // grows the reader pool on demand
  Sync sync_mode() const;
  bool read_only() const;
  std::optional<ReadTxn> try_read();  // one pass over existing slots, no allocation
  WriteTxn write();
  bool owns(const ReadTxn& txn) const { return txn.d_ == d_; }
  bool owns(const WriteTxn& txn) const { return txn.d_ == d_; }
  Status checkpoint();
  Status backup(const std::string& path);  // live, single-file consistent copy; refuses overwrite
  Status compact_to(const std::string& path);  // live, dense compacted copy from a snapshot; refuses overwrite
  Status verify();  // checks every tree and that no page is lost or used twice
  Stats stats();

 private:
  explicit Db(detail::Impl* d) : d_(d) {}
  detail::Impl* d_;
};

}  // namespace fastdb
