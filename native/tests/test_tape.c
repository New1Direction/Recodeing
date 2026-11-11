/* Tests for the tape module: SHA-256, HMAC-SHA256, canonical JSON, the entry hash, chain and
 * causal-link verification, and every frozen korg-ledger@v1 conformance vector.
 *
 * The vectors are read from tests/vectors. The directory is found from RECODE_TAPE_VECTORS when
 * that is set, otherwise relative to this binary (build/../tests/vectors), so the test works from
 * the repository root and from native/. */
#include "check.h"

#include "rcn_internal.h"
#include "sha256.h"
#include "tape_json.h"

#include <dirent.h>
#include <limits.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <mach-o/dyld.h>
#endif

#define ZEROS64 "0000000000000000000000000000000000000000000000000000000000000000"
#define COUNT_OF(array) (sizeof(array) / sizeof((array)[0]))

static const char BROKEN_LINK[] = "prev_hash breaks the chain (an event was inserted, deleted, or reordered)";
static const char TAMPERED[] = "entry_hash mismatch (content was tampered)";
static const char NOT_CHAINED[] = "missing entry_hash (event is not chained)";

/* ============================================================================================
 * SHA-256 and HMAC
 * ========================================================================================== */

static void sha_hex(const void *data, size_t len, char out[65]) {
  uint8_t digest[32];
  rcn_sha256((const uint8_t *)data, len, digest);
  rcn_hex(digest, sizeof digest, out);
}

