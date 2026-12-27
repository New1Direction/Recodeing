#include <algorithm>
#include <cmath>

#include "http.hpp"
#include "provider.hpp"

namespace solo {

static constexpr ModelInfo kModels[] = {
#include "models_table.inc"
};

const ModelInfo *model_info(sv id) {
  for (const ModelInfo &model : kModels) {
    if (id == model.id) return &model;
  }
  return nullptr;
}

std::optional<u64> Usage::prompt() const {
  if (!input) return std::nullopt;
  return plus(plus(*input, cache_read.value_or(0)), cache_write.value_or(0));
}

static const Price &price_for(const ModelInfo &model, u64 prompt, u64 now) {
  if (model.long_from != 0 && prompt > model.long_from) return model.long_price;
  if (model.change_at != 0 && now >= model.change_at) return model.new_price;
  return model.price;
}

// Rounded up, so that many small requests cannot add up to something unseen.
static unsigned __int128 part(u64 tokens, u64 rate) {
  return (static_cast<unsigned __int128>(tokens) * rate + 999999) / 1000000;
}
static std::optional<u64> fitting(unsigned __int128 sum) {
  if (sum > ~u64{0}) return std::nullopt;
  return static_cast<u64>(sum);
}

std::optional<u64> cost_micro_usd(const ModelInfo *model, const Usage &usage, u64 now) {
  std::optional<u64> prompt = usage.prompt();
  if (model == nullptr || !prompt || !usage.output) return std::nullopt;
  const Price &price = price_for(*model, *prompt, now);
  return fitting(part(*usage.input, price.input) + part(*usage.output, price.output) +
                 part(usage.cache_read.value_or(0), price.cache_read) + part(usage.cache_write.value_or(0), price.cache_write));
}

std::optional<u64> worst_cost_micro_usd(const ModelInfo *model, u64 input_tokens, u64 output_tokens) {
  if (model == nullptr) return std::nullopt;
  const Price &price = price_for(*model, input_tokens, wall_ms() / 1000);
  return fitting(part(input_tokens, std::max(price.input, price.cache_write)) + part(output_tokens, price.output));
}

std::string dollars(u64 micro_usd, Digits digits) {
  size_t decimals = digits == Digits::four ? 4 : 2;
  u64 step = digits == Digits::four ? 100 : 10000;  // the smallest amount that many decimals show
  while (digits == Digits::exact && micro_usd % step != 0) decimals++, step /= 10;
  bool too_small = micro_usd > 0 && micro_usd < step;
  u64 steps = too_small ? 1 : micro_usd / step + (micro_usd % step * 2 >= step ? 1 : 0);
  u64 in_a_dollar = 1000000 / step;
  std::string whole = unum(steps / in_a_dollar);
  for (size_t at = whole.size(); at > 3;) whole.insert(at -= 3, ",");
  return cat({too_small ? "<$" : "$", whole, ".", unum(in_a_dollar + steps % in_a_dollar).substr(1, decimals)});
}

u64 micro_usd(double usd) { return std::max(u64{1}, static_cast<u64>(std::llround(usd * 1e6))); }

const std::vector<Service> &services() {
  static const auto *list = new std::vector<Service>{
      {"anthropic", anthropic_messages, "https://api.anthropic.com", "ANTHROPIC_BASE_URL",
       {"ANTHROPIC_API_KEY", nullptr}, "claude-opus-5-5", false},
      {"openai", openai_responses, "https://api.openai.com", "OPENAI_BASE_URL",
       {"OPENAI_API_KEY", nullptr}, "gpt-6-sol", false},
      {"gemini", openai_chat, "https://generativelanguage.googleapis.com/v1beta/openai", "GEMINI_BASE_URL",
       {"GEMINI_API_KEY", "GOOGLE_API_KEY"}, "gemini-4-neon", false},
      {"openrouter", openai_chat, "https://openrouter.ai/api/v1", "OPENROUTER_BASE_URL",
       {"OPENROUTER_API_KEY", nullptr}, nullptr, false},
      {"deepseek", openai_chat, "https://api.deepseek.com/v1", "DEEPSEEK_BASE_URL",
       {"DEEPSEEK_API_KEY", nullptr}, nullptr, false},
      {"local", openai_chat, "http://127.0.0.1:11434/v1", "RECODE_LOCAL_CHAT_URL",
       {"LOCAL_API_KEY", nullptr}, nullptr, true},
  };
  return *list;
}

const Service *find_service(sv name) {
  for (const Service &service : services()) {
    if (name == service.name) return &service;
  }
  return nullptr;
}

static std::string key_of(const Service &service) {
  for (const char *name : service.key_env) {
    if (name == nullptr) continue;
    if (std::string key = env(name); !key.empty()) return key;
  }
  return {};
}

Result<Connection> connect(sv service_name) {
  const Service *service = find_service(service_name);
  if (service == nullptr) return fail("unknown_provider", {"there is no provider named ", service_name});
  Connection out{service, env(service->url_env), key_of(*service)};
  if (out.base_url.empty()) out.base_url = service->base_url;
  while (out.base_url.ends_with('/')) out.base_url.pop_back();
  if (out.base_url.ends_with("/chat/completions")) out.base_url.resize(out.base_url.size() - 17);
  if (out.key.empty() && !service->key_optional)
    return fail("no_key", {service_name, " needs a key: set ", service->key_env[0]});
  Url url;
  if (!parse_url(out.base_url, url)) return fail("bad_url", {"the address of ", service_name, " is not a usable URL"});
  if (!url.tls && !out.key.empty() && !is_loopback(url.host))
    return fail("insecure_url", {"refusing to send a key over plain http to ", url.host});
  for (char c : out.key) {
    if (static_cast<u8>(c) <= 0x20) return fail("bad_key", {"the key for ", service_name, " holds a space or a line end"});
  }
  return out;
}

std::string default_service() {
  for (const Service &service : services()) {
    if (!service.key_optional && !key_of(service).empty()) return service.name;
  }
  return "local";
}

}  // namespace solo
