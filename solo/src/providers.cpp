// The three wire formats: Anthropic Messages, OpenAI Responses, and the chat completions format
// that Gemini, OpenRouter, DeepSeek, Ollama and LM Studio also speak.
#include "provider.hpp"

namespace solo {

namespace {

// Arguments go back to the provider as an object, whatever the model wrote. What names something twice is kept as
// text: a hook, a client or the person could be shown one value and the other one run.
std::string checked_args(sv args) {
  if (trim(args).empty()) return "{}";
  if (auto parsed = json_parse(args); parsed && parsed->is_object()) {
    std::string whole(parsed->raw());
    json_mend(whole);
    auto twice = json_repeated(Json(whole), true);
    if (!twice) return whole;
    Out out;
    out.obj().kv("repeated_name", *twice).kv("invalid_json", whole).end();
    return out.take();
  }
  Out out;
  out.obj().kv("invalid_json", to_utf8(args)).end();
  return out.take();
}

// Counts are running totals. Within one reply they only grow: a proxy that repeats the start of a reply
// would otherwise make what was used look like nothing.
void grow(std::optional<u64> &into, std::optional<u64> count) {
  if (count && (!into || *count > *into)) into = count;
}
// The same where the provider counts what it read from its cache and what it wrote to it as parts of the prompt.
void grow_prompt(Usage &usage, std::optional<u64> all, Json details) {
  std::optional<u64> most = usage.prompt();
  grow(most, all);
  grow(usage.cache_read, details["cached_tokens"].count());
  grow(usage.cache_write, details["cache_write_tokens"].count());
  if (most) usage.input = *most - std::min(*most, plus(usage.cache_read.value_or(0), usage.cache_write.value_or(0)));
}

void stream_error(Json error, ModelReply &reply) {
  reply.error_kind = error["type"].str(error["code"].str("error"));
  reply.error = error["message"].str("the provider reported an error in its stream");
}

// The provider's own content, when it can be sent back as it came.
Json own_wire(Json item, sv family, bool plain) {
  return !plain && item["family"].is(family) ? item["wire"] : Json();
}
sv inside(Json array) { return array.raw().substr(1, array.raw().size() - 2); }

// --- Anthropic ------------------------------------------------------------------------------------

class AnthropicDecoder final : public Decoder {
 public:
  void event(Json data, ModelReply &reply, const std::function<void(sv)> &on_text) override {
    Json type = data["type"];
    if (type.is("content_block_delta")) return delta(data["delta"], reply, on_text);
    if (type.is("content_block_start")) return start(data["content_block"], reply, on_text);
    if (type.is("content_block_stop")) return finish(reply);
    if (type.is("message_start")) return usage(data["message"]["usage"], reply);
    if (type.is("message_delta")) {
      usage(data["usage"], reply);
      // The start has a number here too, from before the reply was written. It is not what the reply used.
      grow(reply.usage.output, data["usage"]["output_tokens"].count());
      Json why = data["delta"]["stop_reason"];
      if (why.is_null()) return;
      reply.stop = why.is("tool_use")                                                   ? Stop::tools
                   : why.is("max_tokens") || why.is("model_context_window_exceeded")    ? Stop::length
                   : why.is("refusal")                                                  ? Stop::refusal
                   : why.is("pause_turn")                                               ? Stop::pause
                                                                                        : Stop::end;
      return;
    }
    if (type.is("message_stop")) reply.complete = reply.over = true;
    if (type.is("error")) stream_error(data["error"], reply);
  }

