/* Strict JSON reader and korg-ledger@v1 canonical writer. The contract is in tape_json.h. */
#include "tape_json.h"

#include <inttypes.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

/* ------------------------------------------------------------------------------------------------
 * Memory. A document is freed as a whole, so the tree is carved out of a few large chunks: one
 * free per chunk, and no error path has to walk a half-built tree.
 * ---------------------------------------------------------------------------------------------- */

struct tj_chunk {
  tj_chunk *next;
  size_t used;
  size_t cap;
};

#define ARENA_ALIGN _Alignof(max_align_t)
#define CHUNK_HEADER ((sizeof(tj_chunk) + ARENA_ALIGN - 1) / ARENA_ALIGN * ARENA_ALIGN)
#define CHUNK_FIRST ((size_t)4096)
#define CHUNK_LARGEST ((size_t)1 << 20)

static tj_chunk *arena_add_chunk(tj_doc *doc, size_t at_least) {
  size_t cap = doc->next_chunk != 0 ? doc->next_chunk : CHUNK_FIRST;
  if (cap < CHUNK_LARGEST) doc->next_chunk = cap * 2;
  if (cap < at_least) cap = at_least;
  tj_chunk *chunk = (tj_chunk *)malloc(CHUNK_HEADER + cap);
  if (chunk == NULL) return NULL;
  chunk->next = doc->chunks;
  chunk->used = 0;
  chunk->cap = cap;
  doc->chunks = chunk;
  return chunk;
}

static void *arena_alloc(tj_doc *doc, size_t size) {
  if (size > SIZE_MAX - CHUNK_HEADER - ARENA_ALIGN) return NULL;
  size = (size + ARENA_ALIGN - 1) / ARENA_ALIGN * ARENA_ALIGN;
  tj_chunk *chunk = doc->chunks;
  if (chunk == NULL || chunk->cap - chunk->used < size) {
    chunk = arena_add_chunk(doc, size);
    if (chunk == NULL) return NULL;
  }
  void *memory = (uint8_t *)chunk + CHUNK_HEADER + chunk->used;
  chunk->used += size;
  return memory;
}

static void *arena_copy_items(tj_doc *doc, const void *items, size_t count, size_t item_size) {
  if (count > SIZE_MAX / item_size) return NULL;
  void *copy = arena_alloc(doc, count * item_size);
  if (copy != NULL) memcpy(copy, items, count * item_size);
  return copy;
}

void tj_doc_free(tj_doc *doc) {
  if (doc == NULL) return;
  tj_chunk *chunk = doc->chunks;
  while (chunk != NULL) {
    tj_chunk *next = chunk->next;
    free(chunk);
    chunk = next;
  }
  memset(doc, 0, sizeof *doc);
}

/* ------------------------------------------------------------------------------------------------
 * Reader
 * ---------------------------------------------------------------------------------------------- */

typedef struct parser {
  const uint8_t *text;
  size_t len;
  size_t pos;
  tj_doc *doc;
  /* A container's size is unknown until it closes, so its children wait on these stacks and are
   * copied into the document in one piece. Nested containers use the space above their parent's. */
  tj_value *values;
  size_t value_count;
  size_t value_cap;
  tj_member *members;
  size_t member_count;
  size_t member_cap;
} parser;

static rcn_status parse_value(parser *p, unsigned depth, tj_value *out);

/* Double a stack. Returns the new block, or NULL with the old block still valid. */
static void *grown(void *items, size_t *cap, size_t item_size) {
  size_t wanted = *cap != 0 ? *cap * 2 : 16;
  if (wanted > SIZE_MAX / item_size) return NULL;
  void *bigger = realloc(items, wanted * item_size);
  if (bigger != NULL) *cap = wanted;
  return bigger;
}

static rcn_status push_value(parser *p, const tj_value *value) {
  if (p->value_count == p->value_cap) {
    tj_value *bigger = (tj_value *)grown(p->values, &p->value_cap, sizeof *bigger);
    if (bigger == NULL) return RCN_E_NOMEM;
    p->values = bigger;
  }
  p->values[p->value_count++] = *value;
  return RCN_OK;
}

