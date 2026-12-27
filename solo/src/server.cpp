// The two ways a program reaches the engine: lines on stdin and stdout, and a Unix socket that any
// number of clients can share.
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

#include <cerrno>
#include <cstring>

#include "engine.hpp"

namespace solo {

namespace {

constexpr size_t kMaxLine = 6 * kMaxMessage + (1u << 20);  // a letter can be escaped as \u and four digits
constexpr size_t kMaxQueued = 8u << 20;

// The id of a request that is not all there, if it stands among the first members, else null.
std::string id_at_start(sv line) {
  sv start = line.substr(0, 4096);
  for (size_t comma = start.find(','); comma != sv::npos; comma = start.find(',', comma + 1)) {
    std::string so_far = cat({start.substr(0, comma), "}"});
    auto request = json_parse(so_far);
    if (!request) continue;  // the comma was inside something
    if (Json id = (*request)["id"]; id && is_utf8(id.raw())) return std::string(id.raw());
  }
  return "null";
}

struct Client : std::enable_shared_from_this<Client> {
  Engine &engine;
  int in, out;
  std::deque<std::shared_ptr<const std::string>> queue;
  size_t queued = 0, sent = 0;
  u64 dropped = 0;
  bool closed = false, input_over = false;
  int pending = 0;
  WaitList changed;
  Cancel cancel;

  Client(Engine &engine, int in, int out) : engine(engine), in(in), out(out) {}

  // An answer is always kept. An event is dropped when the client is too far behind to need it,
  // and the client is told; `events` can fetch what it missed.
  void push(std::shared_ptr<const std::string> line, bool event) {
    if (closed) return;
    if (event && queued > kMaxQueued) {
      dropped++;
      return;
    }
    if (dropped > 0) {
      auto told = std::make_shared<const std::string>(cat({"{\"event\":\"lagged\",\"dropped\":", unum(dropped), "}"}));
      dropped = 0;
      queued += told->size();
      queue.push_back(std::move(told));
    }
    queued += line->size();
    queue.push_back(std::move(line));
    changed.notify_all();
  }

  Task<Unit> write_loop() {
    auto self = shared_from_this();
    while (!closed) {
      if (queue.empty()) {
        if (input_over && pending == 0) break;
        if (co_await loop().wait(changed, 0, &cancel) == Woke::cancelled && queue.empty()) break;
        continue;
      }
      std::string line = *queue.front() + "\n";
      queued -= queue.front()->size();
      queue.pop_front();
      sv rest = line;
      while (!rest.empty()) {
        ssize_t n = ::write(out, rest.data(), rest.size());
        if (n > 0) {
          rest.remove_prefix(static_cast<size_t>(n));
        } else if (n < 0 && errno == EAGAIN) {
          if (co_await loop().writable(out, mono_ms() + 60000) == Woke::timeout) break;
        } else if (n < 0 && errno != EINTR) {
          break;
        }
      }
      if (!rest.empty()) break;  // it is gone, or has not read for a minute
    }
    closed = true;
    cancel.fire();
    changed.notify_all();
    co_return Unit{};
  }

  Task<Unit> answer(std::string line) {
    auto self = shared_from_this();
    std::string reply = co_await engine.handle(std::move(line));
    pending--;
    push(std::make_shared<const std::string>(std::move(reply)), false);
    changed.notify_all();
    co_return Unit{};
  }

  void refuse_long(sv line) {
    Out out;
    out.obj().kraw("id", id_at_start(line)).key("error").obj().kv("code", "too_large");
    out.kv("message", cat({"a line is at most ", unum(kMaxLine >> 20), " MiB, and this one was longer, so it was skipped"})).end().end();
    push(std::make_shared<const std::string>(out.take()), false);
  }

