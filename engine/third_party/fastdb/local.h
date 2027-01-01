// Optional application storage on top of typed.h. A single WriteTxn may append
// the event, save the result, and update the agent's memory as one durable step.
// All timestamps use caller-supplied units. Views borrow their transaction.
#pragma once

#include <cmath>
#include "typed.h"

#ifndef FASTDB_VECTOR_ROWS
#define FASTDB_VECTOR_ROWS 6
#endif

#ifndef FASTDB_PAGE_HINTS
#define FASTDB_PAGE_HINTS 1
#endif

namespace fastdb::local {

struct Record {
  std::string_view scope, key, value;
  uint64_t revision, updated_at, expires_at;
  std::string_view model;
  Packed<float> embedding;
  std::string_view source_run;
  uint64_t source_sequence;
};

struct PutOptions {
  std::optional<uint64_t> expected_revision;  // unset: replace, zero: create, otherwise compare
  uint64_t expires_at = 0;                   // zero never expires
  std::string_view model;
  Packed<float> embedding;
  std::string_view source_run;
  uint64_t source_sequence = 0;
};

struct Hit {
  Record record;
  double score;
};

struct Event {
  std::string_view scope, run;
  uint64_t sequence = 0;  // zero assigns the next number. Supply a number for retry safety.
  uint64_t time = 0;
  std::string_view kind, payload;
};

struct Appended {
  uint64_t sequence;
  bool inserted;  // false for an exact replay of a previously stored event
};

struct Batch {
  uint64_t first, last, inserted;  // inserted counts only the new suffix
};

struct Run {
  std::string_view scope, run;
  uint64_t last, pruned;  // retained events are (pruned, last]
};

class Store {
  struct Clock { uint64_t id, revision; };
  using Records = TypedTable<Record, Primary<&Record::scope, &Record::key>,
                             Index<&Record::scope, &Record::updated_at>,
                             Index<&Record::scope, &Record::expires_at>>;
  using Events = TypedTable<Event, Primary<&Event::scope, &Event::run, &Event::sequence>>;
  using Runs = TypedTable<Run, Primary<&Run::scope, &Run::run>>;
  using Clocks = TypedTable<Clock, Primary<&Clock::id>>;
  using Text = std::string_view;

 public:
  // Open once per Db, before sharing the store. All tables are installed together.
  Status open(Db& db, Text name = "local", std::string* why = nullptr) {
    Store staged;
    auto w = db.write();
    Status s = staged.open(db, w, name, why);
    if (s == Status::Ok) s = w.commit();
    if (s == Status::Ok) *this = staged;
    return s;
  }

  // Compose initialization with other tables. Use the handle outside w only
  // after a successful commit, as with TypedTable::open(WriteTxn&).
  Status open(Db& db, WriteTxn& w, Text name = "local", std::string* why = nullptr) {
    if (why) why->clear();
    if (!db.owns(w)) return fail(w, Status::Invalid);
    if (name.empty() || name.size() > 12) {
      if (why) *why = "a store name needs 1 to 12 bytes";
      return fail(w, Status::Invalid);
    }
    const std::string base(name);
    Store staged;
    Status s = staged.records_.open(w, base + ".records", why);
    if (s == Status::Ok) s = staged.events_.open(w, base + ".events", why);
    if (s == Status::Ok) s = staged.runs_.open(w, base + ".runs", why);
    if (s == Status::Ok) s = staged.clock_.open(w, base + ".clock", why);
    if (s != Status::Ok) return fail(w, s);
    if (!staged.clock_.contains(w, 0)) {
      if (staged.clock_.count(w) || staged.records_.count(w)) return fail(w, Status::Corrupt);
      if ((s = staged.clock_.insert(w, {0, 0})) != Status::Ok) return fail(w, s);
    }
    staged.db_ = &db;
    *this = staged;
    return Status::Ok;
  }

  // Open an existing store without creating or migrating tables.
  Status open_readonly(Db& db, const ReadTxn& r, Text name = "local", std::string* why = nullptr) {
    if (why) why->clear();
    if (!db.owns(r)) return Status::Invalid;
    if (name.empty() || name.size() > 12) {
      if (why) *why = "a store name needs 1 to 12 bytes";
      return Status::Invalid;
    }
    const std::string base(name);
    Store staged;
    Status s = staged.records_.open_readonly(r, base + ".records", why);
    if (s == Status::Ok) s = staged.events_.open_readonly(r, base + ".events", why);
    if (s == Status::Ok) s = staged.runs_.open_readonly(r, base + ".runs", why);
    if (s == Status::Ok) s = staged.clock_.open_readonly(r, base + ".clock", why);
    if (s != Status::Ok) return s;
    if (!staged.clock_.contains(r, 0)) return Status::Corrupt;
    staged.db_ = &db;
    *this = staged;
    return Status::Ok;
  }

