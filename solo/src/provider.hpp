// What solo needs from a model provider, whichever it is. A provider here is a pure translator:
// it turns a conversation item into wire text once, builds the parts of a request around those
// items, and reads the events of a reply. It opens no connection, keeps no history and knows no
// budget; client.hpp does that for all of them alike.
//
// The conversation itself is kept in one neutral form, one JSON object per item:
//   {"role":"user","text":"..."}
//   {"role":"assistant","text":"...","calls":[{"id","name","args":{}}],"family":"...","wire":[...]}
//   {"role":"tool","results":[{"id","name","text","error":false}]}
// "wire" is the provider's own content, sent back unchanged to the same family because signed or
// encrypted reasoning is only valid that way. Another family gets the text and the calls.
#pragma once

#include <memory>

#include "json.hpp"
#include "loop.hpp"

namespace solo {

struct Price {  // micro-dollars per million tokens
  u64 input = 0, output = 0, cache_read = 0, cache_write = 0;
};

struct ModelInfo {
  const char *id;
  u64 context;
  u64 max_output;  // 0 = not stated
  Price price;
  u64 long_from;  // prompts above this many tokens pay `long_price`; 0 = none
  Price long_price;
  u64 change_at;  // unix seconds from which `new_price` holds; 0 = none
  Price new_price;
};
// The row for exactly this id, or null. Nothing is guessed from a name.
const ModelInfo *model_info(sv id);

// Counts that were not reported stay unknown; they are never written down as zero.
struct Usage {
  std::optional<u64> input;  // not cached
  std::optional<u64> output;
  std::optional<u64> cache_read;
  std::optional<u64> cache_write;
  std::optional<u64> prompt() const;  // everything the model read
};
// Counts come from a provider, so a sum that does not fit stays at the largest number: a total
// that began again at zero would lift a limit.
inline u64 plus(u64 a, u64 b) { return a > ~b ? ~u64{0} : a + b; }
// `now` is in unix seconds: a price can change on a day.
std::optional<u64> cost_micro_usd(const ModelInfo *model, const Usage &usage, u64 now = wall_ms() / 1000);
// The most a request can cost: every input token at the dearest input rate, all output allowed.
std::optional<u64> worst_cost_micro_usd(const ModelInfo *model, u64 input_tokens, u64 output_tokens);

// An amount of dollars for people, as `recode` writes it: crates/recode-core/src/dollars.rs has the rule, and
// crates/recode-tape/tests/recode-dollars-v1.json the cases for both. What a turn cost has four decimals,
// and less than those can show is "<$0.0001". A ceiling is exact: no digit of it is rounded away.
enum class Digits { four, exact };
std::string dollars(u64 micro_usd, Digits digits);
// The other way, for an amount above zero: the nearest, and never 0, which would mean "no ceiling".
u64 micro_usd(double usd);

struct ToolSpec {
  sv name;
  sv description;
  sv schema;  // JSON
};

struct Call {
  std::string id, name, args;  // args: one JSON object
};

enum class Stop : u8 { none, end, tools, length, refusal, pause };

struct ModelReply {
  std::string text;
  std::vector<Call> calls;
  std::string wire;  // elements of a JSON array, without its brackets; empty = goes back as text and calls
  Usage usage;
  Stop stop = Stop::none;
  bool complete = false;  // the provider said the reply is whole
  bool over = false;      // and that nothing more belongs to it
  std::string error;      // an error the stream itself carried
  std::string error_kind;
};

struct Shape {  // what stays the same from request to request
  std::string model;
  std::string system;
  std::vector<ToolSpec> tools;
  std::string effort;     // empty = the model's own default
  std::string cache_key;  // groups requests that share a prefix
  u64 max_output = 32000;
};

class Decoder {
 public:
  virtual ~Decoder() = default;
  virtual void event(Json data, ModelReply &reply, const std::function<void(sv)> &on_text) = 0;
};

// One event of a reply, as its provider sent it. False when the reply cannot be used any more.
bool read_event(sv data, Decoder &decoder, ModelReply &reply, const std::function<void(sv)> &on_text);

class Provider {
 public:
  virtual ~Provider() = default;
  virtual sv family() const = 0;
  // Text before and after the conversation's items in the request body.
  virtual std::string head(const Shape &shape) const = 0;
  virtual std::string tail(const Shape &shape) const = 0;
  // One neutral item as wire text. `plain` leaves the provider's own content out, which is needed
  // once anything before it has been changed.
  virtual std::string render(Json item, bool plain) const = 0;
  virtual std::string path() const = 0;
  virtual std::vector<std::string> headers(sv key) const = 0;
  virtual std::unique_ptr<Decoder> decoder() const = 0;
  virtual std::string models_path() const = 0;
};

const Provider &anthropic_messages();
const Provider &openai_responses();
const Provider &openai_chat();

// A named service: which translator, where, and which variables hold its key.
struct Service {
  const char *name;
  const Provider &(*provider)();
  const char *base_url;
  const char *url_env;     // overrides base_url
  const char *key_env[2];  // the first that is set counts
  const char *model;       // when none is chosen; null = one must be
  bool key_optional;
};
const std::vector<Service> &services();
const Service *find_service(sv name);

// A service with its address and key looked up. The key is held in memory only.
struct Connection {
  const Service *service = nullptr;
  std::string base_url;
  std::string key;
};
Result<Connection> connect(sv service_name);
// The first service whose key is set, or the local one when its URL is.
std::string default_service();

}  // namespace solo