/* FIPS 180-4 / NIST CAVP example messages. */
static void test_sha256_nist_vectors(void) {
  char hex[65];
  sha_hex("", 0, hex);
  CHECK_EQ_STR(hex, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
  sha_hex(NULL, 0, hex);
  CHECK_EQ_STR(hex, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
  sha_hex("abc", 3, hex);
  CHECK_EQ_STR(hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
  const char *m448 = "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
  sha_hex(m448, strlen(m448), hex);
  CHECK_EQ_STR(hex, "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
  const char *m896 = "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrs"
                     "mnopqrstnopqrstu";
  sha_hex(m896, strlen(m896), hex);
  CHECK_EQ_STR(hex, "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1");
  size_t million = 1000000;
  char *a = (char *)malloc(million);
  CHECK(a != NULL);
  if (a != NULL) {
    memset(a, 'a', million);
    sha_hex(a, million, hex);
    CHECK_EQ_STR(hex, "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    free(a);
  }
}

/* Message lengths around the points where the padding spills into another block. */
static void test_sha256_padding_edges(void) {
  static const struct {
    size_t len;
    const char *hex;
  } cases[] = {
      {55, "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"},
      {56, "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"},
      {57, "f13b2d724659eb3bf47f2dd6af1accc87b81f09f59f2b75e5c0bed6589dfe8c6"},
      {63, "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34"},
      {64, "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"},
      {65, "635361c48bb9eab14198e76ea8ab7f1a41685d6ad62aa9146d301d4f17eb0ae0"},
      {119, "31eba51c313a5c08226adf18d4a359cfdfd8d2e816b13f4af952f7ea6584dcfb"},
      {120, "2f3d335432c70b580af0e8e1b3674a7c020d683aa5f73aaaedfdc55af904c21c"},
      {128, "6836cf13bac400e9105071cd6af47084dfacad4e5e302c94bfed24e013afb73e"},
  };
  char message[128];
  memset(message, 'a', sizeof message);
  for (size_t i = 0; i < COUNT_OF(cases); i++) {
    char hex[65];
    sha_hex(message, cases[i].len, hex);
    CHECK_EQ_STR(hex, cases[i].hex);
  }
}

/* The streaming form must give the same digest however the message is cut up. */
static void test_sha256_streaming(void) {
  static const size_t steps[] = {1, 7, 63, 64, 65, 3, 130, 0, 200};
  uint8_t message[1000];
  for (size_t i = 0; i < sizeof message; i++) message[i] = (uint8_t)((i * 7 + 3) & 0xff);
  rcn_sha256_ctx ctx;
  rcn_sha256_init(&ctx);
  size_t at = 0;
  for (size_t turn = 0; at < sizeof message; turn++) {
    size_t take = steps[turn % COUNT_OF(steps)];
    if (take > sizeof message - at) take = sizeof message - at;
    rcn_sha256_update(&ctx, message + at, take);
    at += take;
  }
  uint8_t digest[32];
  rcn_sha256_final(&ctx, digest);
  char hex[65];
  rcn_hex(digest, sizeof digest, hex);
  CHECK_EQ_STR(hex, "1e9bc38cbf860b9ec31918b065f9b52476c549a782e0e7990bed8ce3868d2371");
}

static void test_hex(void) {
  static const uint8_t bytes[] = {0x00, 0x0f, 0xa5, 0xff, 0x10};
  char out[11];
  memset(out, 'x', sizeof out);
  rcn_hex(bytes, sizeof bytes, out);
  CHECK_EQ_STR(out, "000fa5ff10");
  memset(out, 'x', sizeof out);
  rcn_hex(bytes, 0, out);
  CHECK_EQ_STR(out, "");
}

static void hmac_hex(const uint8_t *key, size_t key_len, const void *data, size_t len, char out[65]) {
  uint8_t mac[32];
  rcn_hmac_sha256(key, key_len, (const uint8_t *)data, len, mac);
  rcn_hex(mac, sizeof mac, out);
}

/* RFC 4231 test cases 1-4, 6 and 7 (case 5 is about truncated output, which this API does not have). */
static void test_hmac_rfc4231(void) {
  char hex[65];
  uint8_t key[131];
  uint8_t data[50];

  memset(key, 0x0b, 20);
  hmac_hex(key, 20, "Hi There", 8, hex);
  CHECK_EQ_STR(hex, "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");

  const char *question = "what do ya want for nothing?";
  hmac_hex((const uint8_t *)"Jefe", 4, question, strlen(question), hex);
  CHECK_EQ_STR(hex, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");

  memset(key, 0xaa, 20);
  memset(data, 0xdd, 50);
  hmac_hex(key, 20, data, 50, hex);
  CHECK_EQ_STR(hex, "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe");

  for (uint8_t i = 0; i < 25; i++) key[i] = (uint8_t)(i + 1);
  memset(data, 0xcd, 50);
  hmac_hex(key, 25, data, 50, hex);
  CHECK_EQ_STR(hex, "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b");

  memset(key, 0xaa, 131);
  const char *six = "Test Using Larger Than Block-Size Key - Hash Key First";
  hmac_hex(key, 131, six, strlen(six), hex);
  CHECK_EQ_STR(hex, "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");

  const char *seven = "This is a test using a larger than block-size key and a larger than block-size data. "
                      "The key needs to be hashed before being used by the HMAC algorithm.";
  hmac_hex(key, 131, seven, strlen(seven), hex);
  CHECK_EQ_STR(hex, "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2");
}

/* Keys of exactly one block and one byte more take different paths; an empty key is still a key. */
static void test_hmac_key_lengths(void) {
  char hex[65];
  uint8_t key[65];
  memset(key, 'k', sizeof key);
  hmac_hex(key, 64, "block-sized key", 15, hex);
  CHECK_EQ_STR(hex, "fa828622183c28b475ecd957cc29b1fe479712fa50bb4333dd58b526dcd751b1");
  hmac_hex(key, 65, "one past the block", 18, hex);
  CHECK_EQ_STR(hex, "53a8ecf6ed6e2432f0156280c1ba9af14e3ea42946af73f45d2e28a80a611405");
  hmac_hex(key, 0, "", 0, hex);
  CHECK_EQ_STR(hex, "b613679a0814d9ec772f95d778c35fc5ff1697c493715653c6c712144292c5ad");
  hmac_hex(NULL, 0, NULL, 0, hex);
  CHECK_EQ_STR(hex, "b613679a0814d9ec772f95d778c35fc5ff1697c493715653c6c712144292c5ad");
}

/* ============================================================================================
 * Canonical JSON
 * ========================================================================================== */

typedef struct canon_case {
  const char *input;
  const char *expected;
} canon_case;

static void expect_canon_n(const char *input, size_t len, const char *expected) {
  int before = check_failures;
  rcn_buf out = {0};
  rcn_status st = rcn_tape_canonicalize(input, len, &out);
  CHECK_EQ_INT(st, RCN_OK);
  if (st == RCN_OK) {
    CHECK_EQ_STR((const char *)out.ptr, expected);
    CHECK_EQ_INT(out.len, strlen(expected));
  }
  if (check_failures != before) fprintf(stderr, "  input: %.*s\n", (int)(len > 200 ? 200 : len), input);
  rcn_buf_free(&out);
}

static void expect_canon(const char *input, const char *expected) { expect_canon_n(input, strlen(input), expected); }

static void expect_status_n(const char *input, size_t len, rcn_status expected) {
  int before = check_failures;
  rcn_buf out = {0};
  rcn_status st = rcn_tape_canonicalize(input, len, &out);
  CHECK_EQ_INT(st, expected);
  CHECK(out.ptr == NULL && out.len == 0 && out.cap == 0); /* a failed call hands back nothing to free */
  if (check_failures != before) fprintf(stderr, "  input: %.*s\n", (int)(len > 200 ? 200 : len), input);
  rcn_buf_free(&out);
}

static void expect_all(const char *const *inputs, size_t count, rcn_status expected) {
  for (size_t i = 0; i < count; i++) expect_status_n(inputs[i], strlen(inputs[i]), expected);
}

/* Every expected value in this table was produced by CPython:
 *   json.dumps(json.loads(input), sort_keys=True, separators=(",", ":"))
 * Bytes outside printable ASCII are written as octal escapes. */
static const canon_case PYTHON_CASES[] = {
    /* key order: by code point, shorter prefix first, never by UTF-16 unit or by escaped text */
    {"{\"b\":1,\"a\":2,\"\":3,\"aa\":4,\"B\":5,\"ab\":6,\"a\\u0000\":7}",
     "{\"\":3,\"B\":5,\"a\":2,\"a\\u0000\":7,\"aa\":4,\"ab\":6,\"b\":1}"},
    {"{\"\\ud83d\\ude00\":1,\"\\uffff\":2,\"\\ue000\":3,\"\\ud7ff\":4}",
     "{\"\\ud7ff\":4,\"\\ue000\":3,\"\\uffff\":2,\"\\ud83d\\ude00\":1}"},
    {"{\"\360\237\230\200\":1,\"\357\277\277\":2,\"\303\251\":3,\"z\":4,\"~\":5}",
     "{\"z\":4,\"~\":5,\"\\u00e9\":3,\"\\uffff\":2,\"\\ud83d\\ude00\":1}"},
    {"{\"\\u00e9\":1,\"z\":2,\"Z\":3,\"\\\\\":4}", "{\"Z\":3,\"\\\\\":4,\"z\":2,\"\\u00e9\":1}"},
    {"{\"a\360\237\230\200\":1,\"a\":2,\"a\357\277\277\":3,\"a\303\251\":4,\"ab\":5}",
     "{\"a\":2,\"ab\":5,\"a\\u00e9\":4,\"a\\uffff\":3,\"a\\ud83d\\ude00\":1}"},
    {"{\"z\":{\"b\":1,\"a\":2},\"a\":[{\"d\":1,\"c\":2}]}", "{\"a\":[{\"c\":2,\"d\":1}],\"z\":{\"a\":2,\"b\":1}}"},
    {"{\"10\":1,\"9\":2,\"1\":3,\"-1\":4,\"01\":5}", "{\"-1\":4,\"01\":5,\"1\":3,\"10\":1,\"9\":2}"},
    /* every escape class */
    {"\"\\\" \\\\ \\/ \\b \\f \\n \\r \\t\"", "\"\\\" \\\\ / \\b \\f \\n \\r \\t\""},
    {"\"\\u0000\\u0001\\u001f\\u007f\\u0080\"", "\"\\u0000\\u0001\\u001f\\u007f\\u0080\""},
    {"\"\\u00E9\\u00e9\\uABCD\\uabcd\"", "\"\\u00e9\\u00e9\\uabcd\\uabcd\""},
    {"\"\303\251\344\270\255\360\237\230\200\342\200\250\342\200\251\"",
     "\"\\u00e9\\u4e2d\\ud83d\\ude00\\u2028\\u2029\""},
    /* the first and last code point of every UTF-8 length, and both sides of the surrogate gap */
    {"\"\177\302\200\337\277\340\240\200\355\237\277\356\200\200\357\277\277\360\220\200\200\364\217\277\277\"",
     "\"\\u007f\\u0080\\u07ff\\u0800\\ud7ff\\ue000\\uffff\\ud800\\udc00\\udbff\\udfff\""},
    {"\"\\ud834\\udd1e\\uD834\\uDD1E\"", "\"\\ud834\\udd1e\\ud834\\udd1e\""},
    {"\"/ < > & ' ` ~ ! space\"", "\"/ < > & ' ` ~ ! space\""},
    {"\"a\177b\"", "\"a\\u007fb\""},
    {"{\"k\\n\\\"\":\"v\\t\\\\\"}", "{\"k\\n\\\"\":\"v\\t\\\\\"}"},
    /* structure and whitespace */
    {"{\"z\": [3, 2], \"a\": {\"y\": 1, \"x\": 2}}", "{\"a\":{\"x\":2,\"y\":1},\"z\":[3,2]}"},
    {" \011\015\012{ \"a\" : [ ] , \"b\" : { } , \"c\" : [ 1 , [ 2 , [ 3 ] ] ] } \012",
     "{\"a\":[],\"b\":{},\"c\":[1,[2,[3]]]}"},
    {"null", "null"},
    {"true", "true"},
    {"false", "false"},
    {"0", "0"},
    {"-1", "-1"},
    {"\"x\"", "\"x\""},
    {"\"\"", "\"\""},
    {"[]", "[]"},
    {"{}", "{}"},
    {"[null,true,false]", "[null,true,false]"},
    {"{\"a\":{\"b\":{\"c\":{\"d\":[1,{\"e\":null}]}}}}", "{\"a\":{\"b\":{\"c\":{\"d\":[1,{\"e\":null}]}}}}"},
    /* integers at the edge of the domain */
    {"9007199254740991", "9007199254740991"},
    {"-9007199254740991", "-9007199254740991"},
    {"-0", "0"},
    {"[0,-0,123,-456]", "[0,0,123,-456]"},
};

static void test_canon_matches_python(void) {
  for (size_t i = 0; i < COUNT_OF(PYTHON_CASES); i++) expect_canon(PYTHON_CASES[i].input, PYTHON_CASES[i].expected);
}

/* The examples the specification itself gives (SPEC.md section 2 and js/conformance.mjs). */
static void test_canon_spec_examples(void) {
  expect_canon("{\"z\": [3, 2], \"a\": {\"y\": 1, \"x\": 2}}", "{\"a\":{\"x\":2,\"y\":1},\"z\":[3,2]}");
  expect_canon("{\"a\":\"\303\251\"}", "{\"a\":\"\\u00e9\"}");
  expect_canon("{\"a\":\"\360\235\204\236\"}", "{\"a\":\"\\ud834\\udd1e\"}");
}

/* Keys that differ only in how a reader might normalise them are different keys. */
static void test_canon_keys_are_not_normalised(void) {
  expect_canon("{\"a\":1,\"A\":2}", "{\"A\":2,\"a\":1}");
  expect_canon("{\"a \":1,\"a\":2}", "{\"a\":2,\"a \":1}");
  /* precomposed e-acute and "e" + combining acute */
  expect_canon("{\"\303\251\":1,\"e\\u0301\":2}", "{\"e\\u0301\":2,\"\\u00e9\":1}");
}

/* Section 9.2: a number with a zero fraction or an exponent is the integer it denotes. Python would
 * print these as floats, so the expected values here follow the header, not json.dumps. */
static void test_canon_integral_floats(void) {
  static const canon_case cases[] = {
      {"1e2", "100"},
      {"1E2", "100"},
      {"1e+2", "100"},
      {"-1e2", "-100"},
      {"2.0", "2"},
      {"-2.0", "-2"},
      {"2.000", "2"},
      {"0.0", "0"},
      {"-0.0", "0"},
      {"0e0", "0"},
      {"0e-400", "0"},
      {"0.000e99999999999999999999999999", "0"},
      {"100e-2", "1"},
      {"1.5e1", "15"},
      {"0.5e1", "5"},
      {"0.0000000000000000000000001e25", "1"},
      {"1e15", "1000000000000000"},
      {"9007199254740991.0", "9007199254740991"},
      {"90071992547409910e-1", "9007199254740991"},
      {"-900719925474099.1e1", "-9007199254740991"},
      {"[2.0,1e2,{\"n\":3.00e0}]", "[2,100,{\"n\":3}]"},
  };
  for (size_t i = 0; i < COUNT_OF(cases); i++) expect_canon(cases[i].input, cases[i].expected);
}

static void test_canon_number_range(void) {
  static const char *const out_of_domain[] = {
      "9007199254740992",  /* 2^53 */
      "-9007199254740992",
      "9007199254740993",  /* 2^53 + 1: a double would round this to 2^53 */
      "9007199254740992.0",
      "9007199254740991.5",
      "123456789012345678901234567890",
      "2.5",
      "-2.5",
      "0.1",
      "1e-1",
      "1e16",
      "1e400",
      "1e-400",  /* a double would round this to zero */
      "4.9e-324",
      "1e99999999999999999999",
      "1e-99999999999999999999",
      "[1,2,3.5]",
      "{\"a\":[1,{\"b\":1.5}]}",
      "{\"ok\":1,\"big\":18446744073709551616}",
  };
  expect_all(out_of_domain, COUNT_OF(out_of_domain), RCN_E_RANGE);
}

static void test_canon_rejects_bad_numbers(void) {
  static const char *const inputs[] = {
      "NaN",  "nan",  "Infinity", "-Infinity", "+Infinity", "inf",   "-inf",  "01",    "-01",   "00",  "+1",
      ".5",   "1.",   "1.e5",     "1e",        "1e+",       "1e-",   "-",     "--1",   "0x10",  "1_0", "1,000",
      "1.2.3", "1e2e3", "- 1",    "0b1",       "1f",        "1e2.5", "\331\241" /* ARABIC-INDIC DIGIT ONE */,
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
}

static void test_canon_rejects_duplicate_keys(void) {
  static const char *const inputs[] = {
      "{\"a\":1,\"a\":2}",
      "{\"a\":1,\"b\":2,\"a\":1}",
      "{\"a\":1,\"\\u0061\":2}", /* the same key, spelled with an escape */
      "{\"x\":{\"k\":1,\"k\":1}}",
      "[{\"\":1,\"\":2}]",
      "{\"\303\251\":1,\"\\u00e9\":2}",
      "{\"\\ud83d\\ude00\":1,\"\360\237\230\200\":2}",
      "{\"entry_hash\":\"a\",\"entry_hash\":\"b\"}",
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
}

static void test_canon_rejects_invalid_utf8(void) {
  static const char *const inputs[] = {
      "\"\200\"",             /* a continuation byte on its own */
      "\"\277\"",
      "\"\300\200\"",         /* overlong U+0000 */
      "\"\301\277\"",         /* overlong U+007F */
      "\"\340\200\200\"",     /* overlong, three bytes */
      "\"\340\237\277\"",
      "\"\355\240\200\"",     /* U+D800 encoded directly */
      "\"\355\277\277\"",     /* U+DFFF encoded directly */
      "\"\360\200\200\200\"", /* overlong, four bytes */
      "\"\360\217\277\277\"",
      "\"\364\220\200\200\"", /* U+110000 */
      "\"\365\200\200\200\"",
      "\"\376\"",
      "\"\377\"",
      "\"\303\"",         /* cut short */
      "\"\342\202\"",
      "\"\360\237\230\"",
      "\"\303(\"",        /* lead byte followed by ASCII */
      "\"\342(\241\"",    /* three bytes: the second is not a continuation byte */
      "\"\342\202(\"",    /* three bytes: the third is not a continuation byte */
      "\"\342\202\342\"", /* ... or is another lead byte */
      "\"\360\237(\200\"",    /* four bytes: the third is not a continuation byte */
      "\"\360\237\230(\"",    /* four bytes: the fourth is not a continuation byte */
      "\"\360\237\230\300\"",
      "{\"\377\":1}",     /* in a key */
      "\377",             /* outside any string */
      "[1,\302\240 2]",   /* NO-BREAK SPACE is not JSON whitespace */
      "\357\273\277{}",   /* a byte order mark */
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
}

static void test_canon_rejects_lone_surrogates(void) {
  static const char *const inputs[] = {
      "\"\\ud800\"",        "\"\\udbff\"",         "\"\\udc00\"",        "\"\\udfff\"",        "\"\\uD83D\"",
      "\"\\ud800x\"",       "\"\\ud800\\u0041\"",  "\"\\ud800\\ud800\"", "\"\\udc00\\ud800\"", "\"\\ud83d\\n\"",
      "\"\\ud83d\\ude0\"",  "\"\\ud83d\\\\ude00\"", "{\"\\ud800\":1}",    "\"\\ud83d \\ude00\"",
      /* a high surrogate followed by an escape just above the low-surrogate range */
      "\"\\ud800\\ue000\"", "\"\\udbff\\uffff\"",
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
}

static void test_canon_rejects_bad_strings(void) {
  static const char *const inputs[] = {
      "\"\\x41\"", "\"\\u12\"", "\"\\u12G4\"", "\"\\u 123\"", "\"\\u+123\"", "\"\\'\"",  "\"\\a\"", "\"\\U0041\"",
      "\"\\\"",    "\"\\",      "\"abc",       "\"",          "\"a\tb\"",    "\"a\nb\"", "\"a\037b\"", "'a'",
      "\"\\u12g4\"", "\"\\u00zz\"", "\"\\u{41}\"", "\"\\u004\"",
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
  /* A raw NUL inside a string and after a value: only visible with an explicit length. */
  expect_status_n("\"a\0b\"", 5, RCN_E_PARSE);
  expect_status_n("1\0", 2, RCN_E_PARSE);
  expect_status_n("\0", 1, RCN_E_PARSE);
}

static void test_canon_rejects_bad_structure(void) {
  static const char *const inputs[] = {
      "",        " ",       "\n",          "[1,]",      "[,1]",          "[1 2]",   "[1,,2]",       "{,}",
      "{\"a\"}", "{\"a\":}", "{\"a\":1,}", "{a:1}",     "{'a':1}",       "{1:2}",   "{\"a\" 1}",    "{\"a\":1 \"b\":2}",
      "[",       "{",       "]",           "}",         "[}",            "{]",      "[1",           "{\"a\":1",
      "{\"a\"",  "{\"a\":", ":",           ",",         "{null:1}",      "[1;2]",   "{\"a\"=1}",    "//x\n1",
      "tru",     "TRUE",    "True",        "nul",       "None",          "fals",    "undefined",    "/**/1",
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
}

static void test_canon_rejects_trailing_garbage(void) {
  static const char *const inputs[] = {
      "{} x", "1 2", "[1],", "{}{}", "null null", "truex", "nulll", "1x", "\"a\"\"b\"", "{}\n{}", "[]]", "{}}", "0 ,",
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
}

/* Build `depth` nested containers: open repeated, then core, then close repeated. */
static char *nested(const char *open, const char *core, const char *close, size_t depth) {
  size_t open_len = strlen(open), core_len = strlen(core), close_len = strlen(close);
  char *text = (char *)malloc(depth * (open_len + close_len) + core_len + 1);
  if (text == NULL) return NULL;
  char *at = text;
  for (size_t i = 0; i < depth; i++, at += open_len) memcpy(at, open, open_len);
  memcpy(at, core, core_len);
  at += core_len;
  for (size_t i = 0; i < depth; i++, at += close_len) memcpy(at, close, close_len);
  *at = '\0';
  return text;
}

static void expect_depth(const char *open, const char *core, const char *close, size_t depth, bool accepted) {
  char *text = nested(open, core, close, depth);
  CHECK(text != NULL);
  if (text == NULL) return;
  if (accepted) {
    expect_canon(text, text); /* these inputs are already canonical */
  } else {
    expect_status_n(text, strlen(text), RCN_E_PARSE);
  }
  free(text);
}

static void test_canon_depth_limit(void) {
  expect_depth("[", "", "]", 256, true);
  expect_depth("[", "", "]", 257, false);
  expect_depth("{\"a\":", "1", "}", 256, true);
  expect_depth("{\"a\":", "1", "}", 257, false);
  expect_depth("[{\"a\":", "[]", "}]", 127, true);   /* 2 * 127 + 1 = 255 containers */
  expect_depth("[{\"a\":", "[[]]", "}]", 127, true); /* 256 */
  expect_depth("[{\"a\":", "[[[]]]", "}]", 127, false);
  /* Scalars inside the deepest allowed container do not count as a level. */
  expect_depth("[", "1,\"x\",null", "]", 256, true);
  /* A hostile depth must be refused without exhausting the stack. */
  expect_depth("[", "", "", 200000, false);
  expect_depth("{\"k\":", "", "", 200000, false);
}

/* Large inputs cross the reader's internal chunk and stack growth boundaries. */
static void test_canon_large_inputs(void) {
  enum { KEYS = 3000, REPEATS = 50000 };
  rcn_buf input = {0}, expected = {0};
  bool built = rcn_buf_append_str(&input, "{") == 0 && rcn_buf_append_str(&expected, "{") == 0;
  for (int i = 0; built && i < KEYS; i++) {
    /* written in descending order, expected in ascending order */
    built = rcn_buf_printf(&input, "%s\"k%04d\": [%d, {\"v\": \"%d\"}]", i ? ", " : "", KEYS - 1 - i, i, i) == 0 &&
            rcn_buf_printf(&expected, "%s\"k%04d\":[%d,{\"v\":\"%d\"}]", i ? "," : "", i, KEYS - 1 - i,
                           KEYS - 1 - i) == 0;
  }
  built = built && rcn_buf_append_str(&input, "}") == 0 && rcn_buf_append_str(&expected, "}") == 0;
  CHECK(built);
  if (built) expect_canon_n((const char *)input.ptr, input.len, (const char *)expected.ptr);
  rcn_buf_free(&input);
  rcn_buf_free(&expected);

  built = rcn_buf_append_str(&input, "\"") == 0 && rcn_buf_append_str(&expected, "\"") == 0;
  for (int i = 0; built && i < REPEATS; i++) {
    built = rcn_buf_append_str(&input, "\303\251\\n\360\237\230\200z") == 0 &&
            rcn_buf_append_str(&expected, "\\u00e9\\n\\ud83d\\ude00z") == 0;
  }
  built = built && rcn_buf_append_str(&input, "\"") == 0 && rcn_buf_append_str(&expected, "\"") == 0;
  CHECK(built);
  if (built) expect_canon_n((const char *)input.ptr, input.len, (const char *)expected.ptr);
  rcn_buf_free(&input);
  rcn_buf_free(&expected);
}

/* Many small values make the reader's memory grow piece by piece until the pieces stop doubling,
 * and make a container's children end in a different piece from the one they started in. */
static void test_canon_many_small_values(void) {
  enum { ITEMS = 120000 };
  rcn_buf text = {0};
  bool built = rcn_buf_append_str(&text, "[") == 0;
  for (int i = 0; built && i < ITEMS; i++) {
    built = rcn_buf_printf(&text, "%s[\"v%d\",%d,{\"k\":[]}]", i ? "," : "", i, i) == 0;
  }
  built = built && rcn_buf_append_str(&text, "]") == 0;
  CHECK(built);
  if (built) expect_canon_n((const char *)text.ptr, text.len, (const char *)text.ptr); /* already canonical */
  rcn_buf_free(&text);
}

/* One key that is long, and many keys that only differ at the very end. */
static void test_canon_long_keys(void) {
  enum { KEY = 20000, KEYS = 200 };
  char *stem = (char *)malloc(KEY + 1);
  CHECK(stem != NULL);
  if (stem == NULL) return;
  memset(stem, 'k', KEY);
  stem[KEY] = '\0';
  rcn_buf input = {0}, expected = {0};
  /* Written in descending order. The stem alone is a prefix of every other key, so it sorts first. */
  bool built = rcn_buf_append_str(&input, "{") == 0 && rcn_buf_printf(&expected, "{\"%s\":null", stem) == 0;
  for (int i = 0; built && i < KEYS; i++) {
    built = rcn_buf_printf(&input, "\"%s%03d\":%d,", stem, KEYS - 1 - i, i) == 0 &&
            rcn_buf_printf(&expected, ",\"%s%03d\":%d", stem, i, KEYS - 1 - i) == 0;
  }
  built = built && rcn_buf_printf(&input, "\"%s\":null}", stem) == 0 && rcn_buf_append_str(&expected, "}") == 0;
  CHECK(built);
  if (built) expect_canon_n((const char *)input.ptr, input.len, (const char *)expected.ptr);
  free(stem);
  rcn_buf_free(&input);
  rcn_buf_free(&expected);
}

static void test_canon_arguments(void) {
  rcn_buf out = {0};
  CHECK_EQ_INT(rcn_tape_canonicalize("1", 1, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_tape_canonicalize(NULL, 3, &out), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_tape_canonicalize(NULL, 0, &out), RCN_E_PARSE); /* an empty text holds no value */
  /* The length decides where the text ends, not a NUL. */
  expect_canon_n("123456", 3, "123");
  expect_canon_n("{\"a\":1}garbage", 7, "{\"a\":1}");
}

/* ============================================================================================
 * Entry hash
 * ========================================================================================== */

static rcn_status entry_hash(const char *event, const char *key, char out[65]) {
  return rcn_tape_entry_hash(event, strlen(event), (const uint8_t *)key, key != NULL ? strlen(key) : 0, out);
}

/* Expected values computed with CPython hashlib/hmac over the canonical preimage
 *   {"prev_hash":"00..00","seq_id":1,"x":"y"} */
static void test_entry_hash_known_answers(void) {
  const char *event = "{\"seq_id\": 1, \"x\": \"y\", \"prev_hash\": \"" ZEROS64 "\"}";
  char hex[65];
  CHECK_EQ_INT(entry_hash(event, NULL, hex), RCN_OK);
  CHECK_EQ_STR(hex, "faf7d5d5d29ad043344572e49b90f09a313a3cafcc7cc5bb4fd6bf6817985916");
  CHECK_EQ_INT(entry_hash(event, "k", hex), RCN_OK);
  CHECK_EQ_STR(hex, "6cb218587fbab9c5b1628211d2ac896bd094c24248c8e6480a0cea71dcac0317");
  /* A key of length zero is still keyed mode: only a NULL key selects plain SHA-256. */
  CHECK_EQ_INT(entry_hash(event, "", hex), RCN_OK);
  CHECK_EQ_STR(hex, "838b461b3f53f4e5c934e5dfb0898f87b7dbe7b242926246c2976e71fd6d7a4e");
  CHECK_EQ_INT(entry_hash("{}", NULL, hex), RCN_OK);
  CHECK_EQ_STR(hex, "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a");
}

static void test_entry_hash_excludes_hash_fields(void) {
  const char *plain = "{\"seq_id\":1,\"x\":\"y\",\"prev_hash\":\"" ZEROS64 "\"}";
  const char *stamped = "{\"entry_hash\":\"ffff\",\"seq_id\":1,\"event_sig\":\"ZmFrZS1zaWc=\",\"x\":\"y\","
                        "\"prev_hash\":\"" ZEROS64 "\"}";
  char a[65], b[65];
  CHECK_EQ_INT(entry_hash(plain, NULL, a), RCN_OK);
  CHECK_EQ_INT(entry_hash(stamped, NULL, b), RCN_OK);
  CHECK_EQ_STR(a, b);
  /* prev_hash is part of the preimage: that is the chain link. */
  CHECK_EQ_INT(entry_hash("{\"seq_id\":1,\"x\":\"y\",\"prev_hash\":\"f" ZEROS64 "\"}", NULL, b), RCN_OK);
  CHECK(strcmp(a, b) != 0);
  /* Only the event's own members are left out; the same names deeper down are payload. */
  const char *nested_names = "{\"seq_id\":1,\"x\":{\"entry_hash\":\"kept\",\"event_sig\":\"kept\"},"
                             "\"prev_hash\":\"" ZEROS64 "\"}";
  CHECK_EQ_INT(entry_hash(nested_names, NULL, b), RCN_OK);
  CHECK_EQ_STR(b, "10646942bd2fa03717992cd754914a66bf548af5152cabe9a3366f4c118be9f9");
}

static void test_entry_hash_errors(void) {
  char hex[65] = "untouched";
  CHECK_EQ_INT(entry_hash("[1,2]", NULL, hex), RCN_E_PARSE); /* valid JSON, but not an event */
  CHECK_EQ_INT(entry_hash("\"event\"", NULL, hex), RCN_E_PARSE);
  CHECK_EQ_INT(entry_hash("{\"a\":1", NULL, hex), RCN_E_PARSE);
  CHECK_EQ_INT(entry_hash("{\"a\":1,\"a\":1}", NULL, hex), RCN_E_PARSE);
  CHECK_EQ_INT(entry_hash("{\"n\":9007199254740992}", NULL, hex), RCN_E_RANGE);
  CHECK_EQ_INT(entry_hash("{\"n\":0.5}", NULL, hex), RCN_E_RANGE);
  CHECK_EQ_STR(hex, ""); /* no stale hash is left behind on failure */
  CHECK_EQ_INT(rcn_tape_entry_hash("{}", 2, NULL, 0, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_tape_entry_hash(NULL, 2, NULL, 0, hex), RCN_E_INVAL);
  /* A number that only lives in a field outside the preimage does not matter. */
  CHECK_EQ_INT(entry_hash("{\"entry_hash\":1.5,\"event_sig\":1e99}", NULL, hex), RCN_OK);
  CHECK_EQ_STR(hex, "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a");
}

/* ============================================================================================
 * Chain verification on journals built here
 * ========================================================================================== */

typedef struct ledger {
  rcn_buf text;
  char tip[65];
  const char *key;
} ledger;

static void ledger_init(ledger *l, const char *key) {
  memset(l, 0, sizeof *l);
  memcpy(l->tip, ZEROS64, 65);
  l->key = key;
}

/* Append one chained event. `members` is the payload without braces. */
static void ledger_append(ledger *l, const char *members) {
  rcn_buf event = {0};
  char hash[65] = "";
  CHECK(rcn_buf_printf(&event, "{%s,\"prev_hash\":\"%s\"}", members, l->tip) == 0);
  CHECK_EQ_INT(entry_hash(event.ptr != NULL ? (const char *)event.ptr : "", l->key, hash), RCN_OK);
  CHECK(rcn_buf_printf(&l->text, "{%s,\"prev_hash\":\"%s\",\"entry_hash\":\"%s\"}\n", members, l->tip, hash) == 0);
  memcpy(l->tip, hash, sizeof hash);
  rcn_buf_free(&event);
}

/* Append a line as given and make `hash` (at most 64 characters) the value the next event links to. */
static void ledger_append_raw(ledger *l, const char *line, const char *hash) {
  CHECK(rcn_buf_printf(&l->text, "%s\n", line) == 0);
  snprintf(l->tip, sizeof l->tip, "%s", hash);
}

static void ledger_standard(ledger *l, const char *key) {
  ledger_init(l, key);
  ledger_append(l, "\"seq_id\":1,\"tool_name\":\"user_prompt\",\"args\":{\"prompt\":\"alpha\"}");
  ledger_append(l, "\"seq_id\":2,\"tool_name\":\"llm_inference\",\"args\":{\"model\":\"bravo\"},\"triggered_by\":1");
  ledger_append(l, "\"seq_id\":3,\"tool_name\":\"Edit\",\"args\":{\"path\":\"charlie.c\"},\"triggered_by\":2");
  ledger_append(l, "\"seq_id\":4,\"tool_name\":\"Bash\",\"args\":{\"command\":\"delta\"},\"triggered_by\":2");
}

/* Verify and compare the outcome. want_tip and want_count are skipped when NULL / negative. */
static void expect_chain(const char *text, size_t len, const char *key, const char *want_errors, const char *want_tip,
                         long long want_count) {
  rcn_buf errors = {0};
  char tip[65] = "";
  uint64_t count = 99;
  size_t key_len = key != NULL ? strlen(key) : 0;
  rcn_status st = rcn_tape_verify_chain(text, len, (const uint8_t *)key, key_len, &errors, tip, &count);
  CHECK_EQ_INT(st, RCN_OK);
  CHECK_EQ_STR((const char *)errors.ptr, want_errors);
  if (want_tip != NULL) CHECK_EQ_STR(tip, want_tip);
  if (want_count >= 0) CHECK_EQ_INT(count, want_count);
  rcn_buf_free(&errors);
}

/* Copy the 0-based lines of `text` named in `order` into `out`. */
static void pick_lines(const rcn_buf *text, const int *order, size_t count, rcn_buf *out) {
  for (size_t i = 0; i < count; i++) {
    const char *line = (const char *)text->ptr;
    for (int skip = 0; skip < order[i]; skip++) line = strchr(line, '\n') + 1;
    size_t len = (size_t)(strchr(line, '\n') - line) + 1;
    CHECK(rcn_buf_append(out, line, len) == 0);
  }
}

static void test_chain_intact(void) {
  ledger l;
  ledger_standard(&l, NULL);
  expect_chain((const char *)l.text.ptr, l.text.len, NULL, "", l.tip, 4);
  rcn_buf_free(&l.text);

  ledger_standard(&l, "a secret key");
  expect_chain((const char *)l.text.ptr, l.text.len, "a secret key", "", l.tip, 4);
  rcn_buf_free(&l.text);
}

static void test_chain_empty_journal(void) {
  static const char only_blank_lines[] = "\n\n  \r\n\t\n";
  expect_chain("", 0, NULL, "", ZEROS64, 0);
  expect_chain(NULL, 0, NULL, "", ZEROS64, 0);
  expect_chain(only_blank_lines, sizeof only_blank_lines - 1, NULL, "", ZEROS64, 0);
}

/* Blank lines, CRLF line ends and a missing final newline do not change the verdict. */
static void test_chain_line_handling(void) {
  ledger l;
  ledger_standard(&l, NULL);
  rcn_buf spaced = {0};
  const char *line = (const char *)l.text.ptr;
  CHECK(rcn_buf_append_str(&spaced, "\n \t\r\n") == 0);
  for (int i = 0; i < 4; i++) {
    const char *end = strchr(line, '\n');
    CHECK(rcn_buf_append_str(&spaced, "  ") == 0);
    CHECK(rcn_buf_append(&spaced, line, (size_t)(end - line)) == 0);
    CHECK(rcn_buf_append_str(&spaced, i < 3 ? " \r\n\r\n\n" : "") == 0); /* the last line has no newline */
    line = end + 1;
  }
  expect_chain((const char *)spaced.ptr, spaced.len, NULL, "", l.tip, 4);
  rcn_buf_free(&spaced);
  rcn_buf_free(&l.text);
}

static void test_chain_changed_content(void) {
  ledger l;
  ledger_standard(&l, NULL);
  char *hit = strstr((char *)l.text.ptr, "bravo");
  CHECK(hit != NULL);
  if (hit != NULL) {
    hit[0] = 'B';
    char want[128];
    snprintf(want, sizeof want, "seq 2: %s\n", TAMPERED);
    expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 4);
  }
  rcn_buf_free(&l.text);
}

/* Flip one bit of every byte of a journal in turn: no single change may verify clean. */
static void flip_every_byte(const char *key, uint8_t mask) {
  ledger l;
  ledger_standard(&l, key);
  size_t key_len = key != NULL ? strlen(key) : 0;
  size_t undetected = 0;
  for (size_t i = 0; i < l.text.len; i++) {
    l.text.ptr[i] ^= mask;
    rcn_buf errors = {0};
    rcn_status st = rcn_tape_verify_chain((const char *)l.text.ptr, l.text.len, (const uint8_t *)key, key_len, &errors,
                                          NULL, NULL);
    if (st == RCN_OK && errors.len == 0) {
      undetected++;
      fprintf(stderr, "  undetected change at byte %zu (mask 0x%02x)\n", i, mask);
    }
    rcn_buf_free(&errors);
    l.text.ptr[i] ^= mask;
  }
  CHECK_EQ_INT(undetected, 0);
  rcn_buf_free(&l.text);
}

static void test_chain_every_single_byte_change(void) {
  flip_every_byte(NULL, 0x01);
  flip_every_byte(NULL, 0x20);
  flip_every_byte(NULL, 0x80);
  flip_every_byte("a secret key", 0x01);
}

static void test_chain_deleted_line(void) {
  ledger l;
  ledger_standard(&l, NULL);
  rcn_buf cut = {0};
  char want[160];
  pick_lines(&l.text, (const int[]){0, 2, 3}, 3, &cut);
  snprintf(want, sizeof want, "seq 3: %s\n", BROKEN_LINK);
  expect_chain((const char *)cut.ptr, cut.len, NULL, want, l.tip, 3);
  rcn_buf_free(&cut);

  /* Deleting the first event leaves a journal that does not start at the genesis hash. */
  pick_lines(&l.text, (const int[]){1, 2, 3}, 3, &cut);
  snprintf(want, sizeof want, "seq 2: %s\n", BROKEN_LINK);
  expect_chain((const char *)cut.ptr, cut.len, NULL, want, l.tip, 3);
  rcn_buf_free(&cut);
  rcn_buf_free(&l.text);
}

/* Cutting the tail off leaves a valid shorter chain. Only the tip shows it, which is why
 * rcn_tape_verify_chain reports the tip for the caller to compare with an anchored one. */
static void test_chain_truncated_tail(void) {
  ledger l;
  ledger_init(&l, NULL);
  ledger_append(&l, "\"seq_id\":1");
  ledger_append(&l, "\"seq_id\":2");
  char tip_at_two[65];
  memcpy(tip_at_two, l.tip, sizeof tip_at_two);
  size_t len_at_two = l.text.len;
  ledger_append(&l, "\"seq_id\":3");
  expect_chain((const char *)l.text.ptr, len_at_two, NULL, "", tip_at_two, 2);
  CHECK(strcmp(tip_at_two, l.tip) != 0);
  rcn_buf_free(&l.text);
}

static void test_chain_swapped_lines(void) {
  ledger l;
  ledger_standard(&l, NULL);
  rcn_buf swapped = {0};
  char want[400];
  pick_lines(&l.text, (const int[]){0, 2, 1, 3}, 4, &swapped);
  /* Each moved event is still internally intact; three links no longer line up. */
  snprintf(want, sizeof want, "seq 3: %s\nseq 2: %s\nseq 4: %s\n", BROKEN_LINK, BROKEN_LINK, BROKEN_LINK);
  expect_chain((const char *)swapped.ptr, swapped.len, NULL, want, l.tip, 4);
  rcn_buf_free(&swapped);
  rcn_buf_free(&l.text);
}

static void test_chain_inserted_line(void) {
  ledger l;
  ledger_standard(&l, NULL);
  rcn_buf replayed = {0};
  char want[160];
  pick_lines(&l.text, (const int[]){0, 1, 1, 2, 3}, 5, &replayed);
  snprintf(want, sizeof want, "seq 2: %s\n", BROKEN_LINK);
  expect_chain((const char *)replayed.ptr, replayed.len, NULL, want, l.tip, 5);
  rcn_buf_free(&replayed);
  rcn_buf_free(&l.text);
}

static void test_chain_wrong_key(void) {
  char every_event[400];
  snprintf(every_event, sizeof every_event, "seq 1: %s\nseq 2: %s\nseq 3: %s\nseq 4: %s\n", TAMPERED, TAMPERED,
           TAMPERED, TAMPERED);
  ledger l;
  ledger_standard(&l, "the right key");
  expect_chain((const char *)l.text.ptr, l.text.len, "the wrong key", every_event, l.tip, 4);
  expect_chain((const char *)l.text.ptr, l.text.len, "the right ke", every_event, l.tip, 4);
  expect_chain((const char *)l.text.ptr, l.text.len, "", every_event, l.tip, 4);
  expect_chain((const char *)l.text.ptr, l.text.len, NULL, every_event, l.tip, 4); /* no key for a keyed chain */
  rcn_buf_free(&l.text);

  ledger_standard(&l, NULL);
  expect_chain((const char *)l.text.ptr, l.text.len, "a key nobody used", every_event, l.tip, 4);
  rcn_buf_free(&l.text);
}

static void test_chain_missing_entry_hash(void) {
  char want[320];
  ledger l;
  ledger_init(&l, NULL);
  ledger_append(&l, "\"seq_id\":1");
  /* Nothing can link to an event that was never chained, so its successor is reported too. */
  ledger_append_raw(&l, "{\"seq_id\":2,\"prev_hash\":\"" ZEROS64 "\"}", ZEROS64);
  ledger_append(&l, "\"seq_id\":3");
  snprintf(want, sizeof want, "seq 2: %s\nseq 3: %s\n", NOT_CHAINED, BROKEN_LINK);
  expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 3);
  rcn_buf_free(&l.text);

  /* null counts as missing, and when it is the last event there is no tip to report. */
  ledger_init(&l, NULL);
  ledger_append(&l, "\"seq_id\":1");
  ledger_append_raw(&l, "{\"seq_id\":2,\"entry_hash\":null}", ZEROS64);
  snprintf(want, sizeof want, "seq 2: %s\n", NOT_CHAINED);
  expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, ZEROS64, 2);
  rcn_buf_free(&l.text);
}

static void test_chain_malformed_hash_fields(void) {
  char want[400];
  ledger l;
  ledger_init(&l, NULL);
  ledger_append(&l, "\"seq_id\":1");
  char upper[65];
  for (size_t i = 0; i < 65; i++) upper[i] = (l.tip[i] >= 'a' && l.tip[i] <= 'f') ? (char)(l.tip[i] - 32) : l.tip[i];
  /* Hex is lowercase by definition: the same digits in upper case are a different string. */
  rcn_buf shouted = {0};
  CHECK(rcn_buf_printf(&shouted, "{\"seq_id\":1,\"prev_hash\":\"" ZEROS64 "\",\"entry_hash\":\"%s\"}\n", upper) == 0);
  snprintf(want, sizeof want, "seq 1: %s\n", TAMPERED);
  expect_chain((const char *)shouted.ptr, shouted.len, NULL, want, ZEROS64, 1);
  rcn_buf_free(&shouted);
  rcn_buf_free(&l.text);

  /* An entry_hash that is not a string can neither match nor be linked to. */
  ledger_init(&l, NULL);
  ledger_append_raw(&l, "{\"seq_id\":1,\"prev_hash\":\"" ZEROS64 "\",\"entry_hash\":5}", "5");
  ledger_append_raw(&l, "{\"seq_id\":2,\"prev_hash\":5,\"entry_hash\":true}", "");
  snprintf(want, sizeof want, "seq 1: %s\nseq 2: %s\nseq 2: %s\n", TAMPERED, BROKEN_LINK, TAMPERED);
  expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, ZEROS64, 2);
  rcn_buf_free(&l.text);

  /* A missing or non-string prev_hash breaks the link even on the first event. */
  ledger_init(&l, NULL);
  static const char HASH_OF_EMPTY[] = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
  rcn_buf line = {0};
  CHECK(rcn_buf_printf(&line, "{\"seq_id\":1,\"entry_hash\":\"%s\"}", HASH_OF_EMPTY) == 0);
  ledger_append_raw(&l, line.ptr != NULL ? (const char *)line.ptr : "", HASH_OF_EMPTY);
  rcn_buf_free(&line);
  snprintf(want, sizeof want, "seq 1: %s\nseq 1: %s\n", BROKEN_LINK, TAMPERED);
  expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, HASH_OF_EMPTY, 1);
  rcn_buf_free(&l.text);
}

static void test_chain_seq_labels(void) {
  char want[400];
  ledger l;
  ledger_init(&l, NULL);
  ledger_append(&l, "\"note\":\"no seq_id at all\"");
  ledger_append(&l, "\"seq_id\":\"7\"");
  ledger_append(&l, "\"seq_id\":2.0");
  ledger_append(&l, "\"seq_id\":-3");
  /* A seq_id that tries to smuggle in a second line is not echoed. */
  ledger_append(&l, "\"seq_id\":\"9: fine\\nseq 1: forged\"");
  ledger_append(&l, "\"seq_id\":null");
  snprintf(want, sizeof want, "seq ?: %s\nseq ?: %s\nseq 2: %s\nseq -3: %s\nseq ?: %s\nseq ?: %s\n", TAMPERED, TAMPERED,
           TAMPERED, TAMPERED, TAMPERED, TAMPERED);
  expect_chain((const char *)l.text.ptr, l.text.len, "not the key", want, l.tip, 6);
  rcn_buf_free(&l.text);
}

/* An event holding a number outside the domain has no canonical form. It is reported with the
 * number as written, and the chain carries on from its stored hash. */
static void test_chain_number_out_of_range(void) {
  static const char FAKE[] = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
  static const struct {
    const char *members;
    const char *shown;
  } cases[] = {
      {"\"seq_id\":2,\"n\":9007199254740992", "9007199254740992"},
      {"\"seq_id\":2,\"n\":-9007199254740993", "-9007199254740993"},
      {"\"seq_id\":2,\"a\":{\"deep\":[1,2.5]}", "2.5"},
      {"\"seq_id\":2,\"n\":1E400", "1E400"},
      /* the first one in canonical (sorted) order is the one named */
      {"\"seq_id\":2,\"zz\":1.25,\"aa\":0.75", "0.75"},
  };
  for (size_t i = 0; i < COUNT_OF(cases); i++) {
    ledger l;
    ledger_init(&l, NULL);
    ledger_append(&l, "\"seq_id\":1");
    rcn_buf line = {0};
    CHECK(rcn_buf_printf(&line, "{%s,\"prev_hash\":\"%s\",\"entry_hash\":\"%s\"}", cases[i].members, l.tip, FAKE) == 0);
    ledger_append_raw(&l, line.ptr != NULL ? (const char *)line.ptr : "", FAKE);
    ledger_append(&l, "\"seq_id\":3");
    char want[200];
    snprintf(want, sizeof want, "seq 2: integer out of safe range (|n| > 2^53-1): %s\n", cases[i].shown);
    expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 3);
    rcn_buf_free(&line);
    rcn_buf_free(&l.text);
  }
}

static void expect_chain_status(const char *text, rcn_status want) {
  rcn_buf errors = {0};
  char tip[65] = "";
  uint64_t count = 99;
  CHECK_EQ_INT(rcn_tape_verify_chain(text, strlen(text), NULL, 0, &errors, tip, &count), want);
  CHECK(errors.ptr == NULL && errors.len == 0);
  CHECK_EQ_STR(tip, ZEROS64);
  CHECK_EQ_INT(count, 0);
  rcn_buf_free(&errors);
}

static void test_chain_unreadable_journal(void) {
  expect_chain_status("{\"seq_id\":1", RCN_E_PARSE);
  expect_chain_status("[1,2,3]\n", RCN_E_PARSE);
  expect_chain_status("\"a string\"\n", RCN_E_PARSE);
  expect_chain_status("{\"seq_id\":1,\"seq_id\":1}\n", RCN_E_PARSE);
  expect_chain_status("{\"a\":1} {\"b\":2}\n", RCN_E_PARSE); /* two events on one line */
  expect_chain_status("{\"a\":\n1}\n", RCN_E_PARSE);         /* one event over two lines */
  ledger l;
  ledger_standard(&l, NULL);
  CHECK(rcn_buf_append_str(&l.text, "not json\n") == 0);
  expect_chain_status((const char *)l.text.ptr, RCN_E_PARSE);
  rcn_buf_free(&l.text);
}

static void test_chain_arguments(void) {
  ledger l;
  ledger_standard(&l, NULL);
  rcn_buf errors = {0};
  char tip[65];
  CHECK_EQ_INT(rcn_tape_verify_chain((const char *)l.text.ptr, l.text.len, NULL, 0, NULL, tip, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_tape_verify_chain(NULL, 5, NULL, 0, &errors, tip, NULL), RCN_E_INVAL);
  /* The tip and the count are optional. */
  CHECK_EQ_INT(rcn_tape_verify_chain((const char *)l.text.ptr, l.text.len, NULL, 0, &errors, NULL, NULL), RCN_OK);
  CHECK(errors.ptr != NULL && errors.len == 0); /* clean, and still a string a caller can print */
  rcn_buf_free(&errors);
  rcn_buf_free(&l.text);
}

/* ============================================================================================
 * Causal links
 * ========================================================================================== */

static void expect_dag(const char *journal, const char *want_errors) {
  rcn_buf errors = {0};
  CHECK_EQ_INT(rcn_tape_verify_dag(journal, strlen(journal), &errors), RCN_OK);
  CHECK_EQ_STR((const char *)errors.ptr, want_errors);
  rcn_buf_free(&errors);
}

static void test_dag_intact(void) {
  expect_dag("", "");
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2}\n", "");
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":1}\n{\"seq_id\":3,\"triggered_by\":1}\n", "");
  /* nested shape, null parents, both shapes agreeing, and an explicit null beside a value */
  expect_dag("{\"seq_id\":1,\"metadata\":{\"triggered_by\":null}}\n"
             "{\"seq_id\":2,\"metadata\":{\"triggered_by\":1}}\n"
             "{\"seq_id\":3,\"triggered_by\":2,\"metadata\":{\"triggered_by\":2}}\n"
             "{\"seq_id\":4,\"triggered_by\":null,\"metadata\":{\"triggered_by\":3}}\n"
             "{\"seq_id\":5,\"triggered_by\":4,\"metadata\":{\"triggered_by\":null}}\n",
             "");
  /* metadata that is not an object carries no parent */
  expect_dag("{\"seq_id\":1,\"metadata\":\"triggered_by\"}\n{\"seq_id\":2,\"metadata\":[{\"triggered_by\":9}]}\n", "");
  /* triggered_by deeper than metadata is payload */
  expect_dag("{\"seq_id\":1,\"event\":{\"triggered_by\":\"x\"},\"metadata\":{\"tags\":{\"triggered_by\":7}}}\n", "");
  /* section 9.2: 1.0 and 1e0 are the integer 1 */
  expect_dag("{\"seq_id\":1.0}\n{\"seq_id\":2,\"triggered_by\":1.0}\n{\"seq_id\":3e0,\"triggered_by\":1e0}\n", "");
  /* "earlier" is about seq_id, not about the line the parent sits on */
  expect_dag("{\"seq_id\":2,\"triggered_by\":1}\n{\"seq_id\":1}\n", "");
  expect_dag("{\"seq_id\":-5}\n{\"seq_id\":0,\"triggered_by\":-5}\n", "");
}

static void test_dag_not_an_integer(void) {
  static const char *const values[] = {
      "\"1\"", "true", "false", "1.5", "[1]", "{\"seq_id\":1}", "\"\"", "1e-1",
      "9007199254740992",    /* 2^53 */
      "1152921504606846976", /* 2^60 */
  };
  for (size_t i = 0; i < COUNT_OF(values); i++) {
    char journal[200];
    snprintf(journal, sizeof journal, "{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":%s}\n", values[i]);
    expect_dag(journal, "seq 2: triggered_by is not an integer\n");
    snprintf(journal, sizeof journal, "{\"seq_id\":1}\n{\"seq_id\":2,\"metadata\":{\"triggered_by\":%s}}\n", values[i]);
    expect_dag(journal, "seq 2: triggered_by is not an integer\n");
  }
  /* A malformed value is an error even when the other shape's value is fine. */
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":1,\"metadata\":{\"triggered_by\":\"1\"}}\n",
             "seq 2: triggered_by is not an integer\n");
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":\"1\",\"metadata\":{\"triggered_by\":1}}\n",
             "seq 2: triggered_by is not an integer\n");
}

static void test_dag_broken_links(void) {
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":9}\n", "seq 2: triggered_by 9 does not exist\n");
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":-1}\n", "seq 2: triggered_by -1 does not exist\n");
  expect_dag("{\"seq_id\":1,\"triggered_by\":1}\n", "seq 1: triggered_by 1 is not strictly earlier\n");
  expect_dag("{\"seq_id\":1}\n"
             "{\"seq_id\":2,\"metadata\":{\"triggered_by\":3}}\n"
             "{\"seq_id\":3,\"metadata\":{\"triggered_by\":9}}\n",
             "seq 2: triggered_by 3 is not strictly earlier\nseq 3: triggered_by 9 does not exist\n");
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2}\n{\"seq_id\":4,\"triggered_by\":2,\"metadata\":{\"triggered_by\":1}}\n",
             "seq 4: conflicting triggered_by (top-level 2 vs metadata 1)\n");
  /* a conflict is reported as such even when neither value exists */
  expect_dag("{\"seq_id\":4,\"triggered_by\":-7,\"metadata\":{\"triggered_by\":9007199254740991}}\n",
             "seq 4: conflicting triggered_by (top-level -7 vs metadata 9007199254740991)\n");
  /* 2.0 and 2 are the same integer, so they do not conflict */
  expect_dag("{\"seq_id\":2}\n{\"seq_id\":3,\"triggered_by\":2.0,\"metadata\":{\"triggered_by\":2}}\n", "");
}

static void test_dag_unordered_events(void) {
  expect_dag("{\"seq_id\":1}\n{\"triggered_by\":1}\n",
             "seq ?: triggered_by 1 cannot be ordered (seq_id is not an integer)\n");
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":\"2\",\"triggered_by\":1}\n",
             "seq ?: triggered_by 1 cannot be ordered (seq_id is not an integer)\n");
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2.5,\"metadata\":{\"triggered_by\":1}}\n",
             "seq ?: triggered_by 1 cannot be ordered (seq_id is not an integer)\n");
  /* existence is checked before order, and other problems keep the "?" label */
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":true,\"triggered_by\":9}\n", "seq ?: triggered_by 9 does not exist\n");
  expect_dag("{\"seq_id\":1}\n{\"triggered_by\":\"x\"}\n", "seq ?: triggered_by is not an integer\n");
  expect_dag("{\"seq_id\":9007199254740992}\n{\"seq_id\":1,\"triggered_by\":9007199254740991}\n",
             "seq 1: triggered_by 9007199254740991 does not exist\n");
}

