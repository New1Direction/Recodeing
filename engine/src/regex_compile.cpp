// Syntax tree to program: Thompson's construction.
//
// Every node becomes a fragment of instructions that is entered at its first instruction and
// left by falling off its end, into whatever is emitted next. Split says which way to try first,
// and that order is the whole of leftmost-first matching: a greedy repetition prefers its body,
// a lazy one prefers the exit, and an alternation prefers its earlier branch. The shapes below
// follow the Thompson compiler of Rust's regex-automata, so that the two engines agree on which
// of several possible matches wins.
#include "regex_internal.hpp"

#include <algorithm>
#include <stdexcept>

namespace rce::rx {
namespace {

constexpr uint32_t kNone = UINT32_MAX;

class Emitter {
 public:
  Emitter(const Ast& ast, std::vector<Inst>& insts) : ast_(ast), insts_(insts) {}

  void emit(uint32_t id);
  void finish() { push(Op::Match, 0, 0); }

 private:
  uint32_t here() const { return static_cast<uint32_t>(insts_.size()); }
  uint32_t push(Op op, uint32_t x, uint32_t y, AssertKind assertion = AssertKind::TextStart);
  uint32_t split(bool greedy, uint32_t take, uint32_t skip);
  uint32_t& skip_of(uint32_t at, bool greedy) { return greedy ? insts_[at].y : insts_[at].x; }

  void emit_alt(const Node& node);
  void emit_repeat(const Node& node);
  void emit_star(const Node& node);
  void emit_plus(const Node& node);
  void emit_optionals(const Node& node, uint32_t count);

