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
inline ToolResult not_run() { return tool_error("Not run: interrupted before it began."); }

// What the conversation has seen: path -> hash of the content it saw or wrote.
using Ledger = std::map<std::string, std::string, std::less<>>;

// Runs one file tool. Blocks; called on a worker with copies of what it needs. The gate is asked
// again about each path a search or a listing would show, since the call itself names none.
ToolResult run_file_tool(sv name, Json args, const Workspace &workspace, const Ledger &ledger, const Gate &gate);

// What a call is about, for the gate: its command, or each path it names, without detours such as
// "a/../b". Empty strings when it names none.
std::vector<std::string> call_subjects(sv name, Json args, const std::string &root);

// A path as the tools accept it: inside the project and relative to it.
Result<std::string> inside(const std::string &root, sv path);

}  // namespace solo