static rcn_status push_member(parser *p, const tj_member *member) {
  if (p->member_count == p->member_cap) {
    tj_member *bigger = (tj_member *)grown(p->members, &p->member_cap, sizeof *bigger);
    if (bigger == NULL) return RCN_E_NOMEM;
    p->members = bigger;
  }
  p->members[p->member_count++] = *member;
  return RCN_OK;
}

static void skip_space(parser *p) {
  while (p->pos < p->len) {
    uint8_t c = p->text[p->pos];
    if (c != ' ' && c != '\t' && c != '\n' && c != '\r') return;
    p->pos++;
  }
}

static bool eat(parser *p, char wanted) {
  if (p->pos >= p->len || p->text[p->pos] != (uint8_t)wanted) return false;
  p->pos++;
  return true;
}

static bool is_digit(uint8_t c) { return c >= '0' && c <= '9'; }

static rcn_status parse_literal(parser *p, const char *word, tj_kind kind, tj_value *out) {
  size_t n = strlen(word);
  if (p->len - p->pos < n || memcmp(p->text + p->pos, word, n) != 0) return RCN_E_PARSE;
  p->pos += n;
  out->kind = kind;
  return RCN_OK;
}

/* ---- strings ---- */

/* Length of the well-formed UTF-8 sequence at s (Unicode 15, table 3-7), or 0. Overlong forms,
 * surrogates and anything above U+10FFFF are malformed. */
static size_t utf8_sequence(const uint8_t *s, size_t avail) {
  uint8_t lead = s[0];
  uint8_t low = 0x80, high = 0xBF; /* bounds of the second byte */
  size_t need;
  if (lead < 0x80) return 1;
  if (lead >= 0xC2 && lead <= 0xDF) {
    need = 2;
  } else if (lead >= 0xE0 && lead <= 0xEF) {
    need = 3;
    if (lead == 0xE0) low = 0xA0;
    if (lead == 0xED) high = 0x9F;
  } else if (lead >= 0xF0 && lead <= 0xF4) {
    need = 4;
    if (lead == 0xF0) low = 0x90;
    if (lead == 0xF4) high = 0x8F;
  } else {
    return 0;
  }
  if (avail < need || s[1] < low || s[1] > high) return 0;
  for (size_t i = 2; i < need; i++) {
    if ((s[i] & 0xC0) != 0x80) return 0;
  }
  return need;
}

static size_t encode_utf8(uint32_t cp, uint8_t *out) {
  if (cp < 0x80) {
    out[0] = (uint8_t)cp;
    return 1;
  }
  if (cp < 0x800) {
    out[0] = (uint8_t)(0xC0 | (cp >> 6));
    out[1] = (uint8_t)(0x80 | (cp & 0x3F));
    return 2;
  }
  if (cp < 0x10000) {
    out[0] = (uint8_t)(0xE0 | (cp >> 12));
    out[1] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
    out[2] = (uint8_t)(0x80 | (cp & 0x3F));
    return 3;
  }
  out[0] = (uint8_t)(0xF0 | (cp >> 18));
  out[1] = (uint8_t)(0x80 | ((cp >> 12) & 0x3F));
  out[2] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
  out[3] = (uint8_t)(0x80 | (cp & 0x3F));
  return 4;
}

/* The value of four hex digits at text[at..at+4), or -1. */
static int32_t hex4(const uint8_t *text, size_t at, size_t end) {
  if (end - at < 4) return -1;
  int32_t value = 0;
  for (size_t i = at; i < at + 4; i++) {
    uint8_t c = text[i];
    int32_t digit;
    if (c >= '0' && c <= '9') {
      digit = c - '0';
    } else if (c >= 'a' && c <= 'f') {
      digit = c - 'a' + 10;
    } else if (c >= 'A' && c <= 'F') {
      digit = c - 'A' + 10;
    } else {
      return -1;
    }
    value = value * 16 + digit;
  }
  return value;
}

/* Decode "\uXXXX" at *at, or a "\uD8xx\uDCxx" pair. A surrogate without its partner has no code
 * point, so it cannot be written canonically and is refused. */