  Status open_readonly(Db& db, Text name = "local", std::string* why = nullptr) {
    return open_readonly(db, db.read(), name, why);
  }

  // ---- mutable application state and memories ----

  template <class Txn>
  std::optional<Record> get(const Txn& x, Text scope, Text key, uint64_t now) const {
    if (!owns(x)) return {};
    auto row = records_.get(x, {scope, key});
    if (row && !live(*row, now)) return {};
    return row;
  }

  // A revision identifies one committed value, even across deletion and
  // recreation. All failed mutations poison w to keep multi-table steps atomic.
  Status put(WriteTxn& w, Text scope, Text key, Text value, uint64_t now,
             const PutOptions& options = {}, uint64_t* revision = nullptr) const {
    if (!owns(w) || scope.empty() || key.empty() || (options.expires_at && options.expires_at <= now))
      return fail(w, Status::Invalid);
    if (options.model.empty() != options.embedding.empty() ||
        (!options.embedding.empty() && !norm2(options.embedding))) return fail(w, Status::Invalid);
    if (options.source_run.empty() != (options.source_sequence == 0)) return fail(w, Status::Invalid);
    if (options.source_sequence && !events_.contains(w, {scope, options.source_run, options.source_sequence}))
      return fail(w, Status::NotFound);
    if (options.expected_revision) {
      auto existing = get(w, scope, key, now);
      if (*options.expected_revision != (existing ? existing->revision : 0)) return fail(w, Status::Conflict);
    }
    auto counter = clock_.get(w, 0);
    if (!counter) return fail(w, Status::Corrupt);
    if (counter->revision == UINT64_MAX) return fail(w, Status::Full);
    ++counter->revision;
    // Consume all borrowed input before the first change invalidates any views.
    Status s = records_.put(w, {scope, key, value, counter->revision, now, options.expires_at,
                                options.model, options.embedding, options.source_run, options.source_sequence});
    if (s == Status::Ok) s = clock_.put(w, *counter);
    if (s != Status::Ok) return fail(w, s);
    if (revision) *revision = counter->revision;
    return Status::Ok;
  }

  Status erase(WriteTxn& w, Text scope, Text key, uint64_t now,
               std::optional<uint64_t> expected_revision = {}) const {
    if (!owns(w) || scope.empty() || key.empty()) return fail(w, Status::Invalid);
    auto row = get(w, scope, key, now);
    if (expected_revision && (!row || row->revision != *expected_revision)) return fail(w, Status::Conflict);
    if (!row) return fail(w, Status::NotFound);
    return fail(w, records_.erase(w, {scope, key}));
  }

  template <class Txn>
  std::vector<Record> prefix(const Txn& x, Text scope, Text prefix, uint64_t now, size_t limit, Text after = {}) const {
    if (!owns(x) || !limit) return {};
    auto rows = records_.where<&Record::scope>(x, scope).starts_with(prefix);
    return visible(after.empty() || after < prefix ? rows : rows.after(after), now, limit);
  }

  template <class Txn>
  std::vector<Record> recent(const Txn& x, Text scope, uint64_t now, size_t limit) const {
    if (!owns(x) || !limit) return {};
    return visible(records_.by<&Record::scope, &Record::updated_at>(x).eq(scope).reverse(), now, limit);
  }

  // Expiration is effective at read time. This bounded, indexed sweep only
  // reclaims storage, and cannot erase another scope's records.
  Status purge_expired(WriteTxn& w, Text scope, uint64_t now, uint64_t limit, uint64_t* removed = nullptr) const {
    if (!owns(w) || scope.empty()) return fail(w, Status::Invalid);
    auto due = records_.by<&Record::scope, &Record::expires_at>(w).eq(scope).after(0).through(now);
    uint64_t count = 0;
    for (const auto& row : due.limit(limit)) {
      Status s = records_.erase(w, {row.scope, row.key});
      if (s != Status::Ok) return fail(w, s);
      ++count;
    }
    if (removed) *removed = count;
    return Status::Ok;
  }

