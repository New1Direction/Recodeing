/* The tape: korg-ledger@v1 canonical form, entry hash, chain and causal-link verification.
 *
 * Written from the specification (spec/korg-ledger-v1/SPEC.md in the korg repository) and checked
 * against its frozen conformance vectors. Journal content is untrusted: the only things read from
 * an event that reach an error line are numbers (integers parsed here, and number tokens, which the
 * JSON grammar limits to digits, sign, point and exponent), so an event cannot forge or split a line. */
#include "rcn_internal.h"
#include "tape_json.h"

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define HASH_HEX_LEN 64
#define LABEL_CAP 24 /* an int64 in decimal, or "?" */

/* Spec sections 3 and 8: the stored hash and the optional signature are computed over the event,
 * so they cannot be part of what is hashed. prev_hash is, which is what links the chain. */
static const char *const HASH_FIELDS[] = {"entry_hash", "event_sig"};
#define HASH_FIELD_COUNT (sizeof HASH_FIELDS / sizeof HASH_FIELDS[0])

#define PRINT(buf, ...) (rcn_buf_printf((buf), __VA_ARGS__) == 0 ? RCN_OK : RCN_E_NOMEM)

static void genesis_hash(char out[HASH_HEX_LEN + 1]) {
  memset(out, '0', HASH_HEX_LEN);
  out[HASH_HEX_LEN] = '\0';
}

static void buf_clear(rcn_buf *buf) {
  buf->len = 0;
  if (buf->ptr != NULL) buf->ptr[0] = 0;
}

/* Parse one event. Anything but a JSON object is not an event. */
static rcn_status parse_event(const char *text, size_t len, tj_doc *doc) {
  rcn_status st = tj_parse(text, len, doc);
  if (st == RCN_OK && doc->root.kind != TJ_OBJECT) {
    tj_doc_free(doc);
    st = RCN_E_PARSE;
  }
  return st;
}

static void digest_hex(const rcn_buf *preimage, const uint8_t *key, size_t key_len, char out[HASH_HEX_LEN + 1]) {
  uint8_t digest[32];
  if (key != NULL) {
    rcn_hmac_sha256(key, key_len, preimage->ptr, preimage->len, digest);
  } else {
    rcn_sha256(preimage->ptr, preimage->len, digest);
  }
  rcn_hex(digest, sizeof digest, out);
}

/* The S in "seq S": the event's seq_id when it is a ledger integer, otherwise "?". */
static void seq_label(const tj_value *event, char label[LABEL_CAP]) {
  int64_t seq;
  if (tj_ledger_int(tj_get(event, "seq_id"), &seq)) {
    snprintf(label, LABEL_CAP, "%" PRId64, seq);
  } else {
    label[0] = '?';
    label[1] = '\0';
  }
}

/* ------------------------------------------------------------------------------------------------
 * Journal lines
 * ---------------------------------------------------------------------------------------------- */

typedef struct journal {
  const char *text;
  size_t len;
  size_t pos;
} journal;

static bool is_blank(const char *line, size_t len) {
  for (size_t i = 0; i < len; i++) {
    if (line[i] != ' ' && line[i] != '\t' && line[i] != '\r') return false;
  }
  return true;
}

/* The next line that is not blank. False at the end of the journal. */
static bool next_event_line(journal *j, const char **line, size_t *line_len) {
  while (j->pos < j->len) {
    const char *start = j->text + j->pos;
    size_t rest = j->len - j->pos;
    const char *newline = (const char *)memchr(start, '\n', rest);
    size_t len = newline != NULL ? (size_t)(newline - start) : rest;
    j->pos += newline != NULL ? len + 1 : len;
    if (!is_blank(start, len)) {
      *line = start;
      *line_len = len;
      return true;
    }
  }
  return false;
}

/* ------------------------------------------------------------------------------------------------
 * Canonical form and entry hash
 * ---------------------------------------------------------------------------------------------- */

rcn_status rcn_tape_canonicalize(const char *json, size_t len, rcn_buf *out) {
  if (out == NULL) return RCN_E_INVAL;
  *out = (rcn_buf){0};
  if (json == NULL && len != 0) return RCN_E_INVAL;
  tj_doc doc;
  rcn_status st = tj_parse(json, len, &doc);
  if (st != RCN_OK) return st;
  st = tj_write(&doc.root, out, NULL);
  tj_doc_free(&doc);
  if (st != RCN_OK) rcn_buf_free(out);
  return st;
}

