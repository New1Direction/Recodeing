/* Minimal C11 ABI for fastdb (raw engine, local::Store, and execution::Journal).
 *
 * Link libfastdb_c (.a / .so / .dylib) or compile fastdb_c.cc + fastdb.cc
 * (C++20, -fno-exceptions -fno-rtti) with your C, Python, Rust, Go, or Node app.
 *
 * Slice lifetimes mirror fastdb.h:
 * - Views returned from a read transaction remain valid until fastdb_read_end().
 * - Views returned from a write transaction remain valid until the next mutation
 *   or commit/abort.
 * - Cursor key views remain valid until the cursor moves or closes; cursor value
 *   views remain valid until the owning transaction ends (or mutates).
 * - Visitor callback views (prefix/recent/recall/replay/pending/scan) remain
 *   valid only for the duration of the callback invocation.
 */
#ifndef FASTDB_C_H
#define FASTDB_C_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum fastdb_status {
  FASTDB_OK = 0,
  FASTDB_NOT_FOUND = 1,
  FASTDB_INVALID = 2,
  FASTDB_FULL = 3,
  FASTDB_IO = 4,
  FASTDB_CORRUPT = 5,
  FASTDB_LOCKED = 6,
  FASTDB_EXISTS = 7,
  FASTDB_SCHEMA = 8,
  FASTDB_CONFLICT = 9,
} fastdb_status_t;

typedef enum fastdb_sync {
  FASTDB_SYNC_FULL = 0,
  FASTDB_SYNC_NORMAL = 1,
} fastdb_sync_t;

typedef struct fastdb_options {
  fastdb_sync_t sync;
  uint64_t map_size;
  uint64_t checkpoint_bytes;
  uint64_t memory_limit;
  int check_on_open;
} fastdb_options_t;

typedef struct fastdb_stats {
  uint64_t version;
  uint64_t pages;
  uint64_t free_pages;
  uint64_t log_bytes;
  uint64_t checkpoints;
} fastdb_stats_t;

typedef struct fastdb_table {
  uint32_t id;
  uint32_t generation;
} fastdb_table_t;

typedef struct fastdb_slice {
  const char* data;
  size_t len;
} fastdb_slice_t;

typedef struct fastdb_db fastdb_db_t;
typedef struct fastdb_read_txn fastdb_read_txn_t;
typedef struct fastdb_write_txn fastdb_write_txn_t;
typedef struct fastdb_cursor fastdb_cursor_t;
typedef struct fastdb_store fastdb_store_t;
typedef struct fastdb_journal fastdb_journal_t;

const char* fastdb_status_string(fastdb_status_t status);
fastdb_options_t fastdb_options_default(void);

/* ---- Database ---- */

fastdb_status_t fastdb_open(const char* path, const fastdb_options_t* opt, fastdb_db_t** out);
/* Opens an isolated, CRC-verified in-RAM snapshot of the last durable checkpoint
 * without acquiring the writer lock or touching WAL files. */
fastdb_status_t fastdb_open_readonly_checkpoint(const char* path, const fastdb_options_t* opt, fastdb_db_t** out);
void fastdb_close(fastdb_db_t* db);
fastdb_status_t fastdb_table(fastdb_db_t* db, const char* name, size_t name_len, fastdb_table_t* out);
fastdb_sync_t fastdb_sync_mode(const fastdb_db_t* db);
int fastdb_read_only(const fastdb_db_t* db);
fastdb_status_t fastdb_checkpoint(fastdb_db_t* db);
fastdb_status_t fastdb_backup(fastdb_db_t* db, const char* dest_path);
fastdb_status_t fastdb_compact_to(fastdb_db_t* db, const char* dest_path);
fastdb_status_t fastdb_verify(fastdb_db_t* db);
fastdb_status_t fastdb_stats(fastdb_db_t* db, fastdb_stats_t* out);

/* ---- Read transactions ---- */

fastdb_read_txn_t* fastdb_read_begin(fastdb_db_t* db);
fastdb_read_txn_t* fastdb_try_read_begin(fastdb_db_t* db);
void fastdb_read_end(fastdb_read_txn_t* r);
uint64_t fastdb_read_version(const fastdb_read_txn_t* r);
int fastdb_read_table(const fastdb_read_txn_t* r, const char* name, size_t name_len, fastdb_table_t* out);
int fastdb_read_table_at(const fastdb_read_txn_t* r, uint32_t index, fastdb_slice_t* out_name, fastdb_table_t* out);
int fastdb_read_get(const fastdb_read_txn_t* r, fastdb_table_t table, const char* key, size_t key_len,
                    fastdb_slice_t* out_val);