 private:
  void usage(Json counts, ModelReply &reply) {
    grow(reply.usage.input, counts["input_tokens"].count());
    grow(reply.usage.cache_read, counts["cache_read_input_tokens"].count());
    grow(reply.usage.cache_write, counts["cache_creation_input_tokens"].count());
  }
  void start(Json block, ModelReply &reply, const std::function<void(sv)> &on_text) {
    kind_ = to_utf8(block["type"].str());
    text_.clear();
    signature_.clear();
    call_ = {};
    if (kind_ == "tool_use") {
      call_.id = to_utf8(block["id"].str());
      call_.name = to_utf8(block["name"].str());
    } else if (kind_ == "text") {
      show(block["text"], reply, on_text);
    } else if (kind_ == "thinking") {
      block["thinking"].append_str(text_);
      block["signature"].append_str(signature_);
    } else {
      raw_ = block.raw();
    }
  }
  void show(Json piece, ModelReply &reply, const std::function<void(sv)> &on_text) {
    size_t from = text_.size();
    piece.append_str(text_);
    sv fresh = sv(text_).substr(from);
    if (fresh.empty()) return;
    reply.text += fresh;
    if (on_text) on_text(fresh);
  }
  void delta(Json delta, ModelReply &reply, const std::function<void(sv)> &on_text) {
    Json type = delta["type"];
    if (type.is("text_delta")) return show(delta["text"], reply, on_text);
    if (type.is("input_json_delta")) return delta["partial_json"].append_str(text_);
    if (type.is("thinking_delta")) return delta["thinking"].append_str(text_);
    if (type.is("signature_delta")) delta["signature"].append_str(signature_);
  }
  void finish(ModelReply &reply) {
    if (kind_.empty()) return;
    Out out;
    if (kind_ == "tool_use") {
      call_.args = checked_args(text_);
      out.obj().kv("type", kind_).kv("id", call_.id).kv("name", call_.name).kraw("input", call_.args).end();
      reply.calls.push_back(std::move(call_));
    } else if (kind_ == "text") {
      if (trim(text_).empty()) return kind_.clear();  // an empty block is refused when sent back
      out.obj().kv("type", kind_).kv("text", text_).end();
    } else if (kind_ == "thinking") {
      damaged_ |= !is_utf8(text_) || !is_utf8(signature_);
      out.obj().kv("type", kind_).kv("thinking", text_).kv("signature", signature_).end();
    } else {
      damaged_ |= json_mend(raw_);
      out.raw(raw_);
    }
    if (!reply.wire.empty()) reply.wire += ',';
    reply.wire += out.text();
    if (damaged_) reply.wire.clear();
    kind_.clear();
  }
  std::string kind_, text_, signature_, raw_;
  bool damaged_ = false;  // something signed did not arrive as it was sent, so none of it can go back
  Call call_;
};

class Anthropic final : public Provider {
 public:
  sv family() const override { return "anthropic"; }
  std::string path() const override { return "/v1/messages"; }
  std::string models_path() const override { return "/v1/models?limit=1000"; }
  std::vector<std::string> headers(sv key) const override {
    return {cat({"x-api-key: ", key}), "anthropic-version: 2023-06-01"};
  }
  std::unique_ptr<Decoder> decoder() const override { return std::make_unique<AnthropicDecoder>(); }

  std::string head(const Shape &shape) const override {
    Out out;
    const ModelInfo *model = model_info(shape.model);
    u64 most = model != nullptr && model->max_output != 0 ? std::min(shape.max_output, model->max_output)
                                                          : shape.max_output;
    out.obj().kv("model", shape.model).kv("max_tokens", most).kv("stream", true);
    // One mark on the fixed part and one that follows the end of the conversation.
    out.key("cache_control").obj().kv("type", "ephemeral").end();
    out.key("system").arr().obj().kv("type", "text").kv("text", shape.system);
    out.key("cache_control").obj().kv("type", "ephemeral").end().end().end();
    if (!shape.tools.empty()) {
      out.key("tools").arr();
      for (const ToolSpec &tool : shape.tools)
        out.obj().kv("name", tool.name).kv("description", tool.description).kraw("input_schema", tool.schema).end();
      out.end();
    }
    if (model != nullptr) out.key("thinking").obj().kv("type", "adaptive").kv("display", "omitted").end();
    if (!shape.effort.empty()) out.key("output_config").obj().kv("effort", shape.effort).end();
    out.key("messages");
    std::string text = out.take();
    return text += '[';
  }
  std::string tail(const Shape &) const override { return "]}"; }

