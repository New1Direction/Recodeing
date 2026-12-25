// The terminal: a client of the protocol like any other. It sends requests as lines and draws the
// lines that come back, so it works the same on an engine in this process and on one at the other
// end of a socket.
#pragma once

#include "json.hpp"
#include "loop.hpp"

namespace solo {

struct Port {
  std::function<void(std::string line)> send;
  std::function<void(sv line)> on_line;  // set by the terminal
  WaitList closed_list;
  bool closed = false;
};

// Runs until the person leaves. `open` is the parameters of the first session.open.
Task<int> run_terminal(Port &port, std::string open, std::string first_text);

// What a slash command asks for. Empty method: not a command; an error is in `error`.
struct SlashRequest {
  std::string method, params, error;
};
SlashRequest parse_slash(sv line, sv session, sv approval);

// Columns a text takes on a terminal.
size_t display_width(sv text);

}  // namespace solo
