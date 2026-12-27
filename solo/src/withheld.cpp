#include "withheld.hpp"

#include "redact.hpp"

namespace solo {

// What a rule looks for, in words that do not set it off themselves.
static sv shape(sv rule) {
  if (rule == "env_assignment") return "a name in capitals that ends in PASSWORD, SECRET, TOKEN, API_KEY or the like, with a value after it";
  if (rule == "json_secret_field") return "a quoted field called password, secret, token or the like, with a quoted value";
  if (rule == "url_credentials") return "a user name and a password in a URL";
  if (rule == "bearer_token") return "a bearer token";
  if (rule == "private_key_block") return "a private key";
  if (rule == "jwt") return "a signed web token (JWT)";
  return "a key in the form a provider gives out";
}

std::string shapes_in_calls(const ModelReply &reply) {
  if (reply.calls.empty()) return {};
  Out calls;
  calls.arr();
  for (const Call &call : reply.calls) calls.arr().val(call.id).val(call.name).raw(call.args).end();
  calls.end();
  std::string out;
  for (sv rule : secrets_in(Json(calls.text()))) {
    if (out.find(shape(rule)) == std::string::npos) out += cat({out.empty() ? "" : "; and ", shape(rule)});
  }
  return out;
}

std::string ask_without(sv shapes) {
  return cat({"[recode-solo] Your last reply was not saved or run, and you cannot see it: a call in it held ", shapes,
              ". That is blocked because it can be a credential.\n"
              "- If it is a constant, a label or an example, give the whole reply again and write that part in another way: "
              "another name, or no value in an example.\n"
              "- If it stands for a real credential, never write the credential, in any form. Refer to it, as in `${NAME}` or "
              "`os.environ[\"NAME\"]`, or ask the person to put it in place."});
}

void take_secrets_out(ModelReply &reply) {
  std::string text = to_utf8(reply.text);
  reply.text = redact(text);
  if (reply.text != text || !secrets_in(Json(cat({"[", reply.wire, "]"}))).empty()) reply.wire.clear();
}

}  // namespace solo