  std::string render(Json item, bool plain) const override {
    Out out;
    Json role = item["role"];
    if (role.is("assistant")) {
      out.obj().kv("role", "assistant").key("content").arr();
      if (Json wire = own_wire(item, family(), plain); wire && !inside(wire).empty()) {
        out.raw(inside(wire));
      } else {
        if (std::string text = item["text"].str(); !trim(text).empty())
          out.obj().kv("type", "text").kv("text", text).end();
        item["calls"].each([&](Json call) {
          out.obj().kv("type", "tool_use").kraw("id", call["id"].raw()).kraw("name", call["name"].raw());
          out.kraw("input", call["args"].raw()).end();
        });
      }
    } else if (role.is("tool")) {
      out.obj().kv("role", "user").key("content").arr();
      item["results"].each([&](Json result) {
        out.obj().kv("type", "tool_result").kraw("tool_use_id", result["id"].raw()).kraw("content", result["text"].raw());
        if (result["error"].boolean()) out.kv("is_error", true);
        out.end();
      });
    } else {
      out.obj().kv("role", "user").key("content").arr();
      out.obj().kv("type", "text").kraw("text", item["text"].raw()).end();
    }
    out.end().end();
    return out.take();
  }
};

// --- OpenAI Responses -----------------------------------------------------------------------------

class ResponsesDecoder final : public Decoder {
 public:
  void event(Json data, ModelReply &reply, const std::function<void(sv)> &on_text) override {
    Json type = data["type"];
    if (type.is("response.output_text.delta")) {
      size_t from = reply.text.size();
      data["delta"].append_str(reply.text);
      if (on_text && reply.text.size() > from) on_text(sv(reply.text).substr(from));
    } else if (type.is("response.output_item.done")) {
      std::string whole(data["item"].raw());
      bool mended = json_mend(whole);
      Json item(whole);
      bool call = item["type"].is("function_call");
      damaged_ |= mended && !call && !item["type"].is("message");
      if (!reply.wire.empty()) reply.wire += ',';
      reply.wire += whole;
      if (damaged_) reply.wire.clear();
      if (call) reply.calls.push_back({item["call_id"].str(), item["name"].str(), checked_args(item["arguments"].str())});
    } else if (type.is("response.completed") || type.is("response.incomplete")) {
      Json response = data["response"], counts = response["usage"];
      grow_prompt(reply.usage, counts["input_tokens"].count(), counts["input_tokens_details"]);
      grow(reply.usage.output, counts["output_tokens"].count());
      reply.complete = reply.over = true;
      reply.stop = type.is("response.incomplete") ? Stop::length : reply.calls.empty() ? Stop::end : Stop::tools;
      if (response["incomplete_details"]["reason"].is("content_filter")) reply.stop = Stop::refusal;
    } else if (type.is("response.failed")) {
      stream_error(data["response"]["error"], reply);
    } else if (type.is("error")) {
      stream_error(data["error"] ? data["error"] : data, reply);
    }
  }

 private:
  bool damaged_ = false;  // as above
};

class Responses final : public Provider {
 public:
  sv family() const override { return "openai-responses"; }
  std::string path() const override { return "/v1/responses"; }
  std::string models_path() const override { return "/v1/models"; }
  std::vector<std::string> headers(sv key) const override { return {cat({"Authorization: Bearer ", key})}; }
  std::unique_ptr<Decoder> decoder() const override { return std::make_unique<ResponsesDecoder>(); }

  std::string head(const Shape &shape) const override {
    Out out;
    out.obj().kv("model", shape.model).kv("stream", true).kv("store", false).kv("instructions", shape.system);
    out.key("include").arr().val("reasoning.encrypted_content").end();
    out.kv("max_output_tokens", shape.max_output);
    if (!shape.cache_key.empty()) out.kv("prompt_cache_key", shape.cache_key);
    if (!shape.effort.empty()) out.key("reasoning").obj().kv("effort", shape.effort).end();
    if (!shape.tools.empty()) {
      out.key("tools").arr();
      for (const ToolSpec &tool : shape.tools) {
        out.obj().kv("type", "function").kv("name", tool.name).kv("description", tool.description);
        out.kraw("parameters", tool.schema).kv("strict", false).end();
      }
      out.end();
    }
    out.key("input");
    std::string text = out.take();
    return text += '[';
  }
  std::string tail(const Shape &) const override { return "]}"; }

