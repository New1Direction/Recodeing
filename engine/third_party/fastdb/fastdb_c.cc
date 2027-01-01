// C11 ABI wrapper for fastdb (raw engine, local::Store, and execution::Journal).
// Builds with -fno-exceptions -fno-rtti.
#include "fastdb_c.h"

#include <cstdlib>
#include <cstring>
#include <memory>
#include <new>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "execution.h"

using namespace fastdb;

struct fastdb_db {
  std::unique_ptr<Db> db;
};

struct fastdb_read_txn {
  ReadTxn txn;
  explicit fastdb_read_txn(ReadTxn&& t) : txn(std::move(t)) {}
};

struct fastdb_write_txn {
  std::optional<WriteTxn> owned;
  WriteTxn* ptr = nullptr;
  explicit fastdb_write_txn(WriteTxn&& t) : owned(std::move(t)), ptr(&*owned) {}
  explicit fastdb_write_txn(WriteTxn* borrowed) : ptr(borrowed) {}
};

struct fastdb_cursor {
  std::string lo_buf;
  std::string hi_buf;
  Key lo_key{0};
  Key hi_key{0};
  std::optional<Cursor> cur;
};

struct fastdb_store {
  std::optional<local::Store> owned;
  const local::Store* ptr = nullptr;
};

struct fastdb_journal {
  execution::Journal journal;
  fastdb_store borrowed_store;
};

namespace {

fastdb_status_t to_c(Status s) { return static_cast<fastdb_status_t>(s); }
Status from_c_status(fastdb_status_t s) {
  if (static_cast<unsigned>(s) > static_cast<unsigned>(FASTDB_CONFLICT)) return Status::Invalid;
  return static_cast<Status>(s);
}
Table from_c(fastdb_table_t t) { return Table{t.id, t.generation}; }
fastdb_table_t to_c(Table t) { return fastdb_table_t{t.id, t.generation}; }
fastdb_slice_t to_slice(std::string_view s) { return fastdb_slice_t{s.data(), s.size()}; }

std::string_view sv(const char* data, size_t len) {
  return len ? std::string_view(data, len) : std::string_view();
}
bool valid_buf(const char* data, size_t len) { return data != nullptr || len == 0; }
bool valid_slice(fastdb_slice_t s) { return valid_buf(s.data, s.len); }
std::string_view from_slice(fastdb_slice_t s) { return sv(s.data, s.len); }

bool parse_options(const fastdb_options_t* opt, Options* out) {
  Options o{};
  if (opt) {
    if (opt->sync != FASTDB_SYNC_FULL && opt->sync != FASTDB_SYNC_NORMAL) return false;
    o.sync = opt->sync == FASTDB_SYNC_FULL ? Sync::Full : Sync::Normal;
    o.map_size = opt->map_size;
    o.checkpoint_bytes = opt->checkpoint_bytes;
    o.memory_limit = opt->memory_limit;
    o.check_on_open = opt->check_on_open != 0;
  }
  *out = o;
  return true;
}

template <class Txn>
fastdb_cursor_t* make_cursor_common(const Txn& txn, fastdb_table_t table,
                                    const fastdb_slice_t* lo, const fastdb_slice_t* hi) {
  if (lo && !valid_slice(*lo)) return nullptr;
  if (hi && !valid_slice(*hi)) return nullptr;
  auto* c = new (std::nothrow) fastdb_cursor;
  if (!c) return nullptr;
  const Key* lo_ptr = nullptr;
  const Key* hi_ptr = nullptr;
  if (lo) {
    c->lo_buf.assign(lo->data ? lo->data : "", lo->len);
    c->lo_key = Key(std::string_view(c->lo_buf));
    lo_ptr = &c->lo_key;
  }
  if (hi) {
    c->hi_buf.assign(hi->data ? hi->data : "", hi->len);
    c->hi_key = Key(std::string_view(c->hi_buf));
    hi_ptr = &c->hi_key;
  }
  c->cur.emplace(txn.cursor(from_c(table), lo_ptr, hi_ptr));
  return c;
}

void fill_record(const local::Record& r, fastdb_record_t* out) {
  out->scope = to_slice(r.scope);
  out->key = to_slice(r.key);
  out->value = to_slice(r.value);
  out->revision = r.revision;
  out->updated_at = r.updated_at;
  out->expires_at = r.expires_at;
  out->model = to_slice(r.model);
  out->embedding = r.embedding.empty() ? nullptr : reinterpret_cast<const float*>(r.embedding.bytes().data());
  out->embedding_len = r.embedding.size();
  out->source_run = to_slice(r.source_run);
  out->source_sequence = r.source_sequence;
}

void fill_event(const local::Event& e, fastdb_event_t* out) {
  out->scope = to_slice(e.scope);
  out->run = to_slice(e.run);
  out->sequence = e.sequence;
  out->time = e.time;
  out->kind = to_slice(e.kind);
  out->payload = to_slice(e.payload);
}

void fill_step(const execution::Step& s, fastdb_step_t* out) {
  out->scope = to_slice(s.scope);
  out->run = to_slice(s.run);
  out->id = to_slice(s.id);
  out->operation = to_slice(s.operation);
  out->policy = static_cast<fastdb_policy_t>(s.policy);
  out->retry_until = s.retry_until;
  out->state = static_cast<fastdb_step_state_t>(s.state);
  out->pending = s.pending ? 1 : 0;
  out->outstanding = s.outstanding ? 1 : 0;
  out->attempt = s.attempt;
  out->lease_until = s.lease_until;
  out->created_at = s.created_at;
  out->updated_at = s.updated_at;
  out->sequence = s.sequence;
  out->result = to_slice(s.result);
}

bool to_step_key(const fastdb_step_key_t* k, execution::StepKey* out) {
  if (!k || !valid_slice(k->scope) || !valid_slice(k->run) || !valid_slice(k->id)) return false;
  out->scope.assign(k->scope.data ? k->scope.data : "", k->scope.len);
  out->run.assign(k->run.data ? k->run.data : "", k->run.len);
  out->id.assign(k->id.data ? k->id.data : "", k->id.len);
  return true;
}

bool to_ticket(const fastdb_ticket_t* t, execution::Ticket* out) {
  if (!t || !to_step_key(&t->key, &out->key)) return false;
  size_t olen = strnlen(t->operation, sizeof t->operation);
  if (olen >= sizeof t->operation) return false;
  out->operation.assign(t->operation, olen);
  out->attempt = t->attempt;
  return true;
}

bool to_request(const fastdb_request_t* r, execution::Request* out) {
  if (!r || !valid_slice(r->tool) || !valid_slice(r->input)) return false;
  if (static_cast<unsigned>(r->policy) > static_cast<unsigned>(FASTDB_POLICY_IDEMPOTENT)) return false;
  out->tool = from_slice(r->tool);
  out->input = from_slice(r->input);
  out->policy = static_cast<execution::Policy>(r->policy);
  out->retry_until = r->retry_until;
  return true;
}

char* dup_bytes(std::string_view s) {
  char* p = static_cast<char*>(std::malloc(s.size() + 1));
  if (!p) return nullptr;
  if (!s.empty()) std::memcpy(p, s.data(), s.size());
  p[s.size()] = '\0';
  return p;
}

fastdb_status_t conclude_c(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                           uint64_t now, fastdb_outcome_t outcome, fastdb_slice_t value,
                           bool receipt, fastdb_apply_cb apply, void* apply_ctx) {
  if (!journal || !valid_slice(value)) return FASTDB_INVALID;
  if (outcome != FASTDB_OUTCOME_SUCCESS && outcome != FASTDB_OUTCOME_FAILURE) return FASTDB_INVALID;
  execution::Ticket t;
  if (!to_ticket(ticket, &t)) return FASTDB_INVALID;
  execution::Result res{static_cast<execution::Outcome>(outcome), from_slice(value)};
  auto fn = [&](WriteTxn& w, uint64_t seq) -> Status {
    if (!apply) return Status::Ok;
    fastdb_write_txn borrowed(&w);
    return from_c_status(apply(&borrowed, seq, apply_ctx));
  };
  Status s = receipt ? journal->journal.reconcile(t, now, res, fn)
                     : journal->journal.finish(t, now, res, fn);
  return to_c(s);
}

}  // namespace

