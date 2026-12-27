#include "journal.hpp"

#include <fcntl.h>
#include <sys/file.h>
#include <unistd.h>

#include <cerrno>

namespace solo {

// One line of the file. An earlier version could save text that was no UTF-8, and then no provider took the
// session any more; so what is read is mended, in `held`, and the file stays as it is. Mending may have
// changed something the provider had signed, so of such a reply only the text and the calls are used.
static Result<Json> read_record(sv line, std::string &held) {
  auto record = json_parse(line);
  if (!record || (is_utf8(line) && line.find("\\ud") == sv::npos && line.find("\\uD") == sv::npos)) return record;
  held = line;
  if (!json_mend(held)) return record;
  if (sv wire = Json(held)["item"]["wire"].raw(); !wire.empty()) held.replace(static_cast<size_t>(wire.data() - held.data()), wire.size(), "[]");
  return json_parse(held);
}

Result<Journal> Journal::create(const std::string &path, sv first_record) {
  Journal out;
  out.path_ = path;
  out.fd_ = Fd(::open(path.c_str(), O_RDWR | O_CREAT | O_EXCL | O_APPEND | O_CLOEXEC, 0600));
  if (!out.fd_) return sys_error("cannot create the session file", errno);
  flock(out.fd_.get(), LOCK_EX | LOCK_NB);
  SOLO_CHECK(out.append(first_record));
  return out;
}

Result<Journal> Journal::open(const std::string &path, const std::function<void(Json)> &on_record) {
  Journal out;
  out.path_ = path;
  out.fd_ = Fd(::open(path.c_str(), O_RDWR | O_APPEND | O_CLOEXEC));
  if (!out.fd_) return sys_error("cannot open the session file", errno);
  if (flock(out.fd_.get(), LOCK_EX | LOCK_NB) != 0)
    return fail("session_busy", {"this session is open in another process"});
  auto text = read_file(path);
  if (!text) return text.error();
  sv rest = *text;
  std::string held;
  size_t line = 0;
  while (!rest.empty()) {
    size_t end = rest.find('\n');
    auto record = end == sv::npos ? Result<Json>(Error{}) : read_record(rest.substr(0, end), held);
    if (!record) {
      // Only the last line can be half-written. Anything earlier is damage, and guessing past it
      // could bring back things that were rewound or hide a call whose outcome is unknown.
      if (end != sv::npos && end + 1 < rest.size())
        return fail("bad_session", {"line ", unum(line + 1), " of the session file is damaged"});
      break;
    }
    on_record(*record);
    out.size_ += end + 1;
    rest.remove_prefix(end + 1);
    line++;
  }
  if (line == 0) return fail("bad_session", {"the session file is empty"});
  if (out.size_ != text->size() && ftruncate(out.fd_.get(), static_cast<off_t>(out.size_)) != 0)
    return sys_error("cannot repair the session file", errno);
  return out;
}

Status Journal::read(const std::string &path, const std::function<bool(Json)> &on_record) {
  SOLO_TRY(text, read_file(path));
  sv rest = text, line;
  std::string held;
  while (rest.find('\n') != sv::npos && next_line(rest, line)) {
    auto record = read_record(line, held);
    if (!record) return fail("bad_session", {"the session file is damaged"});
    if (!on_record(*record)) break;
  }
  return ok();
}

Status Journal::append(sv record) {
  std::string line(record);
  json_one_line(line);
  line += '\n';
  if (!write_all(fd_.get(), line)) {
    int err = errno;
    // A full disk may have taken half of it; the next line must not continue a broken one.
    (void)!ftruncate(fd_.get(), static_cast<off_t>(size_));
    return sys_error("cannot write to the session file", err);
  }
  size_ += line.size();
  dirty_ = true;
  return ok();
}

Task<Status> Journal::sync() {
  if (!durable_ || !dirty_) co_return ok();
  dirty_ = false;
  std::function<int()> work = [fd = fd_.get()] { return fsync(fd) == 0 ? 0 : errno; };
  int err = co_await loop().offload(std::move(work));
  if (err != 0) co_return sys_error("cannot save the session file", err);
  co_return ok();
}

}  // namespace solo