  std::string render(Json item, bool plain) const override {
    Out list;
    list.arr();
    Json role = item["role"];
    if (role.is("assistant")) {
      if (Json wire = own_wire(item, family(), plain); wire && !inside(wire).empty()) return std::string(inside(wire));
      if (std::string text = item["text"].str(); !text.empty()) {
        list.obj().kv("role", "assistant").key("content").arr();
        list.obj().kv("type", "output_text").kv("text", text).end().end().end();
      }
      item["calls"].each([&](Json call) {
        list.obj().kv("type", "function_call").kraw("call_id", call["id"].raw()).kraw("name", call["name"].raw());
        list.kv("arguments", call["args"].raw()).end();
      });
    } else if (role.is("tool")) {
      item["results"].each([&](Json result) {
        list.obj().kv("type", "function_call_output").kraw("call_id", result["id"].raw());
        if (result["error"].boolean()) {
          list.kv("output", cat({"Tool error: ", result["text"].str()})).end();
        } else {
          list.kraw("output", result["text"].raw()).end();
        }
      });
    } else {
      list.obj().kv("role", "user").kraw("content", item["text"].raw()).end();
    }
    list.end();
    return std::string(inside(Json(list.text())));
  }
};

// --- chat completions -----------------------------------------------------------------------------

class ChatDecoder final : public Decoder {
 public:
  void event(Json data, ModelReply &reply, const std::function<void(sv)> &on_text) override {
    if (Json error = data["error"]; !error.is_null()) return stream_error(error, reply);
    if (Json counts = data["usage"]; !counts.is_null()) {
      grow_prompt(reply.usage, counts["prompt_tokens"].count(), counts["prompt_tokens_details"]);
      grow(reply.usage.output, counts["completion_tokens"].count());
    }
    data["choices"].each([&](Json choice) {
      if (reply.complete || choice["index"].integer() != 0) return;  // after the last one only counts may come
      Json delta = choice["delta"];
      size_t from = reply.text.size();
      delta["content"].append_str(reply.text);
      if (on_text && reply.text.size() > from) on_text(sv(reply.text).substr(from));
      delta["tool_calls"].each([&](Json piece) { call(piece); });
      Json why = choice["finish_reason"];
      if (why.is_null()) return;
      reply.stop = why.is("length")           ? Stop::length
                   : why.is("content_filter") ? Stop::refusal
                   : calls_.empty()           ? Stop::end
                                              : Stop::tools;
      finish(reply);
    });
  }

 private:
  struct Part {
    u64 index;
    Call call;
    std::string extra;
  };
  void call(Json piece) {
    u64 index = piece["index"].count().value_or(calls_.size());
    Part *part = nullptr;
    for (Part &known : calls_) {
      if (known.index == index) part = &known;
    }
    // Some servers give every call index 0 and tell them apart by id alone.
    if (std::string id = piece["id"].str(); part != nullptr && !id.empty() && !part->call.id.empty() && part->call.id != id) {
      part = nullptr;
      index = calls_.size();
    }
    if (part == nullptr) part = &calls_.emplace_back(Part{index, {}, {}});
    if (part->call.id.empty()) part->call.id = piece["id"].str();
    piece["function"]["name"].append_str(part->call.name);
    piece["function"]["arguments"].append_str(part->call.args);
    // Gemini signs its reasoning here and wants it back with the call.
    if (Json extra = piece["extra_content"]; !extra.is_null()) part->extra = extra.raw();
  }
  void finish(ModelReply &reply) {
    reply.complete = true;
    bool damaged = false;  // as above
    Out out;
    out.obj().kv("role", "assistant");
    reply.text.empty() ? out.key("content").null() : out.kv("content", reply.text);
    if (!calls_.empty()) {
      out.key("tool_calls").arr();
      for (Part &part : calls_) {
        part.call.id = part.call.id.empty() ? make_id("call") : to_utf8(part.call.id);
        part.call.name = to_utf8(part.call.name);
        part.call.args = checked_args(part.call.args);
        damaged |= json_mend(part.extra);
        out.obj().kv("id", part.call.id).kv("type", "function").key("function").obj();
        out.kv("name", part.call.name).kv("arguments", part.call.args).end();
        if (!part.extra.empty()) out.kraw("extra_content", part.extra);
        out.end();
        reply.calls.push_back(std::move(part.call));
      }
      out.end();
    }
    out.end();
    if (!damaged) reply.wire = out.take();
  }
  std::vector<Part> calls_;
};

class Chat final : public Provider {
 public:
  sv family() const override { return "openai-chat"; }
  std::string path() const override { return "/chat/completions"; }
  std::string models_path() const override { return "/models"; }
  std::vector<std::string> headers(sv key) const override {
    if (key.empty()) return {};
    return {cat({"Authorization: Bearer ", key})};
  }
  std::unique_ptr<Decoder> decoder() const override { return std::make_unique<ChatDecoder>(); }