extern "C" {

const char* fastdb_status_string(fastdb_status_t status) {
  if (static_cast<unsigned>(status) > static_cast<unsigned>(FASTDB_CONFLICT)) return "unknown";
  return to_string(static_cast<Status>(status));
}

fastdb_options_t fastdb_options_default(void) {
  Options d{};
  return fastdb_options_t{
      d.sync == Sync::Full ? FASTDB_SYNC_FULL : FASTDB_SYNC_NORMAL,
      d.map_size,
      d.checkpoint_bytes,
      d.memory_limit,
      d.check_on_open ? 1 : 0,
  };
}

fastdb_status_t fastdb_open(const char* path, const fastdb_options_t* opt, fastdb_db_t** out) {
  if (!path || !out) return FASTDB_INVALID;
  *out = nullptr;
  Options o{};
  if (!parse_options(opt, &o)) return FASTDB_INVALID;
  std::unique_ptr<Db> db;
  Status s = Db::open(path, o, &db);
  if (s != Status::Ok) return to_c(s);
  auto* h = new (std::nothrow) fastdb_db{std::move(db)};
  if (!h) return FASTDB_IO;
  *out = h;
  return FASTDB_OK;
}

fastdb_status_t fastdb_open_readonly_checkpoint(const char* path, const fastdb_options_t* opt, fastdb_db_t** out) {
  if (!path || !out) return FASTDB_INVALID;
  *out = nullptr;
  Options o{};
  if (!parse_options(opt, &o)) return FASTDB_INVALID;
  std::unique_ptr<Db> db;
  Status s = Db::open_readonly_checkpoint(path, o, &db);
  if (s != Status::Ok) return to_c(s);
  auto* h = new (std::nothrow) fastdb_db{std::move(db)};
  if (!h) return FASTDB_IO;
  *out = h;
  return FASTDB_OK;
}

void fastdb_close(fastdb_db_t* db) { delete db; }

fastdb_status_t fastdb_table(fastdb_db_t* db, const char* name, size_t name_len, fastdb_table_t* out) {
  if (!db || !out || !valid_buf(name, name_len)) return FASTDB_INVALID;
  Table t;
  Status s = db->db->table(sv(name, name_len), &t);
  if (s == Status::Ok) *out = to_c(t);
  return to_c(s);
}

fastdb_sync_t fastdb_sync_mode(const fastdb_db_t* db) {
  if (!db) return FASTDB_SYNC_FULL;
  return db->db->sync_mode() == Sync::Full ? FASTDB_SYNC_FULL : FASTDB_SYNC_NORMAL;
}

int fastdb_read_only(const fastdb_db_t* db) { return db && db->db->read_only() ? 1 : 0; }

fastdb_status_t fastdb_checkpoint(fastdb_db_t* db) {
  return db ? to_c(db->db->checkpoint()) : FASTDB_INVALID;
}

fastdb_status_t fastdb_backup(fastdb_db_t* db, const char* dest_path) {
  if (!db || !dest_path) return FASTDB_INVALID;
  return to_c(db->db->backup(dest_path));
}

fastdb_status_t fastdb_compact_to(fastdb_db_t* db, const char* dest_path) {
  if (!db || !dest_path) return FASTDB_INVALID;
  return to_c(db->db->compact_to(dest_path));
}

fastdb_status_t fastdb_verify(fastdb_db_t* db) {
  return db ? to_c(db->db->verify()) : FASTDB_INVALID;
}

fastdb_status_t fastdb_stats(fastdb_db_t* db, fastdb_stats_t* out) {
  if (!db || !out) return FASTDB_INVALID;
  Stats s = db->db->stats();
  *out = fastdb_stats_t{s.version, s.pages, s.free_pages, s.log_bytes, s.checkpoints};
  return FASTDB_OK;
}

fastdb_read_txn_t* fastdb_read_begin(fastdb_db_t* db) {
  if (!db) return nullptr;
  return new (std::nothrow) fastdb_read_txn(db->db->read());
}

fastdb_read_txn_t* fastdb_try_read_begin(fastdb_db_t* db) {
  if (!db) return nullptr;
  auto r = db->db->try_read();
  if (!r) return nullptr;
  return new (std::nothrow) fastdb_read_txn(std::move(*r));
}

void fastdb_read_end(fastdb_read_txn_t* r) { delete r; }

uint64_t fastdb_read_version(const fastdb_read_txn_t* r) { return r ? r->txn.version() : 0; }

int fastdb_read_table(const fastdb_read_txn_t* r, const char* name, size_t name_len, fastdb_table_t* out) {
  if (!r || !out || !valid_buf(name, name_len)) return 0;
  Table t;
  if (!r->txn.table(sv(name, name_len), &t)) return 0;
  *out = to_c(t);
  return 1;
}

int fastdb_read_table_at(const fastdb_read_txn_t* r, uint32_t index, fastdb_slice_t* out_name, fastdb_table_t* out) {
  if (!r) return 0;
  std::string_view name;
  Table t;
  if (!r->txn.table_at(index, &name, &t)) return 0;
  if (out_name) *out_name = to_slice(name);
  if (out) *out = to_c(t);
  return 1;
}

int fastdb_read_get(const fastdb_read_txn_t* r, fastdb_table_t table, const char* key, size_t key_len,
                    fastdb_slice_t* out_val) {
  if (!r || !valid_buf(key, key_len)) return 0;
  std::string_view v;
  if (!r->txn.get(from_c(table), Key(sv(key, key_len)), out_val ? &v : nullptr)) return 0;
  if (out_val) *out_val = to_slice(v);
  return 1;
}

uint64_t fastdb_read_count(const fastdb_read_txn_t* r, fastdb_table_t table) {
  return r ? r->txn.count(from_c(table)) : 0;
}

fastdb_write_txn_t* fastdb_write_begin(fastdb_db_t* db) {
  if (!db) return nullptr;
  return new (std::nothrow) fastdb_write_txn(db->db->write());
}

fastdb_status_t fastdb_write_table(fastdb_write_txn_t* w, const char* name, size_t name_len, fastdb_table_t* out) {
  if (!w || !w->ptr || !out || !valid_buf(name, name_len)) return FASTDB_INVALID;
  Table t;
  Status s = w->ptr->table(sv(name, name_len), &t);
  if (s == Status::Ok) *out = to_c(t);
  return to_c(s);
}

int fastdb_write_find_table(const fastdb_write_txn_t* w, const char* name, size_t name_len, fastdb_table_t* out) {
  if (!w || !w->ptr || !out || !valid_buf(name, name_len)) return 0;
  Table t;
  if (!w->ptr->find_table(sv(name, name_len), &t)) return 0;
  *out = to_c(t);
  return 1;
}

fastdb_status_t fastdb_write_put(fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len,
                                 const char* val, size_t val_len) {
  if (!w || !w->ptr || !valid_buf(key, key_len) || !valid_buf(val, val_len)) return FASTDB_INVALID;
  return to_c(w->ptr->put(from_c(table), Key(sv(key, key_len)), sv(val, val_len)));
}

fastdb_status_t fastdb_write_insert(fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len,
                                    const char* val, size_t val_len) {
  if (!w || !w->ptr || !valid_buf(key, key_len) || !valid_buf(val, val_len)) return FASTDB_INVALID;
  return to_c(w->ptr->insert(from_c(table), Key(sv(key, key_len)), sv(val, val_len)));
}

fastdb_status_t fastdb_write_del(fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len) {
  if (!w || !w->ptr || !valid_buf(key, key_len)) return FASTDB_INVALID;
  return to_c(w->ptr->del(from_c(table), Key(sv(key, key_len))));
}

fastdb_status_t fastdb_write_clear(fastdb_write_txn_t* w, fastdb_table_t table) {
  return w && w->ptr ? to_c(w->ptr->clear(from_c(table))) : FASTDB_INVALID;
}

fastdb_status_t fastdb_write_drop(fastdb_write_txn_t* w, fastdb_table_t table) {
  return w && w->ptr ? to_c(w->ptr->drop(from_c(table))) : FASTDB_INVALID;
}

int fastdb_write_get(const fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len,
                     fastdb_slice_t* out_val) {
  if (!w || !w->ptr || !valid_buf(key, key_len)) return 0;
  std::string_view v;
  if (!w->ptr->get(from_c(table), Key(sv(key, key_len)), out_val ? &v : nullptr)) return 0;
  if (out_val) *out_val = to_slice(v);
  return 1;
}

uint64_t fastdb_write_count(const fastdb_write_txn_t* w, fastdb_table_t table) {
  return w && w->ptr ? w->ptr->count(from_c(table)) : 0;
}

fastdb_status_t fastdb_write_commit(fastdb_write_txn_t* w) {
  if (!w || !w->owned) return FASTDB_INVALID;
  Status s = w->owned->commit();
  delete w;
  return to_c(s);
}

void fastdb_write_abort(fastdb_write_txn_t* w) {
  if (!w || !w->owned) return;
  w->owned->abort();
  delete w;
}

fastdb_cursor_t* fastdb_read_cursor(const fastdb_read_txn_t* r, fastdb_table_t table,
                                    const fastdb_slice_t* lo, const fastdb_slice_t* hi) {
  return r ? make_cursor_common(r->txn, table, lo, hi) : nullptr;
}

fastdb_cursor_t* fastdb_write_cursor(const fastdb_write_txn_t* w, fastdb_table_t table,
                                     const fastdb_slice_t* lo, const fastdb_slice_t* hi) {
  return w && w->ptr ? make_cursor_common(*w->ptr, table, lo, hi) : nullptr;
}

int fastdb_cursor_first(fastdb_cursor_t* c) { return c && c->cur ? (c->cur->first() ? 1 : 0) : 0; }
int fastdb_cursor_last(fastdb_cursor_t* c) { return c && c->cur ? (c->cur->last() ? 1 : 0) : 0; }
int fastdb_cursor_seek(fastdb_cursor_t* c, const char* key, size_t key_len) {
  if (!c || !c->cur || !valid_buf(key, key_len)) return 0;
  return c->cur->seek(Key(sv(key, key_len))) ? 1 : 0;
}
int fastdb_cursor_seek_before(fastdb_cursor_t* c, const char* key, size_t key_len) {
  if (!c || !c->cur || !valid_buf(key, key_len)) return 0;
  return c->cur->seek_before(Key(sv(key, key_len))) ? 1 : 0;
}
int fastdb_cursor_next(fastdb_cursor_t* c) { return c && c->cur ? (c->cur->next() ? 1 : 0) : 0; }
int fastdb_cursor_prev(fastdb_cursor_t* c) { return c && c->cur ? (c->cur->prev() ? 1 : 0) : 0; }
int fastdb_cursor_valid(const fastdb_cursor_t* c) { return c && c->cur ? (c->cur->valid() ? 1 : 0) : 0; }

fastdb_slice_t fastdb_cursor_key(const fastdb_cursor_t* c) {
  if (!c || !c->cur || !c->cur->valid()) return fastdb_slice_t{nullptr, 0};
  return to_slice(c->cur->key());
}

fastdb_slice_t fastdb_cursor_value(const fastdb_cursor_t* c) {
  if (!c || !c->cur || !c->cur->valid()) return fastdb_slice_t{nullptr, 0};
  return to_slice(c->cur->value());
}

uint64_t fastdb_cursor_remaining(fastdb_cursor_t* c) {
  return c && c->cur ? c->cur->remaining() : 0;
}

void fastdb_cursor_close(fastdb_cursor_t* c) { delete c; }

/* ---- local::Store ---- */

fastdb_status_t fastdb_store_open(fastdb_db_t* db, const char* name, size_t name_len, fastdb_store_t** out) {
  if (!db || !out || !valid_buf(name, name_len)) return FASTDB_INVALID;
  *out = nullptr;
  std::string_view n = name_len ? std::string_view(name, name_len) : std::string_view("local");
  local::Store st;
  Status s = st.open(*db->db, n);
  if (s != Status::Ok) return to_c(s);
  auto* h = new (std::nothrow) fastdb_store;
  if (!h) return FASTDB_IO;
  h->owned.emplace(std::move(st));
  h->ptr = &*h->owned;
  *out = h;
  return FASTDB_OK;
}

fastdb_status_t fastdb_store_open_readonly(fastdb_db_t* db, const char* name, size_t name_len, fastdb_store_t** out) {
  if (!db || !out || !valid_buf(name, name_len)) return FASTDB_INVALID;
  *out = nullptr;
  std::string_view n = name_len ? std::string_view(name, name_len) : std::string_view("local");
  local::Store st;
  Status s = st.open_readonly(*db->db, n);
  if (s != Status::Ok) return to_c(s);
  auto* h = new (std::nothrow) fastdb_store;
  if (!h) return FASTDB_IO;
  h->owned.emplace(std::move(st));
  h->ptr = &*h->owned;
  *out = h;
  return FASTDB_OK;
}

void fastdb_store_close(fastdb_store_t* store) {
  if (store && store->owned) delete store;
}

fastdb_status_t fastdb_store_put(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                 fastdb_slice_t scope, fastdb_slice_t key, fastdb_slice_t value,
                                 uint64_t now, const fastdb_put_options_t* opt, uint64_t* out_revision) {
  if (!store || !store->ptr || !w || !w->ptr ||
      !valid_slice(scope) || !valid_slice(key) || !valid_slice(value)) return FASTDB_INVALID;
  local::PutOptions po{};
  if (opt) {
    if (!valid_slice(opt->model) || !valid_slice(opt->source_run)) return FASTDB_INVALID;
    if (opt->embedding_len && !opt->embedding) return FASTDB_INVALID;
    if (opt->has_expected_revision) po.expected_revision = opt->expected_revision;
    po.expires_at = opt->expires_at;
    po.model = from_slice(opt->model);
    if (opt->embedding_len) po.embedding = Packed<float>(opt->embedding, opt->embedding_len);
    po.source_run = from_slice(opt->source_run);
    po.source_sequence = opt->source_sequence;
  }
  return to_c(store->ptr->put(*w->ptr, from_slice(scope), from_slice(key), from_slice(value),
                              now, po, out_revision));
}

int fastdb_store_get(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                     fastdb_slice_t scope, fastdb_slice_t key, uint64_t now, fastdb_record_t* out) {
  if (!store || !store->ptr || !r || !valid_slice(scope) || !valid_slice(key)) return 0;
  auto rec = store->ptr->get(r->txn, from_slice(scope), from_slice(key), now);
  if (!rec) return 0;
  if (out) fill_record(*rec, out);
  return 1;
}

fastdb_status_t fastdb_store_erase(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                   fastdb_slice_t scope, fastdb_slice_t key, uint64_t now,
                                   int has_expected_revision, uint64_t expected_revision) {
  if (!store || !store->ptr || !w || !w->ptr || !valid_slice(scope) || !valid_slice(key)) return FASTDB_INVALID;
  std::optional<uint64_t> exp;
  if (has_expected_revision) exp = expected_revision;
  return to_c(store->ptr->erase(*w->ptr, from_slice(scope), from_slice(key), now, exp));
}

fastdb_status_t fastdb_store_prefix(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, fastdb_slice_t prefix, uint64_t now,
                                    size_t limit, fastdb_slice_t after, fastdb_record_cb cb, void* ctx) {
  if (!store || !store->ptr || !r || !cb ||
      !valid_slice(scope) || !valid_slice(prefix) || !valid_slice(after)) return FASTDB_INVALID;
  auto rows = store->ptr->prefix(r->txn, from_slice(scope), from_slice(prefix), now, limit, from_slice(after));
  for (const auto& rec : rows) {
    fastdb_record_t c{};
    fill_record(rec, &c);
    if (cb(&c, ctx) != 0) break;
  }
  return FASTDB_OK;
}

fastdb_status_t fastdb_store_recent(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, uint64_t now, size_t limit,
                                    fastdb_record_cb cb, void* ctx) {
  if (!store || !store->ptr || !r || !cb || !valid_slice(scope)) return FASTDB_INVALID;
  auto rows = store->ptr->recent(r->txn, from_slice(scope), now, limit);
  for (const auto& rec : rows) {
    fastdb_record_t c{};
    fill_record(rec, &c);
    if (cb(&c, ctx) != 0) break;
  }
  return FASTDB_OK;
}

fastdb_status_t fastdb_store_purge_expired(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                           fastdb_slice_t scope, uint64_t now, uint64_t limit,
                                           uint64_t* out_removed) {
  if (!store || !store->ptr || !w || !w->ptr || !valid_slice(scope)) return FASTDB_INVALID;
  return to_c(store->ptr->purge_expired(*w->ptr, from_slice(scope), now, limit, out_removed));
}

fastdb_status_t fastdb_store_recall(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, fastdb_slice_t model,
                                    const float* query, size_t query_len, uint64_t now,
                                    size_t k, fastdb_hit_cb cb, void* ctx) {
  if (!store || !store->ptr || !r || !cb || !valid_slice(scope) || !valid_slice(model) ||
      (query_len && !query)) return FASTDB_INVALID;
  std::vector<local::Hit> hits;
  Packed<float> q = query_len ? Packed<float>(query, query_len) : Packed<float>();
  Status s = store->ptr->recall(r->txn, from_slice(scope), from_slice(model), q, now, k, &hits);
  if (s != Status::Ok) return to_c(s);
  for (const auto& h : hits) {
    fastdb_record_t c{};
    fill_record(h.record, &c);
    if (cb(&c, h.score, ctx) != 0) break;
  }
  return FASTDB_OK;
}

fastdb_status_t fastdb_store_append(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                    const fastdb_event_t* event, uint64_t* out_sequence, int* out_inserted) {
  if (!store || !store->ptr || !w || !w->ptr || !event ||
      !valid_slice(event->scope) || !valid_slice(event->run) ||
      !valid_slice(event->kind) || !valid_slice(event->payload)) return FASTDB_INVALID;
  local::Event e{from_slice(event->scope), from_slice(event->run), event->sequence, event->time,
                 from_slice(event->kind), from_slice(event->payload)};
  local::Appended res{};
  Status s = store->ptr->append(*w->ptr, e, &res);
  if (s == Status::Ok) {
    if (out_sequence) *out_sequence = res.sequence;
    if (out_inserted) *out_inserted = res.inserted ? 1 : 0;
  }
  return to_c(s);
}

fastdb_status_t fastdb_store_append_batch(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                          const fastdb_event_t* events, size_t count,
                                          fastdb_batch_t* out) {
  if (!store || !store->ptr || !w || !w->ptr || (count && !events)) return FASTDB_INVALID;
  std::vector<local::Event> vec;
  if (count) {
    for (size_t i = 0; i < count; ++i) {
      const fastdb_event_t& ev = events[i];
      if (!valid_slice(ev.scope) || !valid_slice(ev.run) ||
          !valid_slice(ev.kind) || !valid_slice(ev.payload)) return FASTDB_INVALID;
    }
    vec.reserve(count);
    for (size_t i = 0; i < count; ++i) {
      const fastdb_event_t& ev = events[i];
      vec.push_back({from_slice(ev.scope), from_slice(ev.run), ev.sequence, ev.time,
                     from_slice(ev.kind), from_slice(ev.payload)});
    }
  }
  local::Batch res{};
  Status s = store->ptr->append_batch(*w->ptr, vec, &res);
  if (s == Status::Ok && out) {
    out->first = res.first;
    out->last = res.last;
    out->inserted = res.inserted;
  }
  return to_c(s);
}

int fastdb_store_event(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                       fastdb_slice_t scope, fastdb_slice_t run, uint64_t sequence, fastdb_event_t* out) {
  if (!store || !store->ptr || !r || !valid_slice(scope) || !valid_slice(run)) return 0;
  auto e = store->ptr->event(r->txn, from_slice(scope), from_slice(run), sequence);
  if (!e) return 0;
  if (out) fill_event(*e, out);
  return 1;
}

int fastdb_store_run(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                     fastdb_slice_t scope, fastdb_slice_t run, fastdb_run_t* out) {
  if (!store || !store->ptr || !r || !valid_slice(scope) || !valid_slice(run)) return 0;
  auto info = store->ptr->run(r->txn, from_slice(scope), from_slice(run));
  if (!info) return 0;
  if (out) {
    out->scope = to_slice(info->scope);
    out->run = to_slice(info->run);
    out->last = info->last;
    out->pruned = info->pruned;
  }
  return 1;
}

fastdb_status_t fastdb_store_replay(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, fastdb_slice_t run, uint64_t after,
                                    size_t limit, fastdb_event_cb cb, void* ctx) {
  if (!store || !store->ptr || !r || !cb || !valid_slice(scope) || !valid_slice(run)) return FASTDB_INVALID;
  auto events = store->ptr->replay(r->txn, from_slice(scope), from_slice(run), after, limit);
  for (const auto& e : events) {
    fastdb_event_t c{};
    fill_event(e, &c);
    if (cb(&c, ctx) != 0) break;
  }
  return FASTDB_OK;
}

fastdb_status_t fastdb_store_prune(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                   fastdb_slice_t scope, fastdb_slice_t run, uint64_t through,
                                   uint64_t limit, uint64_t* out_removed) {
  if (!store || !store->ptr || !w || !w->ptr || !valid_slice(scope) || !valid_slice(run)) return FASTDB_INVALID;
  return to_c(store->ptr->prune(*w->ptr, from_slice(scope), from_slice(run), through, limit, out_removed));
}

fastdb_status_t fastdb_store_verify(const fastdb_store_t* store, const fastdb_read_txn_t* r) {
  if (!store || !store->ptr || !r) return FASTDB_INVALID;
  return to_c(store->ptr->verify(r->txn));
}

/* ---- execution::Journal ---- */

fastdb_status_t fastdb_journal_open(fastdb_db_t* db, const char* name, size_t name_len, fastdb_journal_t** out) {
  if (!db || !out || !valid_buf(name, name_len)) return FASTDB_INVALID;
  *out = nullptr;
  std::string_view n = name_len ? std::string_view(name, name_len) : std::string_view("local");
  auto* h = new (std::nothrow) fastdb_journal;
  if (!h) return FASTDB_IO;
  Status s = h->journal.open(*db->db, n);
  if (s != Status::Ok) return delete h, to_c(s);
  h->borrowed_store.ptr = &h->journal.store();
  *out = h;
  return FASTDB_OK;
}

fastdb_status_t fastdb_journal_open_readonly(fastdb_db_t* db, const char* name, size_t name_len, fastdb_journal_t** out) {
  if (!db || !out || !valid_buf(name, name_len)) return FASTDB_INVALID;
  *out = nullptr;
  std::string_view n = name_len ? std::string_view(name, name_len) : std::string_view("local");
  auto* h = new (std::nothrow) fastdb_journal;
  if (!h) return FASTDB_IO;
  Status s = h->journal.open_readonly(*db->db, n);
  if (s != Status::Ok) return delete h, to_c(s);
  h->borrowed_store.ptr = &h->journal.store();
  *out = h;
  return FASTDB_OK;
}

void fastdb_journal_close(fastdb_journal_t* journal) { delete journal; }

const fastdb_store_t* fastdb_journal_store(const fastdb_journal_t* journal) {
  return journal ? &journal->borrowed_store : nullptr;
}

fastdb_status_t fastdb_journal_prepare(const fastdb_journal_t* journal, const fastdb_step_key_t* key,
                                       const fastdb_request_t* req, uint64_t now) {
  if (!journal) return FASTDB_INVALID;
  execution::StepKey sk;
  execution::Request r{};
  if (!to_step_key(key, &sk) || !to_request(req, &r)) return FASTDB_INVALID;
  return to_c(journal->journal.prepare(sk, r, now));
}

fastdb_status_t fastdb_journal_prepare_txn(const fastdb_journal_t* journal, fastdb_write_txn_t* w,
                                           const fastdb_step_key_t* key, const fastdb_request_t* req, uint64_t now) {
  if (!journal || !w || !w->ptr) return FASTDB_INVALID;
  execution::StepKey sk;
  execution::Request r{};
  if (!to_step_key(key, &sk) || !to_request(req, &r)) return FASTDB_INVALID;
  return to_c(journal->journal.prepare(*w->ptr, sk, r, now));
}

fastdb_status_t fastdb_journal_claim(const fastdb_journal_t* journal, const fastdb_step_key_t* key,
                                     uint64_t now, uint64_t lease_until, fastdb_ticket_t* out_ticket) {
  if (!journal || !out_ticket) return FASTDB_INVALID;
  execution::StepKey sk;
  if (!to_step_key(key, &sk)) return FASTDB_INVALID;
  execution::Ticket t;
  Status s = journal->journal.claim(sk, now, lease_until, &t);
  if (s != Status::Ok) return to_c(s);
  if (t.operation.size() != 32) return FASTDB_CORRUPT;
  out_ticket->key = *key;
  std::memcpy(out_ticket->operation, t.operation.data(), 32);
  out_ticket->operation[32] = '\0';
  out_ticket->attempt = t.attempt;
  return FASTDB_OK;
}

fastdb_status_t fastdb_journal_start(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                     uint64_t now, fastdb_call_t* out_call) {
  if (!journal || !out_call) return FASTDB_INVALID;
  std::memset(out_call, 0, sizeof *out_call);
  execution::Ticket t;
  if (!to_ticket(ticket, &t)) return FASTDB_INVALID;
  execution::Call c;
  Status s = journal->journal.start(t, now, &c);
  if (s != Status::Ok) return to_c(s);
  if (c.operation.size() != 32) return FASTDB_CORRUPT;
  char* tool = dup_bytes(c.tool);
  char* input = dup_bytes(c.input);
  if (!tool || !input) {
    std::free(tool);
    std::free(input);
    return FASTDB_IO;
  }
  out_call->tool = tool;
  out_call->tool_len = c.tool.size();
  out_call->input = input;
  out_call->input_len = c.input.size();
  std::memcpy(out_call->operation, c.operation.data(), 32);
  out_call->operation[32] = '\0';
  out_call->send_before = c.send_before;
  return FASTDB_OK;
}

void fastdb_call_free(fastdb_call_t* call) {
  if (!call) return;
  std::free(call->tool);
  std::free(call->input);
  std::memset(call, 0, sizeof *call);
}

fastdb_status_t fastdb_journal_renew(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                     uint64_t now, uint64_t lease_until) {
  if (!journal) return FASTDB_INVALID;
  execution::Ticket t;
  if (!to_ticket(ticket, &t)) return FASTDB_INVALID;
  return to_c(journal->journal.renew(t, now, lease_until));
}

fastdb_status_t fastdb_journal_uncertain(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket, uint64_t now) {
  if (!journal) return FASTDB_INVALID;
  execution::Ticket t;
  if (!to_ticket(ticket, &t)) return FASTDB_INVALID;
  return to_c(journal->journal.uncertain(t, now));
}

fastdb_status_t fastdb_journal_finish(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                      uint64_t now, fastdb_outcome_t outcome, fastdb_slice_t value,
                                      fastdb_apply_cb apply, void* apply_ctx) {
  return conclude_c(journal, ticket, now, outcome, value, false, apply, apply_ctx);
}

fastdb_status_t fastdb_journal_reconcile(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                         uint64_t now, fastdb_outcome_t outcome, fastdb_slice_t value,
                                         fastdb_apply_cb apply, void* apply_ctx) {
  return conclude_c(journal, ticket, now, outcome, value, true, apply, apply_ctx);
}

fastdb_status_t fastdb_journal_confirm_absent(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                              uint64_t now) {
  if (!journal) return FASTDB_INVALID;
  execution::Ticket t;
  if (!to_ticket(ticket, &t)) return FASTDB_INVALID;
  return to_c(journal->journal.confirm_absent(t, now));
}

int fastdb_journal_get(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                       const fastdb_step_key_t* key, fastdb_step_t* out) {
  if (!journal || !r) return 0;
  execution::StepKey sk;
  if (!to_step_key(key, &sk)) return 0;
  auto step = journal->journal.get(r->txn, sk);
  if (!step) return 0;
  if (out) fill_step(*step, out);
  return 1;
}

int fastdb_journal_request(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                           const fastdb_step_key_t* key, fastdb_request_t* out) {
  if (!journal || !r) return 0;
  execution::StepKey sk;
  if (!to_step_key(key, &sk)) return 0;
  auto req = journal->journal.request(r->txn, sk);
  if (!req) return 0;
  if (out) {
    out->tool = to_slice(req->tool);
    out->input = to_slice(req->input);
    out->policy = static_cast<fastdb_policy_t>(req->policy);
    out->retry_until = req->retry_until;
  }
  return 1;
}

fastdb_status_t fastdb_journal_pending(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                                       fastdb_slice_t scope, size_t limit, fastdb_slice_t after,
                                       fastdb_step_cb cb, void* ctx) {
  if (!journal || !r || !cb || !valid_slice(scope) || !valid_slice(after)) return FASTDB_INVALID;
  auto rows = journal->journal.pending(r->txn, from_slice(scope), limit, from_slice(after));
  for (const auto& step : rows) {
    fastdb_step_t c{};
    fill_step(step, &c);
    if (cb(&c, ctx) != 0) break;
  }
  return FASTDB_OK;
}

fastdb_status_t fastdb_journal_scan(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                                    size_t limit, int pending_only, fastdb_step_cb cb, void* ctx) {
  if (!journal || !r || !cb) return FASTDB_INVALID;
  if (!limit) return FASTDB_OK;
  size_t sent = 0;
  journal->journal.for_each_step(r->txn, pending_only != 0, [&](const execution::Step& step) {
    fastdb_step_t c{};
    fill_step(step, &c);
    if (cb(&c, ctx) != 0) return false;
    return ++sent < limit;
  });
  return FASTDB_OK;
}

fastdb_status_t fastdb_journal_verify(const fastdb_journal_t* journal, const fastdb_read_txn_t* r) {
  if (!journal || !r) return FASTDB_INVALID;
  return to_c(journal->journal.verify(r->txn));
}

fastdb_next_t fastdb_step_next(const fastdb_step_t* step, uint64_t now) {
  if (!step) return FASTDB_NEXT_DONE;
  execution::Step s{};
  s.policy = static_cast<execution::Policy>(step->policy);
  s.retry_until = step->retry_until;
  s.state = static_cast<execution::State>(step->state);
  s.pending = step->pending != 0;
  s.outstanding = step->outstanding != 0;
  s.attempt = step->attempt;
  s.lease_until = step->lease_until;
  s.updated_at = step->updated_at;
  return static_cast<fastdb_next_t>(s.next(now));
}

}  // extern "C"