  // Exact cosine similarity for small local collections. Keep only the best k
  // candidates. Never mix scopes, vector spaces, dimensions or expired records.
  template <class Txn>
  Status recall(const Txn& x, Text scope, Text model, Packed<float> query, uint64_t now,
                size_t k, std::vector<Hit>* out) const {
    if (!out) return Status::Invalid;
    out->clear();
    double q = norm2(query);
    if (!owns(x) || scope.empty() || model.empty() || !q) return Status::Invalid;
    if (!k) return Status::Ok;
    auto better = [](const Hit& a, const Hit& b) {
      if (a.score != b.score) return a.score > b.score;
      if (a.record.updated_at != b.record.updated_at) return a.record.updated_at > b.record.updated_at;
      return a.record.key < b.record.key;
    };
    // Never reassociate a sum across coordinates. Each lane is a different
    // record, so both binary64 accumulators see exactly the original sequence
    // of products. Records borrow the same immutable transaction throughout.
    constexpr size_t width = FASTDB_VECTOR_ROWS;
    static_assert(width >= 1 && width <= 8);
    struct Cand { const char* emb; const char* raw_p; size_t raw_n; };
    auto consume = [&]<size_t count>(const Cand* batch) {
      double dot[count]{}, norm[count]{};
      for (size_t i = 0; i < query.size(); ++i) {
        double value = query[i];
        for (size_t j = 0; j < count; ++j) {
          float fv;
          std::memcpy(&fv, batch[j].emb + i * sizeof(float), sizeof(float));
          double v = fv;
          dot[j] += v * value;
          norm[j] += v * v;
        }
      }
      for (size_t j = 0; j < count; ++j) {
        if (!(norm[j] > 0) || !std::isfinite(norm[j])) return Status::Corrupt;
        double score = std::clamp(dot[j] / std::sqrt(norm[j] * q), -1.0, 1.0);
        // Only a strictly lower score can skip the decode. Ties still need it.
        if (out->size() == k && score < out->front().score) continue;
        Hit hit{detail::decode<Record>({batch[j].raw_p, batch[j].raw_n}), score};
        if (out->size() == k) {
          if (!better(hit, out->front())) continue;
          std::pop_heap(out->begin(), out->end(), better);
          out->pop_back();
        }
        out->push_back(hit);
        std::push_heap(out->begin(), out->end(), better);
      }
      return Status::Ok;
    };
    // Filter on the stored bytes. Decode a whole record only if it can enter
    // the heap, or if an older or newer schema wrote it.
    using L = detail::Layout<Record>;
    static_assert(L::var_before[6] == 2 && L::var_before[7] == 6);
    const size_t want_emb_bytes = query.size() * sizeof(float);
    detail::KeyBytes<520> lo, hi;
    detail::add_text(lo, scope, false);
    if (!lo.ok()) return Status::Ok;
    hi = lo;
    bool has_hi = detail::after_prefix(hi);
    Key klo = lo.key(), khi = hi.key();
    Cursor cur = x.cursor(records_.template raw<0>(), &klo, has_hi ? &khi : nullptr);
    Cand batch[width];
    size_t used = 0;
    for (bool ok = cur.first(); ok; ok = cur.next()) {
      std::string_view raw = cur.value();
      const char* emb = nullptr;
      if (raw.size() >= 2 + L::fixed) {
        uint16_t have;
        std::memcpy(&have, raw.data(), 2);
        if (have == L::fixed) {
          const char* p = raw.data() + 2;
          uint64_t exp;
          std::memcpy(&exp, p + L::offsets[5], 8);
          if (exp && exp <= now) continue;
          uint32_t v_end, m_end, e_end;
          std::memcpy(&m_end, p + L::offsets[6], 4);
          std::memcpy(&e_end, p + L::offsets[7], 4);
          const size_t total = raw.size() - 2 - L::fixed;
          if (e_end < m_end || e_end > total || e_end - m_end != want_emb_bytes) continue;
          std::memcpy(&v_end, p + L::offsets[2], 4);
          if (m_end < v_end || m_end - v_end != model.size()) continue;
          const char* var = p + L::fixed;
          if (std::memcmp(var + v_end, model.data(), model.size()) != 0) continue;
          emb = var + m_end;
        }
      }
      if (!emb) {
        Record row = detail::decode<Record>(raw);
        if (!live(row, now) || row.model != model || row.embedding.size() != query.size()) continue;
        emb = row.embedding.bytes().data();
      }
      if (width == 1) {
        Cand one{emb, raw.data(), raw.size()};
        if (auto s = consume.template operator()<1>(&one); s != Status::Ok) return s;
      } else {
        batch[used++] = {emb, raw.data(), raw.size()};
        if (used == width) {
          if (auto s = consume.template operator()<width>(batch); s != Status::Ok) return s;
          used = 0;
        }
      }
    }
    for (size_t j = 0; j < used; ++j)
      if (auto s = consume.template operator()<1>(batch + j); s != Status::Ok) return s;
    std::sort_heap(out->begin(), out->end(), better);
    return Status::Ok;
  }

