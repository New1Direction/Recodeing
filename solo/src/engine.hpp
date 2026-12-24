// Everything solo can do, behind one door. A request is a method and parameters, whether it comes
// from the terminal, a program on stdin or a client of the socket, so nothing one of them can do
// is missing in another. What happens is told as numbered events to whoever listens.
//
// The protocol is recode-solo@v1: one JSON object per line.
//   to solo:   {"id":1,"method":"turn.send","params":{"session":"...","text":"..."}}
//   from solo: {"id":1,"result":{...}} or {"id":1,"error":{"code":"...","message":"..."}}
//              {"event":"text","seq":42,"session":"...","text":"..."}
// `methods` lists what there is. New methods, members and events may appear within v1; none
// changes its meaning or goes away.
#pragma once

#include <deque>
#include <set>

#include "swarm.hpp"

namespace solo {

class Engine;

struct Method {
  sv name;
  sv params;  // for people: what it takes
  sv about;
  sv slash;   // the terminal's command for it; "text" for plain input
  Task<Result<std::string>> (*run)(Engine &, Json params);
};
const std::vector<Method> &methods();

class Engine {
 public:
  using Listener = std::function<void(const std::shared_ptr<const std::string> &line)>;

  explicit Engine(bool interactive) : interactive_(interactive) {}

  // Handles one line; the answer is a line, without its newline.
  Task<std::string> handle(std::string line);
  Task<Result<std::string>> call(sv method, std::string params);

  int listen(Listener listener);
  void unlisten(int token);
  // Events after `seq` that are still held, oldest first.
  std::vector<std::shared_ptr<const std::string>> since(u64 seq, bool *gap) const;
  void emit(sv type, sv members);

  Task<Unit> close();
  // Fires when a client asked for the end.
  WaitList quit;
  bool quitting = false;

  Result<std::shared_ptr<Agent>> agent(Json params);
  Agent::Emit agent_emit(std::shared_ptr<std::string> id);
  Settings defaults() const;  // config file, then environment

  std::map<std::string, std::shared_ptr<Agent>> agents;
  std::map<std::string, std::shared_ptr<Swarm>> swarms;
  bool interactive() const { return interactive_; }
  u64 started = mono_ms();
  u64 seq() const { return seq_; }

 private:
  bool interactive_;
  std::map<int, Listener> listeners_;
  int next_listener_ = 1;
  std::deque<std::pair<u64, std::shared_ptr<const std::string>>> recent_;
  size_t recent_bytes_ = 0;
  u64 seq_ = 0;
};

// Serves the engine on stdin and stdout until stdin ends, or on a Unix socket until told to stop.
Task<int> serve_stdio(Engine &engine);
Task<int> serve_socket(Engine &engine, std::string path);

}  // namespace solo