uint64_t fastdb_read_count(const fastdb_read_txn_t* r, fastdb_table_t table);

/* ---- Write transactions ---- */

fastdb_write_txn_t* fastdb_write_begin(fastdb_db_t* db);
fastdb_status_t fastdb_write_table(fastdb_write_txn_t* w, const char* name, size_t name_len, fastdb_table_t* out);
int fastdb_write_find_table(const fastdb_write_txn_t* w, const char* name, size_t name_len, fastdb_table_t* out);
fastdb_status_t fastdb_write_put(fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len,
                                 const char* val, size_t val_len);
fastdb_status_t fastdb_write_insert(fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len,
                                    const char* val, size_t val_len);
fastdb_status_t fastdb_write_del(fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len);
fastdb_status_t fastdb_write_clear(fastdb_write_txn_t* w, fastdb_table_t table);
fastdb_status_t fastdb_write_drop(fastdb_write_txn_t* w, fastdb_table_t table);
int fastdb_write_get(const fastdb_write_txn_t* w, fastdb_table_t table, const char* key, size_t key_len,
                     fastdb_slice_t* out_val);
uint64_t fastdb_write_count(const fastdb_write_txn_t* w, fastdb_table_t table);
/* Always consumes and frees w (when owned), even on error. */
fastdb_status_t fastdb_write_commit(fastdb_write_txn_t* w);
void fastdb_write_abort(fastdb_write_txn_t* w);

/* ---- Cursors ---- */

/* Copies lo/hi key bytes internally so caller buffers need not outlive the cursor. */
fastdb_cursor_t* fastdb_read_cursor(const fastdb_read_txn_t* r, fastdb_table_t table,
                                    const fastdb_slice_t* lo, const fastdb_slice_t* hi);
fastdb_cursor_t* fastdb_write_cursor(const fastdb_write_txn_t* w, fastdb_table_t table,
                                     const fastdb_slice_t* lo, const fastdb_slice_t* hi);
int fastdb_cursor_first(fastdb_cursor_t* c);
int fastdb_cursor_last(fastdb_cursor_t* c);
int fastdb_cursor_seek(fastdb_cursor_t* c, const char* key, size_t key_len);
int fastdb_cursor_seek_before(fastdb_cursor_t* c, const char* key, size_t key_len);
int fastdb_cursor_next(fastdb_cursor_t* c);
int fastdb_cursor_prev(fastdb_cursor_t* c);
int fastdb_cursor_valid(const fastdb_cursor_t* c);
fastdb_slice_t fastdb_cursor_key(const fastdb_cursor_t* c);
fastdb_slice_t fastdb_cursor_value(const fastdb_cursor_t* c);
uint64_t fastdb_cursor_remaining(fastdb_cursor_t* c);
void fastdb_cursor_close(fastdb_cursor_t* c);

/* ---- local::Store (scoped memory, exact cosine recall, replayable traces) ---- */

typedef struct fastdb_put_options {
  int has_expected_revision;
  uint64_t expected_revision;
  uint64_t expires_at;
  fastdb_slice_t model;
  const float* embedding;
  size_t embedding_len;
  fastdb_slice_t source_run;
  uint64_t source_sequence;
} fastdb_put_options_t;

typedef struct fastdb_record {
  fastdb_slice_t scope;
  fastdb_slice_t key;
  fastdb_slice_t value;
  uint64_t revision;
  uint64_t updated_at;
  uint64_t expires_at;
  fastdb_slice_t model;
  const float* embedding;  /* raw unaligned float bytes; NULL if embedding_len == 0 */
  size_t embedding_len;
  fastdb_slice_t source_run;
  uint64_t source_sequence;
} fastdb_record_t;

typedef struct fastdb_event {
  fastdb_slice_t scope;
  fastdb_slice_t run;
  uint64_t sequence;
  uint64_t time;
  fastdb_slice_t kind;
  fastdb_slice_t payload;
} fastdb_event_t;

typedef struct fastdb_batch {
  uint64_t first;
  uint64_t last;
  uint64_t inserted;
} fastdb_batch_t;

typedef struct fastdb_run {
  fastdb_slice_t scope;
  fastdb_slice_t run;
  uint64_t last;
  uint64_t pruned;
} fastdb_run_t;