  // ---- immutable, ordered execution history ----

  Status append(WriteTxn& w, Event event, Appended* result = nullptr) const {
    Batch batch;
    Status s = append_batch(w, {&event, 1}, &batch);
    if (s == Status::Ok && result) *result = {batch.first, batch.inserted != 0};
    return s;
  }

  // A contiguous slice of one run. Check all retries before making a change,
  // insert the missing suffix and advance the durable run counter just once.
  Status append_batch(WriteTxn& w, std::span<const Event> events, Batch* result = nullptr) const {
    if (!owns(w)) return fail(w, Status::Invalid);
    if (events.empty()) {
      if (result) *result = {};
      return Status::Ok;
    }
    const auto& start = events.front();
    if (start.scope.empty() || start.run.empty()) return fail(w, Status::Invalid);
    auto state = runs_.get(w, {start.scope, start.run});
    uint64_t last = state ? state->last : 0;
    uint64_t pruned = state ? state->pruned : 0;
    if (pruned > last) return fail(w, Status::Corrupt);
    if (!start.sequence && last == UINT64_MAX) return fail(w, Status::Full);
    uint64_t first = start.sequence ? start.sequence : last + 1;
    if (first <= pruned || (first > last && first - last != 1)) return fail(w, Status::Conflict);
    if (events.size() - 1 > UINT64_MAX - first) return fail(w, Status::Full);
    uint64_t end = first + (events.size() - 1);
    for (size_t i = 0; i < events.size(); ++i) {
      const Event& e = events[i];
      if (e.scope != start.scope || e.run != start.run || e.kind.empty()) return fail(w, Status::Invalid);
      uint64_t seq = first + i;
      if (e.sequence && e.sequence != seq) return fail(w, Status::Conflict);
      if (seq > last) continue;
      auto old = events_.get(w, {e.scope, e.run, seq});
      if (!old) return fail(w, Status::Corrupt);
      if (old->kind != e.kind || old->payload != e.payload || old->time != e.time)
        return fail(w, Status::Conflict);
    }

    size_t count = end > last ? size_t(end - last) : 0;
    if (count) {
      const std::string scope(start.scope), id(start.run);
      // Ordinary inputs can be consumed directly. If a later event borrows
      // a value from w, preserve it before the first insertion moves its page.
      auto suffix = events.last(count);
      std::vector<Event> stable;
      std::vector<std::string> copies;
      for (size_t i = 1; i < count; ++i) {
        bool kind = w.mapped(suffix[i].kind), payload = w.mapped(suffix[i].payload);
        if (!kind && !payload) continue;
        if (stable.empty()) {
          stable.assign(suffix.begin(), suffix.end());
          copies.reserve(count * 2);  // keep even short string addresses stable
          suffix = stable;
        }
        if (kind) stable[i].kind = copies.emplace_back(stable[i].kind);
        if (payload) stable[i].payload = copies.emplace_back(stable[i].payload);
      }
      uint64_t seq = last;
      for (const Event& e : suffix) {
        Status s = events_.insert(w, {scope, id, ++seq, e.time, e.kind, e.payload});
        if (s != Status::Ok) return fail(w, s);
      }
      Status s = runs_.put(w, {scope, id, end, pruned});
      if (s != Status::Ok) return fail(w, s);
    }
    if (result) *result = {first, end, count};
    return Status::Ok;
  }

  template <class Txn>
  std::optional<Run> run(const Txn& x, Text scope, Text id) const {
    if (!owns(x)) return {};
    return runs_.get(x, {scope, id});
  }

  template <class Txn>
  std::vector<Run> runs(const Txn& x, Text scope, Text after, size_t limit) const {
    std::vector<Run> page;
    if (!owns(x) || !limit) return page;
    for (auto r : runs_.where<&Run::scope>(x, scope).after(after).limit(limit)) page.push_back(r);
    return page;
  }

  template <class Txn>
  std::optional<Event> event(const Txn& x, Text scope, Text run, uint64_t sequence) const {
    if (!owns(x)) return {};
    return events_.get(x, {scope, run, sequence});
  }