rcn_status rcn_tape_entry_hash(const char *event_json, size_t len, const uint8_t *key, size_t key_len,
                               char out_hex[65]) {
  if (out_hex == NULL) return RCN_E_INVAL;
  out_hex[0] = '\0';
  if (event_json == NULL && len != 0) return RCN_E_INVAL;
  tj_doc doc;
  rcn_status st = parse_event(event_json, len, &doc);
  if (st != RCN_OK) return st;
  rcn_buf preimage = {0};
  st = tj_write_without(&doc.root, HASH_FIELDS, HASH_FIELD_COUNT, &preimage, NULL);
  if (st == RCN_OK) digest_hex(&preimage, key, key_len, out_hex);
  rcn_buf_free(&preimage);
  tj_doc_free(&doc);
  return st;
}

/* ------------------------------------------------------------------------------------------------
 * Chain verification (spec sections 4 and 5)
 * ---------------------------------------------------------------------------------------------- */

typedef struct chain {
  const uint8_t *key;
  size_t key_len;
  rcn_buf *errors;
  rcn_buf preimage; /* scratch, reused for every event */
  rcn_buf expected; /* the entry_hash the next event's prev_hash must repeat */
  bool linkable;    /* false after an event with no usable entry_hash: nothing can follow it */
  uint64_t events;
} chain;

static rcn_status report(rcn_buf *errors, const char *label, const char *what) {
  return PRINT(errors, "seq %s: %s\n", label, what);
}

/* {n} is the number as the journal wrote it. A number token holds only digits, sign, point and
 * exponent characters, so copying it cannot break the line. */
static rcn_status report_out_of_range(rcn_buf *errors, const char *label, const tj_value *number) {
  rcn_status st = PRINT(errors, "seq %s: integer out of safe range (|n| > 2^53-1): ", label);
  if (st == RCN_OK && rcn_buf_append(errors, number->as.number.text, number->as.number.len) != 0) st = RCN_E_NOMEM;
  if (st == RCN_OK && rcn_buf_append_byte(errors, '\n') != 0) st = RCN_E_NOMEM;
  return st;
}

static bool links_to_previous(const chain *c, const tj_value *prev_hash) {
  return c->linkable && tj_string_is(prev_hash, (const char *)c->expected.ptr, c->expected.len);
}

/* The stored hash is compared without an early exit so that, in keyed mode, the time taken says
 * nothing about how many leading characters of a forged hash were right. */
static bool hash_matches(const tj_value *stored, const char computed[HASH_HEX_LEN + 1]) {
  if (stored->kind != TJ_STRING || stored->as.string.len != HASH_HEX_LEN) return false;
  uint8_t difference = 0;
  for (size_t i = 0; i < HASH_HEX_LEN; i++) difference |= (uint8_t)(stored->as.string.bytes[i] ^ (uint8_t)computed[i]);
  return difference == 0;
}

/* Recompute the event's hash and compare it with the stored one. An event holding a number outside
 * the ledger's domain has no canonical form, so it is reported as such rather than as tampered. */
static rcn_status check_entry_hash(chain *c, const tj_value *event, const tj_value *stored, const char *label) {
  const tj_value *offender = NULL;
  buf_clear(&c->preimage);
  rcn_status st = tj_write_without(event, HASH_FIELDS, HASH_FIELD_COUNT, &c->preimage, &offender);
  if (st == RCN_E_RANGE && offender != NULL) return report_out_of_range(c->errors, label, offender);
  if (st != RCN_OK) return st;
  char computed[HASH_HEX_LEN + 1];
  digest_hex(&c->preimage, c->key, c->key_len, computed);
  if (hash_matches(stored, computed)) return RCN_OK;
  return report(c->errors, label, "entry_hash mismatch (content was tampered)");
}

/* The next event must name this event's stored hash, whatever it is: a tampered event still has a
 * successor that points at it. Only a string can be named. */
static rcn_status remember_entry_hash(chain *c, const tj_value *stored) {
  c->linkable = stored->kind == TJ_STRING;
  if (!c->linkable) return RCN_OK;
  buf_clear(&c->expected);
  if (rcn_buf_append(&c->expected, stored->as.string.bytes, stored->as.string.len) != 0) return RCN_E_NOMEM;
  return RCN_OK;
}

static rcn_status check_event(chain *c, const tj_value *event) {
  char label[LABEL_CAP];
  seq_label(event, label);
  const tj_value *stored = tj_get(event, "entry_hash");
  if (stored == NULL || stored->kind == TJ_NULL) {
    c->linkable = false;
    return report(c->errors, label, "missing entry_hash (event is not chained)");
  }
  rcn_status st = RCN_OK;
  if (!links_to_previous(c, tj_get(event, "prev_hash"))) {
    st = report(c->errors, label, "prev_hash breaks the chain (an event was inserted, deleted, or reordered)");
  }
  if (st == RCN_OK) st = check_entry_hash(c, event, stored, label);
  if (st == RCN_OK) st = remember_entry_hash(c, stored);
  return st;
}