static rcn_status decode_unicode_escape(const uint8_t *text, size_t end, size_t *at, uint8_t *out,
                                        size_t *out_len) {
  size_t i = *at + 2;
  int32_t unit = hex4(text, i, end);
  if (unit < 0) return RCN_E_PARSE;
  i += 4;
  uint32_t cp = (uint32_t)unit;
  if (cp >= 0xDC00 && cp <= 0xDFFF) return RCN_E_PARSE;
  if (cp >= 0xD800 && cp <= 0xDBFF) {
    if (end - i < 6 || text[i] != '\\' || text[i + 1] != 'u') return RCN_E_PARSE;
    int32_t low = hex4(text, i + 2, end);
    if (low < 0xDC00 || low > 0xDFFF) return RCN_E_PARSE;
    cp = 0x10000 + ((cp - 0xD800) << 10) + ((uint32_t)low - 0xDC00);
    i += 6;
  }
  *out_len += encode_utf8(cp, out + *out_len);
  *at = i;
  return RCN_OK;
}

static rcn_status decode_escape(const uint8_t *text, size_t end, size_t *at, uint8_t *out, size_t *out_len) {
  size_t i = *at + 1;
  if (i >= end) return RCN_E_PARSE;
  uint8_t plain;
  switch (text[i]) {
    case '"': plain = '"'; break;
    case '\\': plain = '\\'; break;
    case '/': plain = '/'; break;
    case 'b': plain = '\b'; break;
    case 'f': plain = '\f'; break;
    case 'n': plain = '\n'; break;
    case 'r': plain = '\r'; break;
    case 't': plain = '\t'; break;
    case 'u': return decode_unicode_escape(text, end, at, out, out_len);
    default: return RCN_E_PARSE;
  }
  out[(*out_len)++] = plain;
  *at = i + 1;
  return RCN_OK;
}

/* Index of the quote that closes the string whose content starts at `start`, or p->len if none. */
static size_t find_closing_quote(const parser *p, size_t start) {
  size_t i = start;
  while (i < p->len && p->text[i] != '"') i += p->text[i] == '\\' ? 2 : 1;
  return i < p->len ? i : p->len;
}

/* Decode text[start..end) into out, which has room for end - start bytes. That is always enough:
 * every escape is longer than the UTF-8 it stands for, and everything else is copied as is. */
static rcn_status decode_string(const uint8_t *text, size_t start, size_t end, uint8_t *out, size_t *out_len) {
  size_t i = start;
  size_t n = 0;
  while (i < end) {
    uint8_t c = text[i];
    if (c == '\\') {
      rcn_status st = decode_escape(text, end, &i, out, &n);
      if (st != RCN_OK) return st;
    } else if (c < 0x20) {
      return RCN_E_PARSE; /* JSON requires control characters to be escaped */
    } else {
      size_t width = utf8_sequence(text + i, end - i);
      if (width == 0) return RCN_E_PARSE;
      memcpy(out + n, text + i, width);
      n += width;
      i += width;
    }
  }
  *out_len = n;
  return RCN_OK;
}

static rcn_status parse_string(parser *p, tj_str *out) {
  size_t start = p->pos + 1;
  size_t end = find_closing_quote(p, start);
  if (end >= p->len) return RCN_E_PARSE;
  uint8_t *bytes = (uint8_t *)arena_alloc(p->doc, end - start + 1);
  if (bytes == NULL) return RCN_E_NOMEM;
  size_t len = 0;
  rcn_status st = decode_string(p->text, start, end, bytes, &len);
  if (st != RCN_OK) return st;
  bytes[len] = 0;
  out->bytes = bytes;
  out->len = len;
  p->pos = end + 1;
  return RCN_OK;
}

/* ---- numbers ---- */

/* The parts of a number token: sign, integer digits, fraction digits, exponent. */
typedef struct number_parts {
  bool negative;
  const uint8_t *int_digits;
  size_t int_len;
  const uint8_t *frac_digits;
  size_t frac_len;
  bool exp_negative;
  uint64_t exp; /* saturated at EXP_SATURATED */
} number_parts;

/* No input has 10^17 digits, so an exponent this large always decides the result by itself and its
 * exact value no longer matters. Saturating here keeps every later sum inside 64 bits. */