static void test_dag_duplicate_seq(void) {
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":1}\n", "duplicate seq_id present\n");
  /* reported once, first, however many repeat; the per-event lines follow in journal order */
  expect_dag("{\"seq_id\":3,\"triggered_by\":8}\n{\"seq_id\":1}\n{\"seq_id\":3}\n{\"seq_id\":1}\n"
             "{\"seq_id\":1,\"triggered_by\":1}\n",
             "duplicate seq_id present\n"
             "seq 3: triggered_by 8 does not exist\n"
             "seq 1: triggered_by 1 is not strictly earlier\n");
  /* 1 and 1.0 are the same seq_id; events without an integer seq_id are never duplicates */
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":1.0}\n", "duplicate seq_id present\n");
  expect_dag("{\"seq_id\":\"a\"}\n{\"seq_id\":\"a\"}\n{}\n{}\n", "");
}

static void expect_dag_status(const char *journal, rcn_status want) {
  rcn_buf errors = {0};
  CHECK_EQ_INT(rcn_tape_verify_dag(journal, strlen(journal), &errors), want);
  CHECK(errors.ptr == NULL && errors.len == 0);
  rcn_buf_free(&errors);
}

static void test_dag_errors_and_arguments(void) {
  rcn_buf errors = {0};
  expect_dag_status("{\"seq_id\":1}\nnope\n", RCN_E_PARSE);
  expect_dag_status("[]\n", RCN_E_PARSE);
  expect_dag_status("{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":1\n", RCN_E_PARSE);
  expect_dag_status("{\"metadata\":{\"triggered_by\":1,\"triggered_by\":1}}", RCN_E_PARSE);
  CHECK_EQ_INT(rcn_tape_verify_dag("{}", 2, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_tape_verify_dag(NULL, 2, &errors), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_tape_verify_dag(NULL, 0, &errors), RCN_OK);
  CHECK(errors.ptr != NULL && errors.len == 0);
  rcn_buf_free(&errors);
}

/* Enough events to grow the row table several times, each pointing at its predecessor. */
static void test_dag_many_events(void) {
  enum { EVENTS = 5000 };
  rcn_buf journal = {0};
  bool built = rcn_buf_append_str(&journal, "{\"seq_id\":1}\n") == 0;
  for (int seq = 2; built && seq <= EVENTS; seq++) {
    built = rcn_buf_printf(&journal, "{\"seq_id\":%d,\"metadata\":{\"triggered_by\":%d}}\n", seq, seq - 1) == 0;
  }
  built = built && rcn_buf_printf(&journal, "{\"seq_id\":%d,\"triggered_by\":%d}\n", EVENTS + 1, EVENTS + 2) == 0;
  CHECK(built);
  if (built) expect_dag((const char *)journal.ptr, "seq 5001: triggered_by 5002 does not exist\n");
  rcn_buf_free(&journal);
}

/* ============================================================================================
 * Hostile and unusual journals
 * ========================================================================================== */

/* `count` copies of `fill` as a NUL-terminated string. */
static void repeat(char *out, char fill, size_t count) {
  memset(out, fill, count);
  out[count] = '\0';
}

/* Append an event whose prev_hash member is the given JSON value, with a correct entry_hash. */
static void ledger_append_with_prev(ledger *l, const char *members, const char *prev_json) {
  rcn_buf event = {0};
  char hash[65] = "";
  CHECK(rcn_buf_printf(&event, "{%s,\"prev_hash\":%s}", members, prev_json) == 0);
  CHECK_EQ_INT(entry_hash(event.ptr != NULL ? (const char *)event.ptr : "", l->key, hash), RCN_OK);
  CHECK(rcn_buf_printf(&l->text, "{%s,\"prev_hash\":%s,\"entry_hash\":\"%s\"}\n", members, prev_json, hash) == 0);
  memcpy(l->tip, hash, sizeof hash);
  rcn_buf_free(&event);
}

/* prev_hash has to be the exact string. Another type, length or letter case breaks the link, and
 * says nothing against the event's own content. */
static void test_chain_misshapen_prev_hash(void) {
  char short_zeros[80], long_zeros[80], shouted[80], want[160];
  snprintf(short_zeros, sizeof short_zeros, "\"%.63s\"", ZEROS64);
  snprintf(long_zeros, sizeof long_zeros, "\"%s0\"", ZEROS64);
  const char *const first_event[] = {
      "0",    "null", "false", "[]", "{}", "\"\"", "\"0\"", short_zeros, long_zeros,
      "[\"" ZEROS64 "\"]", "\"" ZEROS64 " \"", "\" " ZEROS64 "\"",
  };
  snprintf(want, sizeof want, "seq 1: %s\n", BROKEN_LINK);
  for (size_t i = 0; i < COUNT_OF(first_event); i++) {
    ledger l;
    ledger_init(&l, NULL);
    ledger_append_with_prev(&l, "\"seq_id\":1", first_event[i]);
    expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 1);
    rcn_buf_free(&l.text);
  }

  /* The predecessor's digits in upper case are a different string. */
  ledger l;
  ledger_init(&l, NULL);
  ledger_append(&l, "\"seq_id\":1");
  shouted[0] = '"';
  for (size_t i = 0; i < 64; i++) {
    shouted[i + 1] = (l.tip[i] >= 'a' && l.tip[i] <= 'f') ? (char)(l.tip[i] - 32) : l.tip[i];
  }
  shouted[65] = '"';
  shouted[66] = '\0';
  ledger_append_with_prev(&l, "\"seq_id\":2", shouted);
  snprintf(want, sizeof want, "seq 2: %s\n", BROKEN_LINK);
  expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 2);
  rcn_buf_free(&l.text);
}