static rcn_status walk_chain(chain *c, const char *jsonl, size_t len) {
  /* Reserving up front means a clean journal still hands back a NUL-terminated (empty) string. */
  if (rcn_buf_reserve(c->errors, 0) != 0) return RCN_E_NOMEM;
  char genesis[HASH_HEX_LEN + 1];
  genesis_hash(genesis);
  if (rcn_buf_append(&c->expected, genesis, HASH_HEX_LEN) != 0) return RCN_E_NOMEM;
  journal j = {jsonl, len, 0};
  const char *line;
  size_t line_len;
  while (next_event_line(&j, &line, &line_len)) {
    tj_doc doc;
    rcn_status st = parse_event(line, line_len, &doc);
    if (st != RCN_OK) return st;
    st = check_event(c, &doc.root);
    tj_doc_free(&doc);
    if (st != RCN_OK) return st;
    c->events++;
  }
  return RCN_OK;
}

static bool is_hash_hex(const rcn_buf *text) {
  if (text->len != HASH_HEX_LEN) return false;
  for (size_t i = 0; i < HASH_HEX_LEN; i++) {
    uint8_t ch = text->ptr[i];
    if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f'))) return false;
  }
  return true;
}

/* The tip is the last event's stored entry_hash. When that event has none, or it is not 64
 * lowercase hex characters, there is no tip to hand out: the caller gets zeros, and the errors
 * already name the event. */
static void write_tip(const chain *c, char tip_hex[HASH_HEX_LEN + 1]) {
  if (c->linkable && is_hash_hex(&c->expected)) {
    memcpy(tip_hex, c->expected.ptr, HASH_HEX_LEN);
    tip_hex[HASH_HEX_LEN] = '\0';
  } else {
    genesis_hash(tip_hex);
  }
}

rcn_status rcn_tape_verify_chain(const char *jsonl, size_t len, const uint8_t *key, size_t key_len,
                                 rcn_buf *errors, char tip_hex[65], uint64_t *event_count) {
  if (tip_hex != NULL) genesis_hash(tip_hex);
  if (event_count != NULL) *event_count = 0;
  if (errors == NULL) return RCN_E_INVAL;
  *errors = (rcn_buf){0};
  if (jsonl == NULL && len != 0) return RCN_E_INVAL;
  chain c = {.key = key, .key_len = key_len, .errors = errors, .linkable = true};
  rcn_status st = walk_chain(&c, jsonl, len);
  if (st == RCN_OK) {
    if (tip_hex != NULL) write_tip(&c, tip_hex);
    if (event_count != NULL) *event_count = c.events;
  } else {
    rcn_buf_free(errors);
  }
  rcn_buf_free(&c.preimage);
  rcn_buf_free(&c.expected);
  return st;
}

/* ------------------------------------------------------------------------------------------------
 * Causal links (spec sections 5, 9.3 and 9.4)
 * ---------------------------------------------------------------------------------------------- */

typedef enum link_kind { LINK_ROOT, LINK_PARENT, LINK_NOT_INTEGER, LINK_CONFLICT } link_kind;

/* What one event contributes to the causal graph. The journal is read once into these rows because
 * a parent may be named before the line that defines it. */
typedef struct dag_row {
  bool has_seq;
  int64_t seq;
  link_kind link;
  int64_t parent;   /* LINK_PARENT: the parent. LINK_CONFLICT: the top-level value. */
  int64_t metadata; /* LINK_CONFLICT: the metadata value. */
} dag_row;

typedef struct dag {
  dag_row *rows;
  size_t count;
  size_t cap;
  int64_t *seqs; /* every integer seq_id, sorted */
  size_t seq_count;
} dag;

static const tj_value *non_null(const tj_value *value) {
  return value != NULL && value->kind != TJ_NULL ? value : NULL;
}

/* Section 9.3: the parent is the top-level triggered_by (flat shape) or metadata.triggered_by
 * (nested shape). null and absent both mean "root"; when both are given they must agree. */
static void read_causal_parent(const tj_value *event, dag_row *row) {
  const tj_value *top = non_null(tj_get(event, "triggered_by"));
  const tj_value *nested = non_null(tj_get(tj_get(event, "metadata"), "triggered_by"));
  int64_t top_value = 0, nested_value = 0;
  if ((top != NULL && !tj_ledger_int(top, &top_value)) || (nested != NULL && !tj_ledger_int(nested, &nested_value))) {
    row->link = LINK_NOT_INTEGER;
  } else if (top != NULL && nested != NULL && top_value != nested_value) {
    row->link = LINK_CONFLICT;
    row->parent = top_value;
    row->metadata = nested_value;
  } else if (top != NULL || nested != NULL) {
    row->link = LINK_PARENT;
    row->parent = top != NULL ? top_value : nested_value;
  } else {
    row->link = LINK_ROOT;
  }
}