#define EXP_SATURATED UINT64_C(100000000000000000)

/* Split the token at p->pos by the JSON grammar: -? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)? */
static rcn_status scan_number(parser *p, number_parts *parts) {
  const uint8_t *text = p->text;
  size_t len = p->len;
  size_t i = p->pos;
  memset(parts, 0, sizeof *parts);
  if (i < len && text[i] == '-') {
    parts->negative = true;
    i++;
  }
  size_t int_start = i;
  if (i >= len || !is_digit(text[i])) return RCN_E_PARSE;
  if (text[i] == '0') {
    i++; /* a leading zero stands alone: "01" is not a number */
  } else {
    while (i < len && is_digit(text[i])) i++;
  }
  parts->int_digits = text + int_start;
  parts->int_len = i - int_start;
  if (i < len && text[i] == '.') {
    size_t frac_start = ++i;
    while (i < len && is_digit(text[i])) i++;
    if (i == frac_start) return RCN_E_PARSE;
    parts->frac_digits = text + frac_start;
    parts->frac_len = i - frac_start;
  }
  if (i < len && (text[i] == 'e' || text[i] == 'E')) {
    i++;
    if (i < len && (text[i] == '+' || text[i] == '-')) parts->exp_negative = text[i++] == '-';
    size_t exp_start = i;
    for (; i < len && is_digit(text[i]); i++) {
      if (parts->exp < EXP_SATURATED) parts->exp = parts->exp * 10 + (uint64_t)(text[i] - '0');
    }
    if (i == exp_start) return RCN_E_PARSE;
  }
  p->pos = i;
  return RCN_OK;
}

static uint8_t digit_at(const number_parts *parts, size_t index) {
  return index < parts->int_len ? parts->int_digits[index] : parts->frac_digits[index - parts->int_len];
}

/* The ledger integer a token denotes, if it denotes one. Worked in decimal digits, never through a
 * double: 2^53 + 1 must not round into range and 1e-400 must not round to zero.
 *
 * Read the integer and fraction digits as one string; `point` says how many of them sit left of
 * the decimal point once the exponent is applied (more than the string holds means zeros follow). */
static bool ledger_integer(const number_parts *parts, int64_t *out) {
  size_t total = parts->int_len + parts->frac_len;
  uint64_t point;
  if (!parts->exp_negative) {
    point = (uint64_t)parts->int_len + parts->exp;
  } else {
    point = parts->exp >= parts->int_len ? 0 : parts->int_len - parts->exp;
  }
  size_t whole = point < total ? (size_t)point : total;
  for (size_t i = whole; i < total; i++) {
    if (digit_at(parts, i) != '0') return false; /* a real fraction */
  }
  size_t first = 0;
  while (first < whole && digit_at(parts, first) == '0') first++;
  if (first == whole) {
    *out = 0; /* also covers -0, which every implementation writes as 0 */
    return true;
  }
  uint64_t zeros = point - whole; /* trailing zeros the exponent adds */
  size_t digits = whole - first;
  if (digits > 16 || zeros > 16 || digits + zeros > 16) return false; /* 2^53 - 1 has 16 digits */
  int64_t value = 0;
  for (size_t i = first; i < whole; i++) value = value * 10 + (digit_at(parts, i) - '0');
  for (uint64_t i = 0; i < zeros; i++) value *= 10;
  if (value > TJ_SAFE_INT_MAX) return false;
  *out = parts->negative ? -value : value;
  return true;
}

static rcn_status parse_number(parser *p, tj_value *out) {
  size_t start = p->pos;
  number_parts parts;
  rcn_status st = scan_number(p, &parts);
  if (st != RCN_OK) return st;
  out->kind = TJ_NUMBER;
  out->as.number.text = (const char *)p->text + start;
  out->as.number.len = p->pos - start;
  out->as.number.is_int = ledger_integer(&parts, &out->as.number.value);
  return RCN_OK;
}

/* ---- containers ---- */