/* An entry_hash that is a string of the wrong shape is a mismatch like any other. The next event
 * can still name it, but it is never handed out as the tip. */
static void test_chain_misshapen_entry_hash(void) {
  char shapes[7][80];
  shapes[0][0] = '\0';
  snprintf(shapes[1], sizeof shapes[1], "abc");
  repeat(shapes[2], 'g', 64); /* the right length, not hex */
  repeat(shapes[3], 'A', 64); /* hex, in upper case */
  repeat(shapes[4], 'a', 63);
  repeat(shapes[5], 'a', 65);
  repeat(shapes[6], 'a', 69); /* 64 bytes once decoded, one of them a NUL */
  memcpy(shapes[6] + 31, "\\u0000", 6);
  char want[128];
  snprintf(want, sizeof want, "seq 2: %s\n", TAMPERED);
  for (size_t i = 0; i < COUNT_OF(shapes); i++) {
    ledger l;
    ledger_init(&l, NULL);
    ledger_append(&l, "\"seq_id\":1");
    rcn_buf line = {0};
    CHECK(rcn_buf_printf(&line, "{\"seq_id\":2,\"prev_hash\":\"%s\",\"entry_hash\":\"%s\"}", l.tip, shapes[i]) == 0);
    /* A successor can be built by the helper when the text fits in its 64 characters as written. */
    bool nameable = strlen(shapes[i]) <= 64 && strchr(shapes[i], '\\') == NULL;
    ledger_append_raw(&l, line.ptr != NULL ? (const char *)line.ptr : "", nameable ? shapes[i] : "");
    rcn_buf_free(&line);
    expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, ZEROS64, 2);
    if (nameable) {
      ledger_append(&l, "\"seq_id\":3");
      expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 3);
    }
    rcn_buf_free(&l.text);
  }
}