  // Pass the last sequence that was consumed, or zero to start at the beginning.
  template <class Txn>
  std::vector<Event> replay(const Txn& x, Text scope, Text run, uint64_t after, size_t limit) const {
    std::vector<Event> page;
    if (!owns(x) || !limit) return page;
#if FASTDB_PAGE_HINTS
    auto rows = events_.where<&Event::scope, &Event::run>(x, scope, run).after(after).limit(limit);
    auto it = rows.begin();
    if (it == rows.end()) return page;
    page.reserve(detail::PageHint::available(it));
    for (; it != rows.end(); ++it) page.push_back(*it);
#else
    for (auto e : events_.where<&Event::scope, &Event::run>(x, scope, run).after(after).limit(limit))
      page.push_back(e);
#endif
    return page;
  }

  // Retire a prefix, never the sequence counter. Even a fully pruned run
  // remembers what it has accepted, including across a crash and reopen.
  Status prune(WriteTxn& w, Text scope, Text run, uint64_t through, uint64_t limit,
               uint64_t* removed = nullptr) const {
    if (!owns(w) || scope.empty() || run.empty()) return fail(w, Status::Invalid);
    if (removed) *removed = 0;
    auto state = runs_.get(w, {scope, run});
    if (state && state->pruned > state->last) return fail(w, Status::Corrupt);
    if (!state || !limit || through <= state->pruned) return Status::Ok;
    const std::string owner(scope), id(run);
    uint64_t end = std::min(through, state->last);
    uint64_t count = std::min(limit, end - state->pruned);
    if (!count) return Status::Ok;
    for (uint64_t i = 0; i < count; ++i) {
      Status s = events_.erase(w, {owner, id, state->pruned + i + 1});
      if (s != Status::Ok) return fail(w, s == Status::NotFound ? Status::Corrupt : s);
    }
    Status s = runs_.put(w, {owner, id, state->last, state->pruned + count});
    if (s != Status::Ok) return fail(w, s);
    if (removed) *removed = count;
    return Status::Ok;
  }

  // In addition to typed indexes, check counter bounds, provenance and every
  // retained run's exact sequence interval in this snapshot.
  template <class Txn>
  Status verify(const Txn& x) const {
    if (!owns(x)) return Status::Invalid;
    if (records_.verify(x) != Status::Ok || events_.verify(x) != Status::Ok ||
        runs_.verify(x) != Status::Ok || clock_.verify(x) != Status::Ok) return Status::Corrupt;
    auto clock = clock_.get(x, 0);
    if (!clock || clock_.count(x) != 1) return Status::Corrupt;
    for (const auto& r : records_.all(x)) {
      if (r.scope.empty() || r.key.empty() || !r.revision || r.revision > clock->revision || !live(r, r.updated_at) ||
          r.model.empty() != r.embedding.empty() || (!r.embedding.empty() && !norm2(r.embedding)) ||
          r.source_run.empty() != (r.source_sequence == 0)) return Status::Corrupt;
      if (r.source_sequence) {
        auto state = run(x, r.scope, r.source_run);
        if (!state || state->last < r.source_sequence) return Status::Corrupt;
      }
    }
    uint64_t count = 0;
    for (const auto& r : runs_.all(x)) {
      if (r.scope.empty() || r.run.empty() || !r.last || r.pruned > r.last) return Status::Corrupt;
      uint64_t sequence = r.pruned;
      for (const auto& e : events_.where<&Event::scope, &Event::run>(x, r.scope, r.run)) {
        if (sequence == UINT64_MAX || e.sequence != ++sequence || e.kind.empty()) return Status::Corrupt;
        ++count;
      }
      if (sequence != r.last) return Status::Corrupt;
    }
    return count == events_.count(x) ? Status::Ok : Status::Corrupt;
  }

 private:
  static bool live(const Record& r, uint64_t now) { return !r.expires_at || r.expires_at > now; }
  static double norm2(Packed<float> vector) {
    double n = 0;
    for (float v : vector) n += double(v) * v;
    return std::isfinite(n) ? n : 0;
  }
  template <class Range>
  static std::vector<Record> visible(const Range& range, uint64_t now, size_t limit) {
    std::vector<Record> rows;
    for (const auto& r : range) {
      if (live(r, now)) rows.push_back(r);
      if (rows.size() == limit) break;
    }
    return rows;
  }
  static Status fail(WriteTxn& w, Status s) {
    if (s != Status::Ok) w.fail(s);
    return s;
  }
  template <class Txn>
  bool owns(const Txn& x) const { return db_ && db_->owns(x); }

  Db* db_ = nullptr;
  Records records_;
  Events events_;
  Runs runs_;
  Clocks clock_;
};

}  // namespace fastdb::local