static rcn_status parse_array(parser *p, unsigned depth, tj_value *out) {
  if (depth >= TJ_MAX_DEPTH) return RCN_E_PARSE;
  size_t base = p->value_count;
  p->pos++;
  skip_space(p);
  if (!eat(p, ']')) {
    for (;;) {
      tj_value item;
      rcn_status st = parse_value(p, depth + 1, &item);
      if (st == RCN_OK) st = push_value(p, &item);
      if (st != RCN_OK) return st;
      skip_space(p);
      if (eat(p, ']')) break;
      if (!eat(p, ',')) return RCN_E_PARSE;
    }
  }
  size_t count = p->value_count - base;
  tj_value *items = NULL;
  if (count > 0) {
    items = (tj_value *)arena_copy_items(p->doc, p->values + base, count, sizeof *items);
    if (items == NULL) return RCN_E_NOMEM;
  }
  p->value_count = base;
  out->kind = TJ_ARRAY;
  out->as.array.items = items;
  out->as.array.count = count;
  return RCN_OK;
}

/* Order by code point. The keys are well-formed UTF-8, where byte order and code point order are
 * the same thing; UTF-16 order (what a JavaScript sort gives) differs above U+FFFF. */
static int compare_keys(const tj_str *a, const tj_str *b) {
  size_t shared = a->len < b->len ? a->len : b->len;
  int order = shared > 0 ? memcmp(a->bytes, b->bytes, shared) : 0;
  if (order != 0) return order;
  return (a->len > b->len) - (a->len < b->len);
}

static int compare_members(const void *a, const void *b) {
  return compare_keys(&((const tj_member *)a)->key, &((const tj_member *)b)->key);
}

static rcn_status parse_member(parser *p, unsigned depth, tj_member *member) {
  skip_space(p);
  if (p->pos >= p->len || p->text[p->pos] != '"') return RCN_E_PARSE;
  rcn_status st = parse_string(p, &member->key);
  if (st != RCN_OK) return st;
  skip_space(p);
  if (!eat(p, ':')) return RCN_E_PARSE;
  return parse_value(p, depth + 1, &member->value);
}

/* Move the members above `base` into the document, sorted, and refuse a key that occurs twice:
 * two readers could otherwise disagree about which value an event holds. */
static rcn_status close_object(parser *p, size_t base, tj_value *out) {
  size_t count = p->member_count - base;
  tj_member *members = NULL;
  if (count > 0) {
    members = (tj_member *)arena_copy_items(p->doc, p->members + base, count, sizeof *members);
    if (members == NULL) return RCN_E_NOMEM;
    qsort(members, count, sizeof *members, compare_members);
    for (size_t i = 1; i < count; i++) {
      if (compare_keys(&members[i - 1].key, &members[i].key) == 0) return RCN_E_PARSE;
    }
  }
  p->member_count = base;
  out->kind = TJ_OBJECT;
  out->as.object.members = members;
  out->as.object.count = count;
  return RCN_OK;
}

static rcn_status parse_object(parser *p, unsigned depth, tj_value *out) {
  if (depth >= TJ_MAX_DEPTH) return RCN_E_PARSE;
  size_t base = p->member_count;
  p->pos++;
  skip_space(p);
  if (!eat(p, '}')) {
    for (;;) {
      tj_member member;
      rcn_status st = parse_member(p, depth, &member);
      if (st == RCN_OK) st = push_member(p, &member);
      if (st != RCN_OK) return st;
      skip_space(p);
      if (eat(p, '}')) break;
      if (!eat(p, ',')) return RCN_E_PARSE;
    }
  }
  return close_object(p, base, out);
}

static rcn_status parse_value(parser *p, unsigned depth, tj_value *out) {
  /* Values are copied around whole, so no part of one is ever left indeterminate. */
  memset(out, 0, sizeof *out);
  skip_space(p);
  if (p->pos >= p->len) return RCN_E_PARSE;
  switch (p->text[p->pos]) {
    case '{': return parse_object(p, depth, out);
    case '[': return parse_array(p, depth, out);
    case '"':
      out->kind = TJ_STRING;
      return parse_string(p, &out->as.string);
    case 't': return parse_literal(p, "true", TJ_TRUE, out);
    case 'f': return parse_literal(p, "false", TJ_FALSE, out);
    case 'n': return parse_literal(p, "null", TJ_NULL, out);
    default: return parse_number(p, out);
  }
}