/* event_sig is outside the preimage (section 8): a signed journal has the same hashes as the
 * unsigned one, and the chain cannot notice a changed signature. Checking signatures is not this
 * module's job. The same name deeper inside an event is payload. */
static void test_chain_ignores_event_sig(void) {
  ledger plain, stamped;
  ledger_init(&plain, NULL);
  ledger_append(&plain, "\"seq_id\":1");
  ledger_append(&plain, "\"seq_id\":2,\"args\":{\"event_sig\":\"PAY1\"}");
  ledger_init(&stamped, NULL);
  ledger_append(&stamped, "\"seq_id\":1,\"event_sig\":\"SIG1\"");
  ledger_append(&stamped, "\"event_sig\":\"SIG2\",\"seq_id\":2,\"args\":{\"event_sig\":\"PAY1\"}");
  CHECK_EQ_STR(stamped.tip, plain.tip);
  expect_chain((const char *)stamped.text.ptr, stamped.text.len, NULL, "", plain.tip, 2);
  /* Upper-case markers cannot also occur inside a lower-case hex hash. */
  char *signature = stamped.text.ptr != NULL ? strstr((char *)stamped.text.ptr, "SIG2") : NULL;
  char *payload = stamped.text.ptr != NULL ? strstr((char *)stamped.text.ptr, "PAY1") : NULL;
  CHECK(signature != NULL && payload != NULL);
  if (signature != NULL && payload != NULL) {
    char want[128];
    signature[0] = 'x';
    expect_chain((const char *)stamped.text.ptr, stamped.text.len, NULL, "", plain.tip, 2);
    payload[0] = 'x';
    snprintf(want, sizeof want, "seq 2: %s\n", TAMPERED);
    expect_chain((const char *)stamped.text.ptr, stamped.text.len, NULL, want, plain.tip, 2);
  }
  rcn_buf_free(&plain.text);
  rcn_buf_free(&stamped.text);
}