typedef int (*fastdb_record_cb)(const fastdb_record_t* record, void* ctx);
typedef int (*fastdb_hit_cb)(const fastdb_record_t* record, double score, void* ctx);
typedef int (*fastdb_event_cb)(const fastdb_event_t* event, void* ctx);

fastdb_status_t fastdb_store_open(fastdb_db_t* db, const char* name, size_t name_len, fastdb_store_t** out);
fastdb_status_t fastdb_store_open_readonly(fastdb_db_t* db, const char* name, size_t name_len, fastdb_store_t** out);
void fastdb_store_close(fastdb_store_t* store);

fastdb_status_t fastdb_store_put(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                 fastdb_slice_t scope, fastdb_slice_t key, fastdb_slice_t value,
                                 uint64_t now, const fastdb_put_options_t* opt, uint64_t* out_revision);
int fastdb_store_get(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                     fastdb_slice_t scope, fastdb_slice_t key, uint64_t now, fastdb_record_t* out);
fastdb_status_t fastdb_store_erase(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                   fastdb_slice_t scope, fastdb_slice_t key, uint64_t now,
                                   int has_expected_revision, uint64_t expected_revision);
fastdb_status_t fastdb_store_prefix(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, fastdb_slice_t prefix, uint64_t now,
                                    size_t limit, fastdb_slice_t after, fastdb_record_cb cb, void* ctx);
fastdb_status_t fastdb_store_recent(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, uint64_t now, size_t limit,
                                    fastdb_record_cb cb, void* ctx);
fastdb_status_t fastdb_store_purge_expired(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                           fastdb_slice_t scope, uint64_t now, uint64_t limit,
                                           uint64_t* out_removed);
fastdb_status_t fastdb_store_recall(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, fastdb_slice_t model,
                                    const float* query, size_t query_len, uint64_t now,
                                    size_t k, fastdb_hit_cb cb, void* ctx);

fastdb_status_t fastdb_store_append(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                    const fastdb_event_t* event, uint64_t* out_sequence, int* out_inserted);
fastdb_status_t fastdb_store_append_batch(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                          const fastdb_event_t* events, size_t count,
                                          fastdb_batch_t* out);
int fastdb_store_event(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                       fastdb_slice_t scope, fastdb_slice_t run, uint64_t sequence, fastdb_event_t* out);
int fastdb_store_run(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                     fastdb_slice_t scope, fastdb_slice_t run, fastdb_run_t* out);
fastdb_status_t fastdb_store_replay(const fastdb_store_t* store, const fastdb_read_txn_t* r,
                                    fastdb_slice_t scope, fastdb_slice_t run, uint64_t after,
                                    size_t limit, fastdb_event_cb cb, void* ctx);
fastdb_status_t fastdb_store_prune(const fastdb_store_t* store, fastdb_write_txn_t* w,
                                   fastdb_slice_t scope, fastdb_slice_t run, uint64_t through,
                                   uint64_t limit, uint64_t* out_removed);
fastdb_status_t fastdb_store_verify(const fastdb_store_t* store, const fastdb_read_txn_t* r);

/* ---- execution::Journal (durable external tool-call journal) ---- */

typedef enum fastdb_policy {
  FASTDB_POLICY_MANUAL = 0,
  FASTDB_POLICY_LOOKUP = 1,
  FASTDB_POLICY_IDEMPOTENT = 2,
} fastdb_policy_t;

typedef enum fastdb_step_state {
  FASTDB_STEP_INTENT = 0,
  FASTDB_STEP_CLAIMED = 1,
  FASTDB_STEP_EXECUTING = 2,
  FASTDB_STEP_UNKNOWN = 3,
  FASTDB_STEP_COMPLETED = 4,
  FASTDB_STEP_FAILED = 5,
} fastdb_step_state_t;

typedef enum fastdb_next {
  FASTDB_NEXT_CLAIM = 0,
  FASTDB_NEXT_WAIT = 1,
  FASTDB_NEXT_RETRY = 2,
  FASTDB_NEXT_LOOKUP = 3,
  FASTDB_NEXT_REVIEW = 4,
  FASTDB_NEXT_DONE = 5,
} fastdb_next_t;

typedef enum fastdb_outcome {
  FASTDB_OUTCOME_SUCCESS = 0,
  FASTDB_OUTCOME_FAILURE = 1,
} fastdb_outcome_t;

typedef struct fastdb_step_key {
  fastdb_slice_t scope;
  fastdb_slice_t run;
  fastdb_slice_t id;
} fastdb_step_key_t;