rcn_status tj_parse(const char *text, size_t len, tj_doc *doc) {
  memset(doc, 0, sizeof *doc);
  parser p = {.text = (const uint8_t *)text, .len = len, .doc = doc};
  rcn_status st = parse_value(&p, 0, &doc->root);
  if (st == RCN_OK) {
    skip_space(&p);
    if (p.pos != p.len) st = RCN_E_PARSE;
  }
  free(p.values);
  free(p.members);
  if (st != RCN_OK) tj_doc_free(doc);
  return st;
}

/* ------------------------------------------------------------------------------------------------
 * Queries
 * ---------------------------------------------------------------------------------------------- */

const tj_value *tj_get(const tj_value *value, const char *key) {
  if (value == NULL || value->kind != TJ_OBJECT) return NULL;
  size_t len = strlen(key);
  for (size_t i = 0; i < value->as.object.count; i++) {
    const tj_member *member = &value->as.object.members[i];
    if (member->key.len == len && memcmp(member->key.bytes, key, len) == 0) return &member->value;
  }
  return NULL;
}

bool tj_ledger_int(const tj_value *value, int64_t *out) {
  if (value == NULL || value->kind != TJ_NUMBER || !value->as.number.is_int) return false;
  *out = value->as.number.value;
  return true;
}

bool tj_string_is(const tj_value *value, const char *text, size_t len) {
  if (value == NULL || value->kind != TJ_STRING || value->as.string.len != len) return false;
  return len == 0 || memcmp(value->as.string.bytes, text, len) == 0;
}

/* ------------------------------------------------------------------------------------------------
 * Canonical writer. Byte for byte what Python's
 *   json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
 * produces for the ledger's domain. Strings come from the reader, so they are well-formed UTF-8.
 * ---------------------------------------------------------------------------------------------- */

static rcn_status write_value(const tj_value *value, rcn_buf *out, const tj_value **offender);

static rcn_status put(rcn_buf *out, const void *data, size_t len) {
  return rcn_buf_append(out, data, len) == 0 ? RCN_OK : RCN_E_NOMEM;
}

static rcn_status put_text(rcn_buf *out, const char *text) { return put(out, text, strlen(text)); }

static bool is_verbatim(uint8_t c) { return c >= 0x20 && c <= 0x7e && c != '"' && c != '\\'; }

/* Decode one multi-byte sequence that the reader has already validated. */
static size_t decode_utf8(const uint8_t *s, uint32_t *cp) {
  if (s[0] < 0xE0) {
    *cp = ((uint32_t)(s[0] & 0x1F) << 6) | (uint32_t)(s[1] & 0x3F);
    return 2;
  }
  if (s[0] < 0xF0) {
    *cp = ((uint32_t)(s[0] & 0x0F) << 12) | ((uint32_t)(s[1] & 0x3F) << 6) | (uint32_t)(s[2] & 0x3F);
    return 3;
  }
  *cp = ((uint32_t)(s[0] & 0x07) << 18) | ((uint32_t)(s[1] & 0x3F) << 12) | ((uint32_t)(s[2] & 0x3F) << 6) |
        (uint32_t)(s[3] & 0x3F);
  return 4;
}

static const char *short_escape(uint8_t c) {
  switch (c) {
    case '"': return "\\\"";
    case '\\': return "\\\\";
    case '\n': return "\\n";
    case '\r': return "\\r";
    case '\t': return "\\t";
    case '\b': return "\\b";
    case '\f': return "\\f";
    default: return NULL;
  }
}