/* After an event with no usable entry_hash nothing can link: not to that event, and not across it
 * to the one before, which is how an event slipped into the journal would otherwise go unseen. */
static void test_chain_no_link_across_a_gap(void) {
  static const char *const unchained[] = {
      "{\"seq_id\":2,\"note\":\"never chained\"}",
      "{\"seq_id\":2,\"entry_hash\":null}",
  };
  static const char *const not_a_string[] = {"5", "true", "[\"x\"]", "{\"h\":1}"};
  char want[320], before_gap[65];
  for (size_t i = 0; i < COUNT_OF(unchained); i++) {
    ledger l;
    ledger_init(&l, NULL);
    ledger_append(&l, "\"seq_id\":1");
    memcpy(before_gap, l.tip, sizeof before_gap);
    ledger_append_raw(&l, unchained[i], before_gap); /* seq 3 will name seq 1 */
    ledger_append(&l, "\"seq_id\":3");
    snprintf(want, sizeof want, "seq 2: %s\nseq 3: %s\n", NOT_CHAINED, BROKEN_LINK);
    expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 3);
    rcn_buf_free(&l.text);
  }
  for (size_t i = 0; i < COUNT_OF(not_a_string); i++) {
    ledger l;
    ledger_init(&l, NULL);
    ledger_append(&l, "\"seq_id\":1");
    memcpy(before_gap, l.tip, sizeof before_gap);
    rcn_buf line = {0};
    CHECK(rcn_buf_printf(&line, "{\"seq_id\":2,\"prev_hash\":\"%s\",\"entry_hash\":%s}", before_gap,
                         not_a_string[i]) == 0);
    ledger_append_raw(&l, line.ptr != NULL ? (const char *)line.ptr : "", before_gap);
    rcn_buf_free(&line);
    ledger_append(&l, "\"seq_id\":3");
    snprintf(want, sizeof want, "seq 2: %s\nseq 3: %s\n", TAMPERED, BROKEN_LINK);
    expect_chain((const char *)l.text.ptr, l.text.len, NULL, want, l.tip, 3);
    rcn_buf_free(&l.text);
  }
}

/* A stored hash that only begins with the right 64 characters is not the right hash. The NUL case
 * is the one a comparison through C strings would wave through. */
static void test_chain_stored_hash_must_be_exact(void) {
  static const char *const extra[] = {"0", " ", "\\u0000", "\\n"};
  char want[128];
  ledger l;
  ledger_init(&l, NULL);
  ledger_append(&l, "\"seq_id\":1");
  snprintf(want, sizeof want, "seq 1: %s\n", TAMPERED);
  for (size_t i = 0; i < COUNT_OF(extra); i++) {
    rcn_buf journal = {0};
    CHECK(rcn_buf_printf(&journal, "{\"seq_id\":1,\"prev_hash\":\"" ZEROS64 "\",\"entry_hash\":\"%s%s\"}\n", l.tip,
                         extra[i]) == 0);
    if (journal.ptr != NULL) expect_chain((const char *)journal.ptr, journal.len, NULL, want, ZEROS64, 1);
    rcn_buf_free(&journal);
  }
  rcn_buf_free(&l.text);
}

/* Member names are matched whole. A longer, shorter or differently cased name is payload and never
 * one of the fields the ledger reads; an escaped spelling of a name is that name. */
static void test_reserved_names_are_exact(void) {
  static const char *const lookalikes[] = {
      "{\"seq_id\":1,\"entry_hash2\":\"x\"}", "{\"seq_id\":1,\"event_sig_v2\":\"x\"}",
      "{\"seq_id\":1,\"entry_has\":\"x\"}",   "{\"seq_id\":1,\"event_si\":\"x\"}",
      "{\"seq_id\":1,\"Entry_hash\":\"x\"}",  "{\"seq_id\":1,\" entry_hash\":\"x\"}",
      "{\"seq_id\":1,\"entry_hash\\u0000\":\"x\"}",
  };
  char bare[65], other[65];
  CHECK_EQ_INT(entry_hash("{\"seq_id\":1}", NULL, bare), RCN_OK);
  for (size_t i = 0; i < COUNT_OF(lookalikes); i++) {
    CHECK_EQ_INT(entry_hash(lookalikes[i], NULL, other), RCN_OK);
    CHECK(strcmp(bare, other) != 0);
  }
  CHECK_EQ_INT(entry_hash("{\"seq_id\":1,\"entry\\u005fhash\":\"x\",\"\\u0065vent_sig\":\"y\"}", NULL, other), RCN_OK);
  CHECK_EQ_STR(other, bare);

  char want[160];
  snprintf(want, sizeof want, "seq 1: %s\n", NOT_CHAINED);
  static const char no_entry_hash[] =
      "{\"seq_id\":1,\"entry_hash2\":\"abc\",\"entry_has\":\"abc\",\"ENTRY_HASH\":\"abc\"}\n";
  expect_chain(no_entry_hash, sizeof no_entry_hash - 1, NULL, want, ZEROS64, 1);
  snprintf(want, sizeof want, "seq ?: %s\n", NOT_CHAINED);
  static const char no_seq_id[] = "{\"seq_id2\":7,\"seq_i\":8,\"Seq_id\":9}\n";
  expect_chain(no_seq_id, sizeof no_seq_id - 1, NULL, want, ZEROS64, 1);

  /* prev_hash2 is not prev_hash: the event verifies, but it is linked to nothing. */
  static const char unlinked[] = "{\"seq_id\":1,\"prev_hash2\":\"" ZEROS64 "\"}";
  rcn_buf journal = {0};
  CHECK_EQ_INT(entry_hash(unlinked, NULL, other), RCN_OK);
  CHECK(rcn_buf_printf(&journal, "{\"seq_id\":1,\"prev_hash2\":\"" ZEROS64 "\",\"entry_hash\":\"%s\"}\n", other) == 0);
  snprintf(want, sizeof want, "seq 1: %s\n", BROKEN_LINK);
  if (journal.ptr != NULL) expect_chain((const char *)journal.ptr, journal.len, NULL, want, other, 1);
  rcn_buf_free(&journal);

  expect_dag("{\"seq_id\":1}\n"
             "{\"seq_id\":2,\"triggered_by2\":9,\"triggered_b\":9,\"metadata2\":{\"triggered_by\":9},"
             "\"metadata\":{\"triggered_by2\":9,\"Triggered_by\":9}}\n",
             "");
}

/* The first and last code point of every UTF-8 length, written as escapes: the reader has to
 * encode them itself, and the writer has to get the same code points back. */
static void test_canon_escaped_boundaries(void) {
  static const char text[] = "\"\\u007f\\u0080\\u07ff\\u0800\\ud7ff\\ue000\\uffff\\ud800\\udc00\\udbff\\udfff\"";
  expect_canon(text, text);
  expect_canon("{\"\\u0800\":1,\"\\u07ff\":2,\"\\ud800\\udc00\":3,\"\\uffff\":4,\"\\u0080\":5,\"\\u007f\":6}",
               "{\"\\u007f\":6,\"\\u0080\":5,\"\\u07ff\":2,\"\\u0800\":1,\"\\uffff\":4,\"\\ud800\\udc00\":3}");
  /* An escaped and a raw spelling of the same boundary character are one key. */
  static const char *const same_key_twice[] = {
      "{\"\\u0800\":1,\"\340\240\200\":2}",
      "{\"\\u07ff\":1,\"\337\277\":2}",
      "{\"\\u0080\":1,\"\302\200\":2}",
      "{\"\\uffff\":1,\"\357\277\277\":2}",
      "{\"\\ud800\\udc00\":1,\"\360\220\200\200\":2}",
  };
  expect_all(same_key_twice, COUNT_OF(same_key_twice), RCN_E_PARSE);
}

/* JSON has four whitespace characters. Others that look like space are not skipped. */
static void test_canon_rejects_other_whitespace(void) {
  static const char *const inputs[] = {
      "\f1",     "1\f",        "\v1",          "1\v",           "[1,\f2]",          "{\"a\":\v1}",
      "\0331",   "\342\200\2501" /* U+2028 */, "1\302\205" /* U+0085 */, "\343\200\2001" /* U+3000 */,
  };
  expect_all(inputs, COUNT_OF(inputs), RCN_E_PARSE);
  expect_canon(" \t\r\n[ \t\r\n1 \t\r\n] \t\r\n", "[1]");
}

/* The depth limit counts the event object itself, in every function that reads an event. */
static void test_journal_depth_limit(void) {
  char *deepest = nested("[", "", "]", 255); /* 255 arrays inside the event object: 256 containers */
  char *too_deep = nested("[", "", "]", 256);
  CHECK(deepest != NULL && too_deep != NULL);
  if (deepest != NULL && too_deep != NULL) {
    rcn_buf members = {0}, line = {0};
    ledger l;
    ledger_init(&l, NULL);
    CHECK(rcn_buf_printf(&members, "\"seq_id\":1,\"a\":%s", deepest) == 0);
    ledger_append(&l, members.ptr != NULL ? (const char *)members.ptr : "");
    expect_chain((const char *)l.text.ptr, l.text.len, NULL, "", l.tip, 1);
    if (l.text.ptr != NULL) expect_dag((const char *)l.text.ptr, "");
    CHECK(rcn_buf_printf(&line, "{\"seq_id\":1,\"a\":%s}\n", too_deep) == 0);
    if (line.ptr != NULL) {
      char hex[65];
      expect_chain_status((const char *)line.ptr, RCN_E_PARSE);
      expect_dag_status((const char *)line.ptr, RCN_E_PARSE);
      CHECK_EQ_INT(entry_hash((const char *)line.ptr, NULL, hex), RCN_E_PARSE);
    }
    rcn_buf_free(&members);
    rcn_buf_free(&line);
    rcn_buf_free(&l.text);
  }
  free(deepest);
  free(too_deep);
}

/* One event of a few megabytes: nothing in the walk assumes that a line is short, and one changed
 * byte deep inside it is still found. */
static void test_chain_large_event(void) {
  enum { BLOB = 3 * 1024 * 1024 };
  char *blob = (char *)malloc(BLOB + 1);
  CHECK(blob != NULL);
  if (blob == NULL) return;
  repeat(blob, 'x', BLOB);
  rcn_buf members = {0};
  ledger l;
  ledger_init(&l, "a secret key");
  CHECK(rcn_buf_printf(&members, "\"seq_id\":1,\"args\":{\"blob\":\"%s\"}", blob) == 0);
  ledger_append(&l, members.ptr != NULL ? (const char *)members.ptr : "");
  ledger_append(&l, "\"seq_id\":2,\"triggered_by\":1");
  expect_chain((const char *)l.text.ptr, l.text.len, "a secret key", "", l.tip, 2);
  if (l.text.ptr != NULL && l.text.len > BLOB) {
    char want[128];
    expect_dag((const char *)l.text.ptr, "");
    l.text.ptr[BLOB / 2] ^= 0x01; /* inside the blob */
    snprintf(want, sizeof want, "seq 1: %s\n", TAMPERED);
    expect_chain((const char *)l.text.ptr, l.text.len, "a secret key", want, l.tip, 2);
  }
  rcn_buf_free(&members);
  rcn_buf_free(&l.text);
  free(blob);
}