typedef struct fastdb_request {
  fastdb_slice_t tool;
  fastdb_slice_t input;
  fastdb_policy_t policy;
  uint64_t retry_until;
} fastdb_request_t;

typedef struct fastdb_ticket {
  fastdb_step_key_t key;
  char operation[33];  /* 32-char lowercase hex + NUL */
  uint64_t attempt;
} fastdb_ticket_t;

typedef struct fastdb_call {
  char* tool;
  size_t tool_len;
  char* input;
  size_t input_len;
  char operation[33];
  uint64_t send_before;
} fastdb_call_t;

typedef struct fastdb_step {
  fastdb_slice_t scope;
  fastdb_slice_t run;
  fastdb_slice_t id;
  fastdb_slice_t operation;
  fastdb_policy_t policy;
  uint64_t retry_until;
  fastdb_step_state_t state;
  int pending;
  int outstanding;
  uint64_t attempt;
  uint64_t lease_until;
  uint64_t created_at;
  uint64_t updated_at;
  uint64_t sequence;
  fastdb_slice_t result;
} fastdb_step_t;

typedef int (*fastdb_step_cb)(const fastdb_step_t* step, void* ctx);
/* Optional atomic side-effect callback inside finish()/reconcile(). Do NOT commit/abort w. */
typedef fastdb_status_t (*fastdb_apply_cb)(fastdb_write_txn_t* w, uint64_t sequence, void* ctx);

fastdb_status_t fastdb_journal_open(fastdb_db_t* db, const char* name, size_t name_len, fastdb_journal_t** out);
fastdb_status_t fastdb_journal_open_readonly(fastdb_db_t* db, const char* name, size_t name_len, fastdb_journal_t** out);
void fastdb_journal_close(fastdb_journal_t* journal);
/* Borrowed handle valid until fastdb_journal_close(); do NOT pass to fastdb_store_close(). */
const fastdb_store_t* fastdb_journal_store(const fastdb_journal_t* journal);

fastdb_status_t fastdb_journal_prepare(const fastdb_journal_t* journal, const fastdb_step_key_t* key,
                                       const fastdb_request_t* req, uint64_t now);
fastdb_status_t fastdb_journal_prepare_txn(const fastdb_journal_t* journal, fastdb_write_txn_t* w,
                                           const fastdb_step_key_t* key, const fastdb_request_t* req, uint64_t now);
fastdb_status_t fastdb_journal_claim(const fastdb_journal_t* journal, const fastdb_step_key_t* key,
                                     uint64_t now, uint64_t lease_until, fastdb_ticket_t* out_ticket);
fastdb_status_t fastdb_journal_start(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                     uint64_t now, fastdb_call_t* out_call);
void fastdb_call_free(fastdb_call_t* call);
fastdb_status_t fastdb_journal_renew(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                     uint64_t now, uint64_t lease_until);
fastdb_status_t fastdb_journal_uncertain(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket, uint64_t now);
fastdb_status_t fastdb_journal_finish(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                      uint64_t now, fastdb_outcome_t outcome, fastdb_slice_t value,
                                      fastdb_apply_cb apply, void* apply_ctx);
fastdb_status_t fastdb_journal_reconcile(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                         uint64_t now, fastdb_outcome_t outcome, fastdb_slice_t value,
                                         fastdb_apply_cb apply, void* apply_ctx);
fastdb_status_t fastdb_journal_confirm_absent(const fastdb_journal_t* journal, const fastdb_ticket_t* ticket,
                                              uint64_t now);

int fastdb_journal_get(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                       const fastdb_step_key_t* key, fastdb_step_t* out);
int fastdb_journal_request(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                           const fastdb_step_key_t* key, fastdb_request_t* out);
fastdb_status_t fastdb_journal_pending(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                                       fastdb_slice_t scope, size_t limit, fastdb_slice_t after,
                                       fastdb_step_cb cb, void* ctx);
fastdb_status_t fastdb_journal_scan(const fastdb_journal_t* journal, const fastdb_read_txn_t* r,
                                    size_t limit, int pending_only, fastdb_step_cb cb, void* ctx);
fastdb_status_t fastdb_journal_verify(const fastdb_journal_t* journal, const fastdb_read_txn_t* r);
fastdb_next_t fastdb_step_next(const fastdb_step_t* step, uint64_t now);

#ifdef __cplusplus
}
#endif

#endif /* FASTDB_C_H */