/* Write the one character at s that cannot appear as itself; *width receives its length in s. */
static rcn_status write_escaped(rcn_buf *out, const uint8_t *s, size_t *width) {
  const char *known = short_escape(s[0]);
  *width = 1;
  if (known != NULL) return put_text(out, known);
  uint32_t cp = s[0];
  if (cp >= 0x80) *width = decode_utf8(s, &cp);
  int failed;
  if (cp < 0x10000) {
    failed = rcn_buf_printf(out, "\\u%04x", (unsigned)cp);
  } else {
    /* Above the BMP the escape is the UTF-16 surrogate pair, as ensure_ascii writes it. */
    cp -= 0x10000;
    failed = rcn_buf_printf(out, "\\u%04x\\u%04x", (unsigned)(0xD800 + (cp >> 10)), (unsigned)(0xDC00 + (cp & 0x3FF)));
  }
  return failed == 0 ? RCN_OK : RCN_E_NOMEM;
}

static rcn_status write_string(rcn_buf *out, tj_str text) {
  rcn_status st = put(out, "\"", 1);
  size_t i = 0;
  while (st == RCN_OK && i < text.len) {
    size_t run = i;
    while (run < text.len && is_verbatim(text.bytes[run])) run++;
    if (run > i) {
      st = put(out, text.bytes + i, run - i);
      i = run;
    } else {
      size_t width = 0;
      st = write_escaped(out, text.bytes + i, &width);
      i += width;
    }
  }
  return st == RCN_OK ? put(out, "\"", 1) : st;
}

static rcn_status write_number(const tj_value *value, rcn_buf *out, const tj_value **offender) {
  if (!value->as.number.is_int) {
    if (offender != NULL) *offender = value;
    return RCN_E_RANGE;
  }
  return rcn_buf_printf(out, "%" PRId64, value->as.number.value) == 0 ? RCN_OK : RCN_E_NOMEM;
}

static rcn_status write_array(const tj_value *value, rcn_buf *out, const tj_value **offender) {
  rcn_status st = put(out, "[", 1);
  for (size_t i = 0; st == RCN_OK && i < value->as.array.count; i++) {
    if (i > 0) st = put(out, ",", 1);
    if (st == RCN_OK) st = write_value(&value->as.array.items[i], out, offender);
  }
  return st == RCN_OK ? put(out, "]", 1) : st;
}

static bool is_omitted(tj_str key, const char *const *omit, size_t omit_count) {
  for (size_t i = 0; i < omit_count; i++) {
    size_t len = strlen(omit[i]);
    if (key.len == len && memcmp(key.bytes, omit[i], len) == 0) return true;
  }
  return false;
}

/* The members are already in canonical order: the reader sorted them. */
static rcn_status write_object(const tj_value *value, const char *const *omit, size_t omit_count, rcn_buf *out,
                               const tj_value **offender) {
  rcn_status st = put(out, "{", 1);
  bool first = true;
  for (size_t i = 0; st == RCN_OK && i < value->as.object.count; i++) {
    const tj_member *member = &value->as.object.members[i];
    if (is_omitted(member->key, omit, omit_count)) continue;
    if (!first) st = put(out, ",", 1);
    first = false;
    if (st == RCN_OK) st = write_string(out, member->key);
    if (st == RCN_OK) st = put(out, ":", 1);
    if (st == RCN_OK) st = write_value(&member->value, out, offender);
  }
  return st == RCN_OK ? put(out, "}", 1) : st;
}

static rcn_status write_value(const tj_value *value, rcn_buf *out, const tj_value **offender) {
  switch (value->kind) {
    case TJ_NULL: return put_text(out, "null");
    case TJ_FALSE: return put_text(out, "false");
    case TJ_TRUE: return put_text(out, "true");
    case TJ_NUMBER: return write_number(value, out, offender);
    case TJ_STRING: return write_string(out, value->as.string);
    case TJ_ARRAY: return write_array(value, out, offender);
    case TJ_OBJECT: return write_object(value, NULL, 0, out, offender);
  }
  return RCN_E_INVAL;
}

rcn_status tj_write(const tj_value *value, rcn_buf *out, const tj_value **offender) {
  if (value == NULL || out == NULL) return RCN_E_INVAL;
  return write_value(value, out, offender);
}

rcn_status tj_write_without(const tj_value *value, const char *const *omit, size_t omit_count, rcn_buf *out,
                            const tj_value **offender) {
  if (value == NULL || out == NULL || value->kind != TJ_OBJECT) return RCN_E_INVAL;
  return write_object(value, omit, omit_count, out, offender);
}
