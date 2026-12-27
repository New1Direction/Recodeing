// What one turn has done so far. Private to the agent's own files.
#pragma once

#include "agent.hpp"
#include "http.hpp"
#include "withheld.hpp"

namespace solo {

struct Check {
  std::string command;
  bool passed = false;
  // Counts the runner printed, when it printed any.
  std::optional<u64> tests_passed, tests_failed;
  u64 ms = 0;
};

struct Agent::TurnWork {
  u64 n = 0;
  std::string origin;
  u64 started = mono_ms();
  std::string before;  // the snapshot, once taken
  bool before_taken = false;
  WaitList before_done;
  int requests = 0, resent = 0, compactions = 0;
  int withheld = 0;  // replies that were not used, see withheld.hpp
  u64 input = 0, output = 0, cache_read = 0, cache_write = 0;
  bool tokens_known = true;
  u64 cost = 0;
  bool cost_known = true;
  std::optional<u64> first_text_ms;
  std::string model;
  std::vector<CommandReport> commands;
  std::vector<Check> checks;
  std::optional<double> bench;
  std::string bench_command;
  std::string error;
  std::string repeated;  // the last call and its result, hashed
  int repeats = 0;
};

// Whether a command runs tests, and what the end of its output says about them.
bool runs_tests(sv command);
void count_tests(sv output, Check &check);

}  // namespace solo