  std::string head(const Shape &shape) const override {
    Out out;
    out.obj().kv("model", shape.model).kv("stream", true);
    out.key("stream_options").obj().kv("include_usage", true).end();
    out.kv("max_tokens", shape.max_output);
    if (!shape.effort.empty()) out.kv("reasoning_effort", shape.effort);
    if (!shape.tools.empty()) {
      out.key("tools").arr();
      for (const ToolSpec &tool : shape.tools) {
        out.obj().kv("type", "function").key("function").obj().kv("name", tool.name);
        out.kv("description", tool.description).kraw("parameters", tool.schema).end().end();
      }
      out.end();
    }
    Out system;
    system.obj().kv("role", "system").kv("content", shape.system).end();
    out.key("messages");
    std::string text = out.take();
    return text += cat({"[", system.text(), ","});
  }
  std::string tail(const Shape &) const override { return "]}"; }

  std::string render(Json item, bool plain) const override {
    Out list;
    list.arr();
    Json role = item["role"];
    if (role.is("assistant")) {
      if (Json wire = own_wire(item, family(), plain); wire && !inside(wire).empty()) return std::string(inside(wire));
      list.obj().kv("role", "assistant");
      item["text"].plain().empty() && item["text"].str().empty() ? list.key("content").null()
                                                                 : list.kraw("content", item["text"].raw());
      bool open = false;
      item["calls"].each([&](Json call) {
        if (!open) list.key("tool_calls").arr();
        open = true;
        list.obj().kraw("id", call["id"].raw()).kv("type", "function").key("function").obj();
        list.kraw("name", call["name"].raw()).kv("arguments", call["args"].raw()).end().end();
      });
      if (open) list.end();
      list.end();
    } else if (role.is("tool")) {
      item["results"].each([&](Json result) {
        list.obj().kv("role", "tool").kraw("tool_call_id", result["id"].raw());
        if (result["error"].boolean()) {
          list.kv("content", cat({"Tool error: ", result["text"].str()})).end();
        } else {
          list.kraw("content", result["text"].raw()).end();
        }
      });
    } else {
      list.obj().kv("role", "user").kraw("content", item["text"].raw()).end();
    }
    list.end();
    return std::string(inside(Json(list.text())));
  }
};

}  // namespace

bool read_event(sv data, Decoder &decoder, ModelReply &reply, const std::function<void(sv)> &on_text) {
  if (data == "[DONE]") reply.over = true;
  if (reply.over) return true;
  auto parsed = json_parse(data);
  if (!parsed) {
    reply.error = "the provider sent an event that is not JSON";
    return false;
  }
  decoder.event(*parsed, reply, on_text);
  return reply.error.empty();
}

const Provider &anthropic_messages() {
  static const auto *provider = new Anthropic;
  return *provider;
}
const Provider &openai_responses() {
  static const auto *provider = new Responses;
  return *provider;
}
const Provider &openai_chat() {
  static const auto *provider = new Chat;
  return *provider;
}

}  // namespace solo
