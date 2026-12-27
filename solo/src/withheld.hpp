// What solo does when the model itself writes something in the form of a credential. It is the rule
// `recode` has while it streams (crates/recode-agent/src/agent/withheld.rs), in two halves:
//
// - In what it says, the marker of the rule takes the place of the credential, already while it is
//   shown. Nothing is done with that text, so there is no need to ask for it again.
// - In a call it cannot be taken out: a file would then hold the marker, and a command would do
//   something else. So nothing of such a reply is saved, sent back or run. The model is told which
//   form was found, never the text, and asked for another reply.
#pragma once

#include "provider.hpp"

namespace solo {

// How often in one turn the model is asked for another reply.
constexpr int kMostWithheld = 2;

// The forms of credentials that the calls of a reply hold, in words. Empty = none.
std::string shapes_in_calls(const ModelReply &reply);
// The message that asks for another reply.
std::string ask_without(sv shapes);
// Takes credentials out of the text. The provider's own copy of the reply can be signed, so it is not
// changed: with a credential in it, it is not kept, and the text and the calls are sent back instead.
void take_secrets_out(ModelReply &reply);

}  // namespace solo
