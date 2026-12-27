// Who decides whether a tool call runs: the mode, the person's rules, their hooks, and then the
// person. The gate says what may be tried; the booth (native/'s sandbox) limits what a command can
// do once it runs. They are separate on purpose.
#pragma once

#include "journal.hpp"
#include "proc.hpp"

namespace solo {

enum class GateMode : u8 {
  ask,        // reads run; edits and commands ask
  workspace,  // edits in the project run too; commands ask
  free,       // commands run too, in the booth
};
std::optional<GateMode> gate_mode(sv name);
sv gate_name(GateMode mode);

enum class Effect : u8 { read, edit, command };

struct Rule {
  std::string tool;    // a tool's name, or "*"
  std::string match;   // a glob over the command or path; empty = any
  std::string action;  // allow, ask, reject
};

struct Verdict {
  enum class Kind : u8 { allow, ask, reject } kind = Kind::allow;
  std::string reason;
  std::string code = {};  // set when no mode, rule or approval allows it
};

class Gate {
 public:
  GateMode mode = GateMode::workspace;
  std::vector<Rule> rules;                // the person's; the first that matches decides
  std::vector<std::string> remembered;    // "tool\nsubject" the person allowed for this session
  // `subject`: the command, or the path. For a command also the project and the folder it runs in.
  Verdict check(sv tool, Effect effect, sv subject, const std::string &root = {}, const std::string &cwd = {}) const;
};

// Whether any command in a shell line publishes what is here: git push and its relatives. A
// lexical check, to stop an honest agent; the booth's missing network is what stops a push.
bool pushes(sv command);

// --- hooks ----------------------------------------------------------------------------------------

// Commands the person has a program run at certain moments, in the file format of Codex and Claude
// Code: hooks.json with {"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command",
// "command":"...","timeout":60}]}]}}. The event arrives as JSON on stdin. Exit code 2 blocks with
// the reason on stderr; exit code 0 may print a decision as JSON.
//
// A project's hooks are programs somebody else may have written, so they run only once trusted.
// They run outside the sandbox, so what is trusted is not only the command but also the content of
// each project file it names: a model that edits scripts/check.sh must not get it run. What such a
// script calls in turn is not covered.
struct Hook {
  std::string id;     // names its content: file, event, matcher, command, files the command names
  std::string event;  // SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, Stop
  std::string matcher, command, file;
  u64 timeout_ms = 60000;
  bool from_project = false;
  bool trusted = false;
};

struct HookContext {
  std::string session, turn, workspace, transcript, model, permission_mode;
  std::string records;  // the folder where a running hook is on record
};

struct HookResult {
  bool blocked = false;
  bool cancelled = false;  // cut short before every hook had its say
  bool allowed = false;    // PreToolUse said "allow": the person need not be asked
  bool ask = false;        // PreToolUse said "ask": the person is asked, whatever the gate says
  std::string reason;      // of `blocked` or `ask`
  std::string context;     // text for the model
  std::vector<std::string> failures;  // what a hook did instead of answering, for the person
};

// What one hook did. `cut`: it printed more than is kept.
struct HookOutput {
  Exit exit;
  u64 timeout_ms = 0;
  std::string out, err;
  bool cut = false;
};
constexpr size_t kHookOutput = 1u << 20;  // what is kept of each of its two streams

// What that means. A no is never lost: an answer that cannot be read is one. A hook that did not come to an
// answer stops nothing, and that is said. `recode` has the same rules, and recode-hooks-v1.json the cases.
HookResult read_hook(sv event, const HookOutput &said);

class Hooks {
 public:
  void load(const std::string &workspace);
  const std::vector<Hook> &all() const { return hooks_; }
  // Files of hooks that could not be read, and hooks in them that never run, for the person. Told once.
  std::vector<std::string> problems() { return std::exchange(problems_, {}); }
  Status trust(sv id, bool trusted);
  bool any(sv event, sv tool = {}) const;  // that would run now
  // `fields` are the event's own members, written into the object.
  Task<HookResult> run(sv event, sv tool, std::string fields, HookContext context, Cancel *cancel);

 private:
  void load_file(const std::string &path, bool from_project);
  std::string id_of(const Hook &hook) const;
  std::string workspace_;
  std::vector<Hook> hooks_;
  std::vector<std::string> trusted_, problems_;
};

// The names other agents use for the same tools, which existing matchers are written for.
std::vector<sv> tool_aliases(sv tool);

}  // namespace solo