/* The number that has no canonical form is shown whole, however long it is. */
static void test_chain_long_number_is_echoed(void) {
  enum { DIGITS = 5000 };
  char digits[DIGITS + 1], fake[65];
  repeat(digits, '7', DIGITS);
  repeat(fake, 'a', 64);
  rcn_buf journal = {0}, want = {0};
  CHECK(rcn_buf_printf(&journal, "{\"seq_id\":1,\"n\":-%s,\"prev_hash\":\"" ZEROS64 "\",\"entry_hash\":\"%s\"}\n",
                       digits, fake) == 0);
  CHECK(rcn_buf_printf(&want, "seq 1: integer out of safe range (|n| > 2^53-1): -%s\n", digits) == 0);
  if (journal.ptr != NULL && want.ptr != NULL) {
    expect_chain((const char *)journal.ptr, journal.len, NULL, (const char *)want.ptr, fake, 1);
  }
  rcn_buf_free(&journal);
  rcn_buf_free(&want);
}

/* Only "\n" ends a line and only space, tab and CR are blank. Whatever else is on a line has to be
 * one event. */
static void test_journal_stray_bytes(void) {
  static const char *const unreadable[] = {
      "\357\273\277{\"seq_id\":1}\n",     /* a byte order mark */
      "{\"seq_id\":1}\r{\"seq_id\":2}\n", /* a bare CR is not a line end */
      "{\"seq_id\":1}\n\f\n",             /* form feed */
      "{\"seq_id\":1}\n\v\n",             /* vertical tab */
      "{\"seq_id\":1}\n\302\240\n",       /* NO-BREAK SPACE */
      "{\"seq_id\":1}\n,\n",
      "{\"seq_id\":1},\n",
      "[{\"seq_id\":1}]\n", /* a JSON array of events is not a journal */
      "null\n",
      "1\n",
      "true\n",
  };
  for (size_t i = 0; i < COUNT_OF(unreadable); i++) {
    expect_chain_status(unreadable[i], RCN_E_PARSE);
    expect_dag_status(unreadable[i], RCN_E_PARSE);
  }
  /* A NUL is a stray byte too, and the length, not a NUL, says where the journal ends. */
  static const char with_nul[] = "{\"seq_id\":1}\n\0\n";
  static const char two_events[] = "{\"seq_id\":1}\n{\"seq_id\":2,\"triggered_by\":9}\n";
  const size_t first_line = 13;
  rcn_buf errors = {0};
  uint64_t count = 0;
  CHECK_EQ_INT(rcn_tape_verify_chain(with_nul, sizeof with_nul - 1, NULL, 0, &errors, NULL, NULL), RCN_E_PARSE);
  CHECK(errors.ptr == NULL);
  CHECK_EQ_INT(rcn_tape_verify_dag(with_nul, sizeof with_nul - 1, &errors), RCN_E_PARSE);
  CHECK(errors.ptr == NULL);
  CHECK_EQ_INT(rcn_tape_verify_dag(two_events, first_line, &errors), RCN_OK);
  CHECK_EQ_STR((const char *)errors.ptr, "");
  rcn_buf_free(&errors);
  CHECK_EQ_INT(rcn_tape_verify_chain(two_events, first_line, NULL, 0, &errors, NULL, &count), RCN_OK);
  CHECK_EQ_INT(count, 1);
  rcn_buf_free(&errors);
}

static void test_dag_integer_edges(void) {
  /* Numbers outside the ledger's domain are not seq_ids: they cannot repeat and cannot be named. */
  expect_dag("{\"seq_id\":9007199254740992}\n{\"seq_id\":9007199254740992}\n", "");
  expect_dag("{\"seq_id\":1.5}\n{\"seq_id\":1.5}\n", "");
  expect_dag("{\"seq_id\":9007199254740992}\n{\"seq_id\":2,\"triggered_by\":9007199254740992}\n",
             "seq 2: triggered_by is not an integer\n");
  /* The edges of the domain are ordinary seq_ids. */
  expect_dag("{\"seq_id\":-9007199254740991}\n"
             "{\"seq_id\":9007199254740991,\"triggered_by\":-9007199254740991}\n",
             "");
  expect_dag("{\"seq_id\":9007199254740991,\"triggered_by\":9007199254740991}\n",
             "seq 9007199254740991: triggered_by 9007199254740991 is not strictly earlier\n");
  /* Minus zero is zero. */
  expect_dag("{\"seq_id\":0}\n{\"seq_id\":1,\"triggered_by\":-0}\n"
             "{\"seq_id\":2,\"metadata\":{\"triggered_by\":-0.0}}\n",
             "");
  expect_dag("{\"seq_id\":-0}\n{\"seq_id\":0}\n", "duplicate seq_id present\n");
  /* A conflict shows the integers, not the tokens. */
  expect_dag("{\"seq_id\":1}\n{\"seq_id\":2}\n"
             "{\"seq_id\":3,\"triggered_by\":2.0,\"metadata\":{\"triggered_by\":1e0}}\n",
             "seq 3: conflicting triggered_by (top-level 2 vs metadata 1)\n");
  /* Blank lines, CRLF and padding do not change the verdict. */
  expect_dag("\r\n{\"seq_id\":1}\r\n\r\n  {\"seq_id\":2,\"triggered_by\":1}  \r\n\n\t\n"
             "{\"seq_id\":3,\"triggered_by\":7}",
             "seq 3: triggered_by 7 does not exist\n");
}

/* ============================================================================================
 * Out parameters, repeated use and concurrent use
 * ========================================================================================== */

/* An out parameter is written, never read: whatever it held before the call does not matter. */
static void test_outputs_are_overwritten(void) {
  static uint8_t stale[] = "stale";
  ledger l;
  ledger_standard(&l, NULL);
  rcn_buf out = {stale, 5, 0};
  CHECK_EQ_INT(rcn_tape_canonicalize("[ 1 ]", 5, &out), RCN_OK);
  CHECK(out.ptr != stale);
  CHECK_EQ_STR((const char *)out.ptr, "[1]");
  rcn_buf_free(&out);
  out = (rcn_buf){stale, 5, 0};
  CHECK_EQ_INT(rcn_tape_canonicalize("[ 1 ", 4, &out), RCN_E_PARSE);
  CHECK(out.ptr == NULL && out.len == 0 && out.cap == 0);
  out = (rcn_buf){stale, 5, 0};
  CHECK_EQ_INT(rcn_tape_verify_chain((const char *)l.text.ptr, l.text.len, NULL, 0, &out, NULL, NULL), RCN_OK);
  CHECK(out.ptr != stale && out.len == 0);
  rcn_buf_free(&out);
  out = (rcn_buf){stale, 5, 0};
  CHECK_EQ_INT(rcn_tape_verify_dag((const char *)l.text.ptr, l.text.len, &out), RCN_OK);
  CHECK(out.ptr != stale && out.len == 0);
  rcn_buf_free(&out);
  CHECK_EQ_STR((const char *)stale, "stale");
  rcn_buf_free(&l.text);
}

/* The hash helpers have nowhere to report a NULL output, so they do nothing; a NULL input is empty. */
static void test_null_arguments_to_hash_helpers(void) {
  char hex[9] = "xxxxxxxx";
  rcn_sha256((const uint8_t *)"abc", 3, NULL);
  rcn_hmac_sha256((const uint8_t *)"k", 1, (const uint8_t *)"abc", 3, NULL);
  rcn_hex((const uint8_t *)"abc", 3, NULL);
  rcn_hex(NULL, 4, hex);
  CHECK_EQ_STR(hex, "");
  char mac[65];
  hmac_hex(NULL, 7, "", 0, mac); /* no key bytes to read: the same as an empty key */
  CHECK_EQ_STR(mac, "b613679a0814d9ec772f95d778c35fc5ff1697c493715653c6c712144292c5ad");
}

#define SAMPLE_JSON "{\"b\":[2.0,\"\303\251\",{\"z\":null,\"a\":true}],\"a\":-0}"
#define SAMPLE_CANON "{\"a\":0,\"b\":[2,\"\\u00e9\",{\"a\":true,\"z\":null}]}"

typedef struct shared_inputs {
  ledger keyed; /* four events chained with a key */
  char wrong_key_errors[400];
} shared_inputs;

static void shared_inputs_init(shared_inputs *in) {
  ledger_standard(&in->keyed, "a secret key");
  snprintf(in->wrong_key_errors, sizeof in->wrong_key_errors, "seq 1: %s\nseq 2: %s\nseq 3: %s\nseq 4: %s\n", TAMPERED,
           TAMPERED, TAMPERED, TAMPERED);
}

/* One pass over every entry point. Returns how many results were not the expected ones. It uses no
 * global (not even the CHECK counters), so threads can run it side by side. */
