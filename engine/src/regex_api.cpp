// The public face of the regex engine: rce::Regex for the searcher, and the rce_regex_* entry
// points of the C ABI on top of it.
#include "regex_internal.hpp"

#include <mutex>
#include <new>

namespace rce {
namespace {

constexpr uint32_t kKnownFlags = RCE_RX_ICASE | RCE_RX_MULTILINE | RCE_RX_DOTALL | RCE_RX_LITERAL | RCE_RX_WORD;

// Record why a compile failed. Must not throw: it runs inside catch blocks.
void report(rce_status* status, std::string* error, rce_status code, std::string_view message) noexcept {
  if (status != nullptr) *status = code;
  if (error == nullptr) return;
  try {
    error->assign(message);
  } catch (...) {
    error->clear();
  }
}

void report(rce_status* status, std::string* error, const rx::PatternError& e) noexcept {
  try {
    report(status, error, e.status, "pattern error at byte " + std::to_string(e.offset) + ": " + e.message);
  } catch (...) {
    report(status, error, RCE_E_NOMEM, "out of memory");
  }
}

// One search. `scratch()` is only asked for working memory when the literal facts cannot settle
// the question and the program has to run.
template <class GetScratch>
bool search(const Regex::Impl& impl, std::string_view hay, size_t start, size_t* match_start, size_t* match_end,
            GetScratch&& scratch) {
  if (start > hay.size()) return false;
  const auto* bytes = reinterpret_cast<const uint8_t*>(hay.data());
  size_t from = 0;
  size_t to = 0;
  const rx::Quick quick = rx::quick_find(impl, bytes, hay.size(), start, &from, &to);
  if (quick == rx::Quick::Absent) return false;
  if (quick == rx::Quick::Unknown && !rx::vm_find(impl, scratch(), bytes, hay.size(), start, &from, &to)) {
    return false;
  }
  if (match_start != nullptr) *match_start = from;
  if (match_end != nullptr) *match_end = to;
  return true;
}

}  // namespace

void Regex::ScratchDeleter::operator()(Scratch* scratch) const noexcept { delete scratch; }

Regex::Regex(std::unique_ptr<Impl> impl) : impl_(std::move(impl)) {}

Regex::~Regex() = default;

std::unique_ptr<Regex> Regex::compile(std::string_view pattern, uint32_t flags, rce_status* status,
                                      std::string* error) {
  if ((flags & ~kKnownFlags) != 0) {
    report(status, error, RCE_E_INVAL, "unknown regex flag bits");
    return nullptr;
  }
  try {
    const rx::Ast ast = rx::parse(pattern, flags);
    auto impl = std::make_unique<Impl>();
    impl->program = rx::compile(ast);
    impl->facts = rx::analyse(ast);
    std::unique_ptr<Regex> regex(new Regex(std::move(impl)));
    report(status, error, RCE_OK, "");
    return regex;
  } catch (const rx::PatternError& e) {
    report(status, error, e);
  } catch (const std::bad_alloc&) {
    report(status, error, RCE_E_NOMEM, "out of memory");
  } catch (const std::exception& e) {
    report(status, error, RCE_E_INTERNAL, e.what());
  }
  return nullptr;
}

Regex::ScratchPtr Regex::new_scratch() const { return ScratchPtr(new Scratch(impl_->program)); }

bool Regex::find(Scratch& scratch, std::string_view hay, size_t start, size_t* match_start,
                 size_t* match_end) const {
  return search(*impl_, hay, start, match_start, match_end, [&]() -> Scratch& {
    scratch.fit(impl_->program);  // a no-op unless the scratch came from another pattern
    return scratch;
  });
}

bool Regex::find(std::string_view hay, size_t start, size_t* match_start, size_t* match_end) const {
  ScratchPtr scratch;
  return search(*impl_, hay, start, match_start, match_end, [&]() -> Scratch& {
    scratch = new_scratch();
    return *scratch;
  });
}

std::string_view Regex::required_literal() const noexcept { return impl_->facts.required; }

bool Regex::is_plain_literal() const noexcept { return impl_->facts.plain; }

bool Regex::can_match_newline() const noexcept { return impl_->facts.newline; }

}  // namespace rce

// The handle behind the C ABI. The compiled pattern never changes, but every search needs working
// memory of its own, and the C signature has nowhere to pass one in. The handle therefore keeps
// the ones that are not in use: a thread borrows one for the length of a call, so many threads
// can search with one handle and repeated calls do not allocate.
struct rce_regex {
  std::unique_ptr<rce::Regex> regex;
  mutable std::mutex mutex;
  mutable std::vector<rce::Regex::ScratchPtr> idle;  // guarded by mutex
};

namespace {

rce::Regex::ScratchPtr borrow_scratch(const rce_regex& handle) {
  {
    const std::lock_guard<std::mutex> lock(handle.mutex);
    if (!handle.idle.empty()) {
      rce::Regex::ScratchPtr scratch = std::move(handle.idle.back());
      handle.idle.pop_back();
      return scratch;
    }
  }
  return handle.regex->new_scratch();
}

// If the list cannot grow, the scratch is simply freed.
void return_scratch(const rce_regex& handle, rce::Regex::ScratchPtr scratch) noexcept {
  try {
    const std::lock_guard<std::mutex> lock(handle.mutex);
    handle.idle.push_back(std::move(scratch));
  } catch (...) {
  }
}

}  // namespace

extern "C" {

rce_status rce_regex_new(const char* pattern, size_t len, uint32_t flags, rce_regex** out, rce_buf* err) {
  if (out == nullptr) {
    rce::set_err(err, "out is NULL");
    return RCE_E_INVAL;
  }
  *out = nullptr;
  if (pattern == nullptr && len != 0) {
    rce::set_err(err, "pattern is NULL but its length is not 0");
    return RCE_E_INVAL;
  }
  return rce::guard(err, [&]() -> rce_status {
    auto handle = std::make_unique<rce_regex>();
    rce_status status = RCE_E_INTERNAL;
    std::string message;
    handle->regex = rce::Regex::compile(std::string_view(len != 0 ? pattern : "", len), flags, &status, &message);
    if (handle->regex == nullptr) {
      rce::set_err(err, message);
      return status;
    }
    *out = handle.release();
    return RCE_OK;
  });
}

// Besides 1 and 0 this returns a negative rce_status when an argument is malformed or working
// memory cannot be allocated: "no match" would be a wrong answer in both cases.
int32_t rce_regex_find(const rce_regex* regex, const uint8_t* hay, size_t len, size_t start, size_t* match_start,
                       size_t* match_end) {
  if (regex == nullptr || (hay == nullptr && len != 0) || start > len) return RCE_E_INVAL;
  int32_t found = 0;
  const rce_status status = rce::guard(nullptr, [&]() -> rce_status {
    const std::string_view text(len != 0 ? reinterpret_cast<const char*>(hay) : "", len);
    if (regex->regex->is_plain_literal()) {  // a byte scan: no working memory to borrow
      found = regex->regex->find(text, start, match_start, match_end) ? 1 : 0;
      return RCE_OK;
    }
    rce::Regex::ScratchPtr scratch = borrow_scratch(*regex);
    found = regex->regex->find(*scratch, text, start, match_start, match_end) ? 1 : 0;
    return_scratch(*regex, std::move(scratch));
    return RCE_OK;
  });
  return status == RCE_OK ? found : status;
}

void rce_regex_free(rce_regex* regex) { delete regex; }

}  // extern "C"