static rcn_status dag_add_event(dag *d, const tj_value *event) {
  if (d->count == d->cap) {
    size_t cap = d->cap != 0 ? d->cap * 2 : 64;
    if (cap > SIZE_MAX / sizeof *d->rows) return RCN_E_NOMEM;
    dag_row *bigger = (dag_row *)realloc(d->rows, cap * sizeof *bigger);
    if (bigger == NULL) return RCN_E_NOMEM;
    d->rows = bigger;
    d->cap = cap;
  }
  dag_row *row = &d->rows[d->count++];
  memset(row, 0, sizeof *row);
  row->has_seq = tj_ledger_int(tj_get(event, "seq_id"), &row->seq);
  read_causal_parent(event, row);
  return RCN_OK;
}

static rcn_status dag_read_journal(dag *d, const char *jsonl, size_t len) {
  journal j = {jsonl, len, 0};
  const char *line;
  size_t line_len;
  while (next_event_line(&j, &line, &line_len)) {
    tj_doc doc;
    rcn_status st = parse_event(line, line_len, &doc);
    if (st != RCN_OK) return st;
    st = dag_add_event(d, &doc.root);
    tj_doc_free(&doc);
    if (st != RCN_OK) return st;
  }
  return RCN_OK;
}

static int compare_int64(const void *a, const void *b) {
  int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
  return (x > y) - (x < y);
}

static rcn_status dag_sort_seqs(dag *d) {
  if (d->count == 0) return RCN_OK;
  d->seqs = (int64_t *)malloc(d->count * sizeof *d->seqs); /* cannot overflow: rows are larger */
  if (d->seqs == NULL) return RCN_E_NOMEM;
  for (size_t i = 0; i < d->count; i++) {
    if (d->rows[i].has_seq) d->seqs[d->seq_count++] = d->rows[i].seq;
  }
  if (d->seq_count > 1) qsort(d->seqs, d->seq_count, sizeof *d->seqs, compare_int64);
  return RCN_OK;
}

static bool dag_has_duplicate_seq(const dag *d) {
  for (size_t i = 1; i < d->seq_count; i++) {
    if (d->seqs[i - 1] == d->seqs[i]) return true;
  }
  return false;
}

static bool dag_seq_exists(const dag *d, int64_t seq) {
  if (d->seq_count == 0) return false;
  return bsearch(&seq, d->seqs, d->seq_count, sizeof *d->seqs, compare_int64) != NULL;
}

/* "Strictly earlier" compares seq_id values, not line positions: that is what lets a journal be
 * rewound by truncating at a seq_id without orphaning a survivor. */
static rcn_status dag_report_row(const dag *d, const dag_row *row, rcn_buf *errors) {
  char label[LABEL_CAP] = "?";
  if (row->has_seq) snprintf(label, sizeof label, "%" PRId64, row->seq);
  switch (row->link) {
    case LINK_ROOT: return RCN_OK;
    case LINK_NOT_INTEGER: return PRINT(errors, "seq %s: triggered_by is not an integer\n", label);
    case LINK_CONFLICT:
      return PRINT(errors, "seq %s: conflicting triggered_by (top-level %" PRId64 " vs metadata %" PRId64 ")\n", label,
                   row->parent, row->metadata);
    case LINK_PARENT: break;
  }
  if (!dag_seq_exists(d, row->parent)) {
    return PRINT(errors, "seq %s: triggered_by %" PRId64 " does not exist\n", label, row->parent);
  }
  if (!row->has_seq) {
    return PRINT(errors, "seq ?: triggered_by %" PRId64 " cannot be ordered (seq_id is not an integer)\n", row->parent);
  }
  if (row->parent >= row->seq) {
    return PRINT(errors, "seq %s: triggered_by %" PRId64 " is not strictly earlier\n", label, row->parent);
  }
  return RCN_OK;
}

static rcn_status dag_report(const dag *d, rcn_buf *errors) {
  if (rcn_buf_reserve(errors, 0) != 0) return RCN_E_NOMEM;
  rcn_status st = RCN_OK;
  if (dag_has_duplicate_seq(d)) st = PRINT(errors, "duplicate seq_id present\n");
  for (size_t i = 0; st == RCN_OK && i < d->count; i++) st = dag_report_row(d, &d->rows[i], errors);
  return st;
}

rcn_status rcn_tape_verify_dag(const char *jsonl, size_t len, rcn_buf *errors) {
  if (errors == NULL) return RCN_E_INVAL;
  *errors = (rcn_buf){0};
  if (jsonl == NULL && len != 0) return RCN_E_INVAL;
  dag d = {0};
  rcn_status st = dag_read_journal(&d, jsonl, len);
  if (st == RCN_OK) st = dag_sort_seqs(&d);
  if (st == RCN_OK) st = dag_report(&d, errors);
  if (st != RCN_OK) rcn_buf_free(errors);
  free(d.rows);
  free(d.seqs);
  return st;
}