  const Ast& ast_;
  std::vector<Inst>& insts_;
};

uint32_t Emitter::push(Op op, uint32_t x, uint32_t y, AssertKind assertion) {
  // The parser added up what every node costs and refused anything over the limit, so getting
  // here means the two disagree.
  if (insts_.size() > kMaxProgramInsts) throw std::logic_error("regex: program is larger than its estimate");
  insts_.push_back({op, static_cast<uint8_t>(assertion), x, y});
  return here() - 1;
}

// A fork that prefers `take` when greedy and `skip` when lazy.
uint32_t Emitter::split(bool greedy, uint32_t take, uint32_t skip) {
  return greedy ? push(Op::Split, take, skip) : push(Op::Split, skip, take);
}

void Emitter::emit(uint32_t id) {
  const Node& node = ast_.nodes[id];
  switch (node.kind) {
    case NodeKind::Empty: break;
    case NodeKind::Char: push(Op::Char, here() + 1, node.a); break;
    case NodeKind::Set: push(Op::Set, here() + 1, node.a); break;
    case NodeKind::Assert: push(Op::Assert, here() + 1, 0, node.assertion); break;
    case NodeKind::Concat:
      for (uint32_t i = 0; i < node.b; i++) emit(ast_.kids[node.a + i]);
      break;
    case NodeKind::Alt: emit_alt(node); break;
    case NodeKind::Repeat: emit_repeat(node); break;
  }
}

// a|b|c:   Split(a, next) a Jump(end)  Split(b, next) b Jump(end)  c  end:
void Emitter::emit_alt(const Node& node) {
  uint32_t pending = kNone;  // the Jumps to the end, chained through x until the end is known
  for (uint32_t i = 0; i < node.b; i++) {
    const bool last = i + 1 == node.b;
    const uint32_t fork = last ? kNone : push(Op::Split, here() + 1, 0);
    emit(ast_.kids[node.a + i]);
    if (last) break;
    pending = push(Op::Jump, pending, 0);
    insts_[fork].y = here();
  }
  while (pending != kNone) {
    const uint32_t next = insts_[pending].x;
    insts_[pending].x = here();
    pending = next;
  }
}

void Emitter::emit_repeat(const Node& node) {
  const uint32_t min = node.b;
  const uint32_t max = node.c;
  // x{3,} is xx followed by x+, so the last required copy is the one that loops.
  const uint32_t copies = (max == kUnbounded && min > 0) ? min - 1 : min;
  for (uint32_t i = 0; i < copies; i++) emit(node.a);
  if (max != kUnbounded) return emit_optionals(node, max - min);
  if (min == 0) return emit_star(node);
  emit_plus(node);
}

// x+:   body: x  Split(body, out)
void Emitter::emit_plus(const Node& node) {
  const uint32_t body = here();
  emit(node.a);
  split(node.greedy, body, here() + 1);
}

// x*:   head: Split(body, out)  body: x  Jump(head)  out:
//
// That loop is wrong when x can match the empty string: an empty pass through x would come back
// to `head`, find it already visited and die, and the branch that should have won ("stop here")
// loses its place in the queue to x's later alternatives. Such an x* is built as (x+)? instead,
// where the empty pass falls out of the loop in its proper turn.
void Emitter::emit_star(const Node& node) {
  const uint32_t head = split(node.greedy, here() + 1, 0);
  if (ast_.nodes[node.a].nullable) {
    emit_plus(node);
  } else {
    emit(node.a);
    push(Op::Jump, head, 0);
  }
  skip_of(head, node.greedy) = here();
}

// x{0,3} is (x(x(x)?)?)?: every skip leaves the whole run at once, so that after one x the
// matcher is tracking one optional copy, not all that remain.
void Emitter::emit_optionals(const Node& node, uint32_t count) {
  uint32_t pending = kNone;  // the forks, chained through their skip side until the end is known
  for (uint32_t i = 0; i < count; i++) {
    pending = split(node.greedy, here() + 1, pending);
    emit(node.a);
  }
  while (pending != kNone) {
    const uint32_t next = skip_of(pending, node.greedy);
    skip_of(pending, node.greedy) = here();
    pending = next;
  }
}

// Jumps exist only because a fragment leaves by falling through. Point everything at the real
// destinations and squeeze the Jumps out, so the matcher never sees one.
void remove_jumps(Program& program) {
  std::vector<Inst>& insts = program.insts;
  // A Jump leads forward to the end of an alternation or back to the Split that heads a loop,
  // so a chain of them always ends.
  auto resolve = [&](uint32_t target) {
    while (insts[target].op == Op::Jump) target = insts[target].x;
    return target;
  };
  for (Inst& inst : insts) {
    if (inst.op == Op::Jump || inst.op == Op::Match) continue;
    inst.x = resolve(inst.x);
    if (inst.op == Op::Split) inst.y = resolve(inst.y);
  }
  std::vector<uint32_t> moved(insts.size());
  uint32_t kept = 0;
  for (size_t i = 0; i < insts.size(); i++) moved[i] = insts[i].op == Op::Jump ? kNone : kept++;
  program.entry = moved[resolve(0)];
  for (size_t i = 0; i < insts.size(); i++) {
    if (insts[i].op == Op::Jump) continue;
    Inst inst = insts[i];
    if (inst.op != Op::Match) inst.x = moved[inst.x];
    if (inst.op == Op::Split) inst.y = moved[inst.y];
    insts[moved[i]] = inst;
  }
  insts.resize(kept);
}

void build_sets(const Ast& ast, Program& program) {
  program.sets.reserve(ast.sets.size());
  for (const CharSet& set : ast.sets) {
    ProgSet out{};
    out.invalid = set.invalid;
    out.begin = static_cast<uint32_t>(program.ranges.size());
    for (const Range& r : set.ranges) {
      for (char32_t cp = r.lo; cp <= r.hi && cp < 128; cp++) out.ascii[cp >> 6] |= uint64_t{1} << (cp & 63);
      if (r.hi >= 128) program.ranges.push_back({std::max<char32_t>(r.lo, 128), r.hi});
    }
    out.end = static_cast<uint32_t>(program.ranges.size());
    program.sets.push_back(out);
  }
}

}  // namespace

Program compile(const Ast& ast) {
  Program program;
  program.insts.reserve(size_t{ast.nodes[ast.root].size} + 1);
  Emitter emitter(ast, program.insts);
  emitter.emit(ast.root);
  emitter.finish();
  remove_jumps(program);
  build_sets(ast, program);
  for (const Inst& inst : program.insts) {
    if (inst.op == Op::Split) {
      program.splits++;
    } else if (inst.op == Op::Assert) {
      program.has_assertions = true;
    } else {
      program.leaves++;
    }
  }
  return program;
}

}  // namespace rce::rx
