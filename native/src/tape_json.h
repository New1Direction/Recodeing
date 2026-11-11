/* A strict JSON reader and the korg-ledger@v1 canonical writer. Private to the tape module.
 *
 * The reader builds a small tree. It is stricter than most JSON libraries on purpose: a ledger
 * verifier must never be able to read one event two ways, so duplicate keys, invalid UTF-8, lone
 * surrogates, unescaped control characters, trailing bytes and very deep nesting are all refused.
 * Numbers outside the ledger's integer domain are NOT refused by the reader: the chain verifier has
 * to name them in an error line, so they are kept and refused by the writer instead. */
#ifndef RCN_TAPE_JSON_H
#define RCN_TAPE_JSON_H

#include "rcn_internal.h"

#include <stdbool.h>

/* Containers nested deeper than this are refused, which bounds the reader's and writer's recursion. */
#define TJ_MAX_DEPTH 256

/* 2^53 - 1: the largest integer every implementation of the ledger can hold exactly. */
#define TJ_SAFE_INT_MAX INT64_C(9007199254740991)

typedef enum tj_kind { TJ_NULL, TJ_FALSE, TJ_TRUE, TJ_NUMBER, TJ_STRING, TJ_ARRAY, TJ_OBJECT } tj_kind;

/* Decoded text: well-formed UTF-8 with escapes resolved. It may contain NUL bytes, so it carries a
 * length; bytes[len] is also NUL. */
typedef struct tj_str {
  const uint8_t *bytes;
  size_t len;
} tj_str;

typedef struct tj_value tj_value;
typedef struct tj_member tj_member;

typedef struct tj_number {
  const char *text; /* the token as written; points into the parsed input, not NUL-terminated */
  size_t len;
  bool is_int;   /* true when the token denotes an integer within +-TJ_SAFE_INT_MAX (2.0 and 2e0 do) */
  int64_t value; /* that integer; 0 when is_int is false */
} tj_number;

struct tj_value {
  tj_kind kind;
  union {
    tj_number number;
    tj_str string;
    struct {
      tj_value *items;
      size_t count;
    } array;
    struct {
      tj_member *members; /* sorted ascending by key code point; keys are unique */
      size_t count;
    } object;
  } as;
};

struct tj_member {
  tj_str key;
  tj_value value;
};

typedef struct tj_chunk tj_chunk;

/* One parsed document. Everything the tree points at lives in the chunks, except number tokens,
 * which point into the input: the input must outlive the document. */
typedef struct tj_doc {
  tj_chunk *chunks;
  size_t next_chunk;
  tj_value root;
} tj_doc;

/* Parse exactly one JSON value surrounded by optional whitespace. On RCN_OK the caller owns *doc
 * and releases it with tj_doc_free. On failure (RCN_E_PARSE or RCN_E_NOMEM) *doc is left zeroed. */
rcn_status tj_parse(const char *text, size_t len, tj_doc *doc);

/* Release a document and zero it. Safe on a zeroed document. */
void tj_doc_free(tj_doc *doc);

/* The member of an object named by a NUL-terminated key, or NULL when value is NULL, is not an
 * object, or has no such member. */
const tj_value *tj_get(const tj_value *value, const char *key);

/* True when value is a number that denotes a ledger integer (spec section 9.2); *out receives it.
 * Booleans, strings and NULL are not integers. */
bool tj_ledger_int(const tj_value *value, int64_t *out);

/* True when value is a string of exactly len bytes equal to text. */
bool tj_string_is(const tj_value *value, const char *text, size_t len);

/* Append the canonical form of value to out. Returns RCN_E_RANGE at the first number (in canonical
 * order) outside the ledger's integer domain, and points *offender (when not NULL) at it; out then
 * holds a partial result the caller must discard. RCN_E_NOMEM when memory runs out. */
rcn_status tj_write(const tj_value *value, rcn_buf *out, const tj_value **offender);

/* tj_write for an object, leaving out its own members named in omit[0..omit_count). Members of
 * nested objects are never left out. RCN_E_INVAL when value is not an object. */
rcn_status tj_write_without(const tj_value *value, const char *const *omit, size_t omit_count, rcn_buf *out,
                            const tj_value **offender);

#endif /* RCN_TAPE_JSON_H */