  Task<Unit> read_loop() {
    auto self = shared_from_this();
    std::string buffer;
    size_t looked = 0;      // so much of it holds no line end
    bool skipping = false;  // what comes is the rest of a line that was too long
    std::vector<char> chunk(16384);
    while (!closed) {
      ssize_t n = ::read(in, chunk.data(), chunk.size());
      if (n < 0 && errno == EINTR) continue;
      if (n < 0 && errno == EAGAIN) {
        if (co_await loop().readable(in, 0, &cancel) == Woke::cancelled) break;
        continue;
      }
      if (n <= 0) break;
      buffer.append(chunk.data(), static_cast<size_t>(n));
      size_t from = 0;
      for (size_t end; (end = buffer.find('\n', std::max(from, looked))) != std::string::npos; from = end + 1) {
        if (std::exchange(skipping, false)) continue;
        sv line = sv(buffer).substr(from, end - from);
        if (trim(line).empty()) continue;
        if (line.size() > kMaxLine) {
          refuse_long(line);
          continue;
        }
        pending++;
        loop().spawn(held(shared_from_this(), answer(std::string(line))));
      }
      buffer.erase(0, from);
      if (!skipping && buffer.size() > kMaxLine) {
        refuse_long(buffer);
        skipping = true;
      }
      if (skipping) buffer = {};
      looked = buffer.size();
    }
    input_over = true;
    changed.notify_all();
    co_return Unit{};
  }
};

}  // namespace

Task<int> serve_stdio(Engine &engine) {
  // These may be shared with whoever started us; leave them as they were.
  int in_flags = fcntl(0, F_GETFL), out_flags = fcntl(1, F_GETFL);
  fcntl(0, F_SETFL, in_flags | O_NONBLOCK);
  fcntl(1, F_SETFL, out_flags | O_NONBLOCK);
  auto client = std::make_shared<Client>(engine, 0, 1);
  int token = engine.listen([client](const std::shared_ptr<const std::string> &line) { client->push(line, true); });
  loop().spawn(held(client, client->write_loop()));
  loop().spawn([](Engine &engine, std::shared_ptr<Client> client) -> Task<Unit> {
    while (!engine.quitting) (void)co_await loop().wait(engine.quit);
    client->cancel.fire();
    co_return Unit{};
  }(engine, client));
  (void)co_await client->read_loop();
  // The end of input is the end of requests, not of the work they started.
  while (client->pending > 0 && !engine.quitting) (void)co_await loop().wait(client->changed);
  for (auto &[id, agent] : std::map(engine.agents)) {
    if (!engine.quitting && !client->closed) (void)co_await agent->until_idle();
  }
  (void)co_await engine.close();
  client->input_over = true;
  client->changed.notify_all();
  while (!client->closed) (void)co_await loop().wait(client->changed, mono_ms() + 2000);
  engine.unlisten(token);
  fcntl(0, F_SETFL, in_flags);
  fcntl(1, F_SETFL, out_flags);
  co_return 0;
}

static bool same_user(int fd) {
#ifdef __APPLE__
  uid_t user = 0;
  gid_t group = 0;
  return getpeereid(fd, &user, &group) == 0 && user == geteuid();
#else
  ucred peer{};
  socklen_t size = sizeof peer;
  return getsockopt(fd, SOL_SOCKET, SO_PEERCRED, &peer, &size) == 0 && peer.uid == geteuid();
#endif
}

Task<int> serve_socket(Engine &engine, std::string path) {
  sockaddr_un address{};
  address.sun_family = AF_UNIX;
  if (path.size() >= sizeof address.sun_path) {
    fprintf(stderr, "recode-solo: the socket path is too long\n");
    co_return 1;
  }
  memcpy(address.sun_path, path.c_str(), path.size());
  auto *generic = reinterpret_cast<const sockaddr *>(&address);
  // A socket left by a crash is taken over; one that answers is somebody's.
  Fd probe(socket(AF_UNIX, SOCK_STREAM, 0));
  if (connect(probe.get(), generic, sizeof address) == 0) {
    fprintf(stderr, "recode-solo: another server is listening on %s\n", path.c_str());
    co_return 1;
  }
  struct stat info{};
  if (lstat(path.c_str(), &info) == 0) {
    if (!S_ISSOCK(info.st_mode)) {
      fprintf(stderr, "recode-solo: %s exists and is not a socket\n", path.c_str());
      co_return 1;
    }
    unlink(path.c_str());
  }
  (void)make_dirs(std::string(dir_name(path)));
  LoopFd listener(socket(AF_UNIX, SOCK_STREAM, 0));
  mode_t before = umask(0177);  // for this user only, from the first moment
  bool bound = bind(listener.get(), generic, sizeof address) == 0 && listen(listener.get(), 64) == 0;
  umask(before);
  if (!bound) {
    fprintf(stderr, "recode-solo: cannot listen on %s: %s\n", path.c_str(), strerror(errno));
    co_return 1;
  }
  fprintf(stderr, "listening on %s\n", path.c_str());
  Cancel over;
  loop().spawn([](Engine &engine, Cancel &over) -> Task<Unit> {
    while (!engine.quitting) (void)co_await loop().wait(engine.quit);
    over.fire();
    co_return Unit{};
  }(engine, over));
  while (co_await loop().readable(listener.get(), 0, &over) != Woke::cancelled) {
    int raw = accept(listener.get(), nullptr, nullptr);
    if (raw < 0) {
      if (errno == EMFILE || errno == ENFILE) (void)co_await loop().sleep(100, &over);
      continue;
    }
    if (!same_user(raw)) {
      ::close(raw);
      continue;
    }
    loop().spawn([](Engine &engine, int raw) -> Task<Unit> {
      LoopFd fd(raw);
      LoopFd write_side(dup(raw));  // reading and writing are waited for separately
      auto client = std::make_shared<Client>(engine, fd.get(), write_side.get());
      int token = engine.listen([client](const std::shared_ptr<const std::string> &line) { client->push(line, true); });
      loop().spawn(held(client, client->read_loop()));
      (void)co_await client->write_loop();
      engine.unlisten(token);
      while (!client->input_over || client->pending > 0) (void)co_await loop().wait(client->changed);
      co_return Unit{};
    }(engine, raw));
  }
  unlink(path.c_str());
  (void)co_await engine.close();
  (void)co_await loop().sleep(50);  // let the last lines out
  co_return 0;
}

}  // namespace solo