static int exercise_all(const shared_inputs *in) {
  const char *text = (const char *)in->keyed.text.ptr;
  size_t len = in->keyed.text.len;
  const uint8_t *key = (const uint8_t *)in->keyed.key;
  size_t key_len = strlen(in->keyed.key);
  rcn_buf out = {0};
  char tip[65] = "", hex[65] = "";
  uint64_t count = 0;
  int wrong = 0;

  wrong += rcn_tape_verify_chain(text, len, key, key_len, &out, tip, &count) != RCN_OK;
  wrong += out.ptr == NULL || out.len != 0 || count != 4 || strcmp(tip, in->keyed.tip) != 0;
  rcn_buf_free(&out);

  wrong += rcn_tape_verify_chain(text, len, NULL, 0, &out, tip, &count) != RCN_OK;
  wrong += out.ptr == NULL || strcmp((const char *)out.ptr, in->wrong_key_errors) != 0;
  rcn_buf_free(&out);

  wrong += rcn_tape_verify_dag(text, len, &out) != RCN_OK;
  wrong += out.ptr == NULL || out.len != 0;
  rcn_buf_free(&out);

  wrong += rcn_tape_canonicalize(SAMPLE_JSON, strlen(SAMPLE_JSON), &out) != RCN_OK;
  wrong += out.ptr == NULL || strcmp((const char *)out.ptr, SAMPLE_CANON) != 0;
  rcn_buf_free(&out);

  wrong += rcn_tape_canonicalize("[1,2.5]", 7, &out) != RCN_E_RANGE || out.ptr != NULL;
  rcn_buf_free(&out);

  wrong += rcn_tape_entry_hash("{}", 2, NULL, 0, hex) != RCN_OK;
  wrong += strcmp(hex, "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a") != 0;
  sha_hex("abc", 3, hex);
  wrong += strcmp(hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad") != 0;
  hmac_hex((const uint8_t *)"Jefe", 4, "what do ya want for nothing?", 28, hex);
  wrong += strcmp(hex, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843") != 0;
  return wrong;
}

/* The same call gives the same answer every time: nothing is carried from one call to the next. */
static void test_repeated_use(void) {
  shared_inputs in;
  shared_inputs_init(&in);
  int wrong = 0;
  for (int round = 0; round < 300; round++) wrong += exercise_all(&in);
  CHECK_EQ_INT(wrong, 0);
  rcn_buf_free(&in.keyed.text);
}

typedef struct worker {
  const shared_inputs *in;
  int wrong;
} worker;

static void *worker_main(void *arg) {
  worker *w = (worker *)arg;
  for (int round = 0; round < 100; round++) w->wrong += exercise_all(w->in);
  return NULL;
}

/* The tape functions keep no state between calls, so any number of threads may call them at once,
 * even on the same input. Built with SAN=thread, this is the data-race check. */
static void test_concurrent_use(void) {
  enum { THREADS = 8 };
  shared_inputs in;
  shared_inputs_init(&in);
  pthread_t threads[THREADS];
  worker workers[THREADS];
  int started = 0;
  for (int i = 0; i < THREADS; i++) {
    workers[i].in = &in;
    workers[i].wrong = 0;
    if (pthread_create(&threads[i], NULL, worker_main, &workers[i]) != 0) break;
    started++;
  }
  CHECK_EQ_INT(started, THREADS);
  for (int i = 0; i < started; i++) {
    CHECK_EQ_INT(pthread_join(threads[i], NULL), 0);
    CHECK_EQ_INT(workers[i].wrong, 0);
  }
  rcn_buf_free(&in.keyed.text);
}

/* ============================================================================================
 * The frozen conformance vectors
 * ========================================================================================== */

static char vectors_dir[PATH_MAX + 64];

static bool has_manifest(const char *dir) {
  char path[PATH_MAX + 128];
  int n = snprintf(path, sizeof path, "%s/conformance.json", dir);
  return n > 0 && (size_t)n < sizeof path && access(path, R_OK) == 0;
}

/* The directory holding this binary, with symlinks resolved. */
static bool executable_dir(const char *argv0, char out[PATH_MAX]) {
  char raw[PATH_MAX] = "";
#if defined(__APPLE__)
  uint32_t size = sizeof raw;
  if (_NSGetExecutablePath(raw, &size) != 0) raw[0] = '\0';
#elif defined(__linux__)
  ssize_t n = readlink("/proc/self/exe", raw, sizeof raw - 1);
  raw[n > 0 ? n : 0] = '\0';
#endif
  if (raw[0] == '\0' && argv0 != NULL && strchr(argv0, '/') != NULL) snprintf(raw, sizeof raw, "%s", argv0);
  if (raw[0] == '\0' || realpath(raw, out) == NULL) return false;
  char *slash = strrchr(out, '/');
  if (slash == NULL) return false;
  *slash = '\0';
  return true;
}

static bool locate_vectors(const char *argv0) {
  const char *named = getenv("RECODE_TAPE_VECTORS");
  if (named != NULL && named[0] != '\0') {
    /* A directory named on purpose is used or the test fails: no quiet fallback to another copy. */
    int n = snprintf(vectors_dir, sizeof vectors_dir, "%s", named);
    return n > 0 && (size_t)n < sizeof vectors_dir && has_manifest(vectors_dir);
  }
  char exe[PATH_MAX];
  if (executable_dir(argv0, exe)) {
    snprintf(vectors_dir, sizeof vectors_dir, "%s/../tests/vectors", exe);
    if (has_manifest(vectors_dir)) return true;
  }
  static const char *const from_cwd[] = {"tests/vectors", "native/tests/vectors"};
  for (size_t i = 0; i < COUNT_OF(from_cwd); i++) {
    snprintf(vectors_dir, sizeof vectors_dir, "%s", from_cwd[i]);
    if (has_manifest(vectors_dir)) return true;
  }
  return false;
}

/* Read a whole file from the vectors directory. The caller frees the result. */
static char *read_vector_file(const char *name, size_t *len) {
  char path[PATH_MAX + 512];
  int n = snprintf(path, sizeof path, "%s/%s", vectors_dir, name);
  if (n <= 0 || (size_t)n >= sizeof path) return NULL;
  FILE *file = fopen(path, "rb");
  if (file == NULL) return NULL;
  char *data = NULL;
  long size = -1;
  if (fseek(file, 0, SEEK_END) == 0) size = ftell(file);
  if (size >= 0 && fseek(file, 0, SEEK_SET) == 0) data = (char *)malloc((size_t)size + 1);
  if (data != NULL && fread(data, 1, (size_t)size, file) != (size_t)size) {
    free(data);
    data = NULL;
  }
  fclose(file);
  if (data != NULL) {
    data[size] = '\0';
    *len = (size_t)size;
  }
  return data;
}

/* The text of a manifest string, or NULL for anything else (the manifest writes "key": null). */
static const char *text_of(const tj_value *value) {
  return value != NULL && value->kind == TJ_STRING ? (const char *)value->as.string.bytes : NULL;
}

static void last_line(const char *text, size_t len, const char **line, size_t *line_len) {
  while (len > 0 && (text[len - 1] == '\n' || text[len - 1] == '\r' || text[len - 1] == ' ')) len--;
  size_t start = len;
  while (start > 0 && text[start - 1] != '\n') start--;
  *line = text + start;
  *line_len = len - start;
}

static void check_vector_chain(const tj_value *vector, const char *journal, size_t len, const char *verify) {
  const char *key = text_of(tj_get(vector, "key"));
  size_t key_len = key != NULL ? strlen(key) : 0;
  rcn_buf errors = {0};
  char tip[65] = "";
  uint64_t count = 0;
  CHECK_EQ_INT(rcn_tape_verify_chain(journal, len, (const uint8_t *)key, key_len, &errors, tip, &count), RCN_OK);
  CHECK(count > 0);
  if (strcmp(verify, "intact") == 0) {
    const char *want_tip = text_of(tj_get(vector, "tip_entry_hash"));
    CHECK_EQ_STR((const char *)errors.ptr, "");
    CHECK_EQ_STR(tip, want_tip);
    /* "Reproduce the tip": the recomputed hash of the last event, not only the stored one. */
    const char *line;
    size_t line_len;
    char recomputed[65] = "";
    last_line(journal, len, &line, &line_len);
    CHECK_EQ_INT(rcn_tape_entry_hash(line, line_len, (const uint8_t *)key, key_len, recomputed), RCN_OK);
    CHECK_EQ_STR(recomputed, want_tip);
  } else {
    const char *needle = text_of(tj_get(vector, "error_contains"));
    CHECK(strcmp(verify, "tampered") == 0);
    CHECK(errors.len > 0);
    CHECK(needle != NULL && errors.ptr != NULL && strstr((const char *)errors.ptr, needle) != NULL);
  }
  rcn_buf_free(&errors);
  if (key != NULL) {
    /* Section 6: a keyed vector verified with no key, or another key, must fail. */
    CHECK_EQ_INT(rcn_tape_verify_chain(journal, len, NULL, 0, &errors, NULL, NULL), RCN_OK);
    CHECK(errors.len > 0);
    rcn_buf_free(&errors);
    CHECK_EQ_INT(rcn_tape_verify_chain(journal, len, (const uint8_t *)"another key", 11, &errors, NULL, NULL), RCN_OK);
    CHECK(errors.len > 0);
    rcn_buf_free(&errors);
  }
}

/* The DAG error list is normative: exactly the listed strings, in order, or none. */
static void check_vector_dag(const tj_value *vector, const char *journal, size_t len, const char *dag) {
  rcn_buf want = {0};
  CHECK(rcn_buf_reserve(&want, 0) == 0);
  const tj_value *listed = tj_get(vector, "dag_errors");
  if (strcmp(dag, "broken") == 0) {
    CHECK(listed != NULL && listed->kind == TJ_ARRAY && listed->as.array.count > 0);
    for (size_t i = 0; listed != NULL && listed->kind == TJ_ARRAY && i < listed->as.array.count; i++) {
      const char *line = text_of(&listed->as.array.items[i]);
      CHECK(line != NULL && rcn_buf_printf(&want, "%s\n", line != NULL ? line : "") == 0);
    }
  } else {
    CHECK(strcmp(dag, "intact") == 0);
  }
  rcn_buf errors = {0};
  CHECK_EQ_INT(rcn_tape_verify_dag(journal, len, &errors), RCN_OK);
  CHECK_EQ_STR((const char *)errors.ptr, (const char *)want.ptr);
  rcn_buf_free(&errors);
  rcn_buf_free(&want);
}

static void check_vector(const tj_value *vector) {
  int before = check_failures;
  const char *file = text_of(tj_get(vector, "file"));
  const char *verify = text_of(tj_get(vector, "verify"));
  const char *dag = text_of(tj_get(vector, "dag"));
  CHECK(file != NULL && verify != NULL && dag != NULL);
  if (file == NULL || verify == NULL || dag == NULL) return;
  size_t len = 0;
  char *journal = read_vector_file(file, &len);
  CHECK(journal != NULL);
  if (journal != NULL) {
    /* Vectors that declare "redaction" also pin the korg-redact@v1 lint. That lint belongs to the
     * recode-tape crate; here such a vector is an ordinary chain and DAG vector. */
    check_vector_chain(vector, journal, len, verify);
    check_vector_dag(vector, journal, len, dag);
    free(journal);
  }
  if (check_failures != before) fprintf(stderr, "  vector: %s\n", file);
}

static bool manifest_lists(const tj_value *vectors, const char *name) {
  for (size_t i = 0; i < vectors->as.array.count; i++) {
    const char *file = text_of(tj_get(&vectors->as.array.items[i], "file"));
    if (file != NULL && strcmp(file, name) == 0) return true;
  }
  return false;
}

/* Section 6: the manifest must list every .jsonl file in the vectors directory, so none can go
 * unchecked. */
static void check_no_unlisted_vectors(const tj_value *vectors) {
  DIR *dir = opendir(vectors_dir);
  CHECK(dir != NULL);
  if (dir == NULL) return;
  size_t on_disk = 0;
  struct dirent *entry;
  while ((entry = readdir(dir)) != NULL) {
    size_t n = strlen(entry->d_name);
    if (n < 6 || strcmp(entry->d_name + n - 6, ".jsonl") != 0) continue;
    on_disk++;
    if (!manifest_lists(vectors, entry->d_name)) {
      CHECK(!"a .jsonl file in the vectors directory is missing from conformance.json");
      fprintf(stderr, "  unlisted: %s\n", entry->d_name);
    }
  }
  closedir(dir);
  CHECK_EQ_INT(on_disk, vectors->as.array.count);
}

static void test_conformance_vectors(void) {
  size_t len = 0;
  char *manifest = read_vector_file("conformance.json", &len);
  CHECK(manifest != NULL);
  if (manifest == NULL) return;
  tj_doc doc;
  rcn_status st = tj_parse(manifest, len, &doc);
  CHECK_EQ_INT(st, RCN_OK);
  if (st == RCN_OK) {
    const tj_value *vectors = tj_get(&doc.root, "vectors");
    bool usable = vectors != NULL && vectors->kind == TJ_ARRAY && vectors->as.array.count > 0;
    CHECK(tj_string_is(tj_get(&doc.root, "spec_version"), "korg-ledger@v1", 14));
    CHECK(usable);
    if (usable) {
      for (size_t i = 0; i < vectors->as.array.count; i++) check_vector(&vectors->as.array.items[i]);
      check_no_unlisted_vectors(vectors);
      fprintf(stderr, "     %zu conformance vectors from %s\n", vectors->as.array.count, vectors_dir);
    }
    tj_doc_free(&doc);
  }
  free(manifest);
}

/* The manifest only asks tampered vectors for "an error naming the seq". Pin the full lines too. */
static void test_vector_error_lines(void) {
  static const struct {
    const char *file;
    const char *seq;
    const char *what;
  } cases[] = {
      {"tampered-content.jsonl", "2", TAMPERED},
      {"tampered-deletion.jsonl", "3", BROKEN_LINK},
  };
  for (size_t i = 0; i < COUNT_OF(cases); i++) {
    size_t len = 0;
    char *journal = read_vector_file(cases[i].file, &len);
    CHECK(journal != NULL);
    if (journal == NULL) continue;
    char want[160];
    snprintf(want, sizeof want, "seq %s: %s\n", cases[i].seq, cases[i].what);
    expect_chain(journal, len, NULL, want, NULL, -1);
    free(journal);
  }
}

int main(int argc, char **argv) {
  RUN(test_sha256_nist_vectors);
  RUN(test_sha256_padding_edges);
  RUN(test_sha256_streaming);
  RUN(test_hex);
  RUN(test_hmac_rfc4231);
  RUN(test_hmac_key_lengths);

  RUN(test_canon_matches_python);
  RUN(test_canon_spec_examples);
  RUN(test_canon_keys_are_not_normalised);
  RUN(test_canon_integral_floats);
  RUN(test_canon_number_range);
  RUN(test_canon_rejects_bad_numbers);
  RUN(test_canon_rejects_duplicate_keys);
  RUN(test_canon_rejects_invalid_utf8);
  RUN(test_canon_rejects_lone_surrogates);
  RUN(test_canon_rejects_bad_strings);
  RUN(test_canon_rejects_bad_structure);
  RUN(test_canon_rejects_trailing_garbage);
  RUN(test_canon_depth_limit);
  RUN(test_canon_large_inputs);
  RUN(test_canon_many_small_values);
  RUN(test_canon_long_keys);
  RUN(test_canon_rejects_other_whitespace);
  RUN(test_canon_escaped_boundaries);
  RUN(test_canon_arguments);

  RUN(test_entry_hash_known_answers);
  RUN(test_entry_hash_excludes_hash_fields);
  RUN(test_entry_hash_errors);

  RUN(test_chain_intact);
  RUN(test_chain_empty_journal);
  RUN(test_chain_line_handling);
  RUN(test_chain_changed_content);
  RUN(test_chain_every_single_byte_change);
  RUN(test_chain_deleted_line);
  RUN(test_chain_truncated_tail);
  RUN(test_chain_swapped_lines);
  RUN(test_chain_inserted_line);
  RUN(test_chain_wrong_key);
  RUN(test_chain_missing_entry_hash);
  RUN(test_chain_malformed_hash_fields);
  RUN(test_chain_seq_labels);
  RUN(test_chain_number_out_of_range);
  RUN(test_chain_unreadable_journal);
  RUN(test_chain_arguments);
  RUN(test_chain_misshapen_prev_hash);
  RUN(test_chain_misshapen_entry_hash);
  RUN(test_chain_ignores_event_sig);
  RUN(test_chain_large_event);
  RUN(test_chain_long_number_is_echoed);
  RUN(test_chain_no_link_across_a_gap);
  RUN(test_chain_stored_hash_must_be_exact);
  RUN(test_reserved_names_are_exact);

  RUN(test_dag_intact);
  RUN(test_dag_not_an_integer);
  RUN(test_dag_broken_links);
  RUN(test_dag_unordered_events);
  RUN(test_dag_duplicate_seq);
  RUN(test_dag_errors_and_arguments);
  RUN(test_dag_many_events);
  RUN(test_dag_integer_edges);
  RUN(test_journal_depth_limit);
  RUN(test_journal_stray_bytes);

  RUN(test_outputs_are_overwritten);
  RUN(test_null_arguments_to_hash_helpers);
  RUN(test_repeated_use);
  RUN(test_concurrent_use);

  if (locate_vectors(argc > 0 ? argv[0] : NULL)) {
    RUN(test_conformance_vectors);
    RUN(test_vector_error_lines);
  } else {
    CHECK(!"conformance vectors not found");
    fprintf(stderr, "  looked next to the test binary and in ./tests/vectors;"
                    " set RECODE_TAPE_VECTORS to the directory\n");
  }
  return check_done();
}
