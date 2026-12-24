// The tools a model can call on files. Their names and rules are those of docs/TOOLS.md where that
// has one. They stay inside the project, never follow a symlink, and never write a file the
// conversation has not seen in its present state.
#pragma once

#include <map>

#include "gate.hpp"
#include "provider.hpp"
#include "snapshot.hpp"

namespace solo {

struct Tool {
  ToolSpec spec;
  Effect effect;
  bool swarm;  // offered to the members of a swarm as well
};
const std::vector<Tool> &tools();
const Tool *find_tool(sv name);

struct ToolResult {
  std::string text;
  bool error = false;
  // What the model now knows about files: path and content hash; an empty hash forgets the path.
  std::vector<std::pair<std::string, std::string>> seen;
};
inline ToolResult tool_error(std::string text) { return {std::move(text), true, {}}; }

// What the conversation has seen: path -> hash of the content it saw or wrote.
using Ledger = std::map<std::string, std::string, std::less<>>;

// Runs one file tool. Blocks; called on a worker with copies of what it needs.
ToolResult run_file_tool(sv name, Json args, const Workspace &workspace, const Ledger &ledger);

// The path a call is about, for the gate and for hooks. Empty when it has none.
std::string call_subject(sv name, Json args);

// A path as the tools accept it: inside the project and relative to it.
Result<std::string> inside(const std::string &root, sv path);
// Files that hold keys. The tools neither read nor write them.
bool is_guarded(sv path);

}  // namespace solo
